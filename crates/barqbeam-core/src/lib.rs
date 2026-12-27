//! BarqBeam Core - Robust Download Engine
//!
//! This crate provides a production-ready download manager with:
//! - Multi-segment parallel downloads (IDM-style)
//! - SQLite-based atomic persistence
//! - Token bucket rate limiting
//! - Crash-safe resume
//! - Clean pause/cancel/resume
//!
//! Architecture:
//! - Database-first (all state in SQLite)
//! - Segment workers write to temp files
//! - Temp files merged on completion
//! - Rate limiter shared across all downloads

mod engine;
mod error;
pub mod filename;
pub mod media;
pub mod playlist;
pub mod torrent;
pub mod zip_peek;
mod queue;
mod scheduler;
mod storage;

pub use engine::*;
pub use error::*;
pub use queue::*;
pub use scheduler::*;
pub use storage::*;

use barqbeam_types::{CoreEvent, Download, DownloadStatus, LinkInfo, Queue, QueueOptions, Settings, SiteCredential};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{broadcast, RwLock};
use tracing::{info, debug};
use uuid::Uuid;

/// User-Agent string used for all HTTP requests (shared constant).
const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

/// Check if a URL points to an HLS/DASH/SABR/MEGA streaming pipeline URL.
pub fn is_streaming_url(url: &str) -> bool {
    if crate::media::sabr::is_sabr_url(url) || crate::media::mega::is_mega_url(url) {
        return true;
    }
    let path = url.split('?').next().unwrap_or(url).to_lowercase();
    path.ends_with(".m3u8") || path.contains(".m3u8/")
        || path.ends_with(".mpd") || path.contains(".mpd/")
}

fn protocol_for_streaming_url(url: &str) -> barqbeam_types::MediaProtocol {
    if crate::media::sabr::is_sabr_url(url) || crate::media::mega::is_mega_url(url) {
        barqbeam_types::MediaProtocol::Direct
    } else if crate::media::pipeline::is_dash_url(url) {
        barqbeam_types::MediaProtocol::Dash
    } else {
        barqbeam_types::MediaProtocol::Hls
    }
}

/// Handle for an active HLS/DASH download task.
/// Holds an abort handle so we can forcefully kill ALL in-flight HTTP requests.
struct HlsTaskHandle {
    /// Set to true to signal the task should stop.
    cancel: Arc<AtomicBool>,
    /// Abort handle for the management tokio task. Calling abort() immediately
    /// cancels ALL child futures, including in-flight HTTP requests.
    abort_handle: tokio::task::AbortHandle,
}

/// The main BarqBeam core instance
#[derive(Clone)]
pub struct BarqBeamCore {
    /// Download manager (handles all download logic) - public for advanced access
    pub download_manager: Arc<DownloadManager>,
    /// Queue manager
    queue_manager: Arc<QueueManager>,
    /// Queue scheduler (runs background task for timed starts/stops)
    scheduler: Arc<QueueScheduler>,
    /// Legacy storage for queues (JSON files) - settings moved to SQLite
    storage: Arc<Storage>,
    /// Application settings (cached from SQLite)
    settings: Arc<RwLock<Settings>>,
    /// Event broadcaster
    event_tx: broadcast::Sender<CoreEvent>,
    /// Active HLS/DASH download tasks (keyed by download UUID).
    /// Used for pause/cancel — abort_handle kills all in-flight segment requests.
    hls_tasks: Arc<RwLock<HashMap<Uuid, HlsTaskHandle>>>,
    /// Lazy BitTorrent session manager (`librqbit`). Zero overhead until first torrent is added.
    pub torrent_manager: Arc<crate::torrent::TorrentManager>,
}

impl BarqBeamCore {
    /// Create a new BarqBeamCore instance
    pub async fn new(data_dir: PathBuf) -> Result<Self, BarqBeamError> {
        // Create event channel
        let (event_tx, _) = broadcast::channel(1000);
        
        // Initialize storage (for queues only - settings now in SQLite)
        let storage = Storage::new(data_dir.clone()).await?;
        
        // Initialize download manager (includes SQLite DB)
        let download_manager = Arc::new(DownloadManager::new(data_dir.clone(), event_tx.clone()).await?);
        
        // Load settings from SQLite database (single source of truth)
        let settings = download_manager.db().load_settings().await?;
        debug!("Loaded settings: default_segments={}", settings.default_segments);

        // Apply the temp-storage policy to the manager so downloads write their
        // scratch files to the user's chosen location (see TempStorageSettings).
        download_manager.set_temp_storage(settings.temp_storage.clone()).await;
        
        // Restore downloads from database (resets Downloading → Paused for crash recovery)
        let downloads = download_manager.restore_downloads().await?;
        info!("Restored {} downloads from database", downloads.len());
        
        // Initialize queue manager
        let queues = storage.load_queues().await?;
        let queue_manager = Arc::new(QueueManager::new(queues, event_tx.clone()));
        
        // Initialize scheduler
        let scheduler = Arc::new(QueueScheduler::new(queue_manager.clone(), event_tx.clone()));
        
        let torrent_manager = Arc::new(crate::torrent::TorrentManager::new(data_dir));

        let core = Self {
            download_manager,
            queue_manager,
            scheduler,
            storage: Arc::new(storage),
            settings: Arc::new(RwLock::new(settings)),
            event_tx,
            hls_tasks: Arc::new(RwLock::new(HashMap::new())),
            torrent_manager,
        };
        
        // Start the scheduler background task
        core.scheduler.start(core.clone()).await;
        
        // Start the queue auto-advance listener
        // This watches for download completions/failures and starts the next queued downloads
        core.start_queue_advance_listener();
        
        Ok(core)
    }
    
    /// Subscribe to core events
    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.event_tx.subscribe()
    }
    
    /// Emit an event
    pub fn emit(&self, event: CoreEvent) {
        let _ = self.event_tx.send(event);
    }
    
    /// Start a background listener that auto-advances queues when downloads complete/fail/cancel
    fn start_queue_advance_listener(&self) {
        let mut rx = self.event_tx.subscribe();
        let core = self.clone();
        
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(CoreEvent::DownloadStatusChanged { id, status, .. }) => {
                        // When a download completes, fails, expires, or is cancelled, try to start next in queue
                        if matches!(
                            status,
                            DownloadStatus::Completed
                                | DownloadStatus::Failed
                                | DownloadStatus::Cancelled
                                | DownloadStatus::ExpiredLink
                        ) {
                            // Look up the download's queue
                            if let Ok(Some(download)) = core.download_manager.db().load_download(id).await {
                                let queue_id = download.queue_id;
                                info!("Download {} finished with status {:?}, checking queue {} for next downloads", 
                                      id, status, queue_id);
                                if let Err(e) = core.queue_manager.try_start_next_downloads(core.clone(), queue_id).await {
                                    tracing::warn!("Failed to auto-advance queue {}: {}", queue_id, e);
                                }
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!("Queue advance listener lagged by {} messages", n);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        info!("Event channel closed, stopping queue advance listener");
                        break;
                    }
                    _ => {} // Ignore other events
                }
            }
        });
    }
    
    // ========================================================================
    // Download Operations
    // ========================================================================
    
    /// Get a unique filename in the destination directory
    /// If file exists or another download is using it, appends (1), (2), etc. until unique
    ///
    /// `exclude` is the download currently *being renamed*, so it is not treated
    /// as a collision with its own existing name.
    async fn get_unique_filename(
        destination: &PathBuf,
        filename: &str,
        db: &DownloadDatabase,
        exclude: Option<Uuid>,
    ) -> String {
        // Get all existing downloads in this destination
        let existing_downloads = db.load_all_downloads().await.unwrap_or_default();
        let existing_filenames: std::collections::HashSet<String> = existing_downloads
            .into_iter()
            .filter(|d| d.destination == *destination && Some(d.id) != exclude)
            .map(|d| d.filename)
            .collect();

        let full_path = destination.join(filename);
        if !full_path.exists() && !existing_filenames.contains(filename) {
            return filename.to_string();
        }

        // Split filename into stem and extension. Uses our own splitter rather
        // than `Path::extension`, which reads the `.1` of `app-v1.11.1` as an
        // extension and so produced names like `app-v1.11 (1).1`.
        let (stem, extension) = crate::filename::split_stem_ext(filename);

        // Try incrementing numbers until we find a unique name
        for i in 1..1000 {
            let new_filename = match extension {
                Some(ext) => format!("{} ({}).{}", stem, i, ext),
                None => format!("{} ({})", stem, i),
            };
            let new_path = destination.join(&new_filename);
            if !new_path.exists() && !existing_filenames.contains(&new_filename) {
                return new_filename;
            }
        }
        
        // Fallback: add UUID suffix
        let uuid_suffix = Uuid::new_v4().to_string().split('-').next().unwrap_or("").to_string();
        match extension {
            Some(ext) => format!("{}_{}.{}", stem, uuid_suffix, ext),
            None => format!("{}_{}", stem, uuid_suffix),
        }
    }

    /// Resolve a collision-free filename inside `destination`.
    ///
    /// Callers that override a download's name after it has been created (for
    /// example with a filename probed by the UI) should route it through here,
    /// otherwise two downloads can be pointed at the same file. Pass the
    /// download's own id as `exclude` so it does not collide with itself.
    pub async fn unique_filename(
        &self,
        destination: &PathBuf,
        filename: &str,
        exclude: Option<Uuid>,
    ) -> String {
        Self::get_unique_filename(destination, filename, self.download_manager.db(), exclude).await
    }

    /// Add a new download.
    ///
    /// When `auto_start` is true the download begins immediately.
    /// When false, it stays in `Queued` status until the user manually starts it.
    /// Streaming URLs (m3u8/mpd) are transparently redirected to the HLS/DASH pipeline.
    pub async fn add_download(
        &self,
        url: &str,
        destination: PathBuf,
        queue_id: Uuid,
        category_id: Option<Uuid>,
        cookies: Option<String>,
        auto_start: bool,
    ) -> Result<Download, BarqBeamError> {
        self.add_download_with_options(
            url,
            destination,
            queue_id,
            category_id,
            cookies,
            None,
            None,
            auto_start,
        )
        .await
    }

    /// Add a new download with optional captured HTTP headers and page URL.
    #[allow(clippy::too_many_arguments)]
    pub async fn add_download_with_options(
        &self,
        url: &str,
        destination: PathBuf,
        queue_id: Uuid,
        category_id: Option<Uuid>,
        cookies: Option<String>,
        headers: Option<HashMap<String, String>>,
        page_url: Option<String>,
        auto_start: bool,
    ) -> Result<Download, BarqBeamError> {
        // Safety net: redirect YouTube watch/shorts/live URLs to our Pure-Rust InnerTube HD+Audio pipeline.
        if crate::media::youtube::extract_youtube_video_id(url).is_some() {
            if let Ok(detected) = self
                .resolve_youtube_url(url, cookies.as_deref(), None)
                .await
            {
                let first_vid = detected
                    .variants
                    .iter()
                    .find(|v| !v.audio_only)
                    .or_else(|| detected.variants.first())
                    .cloned();
                if let Some(v) = first_vid {
                    let merged_headers = detected.headers.or(headers);
                    return self
                        .download_media_stream(
                            &v.url,
                            detected.protocol,
                            v.audio_url,
                            None,
                            detected.filename,
                            detected.page_title,
                            cookies,
                            Some(url.to_string()),
                            merged_headers,
                            Some(destination),
                            auto_start,
                        )
                        .await;
                }
            }
        }

        // Safety net: redirect SABR/HLS/DASH URLs to Pure-Rust media pipeline.
        if is_streaming_url(url) {
            info!("[add_download] Intercepted streaming URL -> Pure-Rust media pipeline");
            let protocol = protocol_for_streaming_url(url);
            return self
                .download_media_stream(
                    url,
                    protocol,
                    None,
                    None,
                    None,
                    None,
                    cookies,
                    page_url,
                    headers,
                    Some(destination),
                    auto_start,
                )
                .await;
        }

        // Safety net: redirect torrent / magnet URLs to Pure-Rust BitTorrent engine.
        if crate::torrent::is_torrent_download_url(url) {
            return self
                .add_torrent_download(
                    Some(url),
                    None,
                    destination,
                    queue_id,
                    category_id,
                    None,
                    None,
                    None,
                    auto_start,
                )
                .await;
        }

        // Validate URL
        let parsed_url = url::Url::parse(url)
            .map_err(|_| BarqBeamError::InvalidUrl(url.to_string()))?;

        // Start from the URL's own path segment.
        let mut filename = crate::filename::filename_from_url(&parsed_url)
            .unwrap_or_else(|| crate::filename::DEFAULT_FILENAME.to_string());

        // A segment with no extension means the URL is not naming the file —
        // `codeload.github.com/owner/repo/zip/refs/heads/main` is `main`, while
        // the server's Content-Disposition says `repo-main.zip`. Ask before
        // committing to a name; the probe also covers Content-Type. Callers that
        // already know the name (the New Download dialog) overwrite it anyway,
        // so this only costs a request on the path that would otherwise be wrong.
        if crate::filename::split_stem_ext(&filename).1.is_none() {
            match self.download_manager.probe_url(&parsed_url).await {
                Ok(probed) if !probed.filename.trim().is_empty() => {
                    if probed.filename != filename {
                        info!(
                            "[add_download] Resolved filename '{}' → '{}' from response headers",
                            filename, probed.filename
                        );
                    }
                    filename = probed.filename;
                }
                Ok(_) => {}
                Err(e) => {
                    // Not fatal: an unreachable or auth-walled URL still gets the
                    // URL-derived name, exactly as before.
                    debug!(
                        "[add_download] Could not probe '{}' for a better filename ({}), keeping '{}'",
                        url, e, filename
                    );
                }
            }
        }

        let unique_filename =
            Self::get_unique_filename(&destination, &filename, self.download_manager.db(), None).await;

        let mut download = Download::new(url.to_string(), destination, queue_id);
        download.category_id = category_id;
        download.filename = unique_filename;
        download.size = None;
        download.final_url = None;
        download.status = DownloadStatus::Queued;
        download.cookies = cookies;
        download.headers = headers;
        download.page_url = page_url;

        self.download_manager.db().upsert_download(&download).await?;
        self.emit(CoreEvent::DownloadAdded { download: download.clone() });

        if auto_start {
            let core = self.clone();
            let id = download.id;
            tokio::spawn(async move {
                if let Err(e) = core.resume_download(id).await {
                    tracing::warn!("Failed to auto-start download: {}", e);
                }
            });
        }

        Ok(download)
    }

    /// Convenience alias — adds a download without starting it.
    pub async fn add_download_queued(
        &self,
        url: &str,
        destination: PathBuf,
        queue_id: Uuid,
        category_id: Option<Uuid>,
        cookies: Option<String>,
    ) -> Result<Download, BarqBeamError> {
        self.add_download(url, destination, queue_id, category_id, cookies, false).await
    }
    
    /// Get a download by ID
    pub async fn get_download(&self, id: Uuid) -> Result<Download, BarqBeamError> {
        self.download_manager.db().load_download(id).await?
            .ok_or(BarqBeamError::NotFound(id))
    }
    
    /// Get all downloads
    pub async fn get_all_downloads(&self) -> Result<Vec<Download>, BarqBeamError> {
        self.download_manager.db().load_all_downloads().await
    }
    
    /// Pause a download (works for regular, HLS/DASH, and BitTorrent downloads)
    pub async fn pause_download(&self, id: Uuid) -> Result<(), BarqBeamError> {
        if self.torrent_manager.pause(id).await? {
            if let Ok(dl) = self.get_download(id).await {
                if dl.status != DownloadStatus::Completed {
                    self.download_manager
                        .db()
                        .update_download_status(id, DownloadStatus::Paused, None)
                        .await?;
                    self.emit(CoreEvent::DownloadStatusChanged {
                        id,
                        status: DownloadStatus::Paused,
                        error: None,
                    });
                }
            }
            return Ok(());
        }
        // Check if this is an active HLS streaming download
        if let Some(task) = self.hls_tasks.write().await.remove(&id) {
            // 1. Signal the cancel flag (cooperative)
            task.cancel.store(true, Ordering::Release);
            // 2. Abort the tokio task — forcefully kills ALL in-flight HTTP requests
            task.abort_handle.abort();
            info!("Paused HLS download {} — aborted all segment tasks", id);
            // 3. Update DB status
            self.download_manager.db().update_download_status(id, DownloadStatus::Paused, None).await?;
            self.emit(CoreEvent::DownloadStatusChanged {
                id,
                status: DownloadStatus::Paused,
                error: None,
            });
            return Ok(());
        }
        // Not an active HLS task — might be a paused HLS download or regular download.
        if let Ok(dl) = self.get_download(id).await {
            if dl.status == DownloadStatus::Completed {
                return Ok(());
            }
            if is_streaming_url(&dl.url) {
                // Already paused or no active task — just ensure DB is Paused
                self.download_manager.db().update_download_status(id, DownloadStatus::Paused, None).await?;
                self.emit(CoreEvent::DownloadStatusChanged {
                    id,
                    status: DownloadStatus::Paused,
                    error: None,
                });
                return Ok(());
            }
        }
        // Regular download — delegate to manager
        self.download_manager.pause(id).await?;
        Ok(())
    }
    
    async fn refresh_media_job_if_needed(
        &self,
        download: &mut Download,
        job: &mut crate::media::pipeline::MediaJob,
    ) {
        let client = self.download_manager.client().clone();
        let page_url = job.page_url.as_deref().or(download.page_url.as_deref());
        let force = download.status == DownloadStatus::ExpiredLink;
        let mut changed = false;

        if crate::media::youtube::is_googlevideo_playback_url(&job.video_url)
            && (force || crate::media::youtube::is_googlevideo_url_expired(&job.video_url, 60))
        {
            if let Some((new_v, new_hdrs)) = crate::media::youtube::refresh_direct_youtube_url(
                &client,
                &job.video_url,
                page_url,
                None,
            )
            .await
            {
                job.video_url = new_v.clone();
                let merged = crate::media::youtube::merge_headers_ci(job.headers.take(), new_hdrs);
                job.headers = Some(merged.clone());
                download.url = new_v;
                download.final_url = None;
                download.headers = Some(merged);
                download.error = None;
                changed = true;
            }
        }

        if let Some(ref cur_a) = job.audio_url.clone() {
            if crate::media::youtube::is_googlevideo_playback_url(cur_a)
                && (force || crate::media::youtube::is_googlevideo_url_expired(cur_a, 60))
            {
                if let Some((new_a, new_hdrs)) = crate::media::youtube::refresh_direct_youtube_url(
                    &client,
                    cur_a,
                    page_url,
                    None,
                )
                .await
                {
                    job.audio_url = Some(new_a);
                    let merged = crate::media::youtube::merge_headers_ci(job.headers.take(), new_hdrs);
                    job.headers = Some(merged.clone());
                    download.headers = Some(merged);
                    download.error = None;
                    changed = true;
                }
            }
        }

        if changed {
            let _ = crate::media::pipeline::save_media_job(&download.destination, download.id, job).await;
            let _ = self.download_manager.db().upsert_download(download).await;
            self.emit(CoreEvent::DownloadUpdated {
                download: download.clone(),
            });
        }
    }

    /// Auto-refresh an expired direct YouTube `googlevideo.com` URL before resuming/retrying.
    /// Keeps existing `.barqbeam` bytes and segments intact because `refresh_direct_youtube_url`
    /// enforces strict `itag` + `clen` + `lmt` identity matching.
    async fn maybe_refresh_expired_youtube(&self, download: &mut Download) -> bool {
        if !crate::media::youtube::is_googlevideo_playback_url(&download.url) {
            return false;
        }
        let should_refresh = download.status == DownloadStatus::ExpiredLink
            || crate::media::youtube::is_googlevideo_url_expired(&download.url, 60);
        if !should_refresh {
            return false;
        }

        let client = self.download_manager.client().clone();
        let Some((fresh_url, fresh_headers)) = crate::media::youtube::refresh_direct_youtube_url(
            &client,
            &download.url,
            download.page_url.as_deref(),
            download.size,
        )
        .await
        else {
            tracing::warn!(
                "[YouTube] Auto-refresh unavailable for expired download {} (page_url={:?})",
                download.id, download.page_url
            );
            return false;
        };

        info!(
            "[YouTube] Auto-refreshed expired direct URL for {} before resume",
            download.filename
        );
        download.url = fresh_url;
        download.final_url = None;
        download.error = None;
        download.headers = Some(crate::media::youtube::merge_headers_ci(
            download.headers.take(),
            fresh_headers,
        ));
        download.status = DownloadStatus::Queued;
        if let Err(e) = self.download_manager.db().upsert_download(download).await {
            tracing::warn!("[YouTube] Failed to persist refreshed URL: {}", e);
            return false;
        }
        self.emit(CoreEvent::DownloadUpdated {
            download: download.clone(),
        });
        true
    }

    /// Resume a download
    pub async fn resume_download(&self, id: Uuid) -> Result<(), BarqBeamError> {
        let mut download = self.get_download(id).await?;

        if self.torrent_manager.has_persisted_meta(id)
            || crate::torrent::is_torrent_download_url(&download.url)
        {
            let queue = self.queue_manager.get_queue(download.queue_id).await;
            let effective_speed_limit = download
                .speed_limit
                .or_else(|| queue.as_ref().and_then(|q| q.speed_limit));
            return self
                .torrent_manager
                .start_or_resume(
                    &mut download,
                    self.download_manager.db(),
                    &self.event_tx,
                    None,
                    None,
                    None,
                    effective_speed_limit,
                )
                .await;
        }

        // ── Smart ZIP Peek guard ────────────────────────────────────────
        if let Some(zjob) = crate::zip_peek::load_job(&download.destination, id) {
            if self.hls_tasks.read().await.contains_key(&id) {
                debug!("[resume] ZIP peek job {} already active, skipping", id);
                return Ok(());
            }
            self.spawn_zip_peek_task(download, zjob).await?;
            return Ok(());
        }

        // ── Streaming / Dual-track / Clipped MediaJob guard ──────────────
        if let Some(mut job) = crate::media::pipeline::load_media_job(&download.destination, id) {
            if self.hls_tasks.read().await.contains_key(&id) {
                debug!("[resume] Media job {} already active, skipping", id);
                return Ok(());
            }
            self.refresh_media_job_if_needed(&mut download, &mut job).await;
            info!("[resume] Routing media job {} back to media pipeline", id);
            let proto = match job.protocol.to_ascii_lowercase().as_str() {
                "hls" => barqbeam_types::MediaProtocol::Hls,
                "dash" => barqbeam_types::MediaProtocol::Dash,
                _ => barqbeam_types::MediaProtocol::Direct,
            };
            let _dl = self
                .download_media_stream_with_id(
                    Some(id),
                    &job.video_url,
                    proto,
                    job.audio_url,
                    job.variant_index,
                    Some(download.filename.clone()),
                    None,
                    download.cookies.clone(),
                    job.page_url.or_else(|| download.page_url.clone()),
                    job.headers.or_else(|| download.headers.clone()),
                    Some(download.destination.clone()),
                    job.clip_start_sec,
                    job.clip_end_sec,
                    job.audio_only,
                    job.subtitle_url,
                    job.subtitle_lang,
                    true,
                )
                .await?;
            return Ok(());
        }
        if is_streaming_url(&download.url) {
            if self.hls_tasks.read().await.contains_key(&id) {
                debug!("[resume] HLS {} already active, skipping", id);
                return Ok(());
            }

            info!("[resume] Routing streaming download to Pure-Rust media pipeline");
            let protocol = protocol_for_streaming_url(&download.url);
            let _dl = self
                .download_media_stream_with_id(
                    Some(id),
                    &download.url,
                    protocol,
                    None,
                    None,
                    Some(download.filename.clone()),
                    None,
                    download.cookies.clone(),
                    download.page_url.clone(),
                    download.headers.clone(),
                    Some(download.destination.clone()),
                    None,
                    None,
                    false,
                    None,
                    None,
                    true,
                )
                .await?;
            return Ok(());
        }
        // ── End streaming guard ─────────────────────────────────────────

        // Auto-refresh expired YouTube direct CDN URLs so resuming after >6h works seamlessly.
        self.maybe_refresh_expired_youtube(&mut download).await;
        
        // Get queue for speed limit lookup
        let queue = self.queue_manager.get_queue(download.queue_id).await;
        let effective_speed_limit = download.speed_limit
            .or_else(|| queue.as_ref().and_then(|q| q.speed_limit));

        let settings = self.settings.read().await;
        let segment_count = if !download.segments.is_empty() {
            download.segments.len() as u32
        } else {
            settings.default_segments
        };
        let max_retries = settings.max_retries;
        let retry_delay_secs = settings.retry_delay_seconds;
        drop(settings);

        debug!(
            "[resume] id={} speed={:?} segments={} retries={}",
            id, effective_speed_limit, segment_count, max_retries
        );
        
        // Look up saved credentials for this URL
        let credentials = self.find_credentials_for_download(&download.url).await;
        
        // Note: manager.resume() already emits DownloadStatusChanged event
        self.download_manager.resume(id, effective_speed_limit, segment_count, max_retries, retry_delay_secs, credentials).await?;
        
        Ok(())
    }
    
    /// Cancel a download (works for regular, HLS/DASH, and BitTorrent downloads)
    pub async fn cancel_download(&self, id: Uuid) -> Result<(), BarqBeamError> {
        if self.torrent_manager.cancel_or_delete(id, true, false).await? {
            if let Ok(dl) = self.get_download(id).await {
                if dl.status != DownloadStatus::Completed {
                    self.download_manager
                        .db()
                        .update_download_status(id, DownloadStatus::Cancelled, None)
                        .await?;
                    self.emit(CoreEvent::DownloadStatusChanged {
                        id,
                        status: DownloadStatus::Cancelled,
                        error: None,
                    });
                }
            }
            return Ok(());
        }
        // Check if there's an active HLS task — abort it forcefully
        if let Some(task) = self.hls_tasks.write().await.remove(&id) {
            task.cancel.store(true, Ordering::Release);
            task.abort_handle.abort();
            info!("Cancelled HLS download {} — aborted all segment tasks", id);
            if let Ok(dl) = self.get_download(id).await {
                crate::media::pipeline::remove_media_work_dir(&dl.destination, id).await;
            }
            self.download_manager.db().update_download_status(id, DownloadStatus::Cancelled, None).await?;
            self.emit(CoreEvent::DownloadStatusChanged {
                id,
                status: DownloadStatus::Cancelled,
                error: None,
            });
            return Ok(());
        }

        // No active task — might be paused. Clean up any leftover media work dir and mark cancelled.
        if let Ok(dl) = self.get_download(id).await {
            if dl.status == DownloadStatus::Completed {
                return Ok(());
            }
            let has_media = is_streaming_url(&dl.url)
                || crate::media::pipeline::media_work_dir(&dl.destination, id).exists();
            crate::media::pipeline::remove_media_work_dir(&dl.destination, id).await;
            if has_media {
                self.download_manager.db().update_download_status(id, DownloadStatus::Cancelled, None).await?;
                self.emit(CoreEvent::DownloadStatusChanged {
                    id,
                    status: DownloadStatus::Cancelled,
                    error: None,
                });
                return Ok(());
            }
        }

        // Regular download — delegate to manager
        self.download_manager.cancel(id).await?;
        Ok(())
    }

    /// Replace an expired/moved download's URL (and optionally cookies/headers) while
    /// preserving any partial `.barqbeam` bytes and segments on disk, then optionally resume.
    pub async fn refresh_download_url(
        &self,
        id: Uuid,
        new_url: &str,
        cookies: Option<String>,
        headers: Option<std::collections::HashMap<String, String>>,
        auto_resume: bool,
    ) -> Result<Download, BarqBeamError> {
        let parsed = url::Url::parse(new_url)
            .map_err(|_| BarqBeamError::InvalidUrl(new_url.to_string()))?;

        let mut download = self.get_download(id).await?;
        if download.status == DownloadStatus::Completed {
            return Err(BarqBeamError::InvalidOperation(
                "Cannot refresh URL on an already completed download".to_string(),
            ));
        }

        if let Ok(probed) = self.download_manager.probe_url(&parsed).await {
            if let (Some(existing_size), Some(new_size)) = (download.size, probed.size) {
                if existing_size != new_size {
                    return Err(BarqBeamError::InvalidOperation(format!(
                        "Refreshed URL points to a different file size ({} vs {} bytes); start as a new download instead",
                        new_size, existing_size
                    )));
                }
            }
        }

        download.url = new_url.to_string();
        download.final_url = None;
        download.error = None;
        download.retry_count = 0;
        if cookies.is_some() {
            download.cookies = cookies;
        }
        if headers.is_some() {
            download.headers = headers;
        }
        download.status = if auto_resume {
            DownloadStatus::Queued
        } else {
            DownloadStatus::Paused
        };

        self.download_manager.db().upsert_download(&download).await?;
        self.emit(CoreEvent::DownloadUpdated {
            download: download.clone(),
        });

        if auto_resume {
            self.resume_download(id).await?;
        }

        self.get_download(id).await
    }
    
    /// Retry a failed download
    /// This continues from existing progress when possible, rather than starting over
    pub async fn retry_download(&self, id: Uuid) -> Result<(), BarqBeamError> {
        let mut download = self.get_download(id).await?;

        if self.torrent_manager.has_persisted_meta(id)
            || crate::torrent::is_torrent_download_url(&download.url)
        {
            download.retry_count += 1;
            download.error = None;
            let queue = self.queue_manager.get_queue(download.queue_id).await;
            let effective_speed_limit = download
                .speed_limit
                .or_else(|| queue.as_ref().and_then(|q| q.speed_limit));
            return self
                .torrent_manager
                .start_or_resume(
                    &mut download,
                    self.download_manager.db(),
                    &self.event_tx,
                    None,
                    None,
                    None,
                    effective_speed_limit,
                )
                .await;
        }

        // ── Smart ZIP Peek guard ────────────────────────────────────────
        if let Some(zjob) = crate::zip_peek::load_job(&download.destination, id) {
            if self.hls_tasks.read().await.contains_key(&id) {
                debug!("[resume] ZIP peek job {} already active, skipping", id);
                return Ok(());
            }
            self.spawn_zip_peek_task(download, zjob).await?;
            return Ok(());
        }

        // ── Streaming / Dual-track / Clipped MediaJob guard ──────────────
        if let Some(mut job) = crate::media::pipeline::load_media_job(&download.destination, id) {
            self.refresh_media_job_if_needed(&mut download, &mut job).await;
            info!("[retry] Routing media job {} back to media pipeline", id);
            let proto = match job.protocol.to_ascii_lowercase().as_str() {
                "hls" => barqbeam_types::MediaProtocol::Hls,
                "dash" => barqbeam_types::MediaProtocol::Dash,
                _ => barqbeam_types::MediaProtocol::Direct,
            };
            let _dl = self
                .download_media_stream_with_id(
                    Some(id),
                    &job.video_url,
                    proto,
                    job.audio_url,
                    job.variant_index,
                    Some(download.filename.clone()),
                    None,
                    download.cookies.clone(),
                    job.page_url.or_else(|| download.page_url.clone()),
                    job.headers.or_else(|| download.headers.clone()),
                    Some(download.destination.clone()),
                    job.clip_start_sec,
                    job.clip_end_sec,
                    job.audio_only,
                    job.subtitle_url,
                    job.subtitle_lang,
                    true,
                )
                .await?;
            return Ok(());
        }
        if is_streaming_url(&download.url) {
            info!("[retry] Routing streaming download to Pure-Rust media pipeline");
            let protocol = protocol_for_streaming_url(&download.url);
            let _dl = self
                .download_media_stream_with_id(
                    Some(id),
                    &download.url,
                    protocol,
                    None,
                    None,
                    Some(download.filename.clone()),
                    None,
                    download.cookies.clone(),
                    download.page_url.clone(),
                    download.headers.clone(),
                    Some(download.destination.clone()),
                    None,
                    None,
                    false,
                    None,
                    None,
                    true,
                )
                .await?;
            return Ok(());
        }
        // ────────────────────────────────────────────────────────────────

        self.maybe_refresh_expired_youtube(&mut download).await;

        // Check if we can resume from existing segments
        let has_usable_segments = !download.segments.is_empty() 
            && download.segments.iter().any(|s| s.downloaded > 0);
        
        if has_usable_segments {
            // Continue from existing progress - just reset status and error
            info!("Retrying download {} with existing segments ({})", id, download.segments.len());
            download.status = DownloadStatus::Queued;
            download.error = None;
            download.retry_count += 1;
            // Keep segments and downloaded bytes intact!
        } else {
            // No usable segments, start fresh
            info!("Retrying download {} from scratch (no existing progress)", id);
            download.status = DownloadStatus::Queued;
            download.downloaded = 0;
            download.error = None;
            download.retry_count += 1;
            download.segments.clear();
        }
        
        // Save to DB
        self.download_manager.db().upsert_download(&download).await?;
        
        // Emit update event
        self.emit(CoreEvent::DownloadUpdated {
            download: download.clone(),
        });
        
        // Immediately start the download instead of relying on queue logic
        let settings = self.settings.read().await;
        let effective_limit = download.speed_limit;
        let segment_count = if download.segments.is_empty() {
            settings.default_segments
        } else {
            download.segments.len() as u32
        };
        let max_retries = settings.max_retries;
        let retry_delay = settings.retry_delay_seconds;
        drop(settings);
        
        // Start immediately
        let credentials = self.find_credentials_for_download(&download.url).await;
        self.download_manager.start(
            download,
            effective_limit,
            segment_count,
            max_retries,
            retry_delay,
            credentials,
        ).await?;
        
        Ok(())
    }
    
    /// Delete a download
    pub async fn delete_download(&self, id: Uuid, delete_file: bool) -> Result<(), BarqBeamError> {
        if self.torrent_manager.cancel_or_delete(id, delete_file, true).await? {
            if delete_file {
                if let Ok(dl) = self.get_download(id).await {
                    let target = dl.destination.join(&dl.filename);
                    if target.is_dir() {
                        let _ = tokio::fs::remove_dir_all(&target).await;
                    } else if target.is_file() {
                        let _ = tokio::fs::remove_file(&target).await;
                    }
                }
            }
            self.download_manager.db().delete_download(id).await?;
            self.emit(CoreEvent::DownloadRemoved { id });
            return Ok(());
        }
        if let Some(task) = self.hls_tasks.write().await.remove(&id) {
            task.cancel.store(true, Ordering::Release);
            task.abort_handle.abort();
        }
        if let Ok(dl) = self.get_download(id).await {
            crate::media::pipeline::remove_media_work_dir(&dl.destination, id).await;
        }
        self.download_manager.delete(id, delete_file).await
    }
    
    /// Update download speed limit
    /// `speed_limit` - None means use queue limit, Some(0) is treated as unlimited, Some(x) is x bytes/sec
    pub async fn update_download_speed_limit(
        &self,
        id: Uuid,
        speed_limit: Option<u64>,
    ) -> Result<(), BarqBeamError> {
        // Get download to find its queue
        let download = self.get_download(id).await?;
        
        // Calculate effective limit for active downloads:
        // - If speed_limit is Some(value), use that value
        // - If speed_limit is None, use queue's speed limit (or unlimited if queue has none)
        let effective_limit = if speed_limit.is_some() {
            speed_limit
        } else {
            self.queue_manager.get_queue(download.queue_id).await
                .and_then(|q| q.speed_limit)
        };
        
        // The manager stores the raw speed_limit but uses effective_limit for active downloads
        self.download_manager.update_speed_limit_with_effective(id, speed_limit, effective_limit).await
    }
    
    /// Update download status (internal)
    pub async fn update_download_status(
        &self,
        id: Uuid,
        status: DownloadStatus,
        error: Option<String>,
    ) -> Result<(), BarqBeamError> {
        self.download_manager.db().update_download_status(id, status, error.clone()).await?;
        self.emit(CoreEvent::DownloadStatusChanged { id, status, error });
        Ok(())
    }
    
    // ========================================================================
    // Queue Operations
    // ========================================================================
    
    /// Get all queues
    pub async fn get_queues(&self) -> Vec<Queue> {
        self.queue_manager.get_all_queues().await
    }
    
    /// Create a new queue
    pub async fn create_queue(&self, name: &str, options: QueueOptions) -> Result<Queue, BarqBeamError> {
        let queue = self.queue_manager.create_queue(name, options).await?;
        self.storage.save_queue(&queue).await?;
        Ok(queue)
    }
    
    /// Update a queue
    pub async fn update_queue(&self, id: Uuid, options: QueueOptions) -> Result<Queue, BarqBeamError> {
        let queue = self.queue_manager.update_queue(id, options).await?;
        self.storage.save_queue(&queue).await?;
        
        // Update speed limits for all active downloads in this queue that use queue limit
        let downloads = self.download_manager.db().get_downloads_by_queue(id).await?;
        for download in &downloads {
            // Only update if download has no override (uses queue limit)
            if download.speed_limit.is_none() && self.download_manager.is_active(download.id).await {
                // Update the effective limit for this active download
                let effective_limit = queue.speed_limit;
                self.download_manager.update_speed_limit_with_effective(
                    download.id, 
                    None,  // Keep the download's stored value as None
                    effective_limit,
                ).await?;
            }
        }
        
        // If the queue is running, try to fill any newly available slots
        // (e.g., user increased max_concurrent from 2 to 4)
        if self.queue_manager.is_running(id).await {
            if let Err(e) = self.queue_manager.try_start_next_downloads(self.clone(), id).await {
                tracing::warn!("Failed to auto-advance queue after update: {}", e);
            }
        }
        
        Ok(queue)
    }
    
    /// Delete a queue
    pub async fn delete_queue(&self, id: Uuid) -> Result<(), BarqBeamError> {
        // Don't allow deleting default queue
        if id == Uuid::nil() {
            return Err(BarqBeamError::InvalidOperation(
                "Cannot delete default queue".to_string(),
            ));
        }
        
        // Move downloads to default queue
        let downloads = self.download_manager.db().get_downloads_by_queue(id).await?;
        for mut download in downloads {
            download.queue_id = Uuid::nil();
            self.download_manager.db().upsert_download(&download).await?;
        }
        
        // Delete queue
        self.queue_manager.delete_queue(id).await?;
        self.storage.delete_queue(id).await?;
        
        Ok(())
    }
    
    /// Start a queue
    pub async fn start_queue(&self, id: Uuid) -> Result<(), BarqBeamError> {
        self.queue_manager.start_queue(self.clone(), id).await
    }
    
    /// Stop a queue
    pub async fn stop_queue(&self, id: Uuid) -> Result<(), BarqBeamError> {
        self.queue_manager.stop_queue(id).await?;
        
        // Pause all downloads in this queue
        let downloads = self.download_manager.db().get_downloads_by_queue(id).await?;
        for download in downloads {
            if download.status == DownloadStatus::Downloading {
                self.pause_download(download.id).await?;
            }
        }
        
        Ok(())
    }
    
    /// Get time until next scheduled start for a queue (in seconds)
    pub fn get_time_until_next_start(&self, queue: &Queue) -> Option<u64> {
        time_until_next_start(queue).map(|d| d.as_secs())
    }
    
    // ========================================================================
    // Bulk Operations
    // ========================================================================
    
    /// Probe multiple URLs
    pub async fn probe_links(&self, urls: Vec<String>) -> Vec<LinkInfo> {
        let mut results = Vec::new();
        
        for url in urls {
            if crate::media::youtube::extract_youtube_video_id(&url).is_some() {
                if let Ok(detected) = self.resolve_youtube_url(&url, None, None).await {
                    let chosen = detected
                        .variants
                        .iter()
                        .find(|v| !v.audio_only)
                        .or_else(|| detected.variants.first());
                    let filename = detected
                        .filename
                        .and_then(|f| crate::filename::sanitize_filename(&f))
                        .unwrap_or_else(|| "video.mp4".to_string());
                    results.push(LinkInfo {
                        url: url.clone(),
                        final_url: chosen.map(|v| v.url.clone()),
                        filename,
                        size: chosen.and_then(|v| v.estimated_size),
                        content_type: Some("video/mp4".to_string()),
                        resumable: true,
                        requires_auth: false,
                        error: None,
                    });
                    continue;
                }
            }
            let info = match url::Url::parse(&url) {
                Ok(parsed) => self.download_manager.probe_url(&parsed).await.unwrap_or_else(|e| LinkInfo {
                    url: url.clone(),
                    final_url: None,
                    filename: "unknown".to_string(),
                    size: None,
                    content_type: None,
                    resumable: false,
                    requires_auth: false,
                    error: Some(e.to_string()),
                }),
                Err(_) => LinkInfo {
                    url: url.clone(),
                    final_url: None,
                    filename: "unknown".to_string(),
                    size: None,
                    content_type: None,
                    resumable: false,
                    requires_auth: false,
                    error: Some("Invalid URL".to_string()),
                },
            };
            results.push(info);
        }
        
        results
    }
    
    /// Move downloads to a different queue
    pub async fn move_downloads(&self, ids: Vec<Uuid>, queue_id: Uuid) -> Result<(), BarqBeamError> {
        // Verify queue exists
        if self.queue_manager.get_queue(queue_id).await.is_none() {
            return Err(BarqBeamError::NotFound(queue_id));
        }
        
        // Get new queue speed limit
        let new_queue_limit = self.queue_manager.get_queue(queue_id).await
            .and_then(|q| q.speed_limit);
        
        // Update downloads
        for id in ids {
            let mut download = self.get_download(id).await?;
            download.queue_id = queue_id;
            // Clear the download's speed limit override so it uses the new queue's limit
            download.speed_limit = None;
            self.download_manager.db().upsert_download(&download).await?;
            
            // Update speed limit if download is active
            if self.download_manager.is_active(id).await {
                self.download_manager.update_speed_limit_with_effective(
                    id,
                    None,  // Use queue limit
                    new_queue_limit,
                ).await?;
            }
        }
        
        Ok(())
    }
    
    /// Probe a `.torrent` byte slice, `.torrent` URL, or `magnet:` URI.
    pub async fn probe_torrent(
        &self,
        url: Option<&str>,
        torrent_bytes: Option<&[u8]>,
    ) -> Result<barqbeam_types::TorrentProbeInfo, BarqBeamError> {
        self.torrent_manager
            .probe_torrent(url, torrent_bytes, self.download_manager.client())
            .await
    }

    /// Add and optionally start a BitTorrent download from a magnet URI, `.torrent` URL, or `.torrent` file bytes.
    #[allow(clippy::too_many_arguments)]
    pub async fn add_torrent_download(
        &self,
        url: Option<&str>,
        torrent_bytes: Option<Vec<u8>>,
        destination: PathBuf,
        queue_id: Uuid,
        category_id: Option<Uuid>,
        filename: Option<String>,
        total_size: Option<u64>,
        only_files: Option<Vec<usize>>,
        auto_start: bool,
    ) -> Result<Download, BarqBeamError> {
        let trimmed_url = url.map(str::trim).filter(|s| !s.is_empty());

        let mut resolved_bytes = torrent_bytes;
        if resolved_bytes.is_none() {
            if let Some(u) = trimmed_url {
                if crate::torrent::is_torrent_file_url(u) {
                    let resp = self
                        .download_manager
                        .client()
                        .get(u)
                        .timeout(std::time::Duration::from_secs(15))
                        .send()
                        .await?;
                    if !resp.status().is_success() {
                        return Err(BarqBeamError::ServerError {
                            status: resp.status().as_u16(),
                            message: format!("Failed to fetch .torrent file (HTTP {})", resp.status()),
                        });
                    }
                    resolved_bytes = Some(resp.bytes().await?.to_vec());
                }
            }
        }

        let mut parsed_info_hash: Option<String> = None;
        let mut parsed_name: Option<String> = None;
        let mut parsed_size: Option<u64> = None;
        let mut file_count: Option<usize> = None;

        if let Some(ref bytes) = resolved_bytes {
            let parsed = crate::torrent::parse_torrent_bytes(bytes)?;
            parsed_info_hash = Some(parsed.info_hash);
            parsed_name = Some(parsed.name);
            file_count = Some(parsed.files.len());
            if let Some(ref sel) = only_files {
                let set: std::collections::HashSet<usize> = sel.iter().copied().collect();
                let sel_sum: u64 = parsed
                    .files
                    .iter()
                    .filter(|f| set.contains(&f.index))
                    .map(|f| f.size)
                    .sum();
                parsed_size = Some(sel_sum);
            } else {
                parsed_size = Some(parsed.total_size);
            }
        } else if let Some(u) = trimmed_url {
            parsed_info_hash = crate::torrent::extract_magnet_info_hash(u);
            parsed_name = crate::torrent::extract_magnet_display_name(u);
        }

        let record_url = if let Some(u) = trimmed_url {
            if crate::torrent::is_magnet_url(u) || crate::torrent::is_torrent_file_url(u) || u.starts_with("torrent://") {
                u.to_string()
            } else if let Some(ref ih) = parsed_info_hash {
                format!("torrent://{}", ih)
            } else {
                u.to_string()
            }
        } else if let Some(ref ih) = parsed_info_hash {
            format!("torrent://{}", ih)
        } else {
            return Err(BarqBeamError::InvalidUrl(
                "No magnet URL or .torrent data provided".to_string(),
            ));
        };

        let raw_name = filename
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(crate::torrent::sanitize_torrent_name)
            .or_else(|| parsed_name.map(|s| crate::torrent::sanitize_torrent_name(&s)))
            .unwrap_or_else(|| "Torrent Download".to_string());

        let unique_filename =
            Self::get_unique_filename(&destination, &raw_name, self.download_manager.db(), None).await;

        let mut download = Download::new(record_url.clone(), destination.clone(), queue_id);
        download.category_id = category_id;
        download.filename = unique_filename.clone();
        download.size = total_size.filter(|&s| s > 0).or(parsed_size.filter(|&s| s > 0));
        download.status = DownloadStatus::Queued;
        download.supports_range = true;

        let torrent_file_path = if let Some(ref bytes) = resolved_bytes {
            self.torrent_manager.save_torrent_bytes(download.id, bytes).ok()
        } else {
            None
        };

        let output_folder = crate::torrent::TorrentManager::resolve_output_folder(
            &destination,
            &unique_filename,
            file_count,
        );
        let meta = crate::torrent::PersistedTorrentMeta {
            download_id: download.id,
            info_hash: parsed_info_hash,
            magnet_url: crate::torrent::is_magnet_url(&record_url).then(|| record_url.clone()),
            torrent_file_path,
            only_files: only_files.clone(),
            output_folder,
            file_count,
        };
        let _ = self.torrent_manager.save_meta(&meta);

        self.download_manager.db().upsert_download(&download).await?;
        self.emit(CoreEvent::DownloadAdded {
            download: download.clone(),
        });

        if auto_start {
            let core = self.clone();
            let mut dl_clone = download.clone();
            let queue = self.queue_manager.get_queue(queue_id).await;
            let effective_speed_limit = dl_clone
                .speed_limit
                .or_else(|| queue.as_ref().and_then(|q| q.speed_limit));
            tokio::spawn(async move {
                if let Err(e) = core
                    .torrent_manager
                    .start_or_resume(
                        &mut dl_clone,
                        core.download_manager.db(),
                        &core.event_tx,
                        resolved_bytes,
                        only_files,
                        file_count,
                        effective_speed_limit,
                    )
                    .await
                {
                    tracing::warn!("Failed to auto-start torrent download {}: {}", dl_clone.id, e);
                    let _ = core
                        .download_manager
                        .db()
                        .update_download_status(
                            dl_clone.id,
                            DownloadStatus::Failed,
                            Some(e.to_string()),
                        )
                        .await;
                    core.emit(CoreEvent::DownloadStatusChanged {
                        id: dl_clone.id,
                        status: DownloadStatus::Failed,
                        error: Some(e.to_string()),
                    });
                }
            });
        }

        Ok(download)
    }

    /// Pause all downloads
    pub async fn pause_all_downloads(&self) -> Result<(), BarqBeamError> {
        for tid in self.torrent_manager.active_ids().await {
            let _ = self.pause_download(tid).await;
        }
        let hls_ids: Vec<Uuid> = self.hls_tasks.read().await.keys().copied().collect();
        for hid in hls_ids {
            let _ = self.pause_download(hid).await;
        }
        self.download_manager.pause_all().await
    }

    /// Resume all paused or queued downloads
    pub async fn resume_all_downloads(&self) -> Result<(), BarqBeamError> {
        let all = self.download_manager.db().load_all_downloads().await?;
        for dl in all {
            if dl.status == DownloadStatus::Paused {
                let _ = self.resume_download(dl.id).await;
            }
        }
        Ok(())
    }
    
    // ========================================================================
    // Credentials
    // ========================================================================
    
    /// Get all saved site credentials
    pub async fn get_all_credentials(&self) -> Result<Vec<SiteCredential>, BarqBeamError> {
        self.download_manager.db().load_all_credentials().await
    }
    
    /// Get a single credential by ID
    pub async fn get_credential(&self, id: Uuid) -> Result<SiteCredential, BarqBeamError> {
        self.download_manager.db().load_credential(id).await?
            .ok_or(BarqBeamError::NotFound(id))
    }
    
    /// Add or update a credential
    pub async fn upsert_credential(&self, credential: SiteCredential) -> Result<SiteCredential, BarqBeamError> {
        self.download_manager.db().upsert_credential(&credential).await?;
        Ok(credential)
    }
    
    /// Delete a credential
    pub async fn delete_credential(&self, id: Uuid) -> Result<(), BarqBeamError> {
        self.download_manager.db().delete_credential(id).await
    }
    
    /// Find matching credentials for a download URL and return (username, password) if found
    async fn find_credentials_for_download(&self, url: &str) -> Option<(String, String)> {
        match self.download_manager.db().find_credentials_for_url(url).await {
            Ok(creds) => {
                if let Some(cred) = creds.first() {
                    // Touch last_used_at in background
                    let db = self.download_manager.db().clone();
                    let cred_id = cred.id;
                    tokio::spawn(async move {
                        let _ = db.touch_credential(cred_id).await;
                    });
                    Some((cred.username.clone(), cred.password.clone()))
                } else {
                    None
                }
            }
            Err(e) => {
                tracing::warn!("Failed to look up credentials for URL: {}", e);
                None
            }
        }
    }
    
    // ========================================================================
    // Settings
    // ========================================================================
    
    /// Get settings
    pub async fn get_settings(&self) -> Settings {
        self.settings.read().await.clone()
    }
    
    /// Update settings (saves to SQLite)
    pub async fn update_settings(&self, settings: Settings) -> Result<(), BarqBeamError> {
        debug!("Updating settings: default_segments={}", settings.default_segments);
        // Save to SQLite database (single source of truth)
        self.download_manager.db().save_settings(&settings).await?;
        // Propagate the temp-storage policy so subsequent downloads honor it.
        self.download_manager.set_temp_storage(settings.temp_storage.clone()).await;
        // Update in-memory cache
        *self.settings.write().await = settings;
        Ok(())
    }
    
    // ========================================================================
    // HLS / DASH Streaming Download
    // ========================================================================

    /// Probe a URL to see if it parses as an M3U, RSS/Podcast, or HTML media playlist.
    pub async fn probe_playlist(
        &self,
        url: &str,
        cookies: Option<String>,
        headers: Option<HashMap<String, String>>,
    ) -> Result<barqbeam_types::PlaylistInfo, BarqBeamError> {
        let mut req = self.download_manager.client().get(url).header("User-Agent", USER_AGENT);
        if let Some(ref c) = cookies {
            req = req.header("Cookie", c.as_str());
        }
        if let Some(ref hdrs) = headers {
            for (k, v) in hdrs {
                if !k.eq_ignore_ascii_case("host") && !k.eq_ignore_ascii_case("content-length") {
                    req = req.header(k.as_str(), v.as_str());
                }
            }
        }
        let resp = req.send().await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(BarqBeamError::InvalidOperation(format!(
                "Failed to fetch playlist (HTTP {})",
                status
            )));
        }
        let body = resp.text().await?;

        if let Some(mut pl) = playlist::parse_m3u_playlist(&body, url) {
            pl.cookies = cookies;
            pl.headers = headers;
            return Ok(pl);
        }
        if let Some(mut pl) = playlist::parse_rss_playlist(&body, url) {
            pl.cookies = cookies;
            pl.headers = headers;
            return Ok(pl);
        }
        if let Some(mut pl) = playlist::parse_html_media_playlist(&body, url) {
            pl.cookies = cookies;
            pl.headers = headers;
            return Ok(pl);
        }

        Err(BarqBeamError::InvalidOperation(
            "URL did not contain a recognized playlist (M3U/RSS/Media links)".to_string(),
        ))
    }

    /// Resolve target directory for a playlist download (`<base>/<sanitized title>` if subfolder enabled).
    pub async fn prepare_playlist_dir(
        &self,
        opts: &barqbeam_types::PlaylistDownloadOptions,
    ) -> Result<PathBuf, BarqBeamError> {
        let base_dir = match opts.base_destination {
            Some(ref p) if !p.as_os_str().is_empty() => p.clone(),
            _ => self.get_settings().await.default_download_path,
        };
        let target_dir = if opts.create_subfolder {
            base_dir.join(playlist::sanitize_folder_name(&opts.title))
        } else {
            base_dir
        };
        tokio::fs::create_dir_all(&target_dir).await?;
        Ok(target_dir)
    }

    /// Enqueue a single pre-resolved playlist item into `target_dir` with exact ordered filename.
    #[allow(clippy::too_many_arguments)]
    pub async fn enqueue_playlist_item(
        &self,
        target_dir: &PathBuf,
        queue_id: Uuid,
        total_items: usize,
        display_pos_1_based: usize,
        item: &barqbeam_types::PlaylistItem,
        prefix_index: bool,
        audio_only: bool,
        variant_index: Option<usize>,
        cookies: Option<String>,
        headers: Option<HashMap<String, String>>,
        auto_start: bool,
    ) -> Result<Download, BarqBeamError> {
        let ext = playlist::infer_extension_for_item(item, audio_only);
        let ordered_filename = playlist::format_playlist_item_filename(
            display_pos_1_based,
            total_items,
            &item.title,
            &ext,
            prefix_index,
        );

        let merged_cookies = item.cookies.clone().or(cookies);
        let merged_headers = item.headers.clone().or(headers);
        let stream_url = if audio_only {
            item.audio_url
                .clone()
                .or_else(|| item.stream_url.clone())
                .unwrap_or_else(|| item.page_url.clone())
        } else {
            item.stream_url
                .clone()
                .unwrap_or_else(|| item.page_url.clone())
        };

        let proto = item.protocol.unwrap_or_else(|| {
            if crate::media::sabr::is_sabr_url(&stream_url)
                || crate::media::mega::is_mega_url(&stream_url)
            {
                barqbeam_types::MediaProtocol::Direct
            } else if crate::media::pipeline::is_dash_url(&stream_url) {
                barqbeam_types::MediaProtocol::Dash
            } else if is_streaming_url(&stream_url) {
                barqbeam_types::MediaProtocol::Hls
            } else {
                barqbeam_types::MediaProtocol::Direct
            }
        });

        let dual_audio = if audio_only {
            None
        } else {
            item.audio_url.clone()
        };

        if proto != barqbeam_types::MediaProtocol::Direct
            || dual_audio.is_some()
            || crate::media::sabr::is_sabr_url(&stream_url)
            || crate::media::mega::is_mega_url(&stream_url)
        {
            return self
                .download_media_stream(
                    &stream_url,
                    proto,
                    dual_audio,
                    variant_index,
                    Some(ordered_filename),
                    Some(item.title.clone()),
                    merged_cookies,
                    Some(item.page_url.clone()),
                    merged_headers,
                    Some(target_dir.clone()),
                    auto_start,
                )
                .await;
        }

        let mut dl = self
            .add_download_with_options(
                &stream_url,
                target_dir.clone(),
                queue_id,
                None,
                merged_cookies,
                merged_headers,
                Some(item.page_url.clone()),
                false,
            )
            .await?;

        let unique = self
            .unique_filename(target_dir, &ordered_filename, Some(dl.id))
            .await;
        if unique != dl.filename {
            dl.filename = unique;
            self.download_manager.db().upsert_download(&dl).await?;
            self.emit(CoreEvent::DownloadUpdated {
                download: dl.clone(),
            });
        }

        if auto_start {
            let core = self.clone();
            let id = dl.id;
            tokio::spawn(async move {
                let _ = core.resume_download(id).await;
            });
        }

        Ok(dl)
    }

    /// Resolve a YouTube page/watch/shorts URL into paired SABR/HD+Audio stream variants (Pure Rust).
    pub async fn resolve_youtube_url(
        &self,
        url: &str,
        cookies: Option<&str>,
        visitor_data: Option<&str>,
    ) -> Result<barqbeam_types::DetectedMedia, BarqBeamError> {
        self.resolve_youtube_url_with_token(url, cookies, visitor_data, None)
            .await
    }

    /// Resolve a YouTube URL with optional BotGuard PO Token into paired SABR/HD+Audio variants.
    pub async fn resolve_youtube_url_with_token(
        &self,
        url: &str,
        cookies: Option<&str>,
        visitor_data: Option<&str>,
        po_token: Option<&str>,
    ) -> Result<barqbeam_types::DetectedMedia, BarqBeamError> {
        let vid = crate::media::youtube::extract_youtube_video_id(url).ok_or_else(|| {
            BarqBeamError::InvalidUrl(format!("Not a recognized YouTube video URL: {}", url))
        })?;
        crate::media::youtube::resolve_youtube_video_with_token(
            self.download_manager.client(),
            &vid,
            url,
            cookies,
            visitor_data,
            po_token,
        )
        .await
    }

    pub async fn resolve_hoster_file(
        &self,
        url: &str,
    ) -> Result<Option<crate::media::hosters::ResolvedHosterFile>, BarqBeamError> {
        crate::media::hosters::resolve_hoster_file(self.download_manager.client(), url).await
    }

    pub async fn resolve_vimeo_url(
        &self,
        url: &str,
    ) -> Result<barqbeam_types::DetectedMedia, BarqBeamError> {
        crate::media::hosters::resolve_vimeo_url(self.download_manager.client(), url).await
    }

    pub async fn resolve_soundcloud_url(
        &self,
        url: &str,
    ) -> Result<barqbeam_types::DetectedMedia, BarqBeamError> {
        crate::media::hosters::resolve_soundcloud_url(self.download_manager.client(), url).await
    }

    pub async fn list_youtube_subtitles(
        &self,
        url: &str,
    ) -> Result<Vec<crate::media::hosters::SubtitleTrack>, BarqBeamError> {
        crate::media::hosters::fetch_youtube_subtitle_tracks(self.download_manager.client(), url)
            .await
    }

    pub async fn fetch_subtitle_formatted(
        &self,
        track_url: &str,
        format: &str,
    ) -> Result<String, BarqBeamError> {
        crate::media::hosters::download_subtitle_formatted(
            self.download_manager.client(),
            track_url,
            format,
        )
        .await
    }

    /// Inspect a remote `.zip` archive via HTTP `Range` without downloading the full archive.
    pub async fn probe_remote_zip(
        &self,
        url: &str,
        cookies: Option<String>,
        headers: Option<HashMap<String, String>>,
    ) -> Result<barqbeam_types::RemoteZipProbeInfo, BarqBeamError> {
        crate::zip_peek::probe_remote_zip(
            self.download_manager.client(),
            url,
            cookies.as_deref(),
            headers.as_ref(),
        )
        .await
    }

    async fn spawn_zip_peek_task(
        &self,
        mut download: Download,
        job: crate::zip_peek::ZipPeekJob,
    ) -> Result<(), BarqBeamError> {
        download.status = DownloadStatus::Downloading;
        download.error = None;
        self.download_manager.db().upsert_download(&download).await?;
        self.emit(CoreEvent::DownloadStatusChanged {
            id: download.id,
            status: DownloadStatus::Downloading,
            error: None,
        });

        let download_id = download.id;
        let destination = download.destination.clone();
        let initial_filename = download.filename.clone();
        let client = self.download_manager.client().clone();
        let cancel_token = Arc::new(AtomicBool::new(false));
        let cancel_for_task = cancel_token.clone();
        let core = self.clone();

        let join_handle = tokio::spawn(async move {
            let result = crate::zip_peek::execute_zip_peek_download(
                &core,
                download_id,
                &client,
                &job.url,
                &job.entries,
                &destination,
                &job.folder_stem,
                job.cookies.as_deref(),
                job.headers.as_ref(),
                &cancel_for_task,
            )
            .await;

            core.hls_tasks.write().await.remove(&download_id);

            match result {
                Ok((final_path, total_bytes)) => {
                    crate::zip_peek::remove_job(&destination, download_id);
                    let final_filename = final_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&initial_filename)
                        .to_string();
                    if let Ok(Some(mut dl)) = core.download_manager.db().load_download(download_id).await {
                        dl.filename = final_filename;
                        dl.size = Some(total_bytes);
                        dl.downloaded = total_bytes;
                        dl.status = DownloadStatus::Completed;
                        dl.completed_at = Some(chrono::Utc::now());
                        dl.error = None;
                        let _ = core.download_manager.db().upsert_download(&dl).await;
                        core.emit(CoreEvent::DownloadUpdated { download: dl });
                    }
                    core.emit(CoreEvent::DownloadProgress {
                        id: download_id,
                        downloaded: total_bytes,
                        total: Some(total_bytes),
                        speed: 0,
                        eta: Some(0),
                    });
                    core.emit(CoreEvent::DownloadStatusChanged {
                        id: download_id,
                        status: DownloadStatus::Completed,
                        error: None,
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    if msg.contains("cancelled") || msg.contains("paused") {
                        info!("ZIP peek download stopped by user: {}", msg);
                    } else {
                        let _ = core
                            .download_manager
                            .db()
                            .update_download_status(download_id, DownloadStatus::Failed, Some(msg.clone()))
                            .await;
                        core.emit(CoreEvent::DownloadStatusChanged {
                            id: download_id,
                            status: DownloadStatus::Failed,
                            error: Some(msg),
                        });
                    }
                }
            }
        });

        self.hls_tasks.write().await.insert(
            download_id,
            HlsTaskHandle {
                cancel: cancel_token,
                abort_handle: join_handle.abort_handle(),
            },
        );
        Ok(())
    }

    /// Extract selected entries from a remote `.zip` archive via HTTP `Range`.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_zip_peek_download(
        &self,
        url: &str,
        entries: Vec<barqbeam_types::RemoteZipEntry>,
        destination: PathBuf,
        queue_id: Uuid,
        category_id: Option<Uuid>,
        filename: Option<String>,
        cookies: Option<String>,
        headers: Option<HashMap<String, String>>,
        auto_start: bool,
    ) -> Result<Download, BarqBeamError> {
        if entries.is_empty() {
            return Err(BarqBeamError::InvalidOperation(
                "Select at least one file from the ZIP archive".to_string(),
            ));
        }

        tokio::fs::create_dir_all(&destination).await?;

        let raw_display_name = if entries.len() == 1 {
            crate::zip_peek::sanitize_zip_entry_path(&entries[0].path)
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
                .unwrap_or_else(|| "extracted_file".to_string())
        } else {
            let base = filename
                .as_deref()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("archive.zip");
            let stripped = base
                .strip_suffix(".zip")
                .or_else(|| base.strip_suffix(".ZIP"))
                .unwrap_or(base)
                .trim();
            if stripped.is_empty() {
                "extracted_zip".to_string()
            } else {
                stripped.to_string()
            }
        };

        let unique_filename = Self::get_unique_filename(
            &destination,
            &raw_display_name,
            self.download_manager.db(),
            None,
        )
        .await;
        let est_size: u64 = entries
            .iter()
            .fold(0u64, |acc, e| acc.saturating_add(e.uncompressed_size));

        let mut download = Download::new(url.to_string(), destination.clone(), queue_id);
        download.category_id = category_id;
        download.filename = unique_filename.clone();
        download.size = (est_size > 0).then_some(est_size);
        download.downloaded = 0;
        download.status = if auto_start {
            DownloadStatus::Downloading
        } else {
            DownloadStatus::Queued
        };
        download.supports_range = true;
        download.cookies = cookies.clone();
        download.headers = headers.clone();

        let job = crate::zip_peek::ZipPeekJob {
            url: url.to_string(),
            entries,
            folder_stem: unique_filename,
            cookies,
            headers,
        };
        crate::zip_peek::save_job(&destination, download.id, &job)?;

        self.download_manager.db().upsert_download(&download).await?;
        self.emit(CoreEvent::DownloadAdded {
            download: download.clone(),
        });

        if auto_start {
            self.spawn_zip_peek_task(download.clone(), job).await?;
        }

        Ok(download)
    }

    /// Download an HLS or DASH stream (backwards-compatible helper).
    pub async fn download_hls_stream(
        &self,
        master_url: &str,
        variant_index: Option<usize>,
        filename: Option<String>,
        page_title: Option<String>,
        cookies: Option<String>,
        referrer: Option<String>,
        auto_start: bool,
    ) -> Result<Download, BarqBeamError> {
        let protocol = if crate::media::pipeline::is_dash_url(master_url) {
            barqbeam_types::MediaProtocol::Dash
        } else {
            barqbeam_types::MediaProtocol::Hls
        };
        self.download_media_stream(
            master_url,
            protocol,
            None,
            variant_index,
            filename,
            page_title,
            cookies,
            referrer,
            None,
            None,
            auto_start,
        )
        .await
    }

    /// Download HLS, DASH, or Direct Dual-Track (Video+Audio) media and remux with Pure Rust.
    #[allow(clippy::too_many_arguments)]
    pub async fn download_media_stream(
        &self,
        master_url: &str,
        protocol: barqbeam_types::MediaProtocol,
        audio_url: Option<String>,
        variant_index: Option<usize>,
        filename: Option<String>,
        page_title: Option<String>,
        cookies: Option<String>,
        referrer: Option<String>,
        headers: Option<HashMap<String, String>>,
        destination: Option<PathBuf>,
        auto_start: bool,
    ) -> Result<Download, BarqBeamError> {
        self.download_media_stream_with_options(
            master_url,
            protocol,
            audio_url,
            variant_index,
            filename,
            page_title,
            cookies,
            referrer,
            headers,
            destination,
            None,
            None,
            false,
            None,
            None,
            auto_start,
        )
        .await
    }

    /// Download HLS, DASH, or Direct media with optional Smart Clip (`clip_start_sec..clip_end_sec`),
    /// 1-click Audio-Only extraction, and embedded MP4 `tx3g` subtitles.
    #[allow(clippy::too_many_arguments)]
    pub async fn download_media_stream_with_options(
        &self,
        master_url: &str,
        protocol: barqbeam_types::MediaProtocol,
        audio_url: Option<String>,
        variant_index: Option<usize>,
        filename: Option<String>,
        page_title: Option<String>,
        cookies: Option<String>,
        referrer: Option<String>,
        headers: Option<HashMap<String, String>>,
        destination: Option<PathBuf>,
        clip_start_sec: Option<f64>,
        clip_end_sec: Option<f64>,
        audio_only: bool,
        subtitle_url: Option<String>,
        subtitle_lang: Option<String>,
        auto_start: bool,
    ) -> Result<Download, BarqBeamError> {
        self.download_media_stream_with_id(
            None,
            master_url,
            protocol,
            audio_url,
            variant_index,
            filename,
            page_title,
            cookies,
            referrer,
            headers,
            destination,
            clip_start_sec,
            clip_end_sec,
            audio_only,
            subtitle_url,
            subtitle_lang,
            auto_start,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_media_stream_with_id(
        &self,
        reuse_id: Option<Uuid>,
        master_url: &str,
        protocol: barqbeam_types::MediaProtocol,
        audio_url: Option<String>,
        variant_index: Option<usize>,
        filename: Option<String>,
        page_title: Option<String>,
        cookies: Option<String>,
        referrer: Option<String>,
        headers: Option<HashMap<String, String>>,
        destination_override: Option<PathBuf>,
        clip_start_sec: Option<f64>,
        clip_end_sec: Option<f64>,
        audio_only: bool,
        subtitle_url: Option<String>,
        subtitle_lang: Option<String>,
        auto_start: bool,
    ) -> Result<Download, BarqBeamError> {
        let clip = crate::media::ClipRange::from_options(clip_start_sec, clip_end_sec)?;
        let http_client = self.download_manager.client().clone();
        let (out_filename, extra_headers, video_specs, audio_specs_opt, video_base_sec, audio_base_sec) =
            crate::media::pipeline::prepare_media_plan(
                &http_client,
                master_url,
                protocol,
                audio_url.clone(),
                variant_index,
                filename,
                page_title,
                cookies.clone(),
                referrer.clone(),
                headers.clone(),
                clip,
                audio_only,
            )
            .await?;

        let settings = self.get_settings().await;
        let destination = destination_override.unwrap_or_else(|| settings.default_download_path.clone());
        tokio::fs::create_dir_all(&destination).await?;

        let initial_status = if auto_start {
            DownloadStatus::Downloading
        } else {
            DownloadStatus::Queued
        };

        let (download, unique_filename) = if let Some(existing_id) = reuse_id {
            match self.download_manager.db().load_download(existing_id).await {
                Ok(Some(mut dl)) => {
                    let fname_lower = dl.filename.to_lowercase();
                    let fname_stem = fname_lower
                        .trim_end_matches(".ts")
                        .trim_end_matches(".mp4")
                        .trim_end_matches(".webm");
                    if fname_stem == "master"
                        || fname_stem == "index"
                        || fname_stem == "playlist"
                        || fname_stem == "video"
                    {
                        dl.filename = out_filename.clone();
                    }
                    let fname = dl.filename.clone();
                    dl.url = master_url.to_string();
                    dl.status = initial_status;
                    dl.error = None;
                    if cookies.is_some() {
                        dl.cookies = cookies.clone();
                    }
                    if headers.is_some() {
                        dl.headers = headers.clone();
                    }
                    if referrer.is_some() {
                        dl.page_url = referrer.clone();
                    }
                    self.download_manager.db().upsert_download(&dl).await?;
                    self.emit(CoreEvent::DownloadStatusChanged {
                        id: dl.id,
                        status: initial_status,
                        error: None,
                    });
                    (dl, fname)
                }
                _ => {
                    let unique_filename = Self::get_unique_filename(
                        &destination,
                        &out_filename,
                        self.download_manager.db(),
                        None,
                    )
                    .await;
                    let est_sabr_size = crate::media::sabr::decode_sabr_url(master_url)
                        .and_then(|s| s.estimated_size);
                    let mut download = Download::new(master_url.to_string(), destination.clone(), Uuid::nil());
                    download.filename = unique_filename.clone();
                    download.status = initial_status;
                    download.cookies = cookies.clone();
                    download.headers = headers.clone();
                    download.page_url = referrer.clone();
                    download.size = est_sabr_size;
                    download.downloaded = 0;
                    self.download_manager.db().upsert_download(&download).await?;
                    self.emit(CoreEvent::DownloadAdded { download: download.clone() });
                    self.emit(CoreEvent::DownloadStatusChanged {
                        id: download.id,
                        status: initial_status,
                        error: None,
                    });
                    (download, unique_filename)
                }
            }
        } else {
            let unique_filename = Self::get_unique_filename(
                &destination,
                &out_filename,
                self.download_manager.db(),
                None,
            )
            .await;
            let est_sabr_size = crate::media::sabr::decode_sabr_url(master_url)
                .and_then(|s| s.estimated_size);
            let mut download = Download::new(master_url.to_string(), destination.clone(), Uuid::nil());
            download.filename = unique_filename.clone();
            download.status = initial_status;
            download.cookies = cookies.clone();
            download.headers = headers.clone();
            download.page_url = referrer.clone();
            download.size = est_sabr_size;
            download.downloaded = 0;
            self.download_manager.db().upsert_download(&download).await?;
            self.emit(CoreEvent::DownloadAdded { download: download.clone() });
            self.emit(CoreEvent::DownloadStatusChanged {
                id: download.id,
                status: initial_status,
                error: None,
            });
            (download, unique_filename)
        };

        // Persist job metadata so Pause -> Resume / Retry never drops companion tracks,
        // clip boundaries, or audio-only extraction mode.
        let download_id = download.id;
        let v_url_save = if protocol == barqbeam_types::MediaProtocol::Direct {
            video_specs
                .first()
                .map(|s| s.url.clone())
                .unwrap_or_else(|| master_url.to_string())
        } else {
            master_url.to_string()
        };
        let a_url_save = if protocol == barqbeam_types::MediaProtocol::Direct {
            audio_specs_opt
                .as_ref()
                .and_then(|s| s.first())
                .map(|s| s.url.clone())
                .or(audio_url)
        } else {
            audio_url
        };
        if a_url_save.is_some()
            || crate::media::youtube::is_googlevideo_playback_url(&v_url_save)
            || clip.is_some()
            || audio_only
            || subtitle_url.is_some()
        {
            let proto_str = match protocol {
                barqbeam_types::MediaProtocol::Hls => "hls",
                barqbeam_types::MediaProtocol::Dash => "dash",
                barqbeam_types::MediaProtocol::Direct => "direct",
            };
            let job = crate::media::pipeline::MediaJob {
                protocol: proto_str.to_string(),
                video_url: v_url_save,
                audio_url: a_url_save,
                page_url: referrer.clone().or_else(|| download.page_url.clone()),
                headers: headers.clone().or_else(|| download.headers.clone()),
                variant_index,
                clip_start_sec,
                clip_end_sec,
                audio_only,
                subtitle_url: subtitle_url.clone(),
                subtitle_lang: subtitle_lang.clone(),
            };
            if let Err(e) =
                crate::media::pipeline::save_media_job(&destination, download_id, &job).await
            {
                tracing::warn!("Failed to persist media_job.json for {}: {}", download_id, e);
            }
        }

        if !auto_start {
            return Ok(download);
        }

        let out_path = destination.join(&unique_filename);
        let cancel_token = Arc::new(AtomicBool::new(false));
        let core = self.clone();
        let cancel_for_task = cancel_token.clone();

        let join_handle = tokio::spawn(async move {
            let embedded_sub = if !audio_only {
                if let Some(ref sub_u) = subtitle_url {
                    let lang = subtitle_lang.clone().unwrap_or_else(|| "und".to_string());
                    match crate::media::hosters::fetch_subtitle_cues(&http_client, sub_u).await {
                        Ok(cues) if !cues.is_empty() => Some(crate::media::muxer::EmbeddedSubtitle {
                            language: lang.clone(),
                            name: lang,
                            cues,
                        }),
                        Ok(_) => {
                            tracing::warn!("[Subtitles] Empty caption track at {}, skipping embed", sub_u);
                            None
                        }
                        Err(e) => {
                            tracing::warn!("[Subtitles] Failed to fetch {} for embed ({}), continuing without subtitle", sub_u, e);
                            None
                        }
                    }
                } else {
                    None
                }
            } else {
                None
            };

            let result = crate::media::pipeline::execute_media_pipeline(
                &core,
                download_id,
                &http_client,
                protocol,
                &video_specs,
                audio_specs_opt.as_deref(),
                &out_path,
                &extra_headers,
                clip,
                audio_only,
                video_base_sec,
                audio_base_sec,
                embedded_sub.as_ref(),
                &cancel_for_task,
            )
            .await;

            core.hls_tasks.write().await.remove(&download_id);

            match result {
                Ok((final_path, total_bytes)) => {
                    let final_filename = final_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&unique_filename)
                        .to_string();

                    if let Ok(Some(mut dl)) = core.download_manager.db().load_download(download_id).await {
                        dl.filename = final_filename;
                        dl.size = Some(total_bytes);
                        dl.downloaded = total_bytes;
                        dl.status = DownloadStatus::Completed;
                        dl.completed_at = Some(chrono::Utc::now());
                        let _ = core.download_manager.db().upsert_download(&dl).await;
                        core.emit(CoreEvent::DownloadUpdated { download: dl });
                    }

                    core.emit(CoreEvent::DownloadProgress {
                        id: download_id,
                        downloaded: total_bytes,
                        total: Some(total_bytes),
                        speed: 0,
                        eta: Some(0),
                    });
                    core.emit(CoreEvent::DownloadStatusChanged {
                        id: download_id,
                        status: DownloadStatus::Completed,
                        error: None,
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    if msg.contains("cancelled") || msg.contains("paused") {
                        info!("Media download stopped by user: {}", msg);
                    } else {
                        let status = if matches!(e, BarqBeamError::LinkExpired { .. }) {
                            DownloadStatus::ExpiredLink
                        } else {
                            DownloadStatus::Failed
                        };
                        tracing::error!("Media download failed ({:?}): {}", status, msg);
                        let _ = core
                            .download_manager
                            .db()
                            .update_download_status(download_id, status, Some(msg.clone()))
                            .await;
                        core.emit(CoreEvent::DownloadStatusChanged {
                            id: download_id,
                            status,
                            error: Some(msg),
                        });
                    }
                }
            }
        });

        self.hls_tasks.write().await.insert(
            download_id,
            HlsTaskHandle {
                cancel: cancel_token,
                abort_handle: join_handle.abort_handle(),
            },
        );

        Ok(download)
    }

    // ========================================================================
    // Export/Import
    // ========================================================================
    
    /// Export all data
    pub async fn export_data(&self) -> Result<String, BarqBeamError> {
        let downloads = self.get_all_downloads().await?;
        let queues = self.get_queues().await;
        let settings = self.get_settings().await;
        
        let data = serde_json::json!({
            "version": 2,
            "downloads": downloads,
            "queues": queues,
            "settings": settings,
        });
        
        serde_json::to_string_pretty(&data)
            .map_err(|e| BarqBeamError::Serialization(e.to_string()))
    }
    
    /// Import data
    pub async fn import_data(&self, json: &str) -> Result<(), BarqBeamError> {
        let data: serde_json::Value =
            serde_json::from_str(json)
                .map_err(|e| BarqBeamError::Serialization(e.to_string()))?;
        
        // Import downloads
        if let Some(downloads) = data.get("downloads").and_then(|d| d.as_array()) {
            for download_value in downloads {
                if let Ok(download) = serde_json::from_value::<Download>(download_value.clone()) {
                    self.download_manager.db().upsert_download(&download).await?;
                }
            }
        }
        
        // Import queues
        if let Some(queues) = data.get("queues").and_then(|q| q.as_array()) {
            for queue_value in queues {
                if let Ok(queue) = serde_json::from_value::<Queue>(queue_value.clone()) {
                    self.storage.save_queue(&queue).await?;
                }
            }
        }
        
        // Import settings
        if let Some(settings_value) = data.get("settings") {
            if let Ok(settings) = serde_json::from_value::<Settings>(settings_value.clone()) {
                self.update_settings(settings).await?;
            }
        }
        
        Ok(())
    }
}

// Re-export for backwards compatibility
pub use engine::DownloadManager;
pub use engine::DownloadDatabase;

impl std::fmt::Debug for BarqBeamCore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BarqBeamCore")
            .field("download_manager", &"DownloadManager")
            .field("queue_manager", &"QueueManager")
            .finish()
    }
}
