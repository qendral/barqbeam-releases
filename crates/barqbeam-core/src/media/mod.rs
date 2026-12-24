//! Media Stream Detection, Resolution, Decryption & Pure-Rust Muxing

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
}

impl MediaSegmentSpec {
    pub fn plain(url: String) -> Self {
        Self {
            url,
            byte_range: None,
            init_url: None,
            init_byte_range: None,
            encryption: None,
        }
    }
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
        let variants = rt.block_on(resolver.resolve(&media)).unwrap();
        assert_eq!(variants.len(), 1);
        assert_eq!(variants[0].url, "https://example.com/video.mp4");
    }
}
