//! HLS (HTTP Live Streaming) Protocol Handler
//!
//! Full M3U8 support:
//! - Master playlists with `#EXT-X-STREAM-INF` + `#EXT-X-MEDIA:TYPE=AUDIO` separate audio groups
//! - Media playlists with `#EXT-X-KEY:METHOD=AES-128`, `#EXT-X-MAP` (fMP4 init),
//!   `#EXT-X-BYTERANGE`, and `#EXT-X-MEDIA-SEQUENCE`

use crate::error::BarqBeamError;
use crate::media::{MediaEncryptionKey, MediaSegmentSpec, ProtocolHandler};
use barqbeam_types::{MediaProtocol, MediaVariant};
use std::collections::{HashMap, HashSet};
use url::Url;

pub struct HlsHandler {
    client: reqwest::Client,
}

impl HlsHandler {
    pub fn new(client: reqwest::Client) -> Self {
        Self { client }
    }

    async fn fetch_playlist(
        &self,
        url: &str,
        headers: &[(String, String)],
    ) -> Result<String, BarqBeamError> {
        let mut request = self.client.get(url);
        for (key, value) in headers {
            request = request.header(key.as_str(), value.as_str());
        }
        let response = request.send().await?;
        if !response.status().is_success() {
            return Err(BarqBeamError::ServerError {
                status: response.status().as_u16(),
                message: format!("Failed to fetch HLS playlist: {}", url),
            });
        }
        let text = response.text().await?;

        if !text.trim_start().starts_with("#EXTM3U") {
            return Err(BarqBeamError::InvalidOperation(format!(
                "URL does not contain a valid HLS playlist (got {} bytes)",
                text.len()
            )));
        }

        Ok(text)
    }

    fn is_master_playlist(content: &str) -> bool {
        content.contains("#EXT-X-STREAM-INF")
    }

    fn parse_master_playlist(content: &str, base_url: &Url) -> Vec<MediaVariant> {
        // First collect separate audio groups `#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="...",URI="..."`
        let mut audio_groups: HashMap<String, String> = HashMap::new();
        let mut audio_entries: Vec<(bool, Option<String>, String)> = Vec::new();
        let mut seen_audio_urls: HashSet<String> = HashSet::new();
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.starts_with("#EXT-X-MEDIA:") {
                let attrs = &line["#EXT-X-MEDIA:".len()..];
                let media_type = Self::parse_attribute(attrs, "TYPE").unwrap_or_default();
                if media_type.eq_ignore_ascii_case("AUDIO") {
                    if let (Some(group_id), Some(uri)) = (
                        Self::parse_attribute(attrs, "GROUP-ID"),
                        Self::parse_attribute(attrs, "URI"),
                    ) {
                        let resolved = Self::resolve_url(base_url, &uri);
                        let is_default = Self::parse_attribute(attrs, "DEFAULT")
                            .map(|v| v.eq_ignore_ascii_case("YES"))
                            .unwrap_or(false);
                        if is_default || !audio_groups.contains_key(&group_id) {
                            audio_groups.insert(group_id, resolved.clone());
                        }
                        if seen_audio_urls.insert(resolved.clone()) {
                            let name = Self::parse_attribute(attrs, "NAME");
                            audio_entries.push((is_default, name, resolved));
                        }
                    }
                }
            }
        }

        let mut variants = Vec::new();
        let lines: Vec<&str> = content.lines().collect();

        let mut i = 0;
        while i < lines.len() {
            let line = lines[i].trim();

            if line.starts_with("#EXT-X-STREAM-INF:") {
                let attrs = &line["#EXT-X-STREAM-INF:".len()..];
                let bandwidth = Self::parse_attribute(attrs, "BANDWIDTH")
                    .and_then(|v| v.parse::<u64>().ok());
                let (width, height) = Self::parse_resolution(attrs);
                let codecs = Self::parse_attribute(attrs, "CODECS");
                let audio_group = Self::parse_attribute(attrs, "AUDIO");
                let audio_url = audio_group.and_then(|g| audio_groups.get(&g).cloned());

                i += 1;
                while i < lines.len() {
                    let next = lines[i].trim();
                    if !next.is_empty() && !next.starts_with('#') {
                        let variant_url = Self::resolve_url(base_url, next);
                        let label = Self::build_label(width, height, bandwidth);

                        variants.push(MediaVariant {
                            url: variant_url,
                            label,
                            width,
                            height,
                            bandwidth,
                            codecs,
                            audio_only: width.is_none() && height.is_none(),
                            estimated_size: None,
                            audio_url,
                            audio_codecs: None,
                            container: Some("mp4".to_string()),
                        });
                        break;
                    }
                    i += 1;
                }
            }

            i += 1;
        }

        variants.sort_by(|a, b| b.bandwidth.unwrap_or(0).cmp(&a.bandwidth.unwrap_or(0)));

        // Append standalone audio-only variants from `#EXT-X-MEDIA:TYPE=AUDIO` (default first)
        audio_entries.sort_by_key(|(is_default, _, _)| std::cmp::Reverse(*is_default));
        for (idx, (_, name, audio_uri)) in audio_entries.into_iter().enumerate() {
            let label = match name {
                Some(ref n) if idx > 0 && !n.trim().is_empty() => {
                    format!("Audio M4A ({})", n.trim())
                }
                _ => "Audio M4A".to_string(),
            };
            variants.push(MediaVariant {
                url: audio_uri,
                label,
                width: None,
                height: None,
                bandwidth: None,
                codecs: None,
                audio_only: true,
                estimated_size: None,
                audio_url: None,
                audio_codecs: None,
                container: Some("m4a".to_string()),
            });
        }

        variants
    }

    fn parse_byterange(spec: &str, prev_end: Option<u64>) -> Option<(u64, u64)> {
        let trimmed = spec.trim().trim_matches('"');
        if let Some((len_s, off_s)) = trimmed.split_once('@') {
            let len: u64 = len_s.trim().parse().ok()?;
            let off: u64 = off_s.trim().parse().ok()?;
            if len == 0 {
                return None;
            }
            Some((off, off + len - 1))
        } else {
            let len: u64 = trimmed.parse().ok()?;
            if len == 0 {
                return None;
            }
            let off = prev_end.map(|e| e + 1).unwrap_or(0);
            Some((off, off + len - 1))
        }
    }

    fn parse_hex_iv(hex_str: &str) -> Option<[u8; 16]> {
        let cleaned = hex_str
            .trim()
            .trim_start_matches("0x")
            .trim_start_matches("0X");
        if cleaned.len() > 32 || cleaned.is_empty() {
            return None;
        }
        let padded = format!("{:0>32}", cleaned);
        let mut iv = [0u8; 16];
        for i in 0..16 {
            iv[i] = u8::from_str_radix(&padded[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(iv)
    }

    /// Build RFC 8216 default IV from big-endian 64-bit `media_sequence`.
    pub fn build_default_iv(media_sequence: u64) -> [u8; 16] {
        let mut iv = [0u8; 16];
        iv[8..16].copy_from_slice(&media_sequence.to_be_bytes());
        iv
    }

    /// Parse a media playlist into rich segment descriptors (`#EXT-X-KEY`, `#EXT-X-MAP`, `#EXT-X-BYTERANGE`, `#EXTINF`).
    pub fn parse_rich_media_playlist(content: &str, base_url: &Url) -> Vec<MediaSegmentSpec> {
        let mut segments = Vec::new();
        let mut media_sequence: u64 = 0;
        let mut current_key: Option<(String, Option<[u8; 16]>)> = None;
        let mut current_init: Option<(String, Option<(u64, u64)>)> = None;
        let mut next_byterange: Option<(u64, u64)> = None;
        let mut prev_range_end: Option<u64> = None;
        let mut pending_dur: Option<f64> = None;
        let mut cumulative_sec: f64 = 0.0;

        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }

            if let Some(extinf) = line.strip_prefix("#EXTINF:") {
                let dur_part = extinf.split(',').next().unwrap_or("").trim();
                pending_dur = dur_part
                    .parse::<f64>()
                    .ok()
                    .filter(|d| d.is_finite() && *d >= 0.0);
                continue;
            }

            if let Some(seq_str) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
                if let Ok(seq) = seq_str.trim().parse::<u64>() {
                    media_sequence = seq;
                }
                continue;
            }

            if let Some(attrs) = line.strip_prefix("#EXT-X-KEY:") {
                let method = Self::parse_attribute(attrs, "METHOD").unwrap_or_default();
                if method.eq_ignore_ascii_case("NONE") {
                    current_key = None;
                } else if method.eq_ignore_ascii_case("AES-128") {
                    if let Some(uri) = Self::parse_attribute(attrs, "URI") {
                        let iv = Self::parse_attribute(attrs, "IV")
                            .and_then(|s| Self::parse_hex_iv(&s));
                        current_key = Some((Self::resolve_url(base_url, &uri), iv));
                    }
                }
                continue;
            }

            if let Some(attrs) = line.strip_prefix("#EXT-X-MAP:") {
                if let Some(uri) = Self::parse_attribute(attrs, "URI") {
                    let br = Self::parse_attribute(attrs, "BYTERANGE")
                        .and_then(|s| Self::parse_byterange(&s, None));
                    current_init = Some((Self::resolve_url(base_url, &uri), br));
                }
                continue;
            }

            if let Some(br_spec) = line.strip_prefix("#EXT-X-BYTERANGE:") {
                if let Some((s, e)) = Self::parse_byterange(br_spec, prev_range_end) {
                    next_byterange = Some((s, e));
                    prev_range_end = Some(e);
                }
                continue;
            }

            if line.starts_with('#') {
                continue;
            }

            let seg_url = Self::resolve_url(base_url, line);
            let encryption = current_key.as_ref().map(|(uri, iv)| MediaEncryptionKey {
                key_uri: uri.clone(),
                iv: *iv,
                media_sequence,
            });
            let (init_url, init_byte_range) = match &current_init {
                Some((u, r)) => (Some(u.clone()), *r),
                None => (None, None),
            };
            let duration_sec = pending_dur.take();
            let start_sec = duration_sec.map(|d| {
                let s = cumulative_sec;
                cumulative_sec += d;
                s
            });

            segments.push(MediaSegmentSpec {
                url: seg_url,
                byte_range: next_byterange.take(),
                init_url,
                init_byte_range,
                encryption,
                start_sec,
                duration_sec,
            });
            media_sequence = media_sequence.saturating_add(1);
        }

        segments
    }

    fn parse_media_playlist(content: &str, base_url: &Url) -> Vec<String> {
        Self::parse_rich_media_playlist(content, base_url)
            .into_iter()
            .map(|s| s.url)
            .collect()
    }

    /// Fetch media playlist for a variant and return rich segment descriptors.
    pub async fn resolve_rich_segments(
        &self,
        variant: &MediaVariant,
        headers: &[(String, String)],
    ) -> Result<Vec<MediaSegmentSpec>, BarqBeamError> {
        let content = self.fetch_playlist(&variant.url, headers).await?;
        let base_url =
            Url::parse(&variant.url).map_err(|e| BarqBeamError::InvalidUrl(e.to_string()))?;

        if Self::is_master_playlist(&content) {
            let variants = Self::parse_master_playlist(&content, &base_url);
            if let Some(first) = variants.first() {
                let media_content = self.fetch_playlist(&first.url, headers).await?;
                let media_base =
                    Url::parse(&first.url).map_err(|e| BarqBeamError::InvalidUrl(e.to_string()))?;
                return Ok(Self::parse_rich_media_playlist(&media_content, &media_base));
            }
            return Err(BarqBeamError::InvalidOperation(
                "Empty HLS master playlist".to_string(),
            ));
        }

        Ok(Self::parse_rich_media_playlist(&content, &base_url))
    }

    fn resolve_url(base: &Url, relative: &str) -> String {
        if relative.starts_with("http://") || relative.starts_with("https://") {
            return relative.to_string();
        }
        base.join(relative)
            .map(|u| u.to_string())
            .unwrap_or_else(|_| relative.to_string())
    }

    fn parse_attribute(attrs: &str, name: &str) -> Option<String> {
        let search = format!("{}=", name);
        // Avoid matching partial suffix names like `AUDIO` inside `GROUP-ID` or `SUBTITLES`
        let mut search_from = 0usize;
        let idx = loop {
            let rel = attrs[search_from..].find(&search)?;
            let pos = search_from + rel;
            let prev_ok = pos == 0
                || attrs.as_bytes()[pos - 1] == b','
                || attrs.as_bytes()[pos - 1] == b' ';
            if prev_ok {
                break pos;
            }
            search_from = pos + search.len();
        };

        let rest = attrs[idx + search.len()..].trim_start();
        if let Some(stripped) = rest.strip_prefix('"') {
            let end_quote = stripped.find('"')?;
            Some(stripped[..end_quote].to_string())
        } else {
            let end = rest.find(',').unwrap_or(rest.len());
            Some(rest[..end].trim().to_string())
        }
    }

    fn parse_resolution(attrs: &str) -> (Option<u32>, Option<u32>) {
        if let Some(res) = Self::parse_attribute(attrs, "RESOLUTION") {
            let parts: Vec<&str> = res.split('x').collect();
            if parts.len() == 2 {
                let w = parts[0].trim().parse::<u32>().ok();
                let h = parts[1].trim().parse::<u32>().ok();
                return (w, h);
            }
        }
        (None, None)
    }

    fn build_label(width: Option<u32>, height: Option<u32>, bandwidth: Option<u64>) -> String {
        match (width, height) {
            (Some(_w), Some(h)) => format!("{}p", h),
            _ => match bandwidth {
                Some(bw) if bw >= 1_000_000 => format!("{:.1} Mbps", bw as f64 / 1_000_000.0),
                Some(bw) => format!("{} kbps", bw / 1000),
                None => "Default".to_string(),
            },
        }
    }
}

#[async_trait::async_trait]
impl ProtocolHandler for HlsHandler {
    fn protocol(&self) -> MediaProtocol {
        MediaProtocol::Hls
    }

    async fn resolve_variants(
        &self,
        url: &str,
        headers: &[(String, String)],
    ) -> Result<Vec<MediaVariant>, BarqBeamError> {
        let content = self.fetch_playlist(url, headers).await?;
        let base_url = Url::parse(url).map_err(|e| BarqBeamError::InvalidUrl(e.to_string()))?;

        if Self::is_master_playlist(&content) {
            Ok(Self::parse_master_playlist(&content, &base_url))
        } else {
            Ok(vec![MediaVariant {
                url: url.to_string(),
                label: "Default".to_string(),
                width: None,
                height: None,
                bandwidth: None,
                codecs: None,
                audio_only: false,
                estimated_size: None,
                audio_url: None,
                audio_codecs: None,
                container: Some("mp4".to_string()),
            }])
        }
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

    const MASTER_PLAYLIST: &str = r#"#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="aac",NAME="English",DEFAULT=YES,URI="audio/eng.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=1280000,RESOLUTION=1280x720,CODECS="avc1.4d401f,mp4a.40.2",AUDIO="aac"
720p.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2560000,RESOLUTION=1920x1080,CODECS="avc1.640028,mp4a.40.2",AUDIO="aac"
1080p.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=640000,RESOLUTION=640x360,CODECS="avc1.42c01e,mp4a.40.2"
360p.m3u8
"#;

    const RICH_PLAYLIST: &str = r#"#EXTM3U
#EXT-X-VERSION:7
#EXT-X-MEDIA-SEQUENCE:10
#EXT-X-MAP:URI="init.mp4",BYTERANGE="720@0"
#EXT-X-KEY:METHOD=AES-128,URI="https://keys.example.com/k.key",IV=0x0000000000000000000000000000000A
#EXTINF:4.0,
#EXT-X-BYTERANGE:1000@720
media.mp4
#EXTINF:4.0,
#EXT-X-BYTERANGE:1500
media.mp4
#EXT-X-ENDLIST
"#;

    #[test]
    fn test_is_master_playlist() {
        assert!(HlsHandler::is_master_playlist(MASTER_PLAYLIST));
        assert!(!HlsHandler::is_master_playlist(RICH_PLAYLIST));
    }

    #[test]
    fn test_parse_master_with_audio_group() {
        let base = Url::parse("https://example.com/stream/master.m3u8").unwrap();
        let variants = HlsHandler::parse_master_playlist(MASTER_PLAYLIST, &base);
        assert_eq!(variants.len(), 4);
        assert_eq!(variants[0].label, "1080p");
        assert_eq!(
            variants[0].audio_url.as_deref(),
            Some("https://example.com/stream/audio/eng.m3u8")
        );
        assert!(variants[2].audio_url.is_none());
        assert!(variants[3].audio_only);
        assert_eq!(variants[3].label, "Audio M4A");
        assert_eq!(variants[3].url, "https://example.com/stream/audio/eng.m3u8");
    }

    #[test]
    fn test_parse_rich_aes_map_byterange() {
        let base = Url::parse("https://example.com/hls/720p.m3u8").unwrap();
        let segs = HlsHandler::parse_rich_media_playlist(RICH_PLAYLIST, &base);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].byte_range, Some((720, 1719)));
        assert_eq!(segs[1].byte_range, Some((1720, 3219)));
        assert_eq!(segs[0].start_sec, Some(0.0));
        assert_eq!(segs[0].duration_sec, Some(4.0));
        assert_eq!(segs[1].start_sec, Some(4.0));
        assert_eq!(segs[1].duration_sec, Some(4.0));
        assert_eq!(
            segs[0].init_url.as_deref(),
            Some("https://example.com/hls/init.mp4")
        );
        assert_eq!(segs[0].init_byte_range, Some((0, 719)));
        assert_eq!(
            segs[0].encryption.as_ref().unwrap().key_uri,
            "https://keys.example.com/k.key"
        );
        assert_eq!(segs[0].encryption.as_ref().unwrap().iv.unwrap()[15], 0x0A);
    }

    #[test]
    fn test_build_label() {
        assert_eq!(HlsHandler::build_label(Some(1920), Some(1080), Some(5000000)), "1080p");
        assert_eq!(HlsHandler::build_label(None, None, Some(2560000)), "2.6 Mbps");
        assert_eq!(HlsHandler::build_label(None, None, Some(640000)), "640 kbps");
        assert_eq!(HlsHandler::build_label(None, None, None), "Default");
    }
}
