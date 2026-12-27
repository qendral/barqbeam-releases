//! Media execution pipeline (Direct Dual-Track, HLS AES-128/fMP4, DASH MPD)
//! ending in Pure-Rust Zero-FFmpeg container muxing (`crate::media::muxer`).

use crate::error::BarqBeamError;
use crate::media::{muxer, ClipRange, MediaResolver, MediaSegmentSpec};
use barqbeam_types::{CoreEvent, MediaProtocol, MediaVariant, Segment};
use futures::StreamExt;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;
use url::Url;
use uuid::Uuid;

const DIRECT_CHUNK_SIZE: u64 = 4 * 1024 * 1024; // 4 MiB chunks bypass YouTube CDN per-stream throttling cleanly
const DIRECT_STREAM_WRITE_BUF: usize = 128 * 1024; // 128 KB streaming buffer per worker (32x less RAM than 4 MiB buffering)
const DIRECT_MIN_RANGE_SIZE: u64 = 1_048_576;

/// Persisted sidecar metadata for direct/streaming/clipped media jobs
/// so Pause -> Resume / Retry preserves companion tracks, quality, clip range, and audio-only mode.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MediaJob {
    pub protocol: String,
    pub video_url: String,
    pub audio_url: Option<String>,
    pub page_url: Option<String>,
    pub headers: Option<HashMap<String, String>>,
    #[serde(default)]
    pub variant_index: Option<usize>,
    #[serde(default)]
    pub clip_start_sec: Option<f64>,
    #[serde(default)]
    pub clip_end_sec: Option<f64>,
    #[serde(default)]
    pub audio_only: bool,
    #[serde(default)]
    pub subtitle_url: Option<String>,
    #[serde(default)]
    pub subtitle_lang: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct TrackChunkState {
    total: u64,
    chunk_size: u64,
    done: Vec<usize>,
}

pub fn media_work_dir(destination: &Path, download_id: Uuid) -> PathBuf {
    destination.join(format!(".barqbeam_media_{}", download_id))
}

fn media_job_path(destination: &Path, download_id: Uuid) -> PathBuf {
    media_work_dir(destination, download_id).join("media_job.json")
}

pub fn load_media_job(destination: &Path, download_id: Uuid) -> Option<MediaJob> {
    let raw = std::fs::read_to_string(media_job_path(destination, download_id)).ok()?;
    serde_json::from_str(&raw).ok()
}

pub async fn save_media_job(destination: &Path, download_id: Uuid, job: &MediaJob) -> Result<(), BarqBeamError> {
    let work_dir = media_work_dir(destination, download_id);
    tokio::fs::create_dir_all(&work_dir).await?;
    let target = work_dir.join("media_job.json");
    let tmp = work_dir.join("media_job.json.tmp");
    let json = serde_json::to_vec(job)
        .map_err(|e| BarqBeamError::Unknown(format!("Serialize media job failed: {}", e)))?;
    tokio::fs::write(&tmp, json).await?;
    tokio::fs::rename(&tmp, &target).await?;
    Ok(())
}

pub async fn remove_media_work_dir(destination: &Path, download_id: Uuid) {
    let work_dir = media_work_dir(destination, download_id);
    if work_dir.exists() {
        let _ = tokio::fs::remove_dir_all(&work_dir).await;
    }
}

fn chunk_state_path(out_path: &Path) -> PathBuf {
    let name = out_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("track");
    out_path.with_file_name(format!("{}.chunks.json", name))
}

fn load_matching_chunk_state(out_path: &Path, total_size: u64, chunk_size: u64) -> HashSet<usize> {
    let Ok(meta) = std::fs::metadata(out_path) else {
        return HashSet::new();
    };
    if meta.len() != total_size {
        return HashSet::new();
    }
    let state_file = chunk_state_path(out_path);
    let Ok(raw) = std::fs::read_to_string(&state_file) else {
        return HashSet::new();
    };
    let Ok(state) = serde_json::from_str::<TrackChunkState>(&raw) else {
        return HashSet::new();
    };
    if state.total != total_size || state.chunk_size != chunk_size {
        return HashSet::new();
    }
    let max_chunks = total_size.div_ceil(chunk_size) as usize;
    state.done.into_iter().filter(|&i| i < max_chunks).collect()
}

fn save_chunk_state_sync(out_path: &Path, total_size: u64, chunk_size: u64, done: &HashSet<usize>) {
    let mut sorted: Vec<usize> = done.iter().copied().collect();
    sorted.sort_unstable();
    let payload = TrackChunkState {
        total: total_size,
        chunk_size,
        done: sorted,
    };
    if let Ok(bytes) = serde_json::to_vec(&payload) {
        let target = chunk_state_path(out_path);
        let tmp = target.with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &target);
        }
    }
}

fn build_chunk_ranges(total_size: u64, chunk_size: u64) -> Vec<(u64, u64)> {
    let mut ranges = Vec::new();
    let mut start = 0u64;
    while start < total_size {
        let end = (start + chunk_size - 1).min(total_size - 1);
        ranges.push((start, end));
        start = end + 1;
    }
    ranges
}

fn chunk_to_lane(chunk_idx: usize, num_chunks: usize, lane_count: usize) -> usize {
    if num_chunks == 0 || lane_count <= 1 {
        0
    } else {
        ((chunk_idx * lane_count) / num_chunks).min(lane_count - 1)
    }
}

/// Group chunk ranges into at most `max_lanes` contiguous byte ranges (keeps DB & DOM tiny even for 4K files).
fn compute_track_lanes(ranges: &[(u64, u64)], max_lanes: usize) -> Vec<(u64, u64)> {
    if ranges.is_empty() {
        return Vec::new();
    }
    let lane_count = ranges.len().min(max_lanes.max(1));
    let mut lanes = Vec::with_capacity(lane_count);
    for lane_idx in 0..lane_count {
        let mut first_start = None;
        let mut last_end = 0u64;
        for (c_idx, &(s, e)) in ranges.iter().enumerate() {
            if chunk_to_lane(c_idx, ranges.len(), lane_count) == lane_idx {
                if first_start.is_none() {
                    first_start = Some(s);
                }
                last_end = e;
            }
        }
        if let Some(s) = first_start {
            lanes.push((s, last_end));
        }
    }
    lanes
}

struct TrackPlan {
    total: u64,
    chunk_size: u64,
    ranges: Vec<(u64, u64)>,
    done: HashSet<usize>,
    lane_count: usize,
    lane_downloaded: Vec<u64>,
    lane_complete: Vec<bool>,
}

impl TrackPlan {
    fn from_disk(out_path: &Path, total: u64, max_lanes: usize) -> Self {
        let ranges = build_chunk_ranges(total, DIRECT_CHUNK_SIZE);
        let done = load_matching_chunk_state(out_path, total, DIRECT_CHUNK_SIZE);
        let lane_count = ranges.len().min(max_lanes.max(1)).max(1);
        let mut lane_downloaded = vec![0u64; lane_count];
        let mut lane_total_chunks = vec![0usize; lane_count];
        let mut lane_done_chunks = vec![0usize; lane_count];
        for (c_idx, &(s, e)) in ranges.iter().enumerate() {
            let lane = chunk_to_lane(c_idx, ranges.len(), lane_count);
            lane_total_chunks[lane] += 1;
            if done.contains(&c_idx) {
                lane_downloaded[lane] += e - s + 1;
                lane_done_chunks[lane] += 1;
            }
        }
        let lane_complete: Vec<bool> = (0..lane_count)
            .map(|l| lane_total_chunks[l] > 0 && lane_done_chunks[l] == lane_total_chunks[l])
            .collect();
        Self {
            total,
            chunk_size: DIRECT_CHUNK_SIZE,
            ranges,
            done,
            lane_count,
            lane_downloaded,
            lane_complete,
        }
    }

    fn for_subrange(total: u64, max_lanes: usize) -> Self {
        let lanes = max_lanes.max(1);
        let eff_chunk = if total >= 512 * 1024 {
            total
                .div_ceil(lanes as u64)
                .clamp(512 * 1024, DIRECT_CHUNK_SIZE)
        } else {
            total.max(1)
        };
        let ranges = build_chunk_ranges(total, eff_chunk);
        let lane_count = ranges.len().min(lanes).max(1);
        Self {
            total,
            chunk_size: eff_chunk,
            ranges,
            done: HashSet::new(),
            lane_count,
            lane_downloaded: vec![0u64; lane_count],
            lane_complete: vec![false; lane_count],
        }
    }

    #[cfg(test)]
    fn total_done_bytes(&self) -> u64 {
        self.lane_downloaded.iter().sum()
    }
}

async fn probe_track_range_size(
    client: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
) -> Result<Option<u64>, BarqBeamError> {
    let mut probe_req = client.get(url).header(reqwest::header::RANGE, "bytes=0-0");
    for (k, v) in headers {
        probe_req = probe_req.header(k.as_str(), v.as_str());
    }
    let Ok(probe_resp) = probe_req.send().await else {
        return Ok(None);
    };
    let status = probe_resp.status();
    if status.as_u16() == 403 || status.as_u16() == 410 {
        return Err(BarqBeamError::LinkExpired {
            status: status.as_u16(),
            url: url.to_string(),
        });
    }
    if status == reqwest::StatusCode::PARTIAL_CONTENT {
        let total = probe_resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.rsplit('/').next())
            .and_then(|s| s.trim().parse::<u64>().ok());
        return Ok(total);
    }
    Ok(None)
}

fn spawn_direct_progress_reporter(
    core: crate::BarqBeamCore,
    download_id: Uuid,
    lane_atomics: Vec<Arc<AtomicU64>>,
    total_size: Option<u64>,
    base_downloaded: u64,
    stop: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let started = std::time::Instant::now();
        let mut prev_lanes = vec![u64::MAX; lane_atomics.len()];
        let mut tick: u64 = 0;

        while !stop.load(Ordering::Acquire) {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            if stop.load(Ordering::Acquire) {
                break;
            }
            tick += 1;
            let persist_db = tick % 8 == 0;
            let mut sum = 0u64;
            let mut any_changed = false;

            for (idx, atom) in lane_atomics.iter().enumerate() {
                let cur = atom.load(Ordering::Relaxed);
                sum = sum.saturating_add(cur);
                if cur != prev_lanes[idx] {
                    prev_lanes[idx] = cur;
                    any_changed = true;
                    core.emit(CoreEvent::SegmentProgress {
                        download_id,
                        segment_index: idx as u32,
                        downloaded: cur,
                    });
                    if persist_db {
                        let _ = core
                            .download_manager
                            .db()
                            .update_segment_progress(download_id, idx as u32, cur, false)
                            .await;
                    }
                }
            }

            if any_changed {
                let elapsed = started.elapsed().as_secs_f64().max(0.2);
                let delta = sum.saturating_sub(base_downloaded);
                let speed = (delta as f64 / elapsed) as u64;
                let eta = total_size.and_then(|tot| {
                    if speed > 0 && tot > sum {
                        Some((tot - sum) / speed)
                    } else {
                        None
                    }
                });
                core.emit(CoreEvent::DownloadProgress {
                    id: download_id,
                    downloaded: sum,
                    total: total_size.map(|t| t.max(sum)),
                    speed,
                    eta,
                });
                if persist_db {
                    let _ = core
                        .download_manager
                        .db()
                        .update_download_progress(download_id, sum)
                        .await;
                }
            }
        }
    })
}

fn headers_vec_to_map(hdrs: &[(String, String)]) -> HashMap<String, String> {
    hdrs.iter().cloned().collect()
}

fn is_webm_itag(it: i32) -> bool {
    matches!(
        it,
        242..=248 | 271 | 272 | 278 | 302 | 303 | 308 | 313 | 315 | 249 | 250 | 251
    )
}

fn pick_refreshed_sabr_spec(
    orig: &crate::media::sabr::SabrStreamRequest,
    variants: &[MediaVariant],
) -> Option<crate::media::sabr::SabrStreamRequest> {
    let decoded: Vec<(&MediaVariant, crate::media::sabr::SabrStreamRequest)> = variants
        .iter()
        .filter_map(|v| crate::media::sabr::decode_sabr_url(&v.url).map(|s| (v, s)))
        .collect();
    if decoded.is_empty() {
        return None;
    }

    if let Some(ref orig_v) = orig.video {
        if let Some((_, spec)) = decoded
            .iter()
            .find(|(_, s)| s.video.as_ref().map(|v| v.itag) == Some(orig_v.itag))
        {
            return Some(spec.clone());
        }
        let want_webm = is_webm_itag(orig_v.itag);
        let want_container = if want_webm { "webm" } else { "mp4" };
        if let Some((_, spec)) = decoded.iter().find(|(v, s)| {
            s.video.is_some()
                && (v.container.as_deref() == Some(want_container)
                    || s.video.as_ref().map(|vf| is_webm_itag(vf.itag)) == Some(want_webm))
        }) {
            return Some(spec.clone());
        }
        if let Some((_, spec)) = decoded.iter().find(|(_, s)| s.video.is_some()) {
            return Some(spec.clone());
        }
    } else if let Some(ref orig_a) = orig.audio {
        if let Some((_, spec)) = decoded
            .iter()
            .find(|(v, s)| v.audio_only && s.audio.as_ref().map(|a| a.itag) == Some(orig_a.itag))
        {
            return Some(spec.clone());
        }
        let want_ext = if is_webm_itag(orig_a.itag) { "webm" } else { "m4a" };
        if let Some((_, spec)) = decoded
            .iter()
            .find(|(v, s)| v.audio_only && v.container.as_deref() == Some(want_ext) && s.audio.is_some())
        {
            return Some(spec.clone());
        }
        if let Some((_, spec)) = decoded.iter().find(|(v, s)| v.audio_only && s.audio.is_some()) {
            return Some(spec.clone());
        }
    }

    decoded.into_iter().next().map(|(_, s)| s)
}

fn pick_direct_variant_for_sabr<'a>(
    orig: &crate::media::sabr::SabrStreamRequest,
    variants: &'a [MediaVariant],
) -> Option<&'a MediaVariant> {
    let direct: Vec<&MediaVariant> = variants
        .iter()
        .filter(|v| !v.url.is_empty() && !crate::media::sabr::is_sabr_url(&v.url))
        .collect();
    if direct.is_empty() {
        return None;
    }

    if let Some(ref orig_v) = orig.video {
        let want_webm = is_webm_itag(orig_v.itag);
        let want_cont = if want_webm { "webm" } else { "mp4" };
        direct
            .iter()
            .copied()
            .find(|v| !v.audio_only && v.container.as_deref() == Some(want_cont))
            .or_else(|| direct.iter().copied().find(|v| !v.audio_only))
    } else if let Some(ref orig_a) = orig.audio {
        let want_ext = if is_webm_itag(orig_a.itag) { "webm" } else { "m4a" };
        direct
            .iter()
            .copied()
            .find(|v| v.audio_only && v.container.as_deref() == Some(want_ext))
            .or_else(|| direct.iter().copied().find(|v| v.audio_only))
    } else {
        direct.into_iter().next()
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
async fn download_direct_pair_or_single(
    core: &crate::BarqBeamCore,
    download_id: Uuid,
    client: &reqwest::Client,
    work_dir: &Path,
    desired_out_path: &Path,
    cur_v_url: &str,
    cur_a_url: Option<&str>,
    cur_headers: &[(String, String)],
    clip: Option<ClipRange>,
    audio_only: bool,
    subtitle: Option<&muxer::EmbeddedSubtitle>,
    shared_bytes: &Arc<AtomicU64>,
    total_bytes: &Arc<AtomicU64>,
    cancel_token: &AtomicBool,
) -> Result<(PathBuf, u64), BarqBeamError> {
    // When audio-only is active on a dual-track URL pair, fetch only the audio URL.
    let (eff_v_url, eff_a_url): (&str, Option<&str>) = if audio_only {
        if let Some(a_url) = cur_a_url {
            (a_url, None)
        } else {
            (cur_v_url, None)
        }
    } else {
        (cur_v_url, cur_a_url)
    };

    let needs_remux = eff_a_url.is_some()
        || clip.is_some()
        || audio_only
        || (subtitle.is_some() && !audio_only);
    let v_raw = if needs_remux {
        work_dir.join("video_track.bin")
    } else {
        desired_out_path.to_path_buf()
    };
    let a_raw = eff_a_url.map(|_| work_dir.join("audio_track.bin"));

    let max_workers = core
        .get_settings()
        .await
        .default_segments
        .clamp(1, 32) as usize;
    let adaptive = Arc::new(crate::engine::AdaptiveConcurrency::new(max_workers));

    // Fast remote byte-range Smart Clip (`sidx` subsegments or `moov` sample slice)
    // downloaded in parallel across multiple HTTP Range segments with live UI segment reporting.
    if let Some(c) = clip {
        if let (Some(a_url), Some(ref ap_path)) = (eff_a_url, &a_raw) {
            let a_probe_clip = ClipRange {
                start_sec: (c.start_sec - 15.0).max(0.0),
                end_sec: c.end_sec,
            };
            let (v_probe, a_probe) = tokio::try_join!(
                crate::media::clip::probe_ranged_mp4_clip(
                    client,
                    eff_v_url,
                    cur_headers,
                    c,
                    false,
                    false,
                ),
                crate::media::clip::probe_ranged_mp4_clip(
                    client,
                    a_url,
                    cur_headers,
                    a_probe_clip,
                    true,
                    false,
                ),
            )?;

            let v_sidx = match v_probe {
                crate::media::clip::RangedClipPlan::Sidx(sp) => Some(sp),
                _ => None,
            };
            let a_sidx = match a_probe {
                crate::media::clip::RangedClipPlan::Sidx(sp) => Some(sp),
                _ => None,
            };
            // Guarantee audio covers back to the video keyframe boundary so A/V and subtitles stay in sync.
            let a_sidx = match (&v_sidx, a_sidx) {
                (Some(v_sp), Some(a_sp)) if a_sp.base_sec > v_sp.base_sec + 0.05 => {
                    let exact_clip = ClipRange {
                        start_sec: v_sp.base_sec,
                        end_sec: c.end_sec,
                    };
                    match crate::media::clip::probe_ranged_mp4_clip(
                        client,
                        a_url,
                        cur_headers,
                        exact_clip,
                        true,
                        false,
                    )
                    .await?
                    {
                        crate::media::clip::RangedClipPlan::Sidx(sp) => Some(sp),
                        _ => Some(a_sp),
                    }
                }
                (_, other) => other,
            };

            if v_sidx.is_some() || a_sidx.is_some() {
                let (v_plan, v_remote_off, v_file_off, v_preserve, v_base, v_fallback_sz) =
                    if let Some(sp) = v_sidx {
                        let len = sp.dl_end - sp.dl_start + 1;
                        let init_len = sp.init_bytes.len() as u64;
                        tokio::fs::write(&v_raw, &sp.init_bytes).await?;
                        (
                            Some(TrackPlan::for_subrange(len, max_workers)),
                            sp.dl_start,
                            init_len,
                            true,
                            sp.base_sec,
                            None,
                        )
                    } else {
                        let sz = probe_track_range_size(client, eff_v_url, cur_headers).await?;
                        let plan = sz
                            .filter(|&s| s >= DIRECT_MIN_RANGE_SIZE)
                            .map(|s| TrackPlan::from_disk(&v_raw, s, max_workers));
                        (plan, 0, 0, false, 0.0, sz)
                    };

                let (a_plan, a_remote_off, a_file_off, a_preserve, a_base, a_fallback_sz) =
                    if let Some(sp) = a_sidx {
                        let len = sp.dl_end - sp.dl_start + 1;
                        let a_lanes = if len >= 8 * 1024 * 1024 { 2 } else { 1 };
                        let init_len = sp.init_bytes.len() as u64;
                        tokio::fs::write(ap_path, &sp.init_bytes).await?;
                        (
                            Some(TrackPlan::for_subrange(len, a_lanes)),
                            sp.dl_start,
                            init_len,
                            true,
                            sp.base_sec,
                            None,
                        )
                    } else {
                        let sz = probe_track_range_size(client, a_url, cur_headers).await?;
                        let plan = sz
                            .filter(|&s| s >= DIRECT_MIN_RANGE_SIZE)
                            .map(|s| TrackPlan::from_disk(ap_path, s, 1));
                        (plan, 0, 0, false, 0.0, sz)
                    };

                let mut segments: Vec<Segment> = Vec::new();
                let mut lane_atomics: Vec<Arc<AtomicU64>> = Vec::new();

                let v_offset = if let Some(ref vp) = v_plan {
                    let v_lanes = compute_track_lanes(&vp.ranges, vp.lane_count);
                    for (i, &(s, e)) in v_lanes.iter().enumerate() {
                        let done_b = vp.lane_downloaded.get(i).copied().unwrap_or(0);
                        let comp = vp.lane_complete.get(i).copied().unwrap_or(false);
                        segments.push(Segment {
                            index: i as u32,
                            start: s,
                            end: e,
                            downloaded: done_b,
                            complete: comp,
                        });
                        lane_atomics.push(Arc::new(AtomicU64::new(done_b)));
                    }
                    vp.total
                } else {
                    0
                };

                let a_lane_idx = segments.len();
                if let Some(ref ap) = a_plan {
                    let a_lanes = compute_track_lanes(&ap.ranges, ap.lane_count);
                    for (i, &(s, e)) in a_lanes.iter().enumerate() {
                        let done_b = ap.lane_downloaded.get(i).copied().unwrap_or(0);
                        let comp = ap.lane_complete.get(i).copied().unwrap_or(false);
                        segments.push(Segment {
                            index: (a_lane_idx + i) as u32,
                            start: v_offset + s,
                            end: v_offset + e,
                            downloaded: done_b,
                            complete: comp,
                        });
                        lane_atomics.push(Arc::new(AtomicU64::new(done_b)));
                    }
                }

                let known_total = match (&v_plan, &a_plan) {
                    (Some(vp), Some(ap)) => Some(vp.total + ap.total),
                    (Some(vp), None) => a_fallback_sz.map(|s| vp.total + s).or(Some(vp.total)),
                    (None, Some(ap)) => v_fallback_sz.map(|s| s + ap.total).or(Some(ap.total)),
                    (None, None) => None,
                };
                let base_downloaded: u64 =
                    lane_atomics.iter().map(|a| a.load(Ordering::Relaxed)).sum();
                if let Some(kt) = known_total {
                    total_bytes.store(kt, Ordering::Relaxed);
                }
                shared_bytes.store(base_downloaded, Ordering::Relaxed);

                if !segments.is_empty() {
                    if let Ok(Some(mut dl)) =
                        core.download_manager.db().load_download(download_id).await
                    {
                        dl.size = known_total.or(dl.size);
                        dl.downloaded = base_downloaded;
                        dl.supports_range = true;
                        dl.segments = segments.clone();
                        let _ = core.download_manager.db().upsert_download(&dl).await;
                        core.emit(CoreEvent::DownloadUpdated { download: dl });
                    }
                    core.emit(CoreEvent::DownloadProgress {
                        id: download_id,
                        downloaded: base_downloaded,
                        total: known_total,
                        speed: 0,
                        eta: None,
                    });
                }

                let stop_reporter = Arc::new(AtomicBool::new(false));
                let reporter = (!lane_atomics.is_empty()).then(|| {
                    spawn_direct_progress_reporter(
                        core.clone(),
                        download_id,
                        lane_atomics.clone(),
                        known_total,
                        base_downloaded,
                        stop_reporter.clone(),
                    )
                });

                let v_lane_atomics: Vec<Arc<AtomicU64>> = lane_atomics[..a_lane_idx].to_vec();
                let a_lane_atomics: Vec<Arc<AtomicU64>> = lane_atomics[a_lane_idx..].to_vec();

                let transfer_res: Result<(), BarqBeamError> = async {
                    let v_fut = async {
                        if let Some(vp) = v_plan {
                            download_range_slice_parallel(
                                core,
                                download_id,
                                client,
                                eff_v_url,
                                &v_raw,
                                vp,
                                0,
                                &v_lane_atomics,
                                adaptive.clone(),
                                cur_headers,
                                cancel_token,
                                v_remote_off,
                                v_file_off,
                                v_preserve,
                            )
                            .await
                            .map(|_| ())
                        } else {
                            download_single_track_file(
                                core,
                                download_id,
                                client,
                                eff_v_url,
                                &v_raw,
                                cur_headers,
                                shared_bytes,
                                total_bytes,
                                cancel_token,
                            )
                            .await
                            .map(|_| ())
                        }
                    };
                    let a_fut = async {
                        if let Some(ap) = a_plan {
                            download_range_slice_parallel(
                                core,
                                download_id,
                                client,
                                a_url,
                                ap_path,
                                ap,
                                a_lane_idx as u32,
                                &a_lane_atomics,
                                adaptive.clone(),
                                cur_headers,
                                cancel_token,
                                a_remote_off,
                                a_file_off,
                                a_preserve,
                            )
                            .await
                            .map(|_| ())
                        } else {
                            download_single_track_file(
                                core,
                                download_id,
                                client,
                                a_url,
                                ap_path,
                                cur_headers,
                                shared_bytes,
                                total_bytes,
                                cancel_token,
                            )
                            .await
                            .map(|_| ())
                        }
                    };
                    tokio::try_join!(v_fut, a_fut)?;
                    Ok(())
                }
                .await;

                stop_reporter.store(true, Ordering::Release);
                if let Some(rep) = reporter {
                    rep.abort();
                    let _ = rep.await;
                }

                transfer_res?;

                let out_target = desired_out_path.to_path_buf();
                let ap_owned = ap_path.clone();
                let sub_owned = subtitle.cloned();
                let final_path = tokio::task::spawn_blocking(move || {
                    muxer::mux_streams_with_subtitles(
                        &v_raw,
                        Some(&ap_owned),
                        &out_target,
                        v_base,
                        a_base,
                        Some(c),
                        audio_only,
                        sub_owned.as_ref(),
                        0.0,
                    )
                })
                .await
                .map_err(|e| BarqBeamError::Unknown(format!("Remux task panicked: {}", e)))??;
                let final_size = tokio::fs::metadata(&final_path).await?.len();
                return Ok((final_path, final_size));
            }
        } else {
            let clip_plan = crate::media::clip::probe_ranged_mp4_clip(
                client,
                eff_v_url,
                cur_headers,
                c,
                audio_only,
                true,
            )
            .await?;

            match clip_plan {
                crate::media::clip::RangedClipPlan::Sidx(sp) => {
                    let len = sp.dl_end - sp.dl_start + 1;
                    let init_len = sp.init_bytes.len() as u64;
                    tokio::fs::write(&v_raw, &sp.init_bytes).await?;

                    let v_plan = TrackPlan::for_subrange(len, max_workers);
                    let v_lanes = compute_track_lanes(&v_plan.ranges, v_plan.lane_count);
                    let mut segments: Vec<Segment> = Vec::with_capacity(v_lanes.len());
                    let mut lane_atomics: Vec<Arc<AtomicU64>> = Vec::with_capacity(v_lanes.len());
                    for (i, &(s, e)) in v_lanes.iter().enumerate() {
                        segments.push(Segment {
                            index: i as u32,
                            start: s,
                            end: e,
                            downloaded: 0,
                            complete: false,
                        });
                        lane_atomics.push(Arc::new(AtomicU64::new(0)));
                    }

                    total_bytes.store(len, Ordering::Relaxed);
                    shared_bytes.store(0, Ordering::Relaxed);

                    if let Ok(Some(mut dl)) =
                        core.download_manager.db().load_download(download_id).await
                    {
                        dl.size = Some(len);
                        dl.downloaded = 0;
                        dl.supports_range = true;
                        dl.segments = segments;
                        let _ = core.download_manager.db().upsert_download(&dl).await;
                        core.emit(CoreEvent::DownloadUpdated { download: dl });
                    }
                    core.emit(CoreEvent::DownloadProgress {
                        id: download_id,
                        downloaded: 0,
                        total: Some(len),
                        speed: 0,
                        eta: None,
                    });

                    let stop_reporter = Arc::new(AtomicBool::new(false));
                    let reporter = spawn_direct_progress_reporter(
                        core.clone(),
                        download_id,
                        lane_atomics.clone(),
                        Some(len),
                        0,
                        stop_reporter.clone(),
                    );

                    let transfer_res = download_range_slice_parallel(
                        core,
                        download_id,
                        client,
                        eff_v_url,
                        &v_raw,
                        v_plan,
                        0,
                        &lane_atomics,
                        adaptive.clone(),
                        cur_headers,
                        cancel_token,
                        sp.dl_start,
                        init_len,
                        true,
                    )
                    .await;

                    stop_reporter.store(true, Ordering::Release);
                    reporter.abort();
                    let _ = reporter.await;

                    transfer_res?;

                    let out_target = desired_out_path.to_path_buf();
                    let sub_owned = subtitle.cloned();
                    let final_path = tokio::task::spawn_blocking(move || {
                        muxer::mux_streams_with_subtitles(
                            &v_raw,
                            None,
                            &out_target,
                            sp.base_sec,
                            0.0,
                            Some(c),
                            audio_only,
                            sub_owned.as_ref(),
                            0.0,
                        )
                    })
                    .await
                    .map_err(|e| BarqBeamError::Unknown(format!("Remux task panicked: {}", e)))??;
                    let final_size = tokio::fs::metadata(&final_path).await?.len();
                    return Ok((final_path, final_size));
                }
                crate::media::clip::RangedClipPlan::Moov(mut mp) => {
                    let len = mp.dl_end - mp.dl_start + 1;
                    let raw_tmp = v_raw.with_extension("clipraw.bin");
                    let v_plan = TrackPlan::for_subrange(len, max_workers);
                    let v_lanes = compute_track_lanes(&v_plan.ranges, v_plan.lane_count);
                    let mut segments: Vec<Segment> = Vec::with_capacity(v_lanes.len());
                    let mut lane_atomics: Vec<Arc<AtomicU64>> = Vec::with_capacity(v_lanes.len());
                    for (i, &(s, e)) in v_lanes.iter().enumerate() {
                        segments.push(Segment {
                            index: i as u32,
                            start: s,
                            end: e,
                            downloaded: 0,
                            complete: false,
                        });
                        lane_atomics.push(Arc::new(AtomicU64::new(0)));
                    }

                    total_bytes.store(len, Ordering::Relaxed);
                    shared_bytes.store(0, Ordering::Relaxed);

                    if let Ok(Some(mut dl)) =
                        core.download_manager.db().load_download(download_id).await
                    {
                        dl.size = Some(len);
                        dl.downloaded = 0;
                        dl.supports_range = true;
                        dl.segments = segments;
                        let _ = core.download_manager.db().upsert_download(&dl).await;
                        core.emit(CoreEvent::DownloadUpdated { download: dl });
                    }
                    core.emit(CoreEvent::DownloadProgress {
                        id: download_id,
                        downloaded: 0,
                        total: Some(len),
                        speed: 0,
                        eta: None,
                    });

                    let stop_reporter = Arc::new(AtomicBool::new(false));
                    let reporter = spawn_direct_progress_reporter(
                        core.clone(),
                        download_id,
                        lane_atomics.clone(),
                        Some(len),
                        0,
                        stop_reporter.clone(),
                    );

                    let transfer_res = download_range_slice_parallel(
                        core,
                        download_id,
                        client,
                        eff_v_url,
                        &raw_tmp,
                        v_plan,
                        0,
                        &lane_atomics,
                        adaptive.clone(),
                        cur_headers,
                        cancel_token,
                        mp.dl_start,
                        0,
                        false,
                    )
                    .await;

                    stop_reporter.store(true, Ordering::Release);
                    reporter.abort();
                    let _ = reporter.await;

                    if let Err(e) = transfer_res {
                        let _ = tokio::fs::remove_file(&raw_tmp).await;
                        return Err(e);
                    }

                    let dl_start = mp.dl_start;
                    for t in &mut mp.tracks {
                        for s in &mut t.samples {
                            s.offset = s.offset.saturating_sub(dl_start);
                        }
                    }

                    let target_ext = if audio_only { "m4a" } else { "mp4" };
                    let target_final = desired_out_path.with_extension(target_ext);
                    if let Some(parent) = target_final.parent() {
                        tokio::fs::create_dir_all(parent).await?;
                    }

                    let sub_opt = subtitle.filter(|_| !audio_only).cloned();
                    let clipped_tmp = sub_opt.as_ref().map(|_| v_raw.with_extension("clipped.mp4"));
                    let write_target = clipped_tmp.clone().unwrap_or_else(|| target_final.clone());
                    let raw_tmp_c = raw_tmp.clone();
                    let tracks = mp.tracks;
                    let anchor_sec = mp.anchor_sec;
                    let target_final_c = target_final.clone();

                    let mux_res = tokio::task::spawn_blocking(move || {
                        muxer::mp4_muxer::write_muxed_mp4(
                            &[raw_tmp_c.as_path()],
                            &tracks,
                            &write_target,
                        )?;
                        if let Some(sub_owned) = sub_opt {
                            muxer::mux_streams_with_subtitles(
                                &write_target,
                                None,
                                &target_final_c,
                                0.0,
                                0.0,
                                None,
                                false,
                                Some(&sub_owned),
                                anchor_sec,
                            )?;
                        }
                        Ok::<(), BarqBeamError>(())
                    })
                    .await
                    .map_err(|e| BarqBeamError::Unknown(format!("Remux task panicked: {}", e)));

                    let _ = tokio::fs::remove_file(&raw_tmp).await;
                    if let Some(ct) = clipped_tmp {
                        let _ = tokio::fs::remove_file(&ct).await;
                    }
                    mux_res??;

                    let final_size = tokio::fs::metadata(&target_final).await?.len();
                    return Ok((target_final, final_size));
                }
                crate::media::clip::RangedClipPlan::FallbackFullDownload => {}
            }
        }
    }

    // Probe Range support & sizes upfront so both UI windows show fixed logical segments
    // (<= user's default_segments for video + 1 audio lane) and resume skips completed 4 MiB chunks.
    let v_size = probe_track_range_size(client, eff_v_url, cur_headers).await?;
    let a_size = match eff_a_url {
        Some(a_url) => probe_track_range_size(client, a_url, cur_headers).await?,
        None => None,
    };

    let v_plan = v_size
        .filter(|&sz| sz >= DIRECT_MIN_RANGE_SIZE)
        .map(|sz| TrackPlan::from_disk(&v_raw, sz, max_workers));
    let a_plan = match (a_raw.as_deref(), a_size) {
        (Some(ap), Some(sz)) if sz >= DIRECT_MIN_RANGE_SIZE => Some(TrackPlan::from_disk(ap, sz, 1)),
        _ => None,
    };

    let finish_direct_output =
        |v_raw_p: PathBuf, a_raw_opt: Option<PathBuf>, out_target: PathBuf| async move {
            if needs_remux {
                let kind = muxer::detect_container_from_file(&v_raw_p)?;
                if kind == muxer::MuxInputKind::Unknown
                    && a_raw_opt.is_none()
                    && clip.is_none()
                    && audio_only
                {
                    if v_raw_p != out_target {
                        if tokio::fs::rename(&v_raw_p, &out_target).await.is_err() {
                            tokio::fs::copy(&v_raw_p, &out_target).await?;
                        }
                    }
                    let final_size = tokio::fs::metadata(&out_target).await?.len();
                    return Ok((out_target, final_size));
                }
                let sub_owned = subtitle.cloned();
                let final_path = tokio::task::spawn_blocking(move || {
                    muxer::mux_streams_with_subtitles(
                        &v_raw_p,
                        a_raw_opt.as_deref(),
                        &out_target,
                        0.0,
                        0.0,
                        clip,
                        audio_only,
                        sub_owned.as_ref(),
                        0.0,
                    )
                })
                .await
                .map_err(|e| BarqBeamError::Unknown(format!("Remux task panicked: {}", e)))??;
                let final_size = tokio::fs::metadata(&final_path).await?.len();
                Ok((final_path, final_size))
            } else {
                let final_size = tokio::fs::metadata(&out_target).await?.len();
                Ok((out_target, final_size))
            }
        };

    if v_plan.is_some() || a_plan.is_some() {
        let mut segments: Vec<Segment> = Vec::new();
        let mut lane_atomics: Vec<Arc<AtomicU64>> = Vec::new();

        let v_offset = if let Some(ref vp) = v_plan {
            let v_lanes = compute_track_lanes(&vp.ranges, max_workers);
            for (i, &(s, e)) in v_lanes.iter().enumerate() {
                let done_b = vp.lane_downloaded.get(i).copied().unwrap_or(0);
                let comp = vp.lane_complete.get(i).copied().unwrap_or(false);
                segments.push(Segment {
                    index: i as u32,
                    start: s,
                    end: e,
                    downloaded: done_b,
                    complete: comp,
                });
                lane_atomics.push(Arc::new(AtomicU64::new(done_b)));
            }
            vp.total
        } else {
            0
        };

        let a_lane_idx = segments.len();
        if let Some(ref ap) = a_plan {
            let done_b = ap.lane_downloaded.first().copied().unwrap_or(0);
            let comp = ap.lane_complete.first().copied().unwrap_or(false);
            segments.push(Segment {
                index: a_lane_idx as u32,
                start: v_offset,
                end: v_offset + ap.total.saturating_sub(1),
                downloaded: done_b,
                complete: comp,
            });
            lane_atomics.push(Arc::new(AtomicU64::new(done_b)));
        }

        let known_total = match (&v_plan, &a_plan) {
            (Some(vp), Some(ap)) => Some(vp.total + ap.total),
            (Some(vp), None) if eff_a_url.is_none() => Some(vp.total),
            (Some(vp), None) => a_size.map(|as_| vp.total + as_).or(Some(vp.total)),
            (None, Some(ap)) => v_size.map(|vs_| vs_ + ap.total).or(Some(ap.total)),
            (None, None) => None,
        };
        let base_downloaded: u64 = lane_atomics.iter().map(|a| a.load(Ordering::Relaxed)).sum();
        if let Some(kt) = known_total {
            total_bytes.store(kt, Ordering::Relaxed);
        }
        shared_bytes.store(base_downloaded, Ordering::Relaxed);

        if let Ok(Some(mut dl)) = core.download_manager.db().load_download(download_id).await {
            dl.size = known_total.or(dl.size);
            dl.downloaded = base_downloaded;
            dl.supports_range = true;
            dl.segments = segments.clone();
            let _ = core.download_manager.db().upsert_download(&dl).await;
            core.emit(CoreEvent::DownloadUpdated { download: dl });
        }
        core.emit(CoreEvent::DownloadProgress {
            id: download_id,
            downloaded: base_downloaded,
            total: known_total,
            speed: 0,
            eta: None,
        });

        let stop_reporter = Arc::new(AtomicBool::new(false));
        let reporter = spawn_direct_progress_reporter(
            core.clone(),
            download_id,
            lane_atomics.clone(),
            known_total,
            base_downloaded,
            stop_reporter.clone(),
        );

        let v_lane_atomics: Vec<Arc<AtomicU64>> = lane_atomics[..a_lane_idx].to_vec();
        let a_lane_atomics: Vec<Arc<AtomicU64>> = lane_atomics[a_lane_idx..].to_vec();

        let transfer_res: Result<(), BarqBeamError> = async {
            if let (Some(a_url), Some(ap_path)) = (eff_a_url, a_raw.as_deref()) {
                let v_fut = async {
                    if let Some(vp) = v_plan {
                        download_track_ranged_parallel(
                            core,
                            download_id,
                            client,
                            eff_v_url,
                            &v_raw,
                            vp,
                            0,
                            &v_lane_atomics,
                            adaptive.clone(),
                            cur_headers,
                            cancel_token,
                        )
                        .await
                        .map(|_| ())
                    } else {
                        download_single_track_file(
                            core,
                            download_id,
                            client,
                            eff_v_url,
                            &v_raw,
                            cur_headers,
                            shared_bytes,
                            total_bytes,
                            cancel_token,
                        )
                        .await
                        .map(|_| ())
                    }
                };
                let a_fut = async {
                    if let Some(ap) = a_plan {
                        download_track_ranged_parallel(
                            core,
                            download_id,
                            client,
                            a_url,
                            ap_path,
                            ap,
                            a_lane_idx as u32,
                            &a_lane_atomics,
                            adaptive.clone(),
                            cur_headers,
                            cancel_token,
                        )
                        .await
                        .map(|_| ())
                    } else {
                        download_single_track_file(
                            core,
                            download_id,
                            client,
                            a_url,
                            ap_path,
                            cur_headers,
                            shared_bytes,
                            total_bytes,
                            cancel_token,
                        )
                        .await
                        .map(|_| ())
                    }
                };
                tokio::try_join!(v_fut, a_fut)?;
                Ok(())
            } else if let Some(vp) = v_plan {
                download_track_ranged_parallel(
                    core,
                    download_id,
                    client,
                    eff_v_url,
                    &v_raw,
                    vp,
                    0,
                    &v_lane_atomics,
                    adaptive.clone(),
                    cur_headers,
                    cancel_token,
                )
                .await
                .map(|_| ())
            } else {
                Ok(())
            }
        }
        .await;

        stop_reporter.store(true, Ordering::Release);
        reporter.abort();
        let _ = reporter.await;

        transfer_res?;

        return finish_direct_output(v_raw, a_raw, desired_out_path.to_path_buf()).await;
    }

    // Fallback: server does not support Range (or tracks are < 1 MiB)
    if let (Some(a_url), Some(ref ap_path)) = (eff_a_url, &a_raw) {
        tokio::try_join!(
            download_single_track_file(
                core,
                download_id,
                client,
                eff_v_url,
                &v_raw,
                cur_headers,
                shared_bytes,
                total_bytes,
                cancel_token
            ),
            download_single_track_file(
                core,
                download_id,
                client,
                a_url,
                ap_path,
                cur_headers,
                shared_bytes,
                total_bytes,
                cancel_token
            )
        )?;

        finish_direct_output(v_raw, a_raw, desired_out_path.to_path_buf()).await
    } else {
        download_single_track_file(
            core,
            download_id,
            client,
            eff_v_url,
            &v_raw,
            cur_headers,
            shared_bytes,
            total_bytes,
            cancel_token,
        )
        .await?;
        finish_direct_output(v_raw, None, desired_out_path.to_path_buf()).await
    }
}

pub fn is_dash_url(url: &str) -> bool {
    let path = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    path.ends_with(".mpd") || path.contains(".mpd/")
}

pub fn sanitize_media_filename(
    provided: Option<String>,
    page_title: Option<&str>,
    master_url: &str,
    quality_label: &str,
    default_ext: &str,
) -> String {
    let cleaned = provided.and_then(|f| {
        let lower = f.to_lowercase();
        let stem = lower
            .trim_end_matches(".ts")
            .trim_end_matches(".mp4")
            .trim_end_matches(".webm")
            .trim_end_matches(".m3u8")
            .trim_end_matches(".mpd");
        if lower.ends_with(".m3u8")
            || lower.ends_with(".mpd")
            || stem == "master"
            || stem == "index"
            || stem == "playlist"
            || stem == "video"
            || stem.is_empty()
        {
            None
        } else {
            Some(f)
        }
    });

    let quality_suffix = if !quality_label.is_empty()
        && !quality_label.eq_ignore_ascii_case("default")
        && !quality_label.eq_ignore_ascii_case("unknown")
        && !quality_label.eq_ignore_ascii_case("direct")
    {
        format!(" [{}]", quality_label)
    } else {
        String::new()
    };

    let base = cleaned.unwrap_or_else(|| {
        if let Some(title) = page_title {
            let sanitized: String = title
                .chars()
                .map(|c| if "/\\:*?\"<>|".contains(c) { '_' } else { c })
                .collect();
            let sanitized = sanitized.trim().to_string();
            if !sanitized.is_empty() && sanitized.len() <= 200 {
                return format!("{}{}.{}", sanitized, quality_suffix, default_ext);
            }
        }
        if let Ok(u) = Url::parse(master_url) {
            if let Some(segments) = u.path_segments() {
                for &seg in segments.collect::<Vec<_>>().iter().rev() {
                    let lower = seg.to_lowercase();
                    if lower.ends_with(".m3u8")
                        || lower.ends_with(".mpd")
                        || lower == "hls"
                        || lower == "dash"
                        || seg.is_empty()
                    {
                        continue;
                    }
                    if lower.ends_with(".mp4") || lower.ends_with(".webm") {
                        return seg.to_string();
                    }
                    return format!("{}.{}", seg, default_ext);
                }
            }
        }
        format!("video.{}", default_ext)
    });

    let raw_out = if base.ends_with(".mp4")
        || base.ends_with(".webm")
        || base.ends_with(".m4a")
        || base.to_ascii_lowercase().ends_with(&format!(".{}", default_ext.to_ascii_lowercase()))
    {
        base
    } else {
        format!(
            "{}.{}",
            base.trim_end_matches(".m3u8")
                .trim_end_matches(".mpd")
                .trim_end_matches(".ts"),
            default_ext
        )
    };

    let sanitized: String = raw_out
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                || (c as u32) < 32
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = sanitized.trim().trim_end_matches(['.', ' ']);
    let (stem, ext) = match trimmed.rsplit_once('.') {
        Some((s, e)) if !e.is_empty() && e.len() <= 8 => {
            (s.trim_end_matches(['.', ' ']), format!(".{}", e))
        }
        _ => (trimmed, format!(".{}", default_ext)),
    };
    let clean_stem: String = if stem.chars().count() > 180 {
        stem.chars()
            .take(180)
            .collect::<String>()
            .trim_end_matches(['.', ' '])
            .to_string()
    } else {
        stem.to_string()
    };
    let final_stem = if clean_stem.is_empty() {
        "video"
    } else {
        clean_stem.as_str()
    };
    format!("{}{}", final_stem, ext)
}

/// Resolve variant + segment specifications for HLS, DASH, or Direct Dual-Track streams,
/// applying optional Smart Clip segment filtering and Audio-Only extraction routing.
#[allow(clippy::too_many_arguments)]
pub async fn prepare_media_plan(
    http_client: &reqwest::Client,
    master_url: &str,
    protocol: MediaProtocol,
    explicit_audio_url: Option<String>,
    variant_index: Option<usize>,
    filename: Option<String>,
    page_title: Option<String>,
    cookies: Option<String>,
    referrer: Option<String>,
    headers: Option<HashMap<String, String>>,
    clip: Option<ClipRange>,
    audio_only: bool,
) -> Result<
    (
        String,
        Vec<(String, String)>,
        Vec<MediaSegmentSpec>,
        Option<Vec<MediaSegmentSpec>>,
        f64,
        f64,
    ),
    BarqBeamError,
> {
    let detected = barqbeam_types::DetectedMedia {
        id: Uuid::new_v4().to_string(),
        page_url: referrer.clone().unwrap_or_default(),
        page_title: page_title.clone(),
        master_url: master_url.to_string(),
        protocol,
        variants: vec![],
        audio_tracks: vec![],
        mime_type: None,
        filename: filename.clone(),
        duration: None,
        thumbnail: None,
        cookies,
        referrer,
        headers,
    };

    let resolver = MediaResolver::new(http_client.clone());
    let extra_headers = resolver.build_headers(&detected);

    if crate::media::sabr::is_sabr_url(master_url) {
        let sabr_spec = crate::media::sabr::decode_sabr_url(master_url).ok_or_else(|| {
            BarqBeamError::InvalidUrl("Invalid BarqBeam SABR media descriptor".to_string())
        })?;
        let (default_ext, quality_lbl) = if audio_only {
            let ext = if sabr_spec
                .audio
                .as_ref()
                .or(sabr_spec.video.as_ref())
                .is_some_and(|f| is_webm_itag(f.itag))
            {
                "webm"
            } else {
                "m4a"
            };
            (ext, "Audio")
        } else {
            match (&sabr_spec.video, &sabr_spec.audio) {
                (Some(v), _) if is_webm_itag(v.itag) => ("webm", ""),
                (Some(_), _) => ("mp4", ""),
                (None, Some(a)) if is_webm_itag(a.itag) => ("webm", "Audio"),
                (None, Some(_)) => ("m4a", "Audio"),
                (None, None) => ("mp4", ""),
            }
        };
        let mut out_filename = sanitize_media_filename(
            filename,
            page_title.as_deref(),
            master_url,
            quality_lbl,
            default_ext,
        );
        if let Some(c) = clip {
            out_filename = crate::media::apply_clip_suffix(&out_filename, c);
        }
        return Ok((
            out_filename,
            extra_headers,
            vec![MediaSegmentSpec::plain(master_url.to_string())],
            None,
            0.0,
            0.0,
        ));
    }

    if crate::media::mega::is_mega_url(master_url) {
        let mega_link = crate::media::mega::parse_mega_url(master_url)
            .ok_or_else(|| BarqBeamError::InvalidUrl("Invalid MEGA link".to_string()))?;
        let cleaned_provided = filename.filter(|f| {
            let low = f.trim().to_ascii_lowercase();
            !low.is_empty()
                && low != "video"
                && low != "video.mp4"
                && low != "mega video"
                && low != "mega video.mp4"
        });
        let mega_filename = if cleaned_provided.is_some() {
            None
        } else {
            crate::media::mega::fetch_mega_metadata(http_client, &mega_link)
                .await
                .ok()
                .and_then(|info| info.filename)
        };
        let effective_name = cleaned_provided.or(mega_filename);
        let default_ext: String = effective_name
            .as_deref()
            .and_then(|n| n.rsplit_once('.'))
            .map(|(_, e)| e)
            .filter(|e| !e.is_empty() && e.len() <= 8)
            .unwrap_or("mp4")
            .to_string();
        let mut out_filename = sanitize_media_filename(
            effective_name,
            page_title.as_deref(),
            master_url,
            "",
            &default_ext,
        );
        if let Some(c) = clip {
            out_filename = crate::media::apply_clip_suffix(&out_filename, c);
        }
        return Ok((
            out_filename,
            extra_headers,
            vec![MediaSegmentSpec::plain(master_url.to_string())],
            None,
            0.0,
            0.0,
        ));
    }

    let variants = resolver.resolve(&detected).await?;
    if variants.is_empty() {
        return Err(BarqBeamError::InvalidOperation(
            "No variants found in media stream".to_string(),
        ));
    }

    let chosen = variant_index
        .and_then(|idx| variants.get(idx))
        .unwrap_or(&variants[0])
        .clone();

    let companion_audio_url = explicit_audio_url.or_else(|| chosen.audio_url.clone());

    let (video_specs, audio_specs_opt, v_base_sec, a_base_sec) =
        if protocol == MediaProtocol::Direct {
            if audio_only {
                let target_url = if chosen.audio_only {
                    chosen.url.clone()
                } else {
                    companion_audio_url.clone().unwrap_or_else(|| chosen.url.clone())
                };
                (vec![MediaSegmentSpec::plain(target_url)], None, 0.0, 0.0)
            } else {
                let v_specs = vec![MediaSegmentSpec::plain(chosen.url.clone())];
                let a_specs = companion_audio_url
                    .as_ref()
                    .map(|au| vec![MediaSegmentSpec::plain(au.clone())]);
                (v_specs, a_specs, 0.0, 0.0)
            }
        } else if audio_only && !chosen.audio_only && companion_audio_url.is_some() {
            let au = companion_audio_url.as_ref().expect("checked is_some");
            let aud_variant = MediaVariant {
                url: au.clone(),
                label: "Audio".to_string(),
                width: None,
                height: None,
                bandwidth: None,
                codecs: chosen.audio_codecs.clone(),
                audio_only: true,
                estimated_size: None,
                audio_url: None,
                audio_codecs: None,
                container: chosen.container.clone(),
            };
            let raw_segs = resolver
                .get_rich_segments_for_url(protocol, &aud_variant, &extra_headers)
                .await?;
            if raw_segs.is_empty() {
                return Err(BarqBeamError::InvalidOperation(
                    "No segments found in audio playlist".to_string(),
                ));
            }
            if let Some(c) = clip {
                let (kept, base) = crate::media::filter_segments_for_clip(raw_segs, c)?;
                (kept, None, base, 0.0)
            } else {
                (raw_segs, None, 0.0, 0.0)
            }
        } else {
            let raw_v_specs = resolver
                .get_rich_segments_for_url(protocol, &chosen, &extra_headers)
                .await?;
            if raw_v_specs.is_empty() {
                return Err(BarqBeamError::InvalidOperation(
                    "No segments found in media playlist".to_string(),
                ));
            }

            let raw_a_specs = if let Some(ref au) = companion_audio_url {
                let aud_variant = MediaVariant {
                    url: au.clone(),
                    label: "Audio".to_string(),
                    width: None,
                    height: None,
                    bandwidth: None,
                    codecs: chosen.audio_codecs.clone(),
                    audio_only: true,
                    estimated_size: None,
                    audio_url: None,
                    audio_codecs: None,
                    container: chosen.container.clone(),
                };
                match resolver
                    .get_rich_segments_for_url(protocol, &aud_variant, &extra_headers)
                    .await
                {
                    Ok(segs) if !segs.is_empty() => Some(segs),
                    Ok(_) => None,
                    Err(e) => {
                        tracing::warn!("[Media] Failed resolving companion audio ({}): {}", au, e);
                        None
                    }
                }
            } else {
                None
            };

            if let Some(c) = clip {
                let (v_kept, vb) = crate::media::filter_segments_for_clip(raw_v_specs, c)?;
                let (a_kept, ab) = match raw_a_specs {
                    Some(asegs) => {
                        let a_clip = ClipRange {
                            start_sec: vb.min(c.start_sec),
                            end_sec: c.end_sec,
                        };
                        let (ak, ab) = crate::media::filter_segments_for_clip(asegs, a_clip)?;
                        (Some(ak), ab)
                    }
                    None => (None, 0.0),
                };
                (v_kept, a_kept, vb, ab)
            } else {
                (raw_v_specs, raw_a_specs, 0.0, 0.0)
            }
        };

    let lower_u = master_url.to_ascii_lowercase();
    let is_webm = chosen.container.as_deref() == Some("webm")
        || lower_u.contains(".webm")
        || lower_u.contains("mime=video%2fwebm")
        || lower_u.contains("mime=audio%2fwebm");
    let default_ext = if audio_only {
        if is_webm {
            "webm"
        } else {
            "m4a"
        }
    } else if chosen.audio_only && chosen.container.as_deref() == Some("m4a") {
        "m4a"
    } else if is_webm {
        "webm"
    } else {
        "mp4"
    };

    let mut out_filename = sanitize_media_filename(
        filename,
        page_title.as_deref(),
        master_url,
        &chosen.label,
        default_ext,
    );
    if audio_only && out_filename.to_ascii_lowercase().ends_with(".mp4") {
        out_filename = format!("{}.m4a", &out_filename[..out_filename.len() - 4]);
    }
    if let Some(c) = clip {
        out_filename = crate::media::apply_clip_suffix(&out_filename, c);
    }

    Ok((
        out_filename,
        extra_headers,
        video_specs,
        audio_specs_opt,
        v_base_sec,
        a_base_sec,
    ))
}

/// Download & remux planned media (Direct Dual-Track or segmented HLS/DASH) using Pure Rust.
#[allow(clippy::too_many_arguments)]
pub async fn execute_media_pipeline(
    core: &crate::BarqBeamCore,
    download_id: Uuid,
    client: &reqwest::Client,
    protocol: MediaProtocol,
    video_specs: &[MediaSegmentSpec],
    audio_specs_opt: Option<&[MediaSegmentSpec]>,
    desired_out_path: &Path,
    extra_headers: &[(String, String)],
    clip: Option<ClipRange>,
    audio_only: bool,
    video_base_sec: f64,
    audio_base_sec: f64,
    subtitle: Option<&muxer::EmbeddedSubtitle>,
    cancel_token: &AtomicBool,
) -> Result<(PathBuf, u64), BarqBeamError> {
    let work_dir = desired_out_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".barqbeam_media_{}", download_id));
    tokio::fs::create_dir_all(&work_dir).await?;

    let shared_bytes = Arc::new(AtomicU64::new(0));

    let res: Result<(PathBuf, u64), BarqBeamError> = async {
        if protocol == MediaProtocol::Direct {
            let v_url = &video_specs[0].url;
            if crate::media::sabr::is_sabr_url(v_url) {
                let mut sabr_spec = crate::media::sabr::decode_sabr_url(v_url).ok_or_else(|| {
                    BarqBeamError::InvalidUrl("Invalid BarqBeam SABR stream URL".to_string())
                })?;
                if audio_only && sabr_spec.audio.is_some() {
                    sabr_spec.video = None;
                }
                let clip_end = clip.and_then(|c| c.end_sec);
                let (v_opt, a_opt, _) = match crate::media::sabr::download_sabr_tracks(
                    core,
                    download_id,
                    client,
                    &sabr_spec,
                    &work_dir,
                    extra_headers,
                    clip_end,
                    cancel_token,
                )
                .await
                {
                    Ok(res) => res,
                    Err(BarqBeamError::LinkExpired { status, url }) => {
                        if let Some(ref vid) = sabr_spec.video_id {
                            tracing::info!(
                                "[SABR] Stream returned {}/LinkExpired (client_name={}), auto-refreshing video {}",
                                status,
                                sabr_spec.client_name,
                                vid
                            );
                            let cookie_hdr = sabr_spec.cookies.as_deref().or_else(|| {
                                extra_headers
                                    .iter()
                                    .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
                                    .map(|(_, v)| v.as_str())
                            });
                            let watch_url = format!("https://www.youtube.com/watch?v={}", vid);
                            let fresh_media = crate::media::youtube::resolve_youtube_video_with_token(
                                client,
                                vid,
                                &watch_url,
                                cookie_hdr,
                                None,
                                sabr_spec.po_token.as_deref(),
                            )
                            .await?;
                            if let Some(mut refreshed_spec) =
                                pick_refreshed_sabr_spec(&sabr_spec, &fresh_media.variants)
                            {
                                if audio_only && refreshed_spec.audio.is_some() {
                                    refreshed_spec.video = None;
                                }
                                let same_video = refreshed_spec.video.as_ref().map(|v| v.itag)
                                    == sabr_spec.video.as_ref().map(|v| v.itag);
                                let same_audio = refreshed_spec.audio.as_ref().map(|a| a.itag)
                                    == sabr_spec.audio.as_ref().map(|a| a.itag);
                                if !same_video || !same_audio {
                                    for fname in ["sabr_video.bin", "sabr_audio.bin", "sabr_state.json"] {
                                        let p = work_dir.join(fname);
                                        if p.exists() {
                                            let _ = tokio::fs::remove_file(&p).await;
                                        }
                                    }
                                }
                                crate::media::sabr::download_sabr_tracks(
                                    core,
                                    download_id,
                                    client,
                                    &refreshed_spec,
                                    &work_dir,
                                    extra_headers,
                                    clip_end,
                                    cancel_token,
                                )
                                .await?
                            } else if let Some(picked) =
                                pick_direct_variant_for_sabr(&sabr_spec, &fresh_media.variants)
                            {
                                let retry_headers =
                                    MediaResolver::new(client.clone()).build_headers(&fresh_media);
                                shared_bytes.store(0, Ordering::Release);
                                let retry_total = Arc::new(AtomicU64::new(0));
                                return download_direct_pair_or_single(
                                    core,
                                    download_id,
                                    client,
                                    &work_dir,
                                    desired_out_path,
                                    &picked.url,
                                    picked.audio_url.as_deref(),
                                    &retry_headers,
                                    clip,
                                    audio_only,
                                    subtitle,
                                    &shared_bytes,
                                    &retry_total,
                                    cancel_token,
                                )
                                .await;
                            } else {
                                return Err(BarqBeamError::LinkExpired {
                                    status,
                                    url: url.clone(),
                                });
                            }
                        } else {
                            return Err(BarqBeamError::LinkExpired { status, url });
                        }
                    }
                    Err(e) => return Err(e),
                };
                let out_target = desired_out_path.to_path_buf();
                let sub_owned = subtitle.cloned();
                let final_path = match (v_opt, a_opt) {
                    (Some(vp), Some(ap)) => tokio::task::spawn_blocking(move || {
                        muxer::mux_streams_with_subtitles(
                            &vp,
                            Some(&ap),
                            &out_target,
                            0.0,
                            0.0,
                            clip,
                            audio_only,
                            sub_owned.as_ref(),
                            0.0,
                        )
                    })
                    .await
                    .map_err(|e| BarqBeamError::Unknown(format!("Remux task panicked: {}", e)))??,
                    (Some(vp), None) => tokio::task::spawn_blocking(move || {
                        muxer::mux_streams_with_subtitles(
                            &vp,
                            None,
                            &out_target,
                            0.0,
                            0.0,
                            clip,
                            audio_only,
                            sub_owned.as_ref(),
                            0.0,
                        )
                    })
                    .await
                    .map_err(|e| BarqBeamError::Unknown(format!("Remux task panicked: {}", e)))??,
                    (None, Some(ap)) => {
                        let ext = out_target
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("")
                            .to_ascii_lowercase();
                        if clip.is_some() || audio_only || ext == "m4a" || ext == "mp4" || ext == "webm" {
                            let ap_c = ap.clone();
                            let out_c = out_target.clone();
                            let mux_res = tokio::task::spawn_blocking(move || {
                                muxer::mux_streams_with_options(
                                    &ap_c,
                                    None,
                                    &out_c,
                                    0.0,
                                    0.0,
                                    clip,
                                    true,
                                )
                            })
                            .await
                            .map_err(|e| BarqBeamError::Unknown(format!("Remux task panicked: {}", e)))?;
                            match mux_res {
                                Ok(p) => p,
                                Err(e) if clip.is_none() => {
                                    tracing::debug!("[SABR] Audio remux fallback copy: {}", e);
                                    tokio::fs::copy(&ap, &out_target).await?;
                                    out_target
                                }
                                Err(e) => return Err(e),
                            }
                        } else {
                            tokio::fs::copy(&ap, &out_target).await?;
                            out_target
                        }
                    }
                    (None, None) => {
                        return Err(BarqBeamError::InvalidOperation(
                            "SABR stream produced no output tracks".to_string(),
                        ))
                    }
                };
                let final_size = tokio::fs::metadata(&final_path).await?.len();
                return Ok((final_path, final_size));
            }
            if let Some(mega_link) = crate::media::mega::parse_mega_url(v_url) {
                crate::media::mega::download_mega_file(
                    core,
                    download_id,
                    client,
                    &mega_link,
                    &work_dir,
                    desired_out_path,
                    cancel_token,
                )
                .await
            } else {
                let total_bytes = Arc::new(AtomicU64::new(0));
                let a_url_init = audio_specs_opt.and_then(|s| s.first()).map(|s| s.url.clone());

                match download_direct_pair_or_single(
                    core,
                    download_id,
                    client,
                    &work_dir,
                    desired_out_path,
                    v_url,
                    a_url_init.as_deref(),
                    extra_headers,
                    clip,
                    audio_only,
                    subtitle,
                    &shared_bytes,
                    &total_bytes,
                    cancel_token,
                )
                .await
                {
                    Ok(res) => Ok(res),
                    Err(BarqBeamError::LinkExpired { status, url: expired_url }) => {
                        let page_url_opt = core
                            .download_manager
                            .db()
                            .load_download(download_id)
                            .await
                            .ok()
                            .flatten()
                            .and_then(|dl| dl.page_url);

                        // Refresh exact matching YouTube direct formats (itag + clen + lmt)
                        // so already-saved 4 MiB chunks in `work_dir` remain 100% valid.
                        if crate::media::youtube::is_googlevideo_playback_url(v_url) {
                            tracing::info!(
                                "[YouTube] Direct media hit HTTP {} on {}, refreshing exact tracks",
                                status,
                                expired_url
                            );
                            let refreshed_v = crate::media::youtube::refresh_direct_youtube_url(
                                client,
                                v_url,
                                page_url_opt.as_deref(),
                                None,
                            )
                            .await;
                            let refreshed_a = match a_url_init.as_deref() {
                                Some(au) if crate::media::youtube::is_googlevideo_playback_url(au) => {
                                    crate::media::youtube::refresh_direct_youtube_url(
                                        client,
                                        au,
                                        page_url_opt.as_deref(),
                                        None,
                                    )
                                    .await
                                }
                                _ => None,
                            };
                            let both_ok = a_url_init.is_none() || refreshed_a.is_some();
                            if let (Some((new_v, new_vhdrs)), true) = (refreshed_v, both_ok) {
                                let new_a = refreshed_a
                                    .as_ref()
                                    .map(|(u, _)| u.clone())
                                    .or_else(|| a_url_init.clone());
                                let merged_map = crate::media::youtube::merge_headers_ci(
                                    Some(headers_vec_to_map(extra_headers)),
                                    new_vhdrs,
                                );
                                let retry_headers: Vec<(String, String)> =
                                    merged_map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                                if let Some(parent) = desired_out_path.parent() {
                                    let existing_job = load_media_job(parent, download_id);
                                    let _ = save_media_job(
                                        parent,
                                        download_id,
                                        &MediaJob {
                                            protocol: "direct".to_string(),
                                            video_url: new_v.clone(),
                                            audio_url: new_a.clone(),
                                            page_url: page_url_opt.clone(),
                                            headers: Some(merged_map.clone()),
                                            variant_index: existing_job.as_ref().and_then(|j| j.variant_index),
                                            clip_start_sec: clip.map(|c| c.start_sec),
                                            clip_end_sec: clip.and_then(|c| c.end_sec),
                                            audio_only,
                                            subtitle_url: existing_job.as_ref().and_then(|j| j.subtitle_url.clone()),
                                            subtitle_lang: existing_job.as_ref().and_then(|j| j.subtitle_lang.clone()),
                                        },
                                    )
                                    .await;
                                }
                                if let Ok(Some(mut dl)) =
                                    core.download_manager.db().load_download(download_id).await
                                {
                                    dl.url = new_v.clone();
                                    dl.headers = Some(merged_map);
                                    dl.error = None;
                                    let _ = core.download_manager.db().upsert_download(&dl).await;
                                    core.emit(CoreEvent::DownloadUpdated { download: dl });
                                }
                                return download_direct_pair_or_single(
                                    core,
                                    download_id,
                                    client,
                                    &work_dir,
                                    desired_out_path,
                                    &new_v,
                                    new_a.as_deref(),
                                    &retry_headers,
                                    clip,
                                    audio_only,
                                    subtitle,
                                    &shared_bytes,
                                    &total_bytes,
                                    cancel_token,
                                )
                                .await;
                            }
                        }

                        let yt_vid = page_url_opt
                            .as_deref()
                            .and_then(crate::media::youtube::extract_youtube_video_id);
                        if let (Some(page_url), Some(vid)) = (page_url_opt.as_deref(), yt_vid) {
                            tracing::info!(
                                "[YouTube] Direct stream hit HTTP {} on {}, refreshing {}",
                                status,
                                expired_url,
                                vid
                            );
                            let fresh = crate::media::youtube::resolve_youtube_video(
                                client,
                                &vid,
                                page_url,
                                None,
                                None,
                            )
                            .await?;
                            let want_webm = v_url.contains("mime=video%2Fwebm") || desired_out_path.extension().and_then(|e| e.to_str()) == Some("webm");
                            let picked = if audio_only {
                                fresh
                                    .variants
                                    .iter()
                                    .find(|v| {
                                        v.audio_only
                                            && !crate::media::sabr::is_sabr_url(&v.url)
                                            && (!want_webm || v.container.as_deref() == Some("webm"))
                                    })
                                    .or_else(|| fresh.variants.iter().find(|v| v.audio_only && !crate::media::sabr::is_sabr_url(&v.url)))
                            } else {
                                fresh
                                    .variants
                                    .iter()
                                    .find(|v| {
                                        !v.audio_only
                                            && !crate::media::sabr::is_sabr_url(&v.url)
                                            && ((want_webm && v.container.as_deref() == Some("webm"))
                                                || (!want_webm && v.container.as_deref() == Some("mp4")))
                                    })
                                    .or_else(|| fresh.variants.iter().find(|v| !v.audio_only && !crate::media::sabr::is_sabr_url(&v.url)))
                            }
                            .ok_or_else(|| BarqBeamError::LinkExpired {
                                status,
                                url: expired_url.clone(),
                            })?;

                            let retry_headers = MediaResolver::new(client.clone()).build_headers(&fresh);
                            shared_bytes.store(0, Ordering::Release);
                            total_bytes.store(0, Ordering::Release);
                            download_direct_pair_or_single(
                                core,
                                download_id,
                                client,
                                &work_dir,
                                desired_out_path,
                                &picked.url,
                                picked.audio_url.as_deref(),
                                &retry_headers,
                                clip,
                                audio_only,
                                subtitle,
                                &shared_bytes,
                                &total_bytes,
                                cancel_token,
                            )
                            .await
                        } else {
                            Err(BarqBeamError::LinkExpired {
                                status,
                                url: expired_url,
                            })
                        }
                    }
                    Err(e) => Err(e),
                }
            }
        } else {
            let v_track = work_dir.join("video_stream.bin");
            let v_segs_dir = work_dir.join("v_segs");
            if let Some(a_specs) = audio_specs_opt {
                let a_track = work_dir.join("audio_stream.bin");
                let a_segs_dir = work_dir.join("a_segs");
                tokio::try_join!(
                    download_rich_track_segments(
                        core,
                        download_id,
                        client,
                        video_specs,
                        &v_track,
                        &v_segs_dir,
                        extra_headers,
                        &shared_bytes,
                        cancel_token,
                    ),
                    download_rich_track_segments(
                        core,
                        download_id,
                        client,
                        a_specs,
                        &a_track,
                        &a_segs_dir,
                        extra_headers,
                        &shared_bytes,
                        cancel_token,
                    )
                )?;

                let out_target = desired_out_path.to_path_buf();
                let sub_owned = subtitle.cloned();
                let final_path = tokio::task::spawn_blocking(move || {
                    muxer::mux_streams_with_subtitles(
                        &v_track,
                        Some(&a_track),
                        &out_target,
                        video_base_sec,
                        audio_base_sec,
                        clip,
                        audio_only,
                        sub_owned.as_ref(),
                        0.0,
                    )
                })
                .await
                .map_err(|e| BarqBeamError::Unknown(format!("Remux task panicked: {}", e)))??;
                let final_size = tokio::fs::metadata(&final_path).await?.len();
                Ok((final_path, final_size))
            } else {
                download_rich_track_segments(
                    core,
                    download_id,
                    client,
                    video_specs,
                    &v_track,
                    &v_segs_dir,
                    extra_headers,
                    &shared_bytes,
                    cancel_token,
                )
                .await?;

                let out_target = desired_out_path.to_path_buf();
                let sub_owned = subtitle.cloned();
                let final_path = tokio::task::spawn_blocking(move || {
                    muxer::mux_streams_with_subtitles(
                        &v_track,
                        None,
                        &out_target,
                        video_base_sec,
                        0.0,
                        clip,
                        audio_only,
                        sub_owned.as_ref(),
                        0.0,
                    )
                })
                .await
                .map_err(|e| BarqBeamError::Unknown(format!("Remux task panicked: {}", e)))??;
                let final_size = tokio::fs::metadata(&final_path).await?.len();
                Ok((final_path, final_size))
            }
        }
    }
    .await;

    if res.is_ok() {
        let _ = tokio::fs::remove_dir_all(&work_dir).await;
    }
    res
}

#[allow(clippy::too_many_arguments)]
async fn download_single_track_file(
    core: &crate::BarqBeamCore,
    download_id: Uuid,
    client: &reqwest::Client,
    url: &str,
    out_path: &Path,
    headers: &[(String, String)],
    shared_downloaded: &Arc<AtomicU64>,
    shared_total: &Arc<AtomicU64>,
    cancel_token: &AtomicBool,
) -> Result<u64, BarqBeamError> {
    // Probe Range support (bytes=0-0) so large YouTube/CDN tracks download via parallel
    // multi-chunk ranges (avoiding per-connection bandwidth throttling!).
    let mut probe_req = client.get(url).header(reqwest::header::RANGE, "bytes=0-0");
    for (k, v) in headers {
        probe_req = probe_req.header(k.as_str(), v.as_str());
    }
    if let Ok(probe_resp) = probe_req.send().await {
        if probe_resp.status() == reqwest::StatusCode::PARTIAL_CONTENT {
            let total_opt = probe_resp
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.rsplit('/').next())
                .and_then(|s| s.trim().parse::<u64>().ok());

            if let Some(total) = total_opt {
                if total >= DIRECT_MIN_RANGE_SIZE {
                    let max_workers = core
                        .get_settings()
                        .await
                        .default_segments
                        .clamp(1, 32) as usize;
                    let adaptive = Arc::new(crate::engine::AdaptiveConcurrency::new(max_workers));
                    shared_total.fetch_add(total, Ordering::Relaxed);
                    let plan = TrackPlan::from_disk(out_path, total, max_workers);
                    let lane_atomics: Vec<Arc<AtomicU64>> = plan
                        .lane_downloaded
                        .iter()
                        .map(|&b| Arc::new(AtomicU64::new(b)))
                        .collect();
                    return download_track_ranged_parallel(
                        core,
                        download_id,
                        client,
                        url,
                        out_path,
                        plan,
                        0,
                        &lane_atomics,
                        adaptive,
                        headers,
                        cancel_token,
                    )
                    .await;
                }
            }
        }
    }

    let mut req = client.get(url);
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req.send().await?;
    if !resp.status().is_success() {
        let s = resp.status().as_u16();
        if s == 403 || s == 410 {
            return Err(BarqBeamError::LinkExpired {
                status: s,
                url: url.to_string(),
            });
        }
        return Err(BarqBeamError::ServerError {
            status: s,
            message: format!("Media track HTTP {} on {}", s, url),
        });
    }
    if let Some(cl) = resp.content_length() {
        shared_total.fetch_add(cl, Ordering::Relaxed);
    }

    let mut out_file = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(out_path)
        .await?;

    let mut stream = resp.bytes_stream();
    let start = std::time::Instant::now();
    let mut last_emit = std::time::Instant::now();
    let mut written = 0u64;

    while let Some(chunk_res) = stream.next().await {
        if cancel_token.load(Ordering::Acquire) {
            return Err(BarqBeamError::InvalidOperation(
                "Download cancelled/paused by user".into(),
            ));
        }
        let chunk = chunk_res?;
        out_file.write_all(&chunk).await?;
        let len = chunk.len() as u64;
        written += len;
        let total_dl = shared_downloaded.fetch_add(len, Ordering::Relaxed) + len;

        if last_emit.elapsed().as_millis() >= 300 {
            let elapsed = start.elapsed().as_secs_f64().max(0.05);
            let speed = (total_dl as f64 / elapsed) as u64;
            let tot = shared_total.load(Ordering::Relaxed);
            let est_total = if tot > 0 { Some(tot.max(total_dl)) } else { None };
            let eta = est_total.and_then(|t| {
                if speed > 0 {
                    Some(t.saturating_sub(total_dl) / speed)
                } else {
                    None
                }
            });
            core.emit(CoreEvent::DownloadProgress {
                id: download_id,
                downloaded: total_dl,
                total: est_total,
                speed,
                eta,
            });
            last_emit = std::time::Instant::now();
        }
    }
    out_file.flush().await?;
    Ok(written)
}

#[allow(clippy::too_many_arguments)]
async fn download_track_ranged_parallel(
    core: &crate::BarqBeamCore,
    download_id: Uuid,
    client: &reqwest::Client,
    url: &str,
    out_path: &Path,
    plan: TrackPlan,
    segment_base_index: u32,
    lane_atomics: &[Arc<AtomicU64>],
    adaptive: Arc<crate::engine::AdaptiveConcurrency>,
    headers: &[(String, String)],
    cancel_token: &AtomicBool,
) -> Result<u64, BarqBeamError> {
    download_range_slice_parallel(
        core,
        download_id,
        client,
        url,
        out_path,
        plan,
        segment_base_index,
        lane_atomics,
        adaptive,
        headers,
        cancel_token,
        0,
        0,
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn download_range_slice_parallel(
    core: &crate::BarqBeamCore,
    download_id: Uuid,
    client: &reqwest::Client,
    url: &str,
    out_path: &Path,
    plan: TrackPlan,
    segment_base_index: u32,
    lane_atomics: &[Arc<AtomicU64>],
    adaptive: Arc<crate::engine::AdaptiveConcurrency>,
    headers: &[(String, String)],
    cancel_token: &AtomicBool,
    remote_offset: u64,
    file_offset: u64,
    preserve_prefix: bool,
) -> Result<u64, BarqBeamError> {
    let total_size = plan.total;
    let chunk_size = plan.chunk_size;
    let num_chunks = plan.ranges.len();
    let lane_count = plan.lane_count;
    let resuming = !plan.done.is_empty();
    let save_state = !preserve_prefix && remote_offset == 0 && file_offset == 0;

    // Reuse existing partial file when chunk state matches; preserve pre-written `init_bytes` for fMP4 clips.
    if !resuming {
        if preserve_prefix {
            let f = tokio::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .open(out_path)
                .await?;
            f.set_len(file_offset + total_size).await?;
        } else {
            let f = tokio::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(out_path)
                .await?;
            f.set_len(file_offset + total_size).await?;
            if save_state {
                save_chunk_state_sync(out_path, total_size, chunk_size, &plan.done);
            }
        }
    }

    // Lock-free positional file handle shared across workers (`seek_write` / `write_at`).
    let shared_file = Arc::new(
        std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .open(out_path)?,
    );
    let done_state = Arc::new(Mutex::new(plan.done));

    let mut lane_total_chunks = vec![0usize; lane_count];
    for c_idx in 0..num_chunks {
        lane_total_chunks[chunk_to_lane(c_idx, num_chunks, lane_count)] += 1;
    }
    let lane_total_chunks = Arc::new(lane_total_chunks);
    let out_path_buf = out_path.to_path_buf();

    let failed = Arc::new(AtomicBool::new(false));
    let mut join_set = tokio::task::JoinSet::new();

    for (chunk_idx, (r_start, r_end)) in plan.ranges.into_iter().enumerate() {
        if done_state.lock().await.contains(&chunk_idx) {
            continue;
        }
        if failed.load(Ordering::Acquire) {
            break;
        }
        let Some(permit) = adaptive.acquire_cancellable(cancel_token, None).await else {
            join_set.abort_all();
            return Err(BarqBeamError::InvalidOperation(
                "Download cancelled/paused by user".into(),
            ));
        };

        let lane_idx = chunk_to_lane(chunk_idx, num_chunks, lane_count);
        let lane_atom = lane_atomics[lane_idx].clone();
        let adaptive_c = adaptive.clone();
        let client_c = client.clone();
        let url_c = url.to_string();
        let hdrs_c = headers.to_vec();
        let file_c = shared_file.clone();
        let done_c = done_state.clone();
        let ltot_c = lane_total_chunks.clone();
        let path_c = out_path_buf.clone();
        let core_c = core.clone();
        let fail_c = failed.clone();

        join_set.spawn(async move {
            let _permit = permit;
            let mut last_err = None;
            let expected_len = r_end - r_start + 1;
            let remote_start = remote_offset + r_start;
            let remote_end = remote_offset + r_end;
            for attempt in 0..4 {
                let mut req = client_c.get(&url_c).header(
                    reqwest::header::RANGE,
                    format!("bytes={}-{}", remote_start, remote_end),
                );
                for (k, v) in &hdrs_c {
                    req = req.header(k.as_str(), v.as_str());
                }
                match req.send().await {
                    Ok(mut resp) => {
                        let status_ok = if remote_start > 0 {
                            resp.status() == reqwest::StatusCode::PARTIAL_CONTENT
                        } else {
                            resp.status().is_success()
                                || resp.status() == reqwest::StatusCode::PARTIAL_CONTENT
                        };
                        if status_ok {
                            let mut write_buf = Vec::with_capacity(DIRECT_STREAM_WRITE_BUF);
                            let mut written: u64 = 0;
                            let mut read_ok = true;
                            while let Some(c_res) = resp.chunk().await.transpose() {
                                match c_res {
                                    Ok(bytes) => {
                                        let blen = bytes.len() as u64;
                                        write_buf.extend_from_slice(&bytes);
                                        lane_atom.fetch_add(blen, Ordering::Relaxed);
                                        written += blen;
                                        if write_buf.len() >= DIRECT_STREAM_WRITE_BUF {
                                            let fc = file_c.clone();
                                            let flush_offset = file_offset + r_start + written
                                                - write_buf.len() as u64;
                                            let data = std::mem::replace(
                                                &mut write_buf,
                                                Vec::with_capacity(DIRECT_STREAM_WRITE_BUF),
                                            );
                                            let wr = tokio::task::spawn_blocking(move || {
                                                crate::engine::seek_write_all(
                                                    &fc,
                                                    flush_offset,
                                                    &data,
                                                )
                                            })
                                            .await;
                                            match wr {
                                                Ok(Ok(())) => {}
                                                Ok(Err(e)) => {
                                                    last_err = Some(e.to_string());
                                                    read_ok = false;
                                                    break;
                                                }
                                                Err(e) => {
                                                    last_err = Some(e.to_string());
                                                    read_ok = false;
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        last_err = Some(e.to_string());
                                        read_ok = false;
                                        break;
                                    }
                                }
                            }
                            if read_ok && !write_buf.is_empty() {
                                let fc = file_c.clone();
                                let flush_offset =
                                    file_offset + r_start + written - write_buf.len() as u64;
                                let wr = tokio::task::spawn_blocking(move || {
                                    crate::engine::seek_write_all(&fc, flush_offset, &write_buf)
                                })
                                .await;
                                match wr {
                                    Ok(Ok(())) => {}
                                    Ok(Err(e)) => {
                                        last_err = Some(e.to_string());
                                        read_ok = false;
                                    }
                                    Err(e) => {
                                        last_err = Some(e.to_string());
                                        read_ok = false;
                                    }
                                }
                            }
                            if read_ok && written > 0 && written >= expected_len {
                                adaptive_c.record_success(written);
                                let lane_done = {
                                    let mut g = done_c.lock().await;
                                    g.insert(chunk_idx);
                                    if save_state {
                                        save_chunk_state_sync(&path_c, total_size, chunk_size, &g);
                                    }
                                    let done_in_lane = g
                                        .iter()
                                        .filter(|&&i| {
                                            chunk_to_lane(i, num_chunks, lane_count) == lane_idx
                                        })
                                        .count();
                                    done_in_lane == ltot_c[lane_idx]
                                };
                                let cur_lane_bytes = lane_atom.load(Ordering::Relaxed);
                                let seg_idx = segment_base_index + lane_idx as u32;
                                if lane_done {
                                    core_c.emit(CoreEvent::SegmentProgress {
                                        download_id,
                                        segment_index: seg_idx,
                                        downloaded: cur_lane_bytes,
                                    });
                                    let _ = core_c
                                        .download_manager
                                        .db()
                                        .update_segment_progress(
                                            download_id,
                                            seg_idx,
                                            cur_lane_bytes,
                                            true,
                                        )
                                        .await;
                                }
                                return Ok(());
                            }
                            if written > 0 {
                                lane_atom.fetch_sub(written, Ordering::Relaxed);
                            }
                            if last_err.is_none() && written < expected_len {
                                last_err = Some(format!(
                                    "Truncated chunk {} ({} / {} bytes)",
                                    chunk_idx, written, expected_len
                                ));
                            }
                        } else {
                            let s = resp.status().as_u16();
                            if s == 403 || s == 410 {
                                fail_c.store(true, Ordering::Release);
                                return Err(BarqBeamError::LinkExpired {
                                    status: s,
                                    url: url_c,
                                });
                            }
                            if s == 429 || s == 503 {
                                adaptive_c
                                    .record_throttle(crate::engine::parse_retry_after(resp.headers()));
                            }
                            last_err = Some(format!(
                                "HTTP {} on range {}-{}",
                                s, remote_start, remote_end
                            ));
                        }
                    }
                    Err(e) => last_err = Some(e.to_string()),
                }

                if attempt < 3 {
                    tokio::time::sleep(std::time::Duration::from_millis(400 * (1 << attempt)))
                        .await;
                }
            }
            fail_c.store(true, Ordering::Release);
            Err(BarqBeamError::Unknown(
                last_err.unwrap_or_else(|| "Chunk download failed".to_string()),
            ))
        });
    }

    while let Some(res) = join_set.join_next().await {
        match res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                join_set.abort_all();
                return Err(e);
            }
            Err(je) if je.is_cancelled() => {}
            Err(je) => {
                join_set.abort_all();
                return Err(BarqBeamError::Unknown(je.to_string()));
            }
        }
    }

    // Mark all lanes complete on clean finish.
    for (lane_idx, atom) in lane_atomics.iter().enumerate() {
        let seg_idx = segment_base_index + lane_idx as u32;
        let bytes = atom.load(Ordering::Relaxed);
        let _ = core
            .download_manager
            .db()
            .update_segment_progress(download_id, seg_idx, bytes, true)
            .await;
    }

    Ok(total_size)
}

#[allow(clippy::too_many_arguments)]
async fn download_rich_track_segments(
    core: &crate::BarqBeamCore,
    download_id: Uuid,
    client: &reqwest::Client,
    specs: &[MediaSegmentSpec],
    out_path: &Path,
    temp_dir: &Path,
    headers: &[(String, String)],
    shared_downloaded: &Arc<AtomicU64>,
    cancel_token: &AtomicBool,
) -> Result<u64, BarqBeamError> {
    const MAX_RETRIES: usize = 3;
    let max_workers = core
        .get_settings()
        .await
        .default_segments
        .clamp(1, 32) as usize;
    let adaptive = Arc::new(crate::engine::AdaptiveConcurrency::new(max_workers));

    let total_segments = specs.len();
    let start = std::time::Instant::now();
    tokio::fs::create_dir_all(temp_dir).await?;

    let key_cache: Arc<Mutex<HashMap<String, [u8; 16]>>> = Arc::new(Mutex::new(HashMap::new()));
    let mut init_blobs: Vec<Vec<u8>> = Vec::new();
    let mut seen_init_urls = HashSet::new();

    for spec in specs {
        if let Some(ref init_u) = spec.init_url {
            let cache_k = format!("{}|{:?}", init_u, spec.init_byte_range);
            if seen_init_urls.insert(cache_k) {
                let mut req = client.get(init_u);
                for (k, v) in headers {
                    req = req.header(k.as_str(), v.as_str());
                }
                if let Some((s, e)) = spec.init_byte_range {
                    req = req.header(reqwest::header::RANGE, format!("bytes={}-{}", s, e));
                }
                let resp = req.send().await?;
                if resp.status().is_success() || resp.status() == reqwest::StatusCode::PARTIAL_CONTENT {
                    init_blobs.push(resp.bytes().await?.to_vec());
                }
            }
        }
    }

    let completed_segments = Arc::new(AtomicU64::new(0));
    let failed = Arc::new(AtomicBool::new(false));
    let mut join_set = tokio::task::JoinSet::new();

    for (i, spec) in specs.iter().enumerate() {
        if cancel_token.load(Ordering::Acquire) {
            join_set.abort_all();
            return Err(BarqBeamError::InvalidOperation(
                "Download cancelled/paused by user".into(),
            ));
        }

        let seg_path = temp_dir.join(format!("seg_{:06}.bin", i));
        if seg_path.exists() {
            if let Ok(meta) = tokio::fs::metadata(&seg_path).await {
                shared_downloaded.fetch_add(meta.len(), Ordering::Relaxed);
                completed_segments.fetch_add(1, Ordering::Relaxed);
            }
            continue;
        }

        if failed.load(Ordering::Acquire) {
            break;
        }

        let Some(permit) = adaptive.acquire_cancellable(cancel_token, None).await else {
            join_set.abort_all();
            return Err(BarqBeamError::InvalidOperation(
                "Download cancelled/paused by user".into(),
            ));
        };
        let adaptive_c = adaptive.clone();

        let client = client.clone();
        let spec = spec.clone();
        let seg_path_clone = seg_path.clone();
        let hdrs = headers.to_vec();
        let bytes_counter = shared_downloaded.clone();
        let seg_counter = completed_segments.clone();
        let key_cache_clone = key_cache.clone();
        let core_clone = core.clone();
        let failed_flag = failed.clone();

        join_set.spawn(async move {
            let _permit = permit;
            let mut last_err = None;

            for attempt in 0..MAX_RETRIES {
                let aes_key_and_iv: Option<([u8; 16], [u8; 16])> =
                    if let Some(ref enc) = spec.encryption {
                        let existing = { key_cache_clone.lock().await.get(&enc.key_uri).copied() };
                        let key = if let Some(k) = existing {
                            k
                        } else {
                            let mut kreq = client.get(&enc.key_uri);
                            for (hk, hv) in &hdrs {
                                kreq = kreq.header(hk.as_str(), hv.as_str());
                            }
                            match kreq.send().await {
                                Ok(kr) if kr.status().is_success() => match kr.bytes().await {
                                    Ok(kb) if kb.len() == 16 => {
                                        let mut arr = [0u8; 16];
                                        arr.copy_from_slice(&kb);
                                        key_cache_clone
                                            .lock()
                                            .await
                                            .insert(enc.key_uri.clone(), arr);
                                        arr
                                    }
                                    Ok(kb) => {
                                        last_err =
                                            Some(format!("Invalid AES-128 key length {}", kb.len()));
                                        continue;
                                    }
                                    Err(e) => {
                                        last_err = Some(format!("key read err: {}", e));
                                        continue;
                                    }
                                },
                                Ok(kr) => {
                                    last_err = Some(format!("key HTTP {}", kr.status()));
                                    continue;
                                }
                                Err(e) => {
                                    last_err = Some(format!("key network err: {}", e));
                                    continue;
                                }
                            }
                        };
                        let iv = enc.iv.unwrap_or_else(|| {
                            crate::media::hls::HlsHandler::build_default_iv(enc.media_sequence)
                        });
                        Some((key, iv))
                    } else {
                        None
                    };

                let mut req = client.get(&spec.url);
                for (hk, hv) in &hdrs {
                    req = req.header(hk.as_str(), hv.as_str());
                }
                if let Some((s, e)) = spec.byte_range {
                    req = req.header(reqwest::header::RANGE, format!("bytes={}-{}", s, e));
                }

                match req.send().await {
                    Ok(resp)
                        if resp.status().is_success()
                            || resp.status() == reqwest::StatusCode::PARTIAL_CONTENT =>
                    {
                        match resp.bytes().await {
                            Ok(raw_bytes) => {
                                let final_bytes = if let Some((ref key, ref iv)) = aes_key_and_iv {
                                    muxer::aes128::decrypt_aes128_cbc_pkcs7(&raw_bytes, key, iv)?
                                } else {
                                    raw_bytes.to_vec()
                                };

                                let len = final_bytes.len() as u64;
                                if let Err(e) = tokio::fs::write(&seg_path_clone, &final_bytes).await {
                                    last_err = Some(format!("write err: {}", e));
                                    continue;
                                }

                                let total_dl =
                                    bytes_counter.fetch_add(len, Ordering::Relaxed) + len;
                                let done = seg_counter.fetch_add(1, Ordering::Relaxed) + 1;
                                let elapsed = start.elapsed().as_secs_f64().max(0.05);
                                let speed = (total_dl as f64 / elapsed) as u64;
                                let avg_sz = total_dl / done.max(1);
                                let est_total = avg_sz * total_segments as u64;
                                let rem = est_total.saturating_sub(total_dl);
                                let eta = if speed > 0 { Some(rem / speed) } else { None };

                                adaptive_c.record_success(len);
                                core_clone.emit(CoreEvent::DownloadProgress {
                                    id: download_id,
                                    downloaded: total_dl,
                                    total: Some(est_total),
                                    speed,
                                    eta,
                                });
                                return Ok((i, len));
                            }
                            Err(e) => {
                                last_err = Some(format!("body err: {}", e));
                            }
                        }
                    }
                    Ok(resp) => {
                        let s = resp.status().as_u16();
                        if s == 429 || s == 503 {
                            adaptive_c.record_throttle(crate::engine::parse_retry_after(resp.headers()));
                        }
                        last_err = Some(format!("HTTP {} on seg {}", resp.status(), i + 1));
                    }
                    Err(e) => {
                        last_err = Some(format!("network err: {}", e));
                    }
                }

                if attempt < MAX_RETRIES - 1 {
                    tokio::time::sleep(std::time::Duration::from_millis(500 * (1 << attempt)))
                        .await;
                }
            }

            failed_flag.store(true, Ordering::Release);
            Err(BarqBeamError::Unknown(last_err.unwrap_or_else(|| {
                format!("Segment {} failed after retries", i + 1)
            })))
        });
    }

    let mut first_err: Option<BarqBeamError> = None;
    while let Some(res) = join_set.join_next().await {
        match res {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
            Err(je) if je.is_cancelled() => {}
            Err(je) => {
                if first_err.is_none() {
                    first_err = Some(BarqBeamError::Unknown(format!("Task panicked: {}", je)));
                }
            }
        }
    }

    if let Some(err) = first_err {
        return Err(err);
    }

    let mut out_file = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(out_path)
        .await?;

    let mut total_bytes = 0u64;
    for blob in init_blobs {
        out_file.write_all(&blob).await?;
        total_bytes += blob.len() as u64;
    }
    for i in 0..total_segments {
        let seg_path = temp_dir.join(format!("seg_{:06}.bin", i));
        let data = tokio::fs::read(&seg_path).await?;
        out_file.write_all(&data).await?;
        total_bytes += data.len() as u64;
        let _ = tokio::fs::remove_file(&seg_path).await;
    }
    out_file.flush().await?;
    let _ = tokio::fs::remove_dir_all(temp_dir).await;
    Ok(total_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pick_direct_variant_for_sabr_prefers_matching_container() {
        let orig = crate::media::sabr::SabrStreamRequest {
            sabr_url: "https://example.com/sabr".to_string(),
            ustreamer_config: "CgJVUw".to_string(),
            po_token: None,
            client_name: 1,
            client_version: "2.0".to_string(),
            user_agent: "Mozilla".to_string(),
            cookies: None,
            video: Some(crate::media::sabr::SabrFormatId {
                itag: 401,
                last_modified: None,
                xtags: None,
            }),
            audio: Some(crate::media::sabr::SabrFormatId {
                itag: 140,
                last_modified: None,
                xtags: None,
            }),
            estimated_size: None,
            video_id: Some("xzusELQ8lJU".to_string()),
        };
        let variants = vec![
            MediaVariant {
                url: "https://example.com/2160.webm".to_string(),
                label: "2160p WEBM".to_string(),
                width: Some(3840),
                height: Some(2160),
                bandwidth: None,
                codecs: None,
                audio_only: false,
                estimated_size: None,
                audio_url: Some("https://example.com/a.webm".to_string()),
                audio_codecs: None,
                container: Some("webm".to_string()),
            },
            MediaVariant {
                url: "https://example.com/2160.mp4".to_string(),
                label: "2160p MP4".to_string(),
                width: Some(3840),
                height: Some(2160),
                bandwidth: None,
                codecs: None,
                audio_only: false,
                estimated_size: None,
                audio_url: Some("https://example.com/a.m4a".to_string()),
                audio_codecs: None,
                container: Some("mp4".to_string()),
            },
        ];
        let picked = pick_direct_variant_for_sabr(&orig, &variants).expect("picked direct");
        assert_eq!(picked.url, "https://example.com/2160.mp4");
    }

    #[test]
    fn test_compute_track_lanes_caps_rows_for_large_files() {
        // 4 GiB file = 1024 chunks of 4 MiB -> still capped to 6 contiguous UI lanes!
        let four_gib = 4u64 * 1024 * 1024 * 1024;
        let ranges = build_chunk_ranges(four_gib, DIRECT_CHUNK_SIZE);
        assert_eq!(ranges.len(), 1024);
        let lanes = compute_track_lanes(&ranges, 6);
        assert_eq!(lanes.len(), 6);
        assert_eq!(lanes.first().unwrap().0, 0);
        assert_eq!(lanes.last().unwrap().1, four_gib - 1);
        for w in lanes.windows(2) {
            assert_eq!(w[0].1 + 1, w[1].0);
        }
    }

    #[test]
    fn test_chunk_state_roundtrip_and_mismatch_rejection() {
        let dir = std::env::temp_dir().join(format!("barqbeam_test_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("video_track.bin");
        let total = 10u64 * 1024 * 1024;
        let f = std::fs::File::create(&track).unwrap();
        f.set_len(total).unwrap();
        drop(f);

        let mut done = HashSet::new();
        done.insert(0);
        done.insert(2);
        save_chunk_state_sync(&track, total, DIRECT_CHUNK_SIZE, &done);

        let loaded = load_matching_chunk_state(&track, total, DIRECT_CHUNK_SIZE);
        assert_eq!(loaded, done);
        // Mismatched total size or chunk size must reject saved chunks
        assert!(load_matching_chunk_state(&track, total + 1, DIRECT_CHUNK_SIZE).is_empty());
        assert!(load_matching_chunk_state(&track, total, DIRECT_CHUNK_SIZE / 2).is_empty());

        let plan = TrackPlan::from_disk(&track, total, 6);
        assert_eq!(plan.lane_count, 3);
        assert!(plan.lane_complete[0]);
        assert!(!plan.lane_complete[1]);
        assert!(plan.lane_complete[2]);
        assert_eq!(plan.total_done_bytes(), 6 * 1024 * 1024);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_media_job_save_load_and_cleanup() {
        let dir = std::env::temp_dir().join(format!("barqbeam_test_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let id = Uuid::new_v4();
        let mut headers = HashMap::new();
        headers.insert("User-Agent".to_string(), "test-ua".to_string());
        let job = MediaJob {
            protocol: "direct".to_string(),
            video_url: "https://rr1.googlevideo.com/videoplayback?itag=135".to_string(),
            audio_url: Some("https://rr1.googlevideo.com/videoplayback?itag=140".to_string()),
            page_url: Some("https://www.youtube.com/watch?v=l5uKwaLZn_I".to_string()),
            headers: Some(headers),
            variant_index: None,
            clip_start_sec: None,
            clip_end_sec: None,
            audio_only: false,
            subtitle_url: None,
            subtitle_lang: None,
        };
        save_media_job(&dir, id, &job).await.unwrap();
        let loaded = load_media_job(&dir, id).expect("job loaded");
        assert_eq!(loaded.audio_url, job.audio_url);
        remove_media_work_dir(&dir, id).await;
        assert!(!media_work_dir(&dir, id).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
