//! Pure-Rust BitTorrent engine powered by `librqbit` (no external binaries or C++ deps).
//!
//! Design goals matching BarqBeam:
//! - **Zero idle cost**: `librqbit::Session` (and DHT) is initialized lazily on the first torrent
//!   probe, start, or resume so HTTP/video-only users pay zero sockets, threads, or memory.
//! - **IDM/FDM-style unified lifecycle**: Torrents use the same `Download` record, `CoreEvent`
//!   progress/status updates, SQLite DB, and native progress popup.
//! - **Auto-stop seeding on completion**: Once `stats.finished` is reached, the torrent is paused
//!   immediately so BarqBeam does not silently upload in the background.

use crate::engine::DownloadDatabase;
use crate::error::BarqBeamError;
use barqbeam_types::{
    CoreEvent, Download, DownloadStatus, TorrentFileEntry, TorrentProbeInfo,
};
use bytes::Bytes;
use chrono::Utc;
use librqbit::dht::DhtPersistenceConfig;
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ManagedTorrent,
    Session, SessionOptions, SessionPersistenceConfig,
};
use librqbit::api::TorrentIdOrHash;
use librqbit_core::hash_id::Id20;
use librqbit_core::magnet::Magnet;
use librqbit_core::torrent_metainfo::torrent_from_bytes;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, OnceCell, RwLock};
use tracing::{debug, info, warn};
use uuid::Uuid;

const MAGNET_PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const POLL_INTERVAL: Duration = Duration::from_millis(500);
const DB_CHECKPOINT_INTERVAL: Duration = Duration::from_secs(2);

/// Returns `true` if `raw` looks like a `magnet:?` URI.
pub fn is_magnet_url(raw: &str) -> bool {
    raw.trim().to_ascii_lowercase().starts_with("magnet:?")
}

/// Returns `true` if `raw` is an HTTP(S) URL whose path ends with `.torrent`.
pub fn is_torrent_file_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return false;
    }
    let path_only = lower.split('?').next().unwrap_or(&lower);
    let path_only = path_only.split('#').next().unwrap_or(path_only);
    path_only.ends_with(".torrent")
}

/// Returns `true` for any BitTorrent download URL (`magnet:?`, `torrent://`, or `*.torrent`).
pub fn is_torrent_download_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    is_magnet_url(trimmed) || lower.starts_with("torrent://") || is_torrent_file_url(trimmed)
}

/// Extract URL-decoded `dn=` display name from a magnet URI, if present.
pub fn extract_magnet_display_name(magnet: &str) -> Option<String> {
    let query = magnet.trim().split_once('?')?.1;
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=')?;
        if k.eq_ignore_ascii_case("dn") && !v.trim().is_empty() {
            let plus_fixed = v.replace('+', " ");
            let decoded = urlencoding::decode(&plus_fixed)
                .map(|cow| cow.into_owned())
                .unwrap_or(plus_fixed);
            let cleaned = decoded.trim();
            if !cleaned.is_empty() {
                return Some(cleaned.to_string());
            }
        }
    }
    None
}

/// Extract the BitTorrent v1 info-hash hex string from a magnet URI's `xt=urn:btih:...` parameter.
pub fn extract_magnet_info_hash(magnet: &str) -> Option<String> {
    if let Ok(parsed) = Magnet::parse(magnet.trim()) {
        if let Some(id20) = parsed.as_id20() {
            return Some(id20.as_string());
        }
    }
    let query = magnet.trim().split_once('?')?.1;
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=')?;
        if k.eq_ignore_ascii_case("xt") {
            let decoded = urlencoding::decode(v)
                .map(|c| c.into_owned())
                .unwrap_or_else(|_| v.to_string());
            let lower = decoded.to_ascii_lowercase();
            if let Some(raw_hash) = lower.strip_prefix("urn:btih:") {
                let hash_part = raw_hash.split('&').next().unwrap_or(raw_hash).trim();
                if let Ok(id20) = Id20::from_str(hash_part) {
                    return Some(id20.as_string());
                }
                if !hash_part.is_empty() {
                    return Some(hash_part.to_string());
                }
            }
        }
    }
    None
}

/// Sanitize a torrent/file name so it is safe on Windows filesystems.
pub fn sanitize_torrent_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => ' ',
            _ => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "Torrent Download".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Parse raw `.torrent` bytes offline without starting DHT or touching the network.
pub fn parse_torrent_bytes(bytes: &[u8]) -> Result<TorrentProbeInfo, BarqBeamError> {
    let meta = torrent_from_bytes(bytes)
        .map_err(|e| BarqBeamError::Unknown(format!("Invalid .torrent metadata: {}", e)))?;
    let info_hash = meta.info_hash.as_string();
    let validated = meta
        .info
        .data
        .validate()
        .map_err(|e| BarqBeamError::Unknown(format!("Invalid .torrent info dictionary: {}", e)))?;

    let mut files = Vec::new();
    let mut non_padding_total: u64 = 0;
    for (index, fd) in validated.iter_file_details().enumerate() {
        if fd.attrs().padding {
            continue;
        }
        non_padding_total = non_padding_total.saturating_add(fd.len);
        files.push(TorrentFileEntry {
            index,
            path: fd.filename.to_string(),
            size: fd.len,
        });
    }

    let name = validated
        .name()
        .map(|n| n.into_owned())
        .or_else(|| files.first().map(|f| f.path.clone()))
        .unwrap_or_else(|| format!("torrent-{}", &info_hash[..8.min(info_hash.len())]));

    let total_size = if non_padding_total > 0 {
        non_padding_total
    } else {
        validated.lengths().total_length()
    };

    Ok(TorrentProbeInfo {
        info_hash,
        name,
        total_size,
        files,
        is_magnet: false,
        metadata_resolved: true,
    })
}

/// Persisted sidecar metadata stored under `<data_dir>/torrents/meta/<download_id>.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedTorrentMeta {
    pub download_id: Uuid,
    pub info_hash: Option<String>,
    pub magnet_url: Option<String>,
    pub torrent_file_path: Option<PathBuf>,
    pub only_files: Option<Vec<usize>>,
    pub output_folder: PathBuf,
    #[serde(default)]
    pub file_count: Option<usize>,
}

struct ActiveTorrent {
    torrent_id: usize,
    handle: Arc<ManagedTorrent>,
    abort_handle: tokio::task::AbortHandle,
}

/// Manages the lazy `librqbit` session and active torrent tasks.
pub struct TorrentManager {
    data_dir: PathBuf,
    session: OnceCell<Arc<Session>>,
    active: Arc<RwLock<HashMap<Uuid, ActiveTorrent>>>,
}

impl TorrentManager {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            session: OnceCell::new(),
            active: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    fn meta_dir(&self) -> PathBuf {
        self.data_dir.join("torrents").join("meta")
    }

    fn meta_json_path(&self, id: Uuid) -> PathBuf {
        self.meta_dir().join(format!("{}.json", id))
    }

    fn meta_torrent_path(&self, id: Uuid) -> PathBuf {
        self.meta_dir().join(format!("{}.torrent", id))
    }

    pub fn has_persisted_meta(&self, id: Uuid) -> bool {
        self.meta_json_path(id).exists()
    }

    pub fn load_meta(&self, id: Uuid) -> Option<PersistedTorrentMeta> {
        let raw = std::fs::read(self.meta_json_path(id)).ok()?;
        serde_json::from_slice(&raw).ok()
    }

    pub fn save_meta(&self, meta: &PersistedTorrentMeta) -> Result<(), BarqBeamError> {
        let dir = self.meta_dir();
        std::fs::create_dir_all(&dir)?;
        let bytes = serde_json::to_vec_pretty(meta)
            .map_err(|e| BarqBeamError::Serialization(e.to_string()))?;
        std::fs::write(self.meta_json_path(meta.download_id), bytes)?;
        Ok(())
    }

    pub fn save_torrent_bytes(&self, id: Uuid, bytes: &[u8]) -> Result<PathBuf, BarqBeamError> {
        let dir = self.meta_dir();
        std::fs::create_dir_all(&dir)?;
        let path = self.meta_torrent_path(id);
        std::fs::write(&path, bytes)?;
        Ok(path)
    }

    pub fn remove_meta(&self, id: Uuid) {
        let _ = std::fs::remove_file(self.meta_json_path(id));
        let _ = std::fs::remove_file(self.meta_torrent_path(id));
    }

    pub async fn is_active(&self, id: Uuid) -> bool {
        self.active.read().await.contains_key(&id)
    }

    pub async fn active_ids(&self) -> Vec<Uuid> {
        self.active.read().await.keys().copied().collect()
    }

    /// Lazily create (or return) the shared `librqbit::Session` on first torrent usage.
    async fn get_session(&self) -> Result<Arc<Session>, BarqBeamError> {
        let data_dir = self.data_dir.clone();
        self.session
            .get_or_try_init(|| async move {
                let root = data_dir.join("torrents");
                let default_out = root.join("default_out");
                let session_dir = root.join("session");
                let dht_file = root.join("dht.json");
                tokio::fs::create_dir_all(&default_out).await?;
                tokio::fs::create_dir_all(&session_dir).await?;

                let opts = SessionOptions {
                    dht: Some(DhtSessionConfig {
                        persistence: Some(DhtPersistenceConfig {
                            dump_interval: None,
                            config_filename: Some(dht_file),
                        }),
                        ..Default::default()
                    }),
                    fastresume: true,
                    persistence: Some(SessionPersistenceConfig::Json {
                        folder: Some(session_dir),
                    }),
                    disable_trackers: false,
                    ..Default::default()
                };

                info!("Initializing lazy librqbit session in {}", root.display());
                Session::new_with_opts(default_out, opts)
                    .await
                    .map_err(|e| BarqBeamError::Unknown(format!("Failed to start torrent engine: {}", e)))
            })
            .await
            .cloned()
    }

    /// Probe a `.torrent` byte slice, an HTTP `.torrent` URL, or a `magnet:` URI.
    pub async fn probe_torrent(
        &self,
        source_url: Option<&str>,
        torrent_bytes: Option<&[u8]>,
        http_client: &reqwest::Client,
    ) -> Result<TorrentProbeInfo, BarqBeamError> {
        if let Some(bytes) = torrent_bytes {
            return parse_torrent_bytes(bytes);
        }

        let raw_url = source_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| BarqBeamError::InvalidUrl("Empty torrent source".to_string()))?;

        if is_torrent_file_url(raw_url) {
            let resp = http_client
                .get(raw_url)
                .timeout(Duration::from_secs(15))
                .send()
                .await?;
            if !resp.status().is_success() {
                return Err(BarqBeamError::ServerError {
                    status: resp.status().as_u16(),
                    message: format!("Failed to fetch .torrent file (HTTP {})", resp.status()),
                });
            }
            let bytes = resp.bytes().await?;
            return parse_torrent_bytes(&bytes);
        }

        if !is_magnet_url(raw_url) {
            return Err(BarqBeamError::InvalidUrl(raw_url.to_string()));
        }

        let fallback_name = extract_magnet_display_name(raw_url)
            .unwrap_or_else(|| "Torrent Download".to_string());
        let fallback_hash = extract_magnet_info_hash(raw_url).unwrap_or_default();

        let session = self.get_session().await?;
        let opts = AddTorrentOptions {
            list_only: true,
            ..Default::default()
        };

        let probe_res = tokio::time::timeout(
            MAGNET_PROBE_TIMEOUT,
            session.add_torrent(AddTorrent::from_url(raw_url), Some(opts)),
        )
        .await;

        match probe_res {
            Ok(Ok(AddTorrentResponse::ListOnly(resp))) => {
                let info_hash = resp.info_hash.as_string();
                let mut files = Vec::new();
                let mut non_padding_total: u64 = 0;
                for (index, fd) in resp.info.iter_file_details().enumerate() {
                    if fd.attrs().padding {
                        continue;
                    }
                    non_padding_total = non_padding_total.saturating_add(fd.len);
                    files.push(TorrentFileEntry {
                        index,
                        path: fd.filename.to_string(),
                        size: fd.len,
                    });
                }
                let name = resp
                    .info
                    .name()
                    .map(|n| n.into_owned())
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| extract_magnet_display_name(raw_url))
                    .unwrap_or(fallback_name);
                let total_size = if non_padding_total > 0 {
                    non_padding_total
                } else {
                    resp.info.lengths().total_length()
                };

                Ok(TorrentProbeInfo {
                    info_hash,
                    name,
                    total_size,
                    files,
                    is_magnet: true,
                    metadata_resolved: true,
                })
            }
            Ok(Ok(other)) => {
                if let Some(handle) = other.into_handle() {
                    let info_hash = handle.info_hash().as_string();
                    let name = handle.name().unwrap_or(fallback_name);
                    let stats = handle.stats();
                    let files = handle
                        .with_metadata(|meta| {
                            meta.file_infos
                                .iter()
                                .enumerate()
                                .filter(|(_, fi)| !fi.attrs.padding)
                                .map(|(index, fi)| TorrentFileEntry {
                                    index,
                                    path: fi.relative_filename.to_string_lossy().to_string(),
                                    size: fi.len,
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    return Ok(TorrentProbeInfo {
                        info_hash,
                        name,
                        total_size: stats.total_bytes,
                        files,
                        is_magnet: true,
                        metadata_resolved: true,
                    });
                }
                Ok(TorrentProbeInfo {
                    info_hash: fallback_hash,
                    name: fallback_name,
                    total_size: 0,
                    files: Vec::new(),
                    is_magnet: true,
                    metadata_resolved: false,
                })
            }
            Ok(Err(e)) => {
                warn!("Magnet probe failed for {}: {}; returning fallback metadata", raw_url, e);
                Ok(TorrentProbeInfo {
                    info_hash: fallback_hash,
                    name: fallback_name,
                    total_size: 0,
                    files: Vec::new(),
                    is_magnet: true,
                    metadata_resolved: false,
                })
            }
            Err(_) => {
                debug!("Magnet probe timed out after {:?}; returning fallback metadata", MAGNET_PROBE_TIMEOUT);
                Ok(TorrentProbeInfo {
                    info_hash: fallback_hash,
                    name: fallback_name,
                    total_size: 0,
                    files: Vec::new(),
                    is_magnet: true,
                    metadata_resolved: false,
                })
            }
        }
    }

    /// Resolve output folder based on single-file vs multi-file torrent layout so `destination.join(&filename)`
    /// points to the single file (or the torrent's dedicated folder for multi-file torrents).
    pub fn resolve_output_folder(
        destination: &Path,
        filename: &str,
        file_count: Option<usize>,
    ) -> PathBuf {
        match file_count {
            Some(n) if n > 1 => destination.join(sanitize_torrent_name(filename)),
            _ => destination.to_path_buf(),
        }
    }

    /// Start or resume a torrent download and stream progress/status events to `DownloadDatabase` & UI.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_or_resume(
        &self,
        download: &mut Download,
        db: &DownloadDatabase,
        event_tx: &broadcast::Sender<CoreEvent>,
        torrent_bytes: Option<Vec<u8>>,
        only_files_override: Option<Vec<usize>>,
        file_count_hint: Option<usize>,
        speed_limit: Option<u64>,
    ) -> Result<(), BarqBeamError> {
        if self.active.read().await.contains_key(&download.id) {
            debug!("[torrent] Download {} already active, skipping", download.id);
            return Ok(());
        }

        let existing_meta = self.load_meta(download.id);
        let effective_only_files = only_files_override
            .or_else(|| existing_meta.as_ref().and_then(|m| m.only_files.clone()));

        let cached_bytes = if let Some(b) = torrent_bytes {
            let _ = self.save_torrent_bytes(download.id, &b);
            Some(b)
        } else if let Some(ref meta) = existing_meta {
            if let Some(ref p) = meta.torrent_file_path {
                std::fs::read(p).ok()
            } else {
                std::fs::read(self.meta_torrent_path(download.id)).ok()
            }
        } else {
            std::fs::read(self.meta_torrent_path(download.id)).ok()
        };

        let mut detected_file_count = file_count_hint.or_else(|| existing_meta.as_ref().and_then(|m| m.file_count));
        if detected_file_count.is_none() {
            if let Some(ref b) = cached_bytes {
                if let Ok(parsed) = parse_torrent_bytes(b) {
                    detected_file_count = Some(parsed.files.len());
                }
            }
        }

        let output_folder = existing_meta
            .as_ref()
            .map(|m| m.output_folder.clone())
            .unwrap_or_else(|| {
                Self::resolve_output_folder(&download.destination, &download.filename, detected_file_count)
            });
        tokio::fs::create_dir_all(&output_folder).await?;

        let magnet_url = existing_meta
            .as_ref()
            .and_then(|m| m.magnet_url.clone())
            .or_else(|| is_magnet_url(&download.url).then(|| download.url.clone()));

        let session = self.get_session().await?;

        let ratelimits = LimitsConfig {
            download_bps: speed_limit.and_then(|v| NonZeroU32::new(v.min(u32::MAX as u64) as u32)),
            upload_bps: None,
        };

        let opts = AddTorrentOptions {
            paused: false,
            overwrite: true,
            output_folder: Some(output_folder.to_string_lossy().to_string()),
            only_files: effective_only_files.clone(),
            ratelimits,
            ..Default::default()
        };

        let add_arg: AddTorrent<'_> = if let Some(ref bytes) = cached_bytes {
            AddTorrent::from_bytes(Bytes::copy_from_slice(bytes))
        } else if let Some(ref mag) = magnet_url {
            AddTorrent::from_url(mag.as_str())
        } else if is_torrent_file_url(&download.url) || is_magnet_url(&download.url) {
            AddTorrent::from_url(download.url.as_str())
        } else {
            return Err(BarqBeamError::InvalidOperation(
                "Missing .torrent file data or magnet link to resume this torrent".to_string(),
            ));
        };

        let resp = session
            .add_torrent(add_arg, Some(opts))
            .await
            .map_err(|e| BarqBeamError::Unknown(format!("Torrent start failed: {}", e)))?;

        let (tid, handle) = match resp {
            AddTorrentResponse::Added(tid, handle) => (tid, handle),
            AddTorrentResponse::AlreadyManaged(existing_tid, existing_handle) => {
                let in_use = self
                    .active
                    .read()
                    .await
                    .values()
                    .any(|a| a.torrent_id == existing_tid);
                if !in_use && existing_meta.is_none() {
                    // Fresh download colliding with a stale finished session entry: remove old session
                    // handle (without deleting files) and re-add cleanly so output_folder & file selection apply.
                    let _ = session
                        .delete(TorrentIdOrHash::Id(existing_tid), false)
                        .await;
                    let retry_opts = AddTorrentOptions {
                        paused: false,
                        overwrite: true,
                        output_folder: Some(output_folder.to_string_lossy().to_string()),
                        only_files: effective_only_files.clone(),
                        ratelimits,
                        ..Default::default()
                    };
                    let retry_arg: AddTorrent<'_> = if let Some(ref bytes) = cached_bytes {
                        AddTorrent::from_bytes(Bytes::copy_from_slice(bytes))
                    } else if let Some(ref mag) = magnet_url {
                        AddTorrent::from_url(mag.as_str())
                    } else {
                        AddTorrent::from_url(download.url.as_str())
                    };
                    match session
                        .add_torrent(retry_arg, Some(retry_opts))
                        .await
                        .map_err(|e| BarqBeamError::Unknown(format!("Torrent restart failed: {}", e)))?
                    {
                        AddTorrentResponse::Added(new_tid, new_handle) => (new_tid, new_handle),
                        AddTorrentResponse::AlreadyManaged(new_tid, new_handle) => {
                            if let Some(ref files) = effective_only_files {
                                let set: HashSet<usize> = files.iter().copied().collect();
                                let _ = session.update_only_files(&new_handle, &set).await;
                            } else if let Ok(all_set) = new_handle.with_metadata(|m| {
                                (0..m.file_infos.len()).collect::<HashSet<usize>>()
                            }) {
                                let _ = session.update_only_files(&new_handle, &all_set).await;
                            }
                            if new_handle.is_paused() {
                                let _ = session.unpause(&new_handle).await;
                            }
                            (new_tid, new_handle)
                        }
                        AddTorrentResponse::ListOnly(_) => {
                            return Err(BarqBeamError::Unknown(
                                "Unexpected ListOnly response while restarting torrent".to_string(),
                            ));
                        }
                    }
                } else {
                    if let Some(ref files) = effective_only_files {
                        let set: HashSet<usize> = files.iter().copied().collect();
                        let _ = session.update_only_files(&existing_handle, &set).await;
                    } else if let Ok(all_set) = existing_handle.with_metadata(|m| {
                        (0..m.file_infos.len()).collect::<HashSet<usize>>()
                    }) {
                        let _ = session.update_only_files(&existing_handle, &all_set).await;
                    }
                    if existing_handle.is_paused() {
                        let _ = session.unpause(&existing_handle).await;
                    }
                    (existing_tid, existing_handle)
                }
            }
            AddTorrentResponse::ListOnly(_) => {
                return Err(BarqBeamError::Unknown(
                    "Unexpected ListOnly response while starting torrent".to_string(),
                ));
            }
        };

        let info_hash = handle.info_hash().as_string();
        if detected_file_count.is_none() {
            if let Ok(cnt) = handle.with_metadata(|m| m.file_infos.iter().filter(|f| !f.attrs.padding).count()) {
                detected_file_count = Some(cnt);
            }
        }

        // Persist updated metadata
        let torrent_path_on_disk = if cached_bytes.is_some() {
            Some(self.meta_torrent_path(download.id))
        } else {
            None
        };
        let meta_to_save = PersistedTorrentMeta {
            download_id: download.id,
            info_hash: Some(info_hash.clone()),
            magnet_url: magnet_url.clone(),
            torrent_file_path: torrent_path_on_disk,
            only_files: effective_only_files.clone(),
            output_folder: output_folder.clone(),
            file_count: detected_file_count,
        };
        let _ = self.save_meta(&meta_to_save);

        // Update placeholder name / size if available immediately
        if let Some(resolved_name) = handle.name() {
            let safe = sanitize_torrent_name(&resolved_name);
            let is_placeholder = download.filename.is_empty()
                || download.filename == "Torrent Download"
                || download.filename.starts_with("magnet")
                || download.filename == "download";
            if is_placeholder && !safe.is_empty() {
                download.filename = safe;
            }
        }
        let init_stats = handle.stats();
        if init_stats.total_bytes > 0 {
            let selected_total = compute_selected_total(&handle, &effective_only_files)
                .unwrap_or(init_stats.total_bytes);
            if selected_total > 0 {
                download.size = Some(selected_total);
            }
            download.downloaded = init_stats.progress_bytes;
        }
        download.status = DownloadStatus::Downloading;
        download.error = None;
        db.upsert_download(download).await?;

        let _ = event_tx.send(CoreEvent::DownloadUpdated {
            download: download.clone(),
        });
        let _ = event_tx.send(CoreEvent::DownloadStatusChanged {
            id: download.id,
            status: DownloadStatus::Downloading,
            error: None,
        });

        // Spawn watcher task to forward live stats and auto-stop seeding on completion
        let dl_id = download.id;
        let db_clone = db.clone();
        let tx_clone = event_tx.clone();
        let active_map = self.active.clone();
        let session_clone = session.clone();
        let handle_clone = handle.clone();
        let info_hash_clone = info_hash.clone();
        let only_files_for_task = effective_only_files;

        let join_handle = tokio::spawn(async move {
            let mut last_checkpoint = Instant::now();
            let mut metadata_updated_in_db = false;

            loop {
                tokio::time::sleep(POLL_INTERVAL).await;
                let stats = handle_clone.stats();

                let selected_total = compute_selected_total(&handle_clone, &only_files_for_task)
                    .unwrap_or(stats.total_bytes);
                let total_opt = (selected_total > 0).then_some(selected_total);
                let downloaded = stats.progress_bytes;
                let speed = stats
                    .live
                    .as_ref()
                    .map(|l| l.download_speed.as_bytes())
                    .unwrap_or(0);
                let eta = if speed > 0 && selected_total > downloaded {
                    Some((selected_total - downloaded) / speed)
                } else {
                    None
                };

                if !metadata_updated_in_db && selected_total > 0 {
                    if let Ok(Some(mut dl)) = db_clone.load_download(dl_id).await {
                        let mut dirty = false;
                        if let Some(resolved_name) = handle_clone.name() {
                            let safe = sanitize_torrent_name(&resolved_name);
                            if (dl.filename == "Torrent Download" || dl.filename.starts_with("magnet"))
                                && !safe.is_empty()
                            {
                                dl.filename = safe;
                                dirty = true;
                            }
                        }
                        if dl.size != total_opt {
                            dl.size = total_opt;
                            dirty = true;
                        }
                        if dirty {
                            let _ = db_clone.upsert_download(&dl).await;
                            let _ = tx_clone.send(CoreEvent::DownloadUpdated { download: dl });
                        }
                        metadata_updated_in_db = true;
                    }
                }

                let _ = tx_clone.send(CoreEvent::DownloadProgress {
                    id: dl_id,
                    downloaded,
                    total: total_opt,
                    speed,
                    eta,
                });

                if let Some(err) = stats.error.clone() {
                    active_map.write().await.remove(&dl_id);
                    let _ = db_clone
                        .update_download_status(dl_id, DownloadStatus::Failed, Some(err.clone()))
                        .await;
                    let _ = tx_clone.send(CoreEvent::DownloadStatusChanged {
                        id: dl_id,
                        status: DownloadStatus::Failed,
                        error: Some(err),
                    });
                    break;
                }

                if stats.finished && selected_total > 0 {
                    // Remove finished torrent from the active librqbit session (preserving downloaded files)
                    // so seeding stops immediately and adding the same torrent later with a different
                    // file selection starts cleanly.
                    let _ = session_clone.delete(TorrentIdOrHash::Id(tid), false).await;
                    active_map.write().await.remove(&dl_id);

                    let final_bytes = selected_total.max(downloaded);
                    if let Ok(Some(mut dl)) = db_clone.load_download(dl_id).await {
                        dl.downloaded = final_bytes;
                        dl.size = Some(final_bytes);
                        dl.status = DownloadStatus::Completed;
                        dl.completed_at = Some(Utc::now());
                        dl.error = None;
                        let _ = db_clone.upsert_download(&dl).await;
                        let _ = tx_clone.send(CoreEvent::DownloadUpdated { download: dl });
                    }
                    let _ = tx_clone.send(CoreEvent::DownloadProgress {
                        id: dl_id,
                        downloaded: final_bytes,
                        total: Some(final_bytes),
                        speed: 0,
                        eta: Some(0),
                    });
                    let _ = tx_clone.send(CoreEvent::DownloadStatusChanged {
                        id: dl_id,
                        status: DownloadStatus::Completed,
                        error: None,
                    });
                    info!(
                        "Torrent download {} ({}) completed; seeding paused automatically",
                        dl_id, info_hash_clone
                    );
                    break;
                }

                if last_checkpoint.elapsed() >= DB_CHECKPOINT_INTERVAL {
                    last_checkpoint = Instant::now();
                    if let Ok(Some(mut dl)) = db_clone.load_download(dl_id).await {
                        if dl.downloaded != downloaded || dl.size != total_opt {
                            dl.downloaded = downloaded;
                            dl.size = total_opt.or(dl.size);
                            let _ = db_clone.upsert_download(&dl).await;
                        }
                    }
                }
            }
        });

        self.active.write().await.insert(
            download.id,
            ActiveTorrent {
                torrent_id: tid,
                handle,
                abort_handle: join_handle.abort_handle(),
            },
        );

        Ok(())
    }

    /// Pause an active torrent download cleanly. Returns `true` if `id` is a managed torrent.
    pub async fn pause(&self, id: Uuid) -> Result<bool, BarqBeamError> {
        let active_opt = self.active.write().await.remove(&id);
        if let Some(active) = active_opt {
            active.abort_handle.abort();
            if let Some(session) = self.session.get() {
                let _ = session.pause(&active.handle).await;
            }
            return Ok(true);
        }
        Ok(self.has_persisted_meta(id))
    }

    /// Cancel or delete a torrent download, optionally deleting downloaded files on disk.
    /// Returns `true` if `id` belonged to the torrent engine.
    pub async fn cancel_or_delete(
        &self,
        id: Uuid,
        delete_files: bool,
        remove_metadata: bool,
    ) -> Result<bool, BarqBeamError> {
        let active_opt = self.active.write().await.remove(&id);
        let meta = self.load_meta(id);
        let is_torrent = active_opt.is_some() || meta.is_some();

        if let Some(active) = active_opt {
            active.abort_handle.abort();
            if let Some(session) = self.session.get() {
                let _ = session
                    .delete(TorrentIdOrHash::Id(active.torrent_id), delete_files)
                    .await;
            }
        } else if let Some(ref m) = meta {
            if let (Some(session), Some(ref hash_str)) = (self.session.get(), &m.info_hash) {
                if let Ok(hash) = Id20::from_str(hash_str) {
                    let _ = session.delete(TorrentIdOrHash::Hash(hash), delete_files).await;
                }
            }
            if delete_files && m.file_count.unwrap_or(0) > 1 && m.output_folder.exists() {
                let _ = tokio::fs::remove_dir_all(&m.output_folder).await;
            }
        }

        if remove_metadata {
            self.remove_meta(id);
        }

        Ok(is_torrent)
    }
}

fn compute_selected_total(
    handle: &ManagedTorrent,
    only_files: &Option<Vec<usize>>,
) -> Option<u64> {
    handle
        .with_metadata(|meta| {
            let selected_set: Option<HashSet<usize>> = only_files
                .as_ref()
                .map(|v| v.iter().copied().collect());
            meta.file_infos
                .iter()
                .enumerate()
                .filter(|(idx, fi)| {
                    !fi.attrs.padding
                        && selected_set
                            .as_ref()
                            .map(|s| s.contains(idx))
                            .unwrap_or(true)
                })
                .map(|(_, fi)| fi.len)
                .sum::<u64>()
        })
        .ok()
        .filter(|&sum| sum > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_synthetic_single_file_torrent(name: &str, length: u64) -> Vec<u8> {
        let info = format!(
            "d6:lengthi{}e4:name{}:{}12:piece lengthi16384e6:pieces20:01234567890123456789e",
            length,
            name.len(),
            name
        );
        format!("d8:announce21:http://127.0.0.1:69694:info{}e", info).into_bytes()
    }

    fn build_synthetic_multi_file_torrent(folder: &str) -> Vec<u8> {
        let f1 = "d6:lengthi1024e4:pathl10:readme.txtee";
        let f2 = "d6:lengthi2048e4:pathl3:sub8:data.binee";
        let info = format!(
            "d5:filesl{}{}e4:name{}:{}12:piece lengthi16384e6:pieces20:01234567890123456789e",
            f1,
            f2,
            folder.len(),
            folder
        );
        format!("d8:announce21:http://127.0.0.1:69694:info{}e", info).into_bytes()
    }

    #[test]
    fn magnet_and_torrent_url_detection() {
        let mag = "magnet:?xt=urn:btih:c12fe1c06bba254a9dc9f519b335aa7c1367a88a&dn=Ubuntu+24.04+LTS";
        assert!(is_magnet_url(mag));
        assert!(is_torrent_download_url(mag));
        assert_eq!(
            extract_magnet_display_name(mag).as_deref(),
            Some("Ubuntu 24.04 LTS")
        );
        assert_eq!(
            extract_magnet_info_hash(mag).as_deref(),
            Some("c12fe1c06bba254a9dc9f519b335aa7c1367a88a")
        );

        assert!(is_torrent_file_url("https://example.com/files/distro.torrent?token=1"));
        assert!(is_torrent_download_url("https://example.com/files/distro.torrent"));
        assert!(!is_torrent_file_url("https://example.com/files/distro.iso"));
    }

    #[test]
    fn offline_parse_single_and_multi_file_torrent() {
        let single_bytes = build_synthetic_single_file_torrent("ubuntu.iso", 4096);
        let single = parse_torrent_bytes(&single_bytes).expect("single torrent parses");
        assert_eq!(single.name, "ubuntu.iso");
        assert_eq!(single.total_size, 4096);
        assert_eq!(single.info_hash.len(), 40);
        assert!(!single.is_magnet);
        assert!(single.metadata_resolved);
        assert_eq!(single.files.len(), 1);
        assert_eq!(single.files[0].index, 0);
        assert_eq!(single.files[0].path, "ubuntu.iso");
        assert_eq!(single.files[0].size, 4096);

        let multi_bytes = build_synthetic_multi_file_torrent("MyRelease");
        let multi = parse_torrent_bytes(&multi_bytes).expect("multi torrent parses");
        assert_eq!(multi.name, "MyRelease");
        assert_eq!(multi.total_size, 3072);
        assert_eq!(multi.files.len(), 2);
        assert_eq!(multi.files[0].index, 0);
        assert_eq!(multi.files[0].size, 1024);
        assert_eq!(multi.files[1].index, 1);
        assert_eq!(multi.files[1].size, 2048);
    }
}
