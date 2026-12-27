//! Media Stream Detection, Resolution, Decryption & Pure-Rust Muxing

pub mod clip;
pub mod dash;
pub mod hls;
pub mod hosters;
pub mod mega;
pub mod muxer;
pub mod pipeline;
pub mod sabr;
pub mod youtube;

use crate::error::BarqBeamError;
use barqbeam_types::{DetectedMedia, MediaProtocol, MediaVariant};

/// Range for stream-copy video/audio clipping (`From -> To`, seconds).
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct ClipRange {
    pub start_sec: f64,
    pub end_sec: Option<f64>,
}

impl ClipRange {
    pub fn from_options(
        start: Option<f64>,
        end: Option<f64>,
    ) -> Result<Option<Self>, BarqBeamError> {
        let s = start.unwrap_or(0.0);
        if !s.is_finite() || s < 0.0 {
            return Err(BarqBeamError::InvalidOperation(
                "Clip start time must be non-negative".to_string(),
            ));
        }
        if let Some(e) = end {
            if !e.is_finite() || e <= s + 0.05 {
                return Err(BarqBeamError::InvalidOperation(
                    "Clip end time must be greater than start time".to_string(),
                ));
            }
        }
        if s <= 0.0 && end.is_none() {
            return Ok(None);
        }
        Ok(Some(Self {
            start_sec: s,
            end_sec: end,
        }))
    }

    fn format_compact_time(secs: f64) -> String {
        let total = secs.max(0.0).floor() as u64;
        let h = total / 3600;
        let m = (total % 3600) / 60;
        let s = total % 60;
        if h > 0 {
            format!("{}h{:02}m{:02}s", h, m, s)
        } else {
            format!("{}m{:02}s", m, s)
        }
    }

    pub fn format_filename_tag(&self) -> String {
        let start_str = Self::format_compact_time(self.start_sec);
        match self.end_sec {
            Some(end) => format!("{}-{}", start_str, Self::format_compact_time(end)),
            None => format!("from {}", start_str),
        }
    }
}

/// Insert a Windows-safe ` [XmYYs-YmZZs]` clip tag before the filename extension.
pub fn apply_clip_suffix(filename: &str, clip: ClipRange) -> String {
    let tag = format!("[{}]", clip.format_filename_tag());
    if filename.contains(&tag) {
        return filename.to_string();
    }
    match filename.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 8 => {
            format!("{} {}.{}", stem, tag, ext)
        }
        _ => format!("{} {}", filename, tag),
    }
}

/// AES-128 CBC encryption metadata parsed from `#EXT-X-KEY`.
#[derive(Debug, Clone)]
pub struct MediaEncryptionKey {
    pub key_uri: String,
    pub iv: Option<[u8; 16]>,
    pub media_sequence: u64,
}

/// Rich segment descriptor shared across HLS (`.ts` / `fMP4` / `AES-128`) and DASH (`MPD`).
#[derive(Debug, Clone)]
pub struct MediaSegmentSpec {
    pub url: String,
    pub byte_range: Option<(u64, u64)>,
    pub init_url: Option<String>,
    pub init_byte_range: Option<(u64, u64)>,
    pub encryption: Option<MediaEncryptionKey>,
    pub start_sec: Option<f64>,
    pub duration_sec: Option<f64>,
}

impl MediaSegmentSpec {
    pub fn plain(url: String) -> Self {
        Self {
            url,
            byte_range: None,
            init_url: None,
            init_byte_range: None,
            encryption: None,
            start_sec: None,
            duration_sec: None,
        }
    }
}

/// Filter HLS/DASH segments overlapping `[clip.start_sec, clip.end_sec]` and return
/// `(kept_segments, first_kept_start_sec)`.
pub fn filter_segments_for_clip(
    specs: Vec<MediaSegmentSpec>,
    clip: ClipRange,
) -> Result<(Vec<MediaSegmentSpec>, f64), BarqBeamError> {
    let has_timing = specs
        .iter()
        .any(|s| s.start_sec.is_some() && s.duration_sec.is_some());
    if !has_timing {
        return Ok((specs, 0.0));
    }

    let first_init = specs
        .iter()
        .find_map(|s| s.init_url.clone().map(|u| (u, s.init_byte_range)));

    let end_limit = clip.end_sec.unwrap_or(f64::INFINITY);
    let mut kept: Vec<MediaSegmentSpec> = specs
        .into_iter()
        .filter(|s| match (s.start_sec, s.duration_sec) {
            (Some(seg_start), Some(seg_dur)) => {
                let seg_end = seg_start + seg_dur.max(0.001);
                seg_end > clip.start_sec && seg_start < end_limit
            }
            _ => true,
        })
        .collect();

    if kept.is_empty() {
        return Err(BarqBeamError::InvalidOperation(
            "Requested clip range is outside the media duration".to_string(),
        ));
    }

    if kept[0].init_url.is_none() {
        if let Some((u, r)) = first_init {
            kept[0].init_url = Some(u);
            kept[0].init_byte_range = r;
        }
    }

    let base_sec = kept[0].start_sec.unwrap_or(0.0);
    Ok((kept, base_sec))
}

/// Trait for protocol-specific media handlers.
#[async_trait::async_trait]
pub trait ProtocolHandler: Send + Sync {
    /// Parse a manifest URL and return available variants.
    async fn resolve_variants(
        &self,
        url: &str,
        headers: &[(String, String)],
    ) -> Result<Vec<MediaVariant>, BarqBeamError>;

    /// Given a chosen variant, return plain segment URLs (backwards-compatible API).
    async fn get_segment_urls(
        &self,
        variant: &MediaVariant,
        headers: &[(String, String)],
    ) -> Result<Vec<String>, BarqBeamError>;

    /// The protocol this handler supports.
    fn protocol(&self) -> MediaProtocol;
}

/// Resolves detected media into downloadable variants and rich segment plans.
pub struct MediaResolver {
    http_client: reqwest::Client,
}

impl MediaResolver {
    pub fn new(http_client: reqwest::Client) -> Self {
        Self { http_client }
    }

    pub async fn resolve(&self, media: &DetectedMedia) -> Result<Vec<MediaVariant>, BarqBeamError> {
        let headers = self.build_headers(media);

        match media.protocol {
            MediaProtocol::Direct => Ok(vec![MediaVariant {
                url: media.master_url.clone(),
                label: "Direct".to_string(),
                width: None,
                height: None,
                bandwidth: None,
                codecs: None,
                audio_only: false,
                estimated_size: None,
                audio_url: None,
                audio_codecs: None,
                container: None,
            }]),
            MediaProtocol::Hls => {
                let handler = hls::HlsHandler::new(self.http_client.clone());
                handler.resolve_variants(&media.master_url, &headers).await
            }
            MediaProtocol::Dash => {
                let handler = dash::DashHandler::new(self.http_client.clone());
                handler.resolve_variants(&media.master_url, &headers).await
            }
        }
    }

    pub async fn get_segments(
        &self,
        media: &DetectedMedia,
        variant: &MediaVariant,
    ) -> Result<Vec<String>, BarqBeamError> {
        let headers = self.build_headers(media);

        match media.protocol {
            MediaProtocol::Direct => Ok(vec![variant.url.clone()]),
            MediaProtocol::Hls => {
                let handler = hls::HlsHandler::new(self.http_client.clone());
                handler.get_segment_urls(variant, &headers).await
            }
            MediaProtocol::Dash => {
                let handler = dash::DashHandler::new(self.http_client.clone());
                handler.get_segment_urls(variant, &headers).await
            }
        }
    }

    /// Resolve rich segment plans (with init maps, byte ranges, and AES-128 keys)
    /// for both video and optional separate companion audio.
    pub async fn get_rich_segments_for_url(
        &self,
        protocol: MediaProtocol,
        playlist_or_variant: &MediaVariant,
        extra_headers: &[(String, String)],
    ) -> Result<Vec<MediaSegmentSpec>, BarqBeamError> {
        match protocol {
            MediaProtocol::Direct => Ok(vec![MediaSegmentSpec::plain(
                playlist_or_variant.url.clone(),
            )]),
            MediaProtocol::Hls => {
                let handler = hls::HlsHandler::new(self.http_client.clone());
                handler
                    .resolve_rich_segments(playlist_or_variant, extra_headers)
                    .await
            }
            MediaProtocol::Dash => {
                let handler = dash::DashHandler::new(self.http_client.clone());
                handler
                    .resolve_rich_segments(playlist_or_variant, extra_headers)
                    .await
            }
        }
    }

    pub fn build_headers(&self, media: &DetectedMedia) -> Vec<(String, String)> {
        let mut headers = Vec::new();
        if let Some(ref custom) = media.headers {
            for (k, v) in custom {
                headers.push((k.clone(), v.clone()));
            }
        }
        if let Some(ref cookies) = media.cookies {
            headers.push(("Cookie".to_string(), cookies.clone()));
        }
        if let Some(ref referrer) = media.referrer {
            headers.push(("Referer".to_string(), referrer.clone()));
        }
        headers
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_direct_protocol_returns_single_variant() {
        let media = DetectedMedia {
            id: "test".to_string(),
            page_url: "https://example.com".to_string(),
            page_title: None,
            master_url: "https://example.com/video.mp4".to_string(),
            protocol: MediaProtocol::Direct,
            variants: vec![],
            audio_tracks: vec![],
            mime_type: Some("video/mp4".to_string()),
            filename: Some("video.mp4".to_string()),
            duration: None,
            thumbnail: None,
            cookies: None,
            referrer: None,
            headers: None,
        };

        let resolver = MediaResolver::new(reqwest::Client::new());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let resolved = rt.block_on(resolver.resolve(&media));
        let variants = resolved.unwrap();
        assert_eq!(variants.len(), 1);
        assert_eq!(variants[0].url, "https://example.com/video.mp4");
    }

    #[test]
    fn test_clip_range_validation_and_suffix() {
        assert_eq!(ClipRange::from_options(None, None).unwrap(), None);
        assert_eq!(ClipRange::from_options(Some(0.0), None).unwrap(), None);
        assert!(ClipRange::from_options(Some(-1.0), None).is_err());
        assert!(ClipRange::from_options(Some(10.0), Some(10.0)).is_err());
        assert!(ClipRange::from_options(Some(20.0), Some(10.0)).is_err());

        let clip = ClipRange::from_options(Some(860.0), Some(1065.0))
            .unwrap()
            .unwrap();
        assert_eq!(clip.format_filename_tag(), "14m20s-17m45s");
        assert_eq!(
            apply_clip_suffix("My Video.mp4", clip),
            "My Video [14m20s-17m45s].mp4"
        );

        let open_end = ClipRange::from_options(Some(3661.0), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            apply_clip_suffix("Talk.m4a", open_end),
            "Talk [from 1h01m01s].m4a"
        );
    }

    #[test]
    fn test_filter_segments_for_clip_preserves_init_and_base() {
        let mut specs = Vec::new();
        for i in 0..5 {
            specs.push(MediaSegmentSpec {
                url: format!("https://example.com/seg_{}.m4s", i),
                byte_range: None,
                init_url: if i == 0 {
                    Some("https://example.com/init.mp4".to_string())
                } else {
                    None
                },
                init_byte_range: if i == 0 { Some((0, 600)) } else { None },
                encryption: None,
                start_sec: Some(i as f64 * 4.0),
                duration_sec: Some(4.0),
            });
        }
        let clip = ClipRange::from_options(Some(5.0), Some(13.0))
            .unwrap()
            .unwrap();
        let (kept, base) = filter_segments_for_clip(specs, clip).unwrap();
        assert_eq!(kept.len(), 3); // [4..8], [8..12], [12..16]
        assert!((base - 4.0).abs() < 1e-6);
        assert_eq!(
            kept[0].init_url.as_deref(),
            Some("https://example.com/init.mp4")
        );
        assert_eq!(kept[0].init_byte_range, Some((0, 600)));
        assert_eq!(kept[0].url, "https://example.com/seg_1.m4s");
    }
}
