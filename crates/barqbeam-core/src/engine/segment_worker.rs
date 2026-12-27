//! Segment worker - direct random-access HTTP downloader with write buffering,
//! dynamic work-stealing coordination, and 12s Stall Guard reconnects.

use crate::engine::persistence::DownloadDatabase;
use crate::engine::rate_limiter::RateLimiter;
use crate::error::BarqBeamError;
use barqbeam_types::{CoreEvent, Download, Segment};
use futures::StreamExt;
use reqwest::{Client, RequestBuilder, StatusCode};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;
use tokio::time::timeout;
use tracing::{debug, info, warn};
use uuid::Uuid;

/// Buffer up to 512 KB in RAM per worker before issuing a positional write.
/// Cuts SSD random-write syscalls/IOPS dramatically while bounding RAM per task.
const WRITE_BUFFER_BYTES: usize = 512 * 1024;

/// Stall Guard: reconnect cleanly if no body chunk arrives within 12 seconds.
const STALL_READ_TIMEOUT: Duration = Duration::from_secs(12);

/// Maximum transparent inline reconnect attempts per worker after a socket stall or early EOF.
const MAX_STALL_RECONNECTS: u32 = 3;

/// Minimum remaining byte range required on a donor segment before a finished sibling steals half.
const MIN_STEAL_REMAINING_BYTES: u64 = 512 * 1024;

/// Shared temporary file path helper (`<destination>/<filename>.barqbeam`).
pub fn part_file_path_for(download: &Download) -> PathBuf {
    download
        .destination
        .join(format!("{}.barqbeam", download.filename))
}

/// Apply auth credentials, cookies, and custom headers onto an outgoing request
/// without overriding transport/range framing headers.
pub(crate) fn apply_request_headers(
    mut request: RequestBuilder,
    credentials: Option<&(String, String)>,
    cookies: Option<&str>,
    headers: Option<&HashMap<String, String>>,
) -> RequestBuilder {
    if let Some((username, password)) = credentials {
        request = request.basic_auth(username, Some(password));
    }

    if let Some(custom_headers) = headers {
        for (k, v) in custom_headers {
            let lower = k.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "range"
                    | "if-range"
                    | "accept-encoding"
                    | "host"
                    | "content-length"
                    | "connection"
                    | "transfer-encoding"
            ) {
                continue;
            }
            if lower == "cookie" && cookies.is_some() {
                continue;
            }
            request = request.header(k.as_str(), v.as_str());
        }
    }

    request = request.header(reqwest::header::ACCEPT_ENCODING, "identity");

    if let Some(cookie_str) = cookies {
        if !cookie_str.trim().is_empty() {
            request = request.header(reqwest::header::COOKIE, cookie_str);
        }
    }

    request
}

fn looks_like_expiring_signed_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    [
        "expires=",
        "x-amz-",
        "x-goog-",
        "signature=",
        "sig=",
        "token=",
        "hdnea=",
        "se=",
        "sp=",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Whether a server-supplied error text asks for login/authentication.
fn body_indicates_auth(detail_lower: &str) -> bool {
    if detail_lower.contains("captcha") {
        return false;
    }
    [
        "unauthorized",
        "authentication",
        "not logged in",
        "login required",
        "login_required",
        "auth_required",
        "sign in",
    ]
    .iter()
    .any(|needle| detail_lower.contains(needle))
}

/// Extract a compact, human-readable reason from an HTTP error body.
/// Many hosts return JSON like `{"success":false,"value":"...","message":"..."}`.
fn extract_server_error_detail(body: &str) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(trimmed) {
            let message = json
                .get("message")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let value = json
                .get("value")
                .or_else(|| json.get("error"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            return match (message, value) {
                (Some(m), Some(v)) => Some(format!("{} ({})", m, v)),
                (Some(m), None) => Some(m.to_string()),
                (None, Some(v)) => Some(v.to_string()),
                (None, None) => None,
            };
        }
    }
    if trimmed.starts_with('<') {
        // Ignore HTML error pages — they are not useful to show to the user.
        return None;
    }
    let line = trimmed.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        return None;
    }
    let mut out: String = line.chars().take(240).collect();
    if line.chars().count() > 240 {
        out.push('…');
    }
    Some(out)
}

/// Read at most `max_bytes` of an error response body.
async fn read_error_body_limited(mut response: reqwest::Response, max_bytes: usize) -> String {
    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    while buf.len() < max_bytes {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let remaining = max_bytes - buf.len();
                let take = remaining.min(chunk.len());
                buf.extend_from_slice(&chunk[..take]);
                if take < chunk.len() {
                    break;
                }
            }
            Ok(None) => break,
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn server_error_with_detail(code: u16, context: &str, detail: Option<&str>) -> BarqBeamError {
    let message = match detail {
        Some(d) => {
            let mut msg = format!("{} (HTTP {})", d, code);
            if d.to_ascii_lowercase().contains("captcha_required") {
                msg.push_str(
                    ". Complete the captcha on the download page in your browser, then retry.",
                );
            }
            msg
        }
        None => format!("{} (HTTP {})", context, code),
    };
    BarqBeamError::ServerError { status: code, message }
}

/// Classify non-success HTTP status codes into `LinkExpired`, `AuthenticationRequired`, or `ServerError`.
pub(crate) fn classify_http_status(
    status: StatusCode,
    headers: &reqwest::header::HeaderMap,
    url: &str,
    already_downloaded: u64,
    context: &str,
    detail: Option<&str>,
) -> BarqBeamError {
    let code = status.as_u16();
    if code == 410 {
        return BarqBeamError::LinkExpired {
            status: code,
            url: url.to_string(),
        };
    }

    let detail = detail.map(str::trim).filter(|d| !d.is_empty());
    let detail_lower = detail.unwrap_or("").to_ascii_lowercase();

    if code == 401 || code == 403 {
        let has_auth_challenge = headers.contains_key(reqwest::header::WWW_AUTHENTICATE);
        let mentions_auth = body_indicates_auth(&detail_lower);
        let captcha_blocked = detail_lower.contains("captcha");

        if code == 403 && !has_auth_challenge {
            // Signed-URL expiry and hotlink/CAPTCHA blocks both return 403.
            // Prefer an explicit CAPTCHA/rate-limit reason over treating the link as expired.
            if !captcha_blocked
                && !mentions_auth
                && (already_downloaded > 0 || looks_like_expiring_signed_url(url))
            {
                return BarqBeamError::LinkExpired {
                    status: code,
                    url: url.to_string(),
                };
            }
        }

        if code == 401 || has_auth_challenge || (mentions_auth && !captcha_blocked) {
            let domain = url::Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(|h| h.to_string()))
                .unwrap_or_else(|| "unknown".to_string());

            return BarqBeamError::AuthenticationRequired {
                domain,
                url: url.to_string(),
                status: code,
            };
        }

        // 403 without an auth challenge: this is a server-side refusal (hotlink
        // protection, rate limit, WAF, wrong referer...), not a login prompt.
        return server_error_with_detail(code, context, detail);
    }

    server_error_with_detail(code, context, detail)
}

/// Classify an HTTP error response, using its JSON/plain-text body as the reason.
pub(crate) async fn classify_http_response(
    response: reqwest::Response,
    url: &str,
    already_downloaded: u64,
    context: &str,
) -> BarqBeamError {
    let status = response.status();
    let headers = response.headers().clone();
    let detail = if status.is_client_error() {
        let body = read_error_body_limited(response, 16 * 1024).await;
        extract_server_error_detail(&body)
    } else {
        None
    };
    classify_http_status(
        status,
        &headers,
        url,
        already_downloaded,
        context,
        detail.as_deref(),
    )
}

/// Active byte-range slot state managed by [`WorkCoordinator`].
struct ActiveSlot {
    cursor: u64,
    end: Arc<AtomicU64>,
    active: bool,
}

struct CoordinatorState {
    slots: HashMap<u32, ActiveSlot>,
    next_index: u32,
}

/// Lock-safe dynamic work-stealing coordinator across all workers of a multi-segment download.
pub struct WorkCoordinator {
    state: Mutex<CoordinatorState>,
}

impl WorkCoordinator {
    pub fn new(segments: &[Segment]) -> Arc<Self> {
        let next_index = segments.iter().map(|s| s.index).max().map_or(0, |m| m + 1);
        Arc::new(Self {
            state: Mutex::new(CoordinatorState {
                slots: HashMap::new(),
                next_index,
            }),
        })
    }

    /// Register (or re-register) an incomplete segment and return its shared upper byte limit.
    pub fn register_segment(&self, segment: &Segment) -> Arc<AtomicU64> {
        let end = Arc::new(AtomicU64::new(segment.end));
        if let Ok(mut guard) = self.state.lock() {
            let next_needed = segment.index.saturating_add(1);
            if guard.next_index < next_needed {
                guard.next_index = next_needed;
            }
            guard.slots.insert(
                segment.index,
                ActiveSlot {
                    cursor: segment.start.saturating_add(segment.downloaded),
                    end: end.clone(),
                    active: true,
                },
            );
        }
        end
    }

    /// Atomically check the current (possibly stolen/trimmed) upper bound for `segment_index`,
    /// return how many bytes of `requested` starting at `pos` this worker still owns, and advance `cursor`.
    pub fn claim_bytes(&self, segment_index: u32, pos: u64, requested: u64) -> u64 {
        let Ok(mut guard) = self.state.lock() else {
            return requested;
        };
        let Some(slot) = guard.slots.get_mut(&segment_index) else {
            return requested;
        };
        let current_end = slot.end.load(Ordering::Acquire);
        if current_end == u64::MAX {
            slot.cursor = pos.saturating_add(requested);
            return requested;
        }
        if pos > current_end {
            return 0;
        }
        let max_allowed = current_end - pos + 1;
        let take = requested.min(max_allowed);
        slot.cursor = pos.saturating_add(take);
        take
    }

    pub fn mark_finished(&self, segment_index: u32) {
        if let Ok(mut guard) = self.state.lock() {
            if let Some(slot) = guard.slots.get_mut(&segment_index) {
                slot.active = false;
            }
        }
    }

    /// Steal the upper half of the remaining byte range from the slowest active worker
    /// if its remaining span is at least [`MIN_STEAL_REMAINING_BYTES`].
    ///
    /// Returns `(donor_index, donor_new_end, child_segment, child_end_atomic)`.
    pub fn steal_work(&self) -> Option<(u32, u64, Segment, Arc<AtomicU64>)> {
        let mut guard = self.state.lock().ok()?;

        let mut best_donor: Option<(u32, u64, u64)> = None;
        for (&idx, slot) in &guard.slots {
            if !slot.active {
                continue;
            }
            let end = slot.end.load(Ordering::Acquire);
            if end == u64::MAX || end < slot.cursor {
                continue;
            }
            let remaining = end - slot.cursor + 1;
            if remaining >= MIN_STEAL_REMAINING_BYTES {
                match best_donor {
                    Some((_, _, best_rem)) if remaining <= best_rem => {}
                    _ => best_donor = Some((idx, slot.cursor, end)),
                }
            }
        }

        let (donor_idx, donor_cursor, old_end) = best_donor?;
        let remaining = old_end - donor_cursor + 1;
        let half = remaining / 2;
        if half < MIN_STEAL_REMAINING_BYTES / 2 {
            return None;
        }

        // Donor keeps [..= mid], stealer takes [mid + 1 ..= old_end].
        let mid = donor_cursor + (old_end - donor_cursor) / 2;
        if mid <= donor_cursor || mid >= old_end {
            return None;
        }

        if let Some(donor_slot) = guard.slots.get_mut(&donor_idx) {
            donor_slot.end.store(mid, Ordering::Release);
        }

        let child_index = guard.next_index;
        guard.next_index = guard.next_index.saturating_add(1);

        let child_segment = Segment {
            index: child_index,
            start: mid + 1,
            end: old_end,
            downloaded: 0,
            complete: false,
        };
        let child_end_atomic = Arc::new(AtomicU64::new(old_end));
        guard.slots.insert(
            child_index,
            ActiveSlot {
                cursor: mid + 1,
                end: child_end_atomic.clone(),
                active: true,
            },
        );

        Some((donor_idx, mid, child_segment, child_end_atomic))
    }
}

/// Write buffer at `offset` cleanly using platform positional I/O (`seek_write` / `write_at`).
pub(crate) fn seek_write_all(file: &std::fs::File, mut offset: u64, mut data: &[u8]) -> std::io::Result<()> {
    #[cfg(windows)]
    use std::os::windows::fs::FileExt;
    #[cfg(unix)]
    use std::os::unix::fs::FileExt;

    while !data.is_empty() {
        #[cfg(windows)]
        let n = file.seek_write(data, offset)?;
        #[cfg(unix)]
        let n = file.write_at(data, offset)?;

        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "failed to write entire buffer",
            ));
        }
        offset += n as u64;
        data = &data[n..];
    }
    Ok(())
}

/// Result of a segment download
pub struct SegmentResult {
    /// Path to the shared `.barqbeam` download file
    pub path: PathBuf,
    /// Final updated state of this segment (including any dynamically trimmed `end`)
    pub segment: Segment,
    /// Total size discovered during download (if previously unknown)
    pub discovered_size: Option<u64>,
}

/// A segment worker that downloads a byte range directly into `<destination>/<filename>.barqbeam`.
pub struct SegmentWorker {
    download_id: Uuid,
    segment: Segment,
    url: String,
    part_file_path: PathBuf,
    client: Client,
    rate_limiter: RateLimiter,
    db: DownloadDatabase,
    event_tx: broadcast::Sender<CoreEvent>,
    paused: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    downloaded_bytes: Arc<AtomicU64>,
    credentials: Option<(String, String)>,
    cookies: Option<String>,
    headers: Option<HashMap<String, String>>,
    coordinator: Option<Arc<WorkCoordinator>>,
    end_atomic: Option<Arc<AtomicU64>>,
    already_downloaded_total: u64,
    adaptive: Option<Arc<crate::engine::AdaptiveConcurrency>>,
    etag: Option<String>,
    last_modified: Option<String>,
}

pub(crate) fn pick_if_range_validator<'a>(
    etag: Option<&'a str>,
    last_modified: Option<&'a str>,
) -> Option<&'a str> {
    if let Some(tag) = etag.map(str::trim).filter(|t| !t.is_empty()) {
        if !tag.starts_with("W/") && !tag.starts_with("w/") {
            return Some(tag);
        }
    }
    last_modified.map(str::trim).filter(|lm| !lm.is_empty())
}

pub(crate) fn has_unsafe_content_encoding(headers: &reqwest::header::HeaderMap) -> bool {
    headers
        .get(reqwest::header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .map(|val| {
            let trimmed = val.trim();
            !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("identity")
        })
        .unwrap_or(false)
}

impl SegmentWorker {
    /// Create a direct random-access segment worker.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        download_id: Uuid,
        segment: Segment,
        url: String,
        part_file_path: PathBuf,
        client: Client,
        rate_limiter: RateLimiter,
        db: DownloadDatabase,
        event_tx: broadcast::Sender<CoreEvent>,
        paused: Arc<AtomicBool>,
        cancelled: Arc<AtomicBool>,
        downloaded_bytes: Arc<AtomicU64>,
    ) -> Self {
        Self::new_direct(
            download_id,
            segment,
            url,
            part_file_path,
            client,
            rate_limiter,
            db,
            event_tx,
            paused,
            cancelled,
            downloaded_bytes,
            None,
            None,
            None,
            None,
            None,
            0,
        )
    }

    /// Create a direct random-access segment worker with auth/headers/work-stealing support.
    #[allow(clippy::too_many_arguments)]
    pub fn new_direct(
        download_id: Uuid,
        segment: Segment,
        url: String,
        part_file_path: PathBuf,
        client: Client,
        rate_limiter: RateLimiter,
        db: DownloadDatabase,
        event_tx: broadcast::Sender<CoreEvent>,
        paused: Arc<AtomicBool>,
        cancelled: Arc<AtomicBool>,
        downloaded_bytes: Arc<AtomicU64>,
        credentials: Option<(String, String)>,
        cookies: Option<String>,
        headers: Option<HashMap<String, String>>,
        coordinator: Option<Arc<WorkCoordinator>>,
        end_atomic: Option<Arc<AtomicU64>>,
        already_downloaded_total: u64,
    ) -> Self {
        Self {
            download_id,
            segment,
            url,
            part_file_path,
            client,
            rate_limiter,
            db,
            event_tx,
            paused,
            cancelled,
            downloaded_bytes,
            credentials,
            cookies,
            headers,
            coordinator,
            end_atomic,
            already_downloaded_total,
            adaptive: None,
            etag: None,
            last_modified: None,
        }
    }

    /// Attach a shared adaptive AIMD concurrency controller.
    pub fn with_adaptive(mut self, adaptive: Arc<crate::engine::AdaptiveConcurrency>) -> Self {
        self.adaptive = Some(adaptive);
        self
    }

    /// Attach origin validators (`ETag` / `Last-Modified`) for per-segment `If-Range` guards.
    pub fn with_validators(
        mut self,
        etag: Option<String>,
        last_modified: Option<String>,
    ) -> Self {
        self.etag = etag;
        self.last_modified = last_modified;
        self
    }

    async fn sync_file_data(file: &Arc<std::fs::File>) -> Result<(), BarqBeamError> {
        let file_sync = Arc::clone(file);
        tokio::task::spawn_blocking(move || file_sync.sync_data())
            .await
            .map_err(|e| BarqBeamError::Unknown(format!("sync_data panic: {}", e)))??;
        Ok(())
    }

    fn current_end(&self) -> u64 {
        self.end_atomic
            .as_ref()
            .map(|a| a.load(Ordering::Acquire))
            .unwrap_or(self.segment.end)
    }

    async fn flush_write_buf(
        &mut self,
        file: &Arc<std::fs::File>,
        write_buf: &mut Vec<u8>,
    ) -> Result<(), BarqBeamError> {
        if write_buf.is_empty() {
            return Ok(());
        }
        let offset = self.segment.start.saturating_add(self.segment.downloaded);
        let data = std::mem::replace(write_buf, Vec::with_capacity(WRITE_BUFFER_BYTES));
        let len = data.len() as u64;
        let file_clone = Arc::clone(file);

        tokio::task::spawn_blocking(move || seek_write_all(&file_clone, offset, &data))
            .await
            .map_err(|e| BarqBeamError::Unknown(format!("Disk write task panicked: {}", e)))??;

        self.segment.downloaded = self.segment.downloaded.saturating_add(len);
        Ok(())
    }

    /// Run the segment download directly into `<destination>/<filename>.barqbeam`.
    pub async fn run(mut self) -> Result<SegmentResult, BarqBeamError> {
        info!(
            "Starting direct segment {} for download {} (bytes {}-{})",
            self.segment.index,
            self.download_id,
            self.segment.start,
            self.current_end()
        );

        let mut discovered_size: Option<u64> = None;

        if self.segment.complete {
            if let Some(ref coord) = self.coordinator {
                coord.mark_finished(self.segment.index);
            }
            return Ok(SegmentResult {
                path: self.part_file_path,
                segment: self.segment,
                discovered_size: None,
            });
        }

        if let Some(parent) = self.part_file_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }

        let part_path_open = self.part_file_path.clone();
        let std_file = tokio::task::spawn_blocking(move || {
            std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .read(true)
                .open(&part_path_open)
        })
        .await
        .map_err(|e| BarqBeamError::Unknown(format!("Failed opening part file: {}", e)))??;
        let std_file = Arc::new(std_file);

        let mut write_buf: Vec<u8> = Vec::with_capacity(WRITE_BUFFER_BYTES);
        let mut stall_reconnects: u32 = 0;
        let _adaptive_permit = if let Some(ref adaptive) = self.adaptive {
            match adaptive
                .acquire_cancellable(&self.cancelled, Some(&self.paused))
                .await
            {
                Some(p) => Some(p),
                None => {
                    if let Some(ref coord) = self.coordinator {
                        coord.mark_finished(self.segment.index);
                    }
                    return Err(if self.paused.load(Ordering::Acquire) {
                        BarqBeamError::Paused
                    } else {
                        BarqBeamError::Cancelled
                    });
                }
            }
        } else {
            None
        };
        let mut adaptive_window_bytes: u64 = 0;

        loop {
            if self.cancelled.load(Ordering::Acquire) {
                self.flush_write_buf(&std_file, &mut write_buf).await?;
                Self::sync_file_data(&std_file).await?;
                self.save_progress().await?;
                if let Some(ref coord) = self.coordinator {
                    coord.mark_finished(self.segment.index);
                }
                return Err(BarqBeamError::Cancelled);
            }

            if self.paused.load(Ordering::Acquire) {
                self.flush_write_buf(&std_file, &mut write_buf).await?;
                Self::sync_file_data(&std_file).await?;
                self.save_progress().await?;
                if let Some(ref coord) = self.coordinator {
                    coord.mark_finished(self.segment.index);
                }
                return Err(BarqBeamError::Paused);
            }

            let current_end = self.current_end();
            self.segment.end = current_end;
            let unknown_size = current_end == u64::MAX;
            let start_byte = self.segment.start.saturating_add(self.segment.downloaded);

            if !unknown_size && start_byte > current_end {
                break;
            }

            let if_range_val = if !unknown_size || start_byte > 0 {
                pick_if_range_validator(self.etag.as_deref(), self.last_modified.as_deref())
                    .map(str::to_string)
            } else {
                None
            };

            let mut request = if unknown_size {
                if start_byte == 0 {
                    self.client.get(&self.url)
                } else {
                    let mut req = self
                        .client
                        .get(&self.url)
                        .header(reqwest::header::RANGE, format!("bytes={}-", start_byte));
                    if let Some(ref validator) = if_range_val {
                        req = req.header(reqwest::header::IF_RANGE, validator.as_str());
                    }
                    req
                }
            } else {
                let range_header = format!("bytes={}-{}", start_byte, current_end);
                debug!(
                    "Segment {} requesting range: {}",
                    self.segment.index, range_header
                );
                let mut req = self
                    .client
                    .get(&self.url)
                    .header(reqwest::header::RANGE, range_header);
                if let Some(ref validator) = if_range_val {
                    req = req.header(reqwest::header::IF_RANGE, validator.as_str());
                }
                req
            };

            request = apply_request_headers(
                request,
                self.credentials.as_ref(),
                self.cookies.as_deref(),
                self.headers.as_ref(),
            );

            let response = request.send().await?;
            let status = response.status();

            if !status.is_success() && status != StatusCode::PARTIAL_CONTENT {
                if status == StatusCode::PRECONDITION_FAILED {
                    return Err(BarqBeamError::LinkExpired {
                        status: 412,
                        url: self.url.clone(),
                    });
                }
                if status.as_u16() == 429 || status.as_u16() == 503 {
                    if let Some(ref adaptive) = self.adaptive {
                        adaptive.record_throttle(crate::engine::parse_retry_after(response.headers()));
                    }
                }
                let prior = self.already_downloaded_total.max(self.segment.downloaded);
                return Err(classify_http_response(
                    response,
                    &self.url,
                    prior,
                    &format!("Failed to download segment {}", self.segment.index),
                )
                .await);
            }

            if status == StatusCode::PARTIAL_CONTENT {
                if has_unsafe_content_encoding(response.headers()) {
                    return Err(BarqBeamError::ResumeNotSupported);
                }
                if let Some(expected_etag) = self
                    .etag
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty() && !t.starts_with("W/") && !t.starts_with("w/"))
                {
                    if let Some(resp_etag) = response
                        .headers()
                        .get(reqwest::header::ETAG)
                        .and_then(|v| v.to_str().ok())
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                    {
                        if resp_etag != expected_etag {
                            return Err(BarqBeamError::LinkExpired {
                                status: 412,
                                url: self.url.clone(),
                            });
                        }
                    }
                }
            }

            // Guard against `If-Range` rotation (`200 OK`) or a server ignoring `Range`.
            if status == StatusCode::OK {
                if if_range_val.is_some()
                    && (start_byte > 0 || self.segment.index > 0 || self.coordinator.is_some())
                {
                    return Err(BarqBeamError::LinkExpired {
                        status: 412,
                        url: self.url.clone(),
                    });
                }
                if start_byte > 0 {
                    if self.coordinator.is_some() || self.segment.index > 0 {
                        return Err(BarqBeamError::ResumeNotSupported);
                    }
                    warn!(
                        "Server returned 200 OK instead of 206 for resume offset {}; restarting stream at byte 0",
                        start_byte
                    );
                    let dropped = self.segment.downloaded;
                    self.segment.downloaded = 0;
                    if dropped > 0 {
                        let _ = self.downloaded_bytes.fetch_update(
                            Ordering::AcqRel,
                            Ordering::Acquire,
                            |cur| Some(cur.saturating_sub(dropped)),
                        );
                    }
                    let file_trim = Arc::clone(&std_file);
                    tokio::task::spawn_blocking(move || file_trim.set_len(0))
                        .await
                        .map_err(|e| BarqBeamError::Unknown(format!("Truncate panic: {}", e)))??;
                } else if self.segment.index > 0 || self.coordinator.is_some() {
                    return Err(BarqBeamError::ResumeNotSupported);
                }
            }

            if unknown_size {
                if let Some(content_range) = response.headers().get(reqwest::header::CONTENT_RANGE) {
                    if let Ok(range_str) = content_range.to_str() {
                        if let Some(total) = range_str.split('/').last() {
                            if total != "*" {
                                if let Ok(total_size) = total.parse::<u64>() {
                                    info!(
                                        "Got total size from Content-Range: {} bytes",
                                        total_size
                                    );
                                    self.segment.end = total_size.saturating_sub(1);
                                    discovered_size = Some(total_size);
                                }
                            }
                        }
                    }
                }

                if self.segment.end == u64::MAX {
                    if let Some(content_length) =
                        response.headers().get(reqwest::header::CONTENT_LENGTH)
                    {
                        if let Ok(len_str) = content_length.to_str() {
                            if let Ok(len) = len_str.parse::<u64>() {
                                let total = if start_byte > 0 && status == StatusCode::PARTIAL_CONTENT {
                                    start_byte + len
                                } else {
                                    len
                                };
                                info!(
                                    "Got total size from Content-Length: {} bytes",
                                    total
                                );
                                self.segment.end = total.saturating_sub(1);
                                discovered_size = Some(total);
                            }
                        }
                    }
                }
            }

            let mut stream = response.bytes_stream();
            let mut last_db_update = tokio::time::Instant::now();
            let mut last_event_emit = tokio::time::Instant::now();
            let mut should_reconnect = false;

            loop {
                if self.cancelled.load(Ordering::Acquire) {
                    self.flush_write_buf(&std_file, &mut write_buf).await?;
                    Self::sync_file_data(&std_file).await?;
                    self.save_progress().await?;
                    if let Some(ref coord) = self.coordinator {
                        coord.mark_finished(self.segment.index);
                    }
                    return Err(BarqBeamError::Cancelled);
                }

                if self.paused.load(Ordering::Acquire) {
                    self.flush_write_buf(&std_file, &mut write_buf).await?;
                    Self::sync_file_data(&std_file).await?;
                    self.save_progress().await?;
                    if let Some(ref coord) = self.coordinator {
                        coord.mark_finished(self.segment.index);
                    }
                    return Err(BarqBeamError::Paused);
                }

                // If another worker stole part of our tail while we were idle/streaming, stop once reached.
                let live_end = self.current_end();
                self.segment.end = live_end;
                let logical_pos = self
                    .segment
                    .start
                    .saturating_add(self.segment.downloaded)
                    .saturating_add(write_buf.len() as u64);
                if live_end != u64::MAX && logical_pos > live_end {
                    break;
                }

                let next_item = match timeout(STALL_READ_TIMEOUT, stream.next()).await {
                    Ok(item) => item,
                    Err(_) => {
                        stall_reconnects += 1;
                        warn!(
                            "Segment {} stalled for {}s (reconnect {}/{})",
                            self.segment.index,
                            STALL_READ_TIMEOUT.as_secs(),
                            stall_reconnects,
                            MAX_STALL_RECONNECTS
                        );
                        self.flush_write_buf(&std_file, &mut write_buf).await?;
                        Self::sync_file_data(&std_file).await?;
                        self.save_progress().await?;
                        if stall_reconnects <= MAX_STALL_RECONNECTS {
                            should_reconnect = true;
                            break;
                        }
                        if let Some(ref coord) = self.coordinator {
                            coord.mark_finished(self.segment.index);
                        }
                        return Err(BarqBeamError::Timeout);
                    }
                };

                let Some(chunk_result) = next_item else {
                    // Clean EOF on stream.
                    break;
                };

                let chunk = chunk_result?;
                stall_reconnects = 0;

                if chunk.is_empty() {
                    continue;
                }

                let current_pos = self
                    .segment
                    .start
                    .saturating_add(self.segment.downloaded)
                    .saturating_add(write_buf.len() as u64);
                let chunk_len = chunk.len() as u64;

                let allowed_len = if let Some(ref coord) = self.coordinator {
                    coord.claim_bytes(self.segment.index, current_pos, chunk_len)
                } else {
                    chunk_len
                };

                if allowed_len == 0 {
                    // Boundary was trimmed by a stealer down to our cursor.
                    break;
                }

                let slice = &chunk[..allowed_len as usize];
                self.rate_limiter.acquire(allowed_len).await;
                write_buf.extend_from_slice(slice);
                self.downloaded_bytes.fetch_add(allowed_len, Ordering::AcqRel);

                if write_buf.len() >= WRITE_BUFFER_BYTES {
                    self.flush_write_buf(&std_file, &mut write_buf).await?;
                }

                if last_event_emit.elapsed().as_millis() >= 300 {
                    let reported = self.segment.downloaded.saturating_add(write_buf.len() as u64);
                    let _ = self.event_tx.send(CoreEvent::SegmentProgress {
                        download_id: self.download_id,
                        segment_index: self.segment.index,
                        downloaded: reported,
                    });
                    last_event_emit = tokio::time::Instant::now();
                }

                if last_db_update.elapsed().as_secs() >= 2 {
                    self.flush_write_buf(&std_file, &mut write_buf).await?;
                    Self::sync_file_data(&std_file).await?;
                    self.save_progress().await?;
                    if let Some(ref adaptive) = self.adaptive {
                        let delta = self.segment.downloaded.saturating_sub(adaptive_window_bytes);
                        if delta > 0 {
                            adaptive.record_success(delta);
                            adaptive_window_bytes = self.segment.downloaded;
                        }
                    }
                    last_db_update = tokio::time::Instant::now();
                }

                // Stop immediately if we hit a shortened/known inclusive boundary.
                let updated_end = self.current_end();
                self.segment.end = updated_end;
                let after_pos = self
                    .segment
                    .start
                    .saturating_add(self.segment.downloaded)
                    .saturating_add(write_buf.len() as u64);
                if updated_end != u64::MAX && after_pos > updated_end {
                    break;
                }
            }

            // Flush any buffered tail bytes from this connection before checking completion or reconnecting.
            self.flush_write_buf(&std_file, &mut write_buf).await?;
            self.segment.end = self.current_end();

            if should_reconnect {
                continue;
            }

            let final_pos = self.segment.start.saturating_add(self.segment.downloaded);
            let known_end = self.segment.end;
            if known_end != u64::MAX && final_pos <= known_end {
                // Unexpected early EOF before reaching inclusive `end` — try clean transparent reconnect.
                stall_reconnects += 1;
                if stall_reconnects <= MAX_STALL_RECONNECTS {
                    warn!(
                        "Segment {} closed early at {} / {} (reconnect {}/{})",
                        self.segment.index,
                        final_pos,
                        known_end + 1,
                        stall_reconnects,
                        MAX_STALL_RECONNECTS
                    );
                    Self::sync_file_data(&std_file).await?;
                    self.save_progress().await?;
                    continue;
                }
                if let Some(ref coord) = self.coordinator {
                    coord.mark_finished(self.segment.index);
                }
                return Err(BarqBeamError::Unknown(format!(
                    "Segment {} stream ended early at {} of {} bytes",
                    self.segment.index,
                    final_pos,
                    known_end + 1
                )));
            }

            break;
        }

        // Release file handle before final rename on Windows (Arc drop after sync/cleanup).
        let file_sync = Arc::clone(&std_file);
        tokio::task::spawn_blocking(move || file_sync.sync_data())
            .await
            .map_err(|e| BarqBeamError::Unknown(format!("sync_data panic: {}", e)))??;
        drop(std_file);

        self.segment.complete = true;
        self.save_progress().await?;
        if let Some(ref coord) = self.coordinator {
            coord.mark_finished(self.segment.index);
        }

        let _ = self.event_tx.send(CoreEvent::SegmentProgress {
            download_id: self.download_id,
            segment_index: self.segment.index,
            downloaded: self.segment.downloaded,
        });

        info!(
            "Segment {} complete ({} bytes, range {}-{})",
            self.segment.index, self.segment.downloaded, self.segment.start, self.segment.end
        );

        Ok(SegmentResult {
            path: self.part_file_path,
            segment: self.segment,
            discovered_size,
        })
    }

    async fn save_progress(&self) -> Result<(), BarqBeamError> {
        self.db
            .update_segment_progress(
                self.download_id,
                self.segment.index,
                self.segment.downloaded,
                self.segment.complete,
            )
            .await?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue, CONTENT_ENCODING};

    #[test]
    fn test_pick_if_range_validator_prefers_strong_etag() {
        assert_eq!(
            pick_if_range_validator(Some("\"abc-123\""), Some("Wed, 21 Oct 2026 07:28:00 GMT")),
            Some("\"abc-123\"")
        );
        // Weak ETags cannot be used with strong If-Range per RFC 9110 §13.1.5
        assert_eq!(
            pick_if_range_validator(Some("W/\"weak\""), Some("Wed, 21 Oct 2026 07:28:00 GMT")),
            Some("Wed, 21 Oct 2026 07:28:00 GMT")
        );
        assert_eq!(pick_if_range_validator(Some("w/\"weak\""), None), None);
    }

    #[test]
    fn test_unsafe_content_encoding_guard() {
        let mut h = HeaderMap::new();
        assert!(!has_unsafe_content_encoding(&h));
        h.insert(CONTENT_ENCODING, HeaderValue::from_static("identity"));
        assert!(!has_unsafe_content_encoding(&h));
        h.insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        assert!(has_unsafe_content_encoding(&h));
        h.insert(CONTENT_ENCODING, HeaderValue::from_static("br"));
        assert!(has_unsafe_content_encoding(&h));
    }
}
