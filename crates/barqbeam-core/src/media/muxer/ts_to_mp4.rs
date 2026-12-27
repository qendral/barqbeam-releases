//! Pure-Rust MPEG-TS (188-byte packet) demuxer -> fast-start MP4 muxer.
//!
//! Demuxes `PAT` / `PMT` / `PES` (`H.264` Annex-B, `H.265` Annex-B, `ADTS AAC`),
//! constructs `avcC` / `hvcC` / `esds` boxes, normalizes PTS/DTS timing, streams frames
//! through a temporary sample pack file, and emits a universally seekable `.mp4`.

use crate::error::BarqBeamError;
use crate::media::muxer::mp4_muxer::{write_muxed_mp4, MuxTrack, SampleRef, TrackKind};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

const TS_PACKET_LEN: usize = 188;
const STREAM_TYPE_MP3_1: u8 = 0x03;
const STREAM_TYPE_MP3_2: u8 = 0x04;
const STREAM_TYPE_AAC_ADTS: u8 = 0x0F;
const STREAM_TYPE_AAC_LATM: u8 = 0x11;
const STREAM_TYPE_H264: u8 = 0x1B;
const STREAM_TYPE_H265: u8 = 0x24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ElementaryKind {
    H264,
    H265,
    AacAdts,
    Mp3,
}

const AAC_SAMPLE_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

#[inline]
fn parse_ts_timestamp_90khz(b: &[u8]) -> u64 {
    let p32_30 = ((b[0] >> 1) & 0x07) as u64;
    let p29_22 = b[1] as u64;
    let p21_15 = ((b[2] >> 1) & 0x7F) as u64;
    let p14_7 = b[3] as u64;
    let p6_0 = ((b[4] >> 1) & 0x7F) as u64;
    (p32_30 << 30) | (p29_22 << 22) | (p21_15 << 15) | (p14_7 << 7) | p6_0
}

fn split_annexb_nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0usize;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                starts.push((i, i + 3));
                i += 3;
                continue;
            } else if i + 4 <= data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                starts.push((i, i + 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }

    let mut out = Vec::with_capacity(starts.len());
    for idx in 0..starts.len() {
        let (_, payload_start) = starts[idx];
        let payload_end = starts.get(idx + 1).map(|s| s.0).unwrap_or(data.len());
        if payload_start < payload_end {
            out.push(&data[payload_start..payload_end]);
        }
    }
    out
}

/// Strip Annex-B emulation prevention bytes (`0x00 0x00 0x03` -> `0x00 0x00`).
fn ebsp_to_rbsp(nal: &[u8]) -> Vec<u8> {
    let mut rbsp = Vec::with_capacity(nal.len());
    let mut i = 0;
    while i < nal.len() {
        if i + 2 < nal.len() && nal[i] == 0 && nal[i + 1] == 0 && nal[i + 2] == 3 {
            rbsp.push(0);
            rbsp.push(0);
            i += 3;
        } else {
            rbsp.push(nal[i]);
            i += 1;
        }
    }
    rbsp
}

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn read_bit(&mut self) -> Option<u32> {
        let byte_idx = self.bit_pos / 8;
        if byte_idx >= self.data.len() {
            return None;
        }
        let bit_idx = 7 - (self.bit_pos % 8);
        self.bit_pos += 1;
        Some(((self.data[byte_idx] >> bit_idx) & 1) as u32)
    }

    fn read_bits(&mut self, n: usize) -> Option<u32> {
        let mut val = 0u32;
        for _ in 0..n {
            val = (val << 1) | self.read_bit()?;
        }
        Some(val)
    }

    fn read_ue(&mut self) -> Option<u32> {
        let mut zeros = 0usize;
        while self.read_bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        if zeros == 0 {
            return Some(0);
        }
        let suffix = self.read_bits(zeros)?;
        Some((1u32 << zeros) - 1 + suffix)
    }

    fn read_se(&mut self) -> Option<i32> {
        let v = self.read_ue()?;
        let mag = ((v + 1) >> 1) as i32;
        Some(if v % 2 == 0 { -mag } else { mag })
    }
}

/// Extract coded pixel dimensions `(width, height)` from an H.264 SPS NAL unit.
fn parse_h264_sps_dimensions(sps_nal: &[u8]) -> Option<(u32, u32)> {
    if sps_nal.len() < 4 {
        return None;
    }
    let rbsp = ebsp_to_rbsp(&sps_nal[1..]);
    let mut r = BitReader::new(&rbsp);
    let profile_idc = r.read_bits(8)?;
    let _constraints = r.read_bits(8)?;
    let _level = r.read_bits(8)?;
    let _sps_id = r.read_ue()?;

    let mut chroma_format_idc = 1u32;
    let mut separate_colour_plane = 0u32;
    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        chroma_format_idc = r.read_ue()?;
        if chroma_format_idc == 3 {
            separate_colour_plane = r.read_bit()?;
        }
        let _bit_depth_luma = r.read_ue()?;
        let _bit_depth_chroma = r.read_ue()?;
        let _qpprime = r.read_bit()?;
        let scaling_flag = r.read_bit()?;
        if scaling_flag != 0 {
            let count = if chroma_format_idc != 3 { 8 } else { 12 };
            for i in 0..count {
                if r.read_bit()? != 0 {
                    let list_size = if i < 6 { 16 } else { 64 };
                    let mut last_scale = 8i32;
                    let mut next_scale = 8i32;
                    for _ in 0..list_size {
                        if next_scale != 0 {
                            let delta = r.read_se()?;
                            next_scale = (last_scale + delta + 256) % 256;
                        }
                        last_scale = if next_scale == 0 { last_scale } else { next_scale };
                    }
                }
            }
        }
    }

    let _log2_max_frame_num = r.read_ue()?;
    let pic_order_cnt_type = r.read_ue()?;
    if pic_order_cnt_type == 0 {
        let _log2_max_poc = r.read_ue()?;
    } else if pic_order_cnt_type == 1 {
        let _delta_pic_order = r.read_bit()?;
        let _offset_non_ref = r.read_se()?;
        let _offset_top_bottom = r.read_se()?;
        let num_ref = r.read_ue()?;
        for _ in 0..num_ref.min(255) {
            let _ = r.read_se()?;
        }
    }
    let _max_num_ref_frames = r.read_ue()?;
    let _gaps = r.read_bit()?;
    let pic_w_mbs = r.read_ue()? + 1;
    let pic_h_map_units = r.read_ue()? + 1;
    let frame_mbs_only = r.read_bit()?;
    if frame_mbs_only == 0 {
        let _mb_adaptive = r.read_bit()?;
    }
    let _direct_8x8 = r.read_bit()?;
    let crop_flag = r.read_bit()?;
    let (crop_l, crop_r, crop_t, crop_b) = if crop_flag != 0 {
        (r.read_ue()?, r.read_ue()?, r.read_ue()?, r.read_ue()?)
    } else {
        (0, 0, 0, 0)
    };

    let sub_w = if chroma_format_idc == 1 || chroma_format_idc == 2 { 2 } else { 1 };
    let sub_h = if chroma_format_idc == 1 { 2 } else { 1 };
    let crop_unit_x = if separate_colour_plane != 0 || chroma_format_idc == 0 { 1 } else { sub_w };
    let crop_unit_y = if separate_colour_plane != 0 || chroma_format_idc == 0 {
        2 - frame_mbs_only
    } else {
        sub_h * (2 - frame_mbs_only)
    };

    let width = (pic_w_mbs * 16).saturating_sub(crop_unit_x * (crop_l + crop_r));
    let height = ((2 - frame_mbs_only) * pic_h_map_units * 16)
        .saturating_sub(crop_unit_y * (crop_t + crop_b));
    if width >= 16 && height >= 16 {
        Some((width, height))
    } else {
        None
    }
}

fn build_avc1_stsd_payload(sps: &[u8], pps: &[u8], w: u16, h: u16) -> Vec<u8> {
    let profile = *sps.get(1).unwrap_or(&0x4d);
    let compat = *sps.get(2).unwrap_or(&0x40);
    let level = *sps.get(3).unwrap_or(&0x1f);

    let mut avcc = Vec::with_capacity(11 + sps.len() + pps.len());
    avcc.push(1); // configurationVersion
    avcc.push(profile);
    avcc.push(compat);
    avcc.push(level);
    avcc.push(0xFF); // 4-byte NAL length prefix (lengthSizeMinusOne = 3)
    avcc.push(0xE1); // 1 SPS
    avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    avcc.extend_from_slice(sps);
    avcc.push(1); // 1 PPS
    avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    avcc.extend_from_slice(pps);

    build_visual_sample_entry(b"avc1", b"avcC", &avcc, w, h)
}

fn build_hvc1_stsd_payload(vps: &[u8], sps: &[u8], pps: &[u8], w: u16, h: u16) -> Vec<u8> {
    let mut hvcc = Vec::with_capacity(64 + vps.len() + sps.len() + pps.len());
    hvcc.push(1); // configurationVersion
    // general_profile_space/tier_flag/profile_idc + compat + constraint (12 bytes)
    let prof_byte = *sps.get(3).unwrap_or(&1);
    hvcc.push(prof_byte & 0x1F);
    hvcc.extend_from_slice(&0x6000_0000u32.to_be_bytes());
    hvcc.extend_from_slice(&[0x90, 0x00, 0x00, 0x00, 0x00, 0x00]);
    hvcc.push(*sps.get(15).unwrap_or(&93)); // level_idc fallback
    hvcc.extend_from_slice(&0xF000u16.to_be_bytes()); // min_spatial_segmentation_idc
    hvcc.push(0xFC); // parallelismType
    hvcc.push(0xFD); // chromaFormat (4:2:0)
    hvcc.push(0xF8); // bitDepthLumaMinus8
    hvcc.push(0xF8); // bitDepthChromaMinus8
    hvcc.extend_from_slice(&0u16.to_be_bytes()); // avgFrameRate
    hvcc.push(0x0F); // constantFrameRate(0), numTemporalLayers(0), temporalIdNested(1), lengthSizeMinusOne(3)

    let mut arrays: Vec<(u8, &[u8])> = Vec::new();
    if !vps.is_empty() {
        arrays.push((32, vps));
    }
    if !sps.is_empty() {
        arrays.push((33, sps));
    }
    if !pps.is_empty() {
        arrays.push((34, pps));
    }
    hvcc.push(arrays.len() as u8);
    for (nal_t, nal) in arrays {
        hvcc.push(0x80 | (nal_t & 0x3F));
        hvcc.extend_from_slice(&1u16.to_be_bytes());
        hvcc.extend_from_slice(&(nal.len() as u16).to_be_bytes());
        hvcc.extend_from_slice(nal);
    }

    build_visual_sample_entry(b"hvc1", b"hvcC", &hvcc, w, h)
}

fn build_visual_sample_entry(
    codec_tag: &[u8; 4],
    cfg_tag: &[u8; 4],
    cfg_bytes: &[u8],
    w: u16,
    h: u16,
) -> Vec<u8> {
    let mut entry = Vec::with_capacity(86 + cfg_bytes.len());
    entry.extend_from_slice(&[0u8; 6]); // reserved
    entry.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
    entry.extend_from_slice(&[0u8; 16]);
    entry.extend_from_slice(&w.to_be_bytes());
    entry.extend_from_slice(&h.to_be_bytes());
    entry.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // horiz res 72 dpi
    entry.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // vert res 72 dpi
    entry.extend_from_slice(&0u32.to_be_bytes());
    entry.extend_from_slice(&1u16.to_be_bytes()); // frame_count
    entry.extend_from_slice(&[0u8; 32]); // compressorname
    entry.extend_from_slice(&0x0018u16.to_be_bytes()); // depth 24
    entry.extend_from_slice(&(-1i16).to_be_bytes()); // pre_defined

    entry.extend_from_slice(&((cfg_bytes.len() + 8) as u32).to_be_bytes());
    entry.extend_from_slice(cfg_tag);
    entry.extend_from_slice(cfg_bytes);

    let mut stsd_payload = Vec::with_capacity(12 + entry.len());
    stsd_payload.extend_from_slice(&1u32.to_be_bytes()); // entry_count = 1
    stsd_payload.extend_from_slice(&((entry.len() + 8) as u32).to_be_bytes());
    stsd_payload.extend_from_slice(codec_tag);
    stsd_payload.extend_from_slice(&entry);
    stsd_payload
}

fn build_mp4a_stsd_payload(object_type: u8, asc: Option<&[u8; 2]>, sr: u32, channels: u16) -> Vec<u8> {
    let mut esds_body = Vec::new();
    // ES_Descriptor tag 0x03
    let dec_spec_len = if asc.is_some() { 4 } else { 0 };
    let dec_cfg_len = 13 + dec_spec_len;
    esds_body.push(0x03);
    esds_body.push((3 + 2 + dec_cfg_len + 3) as u8);
    esds_body.extend_from_slice(&1u16.to_be_bytes()); // ES_ID
    esds_body.push(0); // flags

    // DecoderConfigDescriptor tag 0x04
    esds_body.push(0x04);
    esds_body.push(dec_cfg_len as u8);
    esds_body.push(object_type); // 0x40 = MPEG-4 AAC, 0x6B = MP3
    esds_body.push(0x15); // streamType = audio (5 << 2 | 1)
    esds_body.extend_from_slice(&[0, 0x18, 0]); // bufferSizeDB
    esds_body.extend_from_slice(&128_000u32.to_be_bytes());
    esds_body.extend_from_slice(&128_000u32.to_be_bytes());

    if let Some(asc_bytes) = asc {
        esds_body.push(0x05);
        esds_body.push(0x02);
        esds_body.extend_from_slice(asc_bytes);
    }

    // SLConfigDescriptor tag 0x06
    esds_body.push(0x06);
    esds_body.push(0x01);
    esds_body.push(0x02);

    let esds_total = (esds_body.len() + 12) as u32;
    let mut entry = Vec::with_capacity(28 + esds_total as usize);
    entry.extend_from_slice(&[0u8; 6]);
    entry.extend_from_slice(&1u16.to_be_bytes());
    entry.extend_from_slice(&[0u8; 8]);
    entry.extend_from_slice(&channels.max(1).to_be_bytes());
    entry.extend_from_slice(&16u16.to_be_bytes()); // sampleSize
    entry.extend_from_slice(&[0u8; 4]);
    entry.extend_from_slice(&((sr.min(65535)) << 16).to_be_bytes());

    entry.extend_from_slice(&esds_total.to_be_bytes());
    entry.extend_from_slice(b"esds");
    entry.extend_from_slice(&0u32.to_be_bytes()); // version + flags
    entry.extend_from_slice(&esds_body);

    let mut stsd_payload = Vec::with_capacity(12 + entry.len());
    stsd_payload.extend_from_slice(&1u32.to_be_bytes());
    stsd_payload.extend_from_slice(&((entry.len() + 8) as u32).to_be_bytes());
    stsd_payload.extend_from_slice(b"mp4a");
    stsd_payload.extend_from_slice(&entry);
    stsd_payload
}

struct PendingVideoFrame {
    pts: u64,
    dts: u64,
    has_explicit_dts: bool,
    offset: u64,
    size: u32,
    is_sync: bool,
}

/// Remux an MPEG-TS file (`.ts`) directly into a fast-start playable `.mp4`.
/// Returns `Ok(true)` if remux succeeded, `Ok(false)` if input isn't a supported TS stream.
pub fn remux_ts_to_mp4(ts_path: &Path, mp4_path: &Path) -> Result<bool, BarqBeamError> {
    let ts_file = File::open(ts_path)?;
    let mut reader = BufReader::with_capacity(512 * 1024, ts_file);

    // Sync to first 0x47
    let mut sync_buf = [0u8; TS_PACKET_LEN];
    loop {
        let mut b = [0u8; 1];
        if reader.read(&mut b)? == 0 {
            return Ok(false);
        }
        if b[0] == 0x47 {
            sync_buf[0] = 0x47;
            if reader.read_exact(&mut sync_buf[1..]).is_err() {
                return Ok(false);
            }
            break;
        }
    }

    let pack_path = mp4_path.with_extension("barqbeam_tspack.tmp");
    let pack_file = File::create(&pack_path)?;
    let mut pack_writer = BufWriter::with_capacity(512 * 1024, pack_file);
    let mut pack_offset = 0u64;

    let mut pmt_pid: Option<u16> = None;
    let mut video_pid: Option<(u16, ElementaryKind)> = None;
    let mut audio_pid: Option<(u16, ElementaryKind)> = None;
    let mut pes_buffers: HashMap<u16, Vec<u8>> = HashMap::new();

    let mut h264_sps: Option<Vec<u8>> = None;
    let mut h264_pps: Option<Vec<u8>> = None;
    let mut h265_vps: Option<Vec<u8>> = None;
    let mut h265_sps: Option<Vec<u8>> = None;
    let mut h265_pps: Option<Vec<u8>> = None;
    let mut video_dims: (u32, u32) = (1920, 1080);

    let mut video_frames: Vec<PendingVideoFrame> = Vec::new();
    let mut audio_samples: Vec<SampleRef> = Vec::new();
    let mut adts_acc: Vec<u8> = Vec::new();
    let mut aac_sr: u32 = 48000;
    let mut aac_channels: u16 = 2;
    let mut aac_asc: Option<[u8; 2]> = None;

    let flush_pes = |pid: u16,
                     pes: &[u8],
                     video_pid: Option<(u16, ElementaryKind)>,
                     audio_pid: Option<(u16, ElementaryKind)>,
                     pack_writer: &mut BufWriter<File>,
                     pack_offset: &mut u64,
                     h264_sps: &mut Option<Vec<u8>>,
                     h264_pps: &mut Option<Vec<u8>>,
                     h265_vps: &mut Option<Vec<u8>>,
                     h265_sps: &mut Option<Vec<u8>>,
                     h265_pps: &mut Option<Vec<u8>>,
                     video_dims: &mut (u32, u32),
                     video_frames: &mut Vec<PendingVideoFrame>,
                     adts_acc: &mut Vec<u8>,
                     audio_samples: &mut Vec<SampleRef>,
                     aac_sr: &mut u32,
                     aac_channels: &mut u16,
                     aac_asc: &mut Option<[u8; 2]>|
     -> Result<(), BarqBeamError> {
        if pes.len() < 9 || pes[0] != 0 || pes[1] != 0 || pes[2] != 1 {
            return Ok(());
        }
        let flags2 = pes[7];
        let hdr_len = pes[8] as usize;
        let payload_start = 9 + hdr_len;
        if payload_start >= pes.len() {
            return Ok(());
        }

        let mut pts = 0u64;
        let mut dts = 0u64;
        let mut has_explicit_dts = false;
        if (flags2 & 0x80) != 0 && pes.len() >= 14 {
            pts = parse_ts_timestamp_90khz(&pes[9..14]);
            dts = pts;
            if (flags2 & 0x40) != 0 && pes.len() >= 19 {
                dts = parse_ts_timestamp_90khz(&pes[14..19]);
                has_explicit_dts = true;
            }
        }

        let payload = &pes[payload_start..];

        if let Some((vpid, vkind)) = video_pid {
            if pid == vpid {
                let frame_start = *pack_offset;
                let mut frame_size = 0u32;
                let mut is_sync = false;

                for nal in split_annexb_nals(payload) {
                    if nal.is_empty() {
                        continue;
                    }
                    match vkind {
                        ElementaryKind::H264 => {
                            let nt = nal[0] & 0x1F;
                            if matches!(nt, 9 | 10 | 11 | 12) {
                                continue;
                            }
                            if nt == 7 {
                                if h264_sps.is_none() {
                                    if let Some((w, h)) = parse_h264_sps_dimensions(nal) {
                                        *video_dims = (w, h);
                                    }
                                    *h264_sps = Some(nal.to_vec());
                                }
                                continue;
                            }
                            if nt == 8 {
                                if h264_pps.is_none() {
                                    *h264_pps = Some(nal.to_vec());
                                }
                                continue;
                            }
                            if nt == 5 {
                                is_sync = true;
                            }
                        }
                        ElementaryKind::H265 => {
                            let nt = (nal[0] >> 1) & 0x3F;
                            if matches!(nt, 35 | 38) {
                                continue;
                            }
                            if nt == 32 {
                                if h265_vps.is_none() {
                                    *h265_vps = Some(nal.to_vec());
                                }
                                continue;
                            }
                            if nt == 33 {
                                if h265_sps.is_none() {
                                    *h265_sps = Some(nal.to_vec());
                                }
                                continue;
                            }
                            if nt == 34 {
                                if h265_pps.is_none() {
                                    *h265_pps = Some(nal.to_vec());
                                }
                                continue;
                            }
                            if (16..=21).contains(&nt) {
                                is_sync = true;
                            }
                        }
                        _ => {}
                    }
                    let nlen = nal.len() as u32;
                    pack_writer.write_all(&nlen.to_be_bytes())?;
                    pack_writer.write_all(nal)?;
                    frame_size += 4 + nlen;
                    *pack_offset += 4 + nlen as u64;
                }

                if frame_size > 0 {
                    video_frames.push(PendingVideoFrame {
                        pts,
                        dts,
                        has_explicit_dts,
                        offset: frame_start,
                        size: frame_size,
                        is_sync,
                    });
                }
                return Ok(());
            }
        }

        if let Some((apid, akind)) = audio_pid {
            if pid == apid {
                match akind {
                    ElementaryKind::AacAdts => {
                        adts_acc.extend_from_slice(payload);
                        let mut pos = 0usize;
                        while pos + 7 <= adts_acc.len() {
                            if adts_acc[pos] != 0xFF || (adts_acc[pos + 1] & 0xF0) != 0xF0 {
                                pos += 1;
                                continue;
                            }
                            let protection_absent = (adts_acc[pos + 1] & 0x01) != 0;
                            let hdr_sz = if protection_absent { 7 } else { 9 };
                            let frame_len = (((adts_acc[pos + 3] & 0x03) as usize) << 11)
                                | ((adts_acc[pos + 4] as usize) << 3)
                                | ((adts_acc[pos + 5] >> 5) as usize);
                            if frame_len < hdr_sz {
                                pos += 1;
                                continue;
                            }
                            if pos + frame_len > adts_acc.len() {
                                break;
                            }

                            if aac_asc.is_none() {
                                let profile = ((adts_acc[pos + 2] >> 6) & 0x03) + 1;
                                let freq_idx = ((adts_acc[pos + 2] >> 2) & 0x0F) as usize;
                                let chan_cfg = ((adts_acc[pos + 2] & 0x01) << 2)
                                    | ((adts_acc[pos + 3] >> 6) & 0x03);
                                *aac_sr = *AAC_SAMPLE_RATES.get(freq_idx).unwrap_or(&48000);
                                *aac_channels = (chan_cfg as u16).max(1);
                                let b0 = (profile << 3) | ((freq_idx as u8) >> 1);
                                let b1 = (((freq_idx as u8) & 1) << 7) | (chan_cfg << 3);
                                *aac_asc = Some([b0, b1]);
                            }

                            let raw = &adts_acc[pos + hdr_sz..pos + frame_len];
                            let off = *pack_offset;
                            pack_writer.write_all(raw)?;
                            *pack_offset += raw.len() as u64;
                            audio_samples.push(SampleRef {
                                source_idx: 0,
                                offset: off,
                                size: raw.len() as u32,
                                duration: 1024,
                                cts_offset: 0,
                                is_sync: true,
                            });
                            pos += frame_len;
                        }
                        if pos > 0 {
                            adts_acc.drain(0..pos);
                        }
                    }
                    ElementaryKind::Mp3 => {
                        let off = *pack_offset;
                        pack_writer.write_all(payload)?;
                        *pack_offset += payload.len() as u64;
                        audio_samples.push(SampleRef {
                            source_idx: 0,
                            offset: off,
                            size: payload.len() as u32,
                            duration: 1152,
                            cts_offset: 0,
                            is_sync: true,
                        });
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    };

    // Process TS packet loop
    let mut first_pkt = true;
    loop {
        if first_pkt {
            first_pkt = false;
        } else {
            match reader.read_exact(&mut sync_buf) {
                Ok(_) => {
                    if sync_buf[0] != 0x47 {
                        break;
                    }
                }
                Err(_) => break,
            }
        }

        let pusi = (sync_buf[1] & 0x40) != 0;
        let pid = (((sync_buf[1] & 0x1F) as u16) << 8) | (sync_buf[2] as u16);
        let afc = (sync_buf[3] >> 4) & 0x03;

        if afc == 0 || afc == 2 {
            continue; // no payload
        }

        let mut offset = 4usize;
        if afc == 3 {
            let af_len = sync_buf[4] as usize;
            offset = 5 + af_len;
        }
        if offset >= TS_PACKET_LEN {
            continue;
        }
        let payload = &sync_buf[offset..];

        // PAT (PID 0)
        if pid == 0 && pusi && payload.len() >= 14 {
            let ptr = payload[0] as usize;
            let sec = 1 + ptr;
            if sec + 12 <= payload.len() && payload[sec] == 0x00 {
                let sec_len = (((payload[sec + 1] & 0x0F) as usize) << 8) | (payload[sec + 2] as usize);
                let prog_start = sec + 8;
                let prog_end = (sec + 3 + sec_len).saturating_sub(4).min(payload.len());
                let mut p = prog_start;
                while p + 4 <= prog_end {
                    let prog_num = u16::from_be_bytes([payload[p], payload[p + 1]]);
                    let mapped_pid = (((payload[p + 2] & 0x1F) as u16) << 8) | (payload[p + 3] as u16);
                    if prog_num != 0 && pmt_pid.is_none() {
                        pmt_pid = Some(mapped_pid);
                    }
                    p += 4;
                }
            }
            continue;
        }

        // PMT
        if Some(pid) == pmt_pid && pusi && payload.len() >= 16 {
            let ptr = payload[0] as usize;
            let sec = 1 + ptr;
            if sec + 12 <= payload.len() && payload[sec] == 0x02 {
                let sec_len = (((payload[sec + 1] & 0x0F) as usize) << 8) | (payload[sec + 2] as usize);
                let prog_info_len = (((payload[sec + 10] & 0x0F) as usize) << 8) | (payload[sec + 11] as usize);
                let es_start = sec + 12 + prog_info_len;
                let es_end = (sec + 3 + sec_len).saturating_sub(4).min(payload.len());
                let mut p = es_start;
                while p + 5 <= es_end {
                    let stype = payload[p];
                    let epid = (((payload[p + 1] & 0x1F) as u16) << 8) | (payload[p + 2] as u16);
                    let es_info_len = (((payload[p + 3] & 0x0F) as usize) << 8) | (payload[p + 4] as usize);
                    match stype {
                        STREAM_TYPE_H264 if video_pid.is_none() => {
                            video_pid = Some((epid, ElementaryKind::H264));
                        }
                        STREAM_TYPE_H265 if video_pid.is_none() => {
                            video_pid = Some((epid, ElementaryKind::H265));
                        }
                        STREAM_TYPE_AAC_ADTS | STREAM_TYPE_AAC_LATM if audio_pid.is_none() => {
                            audio_pid = Some((epid, ElementaryKind::AacAdts));
                        }
                        STREAM_TYPE_MP3_1 | STREAM_TYPE_MP3_2 if audio_pid.is_none() => {
                            audio_pid = Some((epid, ElementaryKind::Mp3));
                        }
                        _ => {}
                    }
                    p += 5 + es_info_len;
                }
            }
            continue;
        }

        // Elementary PES packets
        let is_target = video_pid.map(|v| v.0 == pid).unwrap_or(false)
            || audio_pid.map(|a| a.0 == pid).unwrap_or(false);
        if is_target {
            if pusi {
                if let Some(prev) = pes_buffers.remove(&pid) {
                    flush_pes(
                        pid,
                        &prev,
                        video_pid,
                        audio_pid,
                        &mut pack_writer,
                        &mut pack_offset,
                        &mut h264_sps,
                        &mut h264_pps,
                        &mut h265_vps,
                        &mut h265_sps,
                        &mut h265_pps,
                        &mut video_dims,
                        &mut video_frames,
                        &mut adts_acc,
                        &mut audio_samples,
                        &mut aac_sr,
                        &mut aac_channels,
                        &mut aac_asc,
                    )?;
                }
                pes_buffers.insert(pid, payload.to_vec());
            } else if let Some(buf) = pes_buffers.get_mut(&pid) {
                buf.extend_from_slice(payload);
            }
        }
    }

    // Flush trailing buffered PES at EOF
    let remaining_pids: Vec<(u16, Vec<u8>)> = pes_buffers.drain().collect();
    for (pid, prev) in remaining_pids {
        flush_pes(
            pid,
            &prev,
            video_pid,
            audio_pid,
            &mut pack_writer,
            &mut pack_offset,
            &mut h264_sps,
            &mut h264_pps,
            &mut h265_vps,
            &mut h265_sps,
            &mut h265_pps,
            &mut video_dims,
            &mut video_frames,
            &mut adts_acc,
            &mut audio_samples,
            &mut aac_sr,
            &mut aac_channels,
            &mut aac_asc,
        )?;
    }

    pack_writer.flush()?;
    drop(pack_writer);

    let mut tracks: Vec<MuxTrack> = Vec::new();

    // Assemble Video Track
    if let Some((_, vkind)) = video_pid {
        if !video_frames.is_empty() {
            let stsd_opt = match vkind {
                ElementaryKind::H264 => h264_sps.as_ref().zip(h264_pps.as_ref()).map(|(s, p)| {
                    build_avc1_stsd_payload(s, p, video_dims.0 as u16, video_dims.1 as u16)
                }),
                ElementaryKind::H265 => h265_sps.as_ref().zip(h265_pps.as_ref()).map(|(s, p)| {
                    build_hvc1_stsd_payload(
                        h265_vps.as_deref().unwrap_or(&[]),
                        s,
                        p,
                        video_dims.0 as u16,
                        video_dims.1 as u16,
                    )
                }),
                _ => None,
            };

            if let Some(stsd_payload) = stsd_opt {
                let mut v_samples = Vec::with_capacity(video_frames.len());
                let any_explicit_dts = video_frames.iter().any(|f| f.has_explicit_dts);
                let fallback_dur = {
                    let mut deltas: Vec<u64> = video_frames
                        .windows(2)
                        .filter_map(|w| {
                            let d = w[1].dts.wrapping_sub(w[0].dts);
                            if (100..=30000).contains(&d) {
                                Some(d)
                            } else {
                                None
                            }
                        })
                        .collect();
                    deltas.sort_unstable();
                    deltas.get(deltas.len() / 2).copied().unwrap_or(3000) as u32
                };

                // Handle B-frames where encoders omitted explicit DTS cleanly.
                let mut sorted_pts: Vec<u64> = video_frames.iter().map(|f| f.pts).collect();
                sorted_pts.sort_unstable();

                for (i, f) in video_frames.iter().enumerate() {
                    let dur = if any_explicit_dts {
                        if let Some(next) = video_frames.get(i + 1) {
                            let d = next.dts.wrapping_sub(f.dts);
                            if (100..=30000).contains(&d) {
                                d as u32
                            } else {
                                fallback_dur
                            }
                        } else {
                            fallback_dur
                        }
                    } else if let Some(next) = sorted_pts.get(i + 1) {
                        let d = next.wrapping_sub(sorted_pts[i]);
                        if (100..=30000).contains(&d) {
                            d as u32
                        } else {
                            fallback_dur
                        }
                    } else {
                        fallback_dur
                    };

                    let eff_dts = if any_explicit_dts { f.dts } else { sorted_pts[i] };
                    let cts = (f.pts as i64 - eff_dts as i64).clamp(-90000, 90000) as i32;
                    v_samples.push(SampleRef {
                        source_idx: 0,
                        offset: f.offset,
                        size: f.size,
                        duration: dur,
                        cts_offset: cts,
                        is_sync: f.is_sync,
                    });
                }

                tracks.push(MuxTrack {
                    kind: TrackKind::Video,
                    timescale: 90000,
                    width: video_dims.0,
                    height: video_dims.1,
                    language: None,
                    stsd_payload,
                    samples: v_samples,
                });
            }
        }
    }

    // Assemble Audio Track
    if let Some((_, akind)) = audio_pid {
        if !audio_samples.is_empty() {
            let stsd_payload = match akind {
                ElementaryKind::AacAdts => {
                    build_mp4a_stsd_payload(0x40, aac_asc.as_ref(), aac_sr, aac_channels)
                }
                _ => build_mp4a_stsd_payload(0x6B, None, 48000, 2),
            };
            tracks.push(MuxTrack {
                kind: TrackKind::Audio,
                timescale: aac_sr.max(8000),
                width: 0,
                height: 0,
                language: None,
                stsd_payload,
                samples: audio_samples,
            });
        }
    }

    if tracks.is_empty() {
        let _ = std::fs::remove_file(&pack_path);
        return Ok(false);
    }

    let write_res = write_muxed_mp4(&[&pack_path], &tracks, mp4_path);
    let _ = std::fs::remove_file(&pack_path);
    write_res?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::muxer::mp4_muxer::extract_mp4_tracks;

    fn make_ts_packet(pid: u16, pusi: bool, cc: u8, payload: &[u8]) -> [u8; 188] {
        let mut pkt = [0xFFu8; 188];
        pkt[0] = 0x47;
        pkt[1] = (if pusi { 0x40 } else { 0x00 }) | ((pid >> 8) as u8 & 0x1F);
        pkt[2] = (pid & 0xFF) as u8;
        pkt[3] = 0x10 | (cc & 0x0F); // payload only
        let copy_len = payload.len().min(184);
        pkt[4..4 + copy_len].copy_from_slice(&payload[..copy_len]);
        pkt
    }

    #[test]
    fn test_ts_to_mp4_remux_h264_and_aac() {
        let dir = std::env::temp_dir().join(format!("barqbeam_ts_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ts_path = dir.join("input.ts");
        let mp4_path = dir.join("output.mp4");

        let mut ts_bytes = Vec::new();
        // PAT pointing program 1 -> PMT PID 0x100
        let pat = [0x00, 0x00, 0xB0, 0x0D, 0x00, 0x01, 0xC1, 0x00, 0x00, 0x00, 0x01, 0xE1, 0x00, 0, 0, 0, 0];
        ts_bytes.extend_from_slice(&make_ts_packet(0x0000, true, 0, &pat));

        // PMT: H.264 on PID 0x101 (0x1B), AAC on PID 0x102 (0x0F)
        let pmt = [
            0x00, 0x02, 0xB0, 0x17, 0x00, 0x01, 0xC1, 0x00, 0x00, 0xE1, 0x01, 0xF0, 0x00,
            0x1B, 0xE1, 0x01, 0xF0, 0x00,
            0x0F, 0xE1, 0x02, 0xF0, 0x00,
            0, 0, 0, 0,
        ];
        ts_bytes.extend_from_slice(&make_ts_packet(0x0100, true, 0, &pmt));

        // Video PES #1: SPS + PPS + IDR slice (Annex-B) at PTS=90000
        let sps = [0x67, 0x42, 0xE0, 0x1F, 0xDA, 0x01, 0x40, 0x16, 0xE8, 0x04];
        let pps = [0x68, 0xCE, 0x3C, 0x80];
        let idr = [0x65, 0x88, 0x84, 0x21, 0xAA, 0xBB];
        let mut v_pes1 = vec![0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x80, 0x05, 0x21, 0x00, 0x05, 0xDF, 0x21];
        v_pes1.extend_from_slice(&[0, 0, 0, 1]);
        v_pes1.extend_from_slice(&sps);
        v_pes1.extend_from_slice(&[0, 0, 0, 1]);
        v_pes1.extend_from_slice(&pps);
        v_pes1.extend_from_slice(&[0, 0, 0, 1]);
        v_pes1.extend_from_slice(&idr);
        ts_bytes.extend_from_slice(&make_ts_packet(0x0101, true, 0, &v_pes1));

        // Video PES #2: P slice at PTS=93000
        let p_frame = [0x41, 0x9A, 0x11, 0x22, 0x33];
        let mut v_pes2 = vec![0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x80, 0x05, 0x21, 0x00, 0x05, 0xF6, 0x91];
        v_pes2.extend_from_slice(&[0, 0, 0, 1]);
        v_pes2.extend_from_slice(&p_frame);
        ts_bytes.extend_from_slice(&make_ts_packet(0x0101, true, 1, &v_pes2));

        // Audio PES: valid 7-byte ADTS header + 5 payload bytes (total length 12)
        // AAC-LC (profile=1 -> +1=2), 48kHz (freq_idx=3), 2ch -> len = 12
        let adts_hdr = [0xFF, 0xF1, 0x4C, 0x80, 0x01, 0x9F, 0xFC];
        let mut a_pes = vec![0x00, 0x00, 0x01, 0xC0, 0x00, 0x00, 0x80, 0x80, 0x05, 0x21, 0x00, 0x05, 0xDF, 0x21];
        a_pes.extend_from_slice(&adts_hdr);
        a_pes.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF, 0x01]);
        ts_bytes.extend_from_slice(&make_ts_packet(0x0102, true, 0, &a_pes));

        std::fs::write(&ts_path, &ts_bytes).unwrap();
        let ok = remux_ts_to_mp4(&ts_path, &mp4_path).unwrap();
        assert!(ok);

        let tracks = extract_mp4_tracks(&mp4_path, 0).unwrap();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].kind, TrackKind::Video);
        assert_eq!(tracks[0].samples.len(), 2);
        assert_eq!(tracks[1].kind, TrackKind::Audio);
        assert_eq!(tracks[1].samples.len(), 1);
        assert_eq!(tracks[1].timescale, 48000);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
