//! Pure-Rust Zero-FFmpeg Media Remuxer (`MP4` / `fMP4` / `MPEG-TS -> MP4` / `WebM` / `MKV`).

pub mod aes128;
pub mod ebml_muxer;
pub mod mp4_muxer;
pub mod ts_to_mp4;

use crate::error::BarqBeamError;
pub use mp4_muxer::EmbeddedSubtitle;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuxInputKind {
    Mp4,
    MpegTs,
    WebM,
    Unknown,
}

/// Sniff container format from leading file magic bytes without scanning the whole file.
pub fn detect_container_from_file(path: &Path) -> Result<MuxInputKind, BarqBeamError> {
    let mut f = File::open(path)?;
    let mut buf = [0u8; 512];
    let n = f.read(&mut buf)?;
    if n < 8 {
        return Ok(MuxInputKind::Unknown);
    }

    // EBML / WebM / Matroska magic: 1A 45 DF A3
    if buf[0] == 0x1A && buf[1] == 0x45 && buf[2] == 0xDF && buf[3] == 0xA3 {
        return Ok(MuxInputKind::WebM);
    }

    // ISO BMFF MP4 / fMP4 / M4A magic: `ftyp`, `styp`, `moov`, `moof`, `sidx` at offset 4..8
    let tag = &buf[4..8];
    if matches!(tag, b"ftyp" | b"styp" | b"moov" | b"moof" | b"sidx" | b"free") {
        return Ok(MuxInputKind::Mp4);
    }

    // MPEG-TS sync bytes: 0x47 separated by 188 bytes
    if buf[0] == 0x47 && (n < 189 || buf[188] == 0x47) {
        return Ok(MuxInputKind::MpegTs);
    }
    if buf[..n.min(64)].iter().position(|&b| b == 0x47).is_some()
        && n >= 256
        && (0..n.saturating_sub(188)).any(|i| buf[i] == 0x47 && buf[i + 188] == 0x47)
    {
        return Ok(MuxInputKind::MpegTs);
    }

    Ok(MuxInputKind::Unknown)
}

/// Automatically remux a video stream (and optional companion audio stream) into a clean
/// seekable output container using Pure Rust (zero FFmpeg).
///
/// Returns the final written file path (adjusted to `.mp4`, `.m4a`, or `.webm` when container upgrades).
pub fn mux_streams(
    video_path: &Path,
    audio_path: Option<&Path>,
    desired_output_path: &Path,
) -> Result<PathBuf, BarqBeamError> {
    mux_streams_with_options(video_path, audio_path, desired_output_path, 0.0, 0.0, None, false)
}

/// Remux media streams with optional clip range trimming, per-track start offsets, and audio-only mode.
pub fn mux_streams_with_options(
    video_path: &Path,
    audio_path: Option<&Path>,
    desired_output_path: &Path,
    video_base_sec: f64,
    audio_base_sec: f64,
    clip: Option<crate::media::ClipRange>,
    audio_only: bool,
) -> Result<PathBuf, BarqBeamError> {
    mux_streams_with_subtitles(
        video_path,
        audio_path,
        desired_output_path,
        video_base_sec,
        audio_base_sec,
        clip,
        audio_only,
        None,
        0.0,
    )
}

/// Remux media streams with optional clip trimming, audio-only mode, and embedded `tx3g` soft subtitles.
#[allow(clippy::too_many_arguments)]
pub fn mux_streams_with_subtitles(
    video_path: &Path,
    audio_path: Option<&Path>,
    desired_output_path: &Path,
    video_base_sec: f64,
    audio_base_sec: f64,
    clip: Option<crate::media::ClipRange>,
    audio_only: bool,
    subtitle: Option<&EmbeddedSubtitle>,
    subtitle_extra_offset_sec: f64,
) -> Result<PathBuf, BarqBeamError> {
    let v_kind = detect_container_from_file(video_path)?;
    let a_kind = match audio_path {
        Some(ap) => Some(detect_container_from_file(ap)?),
        None => None,
    };

    if audio_only {
        if let (Some(aud), Some(MuxInputKind::Mp4)) = (audio_path, a_kind) {
            let out_m4a = desired_output_path.with_extension("m4a");
            mp4_muxer::mux_mp4_files_with_options(
                aud,
                None,
                &out_m4a,
                audio_base_sec,
                0.0,
                clip,
                true,
            )?;
            return Ok(out_m4a);
        }
        if let (Some(aud), Some(MuxInputKind::WebM)) = (audio_path, a_kind) {
            let out_webm = desired_output_path.with_extension("webm");
            ebml_muxer::mux_webm_files_with_options(
                aud,
                Some(aud),
                &out_webm,
                audio_base_sec,
                audio_base_sec,
                clip,
                true,
            )?;
            return Ok(out_webm);
        }
    }

    match (v_kind, a_kind) {
        (MuxInputKind::MpegTs, None) if clip.is_none() && !audio_only && subtitle.is_none() => {
            let out_mp4 = desired_output_path.with_extension("mp4");
            if ts_to_mp4::remux_ts_to_mp4(video_path, &out_mp4)? {
                Ok(out_mp4)
            } else {
                // Keep original .ts if codec inside TS isn't H264/H265/AAC
                if video_path != desired_output_path {
                    std::fs::copy(video_path, desired_output_path)?;
                }
                Ok(desired_output_path.to_path_buf())
            }
        }
        (MuxInputKind::Mp4, None) | (MuxInputKind::Mp4, Some(MuxInputKind::Mp4)) => {
            let want_m4a = audio_only
                || desired_output_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("m4a"));
            let out_path = desired_output_path.with_extension(if want_m4a { "m4a" } else { "mp4" });
            mp4_muxer::mux_mp4_files_with_subtitles(
                video_path,
                audio_path,
                &out_path,
                video_base_sec,
                audio_base_sec,
                clip,
                audio_only,
                if want_m4a { None } else { subtitle },
                subtitle_extra_offset_sec,
            )?;
            Ok(out_path)
        }
        (MuxInputKind::WebM, None) | (MuxInputKind::WebM, Some(MuxInputKind::WebM)) => {
            let out_webm = desired_output_path.with_extension("webm");
            ebml_muxer::mux_webm_files_with_options(
                video_path,
                audio_path,
                &out_webm,
                video_base_sec,
                audio_base_sec,
                clip,
                audio_only,
            )?;
            if !audio_only {
                if let Some(sub) = subtitle {
                    let anchor_sec = clip
                        .map(|c| c.start_sec)
                        .unwrap_or(video_base_sec)
                        + subtitle_extra_offset_sec;
                    let _ = mp4_muxer::write_sidecar_srt_for_clip(
                        &out_webm,
                        sub,
                        anchor_sec,
                        clip.and_then(|c| c.end_sec).map(|e| e + subtitle_extra_offset_sec),
                    );
                }
            }
            Ok(out_webm)
        }
        (MuxInputKind::MpegTs, None) | (MuxInputKind::MpegTs, Some(MuxInputKind::Mp4)) => {
            // Demux TS to temporary MP4 first, then slice/extract/merge cleanly.
            let ts_tmp = video_path.with_extension("ts_video_tmp.mp4");
            let remuxed = ts_to_mp4::remux_ts_to_mp4(video_path, &ts_tmp)?;
            if remuxed {
                let out_ext = if audio_only { "m4a" } else { "mp4" };
                let out_path = desired_out_path_ext(desired_output_path, out_ext);
                let res = mp4_muxer::mux_mp4_files_with_subtitles(
                    &ts_tmp,
                    audio_path,
                    &out_path,
                    video_base_sec,
                    audio_base_sec,
                    clip,
                    audio_only,
                    if audio_only { None } else { subtitle },
                    subtitle_extra_offset_sec,
                );
                let _ = std::fs::remove_file(&ts_tmp);
                res?;
                Ok(out_path)
            } else {
                let _ = std::fs::remove_file(&ts_tmp);
                Err(BarqBeamError::InvalidOperation(
                    "Unsupported MPEG-TS codecs for MP4 remuxing".to_string(),
                ))
            }
        }
        _ => Err(BarqBeamError::InvalidOperation(format!(
            "Unsupported media container pair for Pure-Rust remux ({:?}, {:?})",
            v_kind, a_kind
        ))),
    }
}

#[inline]
fn desired_out_path_ext(p: &Path, ext: &str) -> PathBuf {
    p.with_extension(ext)
}
