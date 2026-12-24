//! Lightweight native Win32 standalone download progress popup.
//!
//! Renders the IDM-style dark progress window directly via Win32 GDI + DWM dark titlebar
//! with zero WebView2/Chromium overhead (~10-15 MB total app RAM when main window is closed).
//! Enabled optionally via `Settings::native_progress_popup`.

#![cfg(windows)]

use crate::state::AppState;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};
use tauri::{AppHandle, Manager};
use uuid::Uuid;
use barqbeam_types::{CoreEvent, DownloadStatus, Segment};

const CLASS_NAME: &str = "BarqBeamNativePopupClass";
const WM_APP_UPDATE: u32 = 0x8001; // WM_APP + 1
const TIMER_REFRESH_ID: usize = 1;

const BASE_W: i32 = 520;
const BASE_H_COLLAPSED: i32 = 226;
const BASE_H_DETAILS_NO_SEGS: i32 = 304;
const BASE_H_DETAILS_SEGS: i32 = 420;
const ROW_H: i32 = 24;

// Win32 constants
const WS_OVERLAPPED: u32 = 0x0000_0000;
const WS_CAPTION: u32 = 0x00C0_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_MINIMIZEBOX: u32 = 0x0002_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_EX_TOPMOST: u32 = 0x0000_0008;

const SW_RESTORE: i32 = 9;
const SW_SHOW: i32 = 5;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;

const WM_DESTROY: u32 = 0x0002;
const WM_PAINT: u32 = 0x000F;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_SETICON: u32 = 0x0080;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_MOUSEWHEEL: u32 = 0x020A;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_TIMER: u32 = 0x0113;

const ICON_SMALL: usize = 0;
const ICON_BIG: usize = 1;
const IDC_ARROW: usize = 32512;
const IDC_HAND: usize = 32649;
const GWLP_USERDATA: i32 = -21;
const TRANSPARENT_BK: i32 = 1;
const TME_LEAVE: u32 = 0x0000_0002;
const SRCCOPY: u32 = 0x00CC_0020;
const PS_SOLID: i32 = 0;
const PS_NULL: i32 = 5;
const FW_NORMAL: i32 = 400;
const FW_SEMIBOLD: i32 = 600;
const FW_BOLD: i32 = 700;
const CLEARTYPE_QUALITY: u32 = 5;
const DEFAULT_CHARSET: u32 = 1;

const DT_LEFT: u32 = 0x0000_0000;
const DT_CENTER: u32 = 0x0000_0001;
const DT_RIGHT: u32 = 0x0000_0002;
const DT_VCENTER: u32 = 0x0000_0004;
const DT_SINGLELINE: u32 = 0x0000_0020;
const DT_NOPREFIX: u32 = 0x0000_0800;
const DT_END_ELLIPSIS: u32 = 0x0000_8000;
const DT_RTLREADING: u32 = 0x0002_0000;

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWCP_ROUND: i32 = 2;
const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

const COL_BG: u32 = rgb(10, 12, 18);           // deep obsidian matching main window
const COL_CARD: u32 = rgb(18, 22, 32);         // card surface
const COL_CARD_ALT: u32 = rgb(13, 17, 25);     // table body
const COL_TRACK: u32 = rgb(28, 34, 48);        // progress track
const COL_BORDER: u32 = rgb(36, 44, 60);       // quiet hairline
const COL_TEXT: u32 = rgb(241, 245, 249);      // slate-100
const COL_TEXT_SUB: u32 = rgb(203, 213, 225);  // slate-300
const COL_MUTED: u32 = rgb(148, 163, 184);     // slate-400
const COL_DIM: u32 = rgb(100, 116, 139);       // slate-500
const COL_BRAND: u32 = rgb(96, 165, 250);      // blue-400
const COL_BLUE: u32 = rgb(59, 130, 246);       // blue-500 primary
const COL_BLUE_HOV: u32 = rgb(96, 165, 250);   // blue-400
const COL_SKY: u32 = rgb(56, 189, 248);        // sky-400
const COL_AMBER: u32 = rgb(245, 158, 11);      // amber-500
const COL_AMBER_BG: u32 = rgb(58, 38, 8);
const COL_AMBER_HOV: u32 = rgb(217, 119, 6);
const COL_GREEN: u32 = rgb(16, 185, 129);      // emerald-500
const COL_GREEN_BG: u32 = rgb(6, 52, 38);
const COL_RED: u32 = rgb(248, 113, 113);       // red-400
const COL_RED_BG: u32 = rgb(69, 16, 22);
const COL_BLUE_BG: u32 = rgb(18, 38, 72);
const COL_BTN: u32 = rgb(28, 34, 48);
const COL_BTN_HOV: u32 = rgb(44, 54, 74);
const COL_BTN_DARK: u32 = rgb(18, 22, 32);
const COL_BTN_DARK_HOV: u32 = rgb(28, 34, 48);

type WndProc = Option<unsafe extern "system" fn(isize, u32, usize, isize) -> isize>;

#[repr(C)]
#[derive(Copy, Clone, Default)]
struct RECT {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
struct POINT {
    x: i32,
    y: i32,
}

#[repr(C)]
struct PAINTSTRUCT {
    hdc: isize,
    f_erase: i32,
    rc_paint: RECT,
    f_restore: i32,
    f_inc_update: i32,
    rgb_reserved: [u8; 32],
}

#[repr(C)]
struct MSG {
    hwnd: isize,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt: POINT,
    l_private: u32,
}

#[repr(C)]
struct WNDCLASSEXW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: WndProc,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: isize,
    h_icon: isize,
    h_cursor: isize,
    hbr_background: isize,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: isize,
}

#[repr(C)]
struct TRACKMOUSEEVENT {
    cb_size: u32,
    dw_flags: u32,
    hwnd_track: isize,
    dw_hover_time: u32,
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassExW(lpwcx: *const WNDCLASSEXW) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: isize,
        menu: isize,
        instance: isize,
        param: isize,
    ) -> isize;
    fn DefWindowProcW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn DestroyWindow(hwnd: isize) -> i32;
    fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
    fn SetForegroundWindow(hwnd: isize) -> i32;
    fn UpdateWindow(hwnd: isize) -> i32;
    fn InvalidateRect(hwnd: isize, rect: *const RECT, erase: i32) -> i32;
    fn GetMessageW(msg: *mut MSG, hwnd: isize, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const MSG) -> i32;
    fn DispatchMessageW(msg: *const MSG) -> isize;
    fn PostQuitMessage(exit_code: i32);
    fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
    fn SendMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn BeginPaint(hwnd: isize, ps: *mut PAINTSTRUCT) -> isize;
    fn EndPaint(hwnd: isize, ps: *const PAINTSTRUCT) -> i32;
    fn GetClientRect(hwnd: isize, rect: *mut RECT) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn AdjustWindowRectEx(rect: *mut RECT, style: u32, menu: i32, ex_style: u32) -> i32;
    fn SetWindowPos(hwnd: isize, insert_after: isize, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn GetWindowLongPtrW(hwnd: isize, index: i32) -> isize;
    fn SetWindowLongPtrW(hwnd: isize, index: i32, new_long: isize) -> isize;
    fn LoadCursorW(instance: isize, cursor_name: *const u16) -> isize;
    fn SetCursor(cursor: isize) -> isize;
    fn TrackMouseEvent(tme: *mut TRACKMOUSEEVENT) -> i32;
    fn DrawTextW(hdc: isize, text: *const u16, count: i32, rect: *mut RECT, format: u32) -> i32;
    fn FillRect(hdc: isize, rect: *const RECT, brush: isize) -> i32;
    fn SetTimer(hwnd: isize, id: usize, elapse: u32, func: Option<unsafe extern "system" fn(isize, u32, usize, u32)>) -> usize;
    fn KillTimer(hwnd: isize, id: usize) -> i32;
    fn GetDpiForWindow(hwnd: isize) -> u32;
    fn SetWindowTextW(hwnd: isize, text: *const u16) -> i32;
    fn IsWindow(hwnd: isize) -> i32;
    fn GetWindowRect(hwnd: isize, rect: *mut RECT) -> i32;
    fn SetWindowRgn(hwnd: isize, hrgn: isize, redraw: i32) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: isize) -> isize;
    fn CreateCompatibleBitmap(hdc: isize, cx: i32, cy: i32) -> isize;
    fn DeleteDC(hdc: isize) -> i32;
    fn SelectObject(hdc: isize, obj: isize) -> isize;
    fn DeleteObject(obj: isize) -> i32;
    fn BitBlt(hdc: isize, x: i32, y: i32, cx: i32, cy: i32, src: isize, x1: i32, y1: i32, rop: u32) -> i32;
    fn CreateSolidBrush(color: u32) -> isize;
    fn CreatePen(style: i32, width: i32, color: u32) -> isize;
    fn RoundRect(hdc: isize, left: i32, top: i32, right: i32, bottom: i32, w: i32, h: i32) -> i32;
    fn CreateRoundRectRgn(x1: i32, y1: i32, x2: i32, y2: i32, w: i32, h: i32) -> isize;
    fn SetBkMode(hdc: isize, mode: i32) -> i32;
    fn SetTextColor(hdc: isize, color: u32) -> u32;
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strikeout: u32,
        charset: u32,
        out_precision: u32,
        clip_precision: u32,
        quality: u32,
        pitch_and_family: u32,
        face_name: *const u16,
    ) -> isize;
    fn SaveDC(hdc: isize) -> i32;
    fn RestoreDC(hdc: isize, saved: i32) -> i32;
    fn IntersectClipRect(hdc: isize, left: i32, top: i32, right: i32, bottom: i32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(module_name: *const u16) -> isize;
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(hwnd: isize, attr: u32, value: *const i32, size: u32) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn ExtractIconW(inst: isize, exe_file_name: *const u16, icon_index: u32) -> isize;
    fn ShellExecuteW(
        hwnd: isize,
        operation: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show_cmd: i32,
    ) -> isize;
}

fn wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn has_arabic(s: &str) -> bool {
    s.chars().any(|c| matches!(c as u32, 0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF))
}

fn format_bytes(b: u64) -> String {
    if b >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", b as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if b >= 1024 * 1024 {
        format!("{:.2} MB", b as f64 / (1024.0 * 1024.0))
    } else if b >= 1024 {
        format!("{:.1} KB", b as f64 / 1024.0)
    } else {
        format!("{} B", b)
    }
}

fn format_speed(bps: u64) -> String {
    if bps == 0 {
        String::new()
    } else {
        format!("{}/s", format_bytes(bps))
    }
}

fn format_eta(sec: Option<u64>) -> String {
    match sec {
        Some(s) if s > 0 => {
            if s < 60 {
                format!("{}s left", s)
            } else if s < 3600 {
                format!("{}m {}s left", s / 60, s % 60)
            } else {
                format!("{}h {}m left", s / 3600, (s % 3600) / 60)
            }
        }
        _ => String::new(),
    }
}

fn segment_size(seg: &Segment) -> u64 {
    if seg.end >= u64::MAX / 2 {
        0
    } else {
        seg.end.saturating_sub(seg.start).saturating_add(1)
    }
}

fn active_popups() -> &'static Mutex<HashMap<Uuid, isize>> {
    static MAP: OnceLock<Mutex<HashMap<Uuid, isize>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Clone)]
struct PopupSnapshot {
    filename: String,
    destination: String,
    url: String,
    status: DownloadStatus,
    downloaded: u64,
    size: Option<u64>,
    speed: u64,
    eta: Option<u64>,
    segments: Vec<Segment>,
    error: Option<String>,
}

impl PopupSnapshot {
    fn full_path(&self) -> String {
        let dest = self.destination.trim_end_matches(['\\', '/']);
        if dest.is_empty() {
            self.filename.clone()
        } else {
            format!("{}\\{}", dest, self.filename)
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum BtnAction {
    ToggleDetails,
    Pause,
    Resume,
    Cancel,
    Hide,
    OpenFile,
    OpenFolder,
    Close,
}

#[derive(Clone)]
struct BtnRect {
    action: BtnAction,
    rect: RECT,
}

struct PopupFonts {
    brand: isize,
    title: isize,
    body: isize,
    small: isize,
    mono: isize,
}

impl PopupFonts {
    unsafe fn create(dpi: u32) -> Self {
        let s = |px: i32| -((px as f32 * dpi as f32) / 96.0).round() as i32;
        let segoe = wide_null("Segoe UI");
        let consolas = wide_null("Consolas");
        Self {
            brand: CreateFontW(s(11), 0, 0, 0, FW_BOLD, 0, 0, 0, DEFAULT_CHARSET, 0, 0, CLEARTYPE_QUALITY, 0, segoe.as_ptr()),
            title: CreateFontW(s(14), 0, 0, 0, FW_BOLD, 0, 0, 0, DEFAULT_CHARSET, 0, 0, CLEARTYPE_QUALITY, 0, segoe.as_ptr()),
            body: CreateFontW(s(12), 0, 0, 0, FW_NORMAL, 0, 0, 0, DEFAULT_CHARSET, 0, 0, CLEARTYPE_QUALITY, 0, segoe.as_ptr()),
            small: CreateFontW(s(11), 0, 0, 0, FW_SEMIBOLD, 0, 0, 0, DEFAULT_CHARSET, 0, 0, CLEARTYPE_QUALITY, 0, segoe.as_ptr()),
            mono: CreateFontW(s(11), 0, 0, 0, FW_NORMAL, 0, 0, 0, DEFAULT_CHARSET, 0, 0, CLEARTYPE_QUALITY, 0, consolas.as_ptr()),
        }
    }

    unsafe fn destroy(&mut self) {
        for f in [self.brand, self.title, self.body, self.small, self.mono] {
            if f != 0 {
                DeleteObject(f);
            }
        }
    }
}

struct PopupWindowState {
    download_id: Uuid,
    app_handle: AppHandle,
    snapshot: Arc<Mutex<PopupSnapshot>>,
    dirty: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    show_details: bool,
    scroll_y: i32,
    max_scroll: i32,
    table_rect: RECT,
    buttons: Vec<BtnRect>,
    hovered: Option<usize>,
    tracking_leave: bool,
    dpi: u32,
    fonts: PopupFonts,
    last_title: String,
}

impl PopupWindowState {
    fn sc(&self, px: i32) -> i32 {
        ((px as f32 * self.dpi as f32) / 96.0).round() as i32
    }

    fn target_client_height(&self, seg_count: usize) -> i32 {
        let base = if !self.show_details {
            BASE_H_COLLAPSED
        } else if seg_count > 0 {
            BASE_H_DETAILS_SEGS
        } else {
            BASE_H_DETAILS_NO_SEGS
        };
        self.sc(base)
    }

    fn resize_for_details(&self, hwnd: isize, seg_count: usize) {
        unsafe {
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: self.sc(BASE_W),
                bottom: self.target_client_height(seg_count),
            };
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
            AdjustWindowRectEx(&mut rc, style, 0, WS_EX_TOPMOST);
            let w = rc.right - rc.left;
            let h = rc.bottom - rc.top;
            SetWindowPos(hwnd, 0, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            apply_rounded_window_corners(hwnd, self.sc(24));
        }
    }
}

unsafe fn apply_rounded_window_corners(hwnd: isize, radius: i32) {
    apply_rounded_window_corners_impl(hwnd, radius, true);
}

unsafe fn apply_rounded_window_corners_impl(hwnd: isize, radius: i32, redraw: bool) {
    // Windows 11 native antialiased corners (ignored on Windows 10)
    let pref = DWMWCP_ROUND;
    let res = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref, 4);
    if res != 0 {
        // Windows 10 fallback: clip outer window frame to smooth rounded rect
        let mut wr = RECT::default();
        if GetWindowRect(hwnd, &mut wr) != 0 {
            let ow = wr.right - wr.left;
            let oh = wr.bottom - wr.top;
            if ow > 0 && oh > 0 {
                let rgn = CreateRoundRectRgn(0, 0, ow + 1, oh + 1, radius, radius);
                if rgn != 0 {
                    SetWindowRgn(hwnd, rgn, if redraw { 1 } else { 0 });
                }
            }
        }
    }
}

/// Apply native DWM rounded corners on Windows 11 ONLY for frameless WebView2 windows.
/// Intentionally does NOT call `SetWindowRgn` on Windows 10 — calling `SetWindowRgn` on a
/// Tauri/tao WebView2 window disables DWM composition and falls back to the legacy Classic
/// grey frame, titlebar buttons, and broken `start_dragging` hit-testing.
#[cfg(windows)]
pub(crate) fn sync_webview_window_corners(
    window: &tauri::WebviewWindow,
    _radius_logical: f64,
    _redraw: bool,
) {
    let Ok(hwnd) = window.hwnd() else { return };
    let hwnd_raw = hwnd.0 as isize;
    if hwnd_raw == 0 {
        return;
    }
    let pref = if window.is_maximized().unwrap_or(false) {
        1i32 // DWMWCP_DONOTROUND
    } else {
        DWMWCP_ROUND
    };
    unsafe {
        // Ignored harmlessly on Windows 10; keeps modern DWM borderless rendering intact.
        let _ = DwmSetWindowAttribute(hwnd_raw, DWMWA_WINDOW_CORNER_PREFERENCE, &pref, 4);
    }
}

/// Open (or focus if already open) the lightweight Win32 progress popup for `download_id`.
pub fn open_native_progress_popup(app_handle: &AppHandle, download_id: Uuid, filename: &str) {
    if let Ok(map) = active_popups().lock() {
        if let Some(&hwnd) = map.get(&download_id) {
            unsafe {
                if IsWindow(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                    SetForegroundWindow(hwnd);
                    return;
                }
            }
        }
    }

    let snapshot = Arc::new(Mutex::new(PopupSnapshot {
        filename: filename.to_string(),
        destination: String::new(),
        url: String::new(),
        status: DownloadStatus::Downloading,
        downloaded: 0,
        size: None,
        speed: 0,
        eta: None,
        segments: Vec::new(),
        error: None,
    }));
    let dirty = Arc::new(AtomicBool::new(true));
    let closed = Arc::new(AtomicBool::new(false));
    let title_str = format!("BarqBeam — {}", filename);
    let app_for_win = app_handle.clone();
    let app_for_task = app_handle.clone();
    let snap_for_win = snapshot.clone();
    let snap_for_task = snapshot.clone();
    let dirty_for_win = dirty.clone();
    let dirty_for_task = dirty.clone();
    let closed_for_win = closed.clone();
    let closed_for_task = closed.clone();

    let (hwnd_tx, hwnd_rx) = std::sync::mpsc::sync_channel::<isize>(1);

    std::thread::Builder::new()
        .name(format!("vg-popup-{}", &download_id.to_string()[..8]))
        .spawn(move || unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let class_w = wide_null(CLASS_NAME);
            register_class_once(hinst, &class_w);

            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
            let mut rc = RECT { left: 0, top: 0, right: BASE_W, bottom: BASE_H_COLLAPSED };
            AdjustWindowRectEx(&mut rc, style, 0, WS_EX_TOPMOST);
            let win_w = rc.right - rc.left;
            let win_h = rc.bottom - rc.top;
            let sx = GetSystemMetrics(SM_CXSCREEN);
            let sy = GetSystemMetrics(SM_CYSCREEN);
            let x = ((sx - win_w) / 2).max(0);
            let y = ((sy - win_h) / 2).max(0);

            let title_w = wide_null(&title_str);
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST,
                class_w.as_ptr(),
                title_w.as_ptr(),
                style | WS_VISIBLE,
                x,
                y,
                win_w,
                win_h,
                0,
                0,
                hinst,
                0,
            );
            if hwnd == 0 {
                let _ = hwnd_tx.send(0);
                return;
            }

            // Enable native Windows 10/11 dark title bar
            let dark: i32 = 1;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark, 4);

            // Apply BarqBeam's embedded blue icon
            if let Ok(exe) = std::env::current_exe() {
                let exe_w = wide_null(&exe.to_string_lossy());
                let hicon = ExtractIconW(hinst, exe_w.as_ptr(), 0);
                if hicon != 0 && hicon != 1 {
                    SendMessageW(hwnd, WM_SETICON, ICON_SMALL, hicon);
                    SendMessageW(hwnd, WM_SETICON, ICON_BIG, hicon);
                }
            }

            let dpi = GetDpiForWindow(hwnd).max(96);
            if dpi != 96 {
                let mut drc = RECT {
                    left: 0,
                    top: 0,
                    right: ((BASE_W as f32 * dpi as f32) / 96.0).round() as i32,
                    bottom: ((BASE_H_COLLAPSED as f32 * dpi as f32) / 96.0).round() as i32,
                };
                AdjustWindowRectEx(&mut drc, style, 0, WS_EX_TOPMOST);
                let dw = drc.right - drc.left;
                let dh = drc.bottom - drc.top;
                SetWindowPos(hwnd, 0, ((sx - dw) / 2).max(0), ((sy - dh) / 2).max(0), dw, dh, SWP_NOZORDER);
            }
            apply_rounded_window_corners(hwnd, ((24.0 * dpi as f32) / 96.0).round() as i32);

            let state = Box::new(PopupWindowState {
                download_id,
                app_handle: app_for_win,
                snapshot: snap_for_win,
                dirty: dirty_for_win,
                closed: closed_for_win,
                show_details: false,
                scroll_y: 0,
                max_scroll: 0,
                table_rect: RECT::default(),
                buttons: Vec::new(),
                hovered: None,
                tracking_leave: false,
                dpi,
                fonts: PopupFonts::create(dpi),
                last_title: title_str,
            });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);

            if let Ok(mut map) = active_popups().lock() {
                map.insert(download_id, hwnd);
            }
            let _ = hwnd_tx.send(hwnd);

            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
            SetForegroundWindow(hwnd);
            SetTimer(hwnd, TIMER_REFRESH_ID, 200, None);

            let mut msg = std::mem::zeroed::<MSG>();
            while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        })
        .ok();

    let Ok(hwnd) = hwnd_rx.recv() else { return };
    if hwnd == 0 {
        return;
    }

    // Feed live core events into snapshot cleanly without polling SQLite every frame.
    tauri::async_runtime::spawn(async move {
        let state = app_for_task.state::<AppState>();
        let (core_opt, mut rx_opt) = {
            let guard = state.core.read().await;
            (guard.clone(), guard.as_ref().map(|c| c.subscribe()))
        };

        if let Some(ref core) = core_opt {
            if let Ok(dl) = core.get_download(download_id).await {
                if let Ok(mut s) = snap_for_task.lock() {
                    s.filename = dl.filename.clone();
                    s.destination = dl.destination.to_string_lossy().to_string();
                    s.url = dl.url.clone();
                    s.status = dl.status;
                    s.downloaded = dl.downloaded;
                    s.size = dl.size;
                    s.segments = dl.segments.clone();
                    s.error = dl.error.clone();
                }
                dirty_for_task.store(true, Ordering::Release);
                unsafe {
                    if IsWindow(hwnd) != 0 {
                        PostMessageW(hwnd, WM_APP_UPDATE, 0, 0);
                    }
                }
            }
        }

        let Some(mut rx) = rx_opt.take() else { return };
        loop {
            if closed_for_task.load(Ordering::Acquire) {
                break;
            }
            match rx.recv().await {
                Ok(ev) => {
                    let mut touched = false;
                    match ev {
                        CoreEvent::DownloadProgress { id, downloaded, total, speed, eta }
                            if id == download_id =>
                        {
                            if let Ok(mut s) = snap_for_task.lock() {
                                s.downloaded = downloaded;
                                if total.is_some() {
                                    s.size = total;
                                }
                                s.speed = speed;
                                s.eta = eta;
                                touched = true;
                            }
                        }
                        CoreEvent::SegmentProgress { download_id: id, segment_index, downloaded }
                            if id == download_id =>
                        {
                            if let Ok(mut s) = snap_for_task.lock() {
                                if let Some(seg) = s.segments.iter_mut().find(|sg| sg.index == segment_index) {
                                    let sz = segment_size(seg);
                                    let clamped = if sz > 0 { downloaded.min(sz) } else { downloaded };
                                    seg.downloaded = seg.downloaded.max(clamped);
                                    if sz > 0 && seg.downloaded >= sz {
                                        seg.complete = true;
                                    }
                                    touched = true;
                                }
                            }
                        }
                        CoreEvent::DownloadStatusChanged { id, status, error }
                            if id == download_id =>
                        {
                            if let Ok(mut s) = snap_for_task.lock() {
                                s.status = status;
                                s.error = error;
                                if matches!(
                                    status,
                                    DownloadStatus::Completed
                                        | DownloadStatus::Paused
                                        | DownloadStatus::Failed
                                        | DownloadStatus::Cancelled
                                        | DownloadStatus::ExpiredLink
                                ) {
                                    s.speed = 0;
                                    s.eta = None;
                                    if status == DownloadStatus::Completed {
                                        if let Some(sz) = s.size {
                                            s.downloaded = sz;
                                        }
                                        for seg in &mut s.segments {
                                            seg.complete = true;
                                        }
                                    }
                                }
                                touched = true;
                            }
                        }
                        CoreEvent::DownloadUpdated { download } if download.id == download_id => {
                            if let Ok(mut s) = snap_for_task.lock() {
                                s.filename = download.filename;
                                s.destination = download.destination.to_string_lossy().to_string();
                                s.url = download.url;
                                s.status = download.status;
                                s.size = download.size.or(s.size);
                                s.downloaded = if download.status == DownloadStatus::Completed {
                                    download.size.unwrap_or(download.downloaded)
                                } else {
                                    download.downloaded
                                };
                                s.segments = download.segments;
                                s.error = download.error;
                                if matches!(
                                    download.status,
                                    DownloadStatus::Completed
                                        | DownloadStatus::Paused
                                        | DownloadStatus::Failed
                                        | DownloadStatus::Cancelled
                                        | DownloadStatus::ExpiredLink
                                ) {
                                    s.speed = 0;
                                    s.eta = None;
                                }
                                touched = true;
                            }
                        }
                        _ => {}
                    }
                    if touched {
                        dirty_for_task.store(true, Ordering::Release);
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    if let Some(ref core) = core_opt {
                        if let Ok(dl) = core.get_download(download_id).await {
                            if let Ok(mut s) = snap_for_task.lock() {
                                s.status = dl.status;
                                s.downloaded = dl.downloaded;
                                s.size = dl.size;
                                s.segments = dl.segments;
                            }
                            dirty_for_task.store(true, Ordering::Release);
                        }
                    }
                }
                Err(_) => break,
            }
        }
    });
}

fn register_class_once(hinst: isize, class_w: &[u16]) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let wc = WNDCLASSEXW {
            cb_size: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0x0003, // CS_HREDRAW | CS_VREDRAW
            lpfn_wnd_proc: Some(wnd_proc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: hinst,
            h_icon: 0,
            h_cursor: LoadCursorW(0, IDC_ARROW as *const u16),
            hbr_background: 0,
            lpsz_menu_name: std::ptr::null(),
            lpsz_class_name: class_w.as_ptr(),
            h_icon_sm: 0,
        };
        RegisterClassExW(&wc);
    });
}

unsafe fn fill_round_rect(hdc: isize, rc: &RECT, radius: i32, fill: u32, border: Option<u32>) {
    let brush = CreateSolidBrush(fill);
    let pen = match border {
        Some(bc) => CreatePen(PS_SOLID, 1, bc),
        None => CreatePen(PS_NULL, 0, 0),
    };
    let old_b = SelectObject(hdc, brush);
    let old_p = SelectObject(hdc, pen);
    RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, radius, radius);
    SelectObject(hdc, old_b);
    SelectObject(hdc, old_p);
    DeleteObject(brush);
    DeleteObject(pen);
}

unsafe fn fill_solid(hdc: isize, rc: &RECT, color: u32) {
    let brush = CreateSolidBrush(color);
    FillRect(hdc, rc, brush);
    DeleteObject(brush);
}

unsafe fn draw_text(hdc: isize, text: &str, rc: RECT, color: u32, font: isize, flags: u32) {
    let w = wide_null(text);
    let mut r = rc;
    SetBkMode(hdc, TRANSPARENT_BK);
    SetTextColor(hdc, color);
    let old_f = SelectObject(hdc, font);
    DrawTextW(hdc, w.as_ptr(), -1, &mut r, flags | DT_NOPREFIX);
    SelectObject(hdc, old_f);
}

unsafe fn paint_popup(hwnd: isize, st: &mut PopupWindowState) {
    let mut ps = std::mem::zeroed::<PAINTSTRUCT>();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut client = RECT::default();
    GetClientRect(hwnd, &mut client);
    let cw = (client.right - client.left).max(1);
    let ch = (client.bottom - client.top).max(1);

    let mem_dc = CreateCompatibleDC(hdc);
    let mem_bmp = CreateCompatibleBitmap(hdc, cw, ch);
    let old_bmp = SelectObject(mem_dc, mem_bmp);

    fill_solid(mem_dc, &client, COL_BG);

    let snap = st.snapshot.lock().map(|s| s.clone()).unwrap_or(PopupSnapshot {
        filename: String::new(),
        destination: String::new(),
        url: String::new(),
        status: DownloadStatus::Downloading,
        downloaded: 0,
        size: None,
        speed: 0,
        eta: None,
        segments: Vec::new(),
        error: None,
    });

    let pad = st.sc(16);
    let content_w = cw - pad * 2;

    // Header: BARQBEAM + Status Pill
    let badge_w = st.sc(92);
    let badge_h = st.sc(22);
    let (badge_txt, badge_fg, badge_bg, bar_col) = match snap.status {
        DownloadStatus::Completed => ("COMPLETED", COL_GREEN, COL_GREEN_BG, COL_GREEN),
        DownloadStatus::Paused => ("PAUSED", COL_AMBER, COL_AMBER_BG, COL_AMBER),
        DownloadStatus::Failed => ("FAILED", COL_RED, COL_RED_BG, COL_RED),
        DownloadStatus::ExpiredLink => ("EXPIRED", COL_RED, COL_RED_BG, COL_RED),
        DownloadStatus::Cancelled => ("CANCELLED", COL_MUTED, COL_CARD, COL_DIM),
        _ => ("DOWNLOADING", COL_BRAND, COL_BLUE_BG, COL_BLUE),
    };

    draw_text(
        mem_dc,
        "BARQBEAM",
        RECT { left: pad, top: st.sc(14), right: cw - pad - badge_w - st.sc(8), bottom: st.sc(32) },
        COL_BRAND,
        st.fonts.brand,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    let badge_rc = RECT {
        left: cw - pad - badge_w,
        top: st.sc(14),
        right: cw - pad,
        bottom: st.sc(14) + badge_h,
    };
    fill_round_rect(mem_dc, &badge_rc, badge_h, badge_bg, Some(bar_col));
    draw_text(
        mem_dc,
        badge_txt,
        badge_rc,
        badge_fg,
        st.fonts.small,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );

    // Filename (supports Arabic RTL cleanly)
    let title_flags = if has_arabic(&snap.filename) {
        DT_RIGHT | DT_RTLREADING | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS
    } else {
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS
    };
    draw_text(
        mem_dc,
        &snap.filename,
        RECT { left: pad, top: st.sc(40), right: cw - pad, bottom: st.sc(66) },
        COL_TEXT,
        st.fonts.title,
        title_flags,
    );

    // Main segmented progress bar
    let bar_top = st.sc(76);
    let bar_h = st.sc(12);
    let bar_rc = RECT { left: pad, top: bar_top, right: cw - pad, bottom: bar_top + bar_h };
    fill_round_rect(mem_dc, &bar_rc, bar_h, COL_TRACK, None);

    let total = snap.size.unwrap_or(0);
    let pct = if snap.status == DownloadStatus::Completed {
        100
    } else if total > 0 {
        ((snap.downloaded as f64 / total as f64) * 100.0).round().clamp(0.0, 100.0) as i32
    } else {
        0
    };

    if !snap.segments.is_empty() && total > 0 {
        let mut sorted = snap.segments.clone();
        sorted.sort_by_key(|s| s.index);
        let gap = st.sc(1).max(1);
        let n = sorted.len() as i32;
        let usable_w = (content_w - gap * (n - 1)).max(1);
        let mut x = pad;
        for (idx, seg) in sorted.iter().enumerate() {
            let ssz = segment_size(seg);
            let sw = if idx as i32 == n - 1 {
                (cw - pad - x).max(1)
            } else if ssz > 0 {
                ((ssz as f64 / total as f64) * usable_w as f64).round().max(2.0) as i32
            } else {
                (usable_w / n).max(2)
            };
            let cell_rc = RECT { left: x, top: bar_top, right: (x + sw).min(cw - pad), bottom: bar_top + bar_h };
            fill_solid(mem_dc, &cell_rc, COL_TRACK);
            let is_done = snap.status == DownloadStatus::Completed || seg.complete;
            let frac = if is_done {
                1.0
            } else if ssz > 0 {
                (seg.downloaded as f64 / ssz as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };
            if frac > 0.0 {
                let fw = ((cell_rc.right - cell_rc.left) as f64 * frac).round().max(1.0) as i32;
                let fill_rc = RECT { left: x, top: bar_top, right: (x + fw).min(cell_rc.right), bottom: bar_top + bar_h };
                let col = if is_done && snap.status == DownloadStatus::Completed {
                    COL_GREEN
                } else {
                    bar_col
                };
                fill_solid(mem_dc, &fill_rc, col);
            }
            x += sw + gap;
        }
    } else if pct > 0 {
        let fw = ((content_w as f64 * pct as f64) / 100.0).round().max(2.0) as i32;
        let fill_rc = RECT { left: pad, top: bar_top, right: pad + fw, bottom: bar_top + bar_h };
        fill_round_rect(mem_dc, &fill_rc, bar_h, bar_col, None);
    }

    // Stats row + parts badge
    let stats_y = st.sc(98);
    let left_stats = if total > 0 {
        format!("{} / {} ({}%)", format_bytes(snap.downloaded), format_bytes(total), pct)
    } else {
        format_bytes(snap.downloaded)
    };
    let parts_suffix = if snap.segments.len() > 1 {
        format!("  ·  {} parts", snap.segments.len())
    } else {
        String::new()
    };
    draw_text(
        mem_dc,
        &format!("{}{}", left_stats, parts_suffix),
        RECT { left: pad, top: stats_y, right: cw - pad - st.sc(150), bottom: stats_y + st.sc(20) },
        COL_MUTED,
        st.fonts.body,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    let right_stats = match snap.status {
        DownloadStatus::Completed => "Complete".to_string(),
        DownloadStatus::Paused => "paused".to_string(),
        DownloadStatus::Failed | DownloadStatus::ExpiredLink => "error".to_string(),
        DownloadStatus::Cancelled => "cancelled".to_string(),
        _ => {
            let sp = format_speed(snap.speed);
            let eta = format_eta(snap.eta);
            match (sp.is_empty(), eta.is_empty()) {
                (false, false) => format!("{}  ·  {}", sp, eta),
                (false, true) => sp,
                (true, false) => eta,
                _ => "connecting...".to_string(),
            }
        }
    };
    let right_col = match snap.status {
        DownloadStatus::Completed => COL_GREEN,
        DownloadStatus::Paused => COL_AMBER,
        DownloadStatus::Failed | DownloadStatus::ExpiredLink => COL_RED,
        _ => COL_SKY,
    };
    draw_text(
        mem_dc,
        &right_stats,
        RECT { left: cw - pad - st.sc(200), top: stats_y, right: cw - pad, bottom: stats_y + st.sc(20) },
        right_col,
        st.fonts.body,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
    );

    // Optional error line
    if let Some(ref err) = snap.error {
        if matches!(snap.status, DownloadStatus::Failed | DownloadStatus::ExpiredLink) {
            draw_text(
                mem_dc,
                err,
                RECT { left: pad, top: st.sc(124), right: cw - pad, bottom: st.sc(144) },
                COL_RED,
                st.fonts.small,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }
    }

    // Details section (paths + scrollable segments table)
    st.table_rect = RECT::default();
    st.max_scroll = 0;
    if st.show_details {
        let info_top = st.sc(132);
        let info_h = st.sc(52);
        let info_rc = RECT { left: pad, top: info_top, right: cw - pad, bottom: info_top + info_h };
        fill_round_rect(mem_dc, &info_rc, st.sc(8), COL_CARD, Some(COL_BORDER));

        draw_text(
            mem_dc,
            "Save to:",
            RECT { left: pad + st.sc(10), top: info_top + st.sc(6), right: pad + st.sc(64), bottom: info_top + st.sc(24) },
            COL_DIM,
            st.fonts.small,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        draw_text(
            mem_dc,
            &snap.full_path(),
            RECT { left: pad + st.sc(64), top: info_top + st.sc(6), right: cw - pad - st.sc(10), bottom: info_top + st.sc(24) },
            COL_TEXT_SUB,
            st.fonts.mono,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        draw_text(
            mem_dc,
            "URL:",
            RECT { left: pad + st.sc(10), top: info_top + st.sc(28), right: pad + st.sc(64), bottom: info_top + st.sc(46) },
            COL_DIM,
            st.fonts.small,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        draw_text(
            mem_dc,
            &snap.url,
            RECT { left: pad + st.sc(64), top: info_top + st.sc(28), right: cw - pad - st.sc(10), bottom: info_top + st.sc(46) },
            COL_TEXT_SUB,
            st.fonts.mono,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        if !snap.segments.is_empty() {
            let tbl_top = info_top + info_h + st.sc(10);
            let tbl_bottom = ch - st.sc(64);
            let tbl_rc = RECT { left: pad, top: tbl_top, right: cw - pad, bottom: tbl_bottom };
            fill_round_rect(mem_dc, &tbl_rc, st.sc(8), COL_CARD_ALT, Some(COL_BORDER));

            let hdr_h = st.sc(24);
            let hdr_rc = RECT { left: tbl_rc.left + 1, top: tbl_rc.top + 1, right: tbl_rc.right - 1, bottom: tbl_rc.top + hdr_h };
            fill_solid(mem_dc, &hdr_rc, COL_CARD);

            let c_idx_r = tbl_rc.left + st.sc(42);
            let c_stat_l = tbl_rc.right - st.sc(68);
            let c_dl_l = c_stat_l - st.sc(118);

            draw_text(mem_dc, "#", RECT { left: tbl_rc.left + st.sc(10), top: hdr_rc.top, right: c_idx_r, bottom: hdr_rc.bottom }, COL_DIM, st.fonts.small, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            draw_text(mem_dc, "Progress", RECT { left: c_idx_r, top: hdr_rc.top, right: c_dl_l - st.sc(8), bottom: hdr_rc.bottom }, COL_DIM, st.fonts.small, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            draw_text(mem_dc, "Downloaded", RECT { left: c_dl_l, top: hdr_rc.top, right: c_stat_l - st.sc(6), bottom: hdr_rc.bottom }, COL_DIM, st.fonts.small, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
            draw_text(mem_dc, "Status", RECT { left: c_stat_l, top: hdr_rc.top, right: tbl_rc.right - st.sc(10), bottom: hdr_rc.bottom }, COL_DIM, st.fonts.small, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);

            let body_rc = RECT {
                left: tbl_rc.left + 1,
                top: hdr_rc.bottom,
                right: tbl_rc.right - 1,
                bottom: tbl_rc.bottom - 1,
            };
            st.table_rect = body_rc;

            let mut sorted = snap.segments.clone();
            sorted.sort_by_key(|s| s.index);
            let row_h = st.sc(ROW_H);
            let total_rows_h = sorted.len() as i32 * row_h;
            let view_h = (body_rc.bottom - body_rc.top).max(1);
            st.max_scroll = (total_rows_h - view_h).max(0);
            if st.scroll_y > st.max_scroll {
                st.scroll_y = st.max_scroll;
            }
            if st.scroll_y < 0 {
                st.scroll_y = 0;
            }

            let saved = SaveDC(mem_dc);
            IntersectClipRect(mem_dc, body_rc.left, body_rc.top, body_rc.right, body_rc.bottom);
            for (pos, seg) in sorted.iter().enumerate() {
                let ry = body_rc.top + pos as i32 * row_h - st.scroll_y;
                if ry + row_h < body_rc.top || ry > body_rc.bottom {
                    continue;
                }
                if pos > 0 {
                    fill_solid(mem_dc, &RECT { left: body_rc.left, top: ry, right: body_rc.right, bottom: ry + 1 }, COL_BORDER);
                }
                let ssz = segment_size(seg);
                let is_done = snap.status == DownloadStatus::Completed || seg.complete;
                let (s_txt, s_col, s_bar) = if is_done {
                    ("Done", COL_GREEN, COL_GREEN)
                } else if snap.status == DownloadStatus::Paused {
                    ("Paused", COL_AMBER, COL_AMBER)
                } else if matches!(snap.status, DownloadStatus::Failed | DownloadStatus::ExpiredLink) {
                    ("Error", COL_RED, COL_RED)
                } else if seg.downloaded > 0 {
                    ("Active", COL_SKY, COL_BLUE)
                } else {
                    ("Waiting", COL_DIM, COL_TRACK)
                };

                draw_text(
                    mem_dc,
                    &format!("#{}", seg.index + 1),
                    RECT { left: tbl_rc.left + st.sc(10), top: ry, right: c_idx_r, bottom: ry + row_h },
                    COL_MUTED,
                    st.fonts.mono,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                );

                // Mini progress bar
                let mb_l = c_idx_r;
                let mb_r = c_dl_l - st.sc(10);
                let mb_t = ry + (row_h - st.sc(6)) / 2;
                let mb_rc = RECT { left: mb_l, top: mb_t, right: mb_r, bottom: mb_t + st.sc(6) };
                fill_round_rect(mem_dc, &mb_rc, st.sc(4), COL_TRACK, None);
                let frac = if is_done { 1.0 } else if ssz > 0 { (seg.downloaded as f64 / ssz as f64).clamp(0.0, 1.0) } else { 0.0 };
                if frac > 0.0 {
                    let mw = ((mb_r - mb_l) as f64 * frac).round().max(2.0) as i32;
                    fill_round_rect(mem_dc, &RECT { left: mb_l, top: mb_t, right: (mb_l + mw).min(mb_r), bottom: mb_t + st.sc(6) }, st.sc(4), s_bar, None);
                }

                let dl_lbl = if ssz > 0 {
                    let shown = if is_done { ssz } else { seg.downloaded };
                    format!("{} / {}", format_bytes(shown), format_bytes(ssz))
                } else {
                    format_bytes(seg.downloaded)
                };
                draw_text(
                    mem_dc,
                    &dl_lbl,
                    RECT { left: c_dl_l, top: ry, right: c_stat_l - st.sc(6), bottom: ry + row_h },
                    COL_TEXT_SUB,
                    st.fonts.mono,
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
                );
                draw_text(
                    mem_dc,
                    s_txt,
                    RECT { left: c_stat_l, top: ry, right: tbl_rc.right - st.sc(10), bottom: ry + row_h },
                    s_col,
                    st.fonts.small,
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
                );
            }
            RestoreDC(mem_dc, saved);
        }
    }

    // Bottom divider + buttons
    let footer_top = ch - st.sc(52);
    fill_solid(mem_dc, &RECT { left: pad, top: footer_top, right: cw - pad, bottom: footer_top + 1 }, COL_BORDER);

    st.buttons.clear();
    let bh = st.sc(30);
    let by = footer_top + st.sc(11);

    let det_w = st.sc(84);
    let det_rc = RECT { left: pad, top: by, right: pad + det_w, bottom: by + bh };
    let det_lbl = if st.show_details { "Details \u{25B4}" } else { "Details \u{25BE}" };
    st.buttons.push(BtnRect { action: BtnAction::ToggleDetails, rect: det_rc });

    let gap = st.sc(8);
    let mut rx = cw - pad;
    let right_defs: Vec<(BtnAction, &str, i32, u32, u32, u32)> = if snap.status == DownloadStatus::Completed {
        vec![
            (BtnAction::Close, "Close", st.sc(66), COL_BTN, COL_BTN_HOV, COL_TEXT_SUB),
            (BtnAction::OpenFolder, "Open Folder", st.sc(88), COL_BTN, COL_BTN_HOV, COL_TEXT),
            (BtnAction::OpenFile, "Open File", st.sc(78), COL_BLUE, COL_BLUE_HOV, COL_TEXT),
        ]
    } else if matches!(
        snap.status,
        DownloadStatus::Paused | DownloadStatus::Failed | DownloadStatus::ExpiredLink
    ) {
        vec![
            (BtnAction::Hide, "Hide", st.sc(62), COL_BTN, COL_BTN_HOV, COL_TEXT_SUB),
            (BtnAction::Cancel, "Cancel", st.sc(68), COL_BTN, COL_BTN_HOV, COL_RED),
            (BtnAction::Resume, "Resume", st.sc(74), COL_BLUE, COL_BLUE_HOV, COL_TEXT),
        ]
    } else {
        vec![
            (BtnAction::Hide, "Hide", st.sc(62), COL_BTN, COL_BTN_HOV, COL_TEXT_SUB),
            (BtnAction::Cancel, "Cancel", st.sc(68), COL_BTN, COL_BTN_HOV, COL_RED),
            (BtnAction::Pause, "Pause", st.sc(70), COL_AMBER, COL_AMBER_HOV, COL_BG),
        ]
    };

    // Draw Details button
    let det_hov = st.hovered == Some(0);
    fill_round_rect(mem_dc, &det_rc, bh, if det_hov { COL_BTN_DARK_HOV } else { COL_BTN_DARK }, Some(COL_BORDER));
    draw_text(mem_dc, det_lbl, det_rc, COL_TEXT_SUB, st.fonts.small, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

    // Draw right-aligned action buttons
    for (action, label, bw, bg, bg_hov, fg) in right_defs {
        let rc = RECT { left: rx - bw, top: by, right: rx, bottom: by + bh };
        let idx = st.buttons.len();
        st.buttons.push(BtnRect { action, rect: rc });
        let hov = st.hovered == Some(idx);
        fill_round_rect(mem_dc, &rc, bh, if hov { bg_hov } else { bg }, None);
        draw_text(mem_dc, label, rc, fg, st.fonts.small, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        rx -= bw + gap;
    }

    // Update title only if filename changed
    let want_title = format!("BarqBeam — {}", snap.filename);
    if st.last_title != want_title {
        let new_title = wide_null(&want_title);
        let _ = SetWindowTextW(hwnd, new_title.as_ptr());
        st.last_title = want_title;
    }

    BitBlt(hdc, 0, 0, cw, ch, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    DeleteObject(mem_bmp);
    DeleteDC(mem_dc);
    EndPaint(hwnd, &ps);
}

fn pt_in_rect(rc: &RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x <= rc.right && y >= rc.top && y <= rc.bottom
}

fn handle_button_click(hwnd: isize, st: &mut PopupWindowState, action: BtnAction) {
    let id = st.download_id;
    let app = st.app_handle.clone();
    match action {
        BtnAction::ToggleDetails => {
            st.show_details = !st.show_details;
            let seg_n = st.snapshot.lock().map(|s| s.segments.len()).unwrap_or(0);
            st.resize_for_details(hwnd, seg_n);
            unsafe { InvalidateRect(hwnd, std::ptr::null(), 0); }
        }
        BtnAction::Pause => {
            tauri::async_runtime::spawn(async move {
                let s = app.state::<AppState>();
                let _ = s.with_core_async(|c| async move { c.pause_download(id).await }).await;
            });
        }
        BtnAction::Resume => {
            tauri::async_runtime::spawn(async move {
                let s = app.state::<AppState>();
                let _ = s.with_core_async(|c| async move { c.resume_download(id).await }).await;
            });
        }
        BtnAction::Cancel => {
            tauri::async_runtime::spawn(async move {
                let s = app.state::<AppState>();
                let _ = s.with_core_async(|c| async move { c.cancel_download(id).await }).await;
            });
            unsafe { DestroyWindow(hwnd); }
        }
        BtnAction::Hide | BtnAction::Close => unsafe {
            DestroyWindow(hwnd);
        },
        BtnAction::OpenFile => {
            if let Ok(s) = st.snapshot.lock() {
                let path_w = wide_null(&s.full_path());
                let open_w = wide_null("open");
                unsafe {
                    ShellExecuteW(0, open_w.as_ptr(), path_w.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOW);
                }
            }
        }
        BtnAction::OpenFolder => {
            if let Ok(s) = st.snapshot.lock() {
                let open_w = wide_null("open");
                let exe_w = wide_null("explorer.exe");
                let arg_w = wide_null(&format!("/select,\"{}\"", s.full_path()));
                unsafe {
                    ShellExecuteW(0, open_w.as_ptr(), exe_w.as_ptr(), arg_w.as_ptr(), std::ptr::null(), SW_SHOW);
                }
            }
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PopupWindowState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint_popup(hwnd, st);
            0
        }
        WM_APP_UPDATE => {
            st.dirty.store(false, Ordering::Release);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_REFRESH_ID && st.dirty.swap(false, Ordering::AcqRel) {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            if !st.tracking_leave {
                let mut tme = TRACKMOUSEEVENT {
                    cb_size: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dw_flags: TME_LEAVE,
                    hwnd_track: hwnd,
                    dw_hover_time: 0,
                };
                TrackMouseEvent(&mut tme);
                st.tracking_leave = true;
            }
            let hit = st.buttons.iter().position(|b| pt_in_rect(&b.rect, x, y));
            let cursor_id = if hit.is_some() { IDC_HAND } else { IDC_ARROW };
            SetCursor(LoadCursorW(0, cursor_id as *const u16));
            if hit != st.hovered {
                st.hovered = hit;
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_MOUSELEAVE => {
            st.tracking_leave = false;
            if st.hovered.take().is_some() {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            if let Some(btn) = st.buttons.iter().find(|b| pt_in_rect(&b.rect, x, y)).cloned() {
                handle_button_click(hwnd, st, btn.action);
            }
            0
        }
        WM_MOUSEWHEEL => {
            if st.show_details && st.max_scroll > 0 {
                let delta = ((wparam >> 16) & 0xFFFF) as i16 as i32;
                let step = st.sc(ROW_H) * 2;
                if delta > 0 {
                    st.scroll_y = (st.scroll_y - step).max(0);
                } else {
                    st.scroll_y = (st.scroll_y + step).min(st.max_scroll);
                }
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_REFRESH_ID);
            st.closed.store(true, Ordering::Release);
            if let Ok(mut map) = active_popups().lock() {
                map.remove(&st.download_id);
            }
            st.fonts.destroy();
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = Box::from_raw(ptr);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
