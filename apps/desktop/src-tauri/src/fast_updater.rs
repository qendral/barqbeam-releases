//! Fast multi-segment in-app updater.
//!
//! Reads the trusted endpoint and public key directly from Tauri's bundled config,
//! downloads the installer across parallel HTTP Range connections, verifies the
//! minisign signature, launches the installer passively, and exits BarqBeam cleanly.

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use futures_util::StreamExt;
use minisign_verify::{PublicKey, Signature};
use reqwest::header::{RANGE, USER_AGENT};
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashMap;
use std::io::SeekFrom;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use tokio::fs::OpenOptions;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::Mutex;
use tokio::task::JoinSet;

use crate::state::AppState;

const PARALLEL_SEGMENTS: usize = 8;
const MIN_RANGE_SIZE: u64 = 512 * 1024;

#[derive(Debug, Deserialize)]
struct UpdateManifest {
    version: String,
    platforms: HashMap<String, PlatformAsset>,
}

#[derive(Debug, Deserialize)]
struct PlatformAsset {
    url: String,
    signature: String,
}

#[derive(Clone, serde::Serialize)]
struct UpdateDownloadProgress {
    downloaded: u64,
    total: u64,
    percent: u8,
}

fn current_platform_key() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "windows-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "darwin-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "darwin-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x86_64"
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
    )))]
    {
        "unknown"
    }
}

fn read_updater_config(app: &AppHandle) -> Result<(String, String), String> {
    let updater_cfg = app
        .config()
        .plugins
        .0
        .get("updater")
        .ok_or_else(|| "Updater plugin config is missing".to_string())?;

    let endpoint = updater_cfg
        .get("endpoints")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Updater endpoint is missing".to_string())?
        .to_string();

    let pubkey = updater_cfg
        .get("pubkey")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Updater public key is missing".to_string())?
        .to_string();

    Ok((endpoint, pubkey))
}

fn verify_minisign(data: &[u8], sig_b64: &str, pubkey_b64: &str) -> Result<(), String> {
    let pk_bytes = BASE64
        .decode(pubkey_b64.trim())
        .map_err(|e| format!("Invalid updater public key encoding: {}", e))?;
    let pk_str = String::from_utf8(pk_bytes)
        .map_err(|e| format!("Invalid updater public key UTF-8: {}", e))?;
    let public_key = PublicKey::decode(&pk_str)
        .map_err(|e| format!("Invalid updater public key: {}", e))?;

    let sig_bytes = BASE64
        .decode(sig_b64.trim())
        .map_err(|e| format!("Invalid update signature encoding: {}", e))?;
    let sig_str = String::from_utf8(sig_bytes)
        .map_err(|e| format!("Invalid update signature UTF-8: {}", e))?;
    let signature = Signature::decode(&sig_str)
        .map_err(|e| format!("Invalid update signature: {}", e))?;

    public_key
        .verify(data, &signature, false)
        .map_err(|e| format!("Update signature verification failed: {}", e))
}

async fn probe_asset(client: &Client, url: &str) -> Result<(u64, bool), String> {
    let resp = client
        .get(url)
        .header(RANGE, "bytes=0-0")
        .header(USER_AGENT, "BarqBeam-Updater")
        .send()
        .await
        .map_err(|e| format!("Failed to reach update server: {}", e))?;

    if !resp.status().is_success() && resp.status().as_u16() != 206 {
        return Err(format!("Update server returned HTTP {}", resp.status()));
    }

    if resp.status().as_u16() == 206 {
        if let Some(cr) = resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
        {
            if let Some(total_str) = cr.rsplit('/').next() {
                if let Ok(total) = total_str.trim().parse::<u64>() {
                    return Ok((total, true));
                }
            }
        }
    }

    let total = resp.content_length().unwrap_or(0);
    Ok((total, false))
}

fn emit_progress(app: &AppHandle, downloaded: u64, total: u64) {
    let percent = if total > 0 {
        ((downloaded as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as u8
    } else {
        0
    };
    let _ = app.emit(
        "update-download-progress",
        UpdateDownloadProgress {
            downloaded,
            total,
            percent,
        },
    );
}

#[tauri::command]
pub async fn fast_install_update(app_handle: AppHandle) -> Result<(), String> {
    let (endpoint, pubkey_b64) = read_updater_config(&app_handle)?;

    let client = Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {}", e))?;

    let manifest: UpdateManifest = client
        .get(&endpoint)
        .header(USER_AGENT, "BarqBeam-Updater")
        .send()
        .await
        .map_err(|e| format!("Failed to fetch update manifest: {}", e))?
        .error_for_status()
        .map_err(|e| format!("Update manifest request failed: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Invalid update manifest JSON: {}", e))?;

    let platform_key = current_platform_key();
    let asset = manifest
        .platforms
        .get(platform_key)
        .ok_or_else(|| format!("No update asset available for platform {}", platform_key))?;

    let (total_size, supports_range) = probe_asset(&client, &asset.url).await?;
    let temp_path: PathBuf = std::env::temp_dir().join(format!(
        "BarqBeam_{}_update.exe",
        manifest.version.replace(|c: char| !c.is_ascii_alphanumeric() && c != '.', "_")
    ));

    let _ = tokio::fs::remove_file(&temp_path).await;
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&temp_path)
        .await
        .map_err(|e| format!("Failed to create temp installer file: {}", e))?;

    if total_size > 0 {
        file.set_len(total_size)
            .await
            .map_err(|e| format!("Failed to preallocate temp installer file: {}", e))?;
    }
    drop(file);

    let downloaded = Arc::new(AtomicU64::new(0));
    let last_emit = Arc::new(Mutex::new(Instant::now()));

    let download_result: Result<(), String> = async {
        if supports_range && total_size >= MIN_RANGE_SIZE {
            let chunk_size = (total_size + PARALLEL_SEGMENTS as u64 - 1) / PARALLEL_SEGMENTS as u64;
            let mut set = JoinSet::new();

            for i in 0..PARALLEL_SEGMENTS {
                let start = i as u64 * chunk_size;
                if start >= total_size {
                    break;
                }
                let end = ((i as u64 + 1) * chunk_size - 1).min(total_size - 1);
                let client_c = client.clone();
                let url_c = asset.url.clone();
                let path_c = temp_path.clone();
                let dl_c = downloaded.clone();
                let app_c = app_handle.clone();
                let last_c = last_emit.clone();

                set.spawn(async move {
                    let resp = client_c
                        .get(&url_c)
                        .header(RANGE, format!("bytes={}-{}", start, end))
                        .header(USER_AGENT, "BarqBeam-Updater")
                        .send()
                        .await
                        .map_err(|e| format!("Segment {} failed: {}", i, e))?;

                    if resp.status().as_u16() != 206 && resp.status().as_u16() != 200 {
                        return Err(format!("Segment {} HTTP {}", i, resp.status()));
                    }

                    let mut out = OpenOptions::new()
                        .write(true)
                        .open(&path_c)
                        .await
                        .map_err(|e| format!("Failed to open temp file for segment {}: {}", i, e))?;
                    out.seek(SeekFrom::Start(start))
                        .await
                        .map_err(|e| format!("Seek failed for segment {}: {}", i, e))?;

                    let mut stream = resp.bytes_stream();
                    while let Some(item) = stream.next().await {
                        let bytes = item.map_err(|e| format!("Stream error in segment {}: {}", i, e))?;
                        out.write_all(&bytes)
                            .await
                            .map_err(|e| format!("Write failed in segment {}: {}", i, e))?;
                        let cur = dl_c.fetch_add(bytes.len() as u64, Ordering::Relaxed) + bytes.len() as u64;
                        if let Ok(mut ts) = last_c.try_lock() {
                            if ts.elapsed() >= Duration::from_millis(80) || cur >= total_size {
                                *ts = Instant::now();
                                emit_progress(&app_c, cur, total_size);
                            }
                        }
                    }
                    out.flush()
                        .await
                        .map_err(|e| format!("Flush failed in segment {}: {}", i, e))?;
                    Ok::<(), String>(())
                });
            }

            while let Some(res) = set.join_next().await {
                res.map_err(|e| format!("Update worker panicked: {}", e))??;
            }
        } else {
            let resp = client
                .get(&asset.url)
                .header(USER_AGENT, "BarqBeam-Updater")
                .send()
                .await
                .map_err(|e| format!("Update download failed: {}", e))?
                .error_for_status()
                .map_err(|e| format!("Update download HTTP error: {}", e))?;

            let mut out = OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&temp_path)
                .await
                .map_err(|e| format!("Failed to open temp installer: {}", e))?;

            let mut stream = resp.bytes_stream();
            while let Some(item) = stream.next().await {
                let bytes = item.map_err(|e| format!("Stream error: {}", e))?;
                out.write_all(&bytes)
                    .await
                    .map_err(|e| format!("Write failed: {}", e))?;
                let cur = downloaded.fetch_add(bytes.len() as u64, Ordering::Relaxed) + bytes.len() as u64;
                if let Ok(mut ts) = last_emit.try_lock() {
                    if ts.elapsed() >= Duration::from_millis(80) {
                        *ts = Instant::now();
                        emit_progress(&app_handle, cur, total_size);
                    }
                }
            }
            out.flush()
                .await
                .map_err(|e| format!("Flush failed: {}", e))?;
        }
        Ok(())
    }
    .await;

    if let Err(err) = download_result {
        let _ = tokio::fs::remove_file(&temp_path).await;
        return Err(err);
    }

    emit_progress(&app_handle, total_size, total_size);

    let installer_bytes = tokio::fs::read(&temp_path)
        .await
        .map_err(|e| format!("Failed to read downloaded installer: {}", e))?;

    if let Err(err) = verify_minisign(&installer_bytes, &asset.signature, &pubkey_b64) {
        let _ = tokio::fs::remove_file(&temp_path).await;
        return Err(err);
    }
    drop(installer_bytes);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let current_exe = std::env::current_exe().ok();
        let inst_esc = temp_path.to_string_lossy().replace('\'', "''");
        let launched = if let Some(exe_path) = current_exe {
            let exe_esc = exe_path.to_string_lossy().replace('\'', "''");
            let ps_script = format!(
                "$i=0; while ($i -lt 20 -and (Get-Process -Name 'BarqBeam' -ErrorAction SilentlyContinue)) {{ Start-Sleep -Milliseconds 250; $i++ }}; \
                 Start-Process -FilePath '{inst}' -ArgumentList '/P' -Wait; \
                 Remove-Item -LiteralPath '{inst}' -Force -ErrorAction SilentlyContinue; \
                 Start-Sleep -Milliseconds 400; \
                 if (-not (Get-Process -Name 'BarqBeam' -ErrorAction SilentlyContinue)) {{ \
                     if (Test-Path -LiteralPath '{exe}') {{ Start-Process -FilePath '{exe}' }} \
                 }}",
                inst = inst_esc,
                exe = exe_esc
            );
            std::process::Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-WindowStyle",
                    "Hidden",
                    "-Command",
                    &ps_script,
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .is_ok()
        } else {
            false
        };

        if !launched {
            std::process::Command::new(&temp_path)
                .args(["/P", "/R"])
                .spawn()
                .map_err(|e| format!("Failed to launch installer: {}", e))?;
        }
    }

    if let Some(state) = app_handle.try_state::<AppState>() {
        state.window_manager.set_quitting(true);
    }
    app_handle.exit(0);
    Ok(())
}
