//! Native Rust system tray implementation for BarqBeam.
//! Owns the tray icon and menu so the app remains responsive and ultra-lightweight
//! even after the main WebView2 window is closed to tray.

use crate::state::AppState;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

pub const TRAY_ID: &str = "barqbeam-tray";

struct TrayStrings {
    show_window: &'static str,
    new_download: &'static str,
    pause_all: &'static str,
    resume_all: &'static str,
    quit: &'static str,
}

fn strings_for_lang(lang: &str) -> TrayStrings {
    match lang {
        "ar" => TrayStrings {
            show_window: "إظهار BarqBeam",
            new_download: "تنزيل جديد",
            pause_all: "إيقاف الكل مؤقتاً",
            resume_all: "استئناف الكل",
            quit: "إنهاء BarqBeam",
        },
        "fa" => TrayStrings {
            show_window: "نمایش BarqBeam",
            new_download: "دانلود جدید",
            pause_all: "توقف همه",
            resume_all: "ادامه همه",
            quit: "خروج از BarqBeam",
        },
        "zh-CN" | "zh" => TrayStrings {
            show_window: "显示 BarqBeam",
            new_download: "新建下载",
            pause_all: "全部暂停",
            resume_all: "全部恢复",
            quit: "退出 BarqBeam",
        },
        _ => TrayStrings {
            show_window: "Show BarqBeam",
            new_download: "New Download",
            pause_all: "Pause All",
            resume_all: "Resume All",
            quit: "Quit BarqBeam",
        },
    }
}

fn build_tray_menu(app: &AppHandle<Wry>, lang: &str) -> Result<Menu<Wry>, tauri::Error> {
    let s = strings_for_lang(lang);
    let show_item = MenuItem::with_id(app, "tray_show", s.show_window, true, None::<&str>)?;
    let new_item = MenuItem::with_id(app, "tray_new", s.new_download, true, None::<&str>)?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let pause_item = MenuItem::with_id(app, "tray_pause_all", s.pause_all, true, None::<&str>)?;
    let resume_item = MenuItem::with_id(app, "tray_resume_all", s.resume_all, true, None::<&str>)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItem::with_id(app, "tray_quit", s.quit, true, None::<&str>)?;

    Menu::with_items(
        app,
        &[
            &show_item,
            &new_item,
            &sep1,
            &pause_item,
            &resume_item,
            &sep2,
            &quit_item,
        ],
    )
}

/// Initialize the persistent native tray icon during Tauri setup.
pub fn init_tray(app: &AppHandle<Wry>, lang: &str) -> Result<(), tauri::Error> {
    let menu = build_tray_menu(app, lang)?;

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .tooltip("BarqBeam - Download Manager")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            let state = app.state::<AppState>();
            match event.id().as_ref() {
                "tray_show" => {
                    if let Err(e) = state.window_manager.ensure_main_window(app) {
                        tracing::error!("Failed to restore main window from tray: {}", e);
                    }
                }
                "tray_new" => {
                    if let Err(e) = state
                        .window_manager
                        .open_intake_popup(app, "show-new-download-dialog", serde_json::json!({}))
                    {
                        tracing::error!("Failed to open new download dialog from tray: {}", e);
                    }
                }
                "tray_pause_all" => {
                    let app_clone = app.clone();
                    tauri::async_runtime::spawn(async move {
                        let st = app_clone.state::<AppState>();
                        let core_opt = { st.core.read().await.clone() };
                        if let Some(core) = core_opt {
                            if let Err(e) = core.pause_all_downloads().await {
                                tracing::warn!("Tray pause_all failed: {}", e);
                            }
                        }
                    });
                }
                "tray_resume_all" => {
                    let app_clone = app.clone();
                    tauri::async_runtime::spawn(async move {
                        let st = app_clone.state::<AppState>();
                        let core_opt = { st.core.read().await.clone() };
                        if let Some(core) = core_opt {
                            if let Err(e) = core.resume_all_downloads().await {
                                tracing::warn!("Tray resume_all failed: {}", e);
                            }
                        }
                    });
                }
                "tray_quit" => {
                    state.window_manager.set_quitting(true);
                    let _ = app.remove_tray_by_id(TRAY_ID);
                    app.exit(0);
                }
                _ => {}
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let app = tray.app_handle();
                let state = app.state::<AppState>();
                if let Err(e) = state.window_manager.ensure_main_window(app) {
                    tracing::error!("Failed to restore main window on tray click: {}", e);
                }
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }

    builder.build(app)?;
    Ok(())
}

/// Rebuild the native tray menu on the UI main thread (e.g. when language changes in Settings).
pub fn refresh_tray_menu(app: &AppHandle<Wry>, lang: &str) {
    let app_clone = app.clone();
    let lang_owned = lang.to_string();
    let _ = app.run_on_main_thread(move || {
        if let Some(tray) = app_clone.tray_by_id(TRAY_ID) {
            match build_tray_menu(&app_clone, &lang_owned) {
                Ok(menu) => {
                    if let Err(e) = tray.set_menu(Some(menu)) {
                        tracing::warn!("Failed to update tray menu: {}", e);
                    }
                }
                Err(e) => {
                    tracing::warn!("Failed to build localized tray menu: {}", e);
                }
            }
        }
    });
}

/// Update tray hover tooltip on the UI main thread with live active download speed/count.
pub fn update_tray_tooltip(app: &AppHandle<Wry>, tooltip: &str) {
    let app_clone = app.clone();
    let tip = tooltip.to_string();
    let _ = app.run_on_main_thread(move || {
        if let Some(tray) = app_clone.tray_by_id(TRAY_ID) {
            let _ = tray.set_tooltip(Some(&tip));
        }
    });
}
