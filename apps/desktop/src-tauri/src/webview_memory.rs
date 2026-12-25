#![cfg(windows)]
//! Adaptive Windows WebView2 memory management for the main window.
//! Shifts the WebView2 instance to `MemoryUsageTargetLevel::Low` and trims
//! the exact WebView2 descendant process tree working set when unfocused,
//! minimized, or idle, restoring `Normal` immediately on focus.

use std::collections::HashSet;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Manager, WebviewWindow};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2_19, ICoreWebView2_3, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
};
use webview2_com::TrySuspendCompletedHandler;
use windows_core::Interface;

static IDLE_GEN: AtomicU64 = AtomicU64::new(0);
static IS_LOW_MEM: AtomicBool = AtomicBool::new(false);
static IS_SUSPENDED: AtomicBool = AtomicBool::new(false);
static WEBVIEW_BROWSER_PID: AtomicU32 = AtomicU32::new(0);

pub fn is_main_suspended() -> bool {
    IS_SUSPENDED.load(Ordering::SeqCst)
}

const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const PROCESS_SET_QUOTA: u32 = 0x0100;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const INVALID_HANDLE_VALUE: isize = -1;

#[repr(C)]
struct PROCESSENTRY32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_pri_class_base: i32,
    dw_flags: u32,
    sz_exe_file: [u16; 260],
}

#[repr(C)]
struct LASTINPUTINFO {
    cb_size: u32,
    dw_time: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> isize;
    fn SetProcessWorkingSetSize(
        h_process: isize,
        dw_minimum_working_set_size: usize,
        dw_maximum_working_set_size: usize,
    ) -> i32;
    fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> isize;
    fn Process32FirstW(h_snapshot: isize, lppe: *mut PROCESSENTRY32W) -> i32;
    fn Process32NextW(h_snapshot: isize, lppe: *mut PROCESSENTRY32W) -> i32;
    fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> isize;
    fn CloseHandle(h_object: isize) -> i32;
    fn GetTickCount() -> u32;
}

#[link(name = "user32")]
extern "system" {
    fn GetLastInputInfo(plii: *mut LASTINPUTINFO) -> i32;
}

fn last_input_idle_ms() -> u32 {
    let mut info = LASTINPUTINFO {
        cb_size: size_of::<LASTINPUTINFO>() as u32,
        dw_time: 0,
    };
    unsafe {
        if GetLastInputInfo(&mut info) != 0 {
            GetTickCount().wrapping_sub(info.dw_time)
        } else {
            0
        }
    }
}

fn apply_memory_target_level(window: &WebviewWindow, low: bool) {
    let level = if low {
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
    } else {
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
    };

    let _ = window.with_webview(move |wv| {
        let controller = wv.controller();
        let Ok(core_wv) = (unsafe { controller.CoreWebView2() }) else {
            return;
        };

        let mut pid: u32 = 0;
        if unsafe { core_wv.BrowserProcessId(&mut pid) }.is_ok() && pid != 0 {
            WEBVIEW_BROWSER_PID.store(pid, Ordering::Relaxed);
        }

        if let Ok(wv19) = core_wv.cast::<ICoreWebView2_19>() {
            let _ = unsafe { wv19.SetMemoryUsageTargetLevel(level) };
        }
    });
}

fn suspend_main_window(window: &WebviewWindow) {
    IS_SUSPENDED.store(true, Ordering::SeqCst);
    IS_LOW_MEM.store(true, Ordering::SeqCst);

    let _ = window.with_webview(move |wv| {
        let controller = wv.controller();
        // WebView2 requires the controller to be hidden before TrySuspend can succeed.
        let _ = unsafe { controller.SetIsVisible(false) };

        let Ok(core_wv) = (unsafe { controller.CoreWebView2() }) else {
            return;
        };

        let mut pid: u32 = 0;
        if unsafe { core_wv.BrowserProcessId(&mut pid) }.is_ok() && pid != 0 {
            WEBVIEW_BROWSER_PID.store(pid, Ordering::Relaxed);
        }

        if let Ok(wv19) = core_wv.cast::<ICoreWebView2_19>() {
            let _ = unsafe {
                wv19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW)
            };
        }

        if let Ok(wv3) = core_wv.cast::<ICoreWebView2_3>() {
            let handler = TrySuspendCompletedHandler::create(Box::new(move |err, is_successful| {
                if err.is_ok() && is_successful && IS_SUSPENDED.load(Ordering::SeqCst) {
                    trim_webview_tree_working_set();
                }
                Ok(())
            }));
            let _ = unsafe { wv3.TrySuspend(&handler) };
        }
    });
}

/// Resumes `"main"` from WebView2 suspension cleanly with zero page reload.
pub fn on_main_restored(app: &AppHandle) {
    if !IS_SUSPENDED.swap(false, Ordering::SeqCst) {
        return;
    }
    IDLE_GEN.fetch_add(1, Ordering::SeqCst);
    IS_LOW_MEM.store(false, Ordering::SeqCst);

    if let Some(win) = app.get_webview_window("main") {
        let _ = win.with_webview(move |wv| {
            let controller = wv.controller();
            if let Ok(core_wv) = unsafe { controller.CoreWebView2() } {
                if let Ok(wv3) = core_wv.cast::<ICoreWebView2_3>() {
                    let _ = unsafe { wv3.Resume() };
                }
                if let Ok(wv19) = core_wv.cast::<ICoreWebView2_19>() {
                    let _ = unsafe {
                        wv19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL)
                    };
                }
            }
            let _ = unsafe { controller.SetIsVisible(true) };
        });
    }
}

fn trim_webview_tree_working_set() {
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }

    let browser_pid = WEBVIEW_BROWSER_PID.load(Ordering::Relaxed);
    if browser_pid == 0 {
        return;
    }

    let mut pairs: Vec<(u32, u32)> = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap != INVALID_HANDLE_VALUE && snap != 0 {
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dw_size = size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    pairs.push((entry.th32_process_id, entry.th32_parent_process_id));
                    entry.dw_size = size_of::<PROCESSENTRY32W>() as u32;
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
    }

    let mut tree_pids = HashSet::new();
    tree_pids.insert(browser_pid);
    loop {
        let mut added = false;
        for &(pid, ppid) in &pairs {
            if pid != 0 && tree_pids.contains(&ppid) && tree_pids.insert(pid) {
                added = true;
            }
        }
        if !added {
            break;
        }
    }

    let self_pid = std::process::id();
    for pid in tree_pids {
        if pid == self_pid {
            continue;
        }
        unsafe {
            let handle = OpenProcess(
                PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            );
            if handle != 0 {
                let _ = SetProcessWorkingSetSize(handle, usize::MAX, usize::MAX);
                let _ = CloseHandle(handle);
            }
        }
    }
}

fn apply_memory_target_level_unfocused(app: &AppHandle) {
    for (label, win) in app.webview_windows() {
        if label == "main" {
            if win.is_minimized().unwrap_or(false) {
                if !IS_SUSPENDED.load(Ordering::SeqCst) {
                    suspend_main_window(&win);
                }
                continue;
            }
            if IS_SUSPENDED.load(Ordering::SeqCst) {
                continue;
            }
        }
        if !win.is_focused().unwrap_or(false) {
            apply_memory_target_level(&win, true);
        }
    }
}

fn schedule_idle_reduction(app: AppHandle, gen: u64, initial_delay: Duration) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(initial_delay).await;
        if IDLE_GEN.load(Ordering::SeqCst) != gen || app.webview_windows().is_empty() {
            return;
        }

        // Shift every unfocused window (including "main" even if a small popup has focus)
        // to Low memory mode, leaving the currently focused window in Normal mode.
        IS_LOW_MEM.store(true, Ordering::SeqCst);
        apply_memory_target_level_unfocused(&app);

        tokio::time::sleep(Duration::from_millis(1000)).await;
        if IDLE_GEN.load(Ordering::SeqCst) != gen || app.webview_windows().is_empty() {
            return;
        }
        trim_webview_tree_working_set();

        tokio::time::sleep(Duration::from_secs(8)).await;
        if IDLE_GEN.load(Ordering::SeqCst) != gen || app.webview_windows().is_empty() {
            return;
        }
        trim_webview_tree_working_set();
    });
}

/// Captures the WebView2 browser PID after startup and performs a gentle one-shot
/// working-set trim once the startup window settles.
pub fn on_main_created(app: &AppHandle) {
    let app_clone = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let Some(win) = app_clone.get_webview_window("main") else {
            return;
        };
        apply_memory_target_level(&win, false);

        let settle_gen = IDLE_GEN.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(4000)).await;
        if IDLE_GEN.load(Ordering::SeqCst) != settle_gen {
            return;
        }
        let Some(win) = app_clone.get_webview_window("main") else {
            return;
        };
        let unfocused = !win.is_focused().unwrap_or(true);
        if unfocused || last_input_idle_ms() >= 5_000 {
            trim_webview_tree_working_set();
        }
    });
}

/// Restores a focused window to `Normal`. Focusing a popup does NOT cancel `"main"`'s
/// pending idle trim, so `"main"` still drops down independently as soon as it loses focus.
pub fn on_window_focused(app: &AppHandle, label: &str, focused: bool) {
    if focused {
        if label == "main" {
            on_main_restored(app);
            IDLE_GEN.fetch_add(1, Ordering::SeqCst);
            IS_LOW_MEM.store(false, Ordering::SeqCst);
        }
        if let Some(win) = app.get_webview_window(label) {
            apply_memory_target_level(&win, false);
        }
    } else {
        let gen = IDLE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
        schedule_idle_reduction(app.clone(), gen, Duration::from_millis(1500));
    }
}

/// Switches `"main"` between `Normal` (on focus) and debounced `Low` + working-set trim
/// (on unfocus). Kept for existing callers.
#[allow(dead_code)]
pub fn on_main_focused(app: &AppHandle, focused: bool) {
    on_window_focused(app, "main", focused);
}

/// Aggressively suspends and drops memory usage shortly after minimizing to taskbar.
pub fn on_main_minimized(app: &AppHandle) {
    let gen = IDLE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    schedule_idle_reduction(app.clone(), gen, Duration::from_millis(500));
}

/// Resets cached WebView2 memory controller state once `"main"` is destroyed.
pub fn on_main_destroyed() {
    IDLE_GEN.fetch_add(1, Ordering::SeqCst);
    IS_LOW_MEM.store(false, Ordering::SeqCst);
    IS_SUSPENDED.store(false, Ordering::SeqCst);
    WEBVIEW_BROWSER_PID.store(0, Ordering::Relaxed);
}
