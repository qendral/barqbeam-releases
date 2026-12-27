//! Native Messaging Auto-Wake Host & Windows Registry Registration
//!
//! Invoked directly by Chrome/Edge/Brave/Firefox when `--native-host` or
//! `chrome-extension://` / `extension://` argument is passed BEFORE starting Tauri GUI.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const NATIVE_HOST_NAME: &str = "com.barqbeam.host";

/// Win32 named mutex guard ensuring only one BarqBeam background/GUI instance initializes
/// a system tray icon and browser server on this user session at any time.
pub struct SingleInstanceGuard {
    #[cfg(windows)]
    handle: isize,
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if self.handle != 0 {
            #[link(name = "kernel32")]
            extern "system" {
                fn CloseHandle(hObject: isize) -> i32;
            }
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// Attempt to claim the per-session BarqBeam single-instance mutex BEFORE creating any tray icon.
/// Returns `None` if another BarqBeam instance is already starting or running.
pub fn acquire_single_instance_lock() -> Option<SingleInstanceGuard> {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn CreateMutexW(
                lpMutexAttributes: *const std::ffi::c_void,
                bInitialOwner: i32,
                lpName: *const u16,
            ) -> isize;
            fn GetLastError() -> u32;
            fn CloseHandle(hObject: isize) -> i32;
        }
        const ERROR_ALREADY_EXISTS: u32 = 183;
        let name: Vec<u16> = "Local\\BarqBeam_SingleInstance_7899\0".encode_utf16().collect();
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if handle == 0 {
                return Some(SingleInstanceGuard { handle: 0 });
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                return None;
            }
            Some(SingleInstanceGuard { handle })
        }
    }
    #[cfg(not(windows))]
    {
        Some(SingleInstanceGuard {})
    }
}

/// Returns true if the process was launched by a browser as a Native Messaging host.
pub fn is_native_messaging_invocation() -> bool {
    std::env::args().any(|arg| {
        arg == "--native-host"
            || arg.starts_with("chrome-extension://")
            || arg.starts_with("extension://")
    })
}

fn read_native_message() -> Option<serde_json::Value> {
    let mut stdin = std::io::stdin().lock();
    let mut len_buf = [0u8; 4];
    stdin.read_exact(&mut len_buf).ok()?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > 1_048_576 {
        return None;
    }
    let mut payload = vec![0u8; len];
    stdin.read_exact(&mut payload).ok()?;
    serde_json::from_slice(&payload).ok()
}

fn write_native_message(val: &serde_json::Value) {
    let Ok(bytes) = serde_json::to_vec(val) else {
        return;
    };
    let len = (bytes.len() as u32).to_le_bytes();
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(&len);
    let _ = stdout.write_all(&bytes);
    let _ = stdout.flush();
}

fn is_server_alive(port: u16) -> bool {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok()
}

fn spawn_background_barqbeam() -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--minimized");
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::null());
    cmd.stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
    cmd.spawn()?;
    Ok(())
}

/// Load or atomically generate the per-user pairing token stored in `<manifest_dir>/bridge.token`.
pub fn load_or_create_bridge_token() -> String {
    let dir = manifest_dir().unwrap_or_else(|_| std::env::temp_dir().join("BarqBeam"));
    let _ = std::fs::create_dir_all(&dir);
    let token_path = dir.join("bridge.token");

    if let Ok(raw) = std::fs::read_to_string(&token_path) {
        let trimmed = raw.trim();
        if trimmed.len() >= 32 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            return trimmed.to_string();
        }
    }

    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let tmp = dir.join("bridge.token.tmp");
    if std::fs::write(&tmp, &token).is_ok() {
        let _ = std::fs::rename(&tmp, &token_path);
    } else {
        let _ = std::fs::write(&token_path, &token);
    }
    token
}

/// Blocking entrypoint executed when BarqBeam is launched via Chrome Native Messaging.
pub fn run_native_host_and_exit() -> ! {
    let req = read_native_message().unwrap_or_else(|| serde_json::json!({ "action": "wake" }));
    let action = req
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("wake");
    let port = req
        .get("port")
        .and_then(|v| v.as_u64())
        .and_then(|p| u16::try_from(p).ok())
        .unwrap_or(7899);
    let token = load_or_create_bridge_token();

    if action == "get_token" {
        write_native_message(&serde_json::json!({
            "ok": true,
            "token": token,
            "port": port,
        }));
        std::process::exit(0);
    }

    if is_server_alive(port) {
        write_native_message(&serde_json::json!({
            "ok": true,
            "awake": true,
            "already_running": true,
            "port": port,
            "token": token,
        }));
        std::process::exit(0);
    }

    if let Err(e) = spawn_background_barqbeam() {
        write_native_message(&serde_json::json!({
            "ok": false,
            "awake": false,
            "error": format!("Failed to spawn BarqBeam: {}", e),
        }));
        std::process::exit(1);
    }

    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        if is_server_alive(port) {
            write_native_message(&serde_json::json!({
                "ok": true,
                "awake": true,
                "already_running": false,
                "port": port,
                "token": token,
            }));
            std::process::exit(0);
        }
        std::thread::sleep(Duration::from_millis(80));
    }

    write_native_message(&serde_json::json!({
        "ok": false,
        "awake": false,
        "error": "Timed out waiting for BarqBeam local server",
    }));
    std::process::exit(0);
}

fn manifest_dir() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            return Ok(PathBuf::from(local).join("BarqBeam"));
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            return Ok(PathBuf::from(xdg).join("barqbeam"));
        }
        if let Ok(home) = std::env::var("HOME") {
            return Ok(PathBuf::from(home).join(".local").join("share").join("barqbeam"));
        }
    }
    Err("Unable to determine local app data directory".to_string())
}

/// Write `com.barqbeam.host.json` and register it for Chromium/Edge/Brave on Windows
/// so the browser extension can wake BarqBeam automatically when closed.
pub fn register_native_host(extension_ids: &[String]) -> Result<PathBuf, String> {
    let dir = manifest_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("Failed creating {}: {}", dir.display(), e))?;

    let manifest_path = dir.join(format!("{}.json", NATIVE_HOST_NAME));
    let exe_path = std::env::current_exe().map_err(|e| format!("current_exe error: {}", e))?;

    // Merge previously stored allowed_origins so multiple Chromium profiles/browsers keep working.
    let mut origins: Vec<String> = Vec::new();
    if let Ok(existing) = std::fs::read_to_string(&manifest_path) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&existing) {
            if let Some(arr) = val.get("allowed_origins").and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        if !origins.contains(&s.to_string()) {
                            origins.push(s.to_string());
                        }
                    }
                }
            }
        }
    }

    for raw_id in extension_ids {
        let clean = raw_id.trim();
        if clean.is_empty() {
            continue;
        }
        let origin = if clean.starts_with("chrome-extension://") {
            if clean.ends_with('/') {
                clean.to_string()
            } else {
                format!("{}/", clean)
            }
        } else {
            format!("chrome-extension://{}/", clean)
        };
        if !origins.contains(&origin) {
            origins.push(origin);
        }
    }

    if origins.is_empty() {
        // Fallback placeholder until extension calls /api/native-host/register with its runtime ID
        origins.push("chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/".to_string());
    }

    let manifest = serde_json::json!({
        "name": NATIVE_HOST_NAME,
        "description": "BarqBeam Native Auto-Wake Host",
        "path": exe_path.to_string_lossy(),
        "type": "stdio",
        "allowed_origins": origins,
    });

    let serialized =
        serde_json::to_string_pretty(&manifest).map_err(|e| format!("JSON serialize failed: {}", e))?;
    std::fs::write(&manifest_path, serialized)
        .map_err(|e| format!("Failed writing native host manifest: {}", e))?;

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let path_str = manifest_path.to_string_lossy().to_string();
        let reg_keys = [
            format!("HKCU\\Software\\Google\\Chrome\\NativeMessagingHosts\\{}", NATIVE_HOST_NAME),
            format!("HKCU\\Software\\Microsoft\\Edge\\NativeMessagingHosts\\{}", NATIVE_HOST_NAME),
            format!("HKCU\\Software\\BraveSoftware\\Brave-Browser\\NativeMessagingHosts\\{}", NATIVE_HOST_NAME),
        ];
        for key in reg_keys {
            let _ = std::process::Command::new("reg.exe")
                .args(["add", &key, "/ve", "/t", "REG_SZ", "/d", &path_str, "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
    }

    Ok(manifest_path)
}

/// If another BarqBeam instance is already listening on `127.0.0.1:port`,
/// optionally ask it to restore/focus its main window and signal the caller to exit cleanly.
pub fn try_handoff_to_existing_instance(port: u16, silent_background: bool) -> bool {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(200)) else {
        return false;
    };
    if !silent_background {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
        let token = load_or_create_bridge_token();
        let req = format!(
            "POST /api/focus HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-BarqBeam-Token: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            port, token
        );
        let _ = stream.write_all(req.as_bytes());
        let _ = stream.flush();
        let mut buf = [0u8; 64];
        let _ = stream.read(&mut buf);
    }
    true
}

/// Synchronize Windows startup Registry entry (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run\BarqBeam`)
/// so BarqBeam starts silently into the system tray (`--tray`) on user sign-in when enabled.
pub fn sync_windows_autostart(enabled: bool) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let key = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
        // Always clear any legacy VoltGet Run entry so Windows does not invoke the old binary.
        let _ = std::process::Command::new("reg.exe")
            .args(["delete", key, "/v", "VoltGet", "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();

        if enabled {
            if let Ok(exe_path) = std::env::current_exe() {
                let cmd_val = format!("\"{}\" --tray", exe_path.to_string_lossy());
                let _ = std::process::Command::new("reg.exe")
                    .args(["add", key, "/v", "BarqBeam", "/t", "REG_SZ", "/d", &cmd_val, "/f"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .status();
            }
        } else {
            let _ = std::process::Command::new("reg.exe")
                .args(["delete", key, "/v", "BarqBeam", "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
    }
}
