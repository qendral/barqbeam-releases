//! Pure-Rust streaming ISO BMFF (MP4 / fMP4 / M4A) demuxer and fast-start dual-track muxer.
//!
//! - Parses both standard `moov -> stbl` containers and fragmented `moof -> traf -> trun + mdat`
//!   streams (DASH / HLS `#EXT-X-MAP`).
//! - Muxes video + audio tracks into a clean, universally seekable `.mp4` with `+faststart` (`moov`
//!   written ahead of interleaved `mdat` chunks) using `< 16 MB` memory regardless of file size.

use crate::error::BarqBeamError;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

const IO_COPY_CHUNK: usize = 512 * 1024;
const INTERLEAVE_WINDOW_MS: u64 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Video,
    Audio,
}

#[derive(Debug, Clone)]
pub struct SampleRef {
    pub source_idx: usize,
    pub offset: u64,
    pub size: u32,
    pub duration: u32,
    pub cts_offset: i32,
    pub is_sync: bool,
}

#[derive(Debug, Clone)]
pub struct MuxTrack {
    pub kind: TrackKind,
    pub timescale: u32,
    pub width: u32,
    pub height: u32,
    /// Full payload of `stsd` after the 8-byte FullBox header (`entry_count` + SampleEntry box).
    pub stsd_payload: Vec<u8>,
    pub samples: Vec<SampleRef>,
}

impl MuxTrack {
    pub fn total_duration_units(&self) -> u64 {
        self.samples.iter().map(|s| s.duration as u64).sum()
    }
}

#[derive(Debug, Clone, Copy)]
struct BoxHeader {
    kind: [u8; 4],
    offset: u64,
    size: u64,
    header_len: u64,
}

impl BoxHeader {
    fn payload_offset(&self) -> u64 {
        self.offset + self.header_len
    }

    fn end(&self) -> u64 {
        self.offset + self.size
    }
}

#[inline]
fn be_u16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

#[inline]
fn be_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn be_i32(b: &[u8]) -> i32 {
    i32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn be_u64(b: &[u8]) -> u64 {
    u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

fn read_box_header_at<R: Read + Seek>(r: &mut R, offset: u64, end_limit: u64) -> Result<Option<BoxHeader>, BarqBeamError> {
    if offset + 8 > end_limit {
        return Ok(None);
    }
    r.seek(SeekFrom::Start(offset))?;
    let mut head = [0u8; 8];
    r.read_exact(&mut head)?;
    let size32 = be_u32(&head[0..4]);
    let kind: [u8; 4] = [head[4], head[5], head[6], head[7]];

    let (size, header_len) = if size32 == 1 {
        if offset + 16 > end_limit {
            return Ok(None);
        }
        let mut ext = [0u8; 8];
        r.read_exact(&mut ext)?;
        (be_u64(&ext), 16u64)
    } else if size32 == 0 {
        (end_limit - offset, 8u64)
    } else {
        (size32 as u64, 8u64)
    };

    if size < header_len || offset + size > end_limit {
        return Ok(None);
    }

    Ok(Some(BoxHeader {
        kind,
        offset,
        size,
        header_len,
    }))
}

fn read_box_bytes<R: Read + Seek>(r: &mut R, hdr: &BoxHeader) -> Result<Vec<u8>, BarqBeamError> {
    let payload_len = (hdr.size - hdr.header_len) as usize;
    r.seek(SeekFrom::Start(hdr.payload_offset()))?;
    let mut buf = vec![0u8; payload_len];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

#[derive(Default, Clone)]
struct ParsedTrak {
    track_id: u32,
    kind: Option<TrackKind>,
    timescale: u32,
    width: u32,
    height: u32,
    stsd_payload: Vec<u8>,
    samples: Vec<SampleRef>,
    default_duration: u32,
    default_size: u32,
    default_flags: u32,
}

/// Extract video/audio tracks + sample indices from a standard or fragmented MP4 file.
pub fn extract_mp4_tracks(path: &Path, source_idx: usize) -> Result<Vec<MuxTrack>, BarqBeamError> {
    let file = File::open(path)?;
    let file_len = file.metadata()?.len();
    let mut reader = BufReader::new(file);

    let mut traks: HashMap<u32, ParsedTrak> = HashMap::new();
    let mut order: Vec<u32> = Vec::new();
    let mut cursor = 0u64;

    while let Some(hdr) = read_box_header_at(&mut reader, cursor, file_len)? {
        match &hdr.kind {
            b"moov" => {
                parse_moov(&mut reader, &hdr, source_idx, &mut traks, &mut order)?;
            }
            b"moof" => {
                parse_moof(&mut reader, &hdr, source_idx, &mut traks)?;
            }
            _ => {}
        }
        cursor = hdr.end();
    }

    let mut out = Vec::new();
    for tid in order {
        if let Some(t) = traks.remove(&tid) {
            if let Some(kind) = t.kind {
                if !t.stsd_payload.is_empty() && !t.samples.is_empty() {
                    out.push(MuxTrack {
                        kind,
                        timescale: if t.timescale > 0 { t.timescale } else { 90000 },
                        width: t.width,
                        height: t.height,
                        stsd_payload: t.stsd_payload,
                        samples: t.samples,
                    });
                }
            }
        }
    }
    Ok(out)
}

fn parse_moov<R: Read + Seek>(
    r: &mut R,
    moov: &BoxHeader,
    source_idx: usize,
    traks: &mut HashMap<u32, ParsedTrak>,
    order: &mut Vec<u32>,
) -> Result<(), BarqBeamError> {
    let mut cur = moov.payload_offset();
    while let Some(child) = read_box_header_at(r, cur, moov.end())? {
        if &child.kind == b"trak" {
            if let Some(t) = parse_trak(r, &child, source_idx)? {
                if !traks.contains_key(&t.track_id) {
                    order.push(t.track_id);
                }
                traks.insert(t.track_id, t);
            }
        } else if &child.kind == b"mvex" {
            let mut mcur = child.payload_offset();
            while let Some(mc) = read_box_header_at(r, mcur, child.end())? {
                if &mc.kind == b"trex" {
                    let b = read_box_bytes(r, &mc)?;
                    if b.len() >= 24 {
                        let tid = be_u32(&b[4..8]);
                        let def_dur = be_u32(&b[12..16]);
                        let def_size = be_u32(&b[16..20]);
                        let def_flags = be_u32(&b[20..24]);
                        if let Some(t) = traks.get_mut(&tid) {
                            t.default_duration = def_dur;
                            t.default_size = def_size;
                            t.default_flags = def_flags;
                        }
                    }
                }
                mcur = mc.end();
            }
        }
        cur = child.end();
    }
    Ok(())
}

fn parse_trak<R: Read + Seek>(
    r: &mut R,
    trak: &BoxHeader,
    source_idx: usize,
) -> Result<Option<ParsedTrak>, BarqBeamError> {
    let mut out = ParsedTrak::default();
    let mut cur = trak.payload_offset();

    while let Some(child) = read_box_header_at(r, cur, trak.end())? {
        match &child.kind {
            b"tkhd" => {
                let b = read_box_bytes(r, &child)?;
                if !b.is_empty() {
                    let ver = b[0];
                    let tid_off = if ver == 1 { 20 } else { 12 };
                    if b.len() >= tid_off + 4 {
                        out.track_id = be_u32(&b[tid_off..tid_off + 4]);
                    }
                    if b.len() >= 8 {
                        let dims_start = b.len() - 8;
                        out.width = be_u32(&b[dims_start..dims_start + 4]) >> 16;
                        out.height = be_u32(&b[dims_start + 4..dims_start + 8]) >> 16;
                    }
                }
            }
            b"mdia" => {
                parse_mdia(r, &child, source_idx, &mut out)?;
            }
            _ => {}
        }
        cur = child.end();
    }

    if out.track_id == 0 {
        return Ok(None);
    }
    Ok(Some(out))
}

fn parse_mdia<R: Read + Seek>(
    r: &mut R,
    mdia: &BoxHeader,
    source_idx: usize,
    out: &mut ParsedTrak,
) -> Result<(), BarqBeamError> {
    let mut cur = mdia.payload_offset();
    while let Some(child) = read_box_header_at(r, cur, mdia.end())? {
        match &child.kind {
            b"mdhd" => {
                let b = read_box_bytes(r, &child)?;
                if !b.is_empty() {
                    let ver = b[0];
                    let ts_off = if ver == 1 { 20 } else { 12 };
                    if b.len() >= ts_off + 4 {
                        out.timescale = be_u32(&b[ts_off..ts_off + 4]);
                    }
                }
            }
            b"hdlr" => {
                let b = read_box_bytes(r, &child)?;
                if b.len() >= 12 {
                    match &b[8..12] {
                        b"vide" => out.kind = Some(TrackKind::Video),
                        b"soun" => out.kind = Some(TrackKind::Audio),
                        _ => {}
                    }
                }
            }
            b"minf" => {
                let mut mcur = child.payload_offset();
                while let Some(mc) = read_box_header_at(r, mcur, child.end())? {
                    if &mc.kind == b"stbl" {
                        parse_stbl(r, &mc, source_idx, out)?;
                    }
                    mcur = mc.end();
                }
            }
            _ => {}
        }
        cur = child.end();
    }
    Ok(())
}

fn parse_stbl<R: Read + Seek>(
    r: &mut R,
    stbl: &BoxHeader,
    source_idx: usize,
    out: &mut ParsedTrak,
) -> Result<(), BarqBeamError> {
    let mut stts: Vec<(u32, u32)> = Vec::new();
    let mut ctts: Vec<(u32, i32)> = Vec::new();
    let mut stsc: Vec<(u32, u32)> = Vec::new();
    let mut stco: Vec<u64> = Vec::new();
    let mut uniform_size = 0u32;
    let mut sample_count = 0u32;
    let mut sample_sizes: Vec<u32> = Vec::new();
    let mut sync_samples: Option<HashSet<u32>> = None;

    let mut cur = stbl.payload_offset();
    while let Some(child) = read_box_header_at(r, cur, stbl.end())? {
        let b = read_box_bytes(r, &child)?;
        match &child.kind {
            b"stsd" if b.len() >= 8 => {
                // Keep from `entry_count` bytes onward (`[4..]`).
                out.stsd_payload = b[4..].to_vec();
            }
            b"stts" if b.len() >= 8 => {
                let cnt = be_u32(&b[4..8]) as usize;
                for i in 0..cnt {
                    let p = 8 + i * 8;
                    if p + 8 <= b.len() {
                        stts.push((be_u32(&b[p..p + 4]), be_u32(&b[p + 4..p + 8])));
                    }
                }
            }
            b"ctts" if b.len() >= 8 => {
                let ver = b[0];
                let cnt = be_u32(&b[4..8]) as usize;
                for i in 0..cnt {
                    let p = 8 + i * 8;
                    if p + 8 <= b.len() {
                        let n = be_u32(&b[p..p + 4]);
                        let off = if ver == 1 {
                            be_i32(&b[p + 4..p + 8])
                        } else {
                            be_u32(&b[p + 4..p + 8]) as i32
                        };
                        ctts.push((n, off));
                    }
                }
            }
            b"stsc" if b.len() >= 8 => {
                let cnt = be_u32(&b[4..8]) as usize;
                for i in 0..cnt {
                    let p = 8 + i * 12;
                    if p + 12 <= b.len() {
                        stsc.push((be_u32(&b[p..p + 4]), be_u32(&b[p + 4..p + 8])));
                    }
                }
            }
            b"stco" if b.len() >= 8 => {
                let cnt = be_u32(&b[4..8]) as usize;
                for i in 0..cnt {
                    let p = 8 + i * 4;
                    if p + 4 <= b.len() {
                        stco.push(be_u32(&b[p..p + 4]) as u64);
                    }
                }
            }
            b"co64" if b.len() >= 8 => {
                let cnt = be_u32(&b[4..8]) as usize;
                for i in 0..cnt {
                    let p = 8 + i * 8;
                    if p + 8 <= b.len() {
                        stco.push(be_u64(&b[p..p + 8]));
                    }
                }
            }
            b"stsz" if b.len() >= 12 => {
                uniform_size = be_u32(&b[4..8]);
                sample_count = be_u32(&b[8..12]);
                if uniform_size == 0 {
                    for i in 0..sample_count as usize {
                        let p = 12 + i * 4;
                        if p + 4 <= b.len() {
                            sample_sizes.push(be_u32(&b[p..p + 4]));
                        }
                    }
                }
            }
            b"stss" if b.len() >= 8 => {
                let cnt = be_u32(&b[4..8]) as usize;
                let mut set = HashSet::with_capacity(cnt);
                for i in 0..cnt {
                    let p = 8 + i * 4;
                    if p + 4 <= b.len() {
                        set.insert(be_u32(&b[p..p + 4]));
                    }
                }
                sync_samples = Some(set);
            }
            _ => {}
        }
        cur = child.end();
    }

    if sample_count == 0 || stco.is_empty() || stsc.is_empty() {
        return Ok(());
    }

    // Expand RLE durations & CTS offsets
    let mut durations = Vec::with_capacity(sample_count as usize);
    for (n, d) in stts {
        for _ in 0..n {
            if durations.len() >= sample_count as usize {
                break;
            }
            durations.push(d);
        }
    }
    while durations.len() < sample_count as usize {
        durations.push(0);
    }

    let mut cts_offsets = Vec::with_capacity(sample_count as usize);
    for (n, off) in ctts {
        for _ in 0..n {
            if cts_offsets.len() >= sample_count as usize {
                break;
            }
            cts_offsets.push(off);
        }
    }
    while cts_offsets.len() < sample_count as usize {
        cts_offsets.push(0);
    }

    // Map chunks to sample byte offsets
    let total_chunks = stco.len();
    let mut sample_idx = 0usize;

    for (entry_i, &(first_chunk_1b, spc)) in stsc.iter().enumerate() {
        let start_chunk = (first_chunk_1b.saturating_sub(1)) as usize;
        let end_chunk = stsc
            .get(entry_i + 1)
            .map(|x| (x.0.saturating_sub(1)) as usize)
            .unwrap_or(total_chunks)
            .min(total_chunks);

        for chunk_i in start_chunk..end_chunk {
            let mut offset = stco[chunk_i];
            for _ in 0..spc {
                if sample_idx >= sample_count as usize {
                    break;
                }
                let size = if uniform_size > 0 {
                    uniform_size
                } else {
                    *sample_sizes.get(sample_idx).unwrap_or(&0)
                };
                let is_sync = sync_samples
                    .as_ref()
                    .map(|set| set.contains(&((sample_idx + 1) as u32)))
                    .unwrap_or(true);

                out.samples.push(SampleRef {
                    source_idx,
                    offset,
                    size,
                    duration: durations[sample_idx],
                    cts_offset: cts_offsets[sample_idx],
                    is_sync,
                });
                offset = offset.saturating_add(size as u64);
                sample_idx += 1;
            }
        }
    }

    Ok(())
}

fn parse_moof<R: Read + Seek>(
    r: &mut R,
    moof: &BoxHeader,
    source_idx: usize,
    traks: &mut HashMap<u32, ParsedTrak>,
) -> Result<(), BarqBeamError> {
    let mut cur = moof.payload_offset();
    while let Some(child) = read_box_header_at(r, cur, moof.end())? {
        if &child.kind == b"traf" {
            parse_traf(r, &child, moof.offset, source_idx, traks)?;
        }
        cur = child.end();
    }
    Ok(())
}

fn parse_traf<R: Read + Seek>(
    r: &mut R,
    traf: &BoxHeader,
    moof_offset: u64,
    source_idx: usize,
    traks: &mut HashMap<u32, ParsedTrak>,
) -> Result<(), BarqBeamError> {
    let mut cur = traf.payload_offset();
    let mut track_id = 0u32;
    let mut base_offset = moof_offset;
    let mut def_dur = 0u32;
    let mut def_size = 0u32;
    let mut def_flags = 0u32;

    while let Some(child) = read_box_header_at(r, cur, traf.end())? {
        match &child.kind {
            b"tfhd" => {
                let b = read_box_bytes(r, &child)?;
                if b.len() >= 8 {
                    let flags = be_u32(&b[0..4]) & 0x00FF_FFFF;
                    track_id = be_u32(&b[4..8]);
                    if let Some(t) = traks.get(&track_id) {
                        def_dur = t.default_duration;
                        def_size = t.default_size;
                        def_flags = t.default_flags;
                    }
                    let mut p = 8usize;
                    if flags & 0x01 != 0 && p + 8 <= b.len() {
                        base_offset = be_u64(&b[p..p + 8]);
                        p += 8;
                    } else if flags & 0x02_0000 != 0 {
                        base_offset = moof_offset;
                    }
                    if flags & 0x02 != 0 && p + 4 <= b.len() {
                        p += 4; // sample_description_index
                    }
                    if flags & 0x08 != 0 && p + 4 <= b.len() {
                        def_dur = be_u32(&b[p..p + 4]);
                        p += 4;
                    }
                    if flags & 0x10 != 0 && p + 4 <= b.len() {
                        def_size = be_u32(&b[p..p + 4]);
                        p += 4;
                    }
                    if flags & 0x20 != 0 && p + 4 <= b.len() {
                        def_flags = be_u32(&b[p..p + 4]);
                    }
                }
            }
            b"trun" if track_id != 0 => {
                let b = read_box_bytes(r, &child)?;
                if b.len() >= 8 {
                    let ver = b[0];
                    let flags = be_u32(&b[0..4]) & 0x00FF_FFFF;
                    let count = be_u32(&b[4..8]) as usize;
                    let mut p = 8usize;

                    let mut sample_off = if flags & 0x01 != 0 && p + 4 <= b.len() {
                        let d_off = be_i32(&b[p..p + 4]) as i64;
                        p += 4;
                        (base_offset as i64 + d_off).max(0) as u64
                    } else {
                        base_offset
                    };

                    let first_flags = if flags & 0x04 != 0 && p + 4 <= b.len() {
                        let f = be_u32(&b[p..p + 4]);
                        p += 4;
                        Some(f)
                    } else {
                        None
                    };

                    if let Some(t) = traks.get_mut(&track_id) {
                        for i in 0..count {
                            let dur = if flags & 0x0100 != 0 && p + 4 <= b.len() {
                                let v = be_u32(&b[p..p + 4]);
                                p += 4;
                                v
                            } else {
                                def_dur
                            };
                            let sz = if flags & 0x0200 != 0 && p + 4 <= b.len() {
                                let v = be_u32(&b[p..p + 4]);
                                p += 4;
                                v
                            } else {
                                def_size
                            };
                            let sflags = if flags & 0x0400 != 0 && p + 4 <= b.len() {
                                let v = be_u32(&b[p..p + 4]);
                                p += 4;
                                v
                            } else if i == 0 {
                                first_flags.unwrap_or(def_flags)
                            } else {
                                def_flags
                            };
                            let cts = if flags & 0x0800 != 0 && p + 4 <= b.len() {
                                let v = if ver == 1 {
                                    be_i32(&b[p..p + 4])
                                } else {
                                    be_u32(&b[p..p + 4]) as i32
                                };
                                p += 4;
                                v
                            } else {
                                0
                            };

                            let is_sync = (sflags & 0x0001_0000) == 0;
                            t.samples.push(SampleRef {
                                source_idx,
                                offset: sample_off,
                                size: sz,
                                duration: dur,
                                cts_offset: cts,
                                is_sync,
                            });
                            sample_off = sample_off.saturating_add(sz as u64);
                        }
                        base_offset = sample_off;
                    }
                }
            }
            _ => {}
        }
        cur = child.end();
    }
    Ok(())
}

// ============================================================================
// Streaming Fast-Start MP4 Writer (`ftyp` + `moov` + interleaved `mdat`)
// ============================================================================

struct ChunkPlan {
    track_idx: usize,
    first_sample_1b: u32,
    sample_count: u32,
    byte_len: u64,
    offset_in_mdat: u64,
}

fn push_box(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    let total = (payload.len() + 8) as u32;
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
}

fn push_fullbox(out: &mut Vec<u8>, kind: &[u8; 4], version: u8, flags: u32, payload: &[u8]) {
    let total = (payload.len() + 12) as u32;
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(kind);
    let vf = ((version as u32) << 24) | (flags & 0x00FF_FFFF);
    out.extend_from_slice(&vf.to_be_bytes());
    out.extend_from_slice(payload);
}

fn read_descr_len(buf: &[u8], pos: &mut usize) -> Option<usize> {
    let mut len = 0usize;
    for _ in 0..4 {
        let b = *buf.get(*pos)?;
        *pos += 1;
        len = (len << 7) | ((b & 0x7F) as usize);
        if b & 0x80 == 0 {
            return Some(len);
        }
    }
    Some(len)
}

/// Patch missing `ES_ID` (0 -> track_id) and zero `avgBitrate` inside `mp4a -> esds` in-place
/// so strict players like Windows 11 Media Player never reject tracks with `0x800705AA`.
fn normalize_audio_stsd(stsd_payload: &[u8], track_id: u32, avg_bps: u32) -> Vec<u8> {
    let mut out = stsd_payload.to_vec();
    if out.len() < 12 {
        return out;
    }
    let entry_count = be_u32(&out[0..4]);
    if entry_count == 0 {
        return out;
    }
    let entry_sz = be_u32(&out[4..8]) as usize;
    if entry_sz < 36 || 4 + entry_sz > out.len() {
        return out;
    }
    if &out[8..12] != b"mp4a" {
        return out;
    }

    // AudioSampleEntry body is 28 bytes after the 8-byte box header (4 + 8 + 28 = 40)
    let entry_end = 4 + entry_sz;
    let mut sub_off = 40usize;
    while sub_off + 8 <= entry_end {
        let sub_sz = be_u32(&out[sub_off..sub_off + 4]) as usize;
        if sub_sz < 8 || sub_off + sub_sz > entry_end {
            break;
        }
        if &out[sub_off + 4..sub_off + 8] == b"esds" && sub_sz >= 16 {
            let esds_start = sub_off + 12; // skip 8B box hdr + 4B fullbox ver/flags
            let esds_end = sub_off + sub_sz;
            if let Some((es_id_off, avg_off, max_off)) =
                find_esds_patch_offsets(&out[esds_start..esds_end])
            {
                if let Some(rel) = es_id_off {
                    let abs = esds_start + rel;
                    if be_u16(&out[abs..abs + 2]) == 0 {
                        out[abs..abs + 2].copy_from_slice(&(track_id as u16).to_be_bytes());
                    }
                }
                if avg_bps > 0 {
                    if let Some(rel_avg) = avg_off {
                        let abs_avg = esds_start + rel_avg;
                        if be_u32(&out[abs_avg..abs_avg + 4]) == 0 {
                            out[abs_avg..abs_avg + 4].copy_from_slice(&avg_bps.to_be_bytes());
                        }
                    }
                    if let Some(rel_max) = max_off {
                        let abs_max = esds_start + rel_max;
                        if be_u32(&out[abs_max..abs_max + 4]) < avg_bps {
                            out[abs_max..abs_max + 4].copy_from_slice(&avg_bps.to_be_bytes());
                        }
                    }
                }
            }
            break;
        }
        sub_off += sub_sz;
    }
    out
}

fn find_esds_patch_offsets(esds: &[u8]) -> Option<(Option<usize>, Option<usize>, Option<usize>)> {
    let mut pos = 0usize;
    if *esds.get(pos)? != 0x03 {
        return None;
    }
    pos += 1;
    let _es_len = read_descr_len(esds, &mut pos)?;
    if pos + 3 > esds.len() {
        return None;
    }
    let es_id_off = Some(pos);
    let flags = esds[pos + 2];
    pos += 3;
    if flags & 0x80 != 0 {
        pos = pos.checked_add(2)?;
    }
    if flags & 0x40 != 0 {
        let url_len = *esds.get(pos)? as usize;
        pos = pos.checked_add(1 + url_len)?;
    }
    if flags & 0x20 != 0 {
        pos = pos.checked_add(2)?;
    }

    let mut max_off = None;
    let mut avg_off = None;
    if pos < esds.len() && esds[pos] == 0x04 {
        pos += 1;
        let _dc_len = read_descr_len(esds, &mut pos)?;
        // objectTypeIndication(1) + streamType(1) + bufferSizeDB(3) = 5 bytes, then maxBitrate(4) + avgBitrate(4)
        if pos + 13 <= esds.len() {
            max_off = Some(pos + 5);
            avg_off = Some(pos + 9);
        }
    }
    Some((es_id_off, avg_off, max_off))
}

fn build_ftyp() -> Vec<u8> {
    let mut payload = Vec::with_capacity(20);
    payload.extend_from_slice(b"isom");
    payload.extend_from_slice(&512u32.to_be_bytes());
    payload.extend_from_slice(b"isom");
    payload.extend_from_slice(b"iso2");
    payload.extend_from_slice(b"avc1");
    payload.extend_from_slice(b"mp41");
    let mut b = Vec::with_capacity(28);
    push_box(&mut b, b"ftyp", &payload);
    b
}

fn build_moov(
    tracks: &[MuxTrack],
    chunks_per_track: &[Vec<ChunkPlan>],
    mdat_data_start: u64,
    use_co64: bool,
) -> Vec<u8> {
    let movie_timescale = 1000u32;
    let max_dur_ms = tracks
        .iter()
        .map(|t| (t.total_duration_units() * movie_timescale as u64) / (t.timescale.max(1) as u64))
        .max()
        .unwrap_or(0)
        .min(u32::MAX as u64) as u32;

    let mut moov_payload = Vec::new();

    // mvhd (version 0, 96 byte payload -> 108 total)
    let mut mvhd = Vec::with_capacity(96);
    mvhd.extend_from_slice(&0u32.to_be_bytes()); // creation_time
    mvhd.extend_from_slice(&0u32.to_be_bytes()); // modification_time
    mvhd.extend_from_slice(&movie_timescale.to_be_bytes());
    mvhd.extend_from_slice(&max_dur_ms.to_be_bytes());
    mvhd.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate 1.0
    mvhd.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
    mvhd.extend_from_slice(&[0u8; 10]); // reserved
    for val in [
        0x0001_0000u32, 0, 0,
        0, 0x0001_0000u32, 0,
        0, 0, 0x4000_0000u32,
    ] {
        mvhd.extend_from_slice(&val.to_be_bytes());
    }
    mvhd.extend_from_slice(&[0u8; 24]); // pre_defined
    mvhd.extend_from_slice(&((tracks.len() as u32) + 1).to_be_bytes()); // next_track_ID
    push_fullbox(&mut moov_payload, b"mvhd", 0, 0, &mvhd);

    for (idx, track) in tracks.iter().enumerate() {
        let track_id = (idx as u32) + 1;
        let track_dur_raw = track.total_duration_units();
        let track_dur_ms = ((track_dur_raw * movie_timescale as u64) / (track.timescale.max(1) as u64))
            .min(u32::MAX as u64) as u32;

        // Normalize CTS offsets so ctts is always unsigned (v=0) and earliest frame maps cleanly via edts->elst
        let has_cts = track.samples.iter().any(|s| s.cts_offset != 0);
        let min_cts = if has_cts {
            track.samples.iter().map(|s| s.cts_offset).min().unwrap_or(0)
        } else {
            0
        };
        let has_nonzero_norm_cts =
            has_cts && track.samples.iter().any(|s| (s.cts_offset as i64) - (min_cts as i64) != 0);

        let mut dts: i64 = 0;
        let mut first_pts: i64 = i64::MAX;
        for s in track.samples.iter().take(32) {
            let norm_cts = (s.cts_offset as i64) - (min_cts as i64);
            let pts = dts + norm_cts;
            if pts < first_pts {
                first_pts = pts;
            }
            dts += s.duration as i64;
        }

        let mut trak_payload = Vec::new();

        // tkhd (flags = 0x07: enabled | in_movie | in_preview)
        let mut tkhd = Vec::with_capacity(80);
        tkhd.extend_from_slice(&0u32.to_be_bytes()); // creation
        tkhd.extend_from_slice(&0u32.to_be_bytes()); // mod
        tkhd.extend_from_slice(&track_id.to_be_bytes());
        tkhd.extend_from_slice(&0u32.to_be_bytes()); // reserved
        tkhd.extend_from_slice(&track_dur_ms.to_be_bytes());
        tkhd.extend_from_slice(&[0u8; 8]); // reserved
        tkhd.extend_from_slice(&0u16.to_be_bytes()); // layer
        tkhd.extend_from_slice(&(if track.kind == TrackKind::Audio { 1u16 } else { 0u16 }).to_be_bytes());
        tkhd.extend_from_slice(&(if track.kind == TrackKind::Audio { 0x0100u16 } else { 0u16 }).to_be_bytes());
        tkhd.extend_from_slice(&0u16.to_be_bytes()); // reserved
        for val in [
            0x0001_0000u32, 0, 0,
            0, 0x0001_0000u32, 0,
            0, 0, 0x4000_0000u32,
        ] {
            tkhd.extend_from_slice(&val.to_be_bytes());
        }
        let w_fp = if track.kind == TrackKind::Video { track.width << 16 } else { 0 };
        let h_fp = if track.kind == TrackKind::Video { track.height << 16 } else { 0 };
        tkhd.extend_from_slice(&w_fp.to_be_bytes());
        tkhd.extend_from_slice(&h_fp.to_be_bytes());
        push_fullbox(&mut trak_payload, b"tkhd", 0, 0x07, &tkhd);

        // edts -> elst when initial presentation timestamp is shifted by B-frame composition offset
        if has_cts && first_pts > 0 && first_pts < i64::MAX {
            let mut elst_box = Vec::new();
            if track_dur_raw <= u32::MAX as u64 && first_pts <= i32::MAX as i64 {
                let mut elst = Vec::with_capacity(16);
                elst.extend_from_slice(&1u32.to_be_bytes()); // entry_count
                elst.extend_from_slice(&track_dur_ms.to_be_bytes());
                elst.extend_from_slice(&(first_pts as i32).to_be_bytes());
                elst.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // media_rate 1.0
                push_fullbox(&mut elst_box, b"elst", 0, 0, &elst);
            } else {
                let mut elst = Vec::with_capacity(24);
                elst.extend_from_slice(&1u32.to_be_bytes()); // entry_count
                elst.extend_from_slice(&(track_dur_ms as u64).to_be_bytes());
                elst.extend_from_slice(&first_pts.to_be_bytes());
                elst.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // media_rate 1.0
                push_fullbox(&mut elst_box, b"elst", 1, 0, &elst);
            }
            push_box(&mut trak_payload, b"edts", &elst_box);
        }

        // mdia
        let mut mdia_payload = Vec::new();
        let use_mdhd_64 = track_dur_raw > u32::MAX as u64;
        if use_mdhd_64 {
            let mut mdhd = Vec::with_capacity(32);
            mdhd.extend_from_slice(&0u64.to_be_bytes());
            mdhd.extend_from_slice(&0u64.to_be_bytes());
            mdhd.extend_from_slice(&track.timescale.max(1).to_be_bytes());
            mdhd.extend_from_slice(&track_dur_raw.to_be_bytes());
            mdhd.extend_from_slice(&0x55C4u16.to_be_bytes());
            mdhd.extend_from_slice(&0u16.to_be_bytes());
            push_fullbox(&mut mdia_payload, b"mdhd", 1, 0, &mdhd);
        } else {
            let mut mdhd = Vec::with_capacity(20);
            mdhd.extend_from_slice(&0u32.to_be_bytes());
            mdhd.extend_from_slice(&0u32.to_be_bytes());
            mdhd.extend_from_slice(&track.timescale.max(1).to_be_bytes());
            mdhd.extend_from_slice(&(track_dur_raw as u32).to_be_bytes());
            mdhd.extend_from_slice(&0x55C4u16.to_be_bytes());
            mdhd.extend_from_slice(&0u16.to_be_bytes());
            push_fullbox(&mut mdia_payload, b"mdhd", 0, 0, &mdhd);
        }

        // hdlr
        let mut hdlr = Vec::with_capacity(32);
        hdlr.extend_from_slice(&0u32.to_be_bytes()); // pre_defined
        match track.kind {
            TrackKind::Video => {
                hdlr.extend_from_slice(b"vide");
                hdlr.extend_from_slice(&[0u8; 12]);
                hdlr.extend_from_slice(b"VideoHandler\0");
            }
            TrackKind::Audio => {
                hdlr.extend_from_slice(b"soun");
                hdlr.extend_from_slice(&[0u8; 12]);
                hdlr.extend_from_slice(b"SoundHandler\0");
            }
        }
        push_fullbox(&mut mdia_payload, b"hdlr", 0, 0, &hdlr);

        // minf
        let mut minf_payload = Vec::new();
        match track.kind {
            TrackKind::Video => {
                push_fullbox(&mut minf_payload, b"vmhd", 0, 1, &[0u8; 8]);
            }
            TrackKind::Audio => {
                push_fullbox(&mut minf_payload, b"smhd", 0, 0, &[0u8; 4]);
            }
        }
        // dinf -> dref -> url
        let mut url_box = Vec::new();
        push_fullbox(&mut url_box, b"url ", 0, 1, &[]);
        let mut dref_payload = Vec::with_capacity(4 + url_box.len());
        dref_payload.extend_from_slice(&1u32.to_be_bytes());
        dref_payload.extend_from_slice(&url_box);
        let mut dref_box = Vec::new();
        push_fullbox(&mut dref_box, b"dref", 0, 0, &dref_payload);
        push_box(&mut minf_payload, b"dinf", &dref_box);

        // stbl
        let mut stbl_payload = Vec::new();
        if track.kind == TrackKind::Audio {
            let total_bytes: u64 = track.samples.iter().map(|s| s.size as u64).sum();
            let avg_bps = if track_dur_raw > 0 {
                ((total_bytes * 8 * track.timescale.max(1) as u64) / track_dur_raw)
                    .min(u32::MAX as u64) as u32
            } else {
                0
            };
            let norm_stsd = normalize_audio_stsd(&track.stsd_payload, track_id, avg_bps);
            push_fullbox(&mut stbl_payload, b"stsd", 0, 0, &norm_stsd);
        } else {
            push_fullbox(&mut stbl_payload, b"stsd", 0, 0, &track.stsd_payload);
        }

        // stts (RLE)
        let mut stts_runs: Vec<(u32, u32)> = Vec::new();
        for s in &track.samples {
            if let Some(last) = stts_runs.last_mut() {
                if last.1 == s.duration {
                    last.0 += 1;
                    continue;
                }
            }
            stts_runs.push((1, s.duration));
        }
        let mut stts = Vec::with_capacity(4 + stts_runs.len() * 8);
        stts.extend_from_slice(&(stts_runs.len() as u32).to_be_bytes());
        for (c, d) in &stts_runs {
            stts.extend_from_slice(&c.to_be_bytes());
            stts.extend_from_slice(&d.to_be_bytes());
        }
        push_fullbox(&mut stbl_payload, b"stts", 0, 0, &stts);

        // ctts (normalized by subtracting min_cts so all offsets are non-negative version 0)
        if has_nonzero_norm_cts {
            let mut ctts_runs: Vec<(u32, u32)> = Vec::new();
            for s in &track.samples {
                let off = ((s.cts_offset as i64) - (min_cts as i64)) as u32;
                if let Some(last) = ctts_runs.last_mut() {
                    if last.1 == off {
                        last.0 += 1;
                        continue;
                    }
                }
                ctts_runs.push((1, off));
            }
            let mut ctts = Vec::with_capacity(4 + ctts_runs.len() * 8);
            ctts.extend_from_slice(&(ctts_runs.len() as u32).to_be_bytes());
            for (c, off) in &ctts_runs {
                ctts.extend_from_slice(&c.to_be_bytes());
                ctts.extend_from_slice(&off.to_be_bytes());
            }
            push_fullbox(&mut stbl_payload, b"ctts", 0, 0, &ctts);
        }

        // stsc (RLE over chunks_per_track)
        let t_chunks = &chunks_per_track[idx];
        let mut stsc_runs: Vec<(u32, u32)> = Vec::new();
        for (c_idx, ch) in t_chunks.iter().enumerate() {
            let first_chunk_1b = (c_idx as u32) + 1;
            if let Some(last) = stsc_runs.last() {
                if last.1 == ch.sample_count {
                    continue;
                }
            }
            stsc_runs.push((first_chunk_1b, ch.sample_count));
        }
        let mut stsc = Vec::with_capacity(4 + stsc_runs.len() * 12);
        stsc.extend_from_slice(&(stsc_runs.len() as u32).to_be_bytes());
        for (fc, spc) in &stsc_runs {
            stsc.extend_from_slice(&fc.to_be_bytes());
            stsc.extend_from_slice(&spc.to_be_bytes());
            stsc.extend_from_slice(&1u32.to_be_bytes()); // sample_description_index
        }
        push_fullbox(&mut stbl_payload, b"stsc", 0, 0, &stsc);

        // stsz
        let first_sz = track.samples.first().map(|s| s.size).unwrap_or(0);
        let all_uniform = first_sz > 0 && track.samples.iter().all(|s| s.size == first_sz);
        if all_uniform {
            let mut stsz = Vec::with_capacity(8);
            stsz.extend_from_slice(&first_sz.to_be_bytes());
            stsz.extend_from_slice(&(track.samples.len() as u32).to_be_bytes());
            push_fullbox(&mut stbl_payload, b"stsz", 0, 0, &stsz);
        } else {
            let mut stsz = Vec::with_capacity(8 + track.samples.len() * 4);
            stsz.extend_from_slice(&0u32.to_be_bytes());
            stsz.extend_from_slice(&(track.samples.len() as u32).to_be_bytes());
            for s in &track.samples {
                stsz.extend_from_slice(&s.size.to_be_bytes());
            }
            push_fullbox(&mut stbl_payload, b"stsz", 0, 0, &stsz);
        }

        // stco or co64
        if use_co64 {
            let mut co64 = Vec::with_capacity(4 + t_chunks.len() * 8);
            co64.extend_from_slice(&(t_chunks.len() as u32).to_be_bytes());
            for ch in t_chunks {
                co64.extend_from_slice(&(mdat_data_start + ch.offset_in_mdat).to_be_bytes());
            }
            push_fullbox(&mut stbl_payload, b"co64", 0, 0, &co64);
        } else {
            let mut stco = Vec::with_capacity(4 + t_chunks.len() * 4);
            stco.extend_from_slice(&(t_chunks.len() as u32).to_be_bytes());
            for ch in t_chunks {
                stco.extend_from_slice(&((mdat_data_start + ch.offset_in_mdat) as u32).to_be_bytes());
            }
            push_fullbox(&mut stbl_payload, b"stco", 0, 0, &stco);
        }

        // stss (for video tracks)
        if track.kind == TrackKind::Video {
            let syncs: Vec<u32> = track
                .samples
                .iter()
                .enumerate()
                .filter_map(|(i, s)| if s.is_sync { Some((i as u32) + 1) } else { None })
                .collect();
            if !syncs.is_empty() && syncs.len() < track.samples.len() {
                let mut stss = Vec::with_capacity(4 + syncs.len() * 4);
                stss.extend_from_slice(&(syncs.len() as u32).to_be_bytes());
                for idx_1b in syncs {
                    stss.extend_from_slice(&idx_1b.to_be_bytes());
                }
                push_fullbox(&mut stbl_payload, b"stss", 0, 0, &stss);
            }
        }

        push_box(&mut minf_payload, b"stbl", &stbl_payload);
        push_box(&mut mdia_payload, b"minf", &minf_payload);
        push_box(&mut trak_payload, b"mdia", &mdia_payload);
        push_box(&mut moov_payload, b"trak", &trak_payload);
    }

    let mut moov = Vec::with_capacity(moov_payload.len() + 8);
    push_box(&mut moov, b"moov", &moov_payload);
    moov
}

/// Write fast-start MP4 from already-indexed [`MuxTrack`]s and their source file paths.
pub fn write_muxed_mp4(
    sources: &[&Path],
    tracks: &[MuxTrack],
    out_path: &Path,
) -> Result<(), BarqBeamError> {
    if tracks.is_empty() {
        return Err(BarqBeamError::InvalidOperation(
            "No tracks to write to MP4".to_string(),
        ));
    }

    // Build interleaved ~1s chunk plan so players scrub/buffer smoothly.
    let mut cursors = vec![0usize; tracks.len()];
    let mut track_time_ms = vec![0u64; tracks.len()];
    let mut write_order: Vec<ChunkPlan> = Vec::new();
    let mut per_track_chunks: Vec<Vec<ChunkPlan>> = (0..tracks.len()).map(|_| Vec::new()).collect();
    let mut mdat_payload_len = 0u64;

    loop {
        // Pick the unfinished track with the smallest current timestamp in milliseconds.
        let next_track = tracks
            .iter()
            .enumerate()
            .filter(|(i, t)| cursors[*i] < t.samples.len())
            .min_by_key(|(i, _)| track_time_ms[*i])
            .map(|(i, _)| i);

        let Some(ti) = next_track else {
            break;
        };

        let track = &tracks[ti];
        let start_s = cursors[ti];
        let first_1b = (start_s as u32) + 1;
        let ts = track.timescale.max(1) as u64;
        let window_units = (INTERLEAVE_WINDOW_MS * ts) / 1000;

        let mut acc_units = 0u64;
        let mut count = 0u32;
        let mut byte_len = 0u64;

        let mut idx = start_s;
        while idx < track.samples.len() {
            let s = &track.samples[idx];
            byte_len += s.size as u64;
            acc_units += s.duration as u64;
            count += 1;
            idx += 1;
            if acc_units >= window_units {
                break;
            }
        }

        cursors[ti] = idx;
        track_time_ms[ti] += (acc_units * 1000) / ts.max(1);

        per_track_chunks[ti].push(ChunkPlan {
            track_idx: ti,
            first_sample_1b: first_1b,
            sample_count: count,
            byte_len,
            offset_in_mdat: mdat_payload_len,
        });
        write_order.push(ChunkPlan {
            track_idx: ti,
            first_sample_1b: first_1b,
            sample_count: count,
            byte_len,
            offset_in_mdat: mdat_payload_len,
        });
        mdat_payload_len += byte_len;
    }

    let ftyp = build_ftyp();
    let use_64bit_mdat = mdat_payload_len + 8 > u32::MAX as u64;
    let mdat_hdr_len = if use_64bit_mdat { 16u64 } else { 8u64 };

    // Determine moov length accurately (first check whether max offset fits u32).
    let probe_moov = build_moov(tracks, &per_track_chunks, 0, false);
    let est_max_off = ftyp.len() as u64 + probe_moov.len() as u64 + mdat_hdr_len + mdat_payload_len;
    let use_co64 = est_max_off > u32::MAX as u64;

    let dummy_len = if use_co64 {
        build_moov(tracks, &per_track_chunks, 0, true).len()
    } else {
        probe_moov.len()
    };
    let mdat_data_start = ftyp.len() as u64 + dummy_len as u64 + mdat_hdr_len;
    let final_moov = build_moov(tracks, &per_track_chunks, mdat_data_start, use_co64);
    debug_assert_eq!(final_moov.len(), dummy_len);

    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let out_file = File::create(out_path)?;
    let mut writer = BufWriter::with_capacity(IO_COPY_CHUNK, out_file);
    writer.write_all(&ftyp)?;
    writer.write_all(&final_moov)?;

    if use_64bit_mdat {
        writer.write_all(&1u32.to_be_bytes())?;
        writer.write_all(b"mdat")?;
        writer.write_all(&(mdat_payload_len + 16).to_be_bytes())?;
    } else {
        writer.write_all(&((mdat_payload_len + 8) as u32).to_be_bytes())?;
        writer.write_all(b"mdat")?;
    }

    let mut open_sources: Vec<BufReader<File>> = sources
        .iter()
        .map(|p| File::open(p).map(|f| BufReader::with_capacity(IO_COPY_CHUNK, f)))
        .collect::<Result<Vec<_>, _>>()?;
    let mut copy_buf = vec![0u8; IO_COPY_CHUNK];

    for chunk in write_order {
        let track = &tracks[chunk.track_idx];
        let start = (chunk.first_sample_1b - 1) as usize;
        let end = start + chunk.sample_count as usize;
        for sample in &track.samples[start..end] {
            let mut rem = sample.size as usize;
            let src = &mut open_sources[sample.source_idx];
            src.seek(SeekFrom::Start(sample.offset))?;
            while rem > 0 {
                let to_read = rem.min(copy_buf.len());
                src.read_exact(&mut copy_buf[..to_read])?;
                writer.write_all(&copy_buf[..to_read])?;
                rem -= to_read;
            }
        }
    }

    writer.flush()?;
    Ok(())
}

/// Remux one or two MP4/fMP4/M4A files into a single unified fast-start `.mp4`.
pub fn mux_mp4_files(
    video_path: &Path,
    audio_path: Option<&Path>,
    out_path: &Path,
) -> Result<(), BarqBeamError> {
    let mut tracks = extract_mp4_tracks(video_path, 0)?;
    let mut sources: Vec<&Path> = vec![video_path];

    if let Some(aud) = audio_path {
        let aud_tracks = extract_mp4_tracks(aud, 1)?;
        for t in aud_tracks {
            if t.kind == TrackKind::Audio {
                tracks.push(t);
            }
        }
        sources.push(aud);
    }

    write_muxed_mp4(&sources, &tracks, out_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_avc1_stsd_payload(w: u16, h: u16) -> Vec<u8> {
        let mut entry = Vec::new();
        entry.extend_from_slice(&[0u8; 6]); // reserved
        entry.extend_from_slice(&1u16.to_be_bytes()); // data_ref_idx
        entry.extend_from_slice(&[0u8; 16]);
        entry.extend_from_slice(&w.to_be_bytes());
        entry.extend_from_slice(&h.to_be_bytes());
        entry.extend_from_slice(&0x0048_0000u32.to_be_bytes());
        entry.extend_from_slice(&0x0048_0000u32.to_be_bytes());
        entry.extend_from_slice(&0u32.to_be_bytes());
        entry.extend_from_slice(&1u16.to_be_bytes());
        entry.extend_from_slice(&[0u8; 32]);
        entry.extend_from_slice(&0x0018u16.to_be_bytes());
        entry.extend_from_slice(&(-1i16).to_be_bytes());
        // Dummy avcC
        let avcc = [1u8, 0x4d, 0x40, 0x1f, 0xff, 0xe1, 0x00, 0x04, 0x67, 0x4d, 0x40, 0x1f, 0x01, 0x00, 0x02, 0x68, 0xee];
        push_box(&mut entry, b"avcC", &avcc);

        let mut stsd = Vec::new();
        stsd.extend_from_slice(&1u32.to_be_bytes());
        push_box(&mut stsd, b"avc1", &entry);
        stsd
    }

    fn minimal_mp4a_stsd_payload(sr: u32) -> Vec<u8> {
        let mut entry = Vec::new();
        entry.extend_from_slice(&[0u8; 6]);
        entry.extend_from_slice(&1u16.to_be_bytes());
        entry.extend_from_slice(&[0u8; 8]);
        entry.extend_from_slice(&2u16.to_be_bytes());
        entry.extend_from_slice(&16u16.to_be_bytes());
        entry.extend_from_slice(&[0u8; 4]);
        entry.extend_from_slice(&(sr << 16).to_be_bytes());
        // Minimal esds
        let esds_payload = [0x03, 0x19, 0x00, 0x02, 0x00, 0x04, 0x11, 0x40, 0x15, 0, 0, 0, 0, 0x01, 0xF4, 0, 0, 0x01, 0xF4, 0, 0x05, 0x02, 0x12, 0x10, 0x06, 0x01, 0x02];
        push_fullbox(&mut entry, b"esds", 0, 0, &esds_payload);

        let mut stsd = Vec::new();
        stsd.extend_from_slice(&1u32.to_be_bytes());
        push_box(&mut stsd, b"mp4a", &entry);
        stsd
    }

    #[test]
    fn test_mp4_dual_track_mux_roundtrip() {
        let dir = std::env::temp_dir().join(format!("barqbeam_mp4_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vid_raw = dir.join("v_raw.bin");
        let aud_raw = dir.join("a_raw.bin");
        let vid_mp4 = dir.join("v.mp4");
        let aud_mp4 = dir.join("a.m4a");
        let out_mp4 = dir.join("muxed.mp4");

        let v_bytes = vec![0xAAu8; 3000];
        let a_bytes = vec![0x55u8; 1600];
        std::fs::write(&vid_raw, &v_bytes).unwrap();
        std::fs::write(&aud_raw, &a_bytes).unwrap();

        let v_track = MuxTrack {
            kind: TrackKind::Video,
            timescale: 90000,
            width: 1280,
            height: 720,
            stsd_payload: minimal_avc1_stsd_payload(1280, 720),
            samples: (0..3)
                .map(|i| SampleRef {
                    source_idx: 0,
                    offset: (i * 1000) as u64,
                    size: 1000,
                    duration: 3000,
                    cts_offset: 0,
                    is_sync: i == 0,
                })
                .collect(),
        };
        let a_track = MuxTrack {
            kind: TrackKind::Audio,
            timescale: 44100,
            width: 0,
            height: 0,
            stsd_payload: minimal_mp4a_stsd_payload(44100),
            samples: (0..4)
                .map(|i| SampleRef {
                    source_idx: 0,
                    offset: (i * 400) as u64,
                    size: 400,
                    duration: 1024,
                    cts_offset: 0,
                    is_sync: true,
                })
                .collect(),
        };

        write_muxed_mp4(&[&vid_raw], &[v_track], &vid_mp4).unwrap();
        write_muxed_mp4(&[&aud_raw], &[a_track], &aud_mp4).unwrap();

        mux_mp4_files(&vid_mp4, Some(&aud_mp4), &out_mp4).unwrap();

        let extracted = extract_mp4_tracks(&out_mp4, 0).unwrap();
        assert_eq!(extracted.len(), 2);
        assert_eq!(extracted[0].kind, TrackKind::Video);
        assert_eq!(extracted[0].samples.len(), 3);
        assert_eq!(extracted[0].width, 1280);
        assert_eq!(extracted[0].height, 720);
        assert_eq!(extracted[1].kind, TrackKind::Audio);
        assert_eq!(extracted[1].samples.len(), 4);

        // Verify actual payload bytes survived intact in muxed file
        let mut f = File::open(&out_mp4).unwrap();
        let mut sample_buf = vec![0u8; 1000];
        f.seek(SeekFrom::Start(extracted[0].samples[1].offset)).unwrap();
        f.read_exact(&mut sample_buf).unwrap();
        assert!(sample_buf.iter().all(|&b| b == 0xAA));

        let mut aud_buf = vec![0u8; 400];
        f.seek(SeekFrom::Start(extracted[1].samples[2].offset)).unwrap();
        f.read_exact(&mut aud_buf).unwrap();
        assert!(aud_buf.iter().all(|&b| b == 0x55));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_mp4_ctts_elst_and_esds_normalization() {
        let dir = std::env::temp_dir().join(format!("barqbeam_mp4_norm_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vid_raw = dir.join("v.bin");
        let aud_raw = dir.join("a.bin");
        let out_mp4 = dir.join("out.mp4");

        std::fs::write(&vid_raw, vec![0xAAu8; 4000]).unwrap();
        std::fs::write(&aud_raw, vec![0x55u8; 2048]).unwrap();

        // Audio stsd with ES_ID=0 and avgBitrate=0
        let mut aud_entry = Vec::new();
        aud_entry.extend_from_slice(&[0u8; 6]);
        aud_entry.extend_from_slice(&1u16.to_be_bytes());
        aud_entry.extend_from_slice(&[0u8; 8]);
        aud_entry.extend_from_slice(&2u16.to_be_bytes());
        aud_entry.extend_from_slice(&16u16.to_be_bytes());
        aud_entry.extend_from_slice(&[0u8; 4]);
        aud_entry.extend_from_slice(&(44100u32 << 16).to_be_bytes());
        let esds_payload = [
            0x03, 0x1b, 0x00, 0x00, 0x00, // ES_ID = 0x0000, flags = 0
            0x04, 0x13, 0x40, 0x15, 0x00, 0x00, 0x00, // bufferSizeDB = 0
            0x00, 0x01, 0x33, 0x1d, // maxBitrate
            0x00, 0x00, 0x00, 0x00, // avgBitrate = 0
            0x05, 0x04, 0x2b, 0x92, 0x08, 0x00,
            0x06, 0x01, 0x02,
        ];
        push_fullbox(&mut aud_entry, b"esds", 0, 0, &esds_payload);
        let mut aud_stsd = Vec::new();
        aud_stsd.extend_from_slice(&1u32.to_be_bytes());
        push_box(&mut aud_stsd, b"mp4a", &aud_entry);

        // Video samples mimicking Facebook B-frame CTS pattern: [1536, 3072, 1536, 512] -> min=512
        let cts_vals = [1536, 3072, 1536, 512];
        let v_track = MuxTrack {
            kind: TrackKind::Video,
            timescale: 15360,
            width: 360,
            height: 640,
            stsd_payload: minimal_avc1_stsd_payload(360, 640),
            samples: (0..4)
                .map(|i| SampleRef {
                    source_idx: 0,
                    offset: (i * 1000) as u64,
                    size: 1000,
                    duration: 512,
                    cts_offset: cts_vals[i],
                    is_sync: i == 0,
                })
                .collect(),
        };
        let a_track = MuxTrack {
            kind: TrackKind::Audio,
            timescale: 44100,
            width: 0,
            height: 0,
            stsd_payload: aud_stsd,
            samples: (0..4)
                .map(|i| SampleRef {
                    source_idx: 1,
                    offset: (i * 512) as u64,
                    size: 512,
                    duration: 2048,
                    cts_offset: 0,
                    is_sync: true,
                })
                .collect(),
        };

        write_muxed_mp4(&[&vid_raw, &aud_raw], &[v_track, a_track], &out_mp4).unwrap();

        // Check extracted normalized CTS starts at 1024 with min 0
        let extracted = extract_mp4_tracks(&out_mp4, 0).unwrap();
        let cts_out: Vec<i32> = extracted[0].samples.iter().map(|s| s.cts_offset).collect();
        assert_eq!(cts_out, vec![1024, 2560, 1024, 0]);

        // Inspect raw moov bytes for edts->elst (media_time=1024) and patched esds (ES_ID=2, avgBitrate>0)
        let mut f = File::open(&out_mp4).unwrap();
        let file_len = f.metadata().unwrap().len();
        let ftyp_hdr = read_box_header_at(&mut f, 0, file_len).unwrap().unwrap();
        assert_eq!(&ftyp_hdr.kind, b"ftyp");
        let moov_hdr = read_box_header_at(&mut f, ftyp_hdr.end(), file_len).unwrap().unwrap();
        assert_eq!(&moov_hdr.kind, b"moov");
        let moov_bytes = read_box_bytes(&mut f, &moov_hdr).unwrap();

        let elst_pos = moov_bytes.windows(4).position(|w| w == b"elst").expect("elst box missing");
        // fullbox(4) + entry_count(4) + segment_duration(4) + media_time(4)
        let elst_ver = moov_bytes[elst_pos + 4];
        assert_eq!(elst_ver, 0);
        let media_time = be_i32(&moov_bytes[elst_pos + 16..elst_pos + 20]);
        assert_eq!(media_time, 1024);

        let esds_pos = moov_bytes.windows(4).position(|w| w == b"esds").expect("esds box missing");
        let esds_slice = &moov_bytes[esds_pos + 8..];
        let es_id = be_u16(&esds_slice[2..4]);
        assert_eq!(es_id, 2);
        let avg_bps = be_u32(&esds_slice[16..20]);
        assert!(avg_bps > 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
