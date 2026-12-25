//! Window management for BarqBeam.
//! Handles lazy WebView2 recreation when restoring from tray and queues events
//! sent while the WebView frontend is initializing.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, WebviewWindowBuilder};

pub const INTAKE_WINDOW_PREFIX: &str = "dl-intake-";
const MAX_PENDING_EVENTS: usize = 64;

#[derive(Clone, Debug, serde::Serialize)]
pub struct IntakePayload {
    pub event: String,
    pub payload: serde_json::Value,
}

/// Window manager tracking lifecycle state and pending UI events.
pub struct WindowManager {
    quitting: AtomicBool,
    frontend_ready: AtomicBool,
    pending_events: Mutex<Vec<(String, serde_json::Value)>>,
    pending_intakes: Mutex<HashMap<String, IntakePayload>>,
    confirming_label: Mutex<Option<String>>,
    intake_seq: AtomicU64,
}

impl WindowManager {
    pub fn new() -> Self {
        Self {
            quitting: AtomicBool::new(false),
            frontend_ready: AtomicBool::new(false),
            pending_events: Mutex::new(Vec::new()),
            pending_intakes: Mutex::new(HashMap::new()),
            confirming_label: Mutex::new(None),
            intake_seq: AtomicU64::new(0),
        }
    }

    pub fn is_quitting(&self) -> bool {
        self.quitting.load(Ordering::SeqCst)
    }

    pub fn set_quitting(&self, quitting: bool) {
        self.quitting.store(quitting, Ordering::SeqCst);
    }

    pub fn is_main_open(app_handle: &AppHandle) -> bool {
        app_handle.get_webview_window("main").is_some()
    }

    /// Returns true if any WebView window (`main` or any floating `dl-*` progress window) is open.
    pub fn has_any_open_window(app_handle: &AppHandle) -> bool {
        !app_handle.webview_windows().is_empty()
    }

    /// Ensure the `"main"` WebView2 window exists, is visible, and is focused on the UI main thread.
    /// Recreates it cleanly from `tauri.conf.json` if it was previously closed to tray.
    pub fn ensure_main_window(&self, app_handle: &AppHandle) -> Result<(), String> {
        if app_handle.get_webview_window("main").is_none() {
            self.frontend_ready.store(false, Ordering::SeqCst);
        }

        let app_clone = app_handle.clone();
        app_handle
            .run_on_main_thread(move || {
                if let Some(window) = app_clone.get_webview_window("main") {
                    #[cfg(windows)]
                    crate::webview_memory::on_main_restored(&app_clone);
                    let _ = window.unminimize();
                    let _ = window.show();
                    let _ = window.set_focus();
                    #[cfg(windows)]
                    crate::webview_memory::on_main_focused(&app_clone, true);
                    return;
                }

                let Some(config) = app_clone.config().app.windows.first().cloned() else {
                    tracing::error!("Missing main window configuration");
                    return;
                };

                match WebviewWindowBuilder::from_config(&app_clone, &config) {
                    Ok(builder) => match builder.build() {
                        Ok(window) => {
                            if let Some(icon) = app_clone.default_window_icon().cloned() {
                                let _ = window.set_icon(icon);
                            }
                            #[cfg(windows)]
                            crate::native_popup::sync_webview_window_corners(&window, 18.0, true);
                            let _ = window.unminimize();
                            let _ = window.show();
                            let _ = window.set_focus();
                            #[cfg(windows)]
                            crate::webview_memory::on_main_created(&app_clone);
                        }
                        Err(e) => tracing::error!("Failed to rebuild main window: {}", e),
                    },
                    Err(e) => tracing::error!("Failed to prepare main window builder: {}", e),
                }
            })
            .map_err(|e| e.to_string())
    }

    /// Hint Windows to trim cold initialization / WebView2 host pages from the working set
    /// once no WebView windows are open.
    pub fn trim_process_working_set() {
        #[cfg(windows)]
        {
            #[link(name = "kernel32")]
            extern "system" {
                fn GetCurrentProcess() -> isize;
                fn SetProcessWorkingSetSize(
                    hProcess: isize,
                    dwMinimumWorkingSetSize: usize,
                    dwMaximumWorkingSetSize: usize,
                ) -> i32;
            }
            unsafe {
                let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
            }
        }
    }

    /// Close/destroy the main WebView2 window on the UI main thread to drop its renderer RAM while staying in tray.
    pub fn close_main_window(&self, app_handle: &AppHandle) -> Result<(), String> {
        self.mark_frontend_unloaded();
        let app_clone = app_handle.clone();
        app_handle
            .run_on_main_thread(move || {
                if let Some(window) = app_clone.get_webview_window("main") {
                    let _ = window.destroy();
                }
                if app_clone.webview_windows().is_empty() {
                    Self::trim_process_working_set();
                }
            })
            .map_err(|e| e.to_string())
    }

    /// Emit a UI event immediately if the frontend is mounted and ready;
    /// otherwise ensure the main window is opening and queue the event until `frontend_ready`.
    #[allow(dead_code)]
    pub fn emit_or_queue(
        &self,
        app_handle: &AppHandle,
        event: &str,
        payload: serde_json::Value,
    ) -> Result<(), String> {
        self.ensure_main_window(app_handle)?;

        if self.frontend_ready.load(Ordering::SeqCst)
            && app_handle.get_webview_window("main").is_some()
        {
            return app_handle
                .emit(event, payload)
                .map_err(|e| format!("Failed to emit {}: {}", event, e));
        }

        if let Ok(mut queue) = self.pending_events.lock() {
            if queue.len() >= MAX_PENDING_EVENTS {
                queue.remove(0);
            }
            queue.push((event.to_string(), payload));
        }
        Ok(())
    }

    /// Called by the frontend once event listeners are mounted; flushes any queued events.
    pub fn mark_frontend_ready(&self, app_handle: &AppHandle) {
        self.frontend_ready.store(true, Ordering::SeqCst);
        let pending: Vec<(String, serde_json::Value)> = match self.pending_events.lock() {
            Ok(mut queue) => std::mem::take(&mut *queue),
            Err(_) => Vec::new(),
        };

        for (event, payload) in pending {
            if let Err(e) = app_handle.emit(&event, payload) {
                tracing::warn!("Failed to deliver queued UI event {}: {}", event, e);
            }
        }
    }

    /// Mark the frontend as torn down when closing `"main"` so future events queue safely.
    pub fn mark_frontend_unloaded(&self) {
        self.frontend_ready.store(false, Ordering::SeqCst);
    }

    /// Open (or update & focus if still confirming) a standalone `dl-intake-*` window
    /// WITHOUT opening or restoring the full `"main"` BarqBeam window.
    pub fn open_intake_popup(
        &self,
        app_handle: &AppHandle,
        event: &str,
        payload: serde_json::Value,
    ) -> Result<(), String> {
        let intake = IntakePayload {
            event: event.to_string(),
            payload,
        };

        let (title, width, height) = match event {
            "show-batch-download-dialog" => ("BarqBeam — Batch Download", 700.0_f64, 560.0_f64),
            "show-playlist-dialog" => ("BarqBeam — Playlist Download", 720.0_f64, 600.0_f64),
            _ => ("BarqBeam — New Download", 740.0_f64, 445.0_f64),
        };

        // Reuse existing confirm window ONLY if it hasn't transitioned to active download progress yet
        let reuse_label = self
            .confirming_label
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .filter(|lbl| app_handle.get_webview_window(lbl).is_some());

        let target_label = match reuse_label {
            Some(lbl) => lbl,
            None => {
                let seq = self.intake_seq.fetch_add(1, Ordering::Relaxed) + 1;
                let lbl = format!("{}{}", INTAKE_WINDOW_PREFIX, seq);
                if let Ok(mut g) = self.confirming_label.lock() {
                    *g = Some(lbl.clone());
                }
                lbl
            }
        };

        if let Ok(mut map) = self.pending_intakes.lock() {
            map.insert(target_label.clone(), intake.clone());
        }

        let app_clone = app_handle.clone();
        let label_for_ui = target_label.clone();
        app_handle
            .run_on_main_thread(move || {
                if let Some(window) = app_clone.get_webview_window(&label_for_ui) {
                    let _ = window.set_title(title);
                    let _ = window.set_size(tauri::Size::Logical(tauri::LogicalSize::new(width, height)));
                    let _ = window.emit("intake-update", &intake);
                    let _ = window.unminimize();
                    let _ = window.show();
                    let _ = window.set_always_on_top(true);
                    let _ = window.set_focus();
                    let _ = window.set_always_on_top(false);
                    let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
                    return;
                }

                match WebviewWindowBuilder::new(
                    &app_clone,
                    &label_for_ui,
                    tauri::WebviewUrl::App("index.html?popup=intake".into()),
                )
                .title(title)
                .inner_size(width, height)
                .min_inner_size(480.0, 220.0)
                .resizable(true)
                .decorations(false)
                .transparent(false)
                .shadow(false)
                .center()
                .skip_taskbar(false)
                .focused(true)
                .build()
                {
                    Ok(window) => {
                        if let Some(icon) = app_clone.default_window_icon().cloned() {
                            let _ = window.set_icon(icon);
                        }
                        #[cfg(windows)]
                        crate::native_popup::sync_webview_window_corners(&window, 18.0, true);
                        let _ = window.unminimize();
                        let _ = window.show();
                        let _ = window.set_always_on_top(true);
                        let _ = window.set_focus();
                        let _ = window.set_always_on_top(false);
                        let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
                    }
                    Err(e) => tracing::error!("Failed to create standalone intake popup window: {}", e),
                }
            })
            .map_err(|e| e.to_string())
    }

    /// Consume the queued payload for the given standalone intake window label once mounted.
    pub fn take_pending_intake(&self, label: &str) -> Option<IntakePayload> {
        self.pending_intakes.lock().ok().and_then(|mut map| map.remove(label))
    }

    /// Mark an intake popup as having transitioned to active progress tracking so subsequent
    /// browser downloads spawn their own clean confirmation window instead of hijacking this one.
    pub fn mark_intake_started(&self, label: &str) {
        if let Ok(mut map) = self.pending_intakes.lock() {
            map.remove(label);
        }
        if let Ok(mut g) = self.confirming_label.lock() {
            if g.as_deref() == Some(label) {
                *g = None;
            }
        }
    }

    /// Open the standalone New Download popup window cleanly without launching the main window.
    pub fn show_add_download_popup(
        &self,
        app_handle: &AppHandle,
        url: Option<String>,
    ) -> Result<(), String> {
        let payload = match url {
            Some(url_str) => serde_json::json!({ "url": url_str }),
            None => serde_json::json!({}),
        };
        self.open_intake_popup(app_handle, "show-new-download-dialog", payload)
    }
}

impl Default for WindowManager {
    fn default() -> Self {
        Self::new()
    }
}
