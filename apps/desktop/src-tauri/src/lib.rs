//! BarqBeam Desktop Application
//!
//! Tauri-based desktop application for BarqBeam.

mod browser_server;
mod commands;
mod fast_updater;
mod log_forward;
mod native_host;
mod native_popup;
mod state;
mod tray;
#[cfg(windows)]
mod webview_memory;
mod window_manager;

pub use native_host::{is_native_messaging_invocation, run_native_host_and_exit as run_native_host_cli};

use state::AppState;
use tauri::{Listener, Manager, RunEvent, WindowEvent};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

/// Migrate existing `com.voltget.app` SQLite database to `com.barqbeam.app` on first upgrade run.
fn migrate_legacy_voltget_data(data_dir: &std::path::Path) {
    if data_dir.join("downloads.db").exists() {
        return;
    }
    let Some(legacy_dir) = data_dir.parent().map(|p| p.join("com.voltget.app")) else {
        return;
    };
    if !legacy_dir.join("downloads.db").exists() {
        return;
    }
    if std::fs::create_dir_all(data_dir).is_ok() {
        for suffix in ["", "-wal", "-shm"] {
            let fname = format!("downloads.db{}", suffix);
            let src = legacy_dir.join(&fname);
            let dst = data_dir.join(&fname);
            if src.exists() {
                let _ = std::fs::copy(&src, &dst);
            }
        }
        tracing::info!(
            "Migrated legacy VoltGet data from {} to {}",
            legacy_dir.display(),
            data_dir.display()
        );
    }
}

#[cfg(windows)]
fn configure_webview2_flags() {
    // Use lightweight software 2D compositing so WebView2 Manager never loads a 130-200 MB
    // hardware D3D11/ANGLE driver (which Windows cannot trim via SetProcessWorkingSetSize).
    const WEBVIEW_FLAGS: &str = "--disable-gpu --disable-gpu-compositing --renderer-process-limit=1 --disable-background-networking --disable-component-update --disable-extensions";
    let existing = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap_or_default();
    if !existing.contains("--renderer-process-limit=1") {
        let merged = if existing.trim().is_empty() {
            WEBVIEW_FLAGS.to_string()
        } else {
            format!("{} {}", existing.trim(), WEBVIEW_FLAGS)
        };
        std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", merged);
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(windows)]
    configure_webview2_flags();

    let silent_bg = std::env::args().any(|a| a == "--minimized" || a == "--tray");
    let Some(_instance_guard) = native_host::acquire_single_instance_lock() else {
        if !silent_bg {
            for _ in 0..10 {
                if native_host::try_handoff_to_existing_instance(7899, false) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
        }
        return;
    };
    if native_host::try_handoff_to_existing_instance(7899, silent_bg) {
        return;
    }

    // Initialize logging
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        if cfg!(debug_assertions) {
            tracing_subscriber::EnvFilter::new("debug")
        } else {
            tracing_subscriber::EnvFilter::new("info")
        }
    });

    tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer())
        .with(log_forward::TauriLogForwardLayer::default())
        .init();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        // .plugin(tauri_plugin_drag::init()) // DISABLED: Causes crash on macOS
        .setup(|app| {
            // Enable forwarding Rust logs to the frontend Dev Console.
            log_forward::set_app_handle(app.handle().clone());

            // Initialize application state synchronously using block_on
            let data_dir = app
                .path()
                .app_data_dir()
                .expect("Failed to get app data directory");

            migrate_legacy_voltget_data(&data_dir);

            // Create state synchronously to ensure it's ready before app starts
            let state = tauri::async_runtime::block_on(async {
                AppState::new(data_dir).await
            });

            match state {
                Ok(state) => {
                    let (lang, start_on_boot) = tauri::async_runtime::block_on(async {
                        let guard = state.core.read().await;
                        match guard.as_ref() {
                            Some(core) => {
                                let s = core.get_settings().await;
                                (s.language, s.start_on_boot)
                            }
                            None => ("en".to_string(), false),
                        }
                    });

                    // Start forwarding core events to frontend
                    state.start_event_forwarding(app.handle().clone());

                    // Start browser integration server
                    state.start_browser_server(app.handle().clone());

                    app.manage(state);

                    if let Err(e) = tray::init_tray(app.handle(), &lang) {
                        tracing::error!("Failed to initialize native system tray: {}", e);
                    }

                    // Ensure Native Messaging manifest + Windows registry entry match current settings
                    let _ = native_host::register_native_host(&[]);
                    native_host::sync_windows_autostart(start_on_boot);

                    // When woken silently by Chrome Native Messaging (`--minimized`) or OS boot (`--tray`),
                    // never initialize WebView2 at all; otherwise show main window lazily via WindowManager.
                    if std::env::args().any(|a| a == "--minimized" || a == "--tray") {
                        crate::window_manager::WindowManager::trim_process_working_set();
                    } else {
                        let _ = app
                            .state::<AppState>()
                            .window_manager
                            .ensure_main_window(app.handle());
                    }

                    tracing::info!("BarqBeam initialized successfully");
                }
                Err(e) => {
                    tracing::error!("Failed to initialize BarqBeam: {}", e);
                    // Return error to prevent app from starting with broken state
                    return Err(e.to_string().into());
                }
            }

            // Handle deep links (from browser extension)
            // The deep-link plugin emits events that we listen for
            let app_handle = app.handle().clone();
            app.listen("deep-link://new-url", move |event| {
                let urls = event.payload();
                for url in urls.lines() {
                    let trimmed = url.trim();
                    if trimmed.to_ascii_lowercase().starts_with("magnet:?") {
                        if let Some(state) = app_handle.try_state::<AppState>() {
                            let _ = state
                                .window_manager
                                .show_add_download_popup(&app_handle, Some(trimmed.to_string()));
                        }
                        continue;
                    }
                    let path_opt = trimmed
                        .strip_prefix("barqbeam://")
                        .or_else(|| trimmed.strip_prefix("voltget://"));
                    if let Some(path) = path_opt {
                        // Parse URL to extract action
                        if path.starts_with("add-download") {
                            // Extract download URL from query params if present
                            let download_url = if let Some(query_start) = path.find('?') {
                                let query = &path[query_start + 1..];
                                query
                                    .split('&')
                                    .find(|param| param.starts_with("url="))
                                    .and_then(|param| {
                                        let encoded = param.strip_prefix("url=")?;
                                        urlencoding::decode(encoded).ok().map(|s| s.to_string())
                                    })
                            } else {
                                None
                            };

                            // Show add download popup
                            if let Some(state) = app_handle.try_state::<AppState>() {
                                let _ = state.window_manager.show_add_download_popup(&app_handle, download_url);
                            }
                        }
                    }
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // Download commands
            commands::add_download,
            commands::add_downloads_batch,
            commands::pause_download,
            commands::resume_download,
            commands::retry_download,
            commands::cancel_download,
            commands::refresh_download_url,
            commands::delete_download,
            commands::update_download,
            commands::get_downloads,
            commands::probe_links,
            commands::probe_torrent,
            commands::start_torrent_download,
            commands::start_media_download,
            commands::resolve_media_url,
            commands::probe_playlist,
            commands::submit_playlist_download,
            commands::register_native_messaging_host,
            // Queue commands
            commands::get_queues,
            commands::create_queue,
            commands::update_queue,
            commands::delete_queue,
            commands::start_queue,
            commands::stop_queue,
            commands::get_queue_schedules,
            // Settings commands
            commands::get_settings,
            commands::update_settings,
            // Credentials commands
            commands::get_credentials,
            commands::add_credential,
            commands::update_credential,
            commands::delete_credential,
            // Data commands
            commands::export_data,
            commands::import_data,
            // File system commands
            commands::show_in_folder,
            commands::open_folder,
            commands::open_file,
            commands::delete_file_only,
            commands::file_exists,
            commands::execute_post_action,
            commands::move_download_file,
            // Window commands
            commands::show_add_download_popup,
            commands::take_pending_intake,
            commands::mark_intake_started,
            commands::open_native_progress_if_enabled,
            commands::resize_popup_window,
            commands::frontend_ready,
            commands::minimize_to_tray_cmd,
            commands::quit_app,
            // Dev commands
            commands::open_devtools,
            commands::clear_all_downloads,
            commands::get_extension_path,
            commands::open_extension_folder,
            commands::compute_file_checksum,
            commands::get_free_disk_space,
            commands::set_keep_awake,
            commands::resolve_hoster_url,
            commands::list_video_subtitles,
            commands::download_subtitle,
            commands::read_clipboard_text,
            commands::probe_remote_zip,
            commands::start_zip_peek_download,
            fast_updater::fast_install_update,
        ])
        .on_window_event(|window, event| {
            match event {
                WindowEvent::CloseRequested { .. } => {
                    if window.label() == "main" {
                        let app_handle = window.app_handle();
                        let state = app_handle.state::<AppState>();
                        state.window_manager.mark_frontend_unloaded();
                        // If user disabled minimize_to_tray, clicking X exits the whole app.
                        if !state
                            .minimize_to_tray
                            .load(std::sync::atomic::Ordering::SeqCst)
                        {
                            state.window_manager.set_quitting(true);
                        }
                        // When minimize_to_tray is enabled, allow CloseRequested to proceed
                        // so the WebView2 window and child processes are destroyed completely,
                        // while ExitRequested below keeps the Rust core + tray icon alive.
                    }
                }
                WindowEvent::Focused(focused) => {
                    if window.label() == "main"
                        || window
                            .label()
                            .starts_with(window_manager::INTAKE_WINDOW_PREFIX)
                    {
                        #[cfg(windows)]
                        webview_memory::on_window_focused(
                            window.app_handle(),
                            window.label(),
                            *focused,
                        );
                    }
                }
                WindowEvent::Resized(size) => {
                    if window.label() == "main" && size.width == 0 && size.height == 0 {
                        #[cfg(windows)]
                        webview_memory::on_main_minimized(window.app_handle());
                    } else if size.width > 0
                        && size.height > 0
                        && (window.label() == "main"
                            || window
                                .label()
                                .starts_with(window_manager::INTAKE_WINDOW_PREFIX))
                    {
                        #[cfg(windows)]
                        if window.label() == "main" {
                            webview_memory::on_main_restored(window.app_handle());
                        }
                        #[cfg(windows)]
                        if let Some(wv) = window.app_handle().get_webview_window(window.label()) {
                            native_popup::sync_webview_window_corners(&wv, 18.0, false);
                        }
                    }
                }
                WindowEvent::Destroyed => {
                    if window.label() == "main" {
                        #[cfg(windows)]
                        webview_memory::on_main_destroyed();
                    }
                    let app_handle = window.app_handle();
                    if app_handle.webview_windows().is_empty() {
                        window_manager::WindowManager::trim_process_working_set();
                    }
                }
                _ => {}
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| match event {
            RunEvent::ExitRequested { api, .. } => {
                let state = app_handle.state::<AppState>();
                if !state.window_manager.is_quitting() {
                    api.prevent_exit();
                } else {
                    let _ = app_handle.remove_tray_by_id(tray::TRAY_ID);
                }
            }
            RunEvent::Exit => {
                let _ = app_handle.remove_tray_by_id(tray::TRAY_ID);
            }
            _ => {}
        });
}
