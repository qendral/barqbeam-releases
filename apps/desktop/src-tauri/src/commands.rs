//! Tauri commands for the desktop application

use crate::state::AppState;
use barqbeam_types::{Download, LinkInfo, Queue, QueueOptions, Settings, SiteCredential};
use std::path::PathBuf;
use tauri::{Manager, State};
use uuid::Uuid;

// ============================================================================
// Download Commands
// ============================================================================

/// Optional pre-probed info from batch import
#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub struct ProbedInfo {
    pub filename: Option<String>,
    pub size: Option<u64>,
    pub final_url: Option<String>,
}

/// Detect if a URL points to an HLS/DASH manifest.
fn is_streaming_url(url: &str) -> Option<&'static str> {
    // Check path component (ignore query params) for manifest extensions
    let path = url.split('?').next().unwrap_or(url).to_lowercase();
    if path.ends_with(".m3u8") || path.contains(".m3u8/") {
        Some("hls")
    } else if path.ends_with(".mpd") || path.contains(".mpd/") {
        Some("dash")
    } else {
        None
    }
}

/// Open the IDM-style progress window only when running headless without an intake popup handling progress itself.
fn maybe_open_floating_progress(
    app_handle: &tauri::AppHandle,
    auto_start: bool,
    suppress_progress_popup: Option<bool>,
    dl: &Download,
) {
    if auto_start
        && !suppress_progress_popup.unwrap_or(false)
        && !crate::window_manager::WindowManager::is_main_open(app_handle)
    {
        crate::browser_server::open_floating_progress_window(app_handle, dl.id, &dl.filename);
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn add_download(
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
    url: String,
    destination: String,
    queue_id: String,
    category_id: Option<String>,
    probed_info: Option<ProbedInfo>,
    start_later: Option<bool>,
    cookies: Option<String>,
    headers: Option<std::collections::HashMap<String, String>>,
    page_url: Option<String>,
    suppress_progress_popup: Option<bool>,
) -> Result<Download, String> {
    tracing::info!("[add_download] URL={} start_later={:?}", &url, start_later);
    if barqbeam_core::torrent::is_torrent_download_url(&url) {
        let queue_uuid = Uuid::parse_str(&queue_id).map_err(|e| e.to_string())?;
        let category_uuid = category_id
            .map(|s| Uuid::parse_str(&s))
            .transpose()
            .map_err(|e| e.to_string())?;
        let dest_path = PathBuf::from(destination);
        let auto_start = !start_later.unwrap_or(false);
        let filename_hint = probed_info.as_ref().and_then(|p| p.filename.clone());
        let size_hint = probed_info.as_ref().and_then(|p| p.size);
        let dl = state
            .with_core_async(|core| async move {
                core.add_torrent_download(
                    Some(&url),
                    None,
                    dest_path,
                    queue_uuid,
                    category_uuid,
                    filename_hint,
                    size_hint,
                    None,
                    auto_start,
                )
                .await
            })
            .await?;
        maybe_open_floating_progress(&app_handle, auto_start, suppress_progress_popup, &dl);
        return Ok(dl);
    }
    // Auto-detect HLS/DASH streaming URLs and route to the Pure-Rust media pipeline.
    if let Some(proto_str) = is_streaming_url(&url) {
        let filename = probed_info.as_ref().and_then(|p| p.filename.clone());
        let auto_start = !start_later.unwrap_or(false);
        let dest_path = if destination.trim().is_empty() {
            None
        } else {
            Some(PathBuf::from(destination))
        };
        let protocol = if proto_str == "dash" {
            barqbeam_types::MediaProtocol::Dash
        } else {
            barqbeam_types::MediaProtocol::Hls
        };
        let dl = state
            .with_core_async(|core| async move {
                core.download_media_stream(
                    &url,
                    protocol,
                    None,
                    None,
                    filename,
                    None,
                    cookies.clone(),
                    page_url.clone(),
                    headers.clone(),
                    dest_path,
                    auto_start,
                )
                .await
            })
            .await?;
        maybe_open_floating_progress(&app_handle, auto_start, suppress_progress_popup, &dl);
        return Ok(dl);
    }

    let mut url = url;
    let mut cookies = cookies;
    let mut page_url = page_url;
    let mut probed_info = probed_info;

    // Auto-resolve supported file hoster pages (MediaFire / Pixeldrain / GoFile).
    if barqbeam_core::media::hosters::is_mediafire_url(&url)
        || barqbeam_core::media::hosters::extract_pixeldrain_id(&url).is_some()
        || barqbeam_core::media::hosters::extract_gofile_id(&url).is_some()
    {
        let orig_url = url.clone();
        if let Ok(Some(resolved)) = state
            .with_core_async(|core| async move { core.resolve_hoster_file(&orig_url).await })
            .await
        {
            url = resolved.direct_url;
            if cookies.is_none() {
                cookies = resolved.cookies;
            }
            if page_url.is_none() {
                page_url = resolved.referrer;
            }
            if let Some(fname) = resolved.filename {
                let entry = probed_info.get_or_insert(ProbedInfo {
                    filename: None,
                    size: None,
                    final_url: None,
                });
                if entry.filename.is_none() {
                    entry.filename = Some(fname);
                }
            }
        }
    }

    let queue_uuid = Uuid::parse_str(&queue_id).map_err(|e| e.to_string())?;
    let category_uuid = category_id.map(|s| Uuid::parse_str(&s)).transpose().map_err(|e| e.to_string())?;
    let dest_path = PathBuf::from(destination);
    let auto_start = !start_later.unwrap_or(false);

    let dl = state
        .with_core_async(|core| async move { 
            let mut download = core
                .add_download_with_options(
                    &url,
                    dest_path,
                    queue_uuid,
                    category_uuid,
                    cookies.clone(),
                    headers.clone(),
                    page_url.clone(),
                    auto_start,
                )
                .await?;

            // Apply probed info if provided (filename, size from dialog probe)
            if let Some(info) = probed_info {
                let mut updated = false;
                // The dialog's filename is user-editable, so sanitize it, and run it
                // through the collision check — assigning it straight through let two
                // downloads point at the same file on disk.
                if let Some(filename) = info
                    .filename
                    .as_deref()
                    .and_then(barqbeam_core::filename::sanitize_filename)
                {
                    let filename = core
                        .unique_filename(&download.destination, &filename, Some(download.id))
                        .await;
                    if filename != download.filename {
                        download.filename = filename;
                        updated = true;
                    }
                }
                if let Some(size) = info.size {
                    download.size = Some(size);
                    updated = true;
                }
                if let Some(final_url) = info.final_url {
                    download.final_url = Some(final_url);
                    updated = true;
                }
                if updated {
                    core.download_manager.db().upsert_download(&download).await?;
                    // Emit update event so UI reflects the probed filename/size
                    core.emit(barqbeam_types::CoreEvent::DownloadUpdated {
                        download: download.clone(),
                    });
                }
            }
            
            Ok(download)
        })
        .await?;
    maybe_open_floating_progress(&app_handle, auto_start, suppress_progress_popup, &dl);
    Ok(dl)
}

/// Request for batch adding downloads
#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct BatchDownloadRequest {
    pub url: String,
    pub probed_info: Option<ProbedInfo>,
}

/// Add multiple downloads at once (batch import)
#[tauri::command(rename_all = "snake_case")]
pub async fn add_downloads_batch(
    state: State<'_, AppState>,
    downloads: Vec<BatchDownloadRequest>,
    destination: String,
    queue_id: String,
    category_id: Option<String>,
    start_immediately: Option<bool>,
) -> Result<Vec<Download>, String> {
    let queue_uuid = Uuid::parse_str(&queue_id).map_err(|e| e.to_string())?;
    let category_uuid = category_id.map(|s| Uuid::parse_str(&s).map_err(|e| e.to_string())).transpose()?;
    let dest_path = PathBuf::from(destination);
    let should_start = start_immediately.unwrap_or(false);

    state
        .with_core_async(|core| async move {
            let mut results = Vec::with_capacity(downloads.len());
            
            for req in downloads {
                let add_result = core.add_download(&req.url, dest_path.clone(), queue_uuid, category_uuid, None, should_start).await;
                
                match add_result {
                    Ok(mut download) => {
                        // Apply probed info if provided
                        if let Some(info) = req.probed_info {
                            let mut updated = false;
                            // Sanitized and de-duplicated for the same reason as the
                            // single-download path above.
                            if let Some(filename) = info
                                .filename
                                .as_deref()
                                .and_then(barqbeam_core::filename::sanitize_filename)
                            {
                                let filename = core
                                    .unique_filename(&download.destination, &filename, Some(download.id))
                                    .await;
                                if filename != download.filename {
                                    download.filename = filename;
                                    updated = true;
                                }
                            }
                            if let Some(size) = info.size {
                                download.size = Some(size);
                                updated = true;
                            }
                            if let Some(final_url) = info.final_url {
                                download.final_url = Some(final_url);
                                updated = true;
                            }
                            if updated {
                                core.download_manager.db().upsert_download(&download).await?;
                                // Emit update event so UI reflects the probed filename/size
                                core.emit(barqbeam_types::CoreEvent::DownloadUpdated {
                                    download: download.clone(),
                                });
                            }
                        }
                        results.push(download);
                    }
                    Err(e) => {
                        tracing::warn!("Failed to add download {}: {}", req.url, e);
                        // Continue with other downloads
                    }
                }
            }
            
            Ok(results)
        })
        .await
}

#[tauri::command]
pub async fn pause_download(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let uuid = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    state
        .with_core_async(|core| async move { core.pause_download(uuid).await })
        .await
}

#[tauri::command]
pub async fn resume_download(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let uuid = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    state
        .with_core_async(|core| async move { core.resume_download(uuid).await })
        .await
}

#[tauri::command]
pub async fn retry_download(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let uuid = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    state
        .with_core_async(|core| async move { core.retry_download(uuid).await })
        .await
}

#[tauri::command]
pub async fn cancel_download(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let uuid = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    state
        .with_core_async(|core| async move { core.cancel_download(uuid).await })
        .await
}

/// Replace an expired/broken download URL while preserving already-downloaded bytes in `.barqbeam`.
#[tauri::command(rename_all = "snake_case")]
pub async fn refresh_download_url(
    state: State<'_, AppState>,
    id: String,
    new_url: String,
    cookies: Option<String>,
    headers: Option<std::collections::HashMap<String, String>>,
    auto_resume: Option<bool>,
) -> Result<Download, String> {
    let uuid = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    let resume = auto_resume.unwrap_or(true);
    state
        .with_core_async(|core| async move {
            core.refresh_download_url(uuid, &new_url, cookies, headers, resume)
                .await
        })
        .await
}

/// Start a Pure-Rust media download (HLS, DASH, or Direct Dual-Track Video+Audio).
#[allow(clippy::too_many_arguments)]
#[tauri::command(rename_all = "snake_case")]
pub async fn start_media_download(
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
    master_url: String,
    protocol: String,
    audio_url: Option<String>,
    variant_index: Option<usize>,
    filename: Option<String>,
    page_title: Option<String>,
    cookies: Option<String>,
    referrer: Option<String>,
    headers: Option<std::collections::HashMap<String, String>>,
    destination: Option<String>,
    clip_start_sec: Option<f64>,
    clip_end_sec: Option<f64>,
    audio_only: Option<bool>,
    subtitle_url: Option<String>,
    subtitle_lang: Option<String>,
    start_later: Option<bool>,
    suppress_progress_popup: Option<bool>,
) -> Result<barqbeam_types::Download, String> {
    let audio_only_flag = audio_only.unwrap_or(false);
    tracing::info!(
        "[start_media_download] protocol={} variant={:?} dual_audio={} audio_only={} embed_sub={} clip=({:?}, {:?}) start_later={:?}",
        protocol,
        variant_index,
        audio_url.is_some(),
        audio_only_flag,
        subtitle_url.is_some(),
        clip_start_sec,
        clip_end_sec,
        start_later,
    );
    let parsed_protocol = match protocol.to_ascii_lowercase().as_str() {
        "hls" => barqbeam_types::MediaProtocol::Hls,
        "dash" => barqbeam_types::MediaProtocol::Dash,
        "direct" => barqbeam_types::MediaProtocol::Direct,
        _ => return Err(format!("Unsupported media protocol: {}", protocol)),
    };
    let dest_path = destination
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .map(PathBuf::from);
    let auto_start = !start_later.unwrap_or(false);
    let dl = state
        .with_core_async(|core| async move {
            core.download_media_stream_with_options(
                &master_url,
                parsed_protocol,
                audio_url,
                variant_index,
                filename,
                page_title,
                cookies,
                referrer,
                headers,
                dest_path,
                clip_start_sec,
                clip_end_sec,
                audio_only_flag,
                subtitle_url,
                subtitle_lang,
                auto_start,
            )
            .await
        })
        .await?;
    maybe_open_floating_progress(&app_handle, auto_start, suppress_progress_popup, &dl);
    Ok(dl)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn delete_download(
    state: State<'_, AppState>,
    id: String,
    delete_file: bool,
) -> Result<(), String> {
    let uuid = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    state
        .with_core_async(|core| async move { core.delete_download(uuid, delete_file).await })
        .await
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct DownloadUpdates {
    pub speed_limit: Option<Option<u64>>,
    pub category_id: Option<Option<String>>,
    pub destination: Option<String>,
}

#[tauri::command]
pub async fn update_download(
    state: State<'_, AppState>,
    id: String,
    updates: DownloadUpdates,
) -> Result<(), String> {
    let uuid = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    state
        .with_core_async(|core| async move {
            // Update speed limit for running downloads
            if let Some(speed_limit) = updates.speed_limit {
                core.update_download_speed_limit(uuid, speed_limit).await?;
            }

            // Get download for other updates
            let mut download = core.get_download(uuid).await?;
            let mut needs_db_update = false;

            // Update category in database
            if let Some(category_id) = updates.category_id {
                download.category_id = category_id.map(|s| Uuid::parse_str(&s)).transpose().unwrap_or(None);
                needs_db_update = true;
            }
            
            // Update destination
            if let Some(destination) = updates.destination {
                download.destination = PathBuf::from(destination);
                needs_db_update = true;
            }
            
            if needs_db_update {
                core.download_manager.db().upsert_download(&download).await?;
            }
            Ok(())
        })
        .await
}

#[tauri::command]
pub async fn get_downloads(state: State<'_, AppState>) -> Result<Vec<Download>, String> {
    state
        .with_core_async(|core| async move { core.get_all_downloads().await })
        .await
}

#[tauri::command]
pub async fn probe_links(
    state: State<'_, AppState>,
    urls: Vec<String>,
) -> Result<Vec<LinkInfo>, String> {
    state
        .with_core_async(|core| async move { Ok(core.probe_links(urls).await) })
        .await
}

// ============================================================================
// Queue Commands
// ============================================================================

#[tauri::command]
pub async fn get_queues(state: State<'_, AppState>) -> Result<Vec<Queue>, String> {
    state
        .with_core_async(|core| async move { Ok(core.get_queues().await) })
        .await
}

#[tauri::command]
pub async fn create_queue(
    state: State<'_, AppState>,
    name: String,
    options: QueueOptions,
) -> Result<Queue, String> {
    state
        .with_core_async(|core| async move { core.create_queue(&name, options).await })
        .await
}

#[tauri::command]
pub async fn update_queue(
    state: State<'_, AppState>,
    id: String,
    options: QueueOptions,
) -> Result<Queue, String> {
    let uuid = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    state
        .with_core_async(|core| async move { core.update_queue(uuid, options).await })
        .await
}

#[tauri::command]
pub async fn delete_queue(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let uuid = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    state
        .with_core_async(|core| async move { core.delete_queue(uuid).await })
        .await
}

#[tauri::command]
pub async fn start_queue(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let uuid = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    state
        .with_core_async(|core| async move { core.start_queue(uuid).await })
        .await
}

#[tauri::command]
pub async fn stop_queue(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let uuid = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    state
        .with_core_async(|core| async move { core.stop_queue(uuid).await })
        .await
}

/// Queue info with schedule timing
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueScheduleInfo {
    pub queue_id: String,
    pub seconds_until_start: Option<u64>,
}

/// Get schedule info for all queues with time until next start
#[tauri::command]
pub async fn get_queue_schedules(state: State<'_, AppState>) -> Result<Vec<QueueScheduleInfo>, String> {
    state
        .with_core_async(|core| async move {
            let queues = core.get_queues().await;
            Ok(queues.iter().map(|q| QueueScheduleInfo {
                queue_id: q.id.to_string(),
                seconds_until_start: core.get_time_until_next_start(q),
            }).collect())
        })
        .await
}

// ============================================================================
// Settings Commands
// ============================================================================

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> Result<Settings, String> {
    state
        .with_core_async(|core| async move { Ok(core.get_settings().await) })
        .await
}

#[tauri::command]
pub async fn update_settings(
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
    settings: Settings,
) -> Result<(), String> {
    tracing::info!("update_settings called with default_segments={}", settings.default_segments);
    let minimize_to_tray = settings.minimize_to_tray;
    let native_progress_popup = settings.native_progress_popup;
    let start_on_boot = settings.start_on_boot;
    let lang = settings.language.clone();
    state
        .with_core_async(|core| async move { core.update_settings(settings).await })
        .await?;
    state.set_minimize_to_tray(minimize_to_tray);
    state.set_native_progress_popup(native_progress_popup);
    crate::native_host::sync_windows_autostart(start_on_boot);
    crate::tray::refresh_tray_menu(&app_handle, &lang);
    Ok(())
}

// ============================================================================
// Credentials Commands
// ============================================================================

#[tauri::command]
pub async fn get_credentials(state: State<'_, AppState>) -> Result<Vec<SiteCredential>, String> {
    state
        .with_core_async(|core| async move { core.get_all_credentials().await })
        .await
}

#[tauri::command]
pub async fn add_credential(
    state: State<'_, AppState>,
    credential: SiteCredential,
) -> Result<SiteCredential, String> {
    state
        .with_core_async(|core| async move { core.upsert_credential(credential).await })
        .await
}

#[tauri::command]
pub async fn update_credential(
    state: State<'_, AppState>,
    credential: SiteCredential,
) -> Result<SiteCredential, String> {
    state
        .with_core_async(|core| async move { core.upsert_credential(credential).await })
        .await
}

#[tauri::command]
pub async fn delete_credential(
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    let uuid = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    state
        .with_core_async(|core| async move { core.delete_credential(uuid).await })
        .await
}

// ============================================================================
// Data Commands
// ============================================================================

#[tauri::command]
pub async fn export_data(state: State<'_, AppState>) -> Result<String, String> {
    state
        .with_core_async(|core| async move { core.export_data().await })
        .await
}

#[tauri::command]
pub async fn import_data(state: State<'_, AppState>, data: String) -> Result<(), String> {
    state
        .with_core_async(|core| async move { core.import_data(&data).await })
        .await
}

// ============================================================================
// File System Commands
// ============================================================================

#[tauri::command]
pub async fn show_in_folder(path: String) -> Result<(), String> {
    let path = PathBuf::from(&path);
    
    // Ensure path exists, if not try parent
    let path_to_show = if path.exists() {
        path.clone()
    } else if let Some(parent) = path.parent() {
        if parent.exists() {
            parent.to_path_buf()
        } else {
            return Err(format!("Path does not exist: {}", path.display()));
        }
    } else {
        return Err(format!("Path does not exist: {}", path.display()));
    };
    
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(&path_to_show)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    
    #[cfg(target_os = "windows")]
    {
        // On Windows, use /select with proper escaping
        let path_str = path_to_show.to_string_lossy().replace('/', "\\");
        std::process::Command::new("explorer")
            .args(["/select,", &path_str])
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    
    #[cfg(target_os = "linux")]
    {
        // Try xdg-open on the parent directory
        if let Some(parent) = path_to_show.parent() {
            std::process::Command::new("xdg-open")
                .arg(parent)
                .spawn()
                .map_err(|e| e.to_string())?;
        }
    }
    
    Ok(())
}

#[tauri::command]
pub async fn open_folder(path: String) -> Result<(), String> {
    let path = PathBuf::from(&path);
    
    // Ensure path exists
    if !path.exists() {
        // Try to create the directory if it doesn't exist
        std::fs::create_dir_all(&path).map_err(|e| format!("Failed to create directory: {}", e))?;
    }
    
    // Ensure we're opening a directory, not a file
    let folder_path = if path.is_file() {
        path.parent().unwrap_or(&path).to_path_buf()
    } else {
        path.clone()
    };
    
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&folder_path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    
    #[cfg(target_os = "windows")]
    {
        // Convert forward slashes to backslashes for Windows
        let path_str = folder_path.to_string_lossy().replace('/', "\\");
        std::process::Command::new("explorer")
            .arg(&path_str)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(&folder_path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    
    Ok(())
}

#[tauri::command]
pub async fn open_file(path: String) -> Result<(), String> {
    let path = PathBuf::from(&path);
    
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    
    #[cfg(target_os = "windows")]
    {
        if !path.exists() {
            return Err(format!("File does not exist: {}", path.display()));
        }
        extern "system" {
            fn ShellExecuteW(
                hwnd: isize,
                lp_operation: *const u16,
                lp_file: *const u16,
                lp_parameters: *const u16,
                lp_directory: *const u16,
                n_show_cmd: i32,
            ) -> isize;
        }
        let to_wide = |s: &str| -> Vec<u16> {
            s.encode_utf16().chain(std::iter::once(0)).collect()
        };
        let normalized = path.to_string_lossy().replace('/', "\\");
        let op_w = to_wide("open");
        let file_w = to_wide(&normalized);
        let res = unsafe {
            ShellExecuteW(
                0,
                op_w.as_ptr(),
                file_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            )
        };
        if res <= 32 {
            return Err(format!("Failed to open file (ShellExecuteW code {})", res));
        }
    }
    
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(&path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    
    Ok(())
}

#[tauri::command]
pub async fn delete_file_only(path: String) -> Result<(), String> {
    let path = PathBuf::from(&path);
    if path.exists() {
        std::fs::remove_file(&path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub async fn file_exists(path: String) -> Result<bool, String> {
    let path = PathBuf::from(&path);
    Ok(path.exists())
}

/// Execute a post-download action (shutdown, sleep, hibernate, run_command)
#[tauri::command]
pub async fn execute_post_action(action: String, command: Option<String>) -> Result<(), String> {
    match action.as_str() {
        "none" => Ok(()),
        "notify" => Ok(()), // Handled on frontend via notifications
        "sleep" => {
            #[cfg(target_os = "macos")]
            {
                std::process::Command::new("pmset")
                    .args(["sleepnow"])
                    .spawn()
                    .map_err(|e| format!("Failed to sleep: {}", e))?;
            }
            #[cfg(target_os = "windows")]
            {
                std::process::Command::new("rundll32.exe")
                    .args(["powrprof.dll,SetSuspendState", "0", "1", "0"])
                    .spawn()
                    .map_err(|e| format!("Failed to sleep: {}", e))?;
            }
            #[cfg(target_os = "linux")]
            {
                std::process::Command::new("systemctl")
                    .args(["suspend"])
                    .spawn()
                    .map_err(|e| format!("Failed to sleep: {}", e))?;
            }
            Ok(())
        }
        "shutdown" => {
            #[cfg(target_os = "macos")]
            {
                std::process::Command::new("osascript")
                    .args(["-e", "tell application \"System Events\" to shut down"])
                    .spawn()
                    .map_err(|e| format!("Failed to shutdown: {}", e))?;
            }
            #[cfg(target_os = "windows")]
            {
                std::process::Command::new("shutdown")
                    .args(["/s", "/t", "30"])
                    .spawn()
                    .map_err(|e| format!("Failed to shutdown: {}", e))?;
            }
            #[cfg(target_os = "linux")]
            {
                std::process::Command::new("shutdown")
                    .args(["-h", "now"])
                    .spawn()
                    .map_err(|e| format!("Failed to shutdown: {}", e))?;
            }
            Ok(())
        }
        "hibernate" => {
            #[cfg(target_os = "macos")]
            {
                // macOS doesn't have true hibernate, use sleep instead
                std::process::Command::new("pmset")
                    .args(["sleepnow"])
                    .spawn()
                    .map_err(|e| format!("Failed to hibernate: {}", e))?;
            }
            #[cfg(target_os = "windows")]
            {
                std::process::Command::new("shutdown")
                    .args(["/h"])
                    .spawn()
                    .map_err(|e| format!("Failed to hibernate: {}", e))?;
            }
            #[cfg(target_os = "linux")]
            {
                std::process::Command::new("systemctl")
                    .args(["hibernate"])
                    .spawn()
                    .map_err(|e| format!("Failed to hibernate: {}", e))?;
            }
            Ok(())
        }
        "run_command" => {
            if let Some(cmd) = command {
                #[cfg(target_os = "windows")]
                {
                    std::process::Command::new("cmd")
                        .args(["/C", &cmd])
                        .spawn()
                        .map_err(|e| format!("Failed to run command: {}", e))?;
                }
                #[cfg(not(target_os = "windows"))]
                {
                    std::process::Command::new("sh")
                        .args(["-c", &cmd])
                        .spawn()
                        .map_err(|e| format!("Failed to run command: {}", e))?;
                }
                Ok(())
            } else {
                Err("No command provided".to_string())
            }
        }
        _ => Err(format!("Unknown action: {}", action)),
    }
}

/// Move a completed download file to a new destination
#[tauri::command(rename_all = "snake_case")]
pub async fn move_download_file(
    state: State<'_, AppState>,
    id: String,
    new_destination: String,
) -> Result<(), String> {
    let download_uuid = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    let new_dest_path = PathBuf::from(&new_destination);
    
    // Get the download from core
    let download = state
        .with_core_async(|core| async move {
            core.get_download(download_uuid).await
        })
        .await
        .map_err(|e| e.to_string())?;
    
    // Build source and destination paths
    let source_path = PathBuf::from(&download.destination).join(&download.filename);
    let dest_file_path = new_dest_path.join(&download.filename);
    
    // Check if source file exists
    if !source_path.exists() {
        return Err(format!("Source file not found: {}", source_path.display()));
    }
    
    // Create destination directory if it doesn't exist
    if !new_dest_path.exists() {
        std::fs::create_dir_all(&new_dest_path)
            .map_err(|e| format!("Failed to create destination directory: {}", e))?;
    }
    
    // Move the file
    std::fs::rename(&source_path, &dest_file_path)
        .or_else(|_| {
            // If rename fails (cross-device), try copy + delete
            std::fs::copy(&source_path, &dest_file_path)?;
            std::fs::remove_file(&source_path)?;
            Ok::<_, std::io::Error>(())
        })
        .map_err(|e| format!("Failed to move file: {}", e))?;
    
    // Update the download's destination in the database and emit event
    let new_dest_clone = new_destination.clone();
    state
        .with_core_async(|core| async move {
            let mut updated_download = core.get_download(download_uuid).await?;
            updated_download.destination = PathBuf::from(new_dest_clone);
            core.download_manager.db().upsert_download(&updated_download).await?;
            
            // Emit event to update frontend
            core.emit(barqbeam_types::CoreEvent::DownloadUpdated {
                download: updated_download,
            });
            
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?;
    
    Ok(())
}

// ============================================================================
// Window Commands
// ============================================================================

/// Show the add download popup window (for browser extension integration)
#[tauri::command]
pub async fn show_add_download_popup(
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
    url: Option<String>,
) -> Result<(), String> {
    state.window_manager.show_add_download_popup(&app_handle, url)
}

/// Return and clear the queued intake dialog payload for this newly mounted standalone popup window.
#[tauri::command]
pub fn take_pending_intake(
    window: tauri::Window,
    state: State<'_, AppState>,
) -> Option<crate::window_manager::IntakePayload> {
    state.window_manager.take_pending_intake(window.label())
}

/// Mark an intake popup window as having entered active progress tracking.
#[tauri::command]
pub fn mark_intake_started(
    window: tauri::Window,
    state: State<'_, AppState>,
) {
    state.window_manager.mark_intake_started(window.label());
}

/// Hand off a standalone intake popup to the lightweight native Win32 progress popup
/// when `settings.native_progress_popup` is enabled. Returns `true` if opened.
#[tauri::command(rename_all = "snake_case")]
pub fn open_native_progress_if_enabled(
    app_handle: tauri::AppHandle,
    window: tauri::Window,
    state: State<'_, AppState>,
    download_id: String,
    filename: String,
) -> bool {
    #[cfg(windows)]
    {
        if state
            .native_progress_popup
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            if let Ok(uuid) = uuid::Uuid::parse_str(&download_id) {
                crate::native_popup::open_native_progress_popup(&app_handle, uuid, &filename);
                // Destroy the WebView2 intake popup directly from Rust so WebView2 releases RAM immediately.
                let label = window.label().to_string();
                let app_clone = app_handle.clone();
                let _ = app_handle.run_on_main_thread(move || {
                    if let Some(wv) = app_clone.get_webview_window(&label) {
                        let _ = wv.destroy();
                    }
                    if app_clone.webview_windows().is_empty() {
                        crate::window_manager::WindowManager::trim_process_working_set();
                    }
                });
                return true;
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (app_handle, window, state, download_id, filename);
    false
}

/// Resize (and optionally re-title) the current standalone popup window cleanly.
#[tauri::command]
pub fn resize_popup_window(
    window: tauri::Window,
    width: f64,
    height: f64,
    title: Option<String>,
) -> Result<(), String> {
    if let Some(t) = title {
        let _ = window.set_title(&t);
    }
    window
        .set_size(tauri::Size::Logical(tauri::LogicalSize::new(width, height)))
        .map_err(|e| e.to_string())
}

/// Signal from the mounted React app that all Tauri event listeners are ready.
#[tauri::command]
pub async fn frontend_ready(
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.window_manager.mark_frontend_ready(&app_handle);
    Ok(())
}

/// Close/destroy the main WebView2 window to tray (keeps Rust engine & tray active).
#[tauri::command]
pub async fn minimize_to_tray_cmd(
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.window_manager.close_main_window(&app_handle)
}

/// Quit BarqBeam cleanly (bypasses ExitRequested tray-preservation guard).
#[tauri::command]
pub async fn quit_app(
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.window_manager.set_quitting(true);
    app_handle.exit(0);
    Ok(())
}

/// Open DevTools for the main window (dev mode only)
#[cfg(any(debug_assertions, feature = "devtools"))]
#[tauri::command]
pub async fn open_devtools(app_handle: tauri::AppHandle) -> Result<(), String> {
    if let Some(window) = app_handle.get_webview_window("main") {
        window.open_devtools();
        Ok(())
    } else {
        Err("Main window not found".to_string())
    }
}

/// Stub for release builds without devtools
#[cfg(not(any(debug_assertions, feature = "devtools")))]
#[tauri::command]
pub async fn open_devtools(_app_handle: tauri::AppHandle) -> Result<(), String> {
    Err("DevTools not available in release builds".to_string())
}

/// Clear all downloads from the database (dev mode reset)
#[tauri::command]
pub async fn clear_all_downloads(state: State<'_, AppState>) -> Result<(), String> {
    state
        .with_core_async(|core| async move {
            // Get all downloads and delete them
            let downloads = core.get_all_downloads().await?;
            for download in downloads {
                core.download_manager.db().delete_download(download.id).await?;
            }
            Ok(())
        })
        .await
}

// ============================================================================
// Playlist & Native Messaging Commands
// ============================================================================

/// Probe an M3U / RSS / HTML page URL and extract playlist items.
#[tauri::command(rename_all = "snake_case")]
pub async fn probe_playlist(
    state: State<'_, AppState>,
    url: String,
    cookies: Option<String>,
    headers: Option<std::collections::HashMap<String, String>>,
) -> Result<barqbeam_types::PlaylistInfo, String> {
    state
        .with_core_async(|core| async move { core.probe_playlist(&url, cookies, headers).await })
        .await
}

/// Register the BarqBeam Native Messaging manifest & Chrome/Edge/Brave registry keys.
#[tauri::command(rename_all = "snake_case")]
pub async fn register_native_messaging_host(
    extension_id: Option<String>,
) -> Result<String, String> {
    let ids = extension_id.into_iter().collect::<Vec<_>>();
    let path = crate::native_host::register_native_host(&ids)?;
    Ok(path.to_string_lossy().to_string())
}

/// Resolve a YouTube watch/shorts/live URL into paired SABR/HD+Audio stream variants.
/// Uses the connected Chrome extension first (with user's logged-in cookies & live PO token),
/// falling back to Pure-Rust InnerTube extraction.
#[tauri::command(rename_all = "snake_case")]
pub async fn resolve_media_url(
    state: State<'_, AppState>,
    url: String,
    cookies: Option<String>,
    visitor_data: Option<String>,
) -> Result<barqbeam_types::DetectedMedia, String> {
    // Direct Vimeo & SoundCloud public stream resolution
    if barqbeam_core::media::hosters::extract_vimeo_id(&url).is_some() {
        let target = url.clone();
        return state
            .with_core_async(|core| async move { core.resolve_vimeo_url(&target).await })
            .await;
    }
    if barqbeam_core::media::hosters::is_soundcloud_url(&url) {
        let target = url.clone();
        return state
            .with_core_async(|core| async move { core.resolve_soundcloud_url(&target).await })
            .await;
    }
    if cookies.is_none() && state.ws_hub.has_connected_extension().await {
        if let Some(media) = state
            .ws_hub
            .resolve_page_media(&url, std::time::Duration::from_secs(7))
            .await
        {
            if !media.variants.is_empty() {
                return Ok(media);
            }
        }
    }
    state
        .with_core_async(|core| async move {
            core.resolve_youtube_url(&url, cookies.as_deref(), visitor_data.as_deref())
                .await
        })
        .await
}

fn select_variant_index_for_policy(
    variants: &[barqbeam_types::MediaVariant],
    preferred_height: Option<u32>,
    audio_only: bool,
) -> Option<usize> {
    if variants.is_empty() {
        return None;
    }
    if audio_only {
        if let Some((idx, _)) = variants
            .iter()
            .enumerate()
            .filter(|(_, v)| v.audio_only)
            .max_by_key(|(_, v)| v.bandwidth.unwrap_or(0))
        {
            return Some(idx);
        }
    }
    if let Some(target_h) = preferred_height {
        // Highest video stream <= target_h; fallback to lowest video stream above target_h.
        if let Some((idx, _)) = variants
            .iter()
            .enumerate()
            .filter(|(_, v)| !v.audio_only && v.height.unwrap_or(0) <= target_h)
            .max_by_key(|(_, v)| (v.height.unwrap_or(0), v.bandwidth.unwrap_or(0)))
        {
            return Some(idx);
        }
    }
    variants
        .iter()
        .enumerate()
        .filter(|(_, v)| !v.audio_only)
        .max_by_key(|(_, v)| (v.height.unwrap_or(0), v.bandwidth.unwrap_or(0)))
        .map(|(i, _)| i)
        .or(Some(0))
}

/// Enqueue an ordered playlist into `<base>/<Playlist Title>/01 - Title.ext`,
/// performing Just-In-Time resolution over `/ws` for webpage-only items (e.g. YouTube playlists).
#[tauri::command(rename_all = "snake_case")]
pub async fn submit_playlist_download(
    state: State<'_, AppState>,
    options: barqbeam_types::PlaylistDownloadOptions,
) -> Result<Vec<Download>, String> {
    let core_guard = state.core.read().await;
    let core = core_guard
        .as_ref()
        .ok_or_else(|| "Core not initialized".to_string())?
        .clone();
    drop(core_guard);

    let ws_hub = state.ws_hub.clone();
    let target_dir = core
        .prepare_playlist_dir(&options)
        .await
        .map_err(|e| e.to_string())?;
    let queue_id = options.queue_id.unwrap_or_else(Uuid::nil);
    let total_items = options.items.len();

    let mut immediate_results = Vec::new();
    let mut deferred_items: Vec<(usize, barqbeam_types::PlaylistItem)> = Vec::new();

    for (pos, item) in options.items.into_iter().enumerate() {
        let display_pos = pos + 1;
        if item.stream_url.is_some() {
            match core
                .enqueue_playlist_item(
                    &target_dir,
                    queue_id,
                    total_items,
                    display_pos,
                    &item,
                    options.prefix_index,
                    options.audio_only,
                    None,
                    options.cookies.clone(),
                    options.headers.clone(),
                    options.start_immediately,
                )
                .await
            {
                Ok(dl) => immediate_results.push(dl),
                Err(e) => tracing::warn!("[Playlist] Failed queueing item {}: {}", display_pos, e),
            }
        } else {
            deferred_items.push((display_pos, item));
        }
    }

    if !deferred_items.is_empty() {
        let max_concurrent = core
            .get_settings()
            .await
            .max_concurrent_downloads
            .max(1) as usize;
        let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(max_concurrent.min(3)));
        let auto_start = options.start_immediately;
        let prefix_index = options.prefix_index;
        let preferred_quality = options.preferred_quality;
        let audio_only = options.audio_only;
        let base_cookies = options.cookies.clone();
        let base_headers = options.headers.clone();

        tauri::async_runtime::spawn(async move {
            let mut handles = Vec::new();
            for (display_pos, mut item) in deferred_items {
                let permit = match semaphore.clone().acquire_owned().await {
                    Ok(p) => p,
                    Err(_) => break,
                };
                let core_c = core.clone();
                let ws_c = ws_hub.clone();
                let dir_c = target_dir.clone();
                let cookies_c = base_cookies.clone();
                let headers_c = base_headers.clone();

                let h = tokio::spawn(async move {
                    let _permit = permit;
                    let mut chosen_variant: Option<usize> = None;

                    // 1. Just-In-Time resolution: native Pure-Rust YouTube InnerTube first, then extension WS
                    let resolved_media = if barqbeam_core::media::youtube::extract_youtube_video_id(&item.page_url).is_some() {
                        match core_c
                            .resolve_youtube_url(&item.page_url, cookies_c.as_deref(), None)
                            .await
                        {
                            Ok(m) => Some(m),
                            Err(_) => {
                                ws_c.resolve_page_media(&item.page_url, std::time::Duration::from_secs(15))
                                    .await
                            }
                        }
                    } else {
                        ws_c.resolve_page_media(&item.page_url, std::time::Duration::from_secs(15))
                            .await
                    };

                    if let Some(detected) = resolved_media {
                        chosen_variant = select_variant_index_for_policy(
                            &detected.variants,
                            preferred_quality,
                            audio_only,
                        );
                        if let Some(idx) = chosen_variant {
                            if let Some(v) = detected.variants.get(idx) {
                                item.stream_url = Some(v.url.clone());
                                item.audio_url = v.audio_url.clone();
                                item.protocol = Some(detected.protocol);
                                if item.cookies.is_none() {
                                    item.cookies = detected.cookies;
                                }
                                if item.headers.is_none() {
                                    item.headers = detected.headers;
                                }
                            }
                        } else if !detected.master_url.is_empty() {
                            item.stream_url = Some(detected.master_url);
                            item.protocol = Some(detected.protocol);
                            if item.headers.is_none() {
                                item.headers = detected.headers;
                            }
                        }
                    }

                    // 2. Fallback: Rust page HTML scan if extension wasn't reachable or didn't find media
                    if item.stream_url.is_none() {
                        if let Ok(pl) = core_c
                            .probe_playlist(&item.page_url, cookies_c.clone(), headers_c.clone())
                            .await
                        {
                            if let Some(first) = pl.items.into_iter().next() {
                                item.stream_url = first.stream_url;
                                item.protocol = first.protocol;
                            }
                        }
                    }

                    if item.stream_url.is_none() {
                        tracing::warn!(
                            "[Playlist] Could not resolve playable stream for item #{}: {}",
                            display_pos,
                            item.page_url
                        );
                        return;
                    }

                    let mut rx = core_c.subscribe();
                    match core_c
                        .enqueue_playlist_item(
                            &dir_c,
                            queue_id,
                            total_items,
                            display_pos,
                            &item,
                            prefix_index,
                            audio_only,
                            if item.protocol == Some(barqbeam_types::MediaProtocol::Direct) {
                                None
                            } else {
                                chosen_variant
                            },
                            cookies_c,
                            headers_c,
                            auto_start,
                        )
                        .await
                    {
                        Ok(dl) if auto_start => {
                            while let Ok(ev) = rx.recv().await {
                                match ev {
                                    barqbeam_types::CoreEvent::DownloadStatusChanged {
                                        id,
                                        status,
                                        ..
                                    } if id == dl.id => {
                                        if matches!(
                                            status,
                                            barqbeam_types::DownloadStatus::Completed
                                                | barqbeam_types::DownloadStatus::Failed
                                                | barqbeam_types::DownloadStatus::Cancelled
                                                | barqbeam_types::DownloadStatus::ExpiredLink
                                        ) {
                                            break;
                                        }
                                    }
                                    barqbeam_types::CoreEvent::DownloadRemoved { id }
                                        if id == dl.id =>
                                    {
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(e) => {
                            tracing::warn!(
                                "[Playlist] Enqueue error on item #{}: {}",
                                display_pos,
                                e
                            );
                        }
                    }
                });
                handles.push(h);
            }
            for h in handles {
                let _ = h.await;
            }
        });
    }

    Ok(immediate_results)
}


// ============================================================================
// Browser Extension Commands
// ============================================================================

/// Absolute path of the bundled browser-extension folder on this machine.
/// The extension ships inside the installer as a Tauri resource, so the
/// path differs per machine; the welcome screen shows it for copying into
/// the browser's "Load unpacked" dialog.
#[tauri::command]
pub fn get_extension_path(app: tauri::AppHandle) -> Result<String, String> {
    let resource_dir = app
        .path()
        .resource_dir()
        .map_err(|e| e.to_string())?;
    let bundled = resource_dir.join("extension");
    if bundled.join("manifest.json").exists() {
        return Ok(bundled.to_string_lossy().to_string());
    }
    // Dev fallback: the extension build output next to the desktop app.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let dev = dir.join("../../../extension/dist/chrome-mv3");
            if dev.join("manifest.json").exists() {
                let canonical = dev.canonicalize().unwrap_or(dev);
                return Ok(canonical.to_string_lossy().to_string());
            }
        }
    }
    Err("Extension folder not found".to_string())
}

/// Open the bundled extension folder in the system file manager.
#[tauri::command]
pub fn open_extension_folder(app: tauri::AppHandle) -> Result<(), String> {
    let path = get_extension_path(app)?;
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(&path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(&path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Stream-hash a completed file in 64 KB chunks to verify SHA-256 or MD5 integrity
/// without loading the file into RAM or blocking the UI thread.
#[tauri::command(rename_all = "snake_case")]
pub async fn compute_file_checksum(path: String, algorithm: String) -> Result<String, String> {
    let algo = algorithm.trim().to_ascii_lowercase();
    if algo != "sha256" && algo != "md5" {
        return Err(format!("Unsupported hash algorithm: {}", algorithm));
    }
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut file = std::fs::File::open(&path)
            .map_err(|e| format!("Failed to open file: {}", e))?;
        let mut buf = vec![0u8; 64 * 1024];
        if algo == "sha256" {
            use sha2::Digest;
            let mut hasher = sha2::Sha256::new();
            loop {
                let n = file.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            Ok(hex::encode(hasher.finalize()))
        } else {
            use md5::Digest;
            let mut hasher = md5::Md5::new();
            loop {
                let n = file.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            Ok(hex::encode(hasher.finalize()))
        }
    })
    .await
    .map_err(|e| format!("Checksum task failed: {}", e))?
}

/// Return available free bytes on the volume backing `path`, walking up to the
/// nearest existing parent directory so not-yet-created subfolders still work.
#[tauri::command(rename_all = "snake_case")]
pub fn get_free_disk_space(path: String) -> Result<u64, String> {
    let mut cur = PathBuf::from(&path);
    loop {
        if cur.exists() {
            return fs2::free_space(&cur).map_err(|e| e.to_string());
        }
        if !cur.pop() {
            return Err("Could not locate an existing parent directory".to_string());
        }
    }
}

/// Ask Windows to prevent system sleep while downloads are active (`ES_CONTINUOUS | ES_SYSTEM_REQUIRED`).
#[tauri::command(rename_all = "snake_case")]
pub fn set_keep_awake(active: bool) {
    #[cfg(windows)]
    {
        const ES_CONTINUOUS: u32 = 0x8000_0000;
        const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
        #[link(name = "kernel32")]
        extern "system" {
            fn SetThreadExecutionState(es_flags: u32) -> u32;
        }
        unsafe {
            let flags = if active {
                ES_CONTINUOUS | ES_SYSTEM_REQUIRED
            } else {
                ES_CONTINUOUS
            };
            let _ = SetThreadExecutionState(flags);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = active;
    }
}

/// Resolve a MediaFire / Pixeldrain / GoFile URL into its direct file download link.
#[tauri::command(rename_all = "snake_case")]
pub async fn resolve_hoster_url(
    state: State<'_, AppState>,
    url: String,
) -> Result<Option<barqbeam_core::media::hosters::ResolvedHosterFile>, String> {
    state
        .with_core_async(|core| async move { core.resolve_hoster_file(&url).await })
        .await
}

/// List available YouTube subtitle/caption tracks for a video URL.
#[tauri::command(rename_all = "snake_case")]
pub async fn list_video_subtitles(
    state: State<'_, AppState>,
    url: String,
) -> Result<Vec<barqbeam_core::media::hosters::SubtitleTrack>, String> {
    state
        .with_core_async(|core| async move { core.list_youtube_subtitles(&url).await })
        .await
}

/// Download a caption track and save it as `.srt` or `.vtt` inside `destination`.
#[tauri::command(rename_all = "snake_case")]
pub async fn download_subtitle(
    state: State<'_, AppState>,
    track_url: String,
    destination: String,
    filename: String,
    format: String,
) -> Result<String, String> {
    let ext = if format.eq_ignore_ascii_case("vtt") {
        "vtt"
    } else {
        "srt"
    };
    let content = state
        .with_core_async(|core| async move { core.fetch_subtitle_formatted(&track_url, ext).await })
        .await?;
    let safe_name: String = filename
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => ' ',
            _ => c,
        })
        .collect();
    let trimmed = safe_name.trim().trim_matches('.');
    let stem = trimmed
        .strip_suffix(".srt")
        .or_else(|| trimmed.strip_suffix(".vtt"))
        .unwrap_or(trimmed);
    let final_name = format!("{}.{}", if stem.is_empty() { "subtitles" } else { stem }, ext);
    let dest_dir = PathBuf::from(&destination);
    std::fs::create_dir_all(&dest_dir).map_err(|e| format!("Failed to create folder: {}", e))?;
    let out_path = dest_dir.join(&final_name);
    std::fs::write(&out_path, content.as_bytes())
        .map_err(|e| format!("Failed to save subtitle file: {}", e))?;
    Ok(out_path.to_string_lossy().to_string())
}

/// Read plain text directly from the OS clipboard (bypasses WebView2 navigator.clipboard permission glitches).
#[tauri::command]
pub fn read_clipboard_text() -> Result<String, String> {
    #[cfg(windows)]
    {
        const CF_UNICODETEXT: u32 = 13;

        extern "system" {
            fn OpenClipboard(hwnd_new_owner: isize) -> i32;
            fn GetClipboardData(format: u32) -> isize;
            fn CloseClipboard() -> i32;
            fn GlobalLock(hmem: isize) -> *const u16;
            fn GlobalUnlock(hmem: isize) -> i32;
        }

        let mut opened = false;
        for _ in 0..5 {
            if unsafe { OpenClipboard(0) } != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if !opened {
            return Err("Could not open system clipboard".to_string());
        }

        let result = (|| {
            let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
            if handle == 0 {
                return Ok(String::new());
            }
            let ptr = unsafe { GlobalLock(handle) };
            if ptr.is_null() {
                return Ok(String::new());
            }
            let text = unsafe {
                let mut len = 0usize;
                while *ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                String::from_utf16_lossy(slice)
            };
            unsafe {
                GlobalUnlock(handle);
            }
            Ok(text)
        })();

        unsafe {
            CloseClipboard();
        }
        return result;
    }

    #[cfg(not(windows))]
    {
        Err("Native clipboard reader is only implemented on Windows".to_string())
    }
}

fn read_torrent_bytes_input(
    torrent_base64: Option<String>,
    file_path: Option<String>,
) -> Result<Option<Vec<u8>>, String> {
    if let Some(path) = file_path.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        let bytes = std::fs::read(&path)
            .map_err(|e| format!("Failed to read .torrent file '{}': {}", path, e))?;
        return Ok(Some(bytes));
    }
    if let Some(b64) = torrent_base64.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        use base64::Engine as _;
        let payload = b64.split(',').last().unwrap_or(&b64);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .map_err(|e| format!("Invalid .torrent payload: {}", e))?;
        return Ok(Some(bytes));
    }
    Ok(None)
}

/// Probe a `magnet:` URI, `.torrent` URL, or local/dropped `.torrent` file.
#[tauri::command(rename_all = "snake_case")]
pub async fn probe_torrent(
    state: State<'_, AppState>,
    url: Option<String>,
    torrent_base64: Option<String>,
    file_path: Option<String>,
) -> Result<barqbeam_types::TorrentProbeInfo, String> {
    let bytes = read_torrent_bytes_input(torrent_base64, file_path)?;
    state
        .with_core_async(|core| async move {
            core.probe_torrent(url.as_deref(), bytes.as_deref()).await
        })
        .await
}

/// Add and optionally start a BitTorrent download from a `magnet:` URI or `.torrent` file.
#[allow(clippy::too_many_arguments)]
#[tauri::command(rename_all = "snake_case")]
pub async fn start_torrent_download(
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
    url: Option<String>,
    torrent_base64: Option<String>,
    file_path: Option<String>,
    destination: String,
    queue_id: String,
    category_id: Option<String>,
    filename: Option<String>,
    total_size: Option<u64>,
    only_files: Option<Vec<usize>>,
    start_later: Option<bool>,
    suppress_progress_popup: Option<bool>,
) -> Result<Download, String> {
    let bytes = read_torrent_bytes_input(torrent_base64, file_path)?;
    let queue_uuid = Uuid::parse_str(&queue_id).map_err(|e| e.to_string())?;
    let category_uuid = category_id
        .map(|s| Uuid::parse_str(&s))
        .transpose()
        .map_err(|e| e.to_string())?;
    let dest_path = PathBuf::from(destination);
    let auto_start = !start_later.unwrap_or(false);

    let dl = state
        .with_core_async(|core| async move {
            core.add_torrent_download(
                url.as_deref(),
                bytes,
                dest_path,
                queue_uuid,
                category_uuid,
                filename,
                total_size,
                only_files,
                auto_start,
            )
            .await
        })
        .await?;

    maybe_open_floating_progress(&app_handle, auto_start, suppress_progress_popup, &dl);
    Ok(dl)
}

/// Inspect a remote `.zip` archive via HTTP `Range` without downloading the whole file.
#[tauri::command(rename_all = "snake_case")]
pub async fn probe_remote_zip(
    state: State<'_, AppState>,
    url: String,
    cookies: Option<String>,
    headers: Option<std::collections::HashMap<String, String>>,
) -> Result<barqbeam_types::RemoteZipProbeInfo, String> {
    state
        .with_core_async(|core| async move {
            core.probe_remote_zip(&url, cookies, headers).await
        })
        .await
}

/// Stream and extract only the selected entries from a remote `.zip` archive.
#[allow(clippy::too_many_arguments)]
#[tauri::command(rename_all = "snake_case")]
pub async fn start_zip_peek_download(
    app_handle: tauri::AppHandle,
    state: State<'_, AppState>,
    url: String,
    entries: Vec<barqbeam_types::RemoteZipEntry>,
    destination: String,
    queue_id: String,
    category_id: Option<String>,
    filename: Option<String>,
    cookies: Option<String>,
    headers: Option<std::collections::HashMap<String, String>>,
    start_later: Option<bool>,
    suppress_progress_popup: Option<bool>,
) -> Result<Download, String> {
    let queue_uuid = Uuid::parse_str(&queue_id).map_err(|e| e.to_string())?;
    let category_uuid = category_id
        .map(|s| Uuid::parse_str(&s))
        .transpose()
        .map_err(|e| e.to_string())?;
    let dest_path = PathBuf::from(destination);
    let auto_start = !start_later.unwrap_or(false);

    let dl = state
        .with_core_async(|core| async move {
            core.start_zip_peek_download(
                &url,
                entries,
                dest_path,
                queue_uuid,
                category_uuid,
                filename,
                cookies,
                headers,
                auto_start,
            )
            .await
        })
        .await?;

    maybe_open_floating_progress(&app_handle, auto_start, suppress_progress_popup, &dl);
    Ok(dl)
}
