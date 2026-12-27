//! Pure-Rust YouTube SABR / UMP Stream Downloader (Zero FFmpeg / Python / yt-dlp / external protobuf).
//!
//! Speaks YouTube's native Server-Adaptive Bitrate (`VideoPlaybackAbrRequest` protobuf over HTTP POST)
//! and decodes `application/vnd.yt-ump` binary framing into clean sequential fMP4 / WebM track files
//! ready for `crate::media::muxer::mux_streams`.

use crate::error::BarqBeamError;
use barqbeam_types::CoreEvent;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

pub const SABR_URL_PREFIX: &str = "barqbeam-sabr://";
const LEGACY_SABR_URL_PREFIX: &str = "voltget-sabr://";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SabrFormatId {
    pub itag: i32,
    #[serde(default)]
    pub last_modified: Option<u64>,
    #[serde(default)]
    pub xtags: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SabrStreamRequest {
    pub sabr_url: String,
    pub ustreamer_config: String,
    #[serde(default)]
    pub po_token: Option<String>,
    pub client_name: i32,
    pub client_version: String,
    pub user_agent: String,
    #[serde(default)]
    pub cookies: Option<String>,
    #[serde(default)]
    pub video: Option<SabrFormatId>,
    #[serde(default)]
    pub audio: Option<SabrFormatId>,
    #[serde(default)]
    pub estimated_size: Option<u64>,
    #[serde(default)]
    pub video_id: Option<String>,
}

pub fn is_sabr_url(url: &str) -> bool {
    url.starts_with(SABR_URL_PREFIX) || url.starts_with(LEGACY_SABR_URL_PREFIX)
}

pub fn encode_sabr_url(spec: &SabrStreamRequest) -> String {
    let json = serde_json::to_vec(spec).unwrap_or_default();
    format!("{}{}", SABR_URL_PREFIX, b64url_encode(&json))
}

pub fn decode_sabr_url(url: &str) -> Option<SabrStreamRequest> {
    let encoded = url
        .strip_prefix(SABR_URL_PREFIX)
        .or_else(|| url.strip_prefix(LEGACY_SABR_URL_PREFIX))?;
    let bytes = b64_decode_any(encoded)?;
    serde_json::from_slice(&bytes).ok()
}

// ============================================================================
// Base64 (Standard + URL-safe, padded or unpadded) — Zero external deps
// ============================================================================

const B64URL_ALPHA: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub fn b64url_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i] as u32;
        let b1 = if i + 1 < input.len() { input[i + 1] as u32 } else { 0 };
        let b2 = if i + 2 < input.len() { input[i + 2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64URL_ALPHA[((triple >> 18) & 0x3F) as usize] as char);
        out.push(B64URL_ALPHA[((triple >> 12) & 0x3F) as usize] as char);
        if i + 1 < input.len() {
            out.push(B64URL_ALPHA[((triple >> 6) & 0x3F) as usize] as char);
        }
        if i + 2 < input.len() {
            out.push(B64URL_ALPHA[(triple & 0x3F) as usize] as char);
        }
        i += 3;
    }
    out
}

pub fn b64_decode_any(s: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = s
        .bytes()
        .filter(|&b| !b.is_ascii_whitespace() && b != b'=')
        .collect();
    if clean.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity((clean.len() * 3) / 4);
    let mut i = 0;
    while i < clean.len() {
        let a = val(clean[i])? as u32;
        let b = val(clean[i + 1])? as u32;
        let c = if i + 2 < clean.len() { Some(val(clean[i + 2])? as u32) } else { None };
        let d = if i + 3 < clean.len() { Some(val(clean[i + 3])? as u32) } else { None };
        out.push(((a << 2) | (b >> 4)) as u8);
        if let Some(cv) = c {
            out.push((((b & 0x0F) << 4) | (cv >> 2)) as u8);
            if let Some(dv) = d {
                out.push((((cv & 0x03) << 6) | dv) as u8);
            }
        }
        i += 4;
    }
    Some(out)
}

// ============================================================================
// Minimal Wire-Format Protobuf Encoder / Decoder
// ============================================================================

fn pb_write_varint(out: &mut Vec<u8>, mut val: u64) {
    loop {
        let byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            out.push(byte | 0x80);
        } else {
            out.push(byte);
            break;
        }
    }
}

fn pb_write_tag(out: &mut Vec<u8>, field: u32, wire: u32) {
    pb_write_varint(out, ((field as u64) << 3) | (wire as u64));
}

fn pb_write_u64(out: &mut Vec<u8>, field: u32, val: u64) {
    pb_write_tag(out, field, 0);
    pb_write_varint(out, val);
}

fn pb_write_i64(out: &mut Vec<u8>, field: u32, val: i64) {
    pb_write_u64(out, field, val as u64);
}

fn pb_write_bytes(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    pb_write_tag(out, field, 2);
    pb_write_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

fn pb_write_str(out: &mut Vec<u8>, field: u32, s: &str) {
    pb_write_bytes(out, field, s.as_bytes());
}

#[derive(Debug, Clone)]
enum PbVal<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed32([u8; 4]),
    Fixed64([u8; 8]),
}

fn pb_read_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut val = 0u64;
    let mut shift = 0u32;
    while *pos < buf.len() && shift < 64 {
        let b = buf[*pos];
        *pos += 1;
        val |= ((b & 0x7F) as u64) << shift;
        if (b & 0x80) == 0 {
            return Some(val);
        }
        shift += 7;
    }
    None
}

fn parse_pb(buf: &[u8]) -> Vec<(u32, PbVal<'_>)> {
    let mut pos = 0usize;
    let mut fields = Vec::new();
    while pos < buf.len() {
        let Some(tag) = pb_read_varint(buf, &mut pos) else {
            break;
        };
        let field = (tag >> 3) as u32;
        let wire = (tag & 7) as u32;
        match wire {
            0 => {
                let Some(v) = pb_read_varint(buf, &mut pos) else {
                    break;
                };
                fields.push((field, PbVal::Varint(v)));
            }
            1 => {
                if pos + 8 > buf.len() {
                    break;
                }
                let mut arr = [0u8; 8];
                arr.copy_from_slice(&buf[pos..pos + 8]);
                pos += 8;
                fields.push((field, PbVal::Fixed64(arr)));
            }
            2 => {
                let Some(len) = pb_read_varint(buf, &mut pos) else {
                    break;
                };
                let len = len as usize;
                if pos.saturating_add(len) > buf.len() {
                    break;
                }
                fields.push((field, PbVal::Bytes(&buf[pos..pos + len])));
                pos += len;
            }
            5 => {
                if pos + 4 > buf.len() {
                    break;
                }
                let mut arr = [0u8; 4];
                arr.copy_from_slice(&buf[pos..pos + 4]);
                pos += 4;
                fields.push((field, PbVal::Fixed32(arr)));
            }
            _ => break,
        }
    }
    fields
}

// ============================================================================
// UMP Prefix-Bit Varint Reader (Google/YouTube UMP format)
// ============================================================================

fn read_ump_varint(buf: &[u8], pos: &mut usize) -> Option<u32> {
    if *pos >= buf.len() {
        return None;
    }
    let b1 = buf[*pos] as u32;
    if b1 < 128 {
        *pos += 1;
        Some(b1)
    } else if b1 < 192 {
        if *pos + 2 > buf.len() {
            return None;
        }
        let b2 = buf[*pos + 1] as u32;
        *pos += 2;
        Some((b1 & 0x3F) | (b2 << 6))
    } else if b1 < 224 {
        if *pos + 3 > buf.len() {
            return None;
        }
        let b2 = buf[*pos + 1] as u32;
        let b3 = buf[*pos + 2] as u32;
        *pos += 3;
        Some((b1 & 0x1F) | (b2 << 5) | (b3 << 13))
    } else if b1 < 240 {
        if *pos + 4 > buf.len() {
            return None;
        }
        let b2 = buf[*pos + 1] as u32;
        let b3 = buf[*pos + 2] as u32;
        let b4 = buf[*pos + 3] as u32;
        *pos += 4;
        Some((b1 & 0x0F) | (b2 << 4) | (b3 << 12) | (b4 << 20))
    } else {
        if *pos + 5 > buf.len() {
            return None;
        }
        let v = u32::from_le_bytes([buf[*pos + 1], buf[*pos + 2], buf[*pos + 3], buf[*pos + 4]]);
        *pos += 5;
        Some(v)
    }
}

fn encode_format_id(fmt: &SabrFormatId) -> Vec<u8> {
    let mut b = Vec::with_capacity(24);
    pb_write_i64(&mut b, 1, fmt.itag as i64);
    if let Some(lmt) = fmt.last_modified {
        pb_write_u64(&mut b, 2, lmt);
    }
    if let Some(ref xt) = fmt.xtags {
        if !xt.is_empty() {
            pb_write_str(&mut b, 3, xt);
        }
    }
    b
}

// ============================================================================
// SABR Track State & Sequential Writer
// ============================================================================

struct SabrTrackState {
    fmt: SabrFormatId,
    file: std::fs::File,
    path: PathBuf,
    init_written: bool,
    /// Highest contiguous segment index written to disk (1-based)
    contiguous_end_seg: i32,
    /// Segments received ahead of `contiguous_end_seg + 1`, flushed strictly in order
    pending_segs: BTreeMap<i32, (Vec<u8>, i64, i64, i32)>,
    seen_segs: HashSet<i32>,
    dur_ms: i64,
    dur_ticks: i64,
    timescale: i32,
    total_segs: Option<i64>,
    eof: bool,
    bytes_written: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SabrTrackCheckpoint {
    itag: i32,
    init_written: bool,
    contiguous_end_seg: i32,
    dur_ms: i64,
    dur_ticks: i64,
    timescale: i32,
    total_segs: Option<i64>,
    eof: bool,
    bytes_written: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SabrCheckpointFile {
    tracks: Vec<SabrTrackCheckpoint>,
}

impl SabrTrackState {
    fn new(fmt: SabrFormatId, path: PathBuf) -> Result<Self, BarqBeamError> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)?;
        Ok(Self {
            fmt,
            file,
            path,
            init_written: false,
            contiguous_end_seg: 0,
            pending_segs: BTreeMap::new(),
            seen_segs: HashSet::new(),
            dur_ms: 0,
            dur_ticks: 0,
            timescale: 1000,
            total_segs: None,
            eof: false,
            bytes_written: 0,
        })
    }

    fn open_or_resume(
        fmt: SabrFormatId,
        path: PathBuf,
        cp: Option<&SabrTrackCheckpoint>,
    ) -> Result<Self, BarqBeamError> {
        if let Some(c) = cp {
            if c.itag == fmt.itag && c.bytes_written > 0 {
                if let Ok(meta) = std::fs::metadata(&path) {
                    if meta.len() == c.bytes_written {
                        let file = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&path)?;
                        let mut seen_segs = HashSet::new();
                        for s in 1..=c.contiguous_end_seg {
                            seen_segs.insert(s);
                        }
                        return Ok(Self {
                            fmt,
                            file,
                            path,
                            init_written: c.init_written,
                            contiguous_end_seg: c.contiguous_end_seg,
                            pending_segs: BTreeMap::new(),
                            seen_segs,
                            dur_ms: c.dur_ms,
                            dur_ticks: c.dur_ticks,
                            timescale: c.timescale.max(1),
                            total_segs: c.total_segs,
                            eof: c.eof,
                            bytes_written: c.bytes_written,
                        });
                    }
                }
            }
        }
        Self::new(fmt, path)
    }

    fn to_checkpoint(&self) -> SabrTrackCheckpoint {
        SabrTrackCheckpoint {
            itag: self.fmt.itag,
            init_written: self.init_written,
            contiguous_end_seg: self.contiguous_end_seg,
            dur_ms: self.dur_ms,
            dur_ticks: self.dur_ticks,
            timescale: self.timescale,
            total_segs: self.total_segs,
            eof: self.eof,
            bytes_written: self.bytes_written,
        }
    }

    fn is_done(&self, clip_end_ms: Option<i64>) -> bool {
        if self.eof {
            return true;
        }
        if let Some(end_ms) = clip_end_ms {
            if self.dur_ms >= end_ms.saturating_add(6000) {
                return true;
            }
        }
        if let Some(tot) = self.total_segs {
            if tot > 0 && (self.contiguous_end_seg as i64) >= tot {
                return true;
            }
        }
        false
    }

    fn commit_init(&mut self, data: &[u8]) -> Result<u64, BarqBeamError> {
        if self.init_written || data.is_empty() {
            return Ok(0);
        }
        self.file.write_all(data)?;
        self.init_written = true;
        self.bytes_written += data.len() as u64;
        self.flush_contiguous()?;
        Ok(data.len() as u64)
    }

    fn commit_segment(
        &mut self,
        seg_num: i32,
        data: Vec<u8>,
        dur_ms: i64,
        dur_ticks: i64,
        timescale: i32,
    ) -> Result<u64, BarqBeamError> {
        if seg_num <= 0 || data.is_empty() || self.seen_segs.contains(&seg_num) {
            return Ok(0);
        }
        self.seen_segs.insert(seg_num);
        self.pending_segs
            .insert(seg_num, (data, dur_ms, dur_ticks, timescale));
        self.flush_contiguous()
    }

    fn flush_contiguous(&mut self) -> Result<u64, BarqBeamError> {
        if !self.init_written {
            return Ok(0);
        }
        let mut newly_written = 0u64;
        loop {
            let next_seg = self.contiguous_end_seg + 1;
            let Some((data, dms, dticks, ts)) = self.pending_segs.remove(&next_seg) else {
                break;
            };
            self.file.write_all(&data)?;
            let len = data.len() as u64;
            self.bytes_written += len;
            newly_written += len;
            self.contiguous_end_seg = next_seg;
            if dticks > 0 {
                self.dur_ticks += dticks;
                if ts > 0 {
                    self.timescale = ts;
                }
            }
            if self.dur_ticks > 0 && self.timescale > 0 {
                self.dur_ms = (self.dur_ticks.saturating_mul(1000)) / (self.timescale as i64);
            } else {
                self.dur_ms += dms;
            }
        }
        Ok(newly_written)
    }

    fn flush_remaining(&mut self) -> Result<(), BarqBeamError> {
        let keys: Vec<i32> = self.pending_segs.keys().copied().collect();
        for k in keys {
            if let Some((data, dms, dticks, ts)) = self.pending_segs.remove(&k) {
                self.file.write_all(&data)?;
                self.bytes_written += data.len() as u64;
                if k > self.contiguous_end_seg {
                    self.contiguous_end_seg = k;
                }
                if dticks > 0 {
                    self.dur_ticks += dticks;
                    if ts > 0 {
                        self.timescale = ts;
                    }
                }
                if self.dur_ticks > 0 && self.timescale > 0 {
                    self.dur_ms = (self.dur_ticks.saturating_mul(1000)) / (self.timescale as i64);
                } else {
                    self.dur_ms += dms;
                }
            }
        }
        self.file.flush()?;
        Ok(())
    }

    fn encode_buffered_range(&self) -> Option<Vec<u8>> {
        if self.contiguous_end_seg <= 0 {
            return None;
        }
        let mut br = Vec::with_capacity(64);
        pb_write_bytes(&mut br, 1, &encode_format_id(&self.fmt));
        pb_write_i64(&mut br, 2, 0);
        pb_write_i64(&mut br, 3, self.dur_ms);
        pb_write_i64(&mut br, 4, 1);
        pb_write_i64(&mut br, 5, self.contiguous_end_seg as i64);
        if self.dur_ticks > 0 {
            let mut tr = Vec::with_capacity(24);
            pb_write_i64(&mut tr, 1, 0);
            pb_write_i64(&mut tr, 2, self.dur_ticks);
            pb_write_i64(&mut tr, 3, self.timescale as i64);
            pb_write_bytes(&mut br, 6, &tr);
        }
        Some(br)
    }
}

#[derive(Debug, Clone)]
struct ActiveUmpSegment {
    itag: i32,
    is_init: bool,
    seg_num: i32,
    dur_ms: i64,
    dur_ticks: i64,
    timescale: i32,
    buf: Vec<u8>,
}

/// Download video and/or audio tracks from YouTube via Pure-Rust SABR/UMP protocol.
///
/// Writes sequential fMP4 / WebM track files into `work_dir` (`sabr_video.bin`, `sabr_audio.bin`)
/// and emits live `CoreEvent::DownloadProgress` updates.
pub async fn download_sabr_tracks(
    core: &crate::BarqBeamCore,
    download_id: Uuid,
    client: &Client,
    spec: &SabrStreamRequest,
    work_dir: &Path,
    extra_headers: &[(String, String)],
    clip_end_sec: Option<f64>,
    cancel_token: &AtomicBool,
) -> Result<(Option<PathBuf>, Option<PathBuf>, u64), BarqBeamError> {
    let clip_end_ms = clip_end_sec
        .filter(|e| e.is_finite() && *e >= 0.0)
        .map(|e| (e * 1000.0).round() as i64);
    let mut ucfg_bytes = b64_decode_any(&spec.ustreamer_config).ok_or_else(|| {
        BarqBeamError::InvalidOperation("Invalid base64 in SABR ustreamer_config".to_string())
    })?;
    let po_token_bytes = spec
        .po_token
        .as_deref()
        .filter(|s| !s.is_empty())
        .and_then(b64_decode_any);

    let checkpoint_path = work_dir.join("sabr_state.json");
    let loaded_cp: Option<SabrCheckpointFile> = std::fs::read(&checkpoint_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let find_cp = |itag: i32| -> Option<&SabrTrackCheckpoint> {
        loaded_cp
            .as_ref()
            .and_then(|cp| cp.tracks.iter().find(|t| t.itag == itag))
    };

    let mut tracks: HashMap<i32, SabrTrackState> = HashMap::new();
    let v_itag = spec.video.as_ref().map(|v| v.itag);
    let a_itag = spec.audio.as_ref().map(|a| a.itag);

    if let Some(ref vf) = spec.video {
        tracks.insert(
            vf.itag,
            SabrTrackState::open_or_resume(
                vf.clone(),
                work_dir.join("sabr_video.bin"),
                find_cp(vf.itag),
            )?,
        );
    }
    if let Some(ref af) = spec.audio {
        tracks.insert(
            af.itag,
            SabrTrackState::open_or_resume(
                af.clone(),
                work_dir.join("sabr_audio.bin"),
                find_cp(af.itag),
            )?,
        );
    }
    if tracks.is_empty() {
        return Err(BarqBeamError::InvalidOperation(
            "SABR request has neither video nor audio format".to_string(),
        ));
    }

    let mut cur_url = spec.sabr_url.clone();
    let mut playback_cookie: Option<Vec<u8>> = None;
    let mut sabr_contexts: HashMap<i32, Vec<u8>> = HashMap::new();
    let mut active_sabr_context_types: HashSet<i32> = HashSet::new();
    let mut reload_count: u32 = 0;
    let mut consecutive_empty = 0u32;
    let resumed_bytes: u64 = tracks.values().map(|t| t.bytes_written).sum();
    let mut total_bytes_dl: u64 = resumed_bytes;
    let start_time = std::time::Instant::now();
    let mut last_emit = std::time::Instant::now();

    if resumed_bytes > 0 {
        let est_total = spec.estimated_size.map(|e| e.max(resumed_bytes));
        core.emit(CoreEvent::DownloadProgress {
            id: download_id,
            downloaded: resumed_bytes,
            total: est_total,
            speed: 0,
            eta: None,
        });
    }

    let effective_cookie = spec.cookies.as_deref().or_else(|| {
        extra_headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
            .map(|(_, v)| v.as_str())
    });

    for rn in 0u32..4000 {
        if cancel_token.load(Ordering::Acquire) {
            return Err(BarqBeamError::InvalidOperation(
                "Download cancelled/paused by user".to_string(),
            ));
        }

        let v_done = v_itag
            .and_then(|it| tracks.get(&it))
            .map(|t| t.is_done(clip_end_ms))
            .unwrap_or(true);
        let a_done = a_itag
            .and_then(|it| tracks.get(&it))
            .map(|t| t.is_done(clip_end_ms))
            .unwrap_or(true);
        if v_done && a_done {
            break;
        }

        // enabled_track_types_bitfield: 0 = audio+video, 1 = audio-only, 2 = video-only
        let track_bitfield: i64 = match (!v_done, !a_done) {
            (true, true) => 0,
            (false, true) => 1,
            (true, false) => 2,
            (false, false) => break,
        };

        // Player time tracks the slowest active track so YouTube keeps streaming new segments
        let mut active_times = Vec::new();
        if !v_done {
            if let Some(t) = v_itag.and_then(|it| tracks.get(&it)) {
                active_times.push(t.dur_ms);
            }
        }
        if !a_done {
            if let Some(t) = a_itag.and_then(|it| tracks.get(&it)) {
                active_times.push(t.dur_ms);
            }
        }
        let player_time_ms = active_times.into_iter().min().unwrap_or(0);

        // Build VideoPlaybackAbrRequest protobuf
        let elapsed_wall_ms = start_time.elapsed().as_millis() as i64;
        let mut abr_state = Vec::with_capacity(64);
        pb_write_i64(&mut abr_state, 22, 0); // client_viewport_is_flexible = false
        pb_write_i64(&mut abr_state, 23, 100_000_000); // bandwidth_estimate_bytes_per_sec (100 MB/s)
        pb_write_i64(&mut abr_state, 28, player_time_ms);
        pb_write_i64(&mut abr_state, 29, elapsed_wall_ms); // time_since_last_seek
        pb_write_i64(&mut abr_state, 34, 2); // visibility (fullscreen)
        pb_write_i64(&mut abr_state, 36, elapsed_wall_ms); // elapsed_wall_time_ms
        pb_write_i64(&mut abr_state, 39, elapsed_wall_ms); // time_since_last_action_ms
        pb_write_i64(&mut abr_state, 40, track_bitfield);
        pb_write_i64(&mut abr_state, 71, 1); // enable_sabr_host_fallback = true

        let mut cinfo = Vec::with_capacity(32);
        pb_write_i64(&mut cinfo, 16, spec.client_name as i64);
        pb_write_str(&mut cinfo, 17, &spec.client_version);

        let mut sctx = Vec::with_capacity(128);
        pb_write_bytes(&mut sctx, 1, &cinfo);
        if let Some(ref pot) = po_token_bytes {
            pb_write_bytes(&mut sctx, 2, pot);
        }
        if let Some(ref ck) = playback_cookie {
            pb_write_bytes(&mut sctx, 3, ck);
        }
        for (&ctx_type, ctx_val) in &sabr_contexts {
            if active_sabr_context_types.contains(&ctx_type) {
                let mut sc = Vec::with_capacity(ctx_val.len() + 8);
                pb_write_i64(&mut sc, 1, ctx_type as i64);
                pb_write_bytes(&mut sc, 2, ctx_val);
                pb_write_bytes(&mut sctx, 5, &sc);
            } else {
                pb_write_i64(&mut sctx, 6, ctx_type as i64);
            }
        }

        let mut req_pb = Vec::with_capacity(512);
        pb_write_bytes(&mut req_pb, 1, &abr_state);
        for t in tracks.values() {
            if t.init_written {
                pb_write_bytes(&mut req_pb, 2, &encode_format_id(&t.fmt));
            }
            if let Some(br) = t.encode_buffered_range() {
                pb_write_bytes(&mut req_pb, 3, &br);
            }
        }
        pb_write_bytes(&mut req_pb, 5, &ucfg_bytes);
        if let Some(ref af) = spec.audio {
            if !a_done {
                pb_write_bytes(&mut req_pb, 16, &encode_format_id(af));
            }
        }
        if let Some(ref vf) = spec.video {
            if !v_done {
                pb_write_bytes(&mut req_pb, 17, &encode_format_id(vf));
            }
        }
        pb_write_bytes(&mut req_pb, 19, &sctx);

        let sep = if cur_url.contains('?') { '&' } else { '?' };
        let post_url = format!("{}{}rn={}", cur_url, sep, rn);

        // Execute SABR POST with retry on transient errors
        let mut raw_opt: Option<Vec<u8>> = None;
        let mut last_http_err: Option<BarqBeamError> = None;
        for attempt in 0..3 {
            if cancel_token.load(Ordering::Acquire) {
                return Err(BarqBeamError::InvalidOperation(
                    "Download cancelled/paused by user".to_string(),
                ));
            }
            let mut req = client
                .post(&post_url)
                .header("Content-Type", "application/x-protobuf")
                .header("Accept", "application/vnd.yt-ump")
                .header("User-Agent", &spec.user_agent)
                .body(req_pb.clone());
            if let Some(ck) = effective_cookie {
                req = req.header("Cookie", ck);
            }
            if spec.client_name == 1 {
                req = req
                    .header("Origin", "https://www.youtube.com")
                    .header("Referer", "https://www.youtube.com/");
            }

            match req.send().await {
                Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                    Ok(b) => {
                        raw_opt = Some(b.to_vec());
                        break;
                    }
                    Err(e) => {
                        last_http_err = Some(BarqBeamError::Network(e));
                    }
                },
                Ok(resp) => {
                    let s = resp.status().as_u16();
                    if s == 403 || s == 410 {
                        return Err(BarqBeamError::LinkExpired {
                            status: s,
                            url: cur_url.clone(),
                        });
                    }
                    last_http_err = Some(BarqBeamError::ServerError {
                        status: s,
                        message: format!("SABR HTTP {}", s),
                    });
                }
                Err(e) => {
                    last_http_err = Some(BarqBeamError::Network(e));
                }
            }
            if attempt < 2 {
                tokio::time::sleep(std::time::Duration::from_millis(400 * (1 << attempt))).await;
            }
        }

        let raw = match raw_opt {
            Some(b) => b,
            None => {
                return Err(last_http_err.unwrap_or_else(|| {
                    BarqBeamError::Unknown("SABR POST failed with no response".to_string())
                }));
            }
        };

        // Decode UMP framing
        let mut pos = 0usize;
        let mut active_segs: HashMap<u32, ActiveUmpSegment> = HashMap::new();
        let mut round_media_bytes = 0u64;
        let mut redirected = false;
        let mut backoff_ms: u64 = 0;
        let mut prot_status: Option<i32> = None;
        let mut sabr_err: Option<(String, i32)> = None;
        let mut reload_requested = false;
        let mut reload_token: Option<String> = None;

        while pos < raw.len() {
            let Some(part_type) = read_ump_varint(&raw, &mut pos) else {
                break;
            };
            let Some(part_size) = read_ump_varint(&raw, &mut pos) else {
                break;
            };
            let psz = part_size as usize;
            if pos.saturating_add(psz) > raw.len() {
                break;
            }
            let part = &raw[pos..pos + psz];
            pos += psz;

            match part_type {
                // FORMAT_INITIALIZATION_METADATA (42)
                42 => {
                    let mut fmt_itag: Option<i32> = None;
                    let mut end_seg_num: Option<i64> = None;
                    for (fn_id, val) in parse_pb(part) {
                        match (fn_id, val) {
                            (2, PbVal::Bytes(fid_bytes)) => {
                                for (k, v) in parse_pb(fid_bytes) {
                                    if k == 1 {
                                        if let PbVal::Varint(it) = v {
                                            fmt_itag = Some(it as i32);
                                        }
                                    }
                                }
                            }
                            (4, PbVal::Varint(n)) => {
                                end_seg_num = Some(n as i64);
                            }
                            _ => {}
                        }
                    }
                    if let (Some(it), Some(tot)) = (fmt_itag, end_seg_num) {
                        if let Some(tr) = tracks.get_mut(&it) {
                            tr.total_segs = Some(tot);
                        }
                    }
                }
                // MEDIA_HEADER (20)
                20 => {
                    let mut hid = 0u32;
                    let mut itag = 0i32;
                    let mut is_init = false;
                    let mut seg_num = 0i32;
                    let mut dur_ms = 0i64;
                    let mut dur_ticks = 0i64;
                    let mut timescale = 1000i32;
                    let mut seg_len = 0usize;

                    for (fn_id, val) in parse_pb(part) {
                        match (fn_id, val) {
                            (1, PbVal::Varint(v)) => hid = v as u32,
                            (3, PbVal::Varint(v)) => itag = v as i32,
                            (8, PbVal::Varint(v)) => is_init = v != 0,
                            (9, PbVal::Varint(v)) => seg_num = v as i32,
                            (12, PbVal::Varint(v)) => dur_ms = v as i64,
                            (14, PbVal::Varint(v)) => seg_len = (v as usize).min(32 * 1024 * 1024),
                            (15, PbVal::Bytes(tr_bytes)) => {
                                for (tk, tv) in parse_pb(tr_bytes) {
                                    match (tk, tv) {
                                        (2, PbVal::Varint(v)) => dur_ticks = v as i64,
                                        (3, PbVal::Varint(v)) => timescale = (v as i32).max(1),
                                        _ => {}
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    if dur_ms == 0 && dur_ticks > 0 {
                        dur_ms = (dur_ticks.saturating_mul(1000)) / (timescale as i64);
                    }
                    active_segs.insert(
                        hid,
                        ActiveUmpSegment {
                            itag,
                            is_init,
                            seg_num,
                            dur_ms,
                            dur_ticks,
                            timescale,
                            buf: Vec::with_capacity(seg_len),
                        },
                    );
                }
                // MEDIA (21)
                21 => {
                    let mut p = 0usize;
                    if let Some(hid) = read_ump_varint(part, &mut p) {
                        if let Some(seg) = active_segs.get_mut(&hid) {
                            let chunk = &part[p..];
                            seg.buf.extend_from_slice(chunk);
                            round_media_bytes += chunk.len() as u64;
                        }
                    }
                }
                // MEDIA_END (22)
                22 => {
                    let mut p = 0usize;
                    if let Some(hid) = read_ump_varint(part, &mut p) {
                        if let Some(seg) = active_segs.remove(&hid) {
                            if let Some(tr) = tracks.get_mut(&seg.itag) {
                                let written = if seg.is_init {
                                    tr.commit_init(&seg.buf)?
                                } else {
                                    tr.commit_segment(
                                        seg.seg_num,
                                        seg.buf,
                                        seg.dur_ms,
                                        seg.dur_ticks,
                                        seg.timescale,
                                    )?
                                };
                                total_bytes_dl += written;
                            }
                        }
                    }
                }
                // NEXT_REQUEST_POLICY (35)
                35 => {
                    for (fn_id, val) in parse_pb(part) {
                        match (fn_id, val) {
                            (4, PbVal::Varint(ms)) => backoff_ms = ms.min(2000),
                            (7, PbVal::Bytes(ck)) => playback_cookie = Some(ck.to_vec()),
                            _ => {}
                        }
                    }
                }
                // SABR_REDIRECT (43)
                43 => {
                    for (fn_id, val) in parse_pb(part) {
                        if fn_id == 1 {
                            if let PbVal::Bytes(u) = val {
                                if let Ok(s) = std::str::from_utf8(u) {
                                    if !s.is_empty() {
                                        cur_url = s.to_string();
                                        redirected = true;
                                    }
                                }
                            }
                        }
                    }
                }
                // SABR_ERROR (44)
                44 => {
                    let mut etype = String::new();
                    let mut code = 0i32;
                    for (fn_id, val) in parse_pb(part) {
                        match (fn_id, val) {
                            (1, PbVal::Bytes(b)) => {
                                etype = String::from_utf8_lossy(b).to_string();
                            }
                            (2, PbVal::Varint(c)) => code = c as i32,
                            _ => {}
                        }
                    }
                    sabr_err = Some((etype, code));
                }
                // RELOAD_PLAYER_RESPONSE (46)
                46 => {
                    for (fn_id, val) in parse_pb(part) {
                        if fn_id == 1 {
                            if let PbVal::Bytes(inner) = val {
                                for (k, v) in parse_pb(inner) {
                                    if k == 1 {
                                        if let PbVal::Bytes(tok) = v {
                                            if let Ok(s) = std::str::from_utf8(tok) {
                                                if !s.is_empty() {
                                                    reload_token = Some(s.to_string());
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    reload_requested = true;
                }
                // SABR_CONTEXT_UPDATE (57)
                57 => {
                    let mut ctype: Option<i32> = None;
                    let mut cval: Option<Vec<u8>> = None;
                    let mut send_by_default = false;
                    let mut write_policy = 0u64;
                    for (fn_id, val) in parse_pb(part) {
                        match (fn_id, val) {
                            (1, PbVal::Varint(v)) => ctype = Some(v as i32),
                            (3, PbVal::Bytes(b)) => cval = Some(b.to_vec()),
                            (4, PbVal::Varint(v)) => send_by_default = v != 0,
                            (5, PbVal::Varint(v)) => write_policy = v,
                            _ => {}
                        }
                    }
                    if let (Some(t), Some(v)) = (ctype, cval) {
                        let keep_existing = write_policy == 2 && sabr_contexts.contains_key(&t);
                        if !keep_existing {
                            sabr_contexts.insert(t, v);
                        }
                        if send_by_default {
                            active_sabr_context_types.insert(t);
                        }
                    }
                }
                // STREAM_PROTECTION_STATUS (58)
                58 => {
                    for (fn_id, val) in parse_pb(part) {
                        if fn_id == 1 {
                            if let PbVal::Varint(st) = val {
                                prot_status = Some(st as i32);
                            }
                        }
                    }
                }
                // SABR_CONTEXT_SENDING_POLICY (59)
                59 => {
                    for (fn_id, val) in parse_pb(part) {
                        if let PbVal::Varint(v) = val {
                            let policy_type = v as i32;
                            match fn_id {
                                1 => {
                                    active_sabr_context_types.insert(policy_type);
                                }
                                2 => {
                                    active_sabr_context_types.remove(&policy_type);
                                }
                                3 => {
                                    active_sabr_context_types.remove(&policy_type);
                                    sabr_contexts.remove(&policy_type);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                // END_OF_TRACK (62)
                62 => {
                    for (fn_id, val) in parse_pb(part) {
                        if fn_id == 1 {
                            if let PbVal::Bytes(fid_bytes) = val {
                                for (k, v) in parse_pb(fid_bytes) {
                                    if k == 1 {
                                        if let PbVal::Varint(it) = v {
                                            if let Some(tr) = tracks.get_mut(&(it as i32)) {
                                                tr.eof = true;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        // Flush any segments that finished without an explicit MEDIA_END
        for (_, seg) in active_segs {
            if !seg.buf.is_empty() {
                if let Some(tr) = tracks.get_mut(&seg.itag) {
                    let written = if seg.is_init {
                        tr.commit_init(&seg.buf)?
                    } else {
                        tr.commit_segment(
                            seg.seg_num,
                            seg.buf,
                            seg.dur_ms,
                            seg.dur_ticks,
                            seg.timescale,
                        )?
                    };
                    total_bytes_dl += written;
                }
            }
        }

        if let Some((etype, code)) = sabr_err {
            if total_bytes_dl == 0 {
                if reload_count < 2
                    && spec.video_id.is_some()
                    && (etype.contains("malformed_config")
                        || etype.contains("invalid")
                        || code == 2)
                {
                    tracing::warn!(
                        "[SABR] {} (code {}) — reloading fresh session for {:?}",
                        etype,
                        code,
                        spec.video_id
                    );
                    reload_requested = true;
                } else {
                    return Err(BarqBeamError::ServerError {
                        status: 400,
                        message: format!("YouTube SABR error {} (code {})", etype, code),
                    });
                }
            }
        }

        if round_media_bytes > 0 || redirected {
            consecutive_empty = 0;
        } else {
            consecutive_empty += 1;
            if consecutive_empty == 2 && !reload_requested && reload_count < 2 && spec.video_id.is_some() {
                reload_requested = true;
            }
        }

        if reload_requested {
            for tr in tracks.values_mut() {
                let _ = tr.file.flush();
            }
            let cp = SabrCheckpointFile {
                tracks: tracks.values().map(|t| t.to_checkpoint()).collect(),
            };
            if let Ok(cp_json) = serde_json::to_vec(&cp) {
                let _ = std::fs::write(&checkpoint_path, cp_json);
            }

            if reload_count < 16 {
                if let Some(ref vid) = spec.video_id {
                    reload_count += 1;
                    match crate::media::youtube::reload_youtube_sabr_session(
                        client,
                        vid,
                        spec.client_name,
                        &spec.client_version,
                        &spec.user_agent,
                        reload_token.as_deref(),
                        effective_cookie,
                    )
                    .await
                    {
                        Ok((new_url, new_ucfg_str)) => {
                            if let Some(new_ucfg) = b64_decode_any(&new_ucfg_str) {
                                cur_url = new_url;
                                ucfg_bytes = new_ucfg;
                                playback_cookie = None;
                                sabr_contexts.clear();
                                active_sabr_context_types.clear();
                                consecutive_empty = 0;
                                continue;
                            }
                        }
                        Err(e) => {
                            tracing::warn!("[SABR] Mid-stream session reload failed: {}", e);
                        }
                    }
                }
            }
            return Err(BarqBeamError::LinkExpired {
                status: 403,
                url: cur_url.clone(),
            });
        }

        if prot_status == Some(3) && round_media_bytes == 0 {
            return Err(BarqBeamError::LinkExpired {
                status: 403,
                url: cur_url.clone(),
            });
        }

        if consecutive_empty >= 3 {
            break;
        }

        if round_media_bytes > 0 {
            for tr in tracks.values_mut() {
                let _ = tr.file.flush();
            }
            let cp = SabrCheckpointFile {
                tracks: tracks.values().map(|t| t.to_checkpoint()).collect(),
            };
            if let Ok(cp_json) = serde_json::to_vec(&cp) {
                let _ = std::fs::write(&checkpoint_path, cp_json);
            }
        }

        if last_emit.elapsed().as_millis() >= 250 || round_media_bytes > 0 {
            let elapsed = start_time.elapsed().as_secs_f64().max(0.05);
            let session_bytes = total_bytes_dl.saturating_sub(resumed_bytes);
            let speed = (session_bytes as f64 / elapsed) as u64;
            let est_total = spec
                .estimated_size
                .map(|e| e.max(total_bytes_dl))
                .or_else(|| {
                    // Estimate from segment progress when Content-Length wasn't supplied
                    let mut sum_cur = 0u64;
                    let mut sum_tot = 0u64;
                    for t in tracks.values() {
                        if let Some(tot) = t.total_segs {
                            if tot > 0 && t.contiguous_end_seg > 0 {
                                sum_cur += t.contiguous_end_seg as u64;
                                sum_tot += tot as u64;
                            }
                        }
                    }
                    if sum_cur > 0 && sum_tot > sum_cur {
                        Some((total_bytes_dl * sum_tot) / sum_cur)
                    } else {
                        None
                    }
                });
            let eta = est_total.and_then(|tot| {
                if speed > 0 && tot > total_bytes_dl {
                    Some((tot - total_bytes_dl) / speed)
                } else {
                    None
                }
            });
            core.emit(CoreEvent::DownloadProgress {
                id: download_id,
                downloaded: total_bytes_dl,
                total: est_total,
                speed,
                eta,
            });
            last_emit = std::time::Instant::now();
        }

        if backoff_ms > 0 && round_media_bytes == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(backoff_ms)).await;
        }
    }

    for tr in tracks.values_mut() {
        tr.flush_remaining()?;
    }

    let is_track_complete = |t: &SabrTrackState| {
        t.is_done(clip_end_ms) || (t.total_segs.is_none() && t.bytes_written > 0)
    };
    let v_complete = v_itag
        .and_then(|it| tracks.get(&it))
        .map(is_track_complete)
        .unwrap_or(true);
    let a_complete = a_itag
        .and_then(|it| tracks.get(&it))
        .map(is_track_complete)
        .unwrap_or(true);
    if !v_complete || !a_complete {
        for tr in tracks.values_mut() {
            let _ = tr.file.flush();
        }
        let cp = SabrCheckpointFile {
            tracks: tracks.values().map(|t| t.to_checkpoint()).collect(),
        };
        if let Ok(cp_json) = serde_json::to_vec(&cp) {
            let _ = std::fs::write(&checkpoint_path, cp_json);
        }
        return Err(BarqBeamError::LinkExpired {
            status: 403,
            url: cur_url.clone(),
        });
    }

    let v_path = v_itag.and_then(|it| {
        tracks
            .get(&it)
            .filter(|t| t.bytes_written > 0)
            .map(|t| t.path.clone())
    });
    let a_path = a_itag.and_then(|it| {
        tracks
            .get(&it)
            .filter(|t| t.bytes_written > 0)
            .map(|t| t.path.clone())
    });

    if v_path.is_none() && a_path.is_none() {
        return Err(BarqBeamError::InvalidOperation(
            "YouTube SABR stream returned 0 media bytes".to_string(),
        ));
    }

    Ok((v_path, a_path, total_bytes_dl))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_b64_roundtrip_standard_and_urlsafe() {
        let data = b"\x00\x01\xff\xfeHello BarqBeam SABR! \x80\x81\x82";
        let enc = b64url_encode(data);
        assert!(!enc.contains('='));
        assert!(!enc.contains('+'));
        assert!(!enc.contains('/'));
        assert_eq!(b64_decode_any(&enc).as_deref(), Some(&data[..]));

        // Unpadded standard/URL-safe mixed inputs (like ustreamerConfig)
        let std_b64 = "AAH__khlbGxvIFZvbHRETQ==";
        let url_unpadded = "AAH__khlbGxvIFZvbHRETQ";
        assert_eq!(b64_decode_any(std_b64), b64_decode_any(url_unpadded));
    }

    #[test]
    fn test_sabr_url_roundtrip() {
        let req = SabrStreamRequest {
            sabr_url: "https://rr1---sn.googlevideo.com/videoplayback?sabr=1".to_string(),
            ustreamer_config: "CgJVUw".to_string(),
            po_token: Some("AQIDBA==".to_string()),
            client_name: 1,
            client_version: "2.20250923.00.00".to_string(),
            user_agent: "Mozilla/5.0".to_string(),
            cookies: None,
            video: Some(SabrFormatId {
                itag: 137,
                last_modified: Some(1700000000),
                xtags: None,
            }),
            audio: Some(SabrFormatId {
                itag: 140,
                last_modified: Some(1700000001),
                xtags: None,
            }),
            estimated_size: Some(42_000_000),
            video_id: Some("aqz-KE-bpKQ".to_string()),
        };
        let encoded = encode_sabr_url(&req);
        assert!(is_sabr_url(&encoded));
        let decoded = decode_sabr_url(&encoded).expect("decode sabr url");
        assert_eq!(decoded.client_name, 1);
        assert_eq!(decoded.video.unwrap().itag, 137);
        assert_eq!(decoded.audio.unwrap().itag, 140);
    }

    #[test]
    fn test_ump_varint_all_widths() {
        // 1-byte (< 128)
        let mut p = 0;
        assert_eq!(read_ump_varint(&[42], &mut p), Some(42));
        assert_eq!(p, 1);

        // 2-byte (128..191): (0x81 & 0x3F) | (0x02 << 6) = 1 | 128 = 129
        p = 0;
        assert_eq!(read_ump_varint(&[0x81, 0x02], &mut p), Some(129));
        assert_eq!(p, 2);

        // 3-byte (192..223): (0xC1 & 0x1F) | (0x02 << 5) | (0x01 << 13) = 1 + 64 + 8192 = 8257
        p = 0;
        assert_eq!(read_ump_varint(&[0xC1, 0x02, 0x01], &mut p), Some(8257));
        assert_eq!(p, 3);

        // 4-byte (224..239)
        p = 0;
        assert_eq!(
            read_ump_varint(&[0xE1, 0x00, 0x00, 0x01], &mut p),
            Some(1 | (1 << 20))
        );
        assert_eq!(p, 4);

        // 5-byte (>= 240): prefix 0xF0 + LE u32
        p = 0;
        assert_eq!(
            read_ump_varint(&[0xF0, 0x78, 0x56, 0x34, 0x12], &mut p),
            Some(0x1234_5678)
        );
        assert_eq!(p, 5);
    }
}
