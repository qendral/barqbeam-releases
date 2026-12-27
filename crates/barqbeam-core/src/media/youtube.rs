//! Pure-Rust YouTube InnerTube Stream Extractor (Zero Python / yt-dlp / FFmpeg).
//!
//! Bypasses Chrome Web Player's SABR (`sabr=1&ump=1`) stream fragmentation by querying
//! YouTube's direct-URL InnerTube endpoints (`ANDROID`, fallback `ANDROID_VR` / `IOS` / `MWEB`),
//! pairs video-only 4K/1440p/1080p/720p/480p/360p streams with compatible AAC/Opus audio tracks,
//! and supplies matching transport headers (`User-Agent`, optional `Cookie` + `SAPISIDHASH`).

use crate::error::BarqBeamError;
use barqbeam_types::{AudioTrackOption, DetectedMedia, MediaProtocol, MediaVariant};
use reqwest::Client;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use url::Url;

pub const ANDROID_CLIENT_UA: &str =
    "com.google.android.youtube/20.10.38 (Linux; U; Android 11) gzip";
const ANDROID_CLIENT_VERSION: &str = "20.10.38";
const VISIONOS_CLIENT_UA: &str =
    "com.google.ios.youtube/20.10.4 (Apple_Vision_Pro; U; CPU visionOS 2_0 like Mac OS X)";
const IOS_CLIENT_UA: &str =
    "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)";

/// Extract the 11-char YouTube video ID from `youtube.com/watch`, `youtu.be/`, `/shorts/`, `/live/`, `/embed/`.
pub fn extract_youtube_video_id(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host == "youtu.be" || host.ends_with(".youtu.be") {
        let seg = parsed.path_segments()?.next()?.trim();
        return if is_valid_vid_id(seg) {
            Some(seg.to_string())
        } else {
            None
        };
    }

    if host == "youtube.com"
        || host.ends_with(".youtube.com")
        || host == "youtube-nocookie.com"
        || host.ends_with(".youtube-nocookie.com")
    {
        for (k, v) in parsed.query_pairs() {
            if k == "v" && is_valid_vid_id(v.trim()) {
                return Some(v.trim().to_string());
            }
        }
        let segs: Vec<&str> = parsed.path_segments()?.collect();
        if segs.len() >= 2 && matches!(segs[0], "shorts" | "live" | "embed" | "v") {
            let id = segs[1].trim();
            if is_valid_vid_id(id) {
                return Some(id.to_string());
            }
        }
    }

    None
}

fn is_valid_vid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 16
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Extract YouTube `list=...` playlist ID if present in URL query string.
pub fn extract_youtube_playlist_id(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !host.contains("youtube.com") && !host.contains("youtu.be") {
        return None;
    }
    parsed
        .query_pairs()
        .find(|(k, _)| k == "list")
        .map(|(_, v)| v.into_owned())
        .filter(|s| !s.is_empty())
}

/// Minimal FIPS 180-4 SHA-1 implementation for YouTube `SAPISIDHASH` cookie auth header.
fn sha1_hex(data: &[u8]) -> String {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDCu32),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    format!(
        "{:08x}{:08x}{:08x}{:08x}{:08x}",
        h[0], h[1], h[2], h[3], h[4]
    )
}

fn build_sapisid_auth_header(cookies: &str) -> Option<String> {
    let mut sapisid: Option<&str> = None;
    for pair in cookies.split(';') {
        if let Some((k, v)) = pair.trim().split_once('=') {
            let key = k.trim();
            if key == "SAPISID" || key == "__Secure-3PAPISID" || key == "__Secure-1PAPISID" {
                let val = v.trim();
                if !val.is_empty() {
                    sapisid = Some(val);
                    break;
                }
            }
        }
    }
    let sid = sapisid?;
    let ts = chrono::Utc::now().timestamp();
    let hash_input = format!("{} {} https://www.youtube.com", ts, sid);
    let digest = sha1_hex(hash_input.as_bytes());
    Some(format!("SAPISIDHASH {}_{}", ts, digest))
}

#[derive(Clone, Debug)]
struct YtRawFormat {
    url: String,
    mime: String,
    codecs: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    bitrate: Option<u64>,
    content_length: Option<u64>,
    quality_label: Option<String>,
    is_muxed: bool,
    is_audio: bool,
    container: String,
    is_drc: bool,
    audio_is_default: bool,
    audio_track_id: Option<String>,
    audio_track_name: Option<String>,
    itag: u64,
    last_modified: Option<u64>,
    xtags: Option<String>,
}

#[derive(Clone, Debug)]
struct SabrContextParams {
    sabr_url: String,
    ustreamer_config: String,
    po_token: Option<String>,
    client_name: i32,
    client_version: String,
    user_agent: String,
    cookies: Option<String>,
    video_id: String,
}

fn parse_codec_from_mime(mime: &str) -> Option<String> {
    let idx = mime.find("codecs=\"")?;
    let rest = &mime[idx + 8..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn extract_raw_formats(json: &Value, allow_url_less: bool) -> Vec<YtRawFormat> {
    let mut out = Vec::new();
    let Some(sd) = json.get("streamingData") else {
        return out;
    };

    for (key, is_muxed) in [("formats", true), ("adaptiveFormats", false)] {
        if let Some(arr) = sd.get(key).and_then(|v| v.as_array()) {
            for item in arr {
                let url_opt = item.get("url").and_then(|v| v.as_str());
                if url_opt.is_none() && !allow_url_less {
                    continue;
                }
                let url_str = url_opt.unwrap_or("");
                if url_str.contains("sabr=1") || url_str.contains("&ump=1") {
                    continue;
                }
                let mime_raw = item
                    .get("mimeType")
                    .and_then(|v| v.as_str())
                    .unwrap_or("video/mp4");
                let mime_base = mime_raw.split(';').next().unwrap_or(mime_raw).trim().to_string();
                let codecs = parse_codec_from_mime(mime_raw);
                let is_audio = mime_base.starts_with("audio/");
                let container = if mime_base.contains("webm") {
                    "webm".to_string()
                } else if is_audio {
                    "m4a".to_string()
                } else {
                    "mp4".to_string()
                };
                let itag = item.get("itag").and_then(|v| v.as_u64()).unwrap_or(0);
                if itag == 0 {
                    continue;
                }
                let is_drc = item.get("isDrc").and_then(|v| v.as_bool()).unwrap_or(false)
                    || url_str.contains("drc=1");
                let audio_track_obj = item.get("audioTrack");
                let audio_is_default = audio_track_obj
                    .and_then(|t| t.get("audioIsDefault"))
                    .and_then(|b| b.as_bool())
                    != Some(false);
                let audio_track_id = audio_track_obj
                    .and_then(|t| t.get("id"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let audio_track_name = audio_track_obj
                    .and_then(|t| t.get("displayName"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let content_length = item
                    .get("contentLength")
                    .and_then(|v| {
                        v.as_str()
                            .and_then(|s| s.parse::<u64>().ok())
                            .or_else(|| v.as_u64())
                    });
                let last_modified = item.get("lastModified").and_then(|v| {
                    v.as_str()
                        .and_then(|s| s.parse::<u64>().ok())
                        .or_else(|| v.as_u64())
                });
                let xtags = item
                    .get("xtags")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());

                out.push(YtRawFormat {
                    url: url_str.to_string(),
                    mime: mime_base,
                    codecs,
                    width: item.get("width").and_then(|v| v.as_u64()).map(|n| n as u32),
                    height: item.get("height").and_then(|v| v.as_u64()).map(|n| n as u32),
                    bitrate: item
                        .get("averageBitrate")
                        .or_else(|| item.get("bitrate"))
                        .and_then(|v| v.as_u64()),
                    content_length,
                    quality_label: item
                        .get("qualityLabel")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    is_muxed,
                    is_audio,
                    container,
                    is_drc,
                    audio_is_default,
                    audio_track_id,
                    audio_track_name,
                    itag,
                    last_modified,
                    xtags,
                });
            }
        }
    }
    out
}

fn to_sabr_format_id(f: &YtRawFormat) -> crate::media::sabr::SabrFormatId {
    crate::media::sabr::SabrFormatId {
        itag: f.itag as i32,
        last_modified: f.last_modified,
        xtags: f.xtags.clone(),
    }
}

fn pair_youtube_variants(
    formats: &[YtRawFormat],
    duration: Option<f64>,
    sabr_ctx: Option<&SabrContextParams>,
) -> Vec<MediaVariant> {
    let audios: Vec<&YtRawFormat> = formats.iter().filter(|f| f.is_audio).collect();
    let videos: Vec<&YtRawFormat> = formats.iter().filter(|f| !f.is_audio).collect();

    // Pick crisp non-DRC stereo AAC for MP4, and best Opus for WebM
    let pick_audio = |want_webm: bool| -> Option<&YtRawFormat> {
        let mut pool: Vec<&YtRawFormat> = audios
            .iter()
            .copied()
            .filter(|a| {
                if want_webm {
                    a.mime.contains("webm")
                } else {
                    a.mime.contains("mp4")
                        && !a.codecs.as_deref().unwrap_or("").contains("ec-3")
                        && !a.codecs.as_deref().unwrap_or("").contains("ac-3")
                }
            })
            .collect();
        if pool.is_empty() {
            pool = audios.clone();
        }
        pool.sort_by_key(|a| {
            let prefer_default = if a.audio_is_default { 1u8 } else { 0 };
            let prefer_stereo = if !a.is_drc { 1u8 } else { 0 };
            let prefer_140 = if a.itag == 140 || a.itag == 251 { 1u8 } else { 0 };
            (prefer_default, prefer_stereo, prefer_140, a.bitrate.unwrap_or(0))
        });
        pool.into_iter().last()
    };

    let best_mp4_audio = pick_audio(false);
    let best_webm_audio = pick_audio(true);

    let mut variants: Vec<MediaVariant> = Vec::new();
    let mut seen_labels = HashSet::new();

    for v in videos {
        let is_webm = v.container == "webm";
        let audio = if v.is_muxed {
            None
        } else if is_webm {
            best_webm_audio.or(best_mp4_audio)
        } else {
            best_mp4_audio.or(best_webm_audio)
        };

        let est_v = v.content_length.or_else(|| {
            v.bitrate
                .zip(duration)
                .map(|(br, dur)| ((br as f64 / 8.0) * dur) as u64)
        });
        let est_a = audio
            .and_then(|a| {
                a.content_length.or_else(|| {
                    a.bitrate
                        .zip(duration)
                        .map(|(br, dur)| ((br as f64 / 8.0) * dur) as u64)
                })
            })
            .unwrap_or(0);
        let combined_size = est_v.map(|vs| vs.saturating_add(est_a));

        let q = v
            .quality_label
            .clone()
            .or_else(|| v.height.map(|h| format!("{}p", h)))
            .unwrap_or_else(|| "Video".to_string());
        let short_codec = v
            .codecs
            .as_deref()
            .and_then(|c| c.split('.').next())
            .unwrap_or("")
            .to_ascii_uppercase();
        let label = if short_codec.is_empty() {
            format!("{} {}", q, v.container.to_ascii_uppercase())
        } else {
            format!("{} {} ({})", q, v.container.to_ascii_uppercase(), short_codec)
        };

        if !seen_labels.insert(format!("{}-{}", label, v.itag)) {
            continue;
        }

        let (variant_url, variant_audio_url) = if let Some(sc) = sabr_ctx {
            let sabr_req = crate::media::sabr::SabrStreamRequest {
                sabr_url: sc.sabr_url.clone(),
                ustreamer_config: sc.ustreamer_config.clone(),
                po_token: sc.po_token.clone(),
                client_name: sc.client_name,
                client_version: sc.client_version.clone(),
                user_agent: sc.user_agent.clone(),
                cookies: sc.cookies.clone(),
                video: Some(to_sabr_format_id(v)),
                audio: audio.map(to_sabr_format_id),
                estimated_size: combined_size,
                video_id: Some(sc.video_id.clone()),
            };
            (crate::media::sabr::encode_sabr_url(&sabr_req), None)
        } else {
            if v.url.is_empty() {
                continue;
            }
            (v.url.clone(), audio.map(|a| a.url.clone()))
        };

        variants.push(MediaVariant {
            url: variant_url,
            label,
            width: v.width,
            height: v.height,
            bandwidth: Some(v.bitrate.unwrap_or(0) + audio.and_then(|a| a.bitrate).unwrap_or(0)),
            codecs: v.codecs.clone(),
            audio_only: false,
            estimated_size: combined_size,
            audio_url: variant_audio_url,
            audio_codecs: audio.and_then(|a| a.codecs.clone()),
            container: Some(v.container.clone()),
        });
    }

    let extract_quality_bucket = |label: &str, height: Option<u32>| -> (u32, String) {
        let digits: String = label.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty()
            && label[digits.len()..]
                .chars()
                .next()
                .map(|c| c == 'p' || c == 'P')
                .unwrap_or(false)
        {
            if let Ok(num) = digits.parse::<u32>() {
                return (num, format!("{}p", num));
            }
        }
        let h = height.unwrap_or(0);
        (h, format!("{}p", h))
    };

    // Best video first: highest quality bucket, MP4 preferred at equal resolution for universal compatibility,
    // H.264/avc1 ahead of AV1 at same quality bucket unless higher bitrate
    variants.sort_by(|a, b| {
        let (a_num, _) = extract_quality_bucket(&a.label, a.height);
        let (b_num, _) = extract_quality_bucket(&b.label, b.height);
        let h_cmp = b_num.cmp(&a_num);
        if h_cmp != std::cmp::Ordering::Equal {
            return h_cmp;
        }
        let a_mp4 = a.container.as_deref() == Some("mp4");
        let b_mp4 = b.container.as_deref() == Some("mp4");
        if a_mp4 != b_mp4 {
            return b_mp4.cmp(&a_mp4);
        }
        let a_avc = a.codecs.as_deref().unwrap_or("").starts_with("avc1");
        let b_avc = b.codecs.as_deref().unwrap_or("").starts_with("avc1");
        if a_avc != b_avc {
            return b_avc.cmp(&a_avc);
        }
        b.bandwidth.unwrap_or(0).cmp(&a.bandwidth.unwrap_or(0))
    });

    // Deduplicate identical quality-bucket + container rows to keep picker crisp (keep best codec per bucket/container)
    let mut compact: Vec<MediaVariant> = Vec::with_capacity(variants.len() + 2);
    let mut kept_res = HashSet::new();
    for v in variants {
        let (_, bucket) = extract_quality_bucket(&v.label, v.height);
        let key = (bucket, v.container.clone().unwrap_or_default());
        if kept_res.insert(key) {
            compact.push(v);
        }
    }

    if let Some(a) = best_mp4_audio {
        let a_url = if let Some(sc) = sabr_ctx {
            crate::media::sabr::encode_sabr_url(&crate::media::sabr::SabrStreamRequest {
                sabr_url: sc.sabr_url.clone(),
                ustreamer_config: sc.ustreamer_config.clone(),
                po_token: sc.po_token.clone(),
                client_name: sc.client_name,
                client_version: sc.client_version.clone(),
                user_agent: sc.user_agent.clone(),
                cookies: sc.cookies.clone(),
                video: None,
                audio: Some(to_sabr_format_id(a)),
                estimated_size: a.content_length,
                video_id: Some(sc.video_id.clone()),
            })
        } else {
            a.url.clone()
        };
        if !a_url.is_empty() {
            compact.push(MediaVariant {
                url: a_url,
                label: format!(
                    "Audio M4A ({} kbps)",
                    a.bitrate.map(|b| b / 1000).unwrap_or(128)
                ),
                width: None,
                height: None,
                bandwidth: a.bitrate,
                codecs: a.codecs.clone(),
                audio_only: true,
                estimated_size: a.content_length,
                audio_url: None,
                audio_codecs: None,
                container: Some("m4a".to_string()),
            });
        }
    }
    if let Some(a) = best_webm_audio {
        let a_url = if let Some(sc) = sabr_ctx {
            crate::media::sabr::encode_sabr_url(&crate::media::sabr::SabrStreamRequest {
                sabr_url: sc.sabr_url.clone(),
                ustreamer_config: sc.ustreamer_config.clone(),
                po_token: sc.po_token.clone(),
                client_name: sc.client_name,
                client_version: sc.client_version.clone(),
                user_agent: sc.user_agent.clone(),
                cookies: sc.cookies.clone(),
                video: None,
                audio: Some(to_sabr_format_id(a)),
                estimated_size: a.content_length,
                video_id: Some(sc.video_id.clone()),
            })
        } else {
            a.url.clone()
        };
        if !a_url.is_empty() {
            compact.push(MediaVariant {
                url: a_url,
                label: format!(
                    "Audio Opus WebM ({} kbps)",
                    a.bitrate.map(|b| b / 1000).unwrap_or(128)
                ),
                width: None,
                height: None,
                bandwidth: a.bitrate,
                codecs: a.codecs.clone(),
                audio_only: true,
                estimated_size: a.content_length,
                audio_url: None,
                audio_codecs: None,
                container: Some("webm".to_string()),
            });
        }
    }

    compact
}

/// The VISIONOS `0.1` profile only exposes the original audio. VISIONOS `1.02` exposes every
/// dubbed language track with the same direct-URL (HTTP 206) behaviour and the same User-Agent,
/// so we harvest the dub list from it when the primary profile returned a single track.
async fn harvest_dubbed_audio_tracks(
    client: &Client,
    video_id: &str,
    visitor_data: Option<&str>,
    duration: Option<f64>,
) -> Vec<AudioTrackOption> {
    let mut client_json = serde_json::json!({
        "clientName": "VISIONOS",
        "clientVersion": "1.02",
        "osName": "visionOS",
        "osVersion": "1.2.21O589",
        "hl": "en",
        "gl": "US",
    });
    if let Some(v) = visitor_data {
        client_json["visitorData"] = serde_json::json!(v);
    }
    let body = serde_json::json!({
        "context": { "client": client_json },
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    });
    let mut req = client
        .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
        .header("Content-Type", "application/json")
        .header("User-Agent", VISIONOS_CLIENT_UA)
        .header("X-YouTube-Client-Name", "101")
        .header("X-YouTube-Client-Version", "1.02");
    if let Some(v) = visitor_data {
        req = req.header("X-Goog-Visitor-Id", v);
    }
    let Ok(resp) = req.json(&body).send().await else {
        return Vec::new();
    };
    let Ok(json) = resp.json::<Value>().await else {
        return Vec::new();
    };
    if json.pointer("/playabilityStatus/status").and_then(|v| v.as_str()) != Some("OK") {
        return Vec::new();
    }
    let formats = extract_raw_formats(&json, false);
    collect_youtube_audio_tracks(&formats, duration, None)
}

fn collect_youtube_audio_tracks(
    formats: &[YtRawFormat],
    duration: Option<f64>,
    sabr_ctx: Option<&SabrContextParams>,
) -> Vec<AudioTrackOption> {
    let mut groups: HashMap<String, Vec<&YtRawFormat>> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for f in formats.iter().filter(|f| f.is_audio) {
        let key = f
            .audio_track_id
            .clone()
            .unwrap_or_else(|| {
                if f.audio_is_default {
                    "default".to_string()
                } else {
                    format!("alt-{}", f.itag)
                }
            });
        if !groups.contains_key(&key) {
            order.push(key.clone());
        }
        groups.entry(key).or_default().push(f);
    }
    if groups.len() < 2 {
        return Vec::new();
    }

    fn pick_fmt<'a>(pool: &[&'a YtRawFormat], want_webm: bool) -> Option<&'a YtRawFormat> {
        let mut cands: Vec<&'a YtRawFormat> = pool
            .iter()
            .copied()
            .filter(|a| {
                if want_webm {
                    a.mime.contains("webm")
                } else {
                    a.mime.contains("mp4")
                        && !a.codecs.as_deref().unwrap_or("").contains("ec-3")
                        && !a.codecs.as_deref().unwrap_or("").contains("ac-3")
                }
            })
            .collect();
        if cands.is_empty() {
            return None;
        }
        cands.sort_by_key(|a| {
            let prefer_stereo = if !a.is_drc { 1u8 } else { 0 };
            let prefer_base = if a.itag == 140 || a.itag == 251 { 1u8 } else { 0 };
            (prefer_stereo, prefer_base, a.bitrate.unwrap_or(0))
        });
        cands.into_iter().last()
    }

    let to_track_url = |f: &YtRawFormat| -> Option<String> {
        if let Some(sc) = sabr_ctx {
            Some(crate::media::sabr::encode_sabr_url(
                &crate::media::sabr::SabrStreamRequest {
                    sabr_url: sc.sabr_url.clone(),
                    ustreamer_config: sc.ustreamer_config.clone(),
                    po_token: sc.po_token.clone(),
                    client_name: sc.client_name,
                    client_version: sc.client_version.clone(),
                    user_agent: sc.user_agent.clone(),
                    cookies: sc.cookies.clone(),
                    video: None,
                    audio: Some(to_sabr_format_id(f)),
                    estimated_size: f.content_length,
                    video_id: Some(sc.video_id.clone()),
                },
            ))
        } else if f.url.is_empty() {
            None
        } else {
            Some(f.url.clone())
        }
    };

    let mut out = Vec::new();
    for id in order {
        let Some(pool) = groups.get(&id) else {
            continue;
        };
        let mp4 = pick_fmt(pool, false);
        let webm = pick_fmt(pool, true);
        let Some(best) = mp4.or(webm) else {
            continue;
        };
        let is_default = pool.iter().any(|a| a.audio_is_default);
        let raw_name = pool.iter().find_map(|a| a.audio_track_name.clone());
        let lang = (id != "default").then(|| id.split('.').next().unwrap_or("").to_string()).filter(|s| !s.is_empty());
        let label = raw_name.unwrap_or_else(|| {
            if is_default {
                "Original (Default)".to_string()
            } else {
                format!("Audio ({})", id)
            }
        });
        let est = best.content_length.or_else(|| {
            best.bitrate
                .zip(duration)
                .map(|(br, dur)| ((br as f64 / 8.0) * dur) as u64)
        });
        out.push(AudioTrackOption {
            id,
            label,
            language: lang,
            is_default,
            mp4_url: mp4.and_then(to_track_url),
            webm_url: webm.and_then(to_track_url),
            bitrate: best.bitrate,
            estimated_size: est,
        });
    }
    out.sort_by_key(|t| std::cmp::Reverse(t.is_default));
    out
}

struct InnerTubeProfile<'a> {
    name: &'a str,
    client_name: &'a str,
    client_name_num: i32,
    client_version: &'a str,
    client_id_hdr: &'a str,
    ua: &'a str,
    android_sdk: Option<u32>,
    os_name: &'a str,
    os_version: &'a str,
    device_make: Option<&'a str>,
    device_model: Option<&'a str>,
}

const PROFILES: &[InnerTubeProfile<'static>] = &[
    InnerTubeProfile {
        name: "VISIONOS",
        client_name: "VISIONOS",
        client_name_num: 101,
        client_version: "0.1",
        client_id_hdr: "101",
        ua: VISIONOS_CLIENT_UA,
        android_sdk: None,
        os_name: "visionOS",
        os_version: "2.0",
        device_make: None,
        device_model: None,
    },
    InnerTubeProfile {
        name: "VISIONOS_102",
        client_name: "VISIONOS",
        client_name_num: 101,
        client_version: "1.02",
        client_id_hdr: "101",
        ua: VISIONOS_CLIENT_UA,
        android_sdk: None,
        os_name: "visionOS",
        os_version: "1.2.21O589",
        device_make: None,
        device_model: None,
    },
    InnerTubeProfile {
        name: "ANDROID_VR",
        client_name: "ANDROID_VR",
        client_name_num: 28,
        client_version: "1.65.10",
        client_id_hdr: "28",
        ua: "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip",
        android_sdk: Some(32),
        os_name: "Android",
        os_version: "12L",
        device_make: Some("Oculus"),
        device_model: Some("Quest 3"),
    },
    InnerTubeProfile {
        name: "ANDROID",
        client_name: "ANDROID",
        client_name_num: 3,
        client_version: ANDROID_CLIENT_VERSION,
        client_id_hdr: "3",
        ua: ANDROID_CLIENT_UA,
        android_sdk: Some(30),
        os_name: "Android",
        os_version: "11",
        device_make: None,
        device_model: None,
    },
    InnerTubeProfile {
        name: "IOS",
        client_name: "IOS",
        client_name_num: 5,
        client_version: "20.10.4",
        client_id_hdr: "5",
        ua: IOS_CLIENT_UA,
        android_sdk: None,
        os_name: "iPhone",
        os_version: "18.3.2.22D82",
        device_make: Some("Apple"),
        device_model: Some("iPhone16,2"),
    },
];

static VISITOR_DATA_CACHE: OnceLock<Mutex<Option<(String, Instant)>>> = OnceLock::new();

fn clear_visitor_data_cache() {
    if let Some(cache) = VISITOR_DATA_CACHE.get() {
        if let Ok(mut guard) = cache.lock() {
            *guard = None;
        }
    }
}

fn store_visitor_data_cache(vd: &str) {
    let cache = VISITOR_DATA_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((vd.to_string(), Instant::now()));
    }
}

fn get_cached_visitor_data() -> Option<String> {
    let cache = VISITOR_DATA_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((ref vd, ts)) = *guard {
            if ts.elapsed() < Duration::from_secs(1800) {
                return Some(vd.clone());
            }
        }
    }
    None
}

/// Fetch a fresh `visitorData` token via lightweight InnerTube `visitor_id` POST (un-cached until verified).
async fn fetch_fresh_visionos_visitor_data(
    client: &Client,
    send_client_headers: bool,
) -> Option<String> {
    let profile = &PROFILES[0];
    let body = serde_json::json!({
        "context": {
            "client": {
                "clientName": profile.client_name,
                "clientVersion": profile.client_version,
                "osName": profile.os_name,
                "osVersion": profile.os_version,
            }
        }
    });

    let mut req = client
        .post("https://www.youtube.com/youtubei/v1/visitor_id?prettyPrint=false")
        .header("Content-Type", "application/json");
    if send_client_headers {
        req = req
            .header("User-Agent", profile.ua)
            .header("X-YouTube-Client-Name", profile.client_id_hdr)
            .header("X-YouTube-Client-Version", profile.client_version);
    }
    let resp = req.json(&body).send().await.ok()?;
    let json = resp.json::<Value>().await.ok()?;
    json.pointer("/responseContext/visitorData")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

/// Fetch a cached or fresh `visitorData` token via lightweight InnerTube `visitor_id` POST.
async fn fetch_fast_visitor_data(client: &Client) -> Option<String> {
    if let Some(vd) = get_cached_visitor_data() {
        return Some(vd);
    }
    if let Some(vd) = fetch_fresh_visionos_visitor_data(client, false).await {
        return Some(vd);
    }
    fetch_fresh_visionos_visitor_data(client, true).await
}

/// Fetch `visitorData` and `signatureTimestamp` (`STS`) from watch HTML if needed.
async fn fetch_watch_page_tokens(
    client: &Client,
    video_id: &str,
    cookies: Option<&str>,
) -> (Option<String>, Option<u64>) {
    let url = format!("https://www.youtube.com/watch?v={}", video_id);
    let mut req = client.get(&url).header(
        "User-Agent",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36",
    );
    if let Some(c) = cookies {
        req = req.header("Cookie", c);
    }
    let Ok(resp) = req.send().await else {
        return (None, None);
    };
    let Ok(html) = resp.text().await else {
        return (None, None);
    };
    let vd = html.find("\"visitorData\":\"").and_then(|idx| {
        let start = idx + "\"visitorData\":\"".len();
        let end = html[start..].find('"')? + start;
        Some(html[start..end].to_string())
    });
    let sts = html.find("\"STS\":").and_then(|idx| {
        let start = idx + "\"STS\":".len();
        let digits: String = html[start..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        digits.parse::<u64>().ok()
    });
    (vd, sts)
}

/// Resolve a YouTube video URL into paired SABR/direct/HLS `DetectedMedia`.
pub async fn resolve_youtube_video(
    client: &Client,
    video_id: &str,
    page_url: &str,
    cookies: Option<&str>,
    visitor_data: Option<&str>,
) -> Result<DetectedMedia, BarqBeamError> {
    resolve_youtube_video_with_token(client, video_id, page_url, cookies, visitor_data, None).await
}

/// Resolve a YouTube video URL into paired SABR/direct/HLS `DetectedMedia` with optional BotGuard PO Token.
pub async fn resolve_youtube_video_with_token(
    client: &Client,
    video_id: &str,
    page_url: &str,
    cookies: Option<&str>,
    visitor_data: Option<&str>,
    po_token: Option<&str>,
) -> Result<DetectedMedia, BarqBeamError> {
    // Browser WEB visitorData tokens (~48 chars) trigger YouTube bot checks when fed to
    // VISIONOS/mobile InnerTube clients, so only adopt a caller token if it looks non-WEB.
    let caller_vd = visitor_data
        .map(|s| s.trim())
        .filter(|s| s.len() >= 100)
        .map(|s| s.to_string());
    let mut vd = if caller_vd.is_some() {
        caller_vd
    } else {
        fetch_fast_visitor_data(client).await
    };
    let sts = if vd.is_none() {
        let (fallback_vd, fallback_sts) = fetch_watch_page_tokens(client, video_id, cookies).await;
        vd = fallback_vd;
        fallback_sts
    } else {
        None
    };

    let mut last_reason = String::from("No playable direct/SABR/HLS YouTube streams returned");

    // Never send browser web session cookies to mobile/VISIONOS profiles — mismatched cookies
    // or Origin headers trigger YouTube bot checks on non-WEB InnerTube clients.
    let auth_modes: Vec<bool> = vec![false];

    for use_cookies in auth_modes {
        for (p_idx, profile) in PROFILES.iter().enumerate() {
            let max_attempts = if p_idx == 0 { 2 } else { 1 };
            for attempt in 0..max_attempts {
                let effective_vd = if p_idx == 0 && attempt == 1 {
                    clear_visitor_data_cache();
                    let fresh = fetch_fresh_visionos_visitor_data(client, false).await;
                    if fresh.is_some() {
                        vd = fresh.clone();
                    }
                    vd.clone()
                } else {
                    vd.clone()
                };

                let mut client_json = serde_json::json!({
                    "clientName": profile.client_name,
                    "clientVersion": profile.client_version,
                    "osName": profile.os_name,
                    "osVersion": profile.os_version,
                    "hl": "en",
                    "gl": "US",
                });
                if let Some(sdk) = profile.android_sdk {
                    client_json["androidSdkVersion"] = serde_json::json!(sdk);
                }
                if let Some(make) = profile.device_make {
                    client_json["deviceMake"] = serde_json::json!(make);
                }
                if let Some(model) = profile.device_model {
                    client_json["deviceModel"] = serde_json::json!(model);
                }
                if let Some(ref v) = effective_vd {
                    client_json["visitorData"] = serde_json::json!(v);
                }

                let mut body = serde_json::json!({
                    "context": { "client": client_json },
                    "videoId": video_id,
                    "contentCheckOk": true,
                    "racyCheckOk": true,
                });
                if let Some(s) = sts {
                    body["playbackContext"] = serde_json::json!({
                        "contentPlaybackContext": {
                            "signatureTimestamp": s
                        }
                    });
                }

                let mut req = client
                    .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
                    .header("Content-Type", "application/json")
                    .header("User-Agent", profile.ua)
                    .header("X-YouTube-Client-Name", profile.client_id_hdr)
                    .header("X-YouTube-Client-Version", profile.client_version);

                if let Some(ref v) = effective_vd {
                    req = req.header("X-Goog-Visitor-Id", v.as_str());
                }
                if use_cookies {
                    if let Some(c) = cookies {
                        req = req.header("Cookie", c).header("Origin", "https://www.youtube.com");
                        if let Some(auth) = build_sapisid_auth_header(c) {
                            req = req.header("Authorization", auth);
                        }
                    }
                }

                let Ok(resp) = req.json(&body).send().await else {
                    if p_idx == 0 {
                        clear_visitor_data_cache();
                    }
                    continue;
                };
                let Ok(json) = resp.json::<Value>().await else {
                    if p_idx == 0 {
                        clear_visitor_data_cache();
                    }
                    continue;
                };

                let status = json
                    .pointer("/playabilityStatus/status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if status != "OK" {
                    if let Some(reason) = json
                        .pointer("/playabilityStatus/reason")
                        .and_then(|v| v.as_str())
                    {
                        last_reason = format!("{}: {}", profile.name, reason);
                    }
                    if p_idx == 0 {
                        clear_visitor_data_cache();
                    }
                    continue;
                }

                let title = json
                    .pointer("/videoDetails/title")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let duration = json
                    .pointer("/videoDetails/lengthSeconds")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<f64>().ok());
                let thumbnail = json
                    .pointer("/videoDetails/thumbnail/thumbnails")
                    .and_then(|v| v.as_array())
                    .and_then(|arr| arr.last())
                    .and_then(|t| t.get("url"))
                    .and_then(|u| u.as_str())
                    .map(|s| s.to_string());

                let mut hdrs = HashMap::new();
                hdrs.insert("User-Agent".to_string(), profile.ua.to_string());

                // 1. Prefer direct HTTP formats whenever InnerTube provides real URLs
                // (avoids SABR chunking & BotGuard 403 stops on standard downloads).
                let direct_formats = extract_raw_formats(&json, false);
                if !direct_formats.is_empty() {
                    let variants = pair_youtube_variants(&direct_formats, duration, None);
                    if !variants.is_empty() {
                        let mut audio_tracks =
                            collect_youtube_audio_tracks(&direct_formats, duration, None);
                        if audio_tracks.len() < 2 && profile.client_name == "VISIONOS" && profile.client_version != "1.02" {
                            let harvested = harvest_dubbed_audio_tracks(
                                client,
                                video_id,
                                effective_vd.as_deref(),
                                duration,
                            )
                            .await;
                            if harvested.len() > 1 {
                                audio_tracks = harvested;
                            }
                        }
                        if p_idx == 0 {
                            if let Some(ref v) = effective_vd {
                                store_visitor_data_cache(v);
                            }
                        }
                        let master_url = variants[0].url.clone();
                        return Ok(DetectedMedia {
                            id: format!("yt-{}", video_id),
                            page_url: page_url.to_string(),
                            page_title: title.clone(),
                            master_url,
                            protocol: MediaProtocol::Direct,
                            variants,
                            audio_tracks,
                            mime_type: Some("video/mp4".to_string()),
                            filename: title.map(|t| format!("{}.mp4", t)),
                            duration,
                            thumbnail,
                            // Mobile InnerTube direct CDN URLs reject mismatched Chrome cookies / youtube.com Referer
                            cookies: None,
                            referrer: None,
                            headers: Some(hdrs),
                        });
                    }
                }

                // 2. Fallback to SABR only when direct URLs are absent
                let sabr_url_opt = json
                    .pointer("/streamingData/serverAbrStreamingUrl")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let ustreamer_cfg_opt = json
                    .pointer("/playerConfig/mediaCommonConfig/mediaUstreamerRequestConfig/videoPlaybackUstreamerConfig")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());

                let sabr_ctx = match (sabr_url_opt, ustreamer_cfg_opt) {
                    (Some(sabr_url), Some(ustreamer_config)) => Some(SabrContextParams {
                        sabr_url,
                        ustreamer_config,
                        po_token: if profile.client_name_num == 1 {
                            po_token.map(|s| s.to_string())
                        } else {
                            None
                        },
                        client_name: profile.client_name_num,
                        client_version: profile.client_version.to_string(),
                        user_agent: profile.ua.to_string(),
                        cookies: cookies.map(|s| s.to_string()),
                        video_id: video_id.to_string(),
                    }),
                    _ => None,
                };

                let raw_formats = extract_raw_formats(&json, sabr_ctx.is_some());
                if !raw_formats.is_empty() {
                    let variants = pair_youtube_variants(&raw_formats, duration, sabr_ctx.as_ref());
                    if !variants.is_empty() {
                        let audio_tracks =
                            collect_youtube_audio_tracks(&raw_formats, duration, sabr_ctx.as_ref());
                        let master_url = variants[0].url.clone();
                        return Ok(DetectedMedia {
                            id: format!("yt-{}", video_id),
                            page_url: page_url.to_string(),
                            page_title: title.clone(),
                            master_url,
                            protocol: MediaProtocol::Direct,
                            variants,
                            audio_tracks,
                            mime_type: Some("video/mp4".to_string()),
                            filename: title.map(|t| format!("{}.mp4", t)),
                            duration,
                            thumbnail,
                            cookies: if use_cookies { cookies.map(|s| s.to_string()) } else { None },
                            referrer: Some(page_url.to_string()),
                            headers: Some(hdrs),
                        });
                    }
                }

                if let Some(hls_url) = json
                    .pointer("/streamingData/hlsManifestUrl")
                    .and_then(|v| v.as_str())
                {
                    return Ok(DetectedMedia {
                        id: format!("yt-{}", video_id),
                        page_url: page_url.to_string(),
                        page_title: title.clone(),
                        master_url: hls_url.to_string(),
                        protocol: MediaProtocol::Hls,
                        variants: Vec::new(),
                        audio_tracks: Vec::new(),
                        mime_type: Some("application/vnd.apple.mpegurl".to_string()),
                        filename: title.map(|t| format!("{}.mp4", t)),
                        duration,
                        thumbnail,
                        cookies: None,
                        referrer: Some(page_url.to_string()),
                        headers: Some(hdrs),
                    });
                }
            }
        }
    }

    Err(BarqBeamError::InvalidOperation(last_reason))
}

/// Returns `true` for direct YouTube CDN playback URLs (`googlevideo.com/videoplayback?...&itag=...`).
pub fn is_googlevideo_playback_url(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    let Some(host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    if host != "googlevideo.com" && !host.ends_with(".googlevideo.com") {
        return false;
    }
    if !parsed.path().contains("/videoplayback") {
        return false;
    }
    parsed.query_pairs().any(|(k, v)| k == "itag" && !v.trim().is_empty())
}

/// Returns `true` if a `googlevideo.com` URL's `expire=<unix_ts>` is already past (within `leeway_secs`).
pub fn is_googlevideo_url_expired(raw_url: &str, leeway_secs: i64) -> bool {
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    let Some(exp) = parsed
        .query_pairs()
        .find(|(k, _)| k == "expire")
        .and_then(|(_, v)| v.trim().parse::<i64>().ok())
    else {
        return false;
    };
    exp <= chrono::Utc::now().timestamp() + leeway_secs
}

fn parse_playback_params(raw_url: &str) -> Option<(u64, Option<u64>, Option<u64>)> {
    let parsed = Url::parse(raw_url).ok()?;
    let mut itag: Option<u64> = None;
    let mut clen: Option<u64> = None;
    let mut lmt: Option<u64> = None;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "itag" => itag = v.trim().parse::<u64>().ok(),
            "clen" => clen = v.trim().parse::<u64>().ok(),
            "lmt" => lmt = v.trim().parse::<u64>().ok(),
            _ => {}
        }
    }
    Some((itag?, clen, lmt))
}

fn parse_url_clen(raw_url: &str) -> Option<u64> {
    Url::parse(raw_url)
        .ok()?
        .query_pairs()
        .find(|(k, _)| k == "clen")
        .and_then(|(_, v)| v.trim().parse::<u64>().ok())
}

fn find_matching_direct_format<'a>(
    formats: &'a [YtRawFormat],
    target_itag: u64,
    expected_clen: Option<u64>,
    target_lmt: Option<u64>,
) -> Option<&'a YtRawFormat> {
    formats.iter().find(|f| {
        if f.url.is_empty() || f.itag != target_itag {
            return false;
        }
        if let Some(expected) = expected_clen.filter(|&sz| sz > 0) {
            let actual = f.content_length.or_else(|| parse_url_clen(&f.url));
            if actual != Some(expected) {
                return false;
            }
        }
        if let (Some(want_lmt), Some(got_lmt)) = (target_lmt, f.last_modified) {
            if want_lmt != got_lmt {
                return false;
            }
        }
        true
    })
}

/// Merge HTTP header overrides case-insensitively (e.g. replacing `User-Agent` when switching profiles).
pub fn merge_headers_ci(
    existing: Option<HashMap<String, String>>,
    updates: HashMap<String, String>,
) -> HashMap<String, String> {
    let mut merged = existing.unwrap_or_default();
    for (k, v) in updates {
        merged.retain(|ek, _| !ek.eq_ignore_ascii_case(&k));
        merged.insert(k, v);
    }
    merged
}

/// Re-resolve an expired direct `googlevideo.com/videoplayback` URL from its YouTube `page_url`.
/// Strictly verifies `itag`, `clen`, and `lmt` so partial `.barqbeam` bytes are never spliced with a different stream.
pub async fn refresh_direct_youtube_url(
    client: &Client,
    expired_url: &str,
    page_url: Option<&str>,
    expected_size: Option<u64>,
) -> Option<(String, HashMap<String, String>)> {
    if !is_googlevideo_playback_url(expired_url) {
        return None;
    }
    let video_id = extract_youtube_video_id(page_url?)?;
    let (target_itag, url_clen, target_lmt) = parse_playback_params(expired_url)?;
    let expected_clen = expected_size.filter(|&s| s > 0).or(url_clen);

    let mut vd = fetch_fast_visitor_data(client).await;
    let sts = if vd.is_none() {
        let (fallback_vd, fallback_sts) = fetch_watch_page_tokens(client, &video_id, None).await;
        vd = fallback_vd;
        fallback_sts
    } else {
        None
    };

    for (p_idx, profile) in PROFILES.iter().enumerate() {
        let max_attempts = if p_idx == 0 { 2 } else { 1 };
        for attempt in 0..max_attempts {
            let effective_vd = if p_idx == 0 && attempt == 1 {
                clear_visitor_data_cache();
                let fresh = fetch_fresh_visionos_visitor_data(client, false).await;
                if fresh.is_some() {
                    vd = fresh.clone();
                }
                vd.clone()
            } else {
                vd.clone()
            };

            let mut client_json = serde_json::json!({
                "clientName": profile.client_name,
                "clientVersion": profile.client_version,
                "osName": profile.os_name,
                "osVersion": profile.os_version,
                "hl": "en",
                "gl": "US",
            });
            if let Some(sdk) = profile.android_sdk {
                client_json["androidSdkVersion"] = serde_json::json!(sdk);
            }
            if let Some(make) = profile.device_make {
                client_json["deviceMake"] = serde_json::json!(make);
            }
            if let Some(model) = profile.device_model {
                client_json["deviceModel"] = serde_json::json!(model);
            }
            if let Some(ref v) = effective_vd {
                client_json["visitorData"] = serde_json::json!(v);
            }

            let mut body = serde_json::json!({
                "context": { "client": client_json },
                "videoId": video_id,
                "contentCheckOk": true,
                "racyCheckOk": true,
            });
            if let Some(s) = sts {
                body["playbackContext"] = serde_json::json!({
                    "contentPlaybackContext": {
                        "signatureTimestamp": s
                    }
                });
            }

            let mut req = client
                .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
                .header("Content-Type", "application/json")
                .header("User-Agent", profile.ua)
                .header("X-YouTube-Client-Name", profile.client_id_hdr)
                .header("X-YouTube-Client-Version", profile.client_version);
            if let Some(ref v) = effective_vd {
                req = req.header("X-Goog-Visitor-Id", v.as_str());
            }

            let Ok(resp) = req.json(&body).send().await else {
                if p_idx == 0 {
                    clear_visitor_data_cache();
                }
                continue;
            };
            let Ok(json) = resp.json::<Value>().await else {
                if p_idx == 0 {
                    clear_visitor_data_cache();
                }
                continue;
            };

            let status = json
                .pointer("/playabilityStatus/status")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if status != "OK" {
                if p_idx == 0 {
                    clear_visitor_data_cache();
                }
                continue;
            }

            let direct_formats = extract_raw_formats(&json, false);
            if let Some(matched) =
                find_matching_direct_format(&direct_formats, target_itag, expected_clen, target_lmt)
            {
                if p_idx == 0 {
                    if let Some(ref v) = effective_vd {
                        store_visitor_data_cache(v);
                    }
                }
                let mut hdrs = HashMap::new();
                hdrs.insert("User-Agent".to_string(), profile.ua.to_string());
                return Some((matched.url.clone(), hdrs));
            }
        }
    }

    None
}

/// Reload a YouTube SABR session after UMP `RELOAD_PLAYER_RESPONSE` (part 46).
/// Sends `playbackContext.reloadPlaybackContext.reloadPlaybackParams.token` to `/youtubei/v1/player`
/// and returns `(new_sabr_url, new_ustreamer_config)`.
pub async fn reload_youtube_sabr_session(
    client: &Client,
    video_id: &str,
    client_name: i32,
    client_version: &str,
    user_agent: &str,
    reload_token: Option<&str>,
    cookies: Option<&str>,
) -> Result<(String, String), BarqBeamError> {
    let mut vd = fetch_fast_visitor_data(client).await;
    if vd.is_none() {
        let (fallback_vd, _) = fetch_watch_page_tokens(client, video_id, cookies).await;
        vd = fallback_vd;
    }

    let profile = PROFILES
        .iter()
        .find(|p| p.client_name_num == client_name)
        .unwrap_or(&PROFILES[0]);
    let client_id_hdr = if client_name == 1 {
        "1".to_string()
    } else {
        profile.client_id_hdr.to_string()
    };
    let effective_version = if client_version.is_empty() {
        profile.client_version
    } else {
        client_version
    };
    let effective_ua = if user_agent.is_empty() {
        profile.ua
    } else {
        user_agent
    };

    let auth_modes: Vec<bool> = match (client_name == 1, cookies.is_some()) {
        (true, true) => vec![true, false],
        (false, true) => vec![false, true],
        (_, false) => vec![false],
    };

    let mut last_reason = String::from("SABR player reload failed");

    for use_cookies in auth_modes {
        let mut client_json = if client_name == 1 {
            serde_json::json!({
                "clientName": "WEB",
                "clientVersion": effective_version,
                "hl": "en",
                "gl": "US",
            })
        } else {
            let mut c = serde_json::json!({
                "clientName": profile.client_name,
                "clientVersion": effective_version,
                "osName": profile.os_name,
                "osVersion": profile.os_version,
                "hl": "en",
                "gl": "US",
            });
            if let Some(sdk) = profile.android_sdk {
                c["androidSdkVersion"] = serde_json::json!(sdk);
            }
            if let Some(make) = profile.device_make {
                c["deviceMake"] = serde_json::json!(make);
            }
            if let Some(model) = profile.device_model {
                c["deviceModel"] = serde_json::json!(model);
            }
            c
        };
        if let Some(ref v) = vd {
            client_json["visitorData"] = serde_json::json!(v);
        }

        let mut body = serde_json::json!({
            "context": { "client": client_json },
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true,
        });
        if let Some(tok) = reload_token.filter(|t| !t.is_empty()) {
            body["playbackContext"] = serde_json::json!({
                "reloadPlaybackContext": {
                    "reloadPlaybackParams": {
                        "token": tok
                    }
                }
            });
        }

        let mut req = client
            .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
            .header("Content-Type", "application/json")
            .header("User-Agent", effective_ua)
            .header("X-YouTube-Client-Name", &client_id_hdr)
            .header("X-YouTube-Client-Version", effective_version);

        if let Some(ref v) = vd {
            req = req.header("X-Goog-Visitor-Id", v.as_str());
        }
        if use_cookies {
            if let Some(c) = cookies {
                req = req.header("Cookie", c).header("Origin", "https://www.youtube.com");
                if let Some(auth) = build_sapisid_auth_header(c) {
                    req = req.header("Authorization", auth);
                }
            }
        }

        let Ok(resp) = req.json(&body).send().await else {
            continue;
        };
        let Ok(json) = resp.json::<Value>().await else {
            continue;
        };

        let status = json
            .pointer("/playabilityStatus/status")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if status != "OK" {
            if let Some(reason) = json
                .pointer("/playabilityStatus/reason")
                .and_then(|v| v.as_str())
            {
                last_reason = reason.to_string();
            }
            continue;
        }

        let sabr_url = json
            .pointer("/streamingData/serverAbrStreamingUrl")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let ustreamer_cfg = json
            .pointer("/playerConfig/mediaCommonConfig/mediaUstreamerRequestConfig/videoPlaybackUstreamerConfig")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        if let (Some(url), Some(cfg)) = (sabr_url, ustreamer_cfg) {
            return Ok((url, cfg));
        }
        last_reason = "Reloaded player response missing SABR streaming config".to_string();
    }

    Err(BarqBeamError::InvalidOperation(last_reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_youtube_ids() {
        assert_eq!(
            extract_youtube_video_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PL123"),
            Some("dQw4w9WgXcQ".to_string())
        );
        assert_eq!(
            extract_youtube_video_id("https://youtu.be/aqz-KE-bpKQ?t=12"),
            Some("aqz-KE-bpKQ".to_string())
        );
        assert_eq!(
            extract_youtube_video_id("https://www.youtube.com/shorts/abcdefghijk"),
            Some("abcdefghijk".to_string())
        );
        assert_eq!(
            extract_youtube_playlist_id("https://www.youtube.com/watch?v=abc&list=PLxyz123"),
            Some("PLxyz123".to_string())
        );
    }

    #[test]
    fn test_sha1_rfc3174_vector() {
        assert_eq!(
            sha1_hex(b"abc"),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
    }

    #[test]
    fn test_visionos_profile_first_and_default_audio_priority() {
        assert_eq!(PROFILES[0].client_name, "VISIONOS");
        assert_eq!(PROFILES[0].client_name_num, 101);
        let payload = serde_json::json!({
            "streamingData": {
                "adaptiveFormats": [
                    {
                        "itag": 137,
                        "url": "https://example.com/v1080",
                        "mimeType": "video/mp4; codecs=\"avc1.640028\"",
                        "width": 1920,
                        "height": 1080,
                        "bitrate": 2_000_000,
                        "contentLength": "10000000",
                        "qualityLabel": "1080p"
                    },
                    {
                        "itag": 140,
                        "url": "https://example.com/a_dubbed",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 128_000,
                        "contentLength": "500000",
                        "audioTrack": { "audioIsDefault": false }
                    },
                    {
                        "itag": 140,
                        "url": "https://example.com/a_default",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 128_000,
                        "contentLength": "500000",
                        "audioTrack": { "audioIsDefault": true }
                    }
                ]
            }
        });
        let raw = extract_raw_formats(&payload, false);
        let paired = pair_youtube_variants(&raw, Some(30.0), None);
        assert_eq!(paired[0].audio_url.as_deref(), Some("https://example.com/a_default"));
    }

    #[tokio::test]
    #[ignore = "live YouTube network smoke test"]
    async fn test_live_youtube_visionos_resolve_and_tail() {
        let client = Client::builder().build().unwrap();
        let media = resolve_youtube_video(
            &client,
            "xzusELQ8lJU",
            "https://www.youtube.com/watch?v=xzusELQ8lJU",
            None,
            None,
        )
        .await
        .expect("resolve xzusELQ8lJU via VISIONOS");
        assert!(!media.variants.is_empty());
        assert!(!crate::media::sabr::is_sabr_url(&media.variants[0].url));
        let hdrs = media.headers.as_ref().expect("VISIONOS UA headers");
        let ua = hdrs.get("User-Agent").expect("User-Agent");
        assert!(ua.contains("Apple_Vision_Pro"), "unexpected UA: {}", ua);
        let v_url = &media.variants[0].url;
        let est = media.variants[0].estimated_size.unwrap_or(0);
        assert!(est > 1_000_000);
        // Probe byte range near end
        let probe = client
            .get(v_url)
            .header("User-Agent", ua)
            .header("Range", "bytes=0-1023")
            .send()
            .await
            .unwrap();
        assert!(probe.status().is_success(), "head status {}", probe.status());
    }

    #[test]
    fn test_googlevideo_detection_and_expiry() {
        let now = chrono::Utc::now().timestamp();
        let expired = format!(
            "https://rr4---sn-hgn7rnee.googlevideo.com/videoplayback?expire={}&itag=135&clen=106755246&lmt=1795985977170938",
            now - 10
        );
        let fresh = format!(
            "https://rr4---sn-hgn7rnee.googlevideo.com/videoplayback?expire={}&itag=135&clen=106755246",
            now + 3600
        );
        assert!(is_googlevideo_playback_url(&expired));
        assert!(!is_googlevideo_playback_url("https://example.com/file.mp4"));
        assert!(is_googlevideo_url_expired(&expired, 60));
        assert!(!is_googlevideo_url_expired(&fresh, 60));
        assert_eq!(
            parse_playback_params(&expired),
            Some((135, Some(106755246), Some(1795985977170938)))
        );
    }

    #[test]
    fn test_find_matching_direct_format_strict_identity() {
        let formats = vec![
            YtRawFormat {
                url: "https://rr1.googlevideo.com/videoplayback?itag=135&clen=999".to_string(),
                mime: "video/mp4".to_string(),
                codecs: None,
                width: Some(854),
                height: Some(480),
                bitrate: None,
                content_length: Some(999),
                quality_label: None,
                is_muxed: false,
                is_audio: false,
                container: "mp4".to_string(),
                is_drc: false,
                audio_is_default: true,
                audio_track_id: None,
                audio_track_name: None,
                itag: 135,
                last_modified: Some(111),
                xtags: None,
            },
            YtRawFormat {
                url: "https://rr2.googlevideo.com/videoplayback?itag=135&clen=106755246".to_string(),
                mime: "video/mp4".to_string(),
                codecs: None,
                width: Some(854),
                height: Some(480),
                bitrate: None,
                content_length: Some(106755246),
                quality_label: None,
                is_muxed: false,
                is_audio: false,
                container: "mp4".to_string(),
                is_drc: false,
                audio_is_default: true,
                audio_track_id: None,
                audio_track_name: None,
                itag: 135,
                last_modified: Some(1795985977170938),
                xtags: None,
            },
        ];
        // Matches exact size & lmt
        let ok = find_matching_direct_format(&formats, 135, Some(106755246), Some(1795985977170938));
        assert_eq!(ok.map(|f| f.url.as_str()), Some("https://rr2.googlevideo.com/videoplayback?itag=135&clen=106755246"));
        // Rejects mismatched size or lmt
        assert!(find_matching_direct_format(&formats, 135, Some(555), None).is_none());
        assert!(find_matching_direct_format(&formats, 135, Some(106755246), Some(42)).is_none());
        assert!(find_matching_direct_format(&formats, 137, Some(106755246), None).is_none());
    }

    #[tokio::test]
    #[ignore = "live YouTube refresh test"]
    async fn test_live_refresh_direct_youtube_url() {
        let client = Client::builder().build().unwrap();
        let expired = "https://rr4---sn-hgn7rnee.googlevideo.com/videoplayback?expire=1798081700&itag=135&clen=106755246&lmt=1795985977170938";
        let (fresh_url, hdrs) = refresh_direct_youtube_url(
            &client,
            expired,
            Some("https://www.youtube.com/watch?v=5Hy9giRq_hs"),
            Some(106755246),
        )
        .await
        .expect("refresh expired itag=135 url for 5Hy9giRq_hs");
        assert!(!is_googlevideo_url_expired(&fresh_url, 60));
        let ua = hdrs.get("User-Agent").expect("User-Agent");
        let resp = client
            .get(&fresh_url)
            .header("User-Agent", ua)
            .header("Range", "bytes=6669839-6670862")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 206);
    }
}
