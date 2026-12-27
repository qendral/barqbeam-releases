//! Browser Extension Integration Server
//!
//! HTTP + WebSocket server for browser extension communication.
//! Runs on localhost:<port> (default 7899).
//!
//! Architecture:
//! - HTTP REST is the PRIMARY transport (always reliable if server is up)
//! - WebSocket is OPTIONAL for real-time progress events only
//! - No deep links, no protocol handlers — just direct HTTP calls
//! - Extension sends URLs → server emits Tauri events → frontend opens dialogs

use crate::state::AppState;
use axum::{
    body::Body,
    extract::{
        ws::{Message, WebSocket},
        State, WebSocketUpgrade,
    },
    http::{header, HeaderMap, Method, Request, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Router,
};
use barqbeam_core::BarqBeamCore;
use barqbeam_types::{
    CoreEvent, DetectedMedia, Download, MediaDownloadRequest, MediaDownloadResponse, MediaProtocol,
    ShowPlaylistRequest,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tokio::sync::{broadcast, mpsc, oneshot, RwLock};
use tower_http::cors::{AllowOrigin, CorsLayer};
use uuid::Uuid;

// ============================================================================
// Request/Response types
// ============================================================================

/// Request to show the download dialog (single URL)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShowDialogRequest {
    pub url: String,
    pub referrer: Option<String>,
    pub filename: Option<String>,
    pub cookies: Option<String>,
    #[serde(default)]
    pub headers: Option<std::collections::HashMap<String, String>>,
    #[serde(default)]
    pub page_url: Option<String>,
}

/// Request to show the batch download dialog (multiple URLs)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShowBatchDialogRequest {
    pub urls: Vec<String>,
    pub referrer: Option<String>,
}

/// Response after requesting a dialog
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShowDialogResponse {
    pub success: bool,
    pub error: Option<String>,
}

/// Status response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusResponse {
    pub connected: bool,
    pub version: String,
    pub active_downloads: usize,
    pub queues: usize,
}

/// Simple response for control operations
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlResponse {
    pub success: bool,
    pub error: Option<String>,
}

// ============================================================================
// WebSocket message types (simple JSON — no tagged enums, no flattening)
// ============================================================================

/// Outbound WS event sent from server → extension
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WsEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downloaded: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eta: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

// ============================================================================
// Bidirectional WebSocket RPC Hub (Extension <-> Desktop JIT resolution)
// ============================================================================

#[derive(Default)]
pub struct WsRpcHub {
    senders: RwLock<Vec<mpsc::Sender<String>>>,
    waiters: RwLock<HashMap<String, oneshot::Sender<Option<DetectedMedia>>>>,
}

impl WsRpcHub {
    async fn register_sender(&self, tx: mpsc::Sender<String>) {
        let mut guard = self.senders.write().await;
        guard.retain(|s| !s.is_closed());
        guard.push(tx);
    }

    pub async fn has_connected_extension(&self) -> bool {
        let mut guard = self.senders.write().await;
        guard.retain(|s| !s.is_closed());
        !guard.is_empty()
    }

    pub async fn complete_waiter(&self, request_id: &str, media: Option<DetectedMedia>) {
        if let Some(tx) = self.waiters.write().await.remove(request_id) {
            let _ = tx.send(media);
        }
    }

    /// Ask a connected browser extension over WebSocket to resolve fresh media URLs for `page_url`.
    pub async fn resolve_page_media(&self, page_url: &str, timeout: Duration) -> Option<DetectedMedia> {
        let senders: Vec<mpsc::Sender<String>> = {
            let mut guard = self.senders.write().await;
            guard.retain(|s| !s.is_closed());
            guard.clone()
        };
        if senders.is_empty() {
            return None;
        }

        let req_id = Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        self.waiters.write().await.insert(req_id.clone(), tx);

        let payload = serde_json::json!({
            "type": "resolve_page_media",
            "request_id": req_id,
            "page_url": page_url,
        })
        .to_string();

        let mut sent_any = false;
        for sender in senders {
            if sender.send(payload.clone()).await.is_ok() {
                sent_any = true;
            }
        }
        if !sent_any {
            self.waiters.write().await.remove(&req_id);
            return None;
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(media)) => media,
            _ => {
                self.waiters.write().await.remove(&req_id);
                None
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RegisterExtensionRequest {
    pub extension_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WsResponsePayload {
    pub request_id: String,
    #[serde(default)]
    pub media: Option<DetectedMedia>,
}

// ============================================================================
// Shared state — holds BarqBeamCore + Tauri AppHandle + WsRpcHub
// ============================================================================

pub struct ServerState {
    pub core: BarqBeamCore,
    pub app_handle: AppHandle,
    pub ws_hub: Arc<WsRpcHub>,
    pub bridge_token: String,
}

pub(crate) fn is_allowed_host(host: &str) -> bool {
    let trimmed = host.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return false;
    }
    let bare = if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((inner, after)) = rest.split_once(']') else {
            return false;
        };
        if !after.is_empty() {
            let Some(port_s) = after.strip_prefix(':') else {
                return false;
            };
            if port_s.is_empty() || !port_s.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
        }
        format!("[{}]", inner)
    } else if let Some((h, port_s)) = trimmed.rsplit_once(':') {
        if port_s.is_empty() || !port_s.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        h.to_string()
    } else {
        trimmed
    };
    matches!(bare.as_str(), "127.0.0.1" | "localhost" | "[::1]")
}

pub(crate) fn extract_extension_id_from_origin(origin: &str) -> Option<&str> {
    let trimmed = origin.trim();
    let id = trimmed
        .strip_prefix("chrome-extension://")
        .or_else(|| trimmed.strip_prefix("moz-extension://"))
        .or_else(|| trimmed.strip_prefix("safari-web-extension://"))?;
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(id)
}

pub(crate) fn is_allowed_extension_origin(origin: &str) -> bool {
    extract_extension_id_from_origin(origin).is_some()
}

pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() || a.is_empty() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(crate) fn extract_ws_token(query: Option<&str>) -> Option<String> {
    for pair in query?.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "token" {
                let decoded = urlencoding::decode(v).ok()?;
                let trimmed = decoded.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

async fn enforce_bridge_security(
    State(state): State<SharedState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let headers = req.headers();
    let host_ok = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(is_allowed_host)
        .unwrap_or(false);
    if !host_ok {
        return (StatusCode::FORBIDDEN, "Forbidden host").into_response();
    }

    let origin_str = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    if let Some(orig) = origin_str {
        if !is_allowed_extension_origin(orig) {
            return (StatusCode::FORBIDDEN, "Forbidden origin").into_response();
        }
    } else if let Some(sfs) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        let sfs_low = sfs.trim().to_ascii_lowercase();
        if sfs_low == "cross-site" || sfs_low == "same-site" {
            return (StatusCode::FORBIDDEN, "Forbidden cross-site request").into_response();
        }
    }

    let method = req.method().clone();
    let path = req.uri().path().to_string();

    if method == Method::OPTIONS {
        return next.run(req).await;
    }

    if method == Method::GET && path == "/ping" {
        return next.run(req).await;
    }

    if method == Method::POST && path == "/api/native-host/register" {
        if origin_str.is_some_and(is_allowed_extension_origin) {
            return next.run(req).await;
        }
        return (StatusCode::FORBIDDEN, "Extension Origin required").into_response();
    }

    let query_token = if path == "/ws" {
        extract_ws_token(req.uri().query())
    } else {
        None
    };
    let header_token = headers
        .get("x-barqbeam-token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim);
    let supplied = header_token.or(query_token.as_deref());

    let expected = state.read().await.bridge_token.clone();
    let authorized = supplied
        .map(|s| constant_time_eq(s.as_bytes(), expected.as_bytes()))
        .unwrap_or(false);
    if !authorized {
        return (StatusCode::UNAUTHORIZED, "Missing or invalid bridge token").into_response();
    }

    next.run(req).await
}

// ============================================================================
// Browser Server
// ============================================================================

pub struct BrowserServer {
    core: BarqBeamCore,
    app_handle: AppHandle,
    port: u16,
    ws_hub: Arc<WsRpcHub>,
    shutdown_tx: Option<broadcast::Sender<()>>,
}

impl BrowserServer {
    pub fn new(
        core: BarqBeamCore,
        app_handle: AppHandle,
        port: u16,
        ws_hub: Arc<WsRpcHub>,
    ) -> Self {
        Self {
            core,
            app_handle,
            port,
            ws_hub,
            shutdown_tx: None,
        }
    }

    pub async fn start(&mut self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let (shutdown_tx, _) = broadcast::channel::<()>(1);
        self.shutdown_tx = Some(shutdown_tx.clone());

        let bridge_token = crate::native_host::load_or_create_bridge_token();
        let shared_state = Arc::new(RwLock::new(ServerState {
            core: self.core.clone(),
            app_handle: self.app_handle.clone(),
            ws_hub: self.ws_hub.clone(),
            bridge_token,
        }));

        let cors = CorsLayer::new()
            .allow_origin(AllowOrigin::predicate(|origin, _| {
                origin
                    .to_str()
                    .map(is_allowed_extension_origin)
                    .unwrap_or(false)
            }))
            .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
            .allow_headers([
                header::CONTENT_TYPE,
                header::AUTHORIZATION,
                header::HeaderName::from_static("x-barqbeam-token"),
            ]);

        let app = Router::new()
            // Health check — extension pings this to check if app is running
            .route("/ping", get(|| async { "pong" }))
            .route("/api/focus", post(handle_focus_main_window))
            .route("/api/quit", post(handle_graceful_quit))
            // Dialog endpoints — extension sends URLs, app shows dialogs
            .route("/api/show-dialog", post(handle_show_dialog))
            .route("/api/show-dialog/batch", post(handle_show_batch_dialog))
            .route("/api/playlist/show", post(handle_show_playlist_dialog))
            // Native Messaging Host auto-registration from connected extension
            .route("/api/native-host/register", post(handle_register_native_host))
            // Bidirectional RPC callback from extension
            .route("/api/ws-response", post(handle_ws_response))
            // REST API (data queries, download control)
            .route("/api/status", get(handle_status))
            .route("/api/queues", get(handle_get_queues))
            .route("/api/downloads", get(handle_get_downloads))
            // Download control
            .route("/api/downloads/:id/pause", post(handle_pause_download))
            .route("/api/downloads/:id/resume", post(handle_resume_download))
            .route("/api/downloads/:id/cancel", post(handle_cancel_download))
            .route("/api/downloads/:id/refresh", post(handle_refresh_download))
            // Media download — handles video streams from extension
            .route("/api/media/download", post(handle_media_download))
            .route("/api/media/extract", post(handle_extract_media))
            // WebSocket for real-time events + JIT RPC
            .route("/ws", get(handle_websocket))
            .layer(middleware::from_fn_with_state(
                shared_state.clone(),
                enforce_bridge_security,
            ))
            .layer(cors)
            .with_state(shared_state);

        let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
        tracing::info!("Browser integration server starting on http://{}", addr);

        let listener = tokio::net::TcpListener::bind(addr).await?;

        let mut shutdown_rx = shutdown_tx.subscribe();
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.recv().await;
            })
            .await?;

        Ok(())
    }

    pub fn stop(&self) {
        if let Some(tx) = &self.shutdown_tx {
            let _ = tx.send(());
        }
    }
}

// ============================================================================
// HTTP Handlers
// ============================================================================

type SharedState = Arc<RwLock<ServerState>>;

/// Open an IDM-style standalone floating progress window without showing the main window.
/// Uses the optional lightweight native Win32 popup when `settings.native_progress_popup` is enabled.
pub(crate) fn open_floating_progress_window(
    app_handle: &AppHandle,
    download_id: uuid::Uuid,
    filename: &str,
) {
    #[cfg(windows)]
    {
        let use_native = app_handle
            .state::<crate::state::AppState>()
            .native_progress_popup
            .load(std::sync::atomic::Ordering::SeqCst);
        if use_native {
            crate::native_popup::open_native_progress_popup(app_handle, download_id, filename);
            return;
        }
    }

    let app_clone = app_handle.clone();
    let label = format!("dl-{}", download_id);
    let url = format!("index.html?popup=progress&id={}", download_id);
    let title = format!("BarqBeam — {}", filename);

    let _ = app_handle.run_on_main_thread(move || {
        if let Some(existing) = app_clone.get_webview_window(&label) {
            let _ = existing.unminimize();
            let _ = existing.show();
            let _ = existing.set_focus();
            return;
        }

        if let Ok(builder) = tauri::WebviewWindowBuilder::new(
            &app_clone,
            &label,
            tauri::WebviewUrl::App(url.into()),
        )
        .title(&title)
        .inner_size(480.0, 240.0)
        .resizable(false)
        .center()
        .skip_taskbar(false)
        .always_on_top(true)
        .build()
        {
            let _ = builder.unminimize();
            let _ = builder.show();
            let _ = builder.set_focus();
        }
    });
}

/// Helper: flash taskbar attention if the main window is currently open.
fn request_attention_if_main_open(app_handle: &AppHandle) {
    let app_clone = app_handle.clone();
    let _ = app_handle.run_on_main_thread(move || {
        if let Some(window) = app_clone.get_webview_window("main") {
            let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
        }
    });
}

/// POST /api/focus — restore and focus the main window when a duplicate launch hands off
async fn handle_focus_main_window(
    State(state): axum::extract::State<SharedState>,
) -> impl axum::response::IntoResponse {
    let app_handle = state.read().await.app_handle.clone();
    let res = app_handle
        .state::<AppState>()
        .window_manager
        .ensure_main_window(&app_handle);
    request_attention_if_main_open(&app_handle);
    match res {
        Ok(_) => axum::Json(ControlResponse {
            success: true,
            error: None,
        }),
        Err(e) => axum::Json(ControlResponse {
            success: false,
            error: Some(e),
        }),
    }
}

/// POST /api/quit — gracefully tear down tray icon + exit (used by installer/uninstaller)
async fn handle_graceful_quit(
    State(state): axum::extract::State<SharedState>,
) -> impl axum::response::IntoResponse {
    let app_handle = state.read().await.app_handle.clone();
    let app_state = app_handle.state::<AppState>();
    app_state.window_manager.set_quitting(true);
    let _ = app_handle.remove_tray_by_id(crate::tray::TRAY_ID);
    let exit_handle = app_handle.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        exit_handle.exit(0);
    });
    axum::Json(ControlResponse {
        success: true,
        error: None,
    })
}

/// POST /api/show-dialog — single download dialog
async fn handle_show_dialog(
    State(state): axum::extract::State<SharedState>,
    axum::Json(req): axum::Json<ShowDialogRequest>,
) -> impl axum::response::IntoResponse {
    let state = state.read().await;
    let app_handle = &state.app_handle;

    // Auto-detect HLS/DASH streaming URLs and include media metadata
    // so the frontend dialog routes to start_media_download instead of add_download.
    let url_lower = req.url.split('?').next().unwrap_or(&req.url).to_lowercase();
    let media_protocol = if url_lower.ends_with(".m3u8") || url_lower.contains(".m3u8/") {
        Some("hls")
    } else if url_lower.ends_with(".mpd") || url_lower.contains(".mpd/") {
        Some("dash")
    } else {
        None
    };

    // Emit event to frontend with the full request (url, referrer, filename, cookies, headers)
    let payload = serde_json::json!({
        "url": req.url,
        "referrer": req.referrer,
        "page_url": req.page_url.as_ref().or(req.referrer.as_ref()),
        "filename": req.filename,
        "cookies": req.cookies,
        "headers": req.headers,
        // Include media metadata when URL is a streaming manifest
        "media_protocol": media_protocol,
        "media_master_url": if media_protocol.is_some() { Some(&req.url) } else { None },
    });
    if let Err(e) = app_handle
        .state::<AppState>()
        .window_manager
        .open_intake_popup(app_handle, "show-new-download-dialog", payload)
    {
        tracing::error!("Failed to open standalone download dialog: {}", e);
        return axum::Json(ShowDialogResponse {
            success: false,
            error: Some(format!("Failed to open dialog: {}", e)),
        });
    }

    axum::Json(ShowDialogResponse {
        success: true,
        error: None,
    })
}

/// POST /api/show-dialog/batch — bulk download dialog
async fn handle_show_batch_dialog(
    State(state): axum::extract::State<SharedState>,
    axum::Json(req): axum::Json<ShowBatchDialogRequest>,
) -> impl axum::response::IntoResponse {
    let state = state.read().await;
    let app_handle = &state.app_handle;

    if req.urls.is_empty() {
        return axum::Json(ShowDialogResponse {
            success: false,
            error: Some("No URLs provided".to_string()),
        });
    }

    // If single URL, use the single dialog
    let app_state = app_handle.state::<AppState>();
    if req.urls.len() == 1 {
        let payload = serde_json::json!({
            "url": req.urls[0],
            "referrer": req.referrer,
        });
        if let Err(e) = app_state
            .window_manager
            .open_intake_popup(app_handle, "show-new-download-dialog", payload)
        {
            tracing::error!("Failed to open standalone download dialog: {}", e);
            return axum::Json(ShowDialogResponse {
                success: false,
                error: Some(format!("Failed to open dialog: {}", e)),
            });
        }
    } else {
        // Multiple URLs → standalone batch dialog
        let payload = serde_json::json!(req.urls);
        if let Err(e) = app_state
            .window_manager
            .open_intake_popup(app_handle, "show-batch-download-dialog", payload)
        {
            tracing::error!("Failed to open standalone batch dialog: {}", e);
            return axum::Json(ShowDialogResponse {
                success: false,
                error: Some(format!("Failed to open dialog: {}", e)),
            });
        }
    }

    axum::Json(ShowDialogResponse {
        success: true,
        error: None,
    })
}

async fn handle_status(
    State(state): axum::extract::State<SharedState>,
) -> impl axum::response::IntoResponse {
    let state = state.read().await;
    let downloads = state.core.get_all_downloads().await.unwrap_or_default();
    let queues = state.core.get_queues().await;

    let active = downloads
        .iter()
        .filter(|d| {
            matches!(
                d.status,
                barqbeam_types::DownloadStatus::Downloading | barqbeam_types::DownloadStatus::Pending
            )
        })
        .count();

    axum::Json(StatusResponse {
        connected: true,
        version: env!("CARGO_PKG_VERSION").to_string(),
        active_downloads: active,
        queues: queues.len(),
    })
}

async fn handle_get_queues(
    State(state): axum::extract::State<SharedState>,
) -> impl axum::response::IntoResponse {
    let state = state.read().await;
    let queues = state.core.get_queues().await;
    axum::Json(queues)
}

async fn handle_get_downloads(
    State(state): axum::extract::State<SharedState>,
) -> impl axum::response::IntoResponse {
    let state = state.read().await;
    match state.core.get_all_downloads().await {
        Ok(downloads) => axum::Json(downloads),
        Err(_) => axum::Json(Vec::<Download>::new()),
    }
}

async fn handle_pause_download(
    State(state): axum::extract::State<SharedState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> impl axum::response::IntoResponse {
    let Ok(uuid) = uuid::Uuid::parse_str(&id) else {
        return axum::Json(ControlResponse {
            success: false,
            error: Some("Invalid download ID".to_string()),
        });
    };

    let state = state.write().await;
    match state.core.pause_download(uuid).await {
        Ok(_) => axum::Json(ControlResponse {
            success: true,
            error: None,
        }),
        Err(e) => axum::Json(ControlResponse {
            success: false,
            error: Some(e.to_string()),
        }),
    }
}

async fn handle_resume_download(
    State(state): axum::extract::State<SharedState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> impl axum::response::IntoResponse {
    let Ok(uuid) = uuid::Uuid::parse_str(&id) else {
        return axum::Json(ControlResponse {
            success: false,
            error: Some("Invalid download ID".to_string()),
        });
    };

    let state = state.write().await;
    match state.core.resume_download(uuid).await {
        Ok(_) => axum::Json(ControlResponse {
            success: true,
            error: None,
        }),
        Err(e) => axum::Json(ControlResponse {
            success: false,
            error: Some(e.to_string()),
        }),
    }
}

async fn handle_cancel_download(
    State(state): axum::extract::State<SharedState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> impl axum::response::IntoResponse {
    let Ok(uuid) = uuid::Uuid::parse_str(&id) else {
        return axum::Json(ControlResponse {
            success: false,
            error: Some("Invalid download ID".to_string()),
        });
    };

    let state = state.write().await;
    match state.core.cancel_download(uuid).await {
        Ok(_) => axum::Json(ControlResponse {
            success: true,
            error: None,
        }),
        Err(e) => axum::Json(ControlResponse {
            success: false,
            error: Some(e.to_string()),
        }),
    }
}

#[derive(Debug, Deserialize)]
struct RefreshDownloadRequest {
    url: String,
    cookies: Option<String>,
    headers: Option<std::collections::HashMap<String, String>>,
    auto_resume: Option<bool>,
}

async fn handle_refresh_download(
    State(state): axum::extract::State<SharedState>,
    axum::extract::Path(id): axum::extract::Path<String>,
    axum::Json(req): axum::Json<RefreshDownloadRequest>,
) -> impl axum::response::IntoResponse {
    let Ok(uuid) = uuid::Uuid::parse_str(&id) else {
        return axum::Json(ControlResponse {
            success: false,
            error: Some("Invalid download ID".to_string()),
        });
    };

    let state = state.write().await;
    match state
        .core
        .refresh_download_url(
            uuid,
            &req.url,
            req.cookies,
            req.headers,
            req.auto_resume.unwrap_or(true),
        )
        .await
    {
        Ok(_) => axum::Json(ControlResponse {
            success: true,
            error: None,
        }),
        Err(e) => axum::Json(ControlResponse {
            success: false,
            error: Some(e.to_string()),
        }),
    }
}

// ============================================================================
// Media Download — handles video stream downloads from extension
// ============================================================================

/// POST /api/media/download — show dialog OR direct-start download for detected media stream
async fn handle_media_download(
    State(state): axum::extract::State<SharedState>,
    axum::Json(req): axum::Json<MediaDownloadRequest>,
) -> impl axum::response::IntoResponse {
    let (core, app_handle) = {
        let guard = state.read().await;
        (guard.core.clone(), guard.app_handle.clone())
    };

    let chosen_variant = req
        .variant_index
        .and_then(|idx| req.media.variants.get(idx))
        .or_else(|| req.media.variants.first());

    let download_url = match req.media.protocol {
        MediaProtocol::Direct => chosen_variant
            .map(|v| v.url.clone())
            .unwrap_or_else(|| req.media.master_url.clone()),
        MediaProtocol::Hls | MediaProtocol::Dash => req.media.master_url.clone(),
    };

    let chosen_audio_url = req
        .audio_url
        .clone()
        .or_else(|| chosen_variant.and_then(|v| v.audio_url.clone()));

    let merged_headers = req.headers.clone().or_else(|| req.media.headers.clone());

    // Build a human-readable filename from page title or URL.
    // Filter out manifest filenames (master.m3u8 etc.) — they're not useful.
    let clean_filename = req.output_filename.clone()
        .or_else(|| req.media.filename.clone())
        .and_then(|f| {
            let lower = f.to_lowercase();
            if lower.ends_with(".m3u8") || lower.ends_with(".mpd")
                || lower == "master" || lower == "index" || lower == "playlist"
            {
                None // useless manifest name, skip it
            } else {
                Some(f)
            }
        });
    let filename = clean_filename
        .or_else(|| {
            req.media.page_title.as_ref().map(|title| {
                let sanitized: String = title
                    .chars()
                    .map(|c| if "/\\:*?\"<>|".contains(c) { '_' } else { c })
                    .collect();
                let sanitized = sanitized.trim().to_string();
                if !sanitized.is_empty() && sanitized.len() <= 200 {
                    sanitized
                } else {
                    "video".to_string()
                }
            })
        });

    let is_sabr = barqbeam_core::media::sabr::is_sabr_url(&download_url);
    let is_mega = barqbeam_core::media::mega::is_mega_url(&download_url);

    // One-click direct download mode (from floating IDM-style quality dropdown)
    if req.direct_start {
        let master_target = if req.media.protocol == MediaProtocol::Direct {
            download_url.clone()
        } else {
            req.media.master_url.clone()
        };
        let dl_res = if req.media.protocol != MediaProtocol::Direct
            || chosen_audio_url.is_some()
            || is_sabr
            || is_mega
            || filename.is_some()
        {
            core.download_media_stream(
                &master_target,
                req.media.protocol,
                chosen_audio_url,
                req.variant_index,
                filename,
                req.media.page_title.clone(),
                req.media.cookies.clone(),
                req.media.referrer.clone().or_else(|| {
                    if req.media.page_url.is_empty() {
                        None
                    } else {
                        Some(req.media.page_url.clone())
                    }
                }),
                merged_headers,
                None,
                true,
            )
            .await
        } else {
            let settings = core.get_settings().await;
            core.add_download_with_options(
                &download_url,
                settings.default_download_path,
                req.queue_id.unwrap_or_else(uuid::Uuid::nil),
                None,
                req.media.cookies.clone(),
                merged_headers,
                if req.media.page_url.is_empty() {
                    req.media.referrer.clone()
                } else {
                    Some(req.media.page_url.clone())
                },
                true,
            )
            .await
        };

        return match dl_res {
            Ok(dl) => {
                open_floating_progress_window(&app_handle, dl.id, &dl.filename);
                axum::Json(MediaDownloadResponse {
                    success: true,
                    download_id: Some(dl.id),
                    error: None,
                })
            }
            Err(e) => axum::Json(MediaDownloadResponse {
                success: false,
                download_id: None,
                error: Some(e.to_string()),
            }),
        };
    }

    let visible_url = if is_sabr && !req.media.page_url.is_empty() {
        req.media.page_url.clone()
    } else {
        download_url.clone()
    };

    let payload = serde_json::json!({
        "url": visible_url,
        "referrer": req.media.referrer,
        "page_url": if req.media.page_url.is_empty() { None } else { Some(&req.media.page_url) },
        "filename": filename,
        "cookies": req.media.cookies,
        "headers": merged_headers,
        "estimated_size": chosen_variant.and_then(|v| v.estimated_size),
        "duration": req.media.duration,
        "variants": req.media.variants,
        "audio_tracks": req.media.audio_tracks,
        // Pass media metadata for HLS/DASH/SABR/Dual-Track so start_media_download has full context
        "media_protocol": format!("{:?}", req.media.protocol).to_lowercase(),
        "media_master_url": if req.media.protocol == MediaProtocol::Direct {
            download_url.clone()
        } else {
            req.media.master_url.clone()
        },
        "media_page_title": req.media.page_title,
        "audio_url": chosen_audio_url,
        "variant_index": req.variant_index,
    });

    if let Err(e) = app_handle
        .state::<AppState>()
        .window_manager
        .open_intake_popup(&app_handle, "show-new-download-dialog", payload)
    {
        return axum::Json(MediaDownloadResponse {
            success: false,
            download_id: None,
            error: Some(format!("Failed to open download dialog: {}", e)),
        });
    }

    axum::Json(MediaDownloadResponse {
        success: true,
        download_id: None,
        error: None,
    })
}

/// POST /api/playlist/show — open the interactive Playlist Download Dialog
async fn handle_show_playlist_dialog(
    State(state): axum::extract::State<SharedState>,
    axum::Json(req): axum::Json<ShowPlaylistRequest>,
) -> impl axum::response::IntoResponse {
    let state = state.read().await;
    let app_handle = &state.app_handle;

    if let Err(e) = app_handle
        .state::<AppState>()
        .window_manager
        .open_intake_popup(
            app_handle,
            "show-playlist-dialog",
            serde_json::json!(&req.playlist),
        )
    {
        return axum::Json(ShowDialogResponse {
            success: false,
            error: Some(format!("Failed to open playlist dialog: {}", e)),
        });
    }

    axum::Json(ShowDialogResponse {
        success: true,
        error: None,
    })
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExtractMediaRequest {
    pub page_url: String,
    #[serde(default)]
    pub video_id: Option<String>,
    #[serde(default)]
    pub visitor_data: Option<String>,
    #[serde(default)]
    pub cookies: Option<String>,
    #[serde(default)]
    pub po_token: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtractMediaResponse {
    pub success: bool,
    pub media: Option<DetectedMedia>,
    pub error: Option<String>,
}

/// POST /api/media/extract — resolve adaptive HD+Audio tracks for a page URL (e.g. YouTube)
async fn handle_extract_media(
    State(state): axum::extract::State<SharedState>,
    axum::Json(req): axum::Json<ExtractMediaRequest>,
) -> impl axum::response::IntoResponse {
    let core = state.read().await.core.clone();
    let target_url = if !req.page_url.trim().is_empty() {
        req.page_url.clone()
    } else if let Some(ref vid) = req.video_id {
        format!("https://www.youtube.com/watch?v={}", vid)
    } else {
        return axum::Json(ExtractMediaResponse {
            success: false,
            media: None,
            error: Some("Missing page_url or video_id".to_string()),
        });
    };

    match core
        .resolve_youtube_url_with_token(
            &target_url,
            req.cookies.as_deref(),
            req.visitor_data.as_deref(),
            req.po_token.as_deref(),
        )
        .await
    {
        Ok(media) => axum::Json(ExtractMediaResponse {
            success: true,
            media: Some(media),
            error: None,
        }),
        Err(e) => axum::Json(ExtractMediaResponse {
            success: false,
            media: None,
            error: Some(e.to_string()),
        }),
    }
}

#[derive(Debug, Clone, Serialize)]
struct RegisterExtensionResponse {
    success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    error: Option<String>,
}

/// POST /api/native-host/register — register Chrome/Edge native messaging host for extension ID
async fn handle_register_native_host(
    headers: HeaderMap,
    State(state): State<SharedState>,
    axum::Json(req): axum::Json<RegisterExtensionRequest>,
) -> impl axum::response::IntoResponse {
    let origin_id = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .and_then(extract_extension_id_from_origin);
    let req_id = req.extension_id.trim();
    if origin_id.is_none_or(|oid| !oid.eq_ignore_ascii_case(req_id)) {
        return axum::Json(RegisterExtensionResponse {
            success: false,
            token: None,
            error: Some("Extension ID does not match request Origin".to_string()),
        });
    }

    let token = state.read().await.bridge_token.clone();
    match crate::native_host::register_native_host(&[req_id.to_string()]) {
        Ok(_) => axum::Json(RegisterExtensionResponse {
            success: true,
            token: Some(token),
            error: None,
        }),
        Err(e) => axum::Json(RegisterExtensionResponse {
            success: false,
            token: None,
            error: Some(e),
        }),
    }
}

/// POST /api/ws-response — complete a pending JIT page resolution RPC request
async fn handle_ws_response(
    State(state): axum::extract::State<SharedState>,
    axum::Json(payload): axum::Json<WsResponsePayload>,
) -> impl axum::response::IntoResponse {
    let hub = state.read().await.ws_hub.clone();
    hub.complete_waiter(&payload.request_id, payload.media).await;
    axum::Json(ControlResponse {
        success: true,
        error: None,
    })
}

// ============================================================================
// WebSocket — real-time event streaming & JIT resolution RPC
// ============================================================================

async fn handle_websocket(
    ws: WebSocketUpgrade,
    State(state): State<SharedState>,
) -> impl IntoResponse {
    ws.on_upgrade(|socket| handle_ws_connection(socket, state))
}

async fn handle_ws_connection(socket: WebSocket, state: SharedState) {
    let (mut ws_sender, mut ws_receiver) = socket.split();

    // Create an mpsc channel so event-forwarding & RPC requests can send to the WS sender
    let (tx, mut rx) = mpsc::channel::<String>(128);

    // Task 1: Drain mpsc → WebSocket sender
    let send_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if ws_sender.send(Message::Text(msg.into())).await.is_err() {
                break;
            }
        }
    });

    // Register sender with WsRpcHub and capture core event receiver
    let (mut event_rx, ws_hub) = {
        let server_state = state.read().await;
        (server_state.core.subscribe(), server_state.ws_hub.clone())
    };
    ws_hub.register_sender(tx.clone()).await;

    let event_tx = tx.clone();
    let forward_task = tokio::spawn(async move {
        while let Ok(event) = event_rx.recv().await {
            let ws_event = match &event {
                CoreEvent::DownloadProgress {
                    id,
                    downloaded,
                    total,
                    speed,
                    eta,
                } => Some(WsEvent {
                    event_type: "progress".to_string(),
                    id: Some(id.to_string()),
                    downloaded: Some(*downloaded),
                    total: *total,
                    speed: Some(*speed),
                    eta: *eta,
                    status: None,
                    message: None,
                }),
                CoreEvent::DownloadStatusChanged { id, status, error } => Some(WsEvent {
                    event_type: "status_changed".to_string(),
                    id: Some(id.to_string()),
                    downloaded: None,
                    total: None,
                    speed: None,
                    eta: None,
                    status: Some(format!("{:?}", status).to_lowercase()),
                    message: error.clone(),
                }),
                CoreEvent::DownloadAdded { download } => Some(WsEvent {
                    event_type: "download_added".to_string(),
                    id: Some(download.id.to_string()),
                    downloaded: None,
                    total: download.size,
                    speed: None,
                    eta: None,
                    status: Some(format!("{:?}", download.status).to_lowercase()),
                    message: Some(download.filename.clone()),
                }),
                CoreEvent::Error { message, .. } => Some(WsEvent {
                    event_type: "error".to_string(),
                    id: None,
                    downloaded: None,
                    total: None,
                    speed: None,
                    eta: None,
                    status: None,
                    message: Some(message.clone()),
                }),
                _ => None,
            };

            if let Some(evt) = ws_event {
                if let Ok(json) = serde_json::to_string(&evt) {
                    if event_tx.send(json).await.is_err() {
                        break; // WS closed
                    }
                }
            }
        }
    });

    // Task 3: Handle incoming WS messages (ping/pong keepalive only)
    let ping_tx = tx.clone();
    while let Some(result) = ws_receiver.next().await {
        match result {
            Ok(Message::Text(text)) => {
                let text_str: &str = &text;
                let trimmed = text_str.trim();
                if trimmed == "\"ping\"" || trimmed == "ping" {
                    let _ = ping_tx.send("\"pong\"".to_string()).await;
                } else if trimmed.starts_with('{') {
                    if let Ok(resp) = serde_json::from_str::<WsResponsePayload>(trimmed) {
                        ws_hub.complete_waiter(&resp.request_id, resp.media).await;
                    }
                }
            }
            Ok(Message::Ping(data)) => {
                let _ = ping_tx.send(String::from_utf8_lossy(&data).to_string()).await;
            }
            Ok(Message::Close(_)) => break,
            Err(_) => break,
            _ => {}
        }
    }

    // Cleanup
    forward_task.abort();
    send_task.abort();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_host_header_rebinding_guard() {
        assert!(is_allowed_host("127.0.0.1:7899"));
        assert!(is_allowed_host("localhost:7899"));
        assert!(is_allowed_host("[::1]:7899"));
        assert!(is_allowed_host("127.0.0.1"));
        assert!(is_allowed_host("LOCALHOST"));
        assert!(!is_allowed_host(""));
        assert!(!is_allowed_host("evil.com:7899"));
        assert!(!is_allowed_host("127.0.0.1.evil.com:7899"));
        assert!(!is_allowed_host("localhost.attacker.test"));
    }

    #[test]
    fn test_extension_origin_allowlist() {
        assert!(is_allowed_extension_origin("chrome-extension://abcdefghijklmnop"));
        assert!(is_allowed_extension_origin("moz-extension://1234-abcd-5678"));
        assert!(!is_allowed_extension_origin("https://evil.com"));
        assert!(!is_allowed_extension_origin("http://127.0.0.1:7899"));
        assert!(!is_allowed_extension_origin("chrome-extension://abc/evil"));
        assert!(!is_allowed_extension_origin("chrome-extension://"));
    }

    #[test]
    fn test_constant_time_token_and_ws_query() {
        assert!(constant_time_eq(b"secret123", b"secret123"));
        assert!(!constant_time_eq(b"secret123", b"secret124"));
        assert!(!constant_time_eq(b"secret123", b"secret"));
        assert!(!constant_time_eq(b"", b""));
        assert_eq!(
            extract_ws_token(Some("foo=1&token=abc%20123&bar=2")).as_deref(),
            Some("abc 123")
        );
        assert_eq!(extract_ws_token(Some("foo=1")), None);
    }
}
