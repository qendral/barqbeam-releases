//! DASH (MPD) Protocol Handler
//!
//! Parses MPEG-DASH MPD XML manifests including:
//! - `<SegmentTemplate>` with `$Number$` or `$Time$`
//! - `<SegmentTimeline>` (`<S t="..." d="..." r="..."/>`)
//! - `<SegmentBase>` + ISO BMFF `sidx` byte-range subsegment indexing
//! - `<SegmentList>` and single `<BaseURL>` representations
//! - Automatic pairing of separate video + audio AdaptationSets

use crate::error::BarqBeamError;
use crate::media::{MediaSegmentSpec, ProtocolHandler};
use barqbeam_types::{MediaProtocol, MediaVariant};
use quick_xml::events::Event;
use quick_xml::Reader;
use url::Url;

pub struct DashHandler {
    client: reqwest::Client,
}

impl DashHandler {
    pub fn new(client: reqwest::Client) -> Self {
        Self { client }
    }

    async fn fetch_mpd(
        &self,
        url: &str,
        headers: &[(String, String)],
    ) -> Result<String, BarqBeamError> {
        let mut req = self.client.get(url);
        for (k, v) in headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let resp = req.send().await?;
        if !resp.status().is_success() {
            return Err(BarqBeamError::ServerError {
                status: resp.status().as_u16(),
                message: format!("Failed to fetch MPD: {url}"),
            });
        }
        Ok(resp.text().await?)
    }

    async fn fetch_bytes_range(
        &self,
        url: &str,
        start: u64,
        end: u64,
        headers: &[(String, String)],
    ) -> Result<Vec<u8>, BarqBeamError> {
        let mut req = self
            .client
            .get(url)
            .header(reqwest::header::RANGE, format!("bytes={}-{}", start, end));
        for (k, v) in headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let resp = req.send().await?;
        if !resp.status().is_success() && resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
            return Err(BarqBeamError::ServerError {
                status: resp.status().as_u16(),
                message: format!("Failed to fetch DASH range bytes={}-{} on {}", start, end, url),
            });
        }
        Ok(resp.bytes().await?.to_vec())
    }
}

#[derive(Debug, Default, Clone)]
struct TimelineEntry {
    t: Option<u64>,
    d: u64,
    r: i64,
}

#[derive(Debug, Default, Clone)]
struct Representation {
    id: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    bandwidth: Option<u64>,
    codecs: Option<String>,
    mime_type: Option<String>,
    content_type: Option<String>,
    base_url: Option<String>,
    seg_tpl_media: Option<String>,
    seg_tpl_init: Option<String>,
    seg_tpl_start: u64,
    seg_tpl_timescale: u64,
    seg_tpl_duration: u64,
    seg_timeline: Vec<TimelineEntry>,
    seg_base_index_range: Option<(u64, u64)>,
    seg_base_init_range: Option<(u64, u64)>,
    segment_urls: Vec<String>,
}

#[derive(Debug, Default, Clone)]
struct AdaptationSet {
    mime_type: Option<String>,
    content_type: Option<String>,
    codecs: Option<String>,
    base_url: Option<String>,
    seg_tpl_media: Option<String>,
    seg_tpl_init: Option<String>,
    seg_tpl_start: u64,
    seg_tpl_timescale: u64,
    seg_tpl_duration: u64,
    seg_timeline: Vec<TimelineEntry>,
    seg_base_index_range: Option<(u64, u64)>,
    seg_base_init_range: Option<(u64, u64)>,
    representations: Vec<Representation>,
}

fn parse_byte_range_attr(s: &str) -> Option<(u64, u64)> {
    let (a, b) = s.trim().split_once('-')?;
    let start = a.trim().parse::<u64>().ok()?;
    let end = b.trim().parse::<u64>().ok()?;
    if end >= start {
        Some((start, end))
    } else {
        None
    }
}

fn parse_mpd(xml: &str) -> Result<(Vec<AdaptationSet>, f64, Option<String>), BarqBeamError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut adaptation_sets: Vec<AdaptationSet> = Vec::new();
    let mut current_as: Option<AdaptationSet> = None;
    let mut current_rep: Option<Representation> = None;
    let mut mpd_base_url: Option<String> = None;
    let mut in_base_url = false;
    let mut in_segment_list = false;
    let mut in_segment_timeline = false;
    let mut in_segment_base = false;
    let mut duration_secs: f64 = 0.0;
    let mut buf = Vec::new();

    loop {
        let close_tag = |tag: &str,
                         in_base_url: &mut bool,
                         in_segment_list: &mut bool,
                         in_segment_timeline: &mut bool,
                         in_segment_base: &mut bool,
                         current_rep: &mut Option<Representation>,
                         current_as: &mut Option<AdaptationSet>,
                         adaptation_sets: &mut Vec<AdaptationSet>| {
            match tag {
                "BaseURL" => *in_base_url = false,
                "Representation" => {
                    if let Some(r) = current_rep.take() {
                        if let Some(ref mut a) = current_as {
                            a.representations.push(r);
                        }
                    }
                }
                "AdaptationSet" => {
                    if let Some(a) = current_as.take() {
                        adaptation_sets.push(a);
                    }
                }
                "SegmentList" => *in_segment_list = false,
                "SegmentTimeline" => *in_segment_timeline = false,
                "SegmentBase" => *in_segment_base = false,
                _ => {}
            }
        };

        let event = reader.read_event_into(&mut buf);
        match event {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                let is_empty = matches!(event, Ok(Event::Empty(_)));
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                let short_name = name.rsplit(':').next().unwrap_or(name.as_str()).to_string();

                match short_name.as_str() {
                    "MPD" => {
                        for attr in e.attributes().flatten() {
                            if attr.key.as_ref() == b"mediaPresentationDuration" {
                                let val = String::from_utf8_lossy(&attr.value);
                                duration_secs = parse_iso8601_duration(&val);
                            }
                        }
                    }
                    "AdaptationSet" => {
                        let mut a = AdaptationSet::default();
                        for attr in e.attributes().flatten() {
                            let key = attr.key.as_ref();
                            let val = String::from_utf8_lossy(&attr.value).to_string();
                            match key {
                                b"mimeType" => a.mime_type = Some(val),
                                b"contentType" => a.content_type = Some(val),
                                b"codecs" => a.codecs = Some(val),
                                _ => {}
                            }
                        }
                        current_as = Some(a);
                    }
                    "Representation" => {
                        let mut r = Representation::default();
                        if let Some(ref a) = current_as {
                            r.mime_type = a.mime_type.clone();
                            r.content_type = a.content_type.clone();
                            r.codecs = a.codecs.clone();
                            r.base_url = a.base_url.clone();
                            r.seg_tpl_media = a.seg_tpl_media.clone();
                            r.seg_tpl_init = a.seg_tpl_init.clone();
                            r.seg_tpl_start = a.seg_tpl_start;
                            r.seg_tpl_timescale = a.seg_tpl_timescale;
                            r.seg_tpl_duration = a.seg_tpl_duration;
                            r.seg_timeline = a.seg_timeline.clone();
                            r.seg_base_index_range = a.seg_base_index_range;
                            r.seg_base_init_range = a.seg_base_init_range;
                        }
                        for attr in e.attributes().flatten() {
                            let key = attr.key.as_ref();
                            let val = String::from_utf8_lossy(&attr.value).to_string();
                            match key {
                                b"id" => r.id = Some(val),
                                b"width" => r.width = val.parse().ok(),
                                b"height" => r.height = val.parse().ok(),
                                b"bandwidth" => r.bandwidth = val.parse().ok(),
                                b"codecs" => r.codecs = Some(val),
                                b"mimeType" => r.mime_type = Some(val),
                                _ => {}
                            }
                        }
                        current_rep = Some(r);
                    }
                    "SegmentTemplate" => {
                        for attr in e.attributes().flatten() {
                            let key = attr.key.as_ref();
                            let val = String::from_utf8_lossy(&attr.value).to_string();
                            match key {
                                b"media" => {
                                    if let Some(ref mut r) = current_rep {
                                        r.seg_tpl_media = Some(val.clone());
                                    } else if let Some(ref mut a) = current_as {
                                        a.seg_tpl_media = Some(val);
                                    }
                                }
                                b"initialization" => {
                                    if let Some(ref mut r) = current_rep {
                                        r.seg_tpl_init = Some(val.clone());
                                    } else if let Some(ref mut a) = current_as {
                                        a.seg_tpl_init = Some(val);
                                    }
                                }
                                b"startNumber" => {
                                    let n = val.parse().unwrap_or(1);
                                    if let Some(ref mut r) = current_rep {
                                        r.seg_tpl_start = n;
                                    } else if let Some(ref mut a) = current_as {
                                        a.seg_tpl_start = n;
                                    }
                                }
                                b"timescale" => {
                                    let n = val.parse().unwrap_or(1);
                                    if let Some(ref mut r) = current_rep {
                                        r.seg_tpl_timescale = n;
                                    } else if let Some(ref mut a) = current_as {
                                        a.seg_tpl_timescale = n;
                                    }
                                }
                                b"duration" => {
                                    let n = val.parse().unwrap_or(0);
                                    if let Some(ref mut r) = current_rep {
                                        r.seg_tpl_duration = n;
                                    } else if let Some(ref mut a) = current_as {
                                        a.seg_tpl_duration = n;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    "SegmentTimeline" => {
                        in_segment_timeline = true;
                        if let Some(ref mut r) = current_rep {
                            r.seg_timeline.clear();
                        } else if let Some(ref mut a) = current_as {
                            a.seg_timeline.clear();
                        }
                    }
                    "S" if in_segment_timeline => {
                        let mut entry = TimelineEntry::default();
                        for attr in e.attributes().flatten() {
                            let val = String::from_utf8_lossy(&attr.value);
                            match attr.key.as_ref() {
                                b"t" => entry.t = val.parse().ok(),
                                b"d" => entry.d = val.parse().unwrap_or(0),
                                b"r" => entry.r = val.parse().unwrap_or(0),
                                _ => {}
                            }
                        }
                        if entry.d > 0 {
                            if let Some(ref mut r) = current_rep {
                                r.seg_timeline.push(entry);
                            } else if let Some(ref mut a) = current_as {
                                a.seg_timeline.push(entry);
                            }
                        }
                    }
                    "SegmentBase" => {
                        in_segment_base = true;
                        for attr in e.attributes().flatten() {
                            if attr.key.as_ref() == b"indexRange" {
                                let val = String::from_utf8_lossy(&attr.value);
                                if let Some(range) = parse_byte_range_attr(&val) {
                                    if let Some(ref mut r) = current_rep {
                                        r.seg_base_index_range = Some(range);
                                    } else if let Some(ref mut a) = current_as {
                                        a.seg_base_index_range = Some(range);
                                    }
                                }
                            }
                        }
                    }
                    "Initialization" if in_segment_base => {
                        for attr in e.attributes().flatten() {
                            if attr.key.as_ref() == b"range" {
                                let val = String::from_utf8_lossy(&attr.value);
                                if let Some(range) = parse_byte_range_attr(&val) {
                                    if let Some(ref mut r) = current_rep {
                                        r.seg_base_init_range = Some(range);
                                    } else if let Some(ref mut a) = current_as {
                                        a.seg_base_init_range = Some(range);
                                    }
                                }
                            }
                        }
                    }
                    "BaseURL" => {
                        in_base_url = true;
                    }
                    "SegmentList" => {
                        in_segment_list = true;
                    }
                    "SegmentURL" if in_segment_list => {
                        for attr in e.attributes().flatten() {
                            if attr.key.as_ref() == b"media" {
                                let val = String::from_utf8_lossy(&attr.value).to_string();
                                if let Some(ref mut r) = current_rep {
                                    r.segment_urls.push(val);
                                }
                            }
                        }
                    }
                    _ => {}
                }

                if is_empty {
                    close_tag(
                        short_name.as_str(),
                        &mut in_base_url,
                        &mut in_segment_list,
                        &mut in_segment_timeline,
                        &mut in_segment_base,
                        &mut current_rep,
                        &mut current_as,
                        &mut adaptation_sets,
                    );
                }
            }
            Ok(Event::Text(ref t)) if in_base_url => {
                let text = t.unescape().unwrap_or_default().trim().to_string();
                if !text.is_empty() {
                    if let Some(ref mut r) = current_rep {
                        r.base_url = Some(text);
                    } else if let Some(ref mut a) = current_as {
                        a.base_url = Some(text);
                    } else {
                        mpd_base_url = Some(text);
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                let short_name = name.rsplit(':').next().unwrap_or(name.as_str());
                close_tag(
                    short_name,
                    &mut in_base_url,
                    &mut in_segment_list,
                    &mut in_segment_timeline,
                    &mut in_segment_base,
                    &mut current_rep,
                    &mut current_as,
                    &mut adaptation_sets,
                );
            }
            Err(e) => {
                return Err(BarqBeamError::InvalidOperation(format!(
                    "MPD XML parse error: {e}"
                )));
            }
            _ => {}
        }
        buf.clear();
    }

    Ok((adaptation_sets, duration_secs, mpd_base_url))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SidxEntry {
    pub byte_range: (u64, u64),
    pub start_sec: f64,
    pub duration_sec: f64,
}

/// Parse ISO BMFF `sidx` (Segment Index) box bytes into timed subsegment byte ranges.
pub fn parse_sidx_entries(sidx_bytes: &[u8], first_byte_after_sidx: u64) -> Vec<SidxEntry> {
    if sidx_bytes.len() < 32 || &sidx_bytes[4..8] != b"sidx" {
        return Vec::new();
    }
    let version = sidx_bytes[8];
    let timescale = u32::from_be_bytes([
        sidx_bytes[16],
        sidx_bytes[17],
        sidx_bytes[18],
        sidx_bytes[19],
    ])
    .max(1);
    let mut pos;
    let first_offset = if version == 0 {
        if sidx_bytes.len() < 32 {
            return Vec::new();
        }
        let foff = u32::from_be_bytes([
            sidx_bytes[24],
            sidx_bytes[25],
            sidx_bytes[26],
            sidx_bytes[27],
        ]) as u64;
        pos = 28;
        foff
    } else {
        if sidx_bytes.len() < 40 {
            return Vec::new();
        }
        let foff = u64::from_be_bytes([
            sidx_bytes[28],
            sidx_bytes[29],
            sidx_bytes[30],
            sidx_bytes[31],
            sidx_bytes[32],
            sidx_bytes[33],
            sidx_bytes[34],
            sidx_bytes[35],
        ]);
        pos = 36;
        foff
    };

    if pos + 4 > sidx_bytes.len() {
        return Vec::new();
    }
    let ref_count = u16::from_be_bytes([sidx_bytes[pos + 2], sidx_bytes[pos + 3]]) as usize;
    pos += 4;

    let mut cur_offset = first_byte_after_sidx + first_offset;
    let mut cur_ticks: u64 = 0;
    let mut entries = Vec::with_capacity(ref_count);
    for _ in 0..ref_count {
        if pos + 12 > sidx_bytes.len() {
            break;
        }
        let w0 = u32::from_be_bytes([
            sidx_bytes[pos],
            sidx_bytes[pos + 1],
            sidx_bytes[pos + 2],
            sidx_bytes[pos + 3],
        ]);
        let ref_type = (w0 >> 31) & 1;
        let ref_size = (w0 & 0x7FFF_FFFF) as u64;
        let subseg_dur = u32::from_be_bytes([
            sidx_bytes[pos + 4],
            sidx_bytes[pos + 5],
            sidx_bytes[pos + 6],
            sidx_bytes[pos + 7],
        ]) as u64;
        if ref_type == 0 && ref_size > 0 {
            entries.push(SidxEntry {
                byte_range: (cur_offset, cur_offset + ref_size - 1),
                start_sec: cur_ticks as f64 / timescale as f64,
                duration_sec: subseg_dur as f64 / timescale as f64,
            });
            cur_ticks = cur_ticks.saturating_add(subseg_dur);
        }
        cur_offset += ref_size;
        pos += 12;
    }
    entries
}

fn parse_iso8601_duration(s: &str) -> f64 {
    let s = s.trim().trim_start_matches("PT").trim_start_matches('P');
    let mut secs = 0.0f64;
    let mut num_buf = String::new();
    for ch in s.chars() {
        match ch {
            'H' | 'h' => {
                secs += num_buf.parse::<f64>().unwrap_or(0.0) * 3600.0;
                num_buf.clear();
            }
            'M' | 'm' => {
                secs += num_buf.parse::<f64>().unwrap_or(0.0) * 60.0;
                num_buf.clear();
            }
            'S' | 's' => {
                secs += num_buf.parse::<f64>().unwrap_or(0.0);
                num_buf.clear();
            }
            _ => num_buf.push(ch),
        }
    }
    secs
}

fn resolve_url(base: &str, relative: &str) -> Result<String, BarqBeamError> {
    if relative.starts_with("http://") || relative.starts_with("https://") {
        return Ok(relative.to_string());
    }
    let base_url = Url::parse(base)
        .map_err(|e| BarqBeamError::InvalidOperation(format!("Bad base URL: {e}")))?;
    let resolved = base_url
        .join(relative)
        .map_err(|e| BarqBeamError::InvalidOperation(format!("URL resolution failed: {e}")))?;
    Ok(resolved.to_string())
}

fn expand_template(
    tpl: &str,
    number: u64,
    time: u64,
    rep_id: &str,
    bandwidth: u64,
) -> String {
    tpl.replace("$Number$", &number.to_string())
        .replace("$Time$", &time.to_string())
        .replace("$RepresentationID$", rep_id)
        .replace("$Bandwidth$", &bandwidth.to_string())
        .replace("$$", "$")
}

fn build_label(r: &Representation) -> String {
    if let Some(h) = r.height {
        return format!("{h}p");
    }
    if is_audio_rep(r) {
        if let Some(bw) = r.bandwidth {
            return format!("Audio {}kbps", bw / 1000);
        }
        return "Audio".to_string();
    }
    if let Some(bw) = r.bandwidth {
        return format!("{}kbps", bw / 1000);
    }
    r.id.clone().unwrap_or_else(|| "Unknown".to_string())
}

fn is_audio_rep(r: &Representation) -> bool {
    r.content_type
        .as_deref()
        .map(|c| c.eq_ignore_ascii_case("audio"))
        .unwrap_or(false)
        || r.mime_type
            .as_deref()
            .map(|m| m.starts_with("audio"))
            .unwrap_or(false)
}

fn expand_timeline(entries: &[TimelineEntry], total_duration_secs: f64, timescale: u64) -> Vec<(u64, u64)> {
    let mut times = Vec::new();
    let mut cur_time = 0u64;
    let total_ticks = if total_duration_secs > 0.0 && timescale > 0 {
        (total_duration_secs * timescale as f64).round() as u64
    } else {
        0
    };

    for (idx, e) in entries.iter().enumerate() {
        if let Some(t) = e.t {
            cur_time = t;
        }
        let repeat = if e.r < 0 {
            let next_t = entries
                .get(idx + 1)
                .and_then(|n| n.t)
                .unwrap_or(total_ticks);
            if next_t > cur_time && e.d > 0 {
                ((next_t - cur_time) / e.d).saturating_sub(1)
            } else {
                0
            }
        } else {
            e.r as u64
        };

        for _ in 0..=repeat {
            times.push((cur_time, e.d));
            cur_time = cur_time.saturating_add(e.d);
        }
    }
    times
}

impl DashHandler {
    fn representation_matches(rep: &Representation, variant: &MediaVariant, mpd_base: &str) -> bool {
        if let Some((_, rep_tag)) = variant.url.split_once("#barqbeam_rep=") {
            if rep.id.as_deref() == Some(rep_tag) {
                return true;
            }
        }
        if let Some(ref bu) = rep.base_url {
            if let Ok(resolved) = resolve_url(mpd_base, bu) {
                if resolved == variant.url {
                    return true;
                }
            }
        }
        if variant.audio_only {
            return is_audio_rep(rep)
                && (variant.codecs.is_none() || rep.codecs == variant.codecs)
                && (variant.bandwidth.is_none() || rep.bandwidth == variant.bandwidth);
        }
        rep.height == variant.height
            && rep.bandwidth == variant.bandwidth
            && rep.codecs == variant.codecs
            && !is_audio_rep(rep)
    }

    /// Resolve rich DASH segments (`<SegmentTimeline>`, `<SegmentTemplate>`, `<SegmentBase>`+`sidx`,
    /// `<SegmentList>`, or single `<BaseURL>`).
    pub async fn resolve_rich_segments(
        &self,
        variant: &MediaVariant,
        headers: &[(String, String)],
    ) -> Result<Vec<MediaSegmentSpec>, BarqBeamError> {
        let mpd_url = variant.url.split('#').next().unwrap_or(&variant.url);

        // Direct single-URL BaseURL case
        if !mpd_url.ends_with(".mpd") && !mpd_url.contains(".mpd?") {
            return Ok(vec![MediaSegmentSpec::plain(mpd_url.to_string())]);
        }

        let xml = self.fetch_mpd(mpd_url, headers).await?;
        let (adaptation_sets, duration, mpd_base_rel) = parse_mpd(&xml)?;
        let effective_base = match mpd_base_rel {
            Some(ref rel) => resolve_url(mpd_url, rel)?,
            None => mpd_url.to_string(),
        };

        for a_set in &adaptation_sets {
            for rep in &a_set.representations {
                if !Self::representation_matches(rep, variant, &effective_base) {
                    continue;
                }

                let rep_base = match rep.base_url {
                    Some(ref bu) => resolve_url(&effective_base, bu)?,
                    None => effective_base.clone(),
                };
                let rep_id = rep.id.as_deref().unwrap_or("1");
                let bw = rep.bandwidth.unwrap_or(0);

                // 1. SegmentTemplate (supports both SegmentTimeline and fixed duration)
                if let Some(ref media_tpl) = rep.seg_tpl_media {
                    let timescale = rep.seg_tpl_timescale.max(1);
                    let start = if rep.seg_tpl_start > 0 { rep.seg_tpl_start } else { 1 };

                    let init_url = if let Some(ref init_tpl) = rep.seg_tpl_init {
                        let init = expand_template(init_tpl, 0, 0, rep_id, bw);
                        Some(resolve_url(&rep_base, &init)?)
                    } else {
                        None
                    };

                    let mut specs = Vec::new();
                    if !rep.seg_timeline.is_empty() {
                        let entries = expand_timeline(&rep.seg_timeline, duration, timescale);
                        let t0 = entries.first().map(|&(t, _)| t).unwrap_or(0);
                        for (i, (t, d)) in entries.into_iter().enumerate() {
                            let num = start + i as u64;
                            let seg = expand_template(media_tpl, num, t, rep_id, bw);
                            specs.push(MediaSegmentSpec {
                                url: resolve_url(&rep_base, &seg)?,
                                byte_range: None,
                                init_url: if i == 0 { init_url.clone() } else { None },
                                init_byte_range: None,
                                encryption: None,
                                start_sec: Some(t.saturating_sub(t0) as f64 / timescale as f64),
                                duration_sec: Some(d as f64 / timescale as f64),
                            });
                        }
                    } else if rep.seg_tpl_duration > 0 && duration > 0.0 {
                        let seg_dur_secs = rep.seg_tpl_duration as f64 / timescale as f64;
                        let seg_count = (duration / seg_dur_secs).ceil() as u64;
                        for i in 0..seg_count {
                            let num = start + i;
                            let time = i * rep.seg_tpl_duration;
                            let seg = expand_template(media_tpl, num, time, rep_id, bw);
                            specs.push(MediaSegmentSpec {
                                url: resolve_url(&rep_base, &seg)?,
                                byte_range: None,
                                init_url: if i == 0 { init_url.clone() } else { None },
                                init_byte_range: None,
                                encryption: None,
                                start_sec: Some(i as f64 * seg_dur_secs),
                                duration_sec: Some(seg_dur_secs),
                            });
                        }
                    }

                    if !specs.is_empty() {
                        return Ok(specs);
                    }
                }

                // 2. SegmentBase with `indexRange` (sidx byte-range splitting on single BaseURL)
                if let (Some(idx_range), Some(ref bu)) = (rep.seg_base_index_range, &rep.base_url) {
                    let media_url = resolve_url(&effective_base, bu)?;
                    if let Ok(sidx_bytes) = self
                        .fetch_bytes_range(&media_url, idx_range.0, idx_range.1, headers)
                        .await
                    {
                        let entries = parse_sidx_entries(&sidx_bytes, idx_range.1 + 1);
                        if !entries.is_empty() {
                            let init_range = rep.seg_base_init_range.or_else(|| {
                                if idx_range.0 > 0 {
                                    Some((0, idx_range.0 - 1))
                                } else {
                                    None
                                }
                            });
                            return Ok(entries
                                .into_iter()
                                .enumerate()
                                .map(|(i, e)| MediaSegmentSpec {
                                    url: media_url.clone(),
                                    byte_range: Some(e.byte_range),
                                    init_url: if i == 0 && init_range.is_some() {
                                        Some(media_url.clone())
                                    } else {
                                        None
                                    },
                                    init_byte_range: if i == 0 { init_range } else { None },
                                    encryption: None,
                                    start_sec: Some(e.start_sec),
                                    duration_sec: Some(e.duration_sec),
                                })
                                .collect());
                        }
                    }
                    return Ok(vec![MediaSegmentSpec::plain(media_url)]);
                }

                // 3. Explicit SegmentList
                if !rep.segment_urls.is_empty() {
                    let mut specs = Vec::with_capacity(rep.segment_urls.len());
                    for seg_url in &rep.segment_urls {
                        specs.push(MediaSegmentSpec::plain(resolve_url(&rep_base, seg_url)?));
                    }
                    return Ok(specs);
                }

                // 4. Plain BaseURL
                if let Some(ref bu) = rep.base_url {
                    return Ok(vec![MediaSegmentSpec::plain(resolve_url(&effective_base, bu)?)]);
                }
            }
        }

        Err(BarqBeamError::InvalidOperation(
            "Could not find matching DASH representation".to_string(),
        ))
    }
}

#[async_trait::async_trait]
impl ProtocolHandler for DashHandler {
    fn protocol(&self) -> MediaProtocol {
        MediaProtocol::Dash
    }

    async fn resolve_variants(
        &self,
        url: &str,
        headers: &[(String, String)],
    ) -> Result<Vec<MediaVariant>, BarqBeamError> {
        let xml = self.fetch_mpd(url, headers).await?;
        let (adaptation_sets, _duration, mpd_base_rel) = parse_mpd(&xml)?;
        let effective_base = match mpd_base_rel {
            Some(ref rel) => resolve_url(url, rel)?,
            None => url.to_string(),
        };

        // Pick best audio representation across the MPD to automatically pair with video tracks
        let mut best_audio: Option<(String, Option<String>, u64)> = None;
        for a_set in &adaptation_sets {
            for rep in &a_set.representations {
                if !is_audio_rep(rep) {
                    continue;
                }
                let bw = rep.bandwidth.unwrap_or(0);
                let aud_url = if let Some(ref bu) = rep.base_url {
                    if rep.seg_tpl_media.is_none()
                        && rep.segment_urls.is_empty()
                        && rep.seg_base_index_range.is_none()
                    {
                        resolve_url(&effective_base, bu)?
                    } else if let Some(ref rid) = rep.id {
                        format!("{}#barqbeam_rep={}", url, rid)
                    } else {
                        url.to_string()
                    }
                } else if let Some(ref rid) = rep.id {
                    format!("{}#barqbeam_rep={}", url, rid)
                } else {
                    url.to_string()
                };
                if best_audio.as_ref().map(|b| bw > b.2).unwrap_or(true) {
                    best_audio = Some((aud_url, rep.codecs.clone(), bw));
                }
            }
        }

        let mut variants = Vec::new();
        for a_set in &adaptation_sets {
            for rep in &a_set.representations {
                let is_audio = is_audio_rep(rep);
                let variant_url = if let Some(ref bu) = rep.base_url {
                    if rep.seg_tpl_media.is_none()
                        && rep.segment_urls.is_empty()
                        && rep.seg_base_index_range.is_none()
                    {
                        resolve_url(&effective_base, bu)?
                    } else if let Some(ref rid) = rep.id {
                        format!("{}#barqbeam_rep={}", url, rid)
                    } else {
                        url.to_string()
                    }
                } else if let Some(ref rid) = rep.id {
                    format!("{}#barqbeam_rep={}", url, rid)
                } else {
                    url.to_string()
                };

                let (audio_url, audio_codecs) = if !is_audio {
                    if let Some((ref au, ref ac, _)) = best_audio {
                        // Only attach separate audio_url when it's distinct or manifest has separate audio AdaptationSet
                        (Some(au.clone()), ac.clone())
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                };

                let container = if rep
                    .mime_type
                    .as_deref()
                    .map(|m| m.contains("webm"))
                    .unwrap_or(false)
                {
                    Some("webm".to_string())
                } else {
                    Some("mp4".to_string())
                };

                variants.push(MediaVariant {
                    url: variant_url,
                    label: build_label(rep),
                    width: rep.width,
                    height: rep.height,
                    bandwidth: rep.bandwidth,
                    codecs: rep.codecs.clone(),
                    audio_only: is_audio,
                    estimated_size: None,
                    audio_url,
                    audio_codecs,
                    container,
                });
            }
        }

        variants.sort_by(|a, b| {
            let va = !a.audio_only;
            let vb = !b.audio_only;
            vb.cmp(&va)
                .then_with(|| b.height.unwrap_or(0).cmp(&a.height.unwrap_or(0)))
                .then_with(|| b.bandwidth.unwrap_or(0).cmp(&a.bandwidth.unwrap_or(0)))
        });

        Ok(variants)
    }

    async fn get_segment_urls(
        &self,
        variant: &MediaVariant,
        headers: &[(String, String)],
    ) -> Result<Vec<String>, BarqBeamError> {
        Ok(self
            .resolve_rich_segments(variant, headers)
            .await?
            .into_iter()
            .map(|s| s.url)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_segment_timeline_with_repeats_and_audio_pairing() {
        let xml = r#"<?xml version="1.0"?>
<MPD mediaPresentationDuration="PT6S">
  <Period>
    <AdaptationSet contentType="video" mimeType="video/mp4">
      <SegmentTemplate media="v_$RepresentationID$_$Time$.m4s" initialization="v_$RepresentationID$_init.mp4" timescale="1000">
        <SegmentTimeline>
          <S t="0" d="2000" r="2"/>
        </SegmentTimeline>
      </SegmentTemplate>
      <Representation id="1080p" bandwidth="4000000" width="1920" height="1080" codecs="avc1.640028"/>
    </AdaptationSet>
    <AdaptationSet contentType="audio" mimeType="audio/mp4">
      <SegmentTemplate media="a_$Time$.m4s" initialization="a_init.mp4" timescale="1000">
        <SegmentTimeline>
          <S t="0" d="2000" r="2"/>
        </SegmentTimeline>
      </SegmentTemplate>
      <Representation id="aud" bandwidth="128000" codecs="mp4a.40.2"/>
    </AdaptationSet>
  </Period>
</MPD>"#;
        let (sets, dur, _) = parse_mpd(xml).unwrap();
        assert!((dur - 6.0).abs() < 0.01);
        assert_eq!(sets.len(), 2);
        let timeline = expand_timeline(&sets[0].representations[0].seg_timeline, dur, 1000);
        assert_eq!(timeline, vec![(0, 2000), (2000, 2000), (4000, 2000)]);
        assert_eq!(
            expand_template(
                sets[0].representations[0].seg_tpl_media.as_deref().unwrap(),
                1,
                2000,
                "1080p",
                4000000
            ),
            "v_1080p_2000.m4s"
        );
    }

    #[test]
    fn test_iso8601_duration() {
        assert!((parse_iso8601_duration("PT1H2M3.5S") - 3723.5).abs() < 0.01);
    }

    #[test]
    fn test_parse_sidx_entries_v0() {
        let mut sidx = Vec::new();
        let ref_count: u16 = 2;
        let total_size: u32 = 32 + (ref_count as u32) * 12;
        sidx.extend_from_slice(&total_size.to_be_bytes());
        sidx.extend_from_slice(b"sidx");
        sidx.push(0); // version
        sidx.extend_from_slice(&[0u8; 3]); // flags
        sidx.extend_from_slice(&1u32.to_be_bytes()); // reference_ID
        sidx.extend_from_slice(&1000u32.to_be_bytes()); // timescale = 1000
        sidx.extend_from_slice(&0u32.to_be_bytes()); // earliest_presentation_time
        sidx.extend_from_slice(&16u32.to_be_bytes()); // first_offset = 16
        sidx.extend_from_slice(&0u16.to_be_bytes()); // reserved
        sidx.extend_from_slice(&ref_count.to_be_bytes());

        // Entry 0: 500 bytes, 2000 ticks (2.0s)
        sidx.extend_from_slice(&500u32.to_be_bytes());
        sidx.extend_from_slice(&2000u32.to_be_bytes());
        sidx.extend_from_slice(&0u32.to_be_bytes());
        // Entry 1: 700 bytes, 2500 ticks (2.5s)
        sidx.extend_from_slice(&700u32.to_be_bytes());
        sidx.extend_from_slice(&2500u32.to_be_bytes());
        sidx.extend_from_slice(&0u32.to_be_bytes());

        let entries = parse_sidx_entries(&sidx, 1000);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].byte_range, (1016, 1515));
        assert!((entries[0].start_sec - 0.0).abs() < 1e-6);
        assert!((entries[0].duration_sec - 2.0).abs() < 1e-6);
        assert_eq!(entries[1].byte_range, (1516, 2215));
        assert!((entries[1].start_sec - 2.0).abs() < 1e-6);
        assert!((entries[1].duration_sec - 2.5).abs() < 1e-6);
    }
}
