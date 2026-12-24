//! Playlist Parsing, Subfolder Organization, Naming & Batch Enqueue Helpers
//!
//! Supports M3U/M3U8 item playlists, RSS/Podcast XML feeds, HTML link/media pages,
//! sanitized subfolder creation (`<Base>/<Playlist Title>/`), and zero-padded sequential naming
//! (`01 - Title.ext`).

use barqbeam_types::{MediaProtocol, PlaylistInfo, PlaylistItem};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::HashSet;
use url::Url;
use uuid::Uuid;

const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Sanitize a playlist title into a safe single directory component across Windows/macOS/Linux.
pub fn sanitize_folder_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if "/\\:*?\"<>|".contains(c) || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();

    let mut collapsed = String::with_capacity(cleaned.len());
    let mut prev_space = false;
    for ch in cleaned.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
        } else {
            collapsed.push(ch);
            prev_space = false;
        }
    }

    let trimmed = collapsed.trim_matches(|c: char| c == ' ' || c == '.');
    let mut out: String = trimmed.chars().take(120).collect();
    out = out.trim_end_matches(|c: char| c == ' ' || c == '.').to_string();

    if out.is_empty() {
        return "Playlist".to_string();
    }

    let upper = out.to_ascii_uppercase();
    if WINDOWS_RESERVED.contains(&upper.as_str()) {
        return format!("{}_Playlist", out);
    }

    out
}

/// Sanitize a playlist item's file stem (without extension).
pub fn sanitize_item_stem(raw: &str) -> String {
    let s = sanitize_folder_name(raw);
    if s.is_empty() {
        "item".to_string()
    } else {
        s
    }
}

/// Format an ordered filename for a playlist entry:
/// e.g. `01 - Intro to Rust.mp4` (or `001 - ...` if >= 100 items).
pub fn format_playlist_item_filename(
    one_based_idx: usize,
    total_items: usize,
    title: &str,
    ext: &str,
    prefix_index: bool,
) -> String {
    let stem = sanitize_item_stem(title);
    let clean_ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let final_ext = if clean_ext.is_empty() { "mp4" } else { clean_ext.as_str() };

    if prefix_index {
        let width = total_items.max(10).to_string().len().max(2);
        format!("{:0width$} - {}.{}", one_based_idx, stem, final_ext, width = width)
    } else {
        format!("{}.{}", stem, final_ext)
    }
}

/// Infer file extension from an explicit stream URL or protocol.
pub fn infer_extension_for_item(item: &PlaylistItem, audio_only: bool) -> String {
    if audio_only {
        if let Some(ref au) = item.audio_url {
            let lower = au.split('?').next().unwrap_or(au).to_ascii_lowercase();
            if lower.contains(".webm") || lower.contains("mime=audio/webm") || lower.contains("mime=audio%2fwebm") {
                return "webm".to_string();
            }
        }
        return "m4a".to_string();
    }
    if let Some(ref su) = item.stream_url {
        let path = su.split('?').next().unwrap_or(su).to_ascii_lowercase();
        for ext in ["mp4", "webm", "mkv", "mov", "m4a", "mp3", "opus", "flac", "wav", "zip", "pdf"] {
            if path.ends_with(&format!(".{}", ext)) {
                return ext.to_string();
            }
        }
    }
    "mp4".to_string()
}

fn resolve_relative_url(base: &str, rel: &str) -> String {
    if let Ok(b) = Url::parse(base) {
        if let Ok(u) = b.join(rel.trim()) {
            return u.to_string();
        }
    }
    rel.trim().to_string()
}

/// Check if an `.m3u` / `.m3u8` body looks like a multi-item channel/course playlist
/// rather than a single-video HLS media segment playlist.
pub fn is_item_m3u_playlist(content: &str) -> bool {
    let has_ts_segments = content.contains("#EXT-X-TARGETDURATION") || content.contains("#EXT-X-MEDIA-SEQUENCE");
    if has_ts_segments {
        return false;
    }
    let extinf_count = content.lines().filter(|l| l.trim_start().starts_with("#EXTINF:")).count();
    extinf_count >= 2 && !content.contains("#EXT-X-STREAM-INF")
}

/// Parse an M3U playlist (`#EXTM3U` / `#EXTINF:...`) into a `PlaylistInfo`.
pub fn parse_m3u_playlist(content: &str, source_url: &str) -> Option<PlaylistInfo> {
    if !is_item_m3u_playlist(content) {
        return None;
    }

    let mut playlist_title: Option<String> = None;
    let mut items = Vec::new();
    let mut next_title: Option<String> = None;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("#PLAYLIST:") {
            let t = rest.trim();
            if !t.is_empty() {
                playlist_title = Some(t.to_string());
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("#EXTINF:") {
            if let Some((_, name)) = rest.split_once(',') {
                let name = name.trim();
                if !name.is_empty() {
                    next_title = Some(name.to_string());
                }
            }
            continue;
        }
        if trimmed.starts_with('#') {
            continue;
        }

        let resolved = resolve_relative_url(source_url, trimmed);
        let fallback_name = resolved
            .split('/')
            .last()
            .and_then(|s| s.split('?').next())
            .filter(|s| !s.is_empty())
            .unwrap_or("Track")
            .to_string();
        let title = next_title.take().unwrap_or(fallback_name);
        let lower = resolved.split('?').next().unwrap_or(&resolved).to_ascii_lowercase();
        let protocol = if lower.ends_with(".m3u8") || lower.contains(".m3u8/") {
            Some(MediaProtocol::Hls)
        } else if lower.ends_with(".mpd") || lower.contains(".mpd/") {
            Some(MediaProtocol::Dash)
        } else {
            Some(MediaProtocol::Direct)
        };

        items.push(PlaylistItem {
            index: items.len(),
            title,
            page_url: resolved.clone(),
            stream_url: Some(resolved),
            audio_url: None,
            protocol,
            duration: None,
            thumbnail: None,
            estimated_size: None,
            headers: None,
            cookies: None,
        });
    }

    if items.is_empty() {
        return None;
    }

    let title = playlist_title.unwrap_or_else(|| "M3U Playlist".to_string());
    let subfolder_name = sanitize_folder_name(&title);
    Some(PlaylistInfo {
        id: Uuid::new_v4().to_string(),
        title,
        source_url: source_url.to_string(),
        items,
        subfolder_name,
        referrer: Some(source_url.to_string()),
        cookies: None,
        headers: None,
    })
}

/// Parse RSS / Podcast XML feeds (`<channel><item><enclosure .../></item></channel>`).
pub fn parse_rss_playlist(xml: &str, source_url: &str) -> Option<PlaylistInfo> {
    if !xml.contains("<rss") && !xml.contains("<feed") {
        return None;
    }

    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut channel_title: Option<String> = None;
    let mut in_item = false;
    let mut in_title = false;
    let mut cur_title: Option<String> = None;
    let mut cur_link: Option<String> = None;
    let mut cur_enclosure: Option<(String, Option<u64>)> = None;
    let mut in_link = false;
    let mut items = Vec::new();
    let mut buf = Vec::new();

    loop {
        let ev = reader.read_event_into(&mut buf);
        match ev {
            Ok(Event::Eof) => break,
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                let is_empty = matches!(ev, Ok(Event::Empty(_)));
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                let short = name.rsplit(':').next().unwrap_or(name.as_str());
                match short {
                    "item" | "entry" => {
                        in_item = true;
                        cur_title = None;
                        cur_link = None;
                        cur_enclosure = None;
                    }
                    "title" => in_title = true,
                    "link" => {
                        if in_item {
                            for a in e.attributes().flatten() {
                                if a.key.as_ref() == b"href" {
                                    cur_link = Some(String::from_utf8_lossy(&a.value).to_string());
                                }
                            }
                            if !is_empty {
                                in_link = true;
                            }
                        }
                    }
                    "enclosure" if in_item => {
                        let mut enc_url = None;
                        let mut enc_len = None;
                        for a in e.attributes().flatten() {
                            match a.key.as_ref() {
                                b"url" => enc_url = Some(String::from_utf8_lossy(&a.value).to_string()),
                                b"length" => {
                                    enc_len = String::from_utf8_lossy(&a.value).parse::<u64>().ok();
                                }
                                _ => {}
                            }
                        }
                        if let Some(u) = enc_url {
                            cur_enclosure = Some((resolve_relative_url(source_url, &u), enc_len));
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(ref t)) => {
                let text = t.unescape().unwrap_or_default().trim().to_string();
                if text.is_empty() {
                    continue;
                }
                if in_title {
                    if in_item {
                        cur_title = Some(text);
                    } else if channel_title.is_none() {
                        channel_title = Some(text);
                    }
                } else if in_link && in_item {
                    cur_link = Some(resolve_relative_url(source_url, &text));
                }
            }
            Ok(Event::End(ref e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                let short = name.rsplit(':').next().unwrap_or(name.as_str());
                match short {
                    "title" => in_title = false,
                    "link" => in_link = false,
                    "item" | "entry" => {
                        if in_item {
                            if let Some((enc_url, enc_size)) = cur_enclosure.take() {
                                let title = cur_title.take().unwrap_or_else(|| format!("Episode {}", items.len() + 1));
                                let page_url = cur_link.take().unwrap_or_else(|| enc_url.clone());
                                items.push(PlaylistItem {
                                    index: items.len(),
                                    title,
                                    page_url,
                                    stream_url: Some(enc_url),
                                    audio_url: None,
                                    protocol: Some(MediaProtocol::Direct),
                                    duration: None,
                                    thumbnail: None,
                                    estimated_size: enc_size,
                                    headers: None,
                                    cookies: None,
                                });
                            }
                        }
                        in_item = false;
                    }
                    _ => {}
                }
            }
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    if items.is_empty() {
        return None;
    }

    let title = channel_title.unwrap_or_else(|| "Podcast Feed".to_string());
    let subfolder_name = sanitize_folder_name(&title);
    Some(PlaylistInfo {
        id: Uuid::new_v4().to_string(),
        title,
        source_url: source_url.to_string(),
        items,
        subfolder_name,
        referrer: Some(source_url.to_string()),
        cookies: None,
        headers: None,
    })
}

/// Extract downloadable media `<a href>` / `<source src>` links from raw HTML pages.
pub fn parse_html_media_playlist(html: &str, page_url: &str) -> Option<PlaylistInfo> {
    let page_title = extract_html_tag(html, "title").unwrap_or_else(|| "Web Playlist".to_string());
    let mut items = Vec::new();
    let mut seen = HashSet::new();

    const EXTS: &[&str] = &[
        ".mp4", ".webm", ".mkv", ".mov", ".m4v", ".m3u8", ".mpd", ".mp3", ".m4a", ".flac", ".wav",
        ".ogg", ".opus",
    ];

    let mut pos = 0usize;
    let lower = html.to_ascii_lowercase();
    while let Some(rel) = lower[pos..].find("href=").or_else(|| lower[pos..].find("src=")) {
        let start = pos + rel;
        let eq = match lower[start..].find('=') {
            Some(i) => start + i + 1,
            None => break,
        };
        if eq >= html.len() {
            break;
        }
        let quote = html.as_bytes()[eq];
        if quote != b'"' && quote != b'\'' {
            pos = eq + 1;
            continue;
        }
        let val_start = eq + 1;
        let Some(val_end_rel) = html[val_start..].find(quote as char) else {
            break;
        };
        let raw_url = &html[val_start..val_start + val_end_rel];
        pos = val_start + val_end_rel + 1;

        let path_part = raw_url.split('?').next().unwrap_or(raw_url).to_ascii_lowercase();
        if !EXTS.iter().any(|e| path_part.ends_with(e)) {
            continue;
        }
        let resolved = resolve_relative_url(page_url, raw_url);
        if !seen.insert(resolved.clone()) {
            continue;
        }

        let name = resolved
            .split('/')
            .last()
            .and_then(|s| s.split('?').next())
            .and_then(|s| urlencoding::decode(s).ok())
            .map(|c| {
                let s = c.into_owned();
                let (stem, _) = crate::filename::split_stem_ext(&s);
                stem.to_string()
            })
            .unwrap_or_else(|| format!("Media {}", items.len() + 1));

        let protocol = if path_part.ends_with(".m3u8") {
            Some(MediaProtocol::Hls)
        } else if path_part.ends_with(".mpd") {
            Some(MediaProtocol::Dash)
        } else {
            Some(MediaProtocol::Direct)
        };

        items.push(PlaylistItem {
            index: items.len(),
            title: name,
            page_url: page_url.to_string(),
            stream_url: Some(resolved),
            audio_url: None,
            protocol,
            duration: None,
            thumbnail: None,
            estimated_size: None,
            headers: None,
            cookies: None,
        });
    }

    if items.len() < 2 {
        return None;
    }

    let subfolder_name = sanitize_folder_name(&page_title);
    Some(PlaylistInfo {
        id: Uuid::new_v4().to_string(),
        title: page_title,
        source_url: page_url.to_string(),
        items,
        subfolder_name,
        referrer: Some(page_url.to_string()),
        cookies: None,
        headers: None,
    })
}

fn extract_html_tag(html: &str, tag: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let open = format!("<{}", tag);
    let idx = lower.find(&open)?;
    let after_gt = html[idx..].find('>')? + idx + 1;
    let close = format!("</{}", tag);
    let end_rel = lower[after_gt..].find(&close)?;
    let title = html[after_gt..after_gt + end_rel].trim().to_string();
    if title.is_empty() {
        None
    } else {
        Some(title)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_folder_and_numbered_filename() {
        assert_eq!(sanitize_folder_name("CON"), "CON_Playlist");
        assert_eq!(
            sanitize_folder_name("  Rust Course: Part 1 / Intro?  "),
            "Rust Course Part 1 Intro"
        );
        assert_eq!(
            format_playlist_item_filename(1, 12, "Hello: World?", "mp4", true),
            "01 - Hello World.mp4"
        );
        assert_eq!(
            format_playlist_item_filename(5, 120, "Episode Five", "webm", true),
            "005 - Episode Five.webm"
        );
    }

    #[test]
    fn test_parse_m3u_and_rss_playlists() {
        let m3u = "#EXTM3U\n#PLAYLIST:Linux Basics\n#EXTINF:120,01 Shell Intro\nhttps://cdn.example.com/1.mp4\n#EXTINF:150,Permissions\nrel/2.m3u8\n";
        let pl = parse_m3u_playlist(m3u, "https://cdn.example.com/course/list.m3u").unwrap();
        assert_eq!(pl.title, "Linux Basics");
        assert_eq!(pl.items.len(), 2);
        assert_eq!(pl.items[1].stream_url.as_deref(), Some("https://cdn.example.com/course/rel/2.m3u8"));
        assert_eq!(pl.items[1].protocol, Some(MediaProtocol::Hls));

        let rss = r#"<rss><channel><title>Rust Talk</title>
            <item><title>Ep 1</title><enclosure url="https://pod.example.com/ep1.mp3" length="4096" type="audio/mpeg"/></item>
            <item><title>Ep 2</title><enclosure url="ep2.mp3" length="8192" type="audio/mpeg"/></item>
        </channel></rss>"#;
        let rpl = parse_rss_playlist(rss, "https://pod.example.com/feed.xml").unwrap();
        assert_eq!(rpl.title, "Rust Talk");
        assert_eq!(rpl.items.len(), 2);
        assert_eq!(rpl.items[1].stream_url.as_deref(), Some("https://pod.example.com/ep2.mp3"));
        assert_eq!(rpl.items[1].estimated_size, Some(8192));
    }
}
