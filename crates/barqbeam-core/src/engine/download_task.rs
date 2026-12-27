//! Download task - coordinates direct random-access segment workers
//!
//! Preallocates `<destination>/<filename>.barqbeam`, coordinates dynamic work-stealing
//! across workers, persists range/ETag metadata, and atomically renames on completion.

use crate::engine::{
    apply_request_headers, classify_http_response, part_file_path_for, DownloadDatabase, RateLimiter,
    SegmentResult, SegmentWorker, WorkCoordinator,
};
use crate::error::BarqBeamError;
use barqbeam_types::{CoreEvent, Download, DownloadStatus, Segment, TempStorageSettings};
use reqwest::{Client, StatusCode};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::fs::OpenOptions;
use tokio::sync::broadcast;
use tokio::task::JoinSet;
use tracing::{error, info, warn};

/// Resolve the scratch directory for a download's partial segment files,
/// honoring the user's temp-storage policy.
///
/// This is the **single source of truth** for "where do in-progress parts
/// live" — both the active task and the delete/cleanup path go through here, so
/// changing the policy changes behavior everywhere at once. See
/// [`TempStorageSettings`] for the trade-offs behind each mode.
///
/// - `destination` is the download's target folder.
/// - `app_data_dir` is BarqBeam's per-user data directory (always on the system
///   disk).
/// - `size` is the total download size when known; the `auto` policy uses it to
///   decide whether the system disk can safely hold the scratch data.
///
/// Segment files inside the returned directory are namespaced by download id, so
/// a directory shared across downloads (appdata/custom) is safe for concurrent
/// use.
pub(crate) fn resolve_segment_cache_dir(
    policy: &TempStorageSettings,
    destination: &Path,
    app_data_dir: &Path,
    size: Option<u64>,
) -> PathBuf {
    let appdata_scratch = || app_data_dir.join("temp");
    let destination_scratch = || destination.join(".barqbeam-cache");

    match policy.mode.as_str() {
        // Keep partial data next to the final file, on the destination
        // filesystem. Best for huge files / external drives — it never fills the
        // system disk and keeps the merge on one volume. (Issue #7)
        "destination" => destination_scratch(),
        // Fast, fixed scratch on the system disk (the pre-1.11 behavior). Best
        // when the destination is a slow drive, e.g. an external HDD. (Issue #10)
        "appdata" => appdata_scratch(),
        // A user-picked folder (e.g. a fast SSD). Falls back to appdata if unset.
        "custom" => match &policy.custom_path {
            Some(p) if !p.as_os_str().is_empty() => p.clone(),
            _ => appdata_scratch(),
        },
        // "auto" (default): prefer the fast system-disk scratch, but fall back to
        // the destination when the system disk can't safely hold the download.
        // This fixes the slow-HDD regression (#10) for typical downloads without
        // reintroducing the system-disk-full failure on huge ones (#7).
        _ => {
            if appdata_has_room_for(app_data_dir, size) {
                appdata_scratch()
            } else {
                destination_scratch()
            }
        }
    }
}

/// Every directory a download's scratch files could plausibly live in under the
/// current policy. Used by the delete path to remove orphaned parts even if the
/// policy (or available free space, for `auto`) changed since the download
/// started. Order/dedup is best-effort; callers treat each as best-effort.
pub(crate) fn candidate_cache_dirs(
    policy: &TempStorageSettings,
    destination: &Path,
    app_data_dir: &Path,
) -> Vec<PathBuf> {
    let mut dirs = vec![
        destination.join(".barqbeam-cache"),
        app_data_dir.join("temp"),
    ];
    if let Some(p) = &policy.custom_path {
        if !p.as_os_str().is_empty() {
            dirs.push(p.clone());
        }
    }
    dirs.dedup();
    dirs
}

/// Whether the app-data (system disk) volume can comfortably hold `size` bytes
/// of scratch data. Unknown size is treated as "fits" (typical small/medium
/// files); if free space can't be determined we also err toward the system
/// disk, matching the long-standing pre-1.11 default. The `auto` destination
/// fallback exists for the genuinely-too-big case.
fn appdata_has_room_for(app_data_dir: &Path, size: Option<u64>) -> bool {
    let Some(size) = size else {
        return true;
    };
    // Keep ~1 GiB of headroom so a download never wedges the system disk.
    const HEADROOM: u64 = 1024 * 1024 * 1024;
    match fs2::available_space(app_data_dir) {
        Ok(available) => available >= size.saturating_add(HEADROOM),
        Err(_) => true,
    }
}

/// Compute initial adaptive segment count from file size and range support.
pub(crate) fn adaptive_segment_count(
    size: Option<u64>,
    supports_range: bool,
    configured_segments: u32,
) -> usize {
    if !supports_range {
        return 1;
    }
    let Some(total) = size else {
        return 1;
    };
    if total < 256 * 1024 {
        return 1;
    }
    let max_by_min_chunk = (total / (256 * 1024)).max(1) as usize;
    let user_cap = (configured_segments as usize).clamp(1, 32);
    let capped = if total < 4 * 1024 * 1024 {
        user_cap.min(4)
    } else {
        user_cap
    };
    capped.min(max_by_min_chunk).max(1)
}

/// A download task that manages multiple segment workers
pub struct DownloadTask {
    pub download: Download,
    #[allow(dead_code)]
    temp_dir: PathBuf,
    client: Client,
    rate_limiter: RateLimiter,
    db: DownloadDatabase,
    event_tx: broadcast::Sender<CoreEvent>,
    paused: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    total_downloaded: Arc<AtomicU64>,
    /// Number of segments to use for multi-segment downloads
    segment_count: u32,
    /// Maximum number of retries for failed segments
    max_retries: u32,
    /// Delay between retries in seconds
    retry_delay_secs: u32,
    /// Optional credentials for authenticated downloads
    credentials: Option<(String, String)>,
}

impl DownloadTask {
    /// Create a new download task.
    ///
    /// `temp_dir` is the resolved scratch directory for this download's partial
    /// segment files (see [`resolve_segment_cache_dir`]). The caller owns the
    /// policy decision so the task itself stays agnostic about *where* scratch
    /// lives.
    pub fn new(
        download: Download,
        temp_dir: PathBuf,
        client: Client,
        rate_limiter: RateLimiter,
        db: DownloadDatabase,
        event_tx: broadcast::Sender<CoreEvent>,
        paused: Arc<AtomicBool>,
        cancelled: Arc<AtomicBool>,
        segment_count: u32,
        max_retries: u32,
        retry_delay_secs: u32,
    ) -> Self {
        Self::new_with_credentials(
            download, temp_dir, client, rate_limiter, db, event_tx,
            paused, cancelled, segment_count, max_retries, retry_delay_secs, None,
        )
    }

    /// Create a new download task with credentials. See [`Self::new`] for the
    /// meaning of `temp_dir`.
    pub fn new_with_credentials(
        download: Download,
        temp_dir: PathBuf,
        client: Client,
        rate_limiter: RateLimiter,
        db: DownloadDatabase,
        event_tx: broadcast::Sender<CoreEvent>,
        paused: Arc<AtomicBool>,
        cancelled: Arc<AtomicBool>,
        segment_count: u32,
        max_retries: u32,
        retry_delay_secs: u32,
        credentials: Option<(String, String)>,
    ) -> Self {
        // Calculate total downloaded from segments if available, otherwise use download.downloaded
        let total_from_segments: u64 = download.segments.iter().map(|s| s.downloaded).sum();
        let initial_downloaded = if total_from_segments > 0 {
            total_from_segments
        } else {
            download.downloaded
        };
        let total_downloaded = Arc::new(AtomicU64::new(initial_downloaded));
        
        Self {
            download,
            temp_dir,
            client,
            rate_limiter,
            db,
            event_tx,
            paused,
            cancelled,
            total_downloaded,
            segment_count,
            max_retries,
            retry_delay_secs,
            credentials,
        }
    }
    
    /// Get the effective URL for downloading segments
    /// Uses final_url (after redirects) if available, otherwise the original url
    fn effective_url(&self) -> &str {
        self.download.final_url.as_deref().unwrap_or(&self.download.url)
    }
    
    /// Get the paused flag for external control
    pub fn paused(&self) -> Arc<AtomicBool> {
        self.paused.clone()
    }
    
    /// Get the cancelled flag for external control
    pub fn cancelled(&self) -> Arc<AtomicBool> {
        self.cancelled.clone()
    }
    
    /// Run the download task
    pub async fn run(mut self) -> Result<(), BarqBeamError> {
        info!("Starting download task for {}: {} with segment_count={}", 
              self.download.id, self.download.filename, self.segment_count);
        
        // Check for early pause/cancel
        if self.cancelled.load(Ordering::Acquire) {
            self.download.status = DownloadStatus::Cancelled;
            self.db.update_download_status(self.download.id, DownloadStatus::Cancelled, None).await?;
            self.emit_status_change(DownloadStatus::Cancelled, None).await;
            return Ok(());
        }
        if self.paused.load(Ordering::Acquire) {
            self.download.status = DownloadStatus::Paused;
            self.db.update_download_status(self.download.id, DownloadStatus::Paused, None).await?;
            self.emit_status_change(DownloadStatus::Paused, None).await;
            return Ok(());
        }
        
        // Update status to downloading
        self.download.status = DownloadStatus::Downloading;
        self.db.update_download_status(self.download.id, DownloadStatus::Downloading, None).await?;
        self.emit_status_change(DownloadStatus::Downloading, None).await;

        // Ensure destination folder exists before writing `<filename>.barqbeam` directly into it.
        if let Err(e) = tokio::fs::create_dir_all(&self.download.destination).await {
            error!(
                "Failed to create destination directory {:?}: {}",
                self.download.destination, e
            );
            return Err(BarqBeamError::Io(e));
        }

        let part_path = part_file_path_for(&self.download);

        // If DB has segment progress from an earlier run but `.barqbeam` is missing on disk,
        // reset segments cleanly so we never write holes into a sparse file.
        if !self.download.segments.is_empty()
            && self.download.segments.iter().any(|s| s.downloaded > 0)
            && !part_path.exists()
        {
            warn!(
                "Partial file {:?} missing for resumed download {}; resetting progress",
                part_path, self.download.id
            );
            for seg in &mut self.download.segments {
                seg.downloaded = 0;
                seg.complete = false;
            }
            self.download.downloaded = 0;
            self.total_downloaded.store(0, Ordering::Release);
            let _ = self.db.upsert_download(&self.download).await;
        }

        // Emit initial progress so UI shows current state immediately
        let initial_downloaded = self.total_downloaded.load(Ordering::Acquire);
        let _ = self.event_tx.send(CoreEvent::DownloadProgress {
            id: self.download.id,
            downloaded: initial_downloaded,
            total: self.download.size,
            speed: 0,
            eta: None,
        });

        let mut youtube_refreshed = false;
        let mut rotated_restarted = false;
        let mut single_stream_fallback = false;
        let transfer_result: Result<(), BarqBeamError> = loop {
            let attempt: Result<(), BarqBeamError> = async {
                if self.download.segments.is_empty() {
                    info!("No segments found, initializing...");
                    let supports_range = self.probe_url().await?;
                    self.download.supports_range = supports_range;

                    if self.cancelled.load(Ordering::Acquire) {
                        return Err(BarqBeamError::Cancelled);
                    }
                    if self.paused.load(Ordering::Acquire) {
                        return Err(BarqBeamError::Paused);
                    }

                    let adaptive_count = adaptive_segment_count(
                        self.download.size,
                        supports_range,
                        self.segment_count,
                    );

                    if adaptive_count > 1 {
                        self.download.segments = self.calculate_segments(adaptive_count);
                        info!("Initialized {} adaptive direct segments", adaptive_count);
                    } else {
                        let size = self.download.size.unwrap_or(u64::MAX);
                        self.download.segments = vec![Segment {
                            index: 0,
                            start: 0,
                            end: if size == u64::MAX || size == 0 {
                                u64::MAX
                            } else {
                                size - 1
                            },
                            downloaded: 0,
                            complete: false,
                        }];
                        info!("Initialized single segment (no range support or small file)");
                    }

                    self.db.upsert_download(&self.download).await?;
                    let _ = self.event_tx.send(CoreEvent::DownloadUpdated {
                        download: self.download.clone(),
                    });
                }

                if let Some(total_size) = self.download.size {
                    if total_size > 0 {
                        let file = OpenOptions::new()
                            .create(true)
                            .write(true)
                            .read(true)
                            .open(&part_path)
                            .await?;
                        let meta = file.metadata().await?;
                        if meta.len() != total_size {
                            file.set_len(total_size).await?;
                        }
                        drop(file);
                    }
                }

                let all_complete = self.download.segments.iter().all(|s| s.complete);
                if all_complete {
                    info!("All segments already complete, skipping directly to finalize");
                    return Ok(());
                }

                let allow_work_stealing = self.download.supports_range
                    && self.segment_count > 1
                    && self.download.size.unwrap_or(0) >= 512 * 1024;

                if self.download.segments.len() == 1 && !allow_work_stealing {
                    self.download_single_segment(&part_path).await
                } else {
                    self.download_multi_segment(&part_path).await
                }
            }
            .await;

            match attempt {
                Err(BarqBeamError::LinkExpired { status, .. })
                | Err(BarqBeamError::ServerError { status: status @ 403, .. })
                    if !youtube_refreshed
                        && crate::media::youtube::is_googlevideo_playback_url(&self.download.url) =>
                {
                    // Guard against racing with an explicit user pause/cancel.
                    if self.paused.load(Ordering::Acquire) {
                        break Err(BarqBeamError::Paused);
                    }
                    if let Ok(Some(latest)) = self.db.load_download(self.download.id).await {
                        if latest.status == DownloadStatus::Cancelled {
                            break Err(BarqBeamError::Cancelled);
                        }
                        if latest.status == DownloadStatus::Paused {
                            break Err(BarqBeamError::Paused);
                        }
                        self.download.segments = latest.segments;
                        self.download.downloaded = latest.downloaded;
                        self.total_downloaded.store(latest.downloaded, Ordering::Release);
                    }

                    if let Some((fresh_url, fresh_headers)) =
                        crate::media::youtube::refresh_direct_youtube_url(
                            &self.client,
                            &self.download.url,
                            self.download.page_url.as_deref(),
                            self.download.size,
                        )
                        .await
                    {
                        info!(
                            "Auto-refreshed expired YouTube URL mid-task for {} (HTTP {})",
                            self.download.filename, status
                        );
                        youtube_refreshed = true;
                        self.download.url = fresh_url;
                        self.download.final_url = None;
                        self.download.error = None;
                        self.download.headers = Some(crate::media::youtube::merge_headers_ci(
                            self.download.headers.take(),
                            fresh_headers,
                        ));
                        self.cancelled.store(false, Ordering::Release);
                        let _ = self.db.upsert_download(&self.download).await;
                        let _ = self.event_tx.send(CoreEvent::DownloadUpdated {
                            download: self.download.clone(),
                        });
                        continue;
                    }
                    break attempt;
                }
                Err(BarqBeamError::LinkExpired { status: 412, .. }) if !rotated_restarted => {
                    if self.paused.load(Ordering::Acquire) {
                        break Err(BarqBeamError::Paused);
                    }
                    warn!(
                        "Origin file rotated (HTTP 412 / If-Range mismatch) for {}; restarting cleanly from byte 0",
                        self.download.filename
                    );
                    rotated_restarted = true;
                    let _ = tokio::fs::remove_file(&part_path).await;
                    self.download.segments.clear();
                    self.download.etag = None;
                    self.download.last_modified = None;
                    self.download.size = None;
                    self.download.downloaded = 0;
                    self.total_downloaded.store(0, Ordering::Release);
                    self.cancelled.store(false, Ordering::Release);
                    let _ = self.db.upsert_download(&self.download).await;
                    let _ = self.event_tx.send(CoreEvent::DownloadUpdated {
                        download: self.download.clone(),
                    });
                    continue;
                }
                Err(BarqBeamError::ResumeNotSupported) if !single_stream_fallback => {
                    if self.paused.load(Ordering::Acquire) {
                        break Err(BarqBeamError::Paused);
                    }
                    warn!(
                        "Server ignored Range / served compressed partial body for {}; falling back to clean single stream",
                        self.download.filename
                    );
                    single_stream_fallback = true;
                    let _ = tokio::fs::remove_file(&part_path).await;
                    let total_end = self
                        .download
                        .size
                        .filter(|&s| s > 0)
                        .map(|s| s - 1)
                        .unwrap_or(u64::MAX);
                    self.download.supports_range = false;
                    self.download.segments = vec![Segment {
                        index: 0,
                        start: 0,
                        end: total_end,
                        downloaded: 0,
                        complete: false,
                    }];
                    self.download.downloaded = 0;
                    self.total_downloaded.store(0, Ordering::Release);
                    self.cancelled.store(false, Ordering::Release);
                    let _ = self.db.upsert_download(&self.download).await;
                    let _ = self.event_tx.send(CoreEvent::DownloadUpdated {
                        download: self.download.clone(),
                    });
                    continue;
                }
                other => break other,
            }
        };

        if let Err(e) = transfer_result {
            if matches!(e, BarqBeamError::Paused) {
                info!("Download paused: {}", self.download.filename);
                return Ok(());
            } else if matches!(e, BarqBeamError::Cancelled) {
                info!("Download cancelled: {}", self.download.filename);
                self.download.status = DownloadStatus::Cancelled;
                self.db
                    .update_download_status(self.download.id, DownloadStatus::Cancelled, None)
                    .await?;
                self.emit_status_change(DownloadStatus::Cancelled, None).await;
                return Ok(());
            } else if matches!(e, BarqBeamError::LinkExpired { .. }) {
                warn!("Download link expired: {} - {}", self.download.filename, e);
                self.download.status = DownloadStatus::ExpiredLink;
                let msg = e.to_string();
                self.download.error = Some(msg.clone());
                self.db
                    .update_download_status(
                        self.download.id,
                        DownloadStatus::ExpiredLink,
                        Some(msg.clone()),
                    )
                    .await?;
                self.emit_status_change(DownloadStatus::ExpiredLink, Some(msg))
                    .await;
                return Err(e);
            } else {
                if let BarqBeamError::AuthenticationRequired {
                    ref domain,
                    ref url,
                    status,
                } = e
                {
                    info!("Download requires authentication for domain: {}", domain);
                    let _ = self.event_tx.send(CoreEvent::CredentialRequired {
                        download_id: self.download.id,
                        domain: domain.clone(),
                        url: url.clone(),
                        status_code: status,
                    });
                }

                error!("Download failed: {} - {}", self.download.filename, e);
                self.download.status = DownloadStatus::Failed;
                let error_msg = e.to_string();
                self.download.error = Some(error_msg.clone());
                self.db
                    .update_download_status(
                        self.download.id,
                        DownloadStatus::Failed,
                        Some(error_msg.clone()),
                    )
                    .await?;
                self.emit_status_change(DownloadStatus::Failed, Some(error_msg))
                    .await;
                return Err(e);
            }
        }

        info!("All segments complete, finalizing atomically...");
        let final_len = self.finalize_file(&part_path).await?;

        let mut total_downloaded: u64 = 0;
        for segment in &mut self.download.segments {
            segment.complete = true;
            if segment.is_unknown_size() && final_len > 0 {
                segment.downloaded = final_len;
                segment.end = segment.start.saturating_add(final_len).saturating_sub(1);
            }
            total_downloaded = total_downloaded.saturating_add(segment.downloaded);
        }

        if self.download.size.is_none() && final_len > 0 {
            self.download.size = Some(final_len);
            info!("Final download size determined: {} bytes", final_len);
        }

        self.download.status = DownloadStatus::Completed;
        self.download.downloaded = final_len.max(total_downloaded).max(self.download.size.unwrap_or(0));

        self.db.upsert_download(&self.download).await?;
        self.db
            .update_download_status(self.download.id, DownloadStatus::Completed, None)
            .await?;
        self.emit_status_change(DownloadStatus::Completed, None).await;

        let _ = self.event_tx.send(CoreEvent::DownloadUpdated {
            download: self.download.clone(),
        });

        info!("Download completed: {}", self.download.filename);
        Ok(())
    }

    /// Download with a single segment directly into `<destination>/<filename>.barqbeam`.
    async fn download_single_segment(&mut self, part_path: &Path) -> Result<(), BarqBeamError> {
        let segment = self.download.segments[0].clone();

        if segment.complete {
            return Ok(());
        }

        let url = self.effective_url().to_string();
        let worker = SegmentWorker::new_direct(
            self.download.id,
            segment,
            url,
            part_path.to_path_buf(),
            self.client.clone(),
            self.rate_limiter.clone(),
            self.db.clone(),
            self.event_tx.clone(),
            self.paused.clone(),
            self.cancelled.clone(),
            self.total_downloaded.clone(),
            self.credentials.clone(),
            self.download.cookies.clone(),
            self.download.headers.clone(),
            None,
            None,
            self.download.downloaded,
        )
        .with_validators(
            self.download.etag.clone(),
            self.download.last_modified.clone(),
        );

        let progress_handle = self.spawn_progress_reporter();
        let result = worker.run().await;

        self.cancelled.store(true, Ordering::Release);
        let _ = progress_handle.await;

        match result {
            Ok(segment_result) => {
                self.download.segments[0] = segment_result.segment;
                if let Some(size) = segment_result.discovered_size {
                    self.download.size = Some(size);
                    if !self.download.segments.is_empty() && self.download.segments[0].end == u64::MAX {
                        self.download.segments[0].end = size.saturating_sub(1);
                    }
                    self.db.upsert_download(&self.download).await?;
                    let _ = self.event_tx.send(CoreEvent::DownloadUpdated {
                        download: self.download.clone(),
                    });
                    info!(
                        "Updated download size to {} bytes (discovered during download)",
                        size
                    );
                }
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// Download with multiple parallel segments + dynamic half-range work stealing.
    async fn download_multi_segment(&mut self, part_path: &Path) -> Result<(), BarqBeamError> {
        let mut retry_counts: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
        let coordinator = WorkCoordinator::new(&self.download.segments);
        let adaptive = Arc::new(crate::engine::AdaptiveConcurrency::new(self.segment_count as usize));
        let progress_handle = self.spawn_progress_reporter();

        let mut segments_to_download: Vec<Segment> = self
            .download
            .segments
            .iter()
            .filter(|s| !s.complete)
            .cloned()
            .collect();

        if segments_to_download.is_empty() {
            self.cancelled.store(true, Ordering::Release);
            let _ = progress_handle.await;
            return Ok(());
        }

        let spawn_worker_on = |join_set: &mut JoinSet<(u32, Result<SegmentResult, BarqBeamError>)>,
                               seg: Segment,
                               end_atomic: Arc<AtomicU64>,
                               url: String| {
            let worker = SegmentWorker::new_direct(
                self.download.id,
                seg.clone(),
                url,
                part_path.to_path_buf(),
                self.client.clone(),
                self.rate_limiter.clone(),
                self.db.clone(),
                self.event_tx.clone(),
                self.paused.clone(),
                self.cancelled.clone(),
                self.total_downloaded.clone(),
                self.credentials.clone(),
                self.download.cookies.clone(),
                self.download.headers.clone(),
                Some(coordinator.clone()),
                Some(end_atomic),
                self.download.downloaded,
            )
            .with_adaptive(adaptive.clone())
            .with_validators(
                self.download.etag.clone(),
                self.download.last_modified.clone(),
            );
            let segment_index = seg.index;
            join_set.spawn(async move {
                let result = worker.run().await;
                (segment_index, result)
            });
        };

        loop {
            if segments_to_download.is_empty() {
                break;
            }

            let mut join_set: JoinSet<(u32, Result<SegmentResult, BarqBeamError>)> = JoinSet::new();
            let url = self.effective_url().to_string();

            for segment in &segments_to_download {
                let end_atomic = coordinator.register_segment(segment);
                spawn_worker_on(&mut join_set, segment.clone(), end_atomic, url.clone());
            }

            let mut failed_segments: Vec<Segment> = Vec::new();
            let mut was_paused = false;
            let mut was_cancelled = false;

            while let Some(result) = join_set.join_next().await {
                match result {
                    Ok((segment_idx, Ok(segment_result))) => {
                        info!("Segment {} completed", segment_idx);
                        if let Some(existing) = self
                            .download
                            .segments
                            .iter_mut()
                            .find(|s| s.index == segment_idx)
                        {
                            *existing = segment_result.segment.clone();
                        }

                        if !self.paused.load(Ordering::Acquire)
                            && !self.cancelled.load(Ordering::Acquire)
                        {
                            if let Some((donor_idx, trimmed_end, child_seg, child_end_atomic)) =
                                coordinator.steal_work()
                            {
                                info!(
                                    "Work-stealing: seg {} completed -> stealing [{}-{}] from seg {} as seg {}",
                                    segment_idx,
                                    child_seg.start,
                                    child_seg.end,
                                    donor_idx,
                                    child_seg.index
                                );
                                if let Some(donor) = self
                                    .download
                                    .segments
                                    .iter_mut()
                                    .find(|s| s.index == donor_idx)
                                {
                                    donor.end = trimmed_end;
                                }
                                self.download.segments.push(child_seg.clone());
                                if let Err(e) = self
                                    .db
                                    .record_segment_split(
                                        self.download.id,
                                        donor_idx,
                                        trimmed_end,
                                        &child_seg,
                                    )
                                    .await
                                {
                                    warn!("Failed persisting work-steal split: {}", e);
                                }
                                let _ = self.event_tx.send(CoreEvent::DownloadUpdated {
                                    download: self.download.clone(),
                                });
                                spawn_worker_on(
                                    &mut join_set,
                                    child_seg,
                                    child_end_atomic,
                                    url.clone(),
                                );
                            }
                        }
                    }
                    Ok((_, Err(BarqBeamError::Paused))) => {
                        self.paused.store(true, Ordering::Release);
                        was_paused = true;
                    }
                    Ok((_, Err(BarqBeamError::Cancelled))) => {
                        self.cancelled.store(true, Ordering::Release);
                        was_cancelled = true;
                    }
                    Ok((_, Err(e @ BarqBeamError::LinkExpired { .. })))
                    | Ok((_, Err(e @ BarqBeamError::AuthenticationRequired { .. })))
                    | Ok((_, Err(e @ BarqBeamError::ResumeNotSupported)))
                    | Ok((_, Err(e @ BarqBeamError::ServerError { status: 403, .. }))) => {
                        self.cancelled.store(true, Ordering::Release);
                        let _ = progress_handle.await;
                        return Err(e);
                    }
                    Ok((segment_idx, Err(e))) => {
                        let retry_count = retry_counts.entry(segment_idx).or_insert(0);
                        *retry_count += 1;

                        if *retry_count <= self.max_retries {
                            warn!(
                                "Segment {} failed (attempt {}/{}): {}. Will retry.",
                                segment_idx, retry_count, self.max_retries, e
                            );
                            if let Ok(Some(fresh)) = self.db.load_download(self.download.id).await {
                                if let Some(fresh_seg) =
                                    fresh.segments.into_iter().find(|s| s.index == segment_idx)
                                {
                                    if let Some(local_seg) = self
                                        .download
                                        .segments
                                        .iter_mut()
                                        .find(|s| s.index == segment_idx)
                                    {
                                        *local_seg = fresh_seg.clone();
                                    }
                                    failed_segments.push(fresh_seg);
                                    continue;
                                }
                            }
                            if let Some(seg) = self
                                .download
                                .segments
                                .iter()
                                .find(|s| s.index == segment_idx)
                            {
                                failed_segments.push(seg.clone());
                            }
                        } else {
                            error!(
                                "Segment {} failed after {} attempts: {}",
                                segment_idx, self.max_retries, e
                            );
                            self.cancelled.store(true, Ordering::Release);
                            let _ = progress_handle.await;
                            return Err(e);
                        }
                    }
                    Err(e) => {
                        error!("Segment task panicked: {}", e);
                        self.cancelled.store(true, Ordering::Release);
                        let _ = progress_handle.await;
                        return Err(BarqBeamError::Unknown(format!("Segment task panicked: {}", e)));
                    }
                }
            }

            if was_paused {
                self.cancelled.store(true, Ordering::Release);
                let _ = progress_handle.await;
                return Err(BarqBeamError::Paused);
            }

            if was_cancelled {
                self.cancelled.store(true, Ordering::Release);
                let _ = progress_handle.await;
                return Err(BarqBeamError::Cancelled);
            }

            if !failed_segments.is_empty() {
                info!(
                    "Retrying {} failed segments after {} seconds delay...",
                    failed_segments.len(),
                    self.retry_delay_secs
                );
                tokio::time::sleep(tokio::time::Duration::from_secs(
                    self.retry_delay_secs as u64,
                ))
                .await;

                if self.cancelled.load(Ordering::Acquire) {
                    let _ = progress_handle.await;
                    return Err(BarqBeamError::Cancelled);
                }
                if self.paused.load(Ordering::Acquire) {
                    let _ = progress_handle.await;
                    return Err(BarqBeamError::Paused);
                }

                segments_to_download = failed_segments;
            } else {
                segments_to_download.clear();
            }
        }

        self.cancelled.store(true, Ordering::Release);
        let _ = progress_handle.await;
        Ok(())
    }
    
    /// Spawn a background task to report progress periodically
    fn spawn_progress_reporter(&self) -> tokio::task::JoinHandle<()> {
        let download_id = self.download.id;
        let total_size = self.download.size;
        let total_downloaded = self.total_downloaded.clone();
        let cancelled = self.cancelled.clone();
        let paused = self.paused.clone();
        let event_tx = self.event_tx.clone();
        let db = self.db.clone();
        
        tokio::spawn(async move {
            // Rolling speed calculation with exponential moving average
            // Use a sliding window for more stable measurements
            let mut speed_samples: Vec<f64> = Vec::with_capacity(10);
            let mut last_downloaded = total_downloaded.load(Ordering::Acquire);
            let mut last_time = std::time::Instant::now();
            let mut smoothed_speed: f64 = 0.0;
            let alpha = 0.15; // Lower alpha = smoother speed display (was 0.3)
            let mut last_db_save = std::time::Instant::now();
            
            while !cancelled.load(Ordering::Acquire) {
                // Update every 500ms for smooth UI without flooding
                tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
                
                // Skip if paused
                if paused.load(Ordering::Acquire) {
                    last_time = std::time::Instant::now();
                    last_downloaded = total_downloaded.load(Ordering::Acquire);
                    speed_samples.clear();
                    smoothed_speed = 0.0;
                    continue;
                }
                
                let now = std::time::Instant::now();
                let downloaded = total_downloaded.load(Ordering::Acquire);
                let elapsed = now.duration_since(last_time).as_secs_f64();
                
                // Calculate instant speed
                let instant_speed = if elapsed > 0.0 {
                    (downloaded.saturating_sub(last_downloaded)) as f64 / elapsed
                } else {
                    0.0
                };
                
                // Store sample in sliding window (last 10 samples = 5 seconds)
                speed_samples.push(instant_speed);
                if speed_samples.len() > 10 {
                    speed_samples.remove(0);
                }
                
                // Use windowed average combined with EMA for stability
                let window_avg = if !speed_samples.is_empty() {
                    speed_samples.iter().sum::<f64>() / speed_samples.len() as f64
                } else {
                    instant_speed
                };
                
                // Apply exponential moving average to windowed average for smooth speed
                smoothed_speed = alpha * window_avg + (1.0 - alpha) * smoothed_speed;
                let speed = smoothed_speed as u64;
                
                // Calculate ETA
                let eta = if speed > 0 && total_size.is_some() {
                    let remaining = total_size.unwrap().saturating_sub(downloaded);
                    Some(remaining / speed)
                } else {
                    None
                };
                
                // Emit progress event
                let _ = event_tx.send(CoreEvent::DownloadProgress {
                    id: download_id,
                    downloaded,
                    total: total_size,
                    speed,
                    eta,
                });
                
                // Save to DB every 5 seconds
                if last_db_save.elapsed().as_secs() >= 5 {
                    let _ = db.update_download_progress(download_id, downloaded).await;
                    last_db_save = std::time::Instant::now();
                }
                
                last_downloaded = downloaded;
                last_time = now;
            }
        })
    }
    
    /// Probe URL to determine if range requests are supported and capture ETag / Last-Modified.
    /// Uses HEAD first. Many hosts reject HEAD with 401/403/405 while serving normal browser
    /// GET downloads, so a rejected HEAD is verified with a 1-byte ranged GET before failing.
    async fn probe_url(&mut self) -> Result<bool, BarqBeamError> {
        let mut request = self.client.head(&self.download.url);
        request = apply_request_headers(
            request,
            self.credentials.as_ref(),
            self.download.cookies.as_deref(),
            self.download.headers.as_ref(),
        );

        let head_response = request.send().await?;
        let head_status = head_response.status();

        // Browsers only issue GET requests. Verify a rejected HEAD (403/405/...) with a
        // 1-byte ranged GET so hosts that block HEAD do not look like download failures.
        let (response, probed_with_get) = if head_status.is_success() {
            (head_response, false)
        } else {
            info!(
                "HEAD probe returned HTTP {} — verifying with ranged GET",
                head_status
            );
            let mut range_req = self
                .client
                .get(&self.download.url)
                .header(reqwest::header::RANGE, "bytes=0-0");
            range_req = apply_request_headers(
                range_req,
                self.credentials.as_ref(),
                self.download.cookies.as_deref(),
                self.download.headers.as_ref(),
            );
            let range_response = range_req.send().await?;
            let range_status = range_response.status();
            if !range_status.is_success() && range_status != StatusCode::PARTIAL_CONTENT {
                return Err(classify_http_response(
                    range_response,
                    &self.download.url,
                    self.download.downloaded,
                    "Failed probing download URL",
                )
                .await);
            }
            (range_response, true)
        };
        let status = response.status();

        let mut supports_range = response
            .headers()
            .get(reqwest::header::ACCEPT_RANGES)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.eq_ignore_ascii_case("bytes"))
            .unwrap_or(false);
        if status == StatusCode::PARTIAL_CONTENT {
            supports_range = true;
        }

        let head_etag = response
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let head_lm = response
            .headers()
            .get(reqwest::header::LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());

        if let (Some(old_etag), Some(new_etag)) =
            (self.download.etag.as_deref(), head_etag.as_deref())
        {
            if self.download.downloaded > 0 && old_etag != new_etag {
                return Err(BarqBeamError::LinkExpired {
                    status: 412,
                    url: self.download.url.clone(),
                });
            }
        }
        if head_etag.is_some() {
            self.download.etag = head_etag;
        }
        if head_lm.is_some() {
            self.download.last_modified = head_lm;
        }

        if self.download.size.is_none() {
            if status == StatusCode::PARTIAL_CONTENT {
                // Total size lives in Content-Range; Content-Length is only the ranged slice.
                self.download.size = response
                    .headers()
                    .get(reqwest::header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.split('/').last())
                    .and_then(|total| if total == "*" { None } else { total.parse().ok() });
            } else {
                self.download.size = response
                    .headers()
                    .get(reqwest::header::CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse().ok());
            }
        }

        let final_url = response.url().to_string();
        if final_url != self.download.url {
            self.download.final_url = Some(final_url);
        }

        if !probed_with_get && self.download.size.is_none() {
            let probe_url = self
                .download
                .final_url
                .clone()
                .unwrap_or_else(|| self.download.url.clone());
            info!(
                "HEAD omitted size/method ({}), probing partial GET on {}",
                status, probe_url
            );

            let mut range_req = self
                .client
                .get(&probe_url)
                .header(reqwest::header::RANGE, "bytes=0-0");
            range_req = apply_request_headers(
                range_req,
                self.credentials.as_ref(),
                self.download.cookies.as_deref(),
                self.download.headers.as_ref(),
            );

            match range_req.send().await {
                Ok(range_response) => {
                    let status = range_response.status();
                    if !status.is_success() && status != StatusCode::PARTIAL_CONTENT {
                        return Err(classify_http_response(
                            range_response,
                            &probe_url,
                            self.download.downloaded,
                            "Partial GET probe failed",
                        )
                        .await);
                    }

                    let get_etag = range_response
                        .headers()
                        .get(reqwest::header::ETAG)
                        .and_then(|v| v.to_str().ok())
                        .map(|s| s.to_string());
                    if get_etag.is_some() {
                        self.download.etag = get_etag;
                    }
                    let get_lm = range_response
                        .headers()
                        .get(reqwest::header::LAST_MODIFIED)
                        .and_then(|v| v.to_str().ok())
                        .map(|s| s.to_string());
                    if get_lm.is_some() {
                        self.download.last_modified = get_lm;
                    }

                    if status == StatusCode::PARTIAL_CONTENT {
                        supports_range = true;
                        if let Some(content_range) =
                            range_response.headers().get(reqwest::header::CONTENT_RANGE)
                        {
                            if let Ok(range_str) = content_range.to_str() {
                                if let Some(total) = range_str.split('/').last() {
                                    if total != "*" {
                                        if let Ok(total_size) = total.parse::<u64>() {
                                            self.download.size = Some(total_size);
                                            info!(
                                                "Got size from Content-Range: {} bytes",
                                                total_size
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    } else if status == StatusCode::OK {
                        if let Some(size) = range_response
                            .headers()
                            .get(reqwest::header::CONTENT_LENGTH)
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.parse().ok())
                        {
                            self.download.size = Some(size);
                        }
                        supports_range = false;
                    }
                }
                Err(e) => {
                    warn!(
                        "Partial GET probe failed: {} - continuing without size info",
                        e
                    );
                }
            }
        }

        Ok(supports_range)
    }
    
    /// Calculate segments for multi-segment download
    fn calculate_segments(&self, num_segments: usize) -> Vec<Segment> {
        let total_size = self.download.size.unwrap_or(0);
        
        if num_segments <= 1 || total_size < 1024 * 1024 {
            return vec![Segment {
                index: 0,
                start: 0,
                end: total_size.saturating_sub(1),
                downloaded: 0,
                complete: false,
            }];
        }
        
        let segment_size = total_size / num_segments as u64;
        let mut segments = Vec::new();
        
        for i in 0..num_segments {
            let start = i as u64 * segment_size;
            let end = if i == num_segments - 1 {
                total_size.saturating_sub(1)
            } else {
                (i as u64 + 1) * segment_size - 1
            };
            
            segments.push(Segment {
                index: i as u32,
                start,
                end,
                downloaded: 0,
                complete: false,
            });
        }
        
        segments
    }
    
    /// Zero-copy atomic finalization: rename `<filename>.barqbeam` directly to `<filename>`.
    async fn finalize_file(&self, part_path: &Path) -> Result<u64, BarqBeamError> {
        let final_path = self.download.destination.join(&self.download.filename);
        if !part_path.exists() {
            return Err(BarqBeamError::Unknown(format!(
                "Partial download file {:?} is missing",
                part_path
            )));
        }

        tokio::fs::create_dir_all(&self.download.destination).await?;

        let meta = tokio::fs::metadata(part_path).await?;
        let final_len = meta.len();

        let mut last_err = None;
        for attempt in 0..6 {
            match tokio::fs::rename(part_path, &final_path).await {
                Ok(_) => {
                    info!(
                        "Atomically finalized {:?} -> {:?} ({} bytes)",
                        part_path, final_path, final_len
                    );
                    return Ok(final_len);
                }
                Err(e) if attempt < 5 => {
                    last_err = Some(e);
                    tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;
                }
                Err(e) => {
                    last_err = Some(e);
                }
            }
        }

        Err(BarqBeamError::Io(last_err.unwrap_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::Other, "atomic rename failed")
        })))
    }
    
    /// Pause the download
    pub fn pause(&self) {
        self.paused.store(true, Ordering::Release);
        info!("Download {} paused", self.download.id);
    }
    
    /// Resume the download
    pub fn resume(&self) {
        self.paused.store(false, Ordering::Release);
        info!("Download {} resumed", self.download.id);
    }
    
    /// Cancel the download
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        info!("Download {} cancelled", self.download.id);
    }
    
    /// Check if paused
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }
    
    /// Check if cancelled
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
    
    /// Emit status change event
    async fn emit_status_change(&self, status: DownloadStatus, error: Option<String>) {
        let _ = self.event_tx.send(CoreEvent::DownloadStatusChanged {
            id: self.download.id,
            status,
            error,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(mode: &str, custom: Option<&str>) -> TempStorageSettings {
        TempStorageSettings {
            mode: mode.to_string(),
            custom_path: custom.map(PathBuf::from),
        }
    }

    #[test]
    fn destination_mode_uses_hidden_dir_beside_file() {
        let dir = resolve_segment_cache_dir(
            &policy("destination", None),
            Path::new("/mnt/usb/Movies"),
            Path::new("/home/u/.local/share/barqbeam"),
            Some(10),
        );
        assert_eq!(dir, PathBuf::from("/mnt/usb/Movies/.barqbeam-cache"));
    }

    #[test]
    fn appdata_mode_uses_system_temp() {
        let dir = resolve_segment_cache_dir(
            &policy("appdata", None),
            Path::new("/mnt/usb/Movies"),
            Path::new("/home/u/.local/share/barqbeam"),
            Some(10),
        );
        assert_eq!(dir, PathBuf::from("/home/u/.local/share/barqbeam/temp"));
    }

    #[test]
    fn custom_mode_uses_chosen_dir_but_falls_back_when_empty() {
        let dir = resolve_segment_cache_dir(
            &policy("custom", Some("/fast/ssd/scratch")),
            Path::new("/mnt/usb/Movies"),
            Path::new("/home/u/.local/share/barqbeam"),
            None,
        );
        assert_eq!(dir, PathBuf::from("/fast/ssd/scratch"));

        let fallback = resolve_segment_cache_dir(
            &policy("custom", None),
            Path::new("/mnt/usb/Movies"),
            Path::new("/home/u/.local/share/barqbeam"),
            None,
        );
        assert_eq!(fallback, PathBuf::from("/home/u/.local/share/barqbeam/temp"));
    }

    #[test]
    fn auto_uses_appdata_when_size_unknown() {
        // Unknown size is treated as "fits" → fast system-disk scratch.
        let dir = resolve_segment_cache_dir(
            &policy("auto", None),
            Path::new("/mnt/usb/Movies"),
            Path::new("/home/u/.local/share/barqbeam"),
            None,
        );
        assert_eq!(dir, PathBuf::from("/home/u/.local/share/barqbeam/temp"));
    }

    #[test]
    fn unknown_mode_is_treated_as_auto() {
        let dir = resolve_segment_cache_dir(
            &policy("something-else", None),
            Path::new("/mnt/usb/Movies"),
            Path::new("/home/u/.local/share/barqbeam"),
            None,
        );
        assert_eq!(dir, PathBuf::from("/home/u/.local/share/barqbeam/temp"));
    }

    #[test]
    fn candidate_dirs_cover_destination_appdata_and_custom() {
        let dirs = candidate_cache_dirs(
            &policy("custom", Some("/fast/ssd/scratch")),
            Path::new("/mnt/usb/Movies"),
            Path::new("/home/u/.local/share/barqbeam"),
        );
        assert!(dirs.contains(&PathBuf::from("/mnt/usb/Movies/.barqbeam-cache")));
        assert!(dirs.contains(&PathBuf::from("/home/u/.local/share/barqbeam/temp")));
        assert!(dirs.contains(&PathBuf::from("/fast/ssd/scratch")));
    }
}
