//! Remote byte-range MP4 / fMP4 Smart Clip planner (Pure Rust).
//!
//! Probes ONLY the container header (`ftyp` + `moov` + optional `sidx`) via HTTP `Range`
//! so the media pipeline can download the exact required byte slice in **parallel**
//! across multiple HTTP `Range` segments with live per-segment progress reporting.

use crate::error::BarqBeamError;
use crate::media::dash::parse_sidx_entries;
use crate::media::muxer::mp4_muxer;
use crate::media::ClipRange;
use std::io::Cursor;

const INITIAL_PROBE_BYTES: u64 = 128 * 1024;
const MAX_SIDX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_MOOV_BYTES: u64 = 16 * 1024 * 1024;

/// Remote byte-range plan for an `sidx`-indexed fragmented MP4/M4A stream.
#[derive(Debug, Clone)]
pub struct SidxClipPlan {
    pub init_bytes: Vec<u8>,
    pub dl_start: u64,
    pub dl_end: u64,
    pub base_sec: f64,
}

/// Remote byte-range plan for a standard fast-start MP4 (`moov` ahead of `mdat`).
#[derive(Debug, Clone)]
pub struct MoovClipPlan {
    pub tracks: Vec<mp4_muxer::MuxTrack>,
    pub dl_start: u64,
    pub dl_end: u64,
    pub anchor_sec: f64,
}

#[derive(Debug, Clone)]
pub enum RangedClipPlan {
    Sidx(SidxClipPlan),
    Moov(MoovClipPlan),
    FallbackFullDownload,
}

#[inline]
fn be_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn be_u64(b: &[u8]) -> u64 {
    u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

fn parse_content_range_total(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.rsplit('/').next())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

async fn fetch_range_bytes(
    client: &reqwest::Client,
    url: &str,
    start: u64,
    end: u64,
    headers: &[(String, String)],
) -> Result<Option<(Vec<u8>, Option<u64>)>, BarqBeamError> {
    if end < start {
        return Ok(None);
    }
    let mut req = client
        .get(url)
        .header(reqwest::header::RANGE, format!("bytes={}-{}", start, end));
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req.send().await?;
    let status = resp.status();
    if status.as_u16() == 403 || status.as_u16() == 410 {
        return Err(BarqBeamError::LinkExpired {
            status: status.as_u16(),
            url: url.to_string(),
        });
    }
    if status != reqwest::StatusCode::PARTIAL_CONTENT {
        return Ok(None);
    }
    let total_len = parse_content_range_total(resp.headers());
    let bytes = resp.bytes().await?;
    if bytes.is_empty() {
        return Ok(None);
    }
    Ok(Some((bytes.to_vec(), total_len)))
}

/// Probe the leading boxes of an HTTP `Range`-capable MP4/fMP4 stream and return the exact
/// byte slice covering `[clip.start_sec, clip.end_sec]` when remotely indexable.
pub async fn probe_ranged_mp4_clip(
    client: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    clip: ClipRange,
    audio_only: bool,
    allow_direct_rewrite: bool,
) -> Result<RangedClipPlan, BarqBeamError> {
    let Some((mut buf, cr_total)) =
        fetch_range_bytes(client, url, 0, INITIAL_PROBE_BYTES - 1, headers).await?
    else {
        return Ok(RangedClipPlan::FallbackFullDownload);
    };
    let total_len = cr_total.unwrap_or(buf.len() as u64);

    if buf.len() < 12 || matches!(&buf[0..4], b"\x1a\x45\xdf\xa3") {
        // EBML / WebM or too small: fall back cleanly
        return Ok(RangedClipPlan::FallbackFullDownload);
    }

    let mut moov_box: Option<(u64, u64)> = None;
    let mut sidx_found: Option<(u64, u64, Vec<crate::media::dash::SidxEntry>)> = None;
    let mut cursor = 0usize;

    while cursor + 8 <= buf.len() {
        let size32 = be_u32(&buf[cursor..cursor + 4]);
        let kind: [u8; 4] = [
            buf[cursor + 4],
            buf[cursor + 5],
            buf[cursor + 6],
            buf[cursor + 7],
        ];
        let (size64, hdr_len) = if size32 == 1 {
            if cursor + 16 > buf.len() {
                break;
            }
            (be_u64(&buf[cursor + 8..cursor + 16]), 16u64)
        } else if size32 == 0 {
            (total_len.saturating_sub(cursor as u64), 8u64)
        } else {
            (size32 as u64, 8u64)
        };

        if size64 < hdr_len {
            break;
        }
        let box_off = cursor as u64;
        let box_end = box_off.saturating_add(size64);

        match &kind {
            b"sidx" => {
                if size64 > MAX_SIDX_BYTES {
                    return Ok(RangedClipPlan::FallbackFullDownload);
                }
                if box_end > buf.len() as u64 {
                    let fetch_end = box_end.saturating_sub(1);
                    let Some((extra, _)) =
                        fetch_range_bytes(client, url, buf.len() as u64, fetch_end, headers)
                            .await?
                    else {
                        return Ok(RangedClipPlan::FallbackFullDownload);
                    };
                    buf.extend_from_slice(&extra);
                }
                if box_end <= buf.len() as u64 {
                    let entries = parse_sidx_entries(&buf[cursor..box_end as usize], box_end);
                    if !entries.is_empty() {
                        sidx_found = Some((box_off, box_end, entries));
                    }
                }
            }
            b"moov" => {
                if size64 > MAX_MOOV_BYTES {
                    return Ok(RangedClipPlan::FallbackFullDownload);
                }
                moov_box = Some((box_off, box_end));
                if box_end > buf.len() as u64 {
                    let fetch_to = box_end
                        .saturating_add(65_535)
                        .min(total_len.saturating_sub(1));
                    let Some((extra, _)) =
                        fetch_range_bytes(client, url, buf.len() as u64, fetch_to, headers).await?
                    else {
                        return Ok(RangedClipPlan::FallbackFullDownload);
                    };
                    buf.extend_from_slice(&extra);
                }
            }
            b"moof" | b"mdat" => {
                break;
            }
            _ => {}
        }

        if box_end > buf.len() as u64 {
            break;
        }
        cursor = box_end as usize;
    }

    // Path A: Fragmented MP4 with `sidx` subsegment byte-range index
    if let (Some((sidx_off, sidx_end, entries)), Some((_, moov_end))) = (sidx_found, moov_box) {
        let end_limit = clip.end_sec.unwrap_or(f64::INFINITY);
        let kept: Vec<_> = entries
            .into_iter()
            .filter(|e| {
                let seg_end = e.start_sec + e.duration_sec.max(0.001);
                seg_end > clip.start_sec && e.start_sec < end_limit
            })
            .collect();

        if kept.is_empty() {
            return Err(BarqBeamError::InvalidOperation(
                "Requested clip range is outside the video duration".to_string(),
            ));
        }

        let mut init_bytes = Vec::new();
        if moov_end <= sidx_off {
            init_bytes.extend_from_slice(&buf[..sidx_off as usize]);
        } else {
            init_bytes.extend_from_slice(&buf[..sidx_off as usize]);
            if moov_end <= buf.len() as u64 && sidx_end < moov_end {
                init_bytes.extend_from_slice(&buf[sidx_end as usize..moov_end as usize]);
            }
        }

        let dl_start = kept[0].byte_range.0;
        let dl_end = kept.last().expect("kept non-empty").byte_range.1;
        if dl_start > dl_end || dl_end >= total_len {
            return Ok(RangedClipPlan::FallbackFullDownload);
        }

        return Ok(RangedClipPlan::Sidx(SidxClipPlan {
            init_bytes,
            dl_start,
            dl_end,
            base_sec: kept[0].start_sec,
        }));
    }

    // Path B: Standard fast-start MP4 (`moov` at beginning of file, no `sidx`)
    if allow_direct_rewrite {
        if let Some((_, moov_end)) = moov_box {
            if moov_end <= buf.len() as u64 {
                let prefix = &buf[..moov_end as usize];
                let mut cursor_r = Cursor::new(prefix);
                let mut tracks =
                    mp4_muxer::extract_mp4_tracks_from_reader(&mut cursor_r, prefix.len() as u64, 0)?;
                if tracks.is_empty() {
                    return Ok(RangedClipPlan::FallbackFullDownload);
                }

                let base_secs = vec![0.0; tracks.len()];
                let anchor_sec = mp4_muxer::slice_mp4_tracks(
                    &mut tracks,
                    &base_secs,
                    Some(clip),
                    audio_only,
                )?;

                let min_off = tracks
                    .iter()
                    .flat_map(|t| t.samples.iter())
                    .map(|s| s.offset)
                    .min();
                let max_end = tracks
                    .iter()
                    .flat_map(|t| t.samples.iter())
                    .map(|s| s.offset.saturating_add(s.size as u64))
                    .max();
                let kept_bytes: u64 = tracks
                    .iter()
                    .flat_map(|t| t.samples.iter())
                    .map(|s| s.size as u64)
                    .sum();

                if let (Some(min_o), Some(max_e)) = (min_off, max_end) {
                    let span = max_e.saturating_sub(min_o);
                    let reasonable_gap =
                        span <= kept_bytes.saturating_mul(4).saturating_add(16 * 1024 * 1024);
                    if min_o < max_e && max_e <= total_len && reasonable_gap {
                        return Ok(RangedClipPlan::Moov(MoovClipPlan {
                            tracks,
                            dl_start: min_o,
                            dl_end: max_e - 1,
                            anchor_sec,
                        }));
                    }
                }
            }
        }
    }

    Ok(RangedClipPlan::FallbackFullDownload)
}
