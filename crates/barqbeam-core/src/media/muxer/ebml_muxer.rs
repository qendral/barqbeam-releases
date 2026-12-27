//! Pure-Rust streaming EBML / WebM / Matroska dual-track remuxer.
//!
//! Merges independent WebM (`VP8` / `VP9` / `AV1` + `Opus` / `Vorbis`) video + audio streams
//! cleanly in ascending timestamp order using two-pointer cluster streaming (`< 8 MB` RAM)
//! and builds a valid trailing `Cues` index for instant player scrubbing.

use crate::error::BarqBeamError;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

const IO_BUF: usize = 256 * 1024;
const CLUSTER_SPAN_TICKS: i64 = 2000; // 2 seconds at default 1ms TimestampScale

const ID_EBML: u32 = 0x1A45_DFA3;
const ID_DOC_TYPE: u32 = 0x4282;
const ID_SEGMENT: u32 = 0x1853_8067;
const ID_INFO: u32 = 0x1549_A966;
const ID_TIMESCALE: u32 = 0x2AD7_B1;
const ID_DURATION: u32 = 0x4489;
const ID_TRACKS: u32 = 0x1654_AE6B;
const ID_TRACK_ENTRY: u32 = 0xAE;
const ID_TRACK_NUMBER: u32 = 0xD7;
const ID_TRACK_TYPE: u32 = 0x83;
const ID_CLUSTER: u32 = 0x1F43_B675;
const ID_CLUSTER_TS: u32 = 0xE7;
const ID_SIMPLE_BLOCK: u32 = 0xA3;
const ID_BLOCK_GROUP: u32 = 0xA0;
const ID_BLOCK: u32 = 0xA1;
const ID_CUES: u32 = 0x1C53_BB6B;
const ID_CUE_POINT: u32 = 0xBB;
const ID_CUE_TIME: u32 = 0xB3;
const ID_CUE_TRACK_POSITIONS: u32 = 0xB7;
const ID_CUE_TRACK: u32 = 0xF7;
const ID_CUE_CLUSTER_POSITION: u32 = 0xF1;

fn read_vint_id<R: Read>(r: &mut R) -> std::io::Result<Option<(u32, usize)>> {
    let mut b0 = [0u8; 1];
    if r.read(&mut b0)? == 0 {
        return Ok(None);
    }
    let first = b0[0];
    if first == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Invalid EBML element ID leading zero",
        ));
    }
    let width = first.leading_zeros() as usize + 1;
    if width > 4 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "EBML ID wider than 4 bytes",
        ));
    }
    let mut val = first as u32;
    for _ in 1..width {
        let mut bx = [0u8; 1];
        r.read_exact(&mut bx)?;
        val = (val << 8) | bx[0] as u32;
    }
    Ok(Some((val, width)))
}

fn read_vint_size<R: Read>(r: &mut R) -> std::io::Result<(Option<u64>, usize)> {
    let mut b0 = [0u8; 1];
    r.read_exact(&mut b0)?;
    let first = b0[0];
    if first == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Invalid EBML VINT size zero",
        ));
    }
    let width = first.leading_zeros() as usize + 1;
    let mask = 0xFFu8.checked_shr(width as u32).unwrap_or(0);
    let mut val = (first & mask) as u64;
    let mut all_ones = val == mask as u64;
    for _ in 1..width {
        let mut bx = [0u8; 1];
        r.read_exact(&mut bx)?;
        if bx[0] != 0xFF {
            all_ones = false;
        }
        val = (val << 8) | bx[0] as u64;
    }
    Ok((if all_ones { None } else { Some(val) }, width))
}

fn decode_vint_u64(buf: &[u8]) -> Option<(u64, usize)> {
    let first = *buf.first()?;
    if first == 0 {
        return None;
    }
    let width = first.leading_zeros() as usize + 1;
    if width > buf.len() || width > 8 {
        return None;
    }
    let mask = 0xFFu8.checked_shr(width as u32).unwrap_or(0);
    let mut val = (first & mask) as u64;
    for i in 1..width {
        val = (val << 8) | buf[i] as u64;
    }
    Some((val, width))
}

fn encode_id(id: u32) -> Vec<u8> {
    if id <= 0xFF {
        vec![id as u8]
    } else if id <= 0xFFFF {
        (id as u16).to_be_bytes().to_vec()
    } else if id <= 0xFF_FFFF {
        let b = id.to_be_bytes();
        vec![b[1], b[2], b[3]]
    } else {
        id.to_be_bytes().to_vec()
    }
}

fn encode_vint_size(val: u64) -> Vec<u8> {
    if val < (1 << 7) - 1 {
        vec![0x80 | val as u8]
    } else if val < (1 << 14) - 1 {
        let v = 0x4000u16 | val as u16;
        v.to_be_bytes().to_vec()
    } else if val < (1 << 21) - 1 {
        let b = (0x20_0000u32 | val as u32).to_be_bytes();
        vec![b[1], b[2], b[3]]
    } else if val < (1 << 28) - 1 {
        ((0x1000_0000u32) | val as u32).to_be_bytes().to_vec()
    } else {
        (0x0100_0000_0000_0000u64 | val).to_be_bytes().to_vec()
    }
}

fn write_element(out: &mut Vec<u8>, id: u32, payload: &[u8]) {
    out.extend_from_slice(&encode_id(id));
    out.extend_from_slice(&encode_vint_size(payload.len() as u64));
    out.extend_from_slice(payload);
}

fn write_uint_element(out: &mut Vec<u8>, id: u32, val: u64) {
    let bytes = val.to_be_bytes();
    let start = bytes.iter().position(|&b| b != 0).unwrap_or(7);
    write_element(out, id, &bytes[start..]);
}

#[derive(Clone)]
struct TrackMeta {
    doc_type: String,
    timestamp_scale: u64,
    track_type: u8,
    raw_entry_payload: Vec<u8>,
    clusters_start: u64,
    segment_end: u64,
}

#[derive(Clone)]
struct MediaBlock {
    abs_ts: i64,
    is_keyframe: bool,
    is_simple: bool,
    /// Full payload of SimpleBlock or BlockGroup with original track VINT removed and replaced with payload remainder.
    body_after_track: Vec<u8>,
}

struct WebmCursor {
    reader: BufReader<File>,
    segment_end: u64,
    cluster_end: u64,
    cluster_ts: i64,
    next_pos: u64,
    peeked: Option<MediaBlock>,
    scale_factor: f64,
    base_ms: i64,
    target_track_num: u64,
}

impl WebmCursor {
    fn open(path: &Path, desired_track_type: u8, base_ms: i64) -> Result<(Self, TrackMeta), BarqBeamError> {
        let file = File::open(path)?;
        let file_len = file.metadata()?.len();
        let mut r = BufReader::with_capacity(IO_BUF, file);

        let mut doc_type = "webm".to_string();
        let mut timestamp_scale = 1_000_000u64;
        let mut chosen_entry: Option<(u8, Vec<u8>)> = None;
        let mut segment_end = file_len;
        let mut first_cluster = file_len;

        while let Some((id, _)) = read_vint_id(&mut r)? {
            let (sz_opt, _) = read_vint_size(&mut r)?;
            let pos = r.stream_position()?;
            let end = sz_opt.map(|s| (pos + s).min(file_len)).unwrap_or(file_len);

            match id {
                ID_EBML => {
                    while r.stream_position()? < end {
                        let Some((cid, _)) = read_vint_id(&mut r)? else { break };
                        let (csz_opt, _) = read_vint_size(&mut r)?;
                        let csz = csz_opt.unwrap_or(0);
                        if cid == ID_DOC_TYPE && csz <= 32 {
                            let mut dbuf = vec![0u8; csz as usize];
                            r.read_exact(&mut dbuf)?;
                            doc_type = String::from_utf8_lossy(&dbuf)
                                .trim_end_matches('\0')
                                .to_string();
                        } else {
                            r.seek(SeekFrom::Current(csz as i64))?;
                        }
                    }
                    r.seek(SeekFrom::Start(end))?;
                }
                ID_SEGMENT => {
                    segment_end = end;
                    while r.stream_position()? < end {
                        let elem_start = r.stream_position()?;
                        let Some((sid, _)) = read_vint_id(&mut r)? else { break };
                        let (ssz_opt, _) = read_vint_size(&mut r)?;
                        let spos = r.stream_position()?;
                        let send = ssz_opt.map(|s| (spos + s).min(end)).unwrap_or(end);

                        match sid {
                            ID_INFO => {
                                while r.stream_position()? < send {
                                    let Some((iid, _)) = read_vint_id(&mut r)? else { break };
                                    let (isz_opt, _) = read_vint_size(&mut r)?;
                                    let isz = isz_opt.unwrap_or(0);
                                    if iid == ID_TIMESCALE && isz <= 8 {
                                        let mut ib = vec![0u8; isz as usize];
                                        r.read_exact(&mut ib)?;
                                        let mut v = 0u64;
                                        for byte in ib {
                                            v = (v << 8) | byte as u64;
                                        }
                                        if v > 0 {
                                            timestamp_scale = v;
                                        }
                                    } else {
                                        r.seek(SeekFrom::Current(isz as i64))?;
                                    }
                                }
                                r.seek(SeekFrom::Start(send))?;
                            }
                            ID_TRACKS => {
                                while r.stream_position()? < send {
                                    let Some((tid, _)) = read_vint_id(&mut r)? else { break };
                                    let (tsz_opt, _) = read_vint_size(&mut r)?;
                                    let tsz = tsz_opt.unwrap_or(0) as usize;
                                    if tid == ID_TRACK_ENTRY {
                                        let mut entry_bytes = vec![0u8; tsz];
                                        r.read_exact(&mut entry_bytes)?;
                                        let ttype = parse_track_type(&entry_bytes);
                                        if chosen_entry.is_none() || ttype == desired_track_type {
                                            chosen_entry = Some((ttype, entry_bytes));
                                        }
                                    } else {
                                        r.seek(SeekFrom::Current(tsz as i64))?;
                                    }
                                }
                                r.seek(SeekFrom::Start(send))?;
                            }
                            ID_CLUSTER => {
                                first_cluster = elem_start;
                                break;
                            }
                            _ => {
                                r.seek(SeekFrom::Start(send))?;
                            }
                        }
                    }
                    break;
                }
                _ => {
                    r.seek(SeekFrom::Start(end))?;
                }
            }
        }

        let Some((ttype, raw_entry)) = chosen_entry else {
            return Err(BarqBeamError::InvalidOperation(format!(
                "No valid EBML track found in {:?}",
                path
            )));
        };

        let target_track_num = parse_track_number(&raw_entry);

        let meta = TrackMeta {
            doc_type,
            timestamp_scale,
            track_type: ttype,
            raw_entry_payload: raw_entry,
            clusters_start: first_cluster,
            segment_end,
        };

        let mut cursor = Self {
            reader: r,
            segment_end,
            cluster_end: first_cluster,
            cluster_ts: 0,
            next_pos: first_cluster,
            peeked: None,
            scale_factor: (timestamp_scale as f64) / 1_000_000.0,
            base_ms,
            target_track_num,
        };
        cursor.advance()?;
        Ok((cursor, meta))
    }

    fn advance(&mut self) -> Result<(), BarqBeamError> {
        self.peeked = None;
        loop {
            if self.next_pos >= self.segment_end {
                return Ok(());
            }

            if self.next_pos >= self.cluster_end {
                self.reader.seek(SeekFrom::Start(self.next_pos))?;
                let Some((id, _)) = read_vint_id(&mut self.reader)? else {
                    self.next_pos = self.segment_end;
                    return Ok(());
                };
                let (sz_opt, _) = read_vint_size(&mut self.reader)?;
                let body_start = self.reader.stream_position()?;
                let end = sz_opt
                    .map(|s| (body_start + s).min(self.segment_end))
                    .unwrap_or(self.segment_end);

                if id != ID_CLUSTER {
                    self.next_pos = end;
                    continue;
                }
                self.cluster_end = end;
                self.cluster_ts = 0;
                self.next_pos = body_start;
            }

            if self.next_pos >= self.cluster_end {
                continue;
            }

            self.reader.seek(SeekFrom::Start(self.next_pos))?;
            let Some((cid, _)) = read_vint_id(&mut self.reader)? else {
                self.next_pos = self.cluster_end;
                continue;
            };
            let (csz_opt, _) = read_vint_size(&mut self.reader)?;
            let cpos = self.reader.stream_position()?;
            let cend = csz_opt
                .map(|s| (cpos + s).min(self.cluster_end))
                .unwrap_or(self.cluster_end);
            self.next_pos = cend;

            match cid {
                ID_CLUSTER_TS => {
                    let len = (cend - cpos) as usize;
                    if len <= 8 {
                        let mut b = vec![0u8; len];
                        self.reader.read_exact(&mut b)?;
                        let mut ts = 0u64;
                        for byte in b {
                            ts = (ts << 8) | byte as u64;
                        }
                        self.cluster_ts = ts as i64;
                    }
                }
                ID_SIMPLE_BLOCK => {
                    let len = (cend - cpos) as usize;
                    if len >= 4 {
                        let mut raw = vec![0u8; len];
                        self.reader.read_exact(&mut raw)?;
                        if let Some((tnum, tlen)) = decode_vint_u64(&raw) {
                            if tnum != self.target_track_num {
                                continue;
                            }
                            if tlen + 3 <= raw.len() {
                                let rel = i16::from_be_bytes([raw[tlen], raw[tlen + 1]]) as i64;
                                let flags = raw[tlen + 2];
                                let abs_ts = ((self.cluster_ts + rel) as f64 * self.scale_factor).round() as i64
                                    + self.base_ms;
                                self.peeked = Some(MediaBlock {
                                    abs_ts,
                                    is_keyframe: (flags & 0x80) != 0,
                                    is_simple: true,
                                    body_after_track: raw[tlen + 2..].to_vec(), // [flags, payload..]
                                });
                                return Ok(());
                            }
                        }
                    }
                }
                ID_BLOCK_GROUP => {
                    // Extract Block element inside BlockGroup cleanly as a block body.
                    let mut group_bytes = vec![0u8; (cend - cpos) as usize];
                    self.reader.read_exact(&mut group_bytes)?;
                    if let Some((tnum, abs_ts, rest)) = extract_block_from_group(&group_bytes, self.cluster_ts, self.scale_factor) {
                        if tnum != self.target_track_num {
                            continue;
                        }
                        self.peeked = Some(MediaBlock {
                            abs_ts: abs_ts + self.base_ms,
                            is_keyframe: false,
                            is_simple: false,
                            body_after_track: rest,
                        });
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
    }
}

fn parse_track_type(entry_payload: &[u8]) -> u8 {
    let mut cur = std::io::Cursor::new(entry_payload);
    while let Ok(Some((id, _))) = read_vint_id(&mut cur) {
        let Ok((sz_opt, _)) = read_vint_size(&mut cur) else { break };
        let sz = sz_opt.unwrap_or(0) as usize;
        if id == ID_TRACK_TYPE && sz == 1 {
            let mut b = [0u8; 1];
            if cur.read_exact(&mut b).is_ok() {
                return b[0];
            }
        } else {
            let _ = cur.seek(SeekFrom::Current(sz as i64));
        }
    }
    0
}

fn parse_track_number(entry_payload: &[u8]) -> u64 {
    let mut cur = std::io::Cursor::new(entry_payload);
    while let Ok(Some((id, _))) = read_vint_id(&mut cur) {
        let Ok((sz_opt, _)) = read_vint_size(&mut cur) else { break };
        let sz = sz_opt.unwrap_or(0) as usize;
        if id == ID_TRACK_NUMBER && sz > 0 && sz <= 8 {
            let mut b = vec![0u8; sz];
            if cur.read_exact(&mut b).is_ok() {
                let mut val = 0u64;
                for byte in b {
                    val = (val << 8) | byte as u64;
                }
                if val > 0 {
                    return val;
                }
            }
        } else {
            let _ = cur.seek(SeekFrom::Current(sz as i64));
        }
    }
    1
}

fn rewrite_track_number(entry_payload: &[u8], new_num: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(entry_payload.len());
    let mut cur = std::io::Cursor::new(entry_payload);
    while let Ok(Some((id, _))) = read_vint_id(&mut cur) {
        let Ok((sz_opt, _)) = read_vint_size(&mut cur) else { break };
        let sz = sz_opt.unwrap_or(0) as usize;
        let mut buf = vec![0u8; sz];
        if cur.read_exact(&mut buf).is_err() {
            break;
        }
        if id == ID_TRACK_NUMBER {
            write_uint_element(&mut out, ID_TRACK_NUMBER, new_num);
        } else {
            write_element(&mut out, id, &buf);
        }
    }
    out
}

fn extract_block_from_group(group_bytes: &[u8], cluster_ts: i64, scale_factor: f64) -> Option<(u64, i64, Vec<u8>)> {
    let mut cur = std::io::Cursor::new(group_bytes);
    while let Ok(Some((id, _))) = read_vint_id(&mut cur) {
        let Ok((sz_opt, _)) = read_vint_size(&mut cur) else { break };
        let sz = sz_opt.unwrap_or(0) as usize;
        let mut buf = vec![0u8; sz];
        if cur.read_exact(&mut buf).is_err() {
            break;
        }
        if id == ID_BLOCK && buf.len() >= 4 {
            let (tnum, tlen) = decode_vint_u64(&buf)?;
            if tlen + 3 <= buf.len() {
                let rel = i16::from_be_bytes([buf[tlen], buf[tlen + 1]]) as i64;
                let abs_ts = ((cluster_ts + rel) as f64 * scale_factor).round() as i64;
                return Some((tnum, abs_ts, buf[tlen + 2..].to_vec()));
            }
        }
    }
    None
}

/// Remux one or two WebM/Matroska files into a clean `.webm` / `.mkv` with `Cues`.
pub fn mux_webm_files(
    video_path: &Path,
    audio_path: Option<&Path>,
    out_path: &Path,
) -> Result<(), BarqBeamError> {
    mux_webm_files_with_options(video_path, audio_path, out_path, 0.0, 0.0, None, false)
}

/// Remux one or two WebM/Matroska files with optional clip trimming, per-track time offsets,
/// and audio-only track extraction.
pub fn mux_webm_files_with_options(
    video_path: &Path,
    audio_path: Option<&Path>,
    out_path: &Path,
    video_base_sec: f64,
    audio_base_sec: f64,
    clip: Option<crate::media::ClipRange>,
    audio_only: bool,
) -> Result<(), BarqBeamError> {
    let v_base_ms = (video_base_sec * 1000.0).round() as i64;
    let a_base_ms = (audio_base_sec * 1000.0).round() as i64;

    let (mut v_cur_opt, v_meta_opt, mut a_pair, doc_type, single_audio_track) = if audio_only {
        let (aud_path, base_ms) = match audio_path {
            Some(ap) => (ap, a_base_ms),
            None => (video_path, v_base_ms),
        };
        let (a_cur, a_meta) = WebmCursor::open(aud_path, 2, base_ms)?;
        if a_meta.track_type != 2 {
            return Err(BarqBeamError::InvalidOperation(
                "No audio track found in WebM stream".to_string(),
            ));
        }
        let dt = a_meta.doc_type.clone();
        (None, None, Some((a_cur, a_meta)), dt, true)
    } else {
        let (v_cur, v_meta) = WebmCursor::open(video_path, 1, v_base_ms)?;
        let a_p = if let Some(ap) = audio_path {
            Some(WebmCursor::open(ap, 2, a_base_ms)?)
        } else {
            None
        };
        let dt = if v_meta.doc_type == "matroska"
            || a_p
                .as_ref()
                .map(|(_, m)| m.doc_type == "matroska")
                .unwrap_or(false)
        {
            "matroska".to_string()
        } else {
            "webm".to_string()
        };
        (Some(v_cur), Some(v_meta), a_p, dt, false)
    };

    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let out_file = File::create(out_path)?;
    let mut w = BufWriter::with_capacity(IO_BUF, out_file);

    // EBML Header
    let mut ebml_body = Vec::new();
    write_uint_element(&mut ebml_body, 0x4286, 1); // EBMLVersion
    write_uint_element(&mut ebml_body, 0x42F7, 1); // EBMLReadVersion
    write_uint_element(&mut ebml_body, 0x42F2, 4); // EBMLMaxIDLength
    write_uint_element(&mut ebml_body, 0x42F3, 8); // EBMLMaxSizeLength
    write_element(&mut ebml_body, ID_DOC_TYPE, doc_type.as_bytes());
    write_uint_element(&mut ebml_body, 0x4287, 4); // DocTypeVersion
    write_uint_element(&mut ebml_body, 0x4285, 2); // DocTypeReadVersion
    let mut ebml_hdr = Vec::new();
    write_element(&mut ebml_hdr, ID_EBML, &ebml_body);
    w.write_all(&ebml_hdr)?;

    // Segment header with 8-byte unknown/placeholder size (patched cleanly at EOF)
    w.write_all(&encode_id(ID_SEGMENT))?;
    let seg_size_offset = w.stream_position()?;
    w.write_all(&[0x01, 0, 0, 0, 0, 0, 0, 0])?; // 8-byte fixed VINT size placeholder
    let segment_data_start = w.stream_position()?;

    // Info (with Duration placeholder patched at EOF)
    let mut info_body = Vec::new();
    write_uint_element(&mut info_body, ID_TIMESCALE, 1_000_000);
    write_element(&mut info_body, 0x4D80, b"BarqBeam");
    write_element(&mut info_body, 0x5741, b"BarqBeam Pure-Rust Remuxer");
    // 8-byte float64 Duration element
    let mut info_hdr_plus = Vec::new();
    write_element(&mut info_hdr_plus, ID_INFO, &{
        let mut ib = info_body.clone();
        write_element(&mut ib, ID_DURATION, &0.0f64.to_be_bytes());
        ib
    });
    w.write_all(&info_hdr_plus)?;
    let duration_patch_offset = w.stream_position()? - 8;

    // Tracks
    let mut tracks_body = Vec::new();
    if single_audio_track {
        if let Some((_, ref a_meta)) = a_pair {
            let a_entry = rewrite_track_number(&a_meta.raw_entry_payload, 1);
            write_element(&mut tracks_body, ID_TRACK_ENTRY, &a_entry);
        }
    } else {
        if let Some(ref v_meta) = v_meta_opt {
            let v_entry = rewrite_track_number(&v_meta.raw_entry_payload, 1);
            write_element(&mut tracks_body, ID_TRACK_ENTRY, &v_entry);
        }
        if let Some((_, ref a_meta)) = a_pair {
            let a_entry = rewrite_track_number(&a_meta.raw_entry_payload, 2);
            write_element(&mut tracks_body, ID_TRACK_ENTRY, &a_entry);
        }
    }
    let mut tracks_box = Vec::new();
    write_element(&mut tracks_box, ID_TRACKS, &tracks_body);
    w.write_all(&tracks_box)?;

    // Stream Clusters cleanly in monotonic timestamp order
    let mut cur_cluster_ts: Option<i64> = None;
    let mut cur_cluster_blocks: Vec<u8> = Vec::new();
    let mut cues: Vec<(u64, u64)> = Vec::new(); // (time_ms, rel_cluster_pos)
    let mut max_ts: i64 = 0;

    let flush_cluster = |w: &mut BufWriter<File>,
                         cur_ts: &mut Option<i64>,
                         blocks: &mut Vec<u8>,
                         cues: &mut Vec<(u64, u64)>|
     -> Result<(), BarqBeamError> {
        let Some(ts) = *cur_ts else { return Ok(()) };
        let cluster_rel = w.stream_position()? - segment_data_start;
        cues.push((ts.max(0) as u64, cluster_rel));

        let mut payload = Vec::with_capacity(16 + blocks.len());
        write_uint_element(&mut payload, ID_CLUSTER_TS, ts.max(0) as u64);
        payload.extend_from_slice(blocks);
        let mut cluster = Vec::with_capacity(12 + payload.len());
        write_element(&mut cluster, ID_CLUSTER, &payload);
        w.write_all(&cluster)?;
        blocks.clear();
        *cur_ts = None;
        Ok(())
    };

    let write_block = |w: &mut BufWriter<File>,
                       cur_ts: &mut Option<i64>,
                       blocks: &mut Vec<u8>,
                       cues: &mut Vec<(u64, u64)>,
                       max_ts: &mut i64,
                       track_num: u64,
                       out_ts: i64,
                       blk: &MediaBlock|
     -> Result<(), BarqBeamError> {
        *max_ts = (*max_ts).max(out_ts);
        let need_new_cluster = match *cur_ts {
            None => true,
            Some(cts) => {
                let delta = out_ts - cts;
                (delta >= CLUSTER_SPAN_TICKS)
                    || (track_num == 1 && blk.is_keyframe && delta >= 1000)
                    || (delta > 30_000)
            }
        };

        if need_new_cluster {
            flush_cluster(w, cur_ts, blocks, cues)?;
            *cur_ts = Some(out_ts.max(0));
        }

        let cts = cur_ts.unwrap_or(0);
        let rel_ts = (out_ts - cts).clamp(i16::MIN as i64, i16::MAX as i64) as i16;
        let mut block_payload = Vec::with_capacity(3 + blk.body_after_track.len());
        block_payload.extend_from_slice(&encode_vint_size(track_num));
        block_payload.extend_from_slice(&rel_ts.to_be_bytes());
        block_payload.extend_from_slice(&blk.body_after_track);

        if blk.is_simple {
            write_element(blocks, ID_SIMPLE_BLOCK, &block_payload);
        } else {
            let mut bg = Vec::with_capacity(4 + block_payload.len());
            write_element(&mut bg, ID_BLOCK, &block_payload);
            write_element(blocks, ID_BLOCK_GROUP, &bg);
        }
        Ok(())
    };

    let start_ms_opt = clip.map(|c| (c.start_sec * 1000.0).round() as i64);
    let end_ms_opt = clip.and_then(|c| c.end_sec.map(|e| (e * 1000.0).round() as i64));
    let mut anchor_ms: Option<i64> = if clip.is_some() { None } else { Some(0) };
    let mut gop_buf: Vec<MediaBlock> = Vec::new();
    let mut audio_buf: VecDeque<MediaBlock> = VecDeque::new();
    let mut v_stopped = v_cur_opt.is_none();
    let mut a_stopped = a_pair.is_none();

    loop {
        let v_blk = if !v_stopped {
            v_cur_opt.as_ref().and_then(|c| c.peeked.as_ref())
        } else {
            None
        };
        let a_blk = if !a_stopped {
            a_pair.as_ref().and_then(|(c, _)| c.peeked.as_ref())
        } else {
            None
        };

        let next_choice = match (v_blk, a_blk) {
            (Some(vb), Some(ab)) => {
                if vb.abs_ts <= ab.abs_ts {
                    Some((1u64, vb.clone()))
                } else {
                    Some((if single_audio_track { 1u64 } else { 2u64 }, ab.clone()))
                }
            }
            (Some(vb), None) => Some((1u64, vb.clone())),
            (None, Some(ab)) => Some((if single_audio_track { 1u64 } else { 2u64 }, ab.clone())),
            (None, None) => None,
        };

        let Some((track_num, blk)) = next_choice else {
            break;
        };

        let came_from_video = !single_audio_track && track_num == 1;
        if came_from_video {
            if let Some(ref mut vc) = v_cur_opt {
                vc.advance()?;
            }
        } else if let Some((ref mut ac, _)) = a_pair {
            ac.advance()?;
        }

        if let Some(anc) = anchor_ms {
            if let Some(end_ms) = end_ms_opt {
                if blk.abs_ts >= end_ms {
                    if came_from_video {
                        v_stopped = true;
                    } else {
                        a_stopped = true;
                    }
                    if v_stopped && a_stopped {
                        break;
                    }
                    continue;
                }
            }
            let out_ts = blk.abs_ts - anc;
            write_block(
                &mut w,
                &mut cur_cluster_ts,
                &mut cur_cluster_blocks,
                &mut cues,
                &mut max_ts,
                track_num,
                out_ts,
                &blk,
            )?;
            continue;
        }

        // Clip seek pre-anchor phase (`start_ms_opt` is `Some`)
        let start_ms = start_ms_opt.unwrap_or(0);
        if single_audio_track {
            if blk.abs_ts < start_ms {
                continue;
            }
            let anc = blk.abs_ts;
            anchor_ms = Some(anc);
            if end_ms_opt.is_some_and(|e| blk.abs_ts >= e) {
                break;
            }
            write_block(
                &mut w,
                &mut cur_cluster_ts,
                &mut cur_cluster_blocks,
                &mut cues,
                &mut max_ts,
                1,
                0,
                &blk,
            )?;
        } else if came_from_video {
            if blk.abs_ts < start_ms {
                if blk.is_keyframe {
                    gop_buf.clear();
                    while let Some(front) = audio_buf.front() {
                        if front.abs_ts < blk.abs_ts {
                            audio_buf.pop_front();
                        } else {
                            break;
                        }
                    }
                }
                gop_buf.push(blk);
            } else {
                if blk.is_keyframe {
                    gop_buf.clear();
                }
                let anc = gop_buf.first().map(|b| b.abs_ts).unwrap_or(blk.abs_ts);
                anchor_ms = Some(anc);

                gop_buf.push(blk);
                let mut vi = 0usize;
                while let Some(front) = audio_buf.front() {
                    if front.abs_ts < anc {
                        audio_buf.pop_front();
                    } else {
                        break;
                    }
                }
                while vi < gop_buf.len() || !audio_buf.is_empty() {
                    let take_v = match (gop_buf.get(vi), audio_buf.front()) {
                        (Some(vb), Some(ab)) => vb.abs_ts <= ab.abs_ts,
                        (Some(_), None) => true,
                        (None, Some(_)) => false,
                        (None, None) => break,
                    };
                    if take_v {
                        let b = &gop_buf[vi];
                        vi += 1;
                        if end_ms_opt.is_some_and(|e| b.abs_ts >= e) {
                            v_stopped = true;
                            continue;
                        }
                        write_block(
                            &mut w,
                            &mut cur_cluster_ts,
                            &mut cur_cluster_blocks,
                            &mut cues,
                            &mut max_ts,
                            1,
                            b.abs_ts - anc,
                            b,
                        )?;
                    } else if let Some(b) = audio_buf.pop_front() {
                        if end_ms_opt.is_some_and(|e| b.abs_ts >= e) {
                            a_stopped = true;
                            continue;
                        }
                        write_block(
                            &mut w,
                            &mut cur_cluster_ts,
                            &mut cur_cluster_blocks,
                            &mut cues,
                            &mut max_ts,
                            2,
                            b.abs_ts - anc,
                            &b,
                        )?;
                    }
                }
                gop_buf.clear();
            }
        } else {
            // Audio block arriving before clip video anchor
            if let Some(first_kf) = gop_buf.first().map(|b| b.abs_ts) {
                while let Some(front) = audio_buf.front() {
                    if front.abs_ts < first_kf {
                        audio_buf.pop_front();
                    } else {
                        break;
                    }
                }
            } else {
                while let Some(front) = audio_buf.front() {
                    if blk.abs_ts - front.abs_ts > 15_000 {
                        audio_buf.pop_front();
                    } else {
                        break;
                    }
                }
            }
            audio_buf.push_back(blk);
        }
    }

    if clip.is_some() && anchor_ms.is_none() {
        return Err(BarqBeamError::InvalidOperation(
            "Clip start time exceeds media duration".to_string(),
        ));
    }

    flush_cluster(&mut w, &mut cur_cluster_ts, &mut cur_cluster_blocks, &mut cues)?;

    // Write Cues for instant seeking
    if !cues.is_empty() {
        let mut cues_body = Vec::new();
        for (time, pos) in &cues {
            let mut tp = Vec::new();
            write_uint_element(&mut tp, ID_CUE_TRACK, 1);
            write_uint_element(&mut tp, ID_CUE_CLUSTER_POSITION, *pos);
            let mut cp = Vec::new();
            write_uint_element(&mut cp, ID_CUE_TIME, *time);
            write_element(&mut cp, ID_CUE_TRACK_POSITIONS, &tp);
            write_element(&mut cues_body, ID_CUE_POINT, &cp);
        }
        let mut cues_box = Vec::new();
        write_element(&mut cues_box, ID_CUES, &cues_body);
        w.write_all(&cues_box)?;
    }

    w.flush()?;
    let end_pos = w.stream_position()?;
    let total_seg_len = end_pos - segment_data_start;

    // Patch Segment total size + Duration cleanly
    let mut inner = w.into_inner().map_err(|e| BarqBeamError::Io(e.into_error()))?;
    inner.seek(SeekFrom::Start(seg_size_offset))?;
    inner.write_all(&(0x0100_0000_0000_0000u64 | total_seg_len).to_be_bytes())?;
    inner.seek(SeekFrom::Start(duration_patch_offset))?;
    inner.write_all(&(max_ts.max(0) as f64).to_be_bytes())?;
    inner.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_synthetic_webm(path: &Path, is_video: bool) {
        let mut ebml = Vec::new();
        write_element(&mut ebml, ID_DOC_TYPE, b"webm");
        let mut file = Vec::new();
        write_element(&mut file, ID_EBML, &ebml);

        let mut seg = Vec::new();
        let mut info = Vec::new();
        write_uint_element(&mut info, ID_TIMESCALE, 1_000_000);
        write_element(&mut seg, ID_INFO, &info);

        let mut te = Vec::new();
        write_uint_element(&mut te, ID_TRACK_NUMBER, 1);
        write_uint_element(&mut te, ID_TRACK_TYPE, if is_video { 1 } else { 2 });
        write_element(&mut te, 0x86, if is_video { b"V_VP9" } else { b"A_OPUS" });
        let mut tracks = Vec::new();
        write_element(&mut tracks, ID_TRACK_ENTRY, &te);
        write_element(&mut seg, ID_TRACKS, &tracks);

        let mut cl = Vec::new();
        write_uint_element(&mut cl, ID_CLUSTER_TS, 0);
        for step in 0..3i16 {
            let mut sb = Vec::new();
            sb.push(0x81); // track 1
            sb.extend_from_slice(&(step * 40).to_be_bytes());
            sb.push(if step == 0 { 0x80 } else { 0x00 });
            sb.extend_from_slice(if is_video { &[0xAA, 0xBB] } else { &[0x11, 0x22] });
            write_element(&mut cl, ID_SIMPLE_BLOCK, &sb);
        }
        write_element(&mut seg, ID_CLUSTER, &cl);
        write_element(&mut file, ID_SEGMENT, &seg);
        std::fs::write(path, file).unwrap();
    }

    #[test]
    fn test_webm_dual_track_mux_roundtrip() {
        let dir = std::env::temp_dir().join(format!("barqbeam_webm_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let v_path = dir.join("v.webm");
        let a_path = dir.join("a.webm");
        let out_path = dir.join("out.webm");

        make_synthetic_webm(&v_path, true);
        make_synthetic_webm(&a_path, false);

        mux_webm_files(&v_path, Some(&a_path), &out_path).unwrap();

        let (cur_v, meta_v) = WebmCursor::open(&out_path, 1, 0).unwrap();
        assert_eq!(meta_v.doc_type, "webm");
        assert!(cur_v.peeked.is_some());

        // Count total merged blocks across both tracks sequentially
        let bytes = std::fs::read(&out_path).unwrap();
        assert!(bytes.windows(4).any(|w| w == b"webm"));
        assert!(bytes.windows(5).any(|w| w == b"V_VP9"));
        assert!(bytes.windows(6).any(|w| w == b"A_OPUS"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn make_timed_webm(path: &Path, is_video: bool, block_ms: &[i16], kf_indices: &[usize]) {
        let mut ebml = Vec::new();
        write_element(&mut ebml, ID_DOC_TYPE, b"webm");
        let mut file = Vec::new();
        write_element(&mut file, ID_EBML, &ebml);

        let mut seg = Vec::new();
        let mut info = Vec::new();
        write_uint_element(&mut info, ID_TIMESCALE, 1_000_000);
        write_element(&mut seg, ID_INFO, &info);

        let mut te = Vec::new();
        write_uint_element(&mut te, ID_TRACK_NUMBER, 1);
        write_uint_element(&mut te, ID_TRACK_TYPE, if is_video { 1 } else { 2 });
        write_element(&mut te, 0x86, if is_video { b"V_VP9" } else { b"A_OPUS" });
        let mut tracks = Vec::new();
        write_element(&mut tracks, ID_TRACK_ENTRY, &te);
        write_element(&mut seg, ID_TRACKS, &tracks);

        let mut cl = Vec::new();
        write_uint_element(&mut cl, ID_CLUSTER_TS, 0);
        for (idx, &ts) in block_ms.iter().enumerate() {
            let mut sb = Vec::new();
            sb.push(0x81);
            sb.extend_from_slice(&ts.to_be_bytes());
            sb.push(if kf_indices.contains(&idx) { 0x80 } else { 0x00 });
            sb.extend_from_slice(if is_video { &[0xAA, 0xBB] } else { &[0x11, 0x22] });
            write_element(&mut cl, ID_SIMPLE_BLOCK, &sb);
        }
        write_element(&mut seg, ID_CLUSTER, &cl);
        write_element(&mut file, ID_SEGMENT, &seg);
        std::fs::write(path, file).unwrap();
    }

    #[test]
    fn test_webm_clip_and_audio_only_extraction() {
        let dir = std::env::temp_dir().join(format!("barqbeam_webm_clip_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let v_path = dir.join("v.webm");
        let a_path = dir.join("a.webm");
        let out_clip = dir.join("clip.webm");
        let out_aud = dir.join("audio.webm");

        // Video blocks at 0, 1000, 2000 (KF), 3000, 4000, 5000 (plus 5.0s base -> 5..10s)
        make_timed_webm(&v_path, true, &[0, 1000, 2000, 3000, 4000, 5000], &[0, 2]);
        // Audio blocks every 500ms at 0..5500 (plus 4.5s base -> 4.5..10.0s)
        let a_ts: Vec<i16> = (0..12).map(|i| i * 500).collect();
        let a_kfs: Vec<usize> = (0..12).collect();
        make_timed_webm(&a_path, false, &a_ts, &a_kfs);

        // Clip 7.5s..9.2s -> video snaps to KF at 2000+5000=7000ms (7.0s), rebased to 0ms!
        let clip = crate::media::ClipRange::from_options(Some(7.5), Some(9.2))
            .unwrap()
            .unwrap();
        mux_webm_files_with_options(&v_path, Some(&a_path), &out_clip, 5.0, 4.5, Some(clip), false)
            .unwrap();

        let (mut cv, _) = WebmCursor::open(&out_clip, 1, 0).unwrap();
        let mut v_times = Vec::new();
        while let Some(b) = cv.peeked.take() {
            v_times.push(b.abs_ts);
            cv.advance().unwrap();
        }
        assert_eq!(v_times, vec![0, 1000, 2000]); // original 7s, 8s, 9s rebased to 0, 1000, 2000ms

        let (mut ca_clip, _) = WebmCursor::open(&out_clip, 2, 0).unwrap();
        let mut a_clip_times = Vec::new();
        while let Some(b) = ca_clip.peeked.take() {
            a_clip_times.push(b.abs_ts);
            ca_clip.advance().unwrap();
        }
        assert_eq!(a_clip_times, vec![0, 500, 1000, 1500, 2000]); // aligned to 7.0s anchor through 9.0s (< 9.2s)

        mux_webm_files_with_options(&v_path, Some(&a_path), &out_aud, 5.0, 4.5, Some(clip), true)
            .unwrap();
        let (mut ca, ameta) = WebmCursor::open(&out_aud, 2, 0).unwrap();
        assert_eq!(ameta.track_type, 2);
        let mut a_times = Vec::new();
        while let Some(b) = ca.peeked.take() {
            a_times.push(b.abs_ts);
            ca.advance().unwrap();
        }
        // Audio starts >= 7500ms (4500+3000=7500 -> rebased 0ms) up to < 9200ms (8000=500, 8500=1000, 9000=1500)
        assert_eq!(a_times, vec![0, 500, 1000, 1500]);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
