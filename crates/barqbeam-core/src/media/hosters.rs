//! Lightweight pure-Rust direct resolvers for popular file hosts, audio/video sites,
//! and YouTube subtitle extraction (SRT / VTT). Zero external binaries required.

use crate::error::BarqBeamError;
use barqbeam_types::{DetectedMedia, MediaProtocol, MediaVariant};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use url::Url;

const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Resolved direct file URL from a supported file hoster (MediaFire, Pixeldrain, GoFile).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedHosterFile {
    pub direct_url: String,
    pub filename: Option<String>,
    pub cookies: Option<String>,
    pub referrer: Option<String>,
}

/// Subtitle track metadata extracted from a video page.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtitleTrack {
    pub language_code: String,
    pub name: String,
    pub url: String,
    pub is_auto: bool,
}

pub fn is_mediafire_url(raw: &str) -> bool {
    Url::parse(raw)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .map(|h| h == "mediafire.com" || h.ends_with(".mediafire.com"))
        .unwrap_or(false)
}

pub fn extract_pixeldrain_id(raw: &str) -> Option<String> {
    let u = Url::parse(raw).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    if host != "pixeldrain.com" && !host.ends_with(".pixeldrain.com") {
        return None;
    }
    let segs: Vec<&str> = u.path_segments()?.collect();
    if segs.len() >= 2 && segs[0] == "u" && !segs[1].is_empty() {
        return Some(segs[1].to_string());
    }
    None
}

pub fn extract_gofile_id(raw: &str) -> Option<String> {
    let u = Url::parse(raw).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    if host != "gofile.io" && !host.ends_with(".gofile.io") {
        return None;
    }
    let segs: Vec<&str> = u.path_segments()?.collect();
    if segs.len() >= 2 && segs[0] == "d" && !segs[1].is_empty() {
        return Some(segs[1].to_string());
    }
    None
}

pub fn extract_vimeo_id(raw: &str) -> Option<String> {
    let u = Url::parse(raw).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    if host == "player.vimeo.com" {
        let segs: Vec<&str> = u.path_segments()?.collect();
        if segs.len() >= 2 && segs[0] == "video" && segs[1].chars().all(|c| c.is_ascii_digit()) {
            return Some(segs[1].to_string());
        }
        return None;
    }
    if host == "vimeo.com" || host == "www.vimeo.com" {
        let segs: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
        for s in segs.iter().rev() {
            if s.len() >= 5 && s.chars().all(|c| c.is_ascii_digit()) {
                return Some((*s).to_string());
            }
        }
    }
    None
}

pub fn is_soundcloud_url(raw: &str) -> bool {
    Url::parse(raw)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .map(|h| h == "soundcloud.com" || h.ends_with(".soundcloud.com"))
        .unwrap_or(false)
}

/// Resolve a supported file hoster page (MediaFire / Pixeldrain / GoFile) into a direct URL.
pub async fn resolve_hoster_file(
    client: &Client,
    url: &str,
) -> Result<Option<ResolvedHosterFile>, BarqBeamError> {
    if let Some(id) = extract_pixeldrain_id(url) {
        let direct_url = format!("https://pixeldrain.com/api/file/{}?download", id);
        let filename = client
            .get(format!("https://pixeldrain.com/api/file/{}/info", id))
            .header("User-Agent", BROWSER_UA)
            .send()
            .await
            .ok()
            .and_then(|r| if r.status().is_success() { Some(r) } else { None });
        let name = if let Some(resp) = filename {
            resp.json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|v| v.get("name").and_then(|n| n.as_str()).map(String::from))
        } else {
            None
        };
        return Ok(Some(ResolvedHosterFile {
            direct_url,
            filename: name,
            cookies: None,
            referrer: Some(url.to_string()),
        }));
    }

    if is_mediafire_url(url) {
        let html = client
            .get(url)
            .header("User-Agent", BROWSER_UA)
            .send()
            .await
            .map_err(|e| BarqBeamError::Unknown(format!("MediaFire fetch failed: {}", e)))?
            .text()
            .await
            .map_err(|e| BarqBeamError::Unknown(format!("MediaFire body failed: {}", e)))?;

        if let Some(direct) = extract_mediafire_direct_link(&html) {
            let fname = Url::parse(&direct)
                .ok()
                .and_then(|u| {
                    u.path_segments()
                        .and_then(|s| s.last())
                        .map(|n| urlencoding::decode(n).map(|c| c.into_owned()).unwrap_or_else(|_| n.to_string()))
                })
                .filter(|s| !s.is_empty());
            return Ok(Some(ResolvedHosterFile {
                direct_url: direct,
                filename: fname,
                cookies: None,
                referrer: Some(url.to_string()),
            }));
        }
        return Err(BarqBeamError::InvalidUrl(
            "Could not find direct download link on MediaFire page".to_string(),
        ));
    }

    if let Some(content_id) = extract_gofile_id(url) {
        // Create anonymous GoFile guest account token
        let acct_resp = client
            .post("https://api.gofile.io/accounts")
            .header("User-Agent", BROWSER_UA)
            .send()
            .await
            .map_err(|e| BarqBeamError::Unknown(format!("GoFile account request failed: {}", e)))?
            .json::<serde_json::Value>()
            .await
            .map_err(|e| BarqBeamError::Unknown(format!("GoFile account JSON failed: {}", e)))?;
        let token = acct_resp
            .pointer("/data/token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| BarqBeamError::Unknown("GoFile guest token missing".to_string()))?;

        let contents = client
            .get(format!("https://api.gofile.io/contents/{}?wt=4fd6sg89d7s6", content_id))
            .header("User-Agent", BROWSER_UA)
            .header("Authorization", format!("Bearer {}", token))
            .send()
            .await
            .map_err(|e| BarqBeamError::Unknown(format!("GoFile contents failed: {}", e)))?
            .json::<serde_json::Value>()
            .await
            .map_err(|e| BarqBeamError::Unknown(format!("GoFile contents JSON failed: {}", e)))?;

        if let Some(children) = contents.pointer("/data/children").and_then(|v| v.as_object()) {
            for (_k, item) in children {
                if item.get("type").and_then(|t| t.as_str()) == Some("file") {
                    if let Some(link) = item.get("link").and_then(|l| l.as_str()) {
                        let name = item.get("name").and_then(|n| n.as_str()).map(String::from);
                        return Ok(Some(ResolvedHosterFile {
                            direct_url: link.to_string(),
                            filename: name,
                            cookies: Some(format!("accountToken={}", token)),
                            referrer: Some("https://gofile.io/".to_string()),
                        }));
                    }
                }
            }
        }
        return Err(BarqBeamError::InvalidUrl(
            "No downloadable files found in GoFile link".to_string(),
        ));
    }

    Ok(None)
}

fn extract_mediafire_direct_link(html: &str) -> Option<String> {
    // Match anchor containing id="downloadButton" and href="https://download..."
    for marker in ["id=\"downloadButton\"", "aria-label=\"Download file\""] {
        if let Some(pos) = html.find(marker) {
            let start = pos.saturating_sub(260);
            let end = (pos + 400).min(html.len());
            let window = &html[start..end];
            if let Some(href_idx) = window.find("href=\"") {
                let rest = &window[href_idx + 6..];
                if let Some(q_end) = rest.find('"') {
                    let candidate = &rest[..q_end];
                    if candidate.starts_with("http://") || candidate.starts_with("https://") {
                        return Some(candidate.replace("&amp;", "&"));
                    }
                }
            }
        }
    }
    None
}

/// Resolve a public Vimeo video URL into downloadable progressive MP4 / HLS variants.
pub async fn resolve_vimeo_url(client: &Client, url: &str) -> Result<DetectedMedia, BarqBeamError> {
    let vid = extract_vimeo_id(url)
        .ok_or_else(|| BarqBeamError::InvalidUrl(format!("Not a recognized Vimeo URL: {}", url)))?;
    let cfg_url = format!("https://player.vimeo.com/video/{}/config", vid);
    let data = client
        .get(&cfg_url)
        .header("User-Agent", BROWSER_UA)
        .header("Referer", "https://vimeo.com/")
        .send()
        .await
        .map_err(|e| BarqBeamError::Unknown(format!("Vimeo config fetch failed: {}", e)))?
        .json::<serde_json::Value>()
        .await
        .map_err(|e| BarqBeamError::Unknown(format!("Vimeo config parse failed: {}", e)))?;

    let title = data
        .pointer("/video/title")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("vimeo-{}", vid));
    let duration = data.pointer("/video/duration").and_then(|v| v.as_f64());
    let thumbnail = data
        .pointer("/video/thumbs/base")
        .and_then(|v| v.as_str())
        .map(String::from);

    let mut variants = Vec::new();
    if let Some(prog) = data
        .pointer("/request/files/progressive")
        .and_then(|v| v.as_array())
    {
        for p in prog {
            let Some(stream_url) = p.get("url").and_then(|v| v.as_str()) else {
                continue;
            };
            let height = p.get("height").and_then(|v| v.as_u64()).map(|n| n as u32);
            let width = p.get("width").and_then(|v| v.as_u64()).map(|n| n as u32);
            let quality = p
                .get("quality")
                .and_then(|v| v.as_str())
                .unwrap_or("MP4");
            variants.push(MediaVariant {
                url: stream_url.to_string(),
                label: format!("{} MP4", quality),
                width,
                height,
                bandwidth: None,
                codecs: None,
                audio_only: false,
                estimated_size: None,
                audio_url: None,
                audio_codecs: None,
                container: Some("mp4".to_string()),
            });
        }
    }
    variants.sort_by(|a, b| b.height.unwrap_or(0).cmp(&a.height.unwrap_or(0)));

    let mut protocol = MediaProtocol::Direct;
    let mut master_url = variants
        .first()
        .map(|v| v.url.clone())
        .unwrap_or_default();

    if variants.is_empty() {
        if let Some(hls_url) = data
            .pointer("/request/files/hls/cdns")
            .and_then(|v| v.as_object())
            .and_then(|m| m.values().next())
            .and_then(|c| c.get("url"))
            .and_then(|u| u.as_str())
        {
            protocol = MediaProtocol::Hls;
            master_url = hls_url.to_string();
            variants.push(MediaVariant {
                url: hls_url.to_string(),
                label: "Best HLS".to_string(),
                width: None,
                height: None,
                bandwidth: None,
                codecs: None,
                audio_only: false,
                estimated_size: None,
                audio_url: None,
                audio_codecs: None,
                container: Some("mp4".to_string()),
            });
        }
    }

    if master_url.is_empty() {
        return Err(BarqBeamError::InvalidUrl(
            "No downloadable public streams found for this Vimeo video".to_string(),
        ));
    }

    Ok(DetectedMedia {
        id: format!("vimeo-{}", vid),
        page_url: url.to_string(),
        page_title: Some(title.clone()),
        master_url,
        protocol,
        variants,
        audio_tracks: Vec::new(),
        mime_type: Some("video/mp4".to_string()),
        filename: Some(format!("{}.mp4", sanitize_file_stem(&title))),
        duration,
        thumbnail,
        cookies: None,
        referrer: Some("https://vimeo.com/".to_string()),
        headers: None,
    })
}

/// Resolve a public SoundCloud track into progressive MP3 / HLS audio variants.
pub async fn resolve_soundcloud_url(
    client: &Client,
    url: &str,
) -> Result<DetectedMedia, BarqBeamError> {
    let html = client
        .get(url)
        .header("User-Agent", BROWSER_UA)
        .send()
        .await
        .map_err(|e| BarqBeamError::Unknown(format!("SoundCloud fetch failed: {}", e)))?
        .text()
        .await
        .map_err(|e| BarqBeamError::Unknown(format!("SoundCloud body failed: {}", e)))?;

    let client_id = find_soundcloud_client_id(client, &html)
        .await
        .ok_or_else(|| {
            BarqBeamError::Unknown("Could not obtain SoundCloud public client_id".to_string())
        })?;

    let resolve_api = format!(
        "https://api-v2.soundcloud.com/resolve?url={}&client_id={}",
        urlencoding::encode(url),
        urlencoding::encode(&client_id)
    );
    let track = client
        .get(&resolve_api)
        .header("User-Agent", BROWSER_UA)
        .send()
        .await
        .map_err(|e| BarqBeamError::Unknown(format!("SoundCloud resolve failed: {}", e)))?
        .json::<serde_json::Value>()
        .await
        .map_err(|e| BarqBeamError::Unknown(format!("SoundCloud JSON failed: {}", e)))?;

    let title = track
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("soundcloud-track")
        .to_string();
    let duration = track
        .get("duration")
        .and_then(|v| v.as_f64())
        .map(|ms| ms / 1000.0);
    let thumbnail = track
        .get("artwork_url")
        .and_then(|v| v.as_str())
        .map(String::from);

    let transcodings = track
        .pointer("/media/transcodings")
        .and_then(|v| v.as_array())
        .ok_or_else(|| BarqBeamError::InvalidUrl("No public audio streams on this track".to_string()))?;

    let mut variants = Vec::new();
    let mut protocol = MediaProtocol::Direct;
    let mut master_url = String::new();

    // Prefer progressive MP3 first (direct download, zero muxing/conversion needed!)
    let mut ordered: Vec<&serde_json::Value> = transcodings.iter().collect();
    ordered.sort_by_key(|tc| {
        let proto = tc.pointer("/format/protocol").and_then(|p| p.as_str()).unwrap_or("");
        let mime = tc.pointer("/format/mime_type").and_then(|m| m.as_str()).unwrap_or("");
        if proto == "progressive" && mime.contains("mpeg") {
            0
        } else if proto == "progressive" {
            1
        } else if mime.contains("mpeg") {
            2
        } else {
            3
        }
    });

    for tc in ordered {
        let Some(tc_url) = tc.get("url").and_then(|u| u.as_str()) else {
            continue;
        };
        let proto_str = tc
            .pointer("/format/protocol")
            .and_then(|p| p.as_str())
            .unwrap_or("progressive");
        let mime = tc
            .pointer("/format/mime_type")
            .and_then(|m| m.as_str())
            .unwrap_or("audio/mpeg");
        let is_snipped = tc.get("snipped").and_then(|b| b.as_bool()).unwrap_or(false);
        if is_snipped {
            continue;
        }
        let join = if tc_url.contains('?') { '&' } else { '?' };
        let api_url = format!("{}{}client_id={}", tc_url, join, urlencoding::encode(&client_id));
        let Ok(resp) = client
            .get(&api_url)
            .header("User-Agent", BROWSER_UA)
            .send()
            .await
        else {
            continue;
        };
        let Ok(json) = resp.json::<serde_json::Value>().await else {
            continue;
        };
        let Some(stream_url) = json.get("url").and_then(|u| u.as_str()) else {
            continue;
        };

        let is_mp3 = mime.contains("mpeg");
        let ext = if is_mp3 { "mp3" } else { "ogg" };
        let label = if proto_str == "progressive" {
            format!("{} Direct", ext.to_uppercase())
        } else {
            format!("{} HLS", ext.to_uppercase())
        };
        if master_url.is_empty() {
            master_url = stream_url.to_string();
            protocol = if proto_str == "hls" {
                MediaProtocol::Hls
            } else {
                MediaProtocol::Direct
            };
        }
        variants.push(MediaVariant {
            url: stream_url.to_string(),
            label,
            width: None,
            height: None,
            bandwidth: None,
            codecs: None,
            audio_only: true,
            estimated_size: None,
            audio_url: None,
            audio_codecs: None,
            container: Some(ext.to_string()),
        });
    }

    if master_url.is_empty() {
        return Err(BarqBeamError::InvalidUrl(
            "No non-DRM public stream available for this SoundCloud track".to_string(),
        ));
    }

    let first_ext = variants
        .first()
        .and_then(|v| v.container.as_deref())
        .unwrap_or("mp3")
        .to_string();
    Ok(DetectedMedia {
        id: format!("sc-{}", track.get("id").and_then(|i| i.as_u64()).unwrap_or(0)),
        page_url: url.to_string(),
        page_title: Some(title.clone()),
        master_url,
        protocol,
        variants,
        audio_tracks: Vec::new(),
        mime_type: Some(if first_ext == "mp3" {
            "audio/mpeg".to_string()
        } else {
            "audio/ogg".to_string()
        }),
        filename: Some(format!("{}.{}", sanitize_file_stem(&title), first_ext)),
        duration,
        thumbnail,
        cookies: None,
        referrer: Some("https://soundcloud.com/".to_string()),
        headers: None,
    })
}

async fn find_soundcloud_client_id(client: &Client, page_html: &str) -> Option<String> {
    // Extract JS bundle URLs from SoundCloud HTML and scan from the last one (app bundle).
    let mut scripts = Vec::new();
    let mut rest = page_html;
    while let Some(idx) = rest.find("https://a-v2.sndcdn.com/assets/") {
        let slice = &rest[idx..];
        if let Some(end) = slice.find('"') {
            let candidate = &slice[..end];
            if candidate.ends_with(".js") {
                scripts.push(candidate.to_string());
            }
            rest = &slice[end..];
        } else {
            break;
        }
    }
    for script_url in scripts.iter().rev().take(6) {
        let Ok(js) = client
            .get(script_url)
            .header("User-Agent", BROWSER_UA)
            .send()
            .await
        else {
            continue;
        };
        let Ok(text) = js.text().await else {
            continue;
        };
        for needle in ["client_id:\"", "client_id=\""] {
            if let Some(pos) = text.find(needle) {
                let after = &text[pos + needle.len()..];
                if let Some(q) = after.find('"') {
                    let cid = &after[..q];
                    if cid.len() == 32 && cid.chars().all(|c| c.is_ascii_alphanumeric()) {
                        return Some(cid.to_string());
                    }
                }
            }
        }
    }
    None
}

fn replace_or_append_fmt(track_url: &str, fmt: &str) -> String {
    if let Ok(mut parsed) = Url::parse(track_url) {
        let pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .filter(|(k, _)| k != "fmt")
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        parsed.query_pairs_mut().clear().extend_pairs(pairs).append_pair("fmt", fmt);
        return parsed.to_string();
    }
    let join = if track_url.contains('?') { '&' } else { '?' };
    format!("{}{}fmt={}", track_url, join, fmt)
}

fn parse_caption_tracks_array(arr: &[serde_json::Value]) -> Vec<SubtitleTrack> {
    let mut tracks = Vec::new();
    for item in arr {
        let Some(base_url) = item.get("baseUrl").and_then(|v| v.as_str()) else {
            continue;
        };
        let lang = item
            .get("languageCode")
            .and_then(|v| v.as_str())
            .unwrap_or("und")
            .to_string();
        let name = item
            .pointer("/name/simpleText")
            .or_else(|| item.pointer("/name/runs/0/text"))
            .and_then(|v| v.as_str())
            .unwrap_or(&lang)
            .to_string();
        let is_auto = item.get("kind").and_then(|v| v.as_str()) == Some("asr");
        tracks.push(SubtitleTrack {
            language_code: lang,
            name,
            url: replace_or_append_fmt(base_url, "json3"),
            is_auto,
        });
    }
    tracks
}

/// Extract available subtitle/caption tracks from a YouTube video.
/// Prefers InnerTube `ANDROID` (returns full caption bodies without web `exp=xpe` empty responses),
/// falling back to scraping the watch page HTML if needed.
pub async fn fetch_youtube_subtitle_tracks(
    client: &Client,
    url: &str,
) -> Result<Vec<SubtitleTrack>, BarqBeamError> {
    if let Some(video_id) = crate::media::youtube::extract_youtube_video_id(url) {
        let body = serde_json::json!({
            "context": {
                "client": {
                    "clientName": "ANDROID",
                    "clientVersion": "20.10.38",
                    "osName": "Android",
                    "osVersion": "11",
                    "hl": "en",
                    "gl": "US"
                }
            },
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true
        });
        if let Ok(resp) = client
            .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
            .header("User-Agent", crate::media::youtube::ANDROID_CLIENT_UA)
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await
        {
            if let Ok(json) = resp.json::<serde_json::Value>().await {
                if let Some(arr) = json
                    .pointer("/captions/playerCaptionsTracklistRenderer/captionTracks")
                    .and_then(|v| v.as_array())
                {
                    let tracks = parse_caption_tracks_array(arr);
                    if !tracks.is_empty() {
                        return Ok(tracks);
                    }
                }
            }
        }
    }

    let html = client
        .get(url)
        .header("User-Agent", BROWSER_UA)
        .header("Accept-Language", "en-US,en;q=0.9")
        .send()
        .await
        .map_err(|e| BarqBeamError::Unknown(format!("YouTube page fetch failed: {}", e)))?
        .text()
        .await
        .map_err(|e| BarqBeamError::Unknown(format!("YouTube body failed: {}", e)))?;

    let marker = "\"captionTracks\":";
    let Some(pos) = html.find(marker) else {
        return Ok(Vec::new());
    };
    let slice = &html[pos + marker.len()..];
    let Some(json_slice) = extract_json_array(slice) else {
        return Ok(Vec::new());
    };
    let arr: Vec<serde_json::Value> = serde_json::from_str(json_slice).unwrap_or_default();
    Ok(parse_caption_tracks_array(&arr))
}

fn cues_to_subtitle(cues: &[SubtitleCue], is_vtt: bool) -> String {
    let mut out = String::new();
    if is_vtt {
        out.push_str("WEBVTT\n\n");
    }
    for (i, cue) in cues.iter().enumerate() {
        if !is_vtt {
            out.push_str(&format!("{}\n", i + 1));
        }
        out.push_str(&format!(
            "{} --> {}\n{}\n\n",
            fmt_ts(cue.start_ms, is_vtt),
            fmt_ts(cue.end_ms, is_vtt),
            cue.text
        ));
    }
    out
}

/// Download a YouTube caption track and convert it to clean `.srt` or `.vtt`.
pub async fn download_subtitle_formatted(
    client: &Client,
    track_url: &str,
    format: &str,
) -> Result<String, BarqBeamError> {
    let is_vtt = format.eq_ignore_ascii_case("vtt");
    let cues = fetch_subtitle_cues(client, track_url).await?;
    if !cues.is_empty() {
        return Ok(cues_to_subtitle(&cues, is_vtt));
    }
    let target = replace_or_append_fmt(track_url, if is_vtt { "vtt" } else { "srv3" });
    client
        .get(&target)
        .header("User-Agent", BROWSER_UA)
        .send()
        .await
        .map_err(|e| BarqBeamError::Unknown(format!("Subtitle download failed: {}", e)))?
        .text()
        .await
        .map_err(|e| BarqBeamError::Unknown(format!("Subtitle body failed: {}", e)))
}

fn json3_to_cues(json: &serde_json::Value) -> Vec<SubtitleCue> {
    let mut cues = Vec::new();
    let Some(events) = json.get("events").and_then(|v| v.as_array()) else {
        return cues;
    };
    for ev in events {
        let Some(segs) = ev.get("segs").and_then(|v| v.as_array()) else {
            continue;
        };
        let mut line = String::new();
        for s in segs {
            if let Some(t) = s.get("utf8").and_then(|v| v.as_str()) {
                line.push_str(t);
            }
        }
        let cleaned = line.trim();
        if cleaned.is_empty() {
            continue;
        }
        let start_ms = ev.get("tStartMs").and_then(|v| v.as_u64()).unwrap_or(0);
        let dur_ms = ev.get("dDurationMs").and_then(|v| v.as_u64()).unwrap_or(2000).max(100);
        let end_ms = start_ms.saturating_add(dur_ms);
        cues.push(SubtitleCue {
            start_ms,
            end_ms,
            text: cleaned.to_string(),
        });
    }
    cues
}

fn parse_srt_ts_ms(raw: &str) -> Option<u64> {
    let cleaned = raw.trim().replace(',', ".");
    let mut parts = cleaned.split(':');
    let a = parts.next()?.parse::<u64>().ok()?;
    let b = parts.next()?;
    let c_opt = parts.next();
    let (h, m, s_ms) = if let Some(c) = c_opt {
        (a, b.parse::<u64>().ok()?, c)
    } else {
        (0, a, b)
    };
    let s_clean = s_ms.split_whitespace().next().unwrap_or(s_ms);
    let (sec_str, ms_str) = s_clean.split_once('.').unwrap_or((s_clean, "0"));
    let sec = sec_str.parse::<u64>().ok()?;
    let ms = format!("{:0<3}", &ms_str[..ms_str.len().min(3)]).parse::<u64>().ok()?;
    Some((h * 3600 + m * 60 + sec) * 1000 + ms)
}

fn parse_plain_subtitle_cues(body: &str) -> Vec<SubtitleCue> {
    let mut cues = Vec::new();
    for block in body.replace("\r\n", "\n").split("\n\n") {
        let lines: Vec<&str> = block.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        if lines.is_empty() {
            continue;
        }
        let Some(ts_idx) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let Some((lhs, rhs)) = lines[ts_idx].split_once("-->") else {
            continue;
        };
        let (Some(start_ms), Some(end_ms)) = (parse_srt_ts_ms(lhs), parse_srt_ts_ms(rhs)) else {
            continue;
        };
        let text = lines[ts_idx + 1..].join("\n").trim().to_string();
        if !text.is_empty() && end_ms > start_ms {
            cues.push(SubtitleCue {
                start_ms,
                end_ms,
                text,
            });
        }
    }
    cues
}

/// Parse YouTube `timedtext` XML (`srv3` `<p t="" d=""><s>..</s></p>` or `srv1` `<text start="" dur="">..`).
pub fn parse_timedtext_xml_cues(xml: &str) -> Vec<SubtitleCue> {
    use quick_xml::events::Event;
    use quick_xml::Reader;

    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut cues = Vec::new();
    let mut cur_start: Option<u64> = None;
    let mut cur_end: u64 = 0;
    let mut cur_text = String::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let name = e.name();
                if name.as_ref() == b"p" || name.as_ref() == b"text" {
                    let is_p = name.as_ref() == b"p";
                    let mut start_ms = 0u64;
                    let mut dur_ms = 2000u64;
                    for attr in e.attributes().flatten() {
                        let k = attr.key.as_ref();
                        let val = attr.unescape_value().unwrap_or_default();
                        if is_p {
                            if k == b"t" {
                                start_ms = val.parse::<u64>().unwrap_or(0);
                            } else if k == b"d" {
                                dur_ms = val.parse::<u64>().unwrap_or(2000).max(100);
                            }
                        } else if k == b"start" {
                            start_ms = (val.parse::<f64>().unwrap_or(0.0) * 1000.0).round() as u64;
                        } else if k == b"dur" {
                            dur_ms = ((val.parse::<f64>().unwrap_or(2.0) * 1000.0).round() as u64).max(100);
                        }
                    }
                    cur_start = Some(start_ms);
                    cur_end = start_ms.saturating_add(dur_ms);
                    cur_text.clear();
                }
            }
            Ok(Event::Text(e)) => {
                if cur_start.is_some() {
                    if let Ok(t) = e.unescape() {
                        cur_text.push_str(&t);
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let name = e.name();
                if name.as_ref() == b"p" || name.as_ref() == b"text" {
                    if let Some(s) = cur_start.take() {
                        let cleaned = cur_text.trim();
                        if !cleaned.is_empty() && cur_end > s {
                            cues.push(SubtitleCue {
                                start_ms: s,
                                end_ms: cur_end,
                                text: cleaned.to_string(),
                            });
                        }
                    }
                    cur_text.clear();
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    cues
}

/// Download a caption track as parsed `(start_ms, end_ms, text)` cues for MP4 `tx3g` muxing.
pub async fn fetch_subtitle_cues(
    client: &Client,
    track_url: &str,
) -> Result<Vec<SubtitleCue>, BarqBeamError> {
    let target = replace_or_append_fmt(track_url, "json3");
    let body = client
        .get(&target)
        .header("User-Agent", BROWSER_UA)
        .send()
        .await
        .map_err(|e| BarqBeamError::Unknown(format!("Subtitle download failed: {}", e)))?
        .text()
        .await
        .map_err(|e| BarqBeamError::Unknown(format!("Subtitle body failed: {}", e)))?;

    let trimmed = body.trim_start();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(trimmed) {
        return Ok(json3_to_cues(&json));
    }
    if trimmed.starts_with('<') {
        let xml_cues = parse_timedtext_xml_cues(trimmed);
        if !xml_cues.is_empty() {
            return Ok(xml_cues);
        }
    }
    Ok(parse_plain_subtitle_cues(trimmed))
}

#[derive(Debug, Clone)]
pub struct SubtitleCue {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

fn json3_to_subtitle(json: &serde_json::Value, is_vtt: bool) -> String {
    let mut out = String::new();
    if is_vtt {
        out.push_str("WEBVTT\n\n");
    }
    for (i, cue) in json3_to_cues(json).into_iter().enumerate() {
        if !is_vtt {
            out.push_str(&format!("{}\n", i + 1));
        }
        out.push_str(&format!(
            "{} --> {}\n{}\n\n",
            fmt_ts(cue.start_ms, is_vtt),
            fmt_ts(cue.end_ms, is_vtt),
            cue.text
        ));
    }
    out
}

fn fmt_ts(ms: u64, vtt: bool) -> String {
    let total_s = ms / 1000;
    let rem_ms = ms % 1000;
    let h = total_s / 3600;
    let m = (total_s % 3600) / 60;
    let s = total_s % 60;
    let sep = if vtt { '.' } else { ',' };
    format!("{:02}:{:02}:{:02}{}{:03}", h, m, s, sep, rem_ms)
}

fn extract_json_array(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'[') {
        return None;
    }
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&s[..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

fn sanitize_file_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => ' ',
            _ => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "download".to_string()
    } else {
        trimmed.chars().take(140).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hoster_url_matchers() {
        assert!(is_mediafire_url("https://www.mediafire.com/file/abc123/test.zip/file"));
        assert_eq!(extract_pixeldrain_id("https://pixeldrain.com/u/XyZ123"), Some("XyZ123".to_string()));
        assert_eq!(extract_gofile_id("https://gofile.io/d/AbCdEf"), Some("AbCdEf".to_string()));
        assert_eq!(extract_vimeo_id("https://vimeo.com/76979871"), Some("76979871".to_string()));
        assert_eq!(extract_vimeo_id("https://player.vimeo.com/video/76979871"), Some("76979871".to_string()));
        assert!(is_soundcloud_url("https://soundcloud.com/artist/track-name"));
        assert!(!is_soundcloud_url("https://example.com/soundcloud.com"));
    }

    #[test]
    fn test_subtitle_formatting() {
        assert_eq!(fmt_ts(3_723_450, false), "01:02:03,450");
        assert_eq!(fmt_ts(3_723_450, true), "01:02:03.450");
        let sample = serde_json::json!({
            "events": [
                { "tStartMs": 1000, "dDurationMs": 2500, "segs": [{ "utf8": "Hello world" }] }
            ]
        });
        let srt = json3_to_subtitle(&sample, false);
        assert!(srt.contains("1\n00:00:01,000 --> 00:00:03,500\nHello world"));
        let vtt = json3_to_subtitle(&sample, true);
        assert!(vtt.starts_with("WEBVTT\n\n00:00:01.000 --> 00:00:03.500\nHello world"));
    }

    #[test]
    fn test_mediafire_link_extraction() {
        let html = r#"<div class="download_link"><a class="input popsok" aria-label="Download file" href="https://download1234.mediafire.com/xyz/test.zip" id="downloadButton">Download</a></div>"#;
        assert_eq!(
            extract_mediafire_direct_link(html),
            Some("https://download1234.mediafire.com/xyz/test.zip".to_string())
        );
    }

    #[test]
    fn test_replace_or_append_fmt_and_xml_cues() {
        let srv3 = "https://www.youtube.com/api/timedtext?v=abc&lang=ar&fmt=srv3";
        assert_eq!(
            replace_or_append_fmt(srv3, "json3"),
            "https://www.youtube.com/api/timedtext?v=abc&lang=ar&fmt=json3"
        );
        let plain = "https://www.youtube.com/api/timedtext?v=abc&lang=en";
        assert_eq!(
            replace_or_append_fmt(plain, "json3"),
            "https://www.youtube.com/api/timedtext?v=abc&lang=en&fmt=json3"
        );

        let xml = r#"<?xml version="1.0" encoding="utf-8"?><timedtext format="3"><body>
            <p t="79" d="5480"><s>يا</s><s t="121"> مساء</s></p>
            <p t="2589" d="2970" a="1">
            </p>
            <p t="2599" d="3000"><s>الفل &amp; الخير</s></p>
        </body></timedtext>"#;
        let cues = parse_timedtext_xml_cues(xml);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].start_ms, 79);
        assert_eq!(cues[0].text, "يا مساء");
        assert_eq!(cues[1].start_ms, 2599);
        assert_eq!(cues[1].text, "الفل & الخير");
    }
}
