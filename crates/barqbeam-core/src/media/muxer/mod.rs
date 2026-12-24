//! Pure-Rust Zero-FFmpeg Media Remuxer (`MP4` / `fMP4` / `MPEG-TS -> MP4` / `WebM` / `MKV`).

pub mod aes128;
pub mod ebml_muxer;
pub mod mp4_muxer;
pub mod ts_to_mp4;

use crate::error::BarqBeamError;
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
/// Returns the final written file path (adjusted to `.mp4` or `.webm` when container upgrades).
pub fn mux_streams(
    video_path: &Path,
    audio_path: Option<&Path>,
    desired_output_path: &Path,
) -> Result<PathBuf, BarqBeamError> {
    let v_kind = detect_container_from_file(video_path)?;
    let a_kind = match audio_path {
        Some(ap) => Some(detect_container_from_file(ap)?),
        None => None,
    };

    match (v_kind, a_kind) {
        (MuxInputKind::MpegTs, None) => {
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
        (MuxInputKind::Mp4, None) => {
            let out_mp4 = desired_output_path.with_extension("mp4");
            mp4_muxer::mux_mp4_files(video_path, None, &out_mp4)?;
            Ok(out_mp4)
        }
        (MuxInputKind::Mp4, Some(MuxInputKind::Mp4)) => {
            let out_mp4 = desired_output_path.with_extension("mp4");
            mp4_muxer::mux_mp4_files(video_path, audio_path, &out_mp4)?;
            Ok(out_mp4)
        }
        (MuxInputKind::WebM, None) | (MuxInputKind::WebM, Some(MuxInputKind::WebM)) => {
            let out_webm = desired_output_path.with_extension("webm");
            ebml_muxer::mux_webm_files(video_path, audio_path, &out_webm)?;
            Ok(out_webm)
        }
        (MuxInputKind::MpegTs, Some(MuxInputKind::Mp4)) => {
            // Demux TS to temporary MP4 first, then merge with companion audio MP4.
            let ts_tmp = video_path.with_extension("ts_video_tmp.mp4");
            let remuxed = ts_to_mp4::remux_ts_to_mp4(video_path, &ts_tmp)?;
            if remuxed {
                let out_mp4 = desired_output_path.with_extension("mp4");
                let res = mp4_muxer::mux_mp4_files(&ts_tmp, audio_path, &out_mp4);
                let _ = std::fs::remove_file(&ts_tmp);
                res?;
                Ok(out_mp4)
            } else {
                let _ = std::fs::remove_file(&ts_tmp);
                Err(BarqBeamError::InvalidOperation(
                    "Unsupported MPEG-TS codecs for dual-track MP4 muxing".to_string(),
                ))
            }
        }
        _ => Err(BarqBeamError::InvalidOperation(format!(
            "Unsupported media container pair for Pure-Rust remux ({:?}, {:?})",
            v_kind, a_kind
        ))),
    }
}
