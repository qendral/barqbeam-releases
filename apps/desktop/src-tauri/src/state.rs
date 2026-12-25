//! Application state management

use crate::browser_server::{BrowserServer, WsRpcHub};
use crate::window_manager::WindowManager;
use barqbeam_core::BarqBeamCore;
use barqbeam_types::{CoreEvent, DownloadStatus};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::RwLock;
use uuid::Uuid;

/// Application state managed by Tauri
pub struct AppState {
    pub core: Arc<RwLock<Option<BarqBeamCore>>>,
    pub window_manager: Arc<WindowManager>,
    pub minimize_to_tray: Arc<AtomicBool>,
    pub native_progress_popup: Arc<AtomicBool>,
    pub ws_hub: Arc<WsRpcHub>,
    #[allow(dead_code)]
    pub data_dir: PathBuf,
}

impl AppState {
    pub async fn new(data_dir: PathBuf) -> Result<Self, barqbeam_core::BarqBeamError> {
        let core = BarqBeamCore::new(data_dir.clone()).await?;
        let initial_settings = core.get_settings().await;
        let initial_minimize = initial_settings.minimize_to_tray;
        let initial_native_popup = initial_settings.native_progress_popup;

        Ok(Self {
            core: Arc::new(RwLock::new(Some(core))),
            window_manager: Arc::new(WindowManager::new()),
            minimize_to_tray: Arc::new(AtomicBool::new(initial_minimize)),
            native_progress_popup: Arc::new(AtomicBool::new(initial_native_popup)),
            ws_hub: Arc::new(WsRpcHub::default()),
            data_dir,
        })
    }

    /// Start the browser integration server
    pub fn start_browser_server(&self, app_handle: AppHandle) {
        let core = self.core.clone();
        let ws_hub = self.ws_hub.clone();
        
        tauri::async_runtime::spawn(async move {
            let guard = core.read().await;
            if let Some(core) = guard.as_ref() {
                let settings = core.get_settings().await;
                let port = settings.browser_integration_port;
                let core_clone = core.clone();
                drop(guard); // Release lock before starting server
                
                let mut server = BrowserServer::new(core_clone, app_handle, port, ws_hub);
                if let Err(e) = server.start().await {
                    tracing::error!("Failed to start browser integration server: {}", e);
                }
            }
        });
    }

    /// Start forwarding core events to the Tauri frontend
    pub fn start_event_forwarding(&self, app_handle: AppHandle) {
        let core = self.core.clone();
        
        tauri::async_runtime::spawn(async move {
            let guard = core.read().await;
            if let Some(core) = guard.as_ref() {
                let mut rx = core.subscribe();
                drop(guard); // Release lock before loop

                let mut active_speeds: HashMap<Uuid, u64> = HashMap::new();
                let mut last_tooltip_update = Instant::now() - Duration::from_secs(5);
                let mut had_active = false;

                loop {
                    match rx.recv().await {
                        Ok(event) => {
                            let mut force_tooltip = false;
                            match &event {
                                CoreEvent::DownloadProgress { id, speed, .. } => {
                                    active_speeds.insert(*id, *speed);
                                    if !had_active {
                                        force_tooltip = true;
                                    }
                                }
                                CoreEvent::DownloadStatusChanged { id, status, .. } => {
                                    if *status != DownloadStatus::Downloading
                                        && active_speeds.remove(id).is_some()
                                    {
                                        force_tooltip = true;
                                    }
                                }
                                CoreEvent::DownloadRemoved { id } => {
                                    if active_speeds.remove(id).is_some() {
                                        force_tooltip = true;
                                    }
                                }
                                _ => {}
                            }

                            let now = Instant::now();
                            if force_tooltip
                                || (!active_speeds.is_empty()
                                    && now.duration_since(last_tooltip_update)
                                        >= Duration::from_secs(1))
                            {
                                last_tooltip_update = now;
                                had_active = !active_speeds.is_empty();
                                let tooltip = if active_speeds.is_empty() {
                                    "BarqBeam - Download Manager".to_string()
                                } else {
                                    let total_speed: u64 = active_speeds.values().sum();
                                    format!(
                                        "BarqBeam — {} active ({})",
                                        active_speeds.len(),
                                        format_tray_speed(total_speed)
                                    )
                                };
                                crate::tray::update_tray_tooltip(&app_handle, &tooltip);
                            }

                            // Skip JSON serialization and WebView IPC only when no windows (main or floating dl-*) are open
                            if !WindowManager::has_any_open_window(&app_handle) {
                                continue;
                            }

                            // Forward event to frontend based on type
                            let event_name = match &event {
                                CoreEvent::DownloadProgress { .. } => "download-progress",
                                CoreEvent::SegmentProgress { .. } => "segment-progress",
                                CoreEvent::DownloadStatusChanged { .. } => "download-status",
                                CoreEvent::DownloadAdded { .. } => "download-added",
                                CoreEvent::DownloadUpdated { .. } => "download-updated",
                                CoreEvent::DownloadRemoved { .. } => "download-removed",
                                CoreEvent::QueueStarted { .. } => "queue-started",
                                CoreEvent::QueueCompleted { .. } => "queue-completed",
                                CoreEvent::CredentialRequired { .. } => "credential-required",
                                CoreEvent::Error { .. } => "core-error",
                            };
                            
                            // Wrap in the expected format
                            let payload = match &event {
                                CoreEvent::DownloadProgress { id, downloaded, total, speed, eta } => {
                                    serde_json::json!({
                                        "type": "DownloadProgress",
                                        "payload": {
                                            "id": id.to_string(),
                                            "downloaded": downloaded,
                                            "total": total,
                                            "speed": speed,
                                            "eta": eta
                                        }
                                    })
                                }
                                CoreEvent::SegmentProgress { download_id, segment_index, downloaded } => {
                                    serde_json::json!({
                                        "type": "SegmentProgress",
                                        "payload": {
                                            "downloadId": download_id.to_string(),
                                            "segmentIndex": segment_index,
                                            "downloaded": downloaded
                                        }
                                    })
                                }
                                CoreEvent::DownloadStatusChanged { id, status, error } => {
                                    serde_json::json!({
                                        "type": "DownloadStatusChanged",
                                        "payload": {
                                            "id": id.to_string(),
                                            "status": status,
                                            "error": error
                                        }
                                    })
                                }
                                CoreEvent::DownloadAdded { download } => {
                                    serde_json::json!({
                                        "type": "DownloadAdded",
                                        "payload": {
                                            "download": download
                                        }
                                    })
                                }
                                CoreEvent::DownloadUpdated { download } => {
                                    serde_json::json!({
                                        "type": "DownloadUpdated",
                                        "payload": {
                                            "download": download
                                        }
                                    })
                                }
                                CoreEvent::DownloadRemoved { id } => {
                                    serde_json::json!({
                                        "type": "DownloadRemoved",
                                        "payload": {
                                            "id": id.to_string()
                                        }
                                    })
                                }
                                CoreEvent::QueueStarted { id } => {
                                    serde_json::json!({
                                        "type": "QueueStarted",
                                        "payload": { "id": id.to_string() }
                                    })
                                }
                                CoreEvent::QueueCompleted { id } => {
                                    serde_json::json!({
                                        "type": "QueueCompleted",
                                        "payload": { "id": id.to_string() }
                                    })
                                }
                                CoreEvent::Error { message, context } => {
                                    serde_json::json!({
                                        "type": "Error",
                                        "payload": {
                                            "message": message,
                                            "context": context
                                        }
                                    })
                                }
                                CoreEvent::CredentialRequired { download_id, domain, url, status_code } => {
                                    serde_json::json!({
                                        "type": "CredentialRequired",
                                        "payload": {
                                            "downloadId": download_id.to_string(),
                                            "domain": domain,
                                            "url": url,
                                            "statusCode": status_code
                                        }
                                    })
                                }
                            };
                            
                            let is_high_freq = matches!(
                                event_name,
                                "download-progress" | "segment-progress"
                            );
                            let main_suspended = {
                                #[cfg(windows)]
                                {
                                    crate::webview_memory::is_main_suspended()
                                }
                                #[cfg(not(windows))]
                                {
                                    false
                                }
                            };
                            let skip_suspended_main = main_suspended
                                && matches!(
                                    event_name,
                                    "download-progress"
                                        | "segment-progress"
                                        | "download-added"
                                        | "download-status"
                                        | "download-completed"
                                        | "download-failed"
                                        | "download-removed"
                                        | "queue-updated"
                                );
                            if is_high_freq || skip_suspended_main {
                                for (label, win) in app_handle.webview_windows() {
                                    if label == "main" {
                                        if skip_suspended_main {
                                            continue;
                                        }
                                        let minimized = win.is_minimized().unwrap_or(false);
                                        let focused = win.is_focused().unwrap_or(false);
                                        if minimized || !focused {
                                            continue;
                                        }
                                    }
                                    let _ = app_handle.emit_to(label.as_str(), event_name, payload.clone());
                                }
                            } else if let Err(e) = app_handle.emit(event_name, payload) {
                                tracing::warn!("Failed to emit event {}: {}", event_name, e);
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            tracing::warn!("Event receiver lagged by {} messages", n);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            tracing::info!("Event channel closed, stopping forwarding");
                            break;
                        }
                    }
                }
            }
        });
    }

    /// Update cached minimize_to_tray preference (checked synchronously on CloseRequested).
    pub fn set_minimize_to_tray(&self, enabled: bool) {
        self.minimize_to_tray.store(enabled, Ordering::SeqCst);
    }

    /// Update cached native_progress_popup preference (checked when opening progress popups).
    pub fn set_native_progress_popup(&self, enabled: bool) {
        self.native_progress_popup.store(enabled, Ordering::SeqCst);
    }

    #[allow(dead_code)]
    pub async fn with_core<F, R>(&self, f: F) -> Result<R, String>
    where
        F: FnOnce(&BarqBeamCore) -> R,
    {
        let guard = self.core.read().await;
        guard
            .as_ref()
            .map(f)
            .ok_or_else(|| "Core not initialized".to_string())
    }

    pub async fn with_core_async<F, Fut, R>(&self, f: F) -> Result<R, String>
    where
        F: FnOnce(BarqBeamCore) -> Fut,
        Fut: std::future::Future<Output = Result<R, barqbeam_core::BarqBeamError>>,
    {
        let guard = self.core.read().await;
        match guard.as_ref() {
            Some(core) => f(core.clone()).await.map_err(|e| e.to_string()),
            None => Err("Core not initialized".to_string()),
        }
    }
}

fn format_tray_speed(bytes_per_sec: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;

    let speed = bytes_per_sec as f64;
    if speed >= GB {
        format!("{:.2} GB/s", speed / GB)
    } else if speed >= MB {
        format!("{:.1} MB/s", speed / MB)
    } else if speed >= KB {
        format!("{:.0} KB/s", speed / KB)
    } else {
        format!("{} B/s", bytes_per_sec)
    }
}
