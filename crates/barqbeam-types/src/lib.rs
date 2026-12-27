//! Shared types for BarqBeam
//!
//! This crate contains all the shared data structures used across
//! the desktop app, CLI, and core library.

use chrono::{DateTime, NaiveTime, Utc, Weekday};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

// ============================================================================
// Download Types
// ============================================================================

/// Represents a single download task
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Download {
    pub id: Uuid,
    pub url: String,
    pub final_url: Option<String>,
    pub filename: String,
    pub destination: PathBuf,
    pub size: Option<u64>,
    pub downloaded: u64,
    pub status: DownloadStatus,
    pub segments: Vec<Segment>,
    pub queue_id: Uuid,
    pub category_id: Option<Uuid>,
    pub color: Option<String>,
    pub error: Option<String>,
    pub speed_limit: Option<u64>,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    /// Number of retry attempts made for this download
    #[serde(default)]
    pub retry_count: u32,
    /// Optional browser cookies for session-authenticated downloads
    /// Format: "name1=value1; name2=value2" (standard HTTP Cookie header format)
    #[serde(default)]
    pub cookies: Option<String>,
    /// Extra HTTP headers captured with the download (Referer, Origin, User-Agent, Authorization, etc.)
    #[serde(default)]
    pub headers: Option<std::collections::HashMap<String, String>>,
    /// Source webpage URL where this download/media was captured (for link refresh)
    #[serde(default)]
    pub page_url: Option<String>,
    /// Server ETag cached from probe/response for safe resume validation
    #[serde(default)]
    pub etag: Option<String>,
    /// Server Last-Modified header cached from probe/response
    #[serde(default)]
    pub last_modified: Option<String>,
    /// Whether the origin server advertised byte-range resume support
    #[serde(default)]
    pub supports_range: bool,
    /// Optional expected checksum (`sha256:...`, etc.)
    #[serde(default)]
    pub expected_hash: Option<String>,
    /// Optional computed checksum after completion
    #[serde(default)]
    pub computed_hash: Option<String>,
}

impl Download {
    pub fn new(url: String, destination: PathBuf, queue_id: Uuid) -> Self {
        let filename = url
            .rsplit('/')
            .next()
            .unwrap_or("download")
            .to_string();

        Self {
            id: Uuid::new_v4(),
            url,
            final_url: None,
            filename,
            destination,
            size: None,
            downloaded: 0,
            status: DownloadStatus::Pending,
            segments: Vec::new(),
            queue_id,
            category_id: None,
            color: None,
            error: None,
            speed_limit: None,
            created_at: Utc::now(),
            completed_at: None,
            retry_count: 0,
            cookies: None,
            headers: None,
            page_url: None,
            etag: None,
            last_modified: None,
            supports_range: false,
            expected_hash: None,
            computed_hash: None,
        }
    }

    pub fn progress(&self) -> f64 {
        match self.size {
            Some(size) if size > 0 => (self.downloaded as f64 / size as f64) * 100.0,
            _ => 0.0,
        }
    }
}

/// Status of a download
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadStatus {
    Pending,
    Downloading,
    Paused,
    Completed,
    Failed,
    Queued,
    Cancelled,
    Deleted,
    #[serde(rename = "expired_link")]
    ExpiredLink,
}

impl DownloadStatus {
    /// Canonical lowercase/snake_case string representation matching serde and SQLite.
    pub fn as_str(&self) -> &'static str {
        match self {
            DownloadStatus::Pending => "pending",
            DownloadStatus::Downloading => "downloading",
            DownloadStatus::Paused => "paused",
            DownloadStatus::Completed => "completed",
            DownloadStatus::Failed => "failed",
            DownloadStatus::Queued => "queued",
            DownloadStatus::Cancelled => "cancelled",
            DownloadStatus::Deleted => "deleted",
            DownloadStatus::ExpiredLink => "expired_link",
        }
    }
}

/// A segment of a multi-part download
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Segment {
    pub index: u32,
    pub start: u64,
    pub end: u64,
    pub downloaded: u64,
    pub complete: bool,
}

impl Segment {
    pub fn new(index: u32, start: u64, end: u64) -> Self {
        Self {
            index,
            start,
            end,
            downloaded: 0,
            complete: false,
        }
    }

    /// Get the total size of this segment in bytes
    /// Returns u64::MAX for unknown size segments (where end = u64::MAX)
    pub fn size(&self) -> u64 {
        if self.end == u64::MAX {
            u64::MAX
        } else {
            self.end - self.start + 1
        }
    }

    /// Check if this is an unknown size segment
    pub fn is_unknown_size(&self) -> bool {
        self.end == u64::MAX
    }

    pub fn progress(&self) -> f64 {
        if self.end == u64::MAX {
            0.0 // Cannot calculate progress for unknown size
        } else {
            (self.downloaded as f64 / self.size() as f64) * 100.0
        }
    }
}

// ============================================================================
// Queue Types
// ============================================================================

/// A download queue with scheduling and limits
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Queue {
    pub id: Uuid,
    pub name: String,
    pub color: String,
    pub icon: Option<String>,
    pub max_concurrent: u32,
    pub speed_limit: Option<u64>,
    /// Number of segments for downloads in this queue (None = use app settings)
    #[serde(default)]
    pub segment_count: Option<u32>,
    pub schedule: Option<Schedule>,
    pub post_action: PostAction,
    pub created_at: DateTime<Utc>,
}

impl Queue {
    pub fn new(name: String) -> Self {
        Self {
            id: Uuid::new_v4(),
            name,
            color: "#3b82f6".to_string(), // Default blue
            icon: None,
            max_concurrent: 2,
            speed_limit: None,
            segment_count: None,
            schedule: None,
            post_action: PostAction::None,
            created_at: Utc::now(),
        }
    }

    /// The default queue that always exists
    pub fn default_queue() -> Self {
        Self {
            id: Uuid::nil(),
            name: "Default".to_string(),
            color: "#3b82f6".to_string(),
            icon: None,
            max_concurrent: 4,
            speed_limit: None,
            segment_count: None,
            schedule: None,
            post_action: PostAction::None,
            created_at: Utc::now(),
        }
    }
}

/// Schedule for automatic queue start/stop
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Schedule {
    pub enabled: bool,
    pub start_time: Option<NaiveTime>,
    pub stop_time: Option<NaiveTime>,
    #[serde(with = "weekday_vec_serde")]
    pub days: Vec<Weekday>,
}

/// Custom serialization for Vec<Weekday> to/from lowercase string array
mod weekday_vec_serde {
    use chrono::Weekday;
    use serde::{self, Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(days: &[Weekday], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(Some(days.len()))?;
        for day in days {
            let day_str = match day {
                Weekday::Mon => "mon",
                Weekday::Tue => "tue",
                Weekday::Wed => "wed",
                Weekday::Thu => "thu",
                Weekday::Fri => "fri",
                Weekday::Sat => "sat",
                Weekday::Sun => "sun",
            };
            seq.serialize_element(day_str)?;
        }
        seq.end()
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<Weekday>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let strings: Vec<String> = Vec::deserialize(deserializer)?;
        let mut days = Vec::with_capacity(strings.len());
        for s in strings {
            let day = match s.to_lowercase().as_str() {
                "mon" | "monday" => Weekday::Mon,
                "tue" | "tuesday" => Weekday::Tue,
                "wed" | "wednesday" => Weekday::Wed,
                "thu" | "thursday" => Weekday::Thu,
                "fri" | "friday" => Weekday::Fri,
                "sat" | "saturday" => Weekday::Sat,
                "sun" | "sunday" => Weekday::Sun,
                other => {
                    return Err(serde::de::Error::custom(format!(
                        "Invalid weekday: {}",
                        other
                    )))
                }
            };
            days.push(day);
        }
        Ok(days)
    }
}

/// Action to perform after queue completes
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PostAction {
    #[default]
    None,
    Shutdown,
    Sleep,
    Hibernate,
    Notify,
    RunCommand(String),
}

/// Options for creating/updating a queue
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueueOptions {
    pub name: Option<String>,
    pub color: Option<String>,
    pub icon: Option<String>,
    pub max_concurrent: Option<u32>,
    pub speed_limit: Option<u64>,
    pub segment_count: Option<u32>,
    pub schedule: Option<Schedule>,
    pub post_action: Option<PostAction>,
}

// ============================================================================
// Settings Types
// ============================================================================

/// Application settings
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub default_download_path: PathBuf,
    pub max_concurrent_downloads: u32,
    pub default_segments: u32,
    pub global_speed_limit: Option<u64>,
    pub theme: Theme,
    pub dev_mode: bool,
    pub minimize_to_tray: bool,
    /// Windows-only: render the standalone download progress popup with a native Win32 window
    /// (~10-15 MB total RAM without spawning WebView2) instead of the HTML/WebView2 popup.
    #[serde(default)]
    pub native_progress_popup: bool,
    #[serde(default)]
    pub keep_awake_while_downloading: bool,
    #[serde(default)]
    pub clipboard_monitor: bool,
    #[serde(default)]
    pub auto_subfolder_by_domain: bool,
    pub start_on_boot: bool,
    pub browser_integration_port: u16,
    pub remember_last_path: bool,
    /// Maximum number of automatic retries for failed downloads
    pub max_retries: u32,
    /// Delay in seconds between retry attempts
    pub retry_delay_seconds: u32,
    /// Proxy configuration
    #[serde(default)]
    pub proxy: ProxySettings,
    /// Where in-progress segment/scratch files are written. See
    /// [`TempStorageSettings`]. Defaults to `auto`.
    #[serde(default)]
    pub temp_storage: TempStorageSettings,
    /// UI display language as a BCP-47 code (e.g. "en", "fa"). Desktop UI only;
    /// the CLI ignores it. Defaults to English.
    #[serde(default = "default_language")]
    pub language: String,
    /// UI font override key (see the desktop font registry). `None` means the
    /// font follows the active language's recommended default.
    #[serde(default)]
    pub font: Option<String>,
}

fn default_language() -> String {
    "en".to_string()
}

/// Proxy configuration
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProxySettings {
    /// Proxy mode: "none", "system", or "manual"
    #[serde(default = "default_proxy_mode")]
    pub mode: String,
    /// HTTP proxy URL (for manual mode)
    pub http_proxy: Option<String>,
    /// HTTPS proxy URL (for manual mode)
    pub https_proxy: Option<String>,
    /// Bypass proxy for these hosts (comma-separated)
    pub no_proxy: Option<String>,
    /// Proxy authentication username
    pub username: Option<String>,
    /// Proxy authentication password
    pub password: Option<String>,
}

fn default_proxy_mode() -> String {
    "system".to_string()
}

/// Where in-progress segment/scratch files are written while a download runs.
///
/// Segment data must land somewhere before the final file is assembled, and the
/// best location is a trade-off:
/// - the **destination** drive (a hidden `.barqbeam-cache` beside the final file)
///   keeps partial data on the same filesystem as the result. This avoids
///   filling the system disk on huge downloads and keeps the final merge on one
///   volume, but is slow when the destination is a slow drive such as an
///   external HDD (see issue #10).
/// - the **app data** directory (always on the system disk) is fast, but a very
///   large download can fill the system disk (see issue #7).
///
/// `mode` selects the policy; `custom_path` is only consulted for `"custom"`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TempStorageSettings {
    /// One of: `"auto"` (default), `"appdata"`, `"destination"`, `"custom"`.
    #[serde(default = "default_temp_mode")]
    pub mode: String,
    /// Folder used when `mode == "custom"`.
    #[serde(default)]
    pub custom_path: Option<PathBuf>,
}

fn default_temp_mode() -> String {
    "auto".to_string()
}

impl Default for TempStorageSettings {
    fn default() -> Self {
        Self {
            mode: default_temp_mode(),
            custom_path: None,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_download_path: dirs::download_dir()
                .map(|p| p.join("BarqBeam"))
                .unwrap_or_else(|| PathBuf::from(".")),
            max_concurrent_downloads: 4,
            default_segments: 4,
            global_speed_limit: None,
            theme: Theme::System,
            dev_mode: false,
            minimize_to_tray: true,
            native_progress_popup: true,
            keep_awake_while_downloading: false,
            clipboard_monitor: false,
            auto_subfolder_by_domain: false,
            start_on_boot: false,
            browser_integration_port: 7899,
            remember_last_path: true,
            max_retries: 5,
            retry_delay_seconds: 30,
            proxy: ProxySettings::default(),
            temp_storage: TempStorageSettings::default(),
            language: default_language(),
            font: None,
        }
    }
}

/// Theme setting
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    Light,
    Dark,
    #[default]
    System,
}

// ============================================================================
// Event Types
// ============================================================================

/// Events emitted by the core to the UI
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload")]
pub enum CoreEvent {
    DownloadProgress {
        id: Uuid,
        downloaded: u64,
        total: Option<u64>,
        speed: u64,
        eta: Option<u64>, // seconds
    },
    SegmentProgress {
        download_id: Uuid,
        segment_index: u32,
        downloaded: u64,
    },
    DownloadStatusChanged {
        id: Uuid,
        status: DownloadStatus,
        error: Option<String>,
    },
    DownloadAdded {
        download: Download,
    },
    DownloadUpdated {
        download: Download,
    },
    DownloadRemoved {
        id: Uuid,
    },
    QueueStarted {
        id: Uuid,
    },
    QueueCompleted {
        id: Uuid,
    },
    CredentialRequired {
        download_id: Uuid,
        domain: String,
        url: String,
        status_code: u16,
    },
    Error {
        message: String,
        context: Option<String>,
    },
}

// ============================================================================
// API Types
// ============================================================================

/// Information about a link (from probing)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkInfo {
    pub url: String,
    pub final_url: Option<String>,
    pub filename: String,
    pub size: Option<u64>,
    pub content_type: Option<String>,
    pub resumable: bool,
    pub error: Option<String>,
    /// Whether the URL requires authentication (401/403 detected during probe)
    #[serde(default)]
    pub requires_auth: bool,
}

// ============================================================================
// Site Credentials Types
// ============================================================================

/// Saved login credentials for a domain/site
/// Used to automatically authenticate when downloading from subscription-based sites
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiteCredential {
    pub id: Uuid,
    /// The domain pattern (e.g., "example.com", "*.example.com")
    pub domain: String,
    /// Protocol: "http", "https", "ftp", or "any"
    #[serde(default = "default_protocol")]
    pub protocol: String,
    /// Username for authentication
    pub username: String,
    /// Password for authentication
    pub password: String,
    /// Whether this credential is enabled
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// When this credential was created
    pub created_at: DateTime<Utc>,
    /// When this credential was last used
    pub last_used_at: Option<DateTime<Utc>>,
    /// Optional notes/description
    #[serde(default)]
    pub notes: Option<String>,
}

fn default_protocol() -> String {
    "any".to_string()
}

fn default_enabled() -> bool {
    true
}

impl SiteCredential {
    pub fn new(domain: String, username: String, password: String) -> Self {
        Self {
            id: Uuid::new_v4(),
            domain,
            protocol: "any".to_string(),
            username,
            password,
            enabled: true,
            created_at: Utc::now(),
            last_used_at: None,
            notes: None,
        }
    }
    
    /// Check if this credential matches a given URL
    pub fn matches_url(&self, url: &str) -> bool {
        if !self.enabled {
            return false;
        }
        
        // Parse the URL to extract domain and protocol
        let parsed = match url::Url::parse(url) {
            Ok(u) => u,
            Err(_) => return false,
        };
        
        let url_host = match parsed.host_str() {
            Some(h) => h.to_lowercase(),
            None => return false,
        };
        
        let url_scheme = parsed.scheme().to_lowercase();
        
        // Check protocol match
        if self.protocol != "any" {
            if self.protocol.to_lowercase() != url_scheme {
                return false;
            }
        }
        
        // Check domain match
        let domain = self.domain.to_lowercase();
        
        // Wildcard domain matching (e.g., "*.example.com")
        if domain.starts_with("*.") {
            let suffix = &domain[2..]; // Remove "*."
            return url_host == suffix || url_host.ends_with(&format!(".{}", suffix));
        }
        
        // Exact domain match (also match subdomains)
        url_host == domain || url_host.ends_with(&format!(".{}", domain))
    }
}

/// Event emitted when credentials are needed for a download
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CredentialRequest {
    /// The download ID that needs credentials
    pub download_id: Uuid,
    /// The domain that needs authentication
    pub domain: String,
    /// The full URL being downloaded
    pub url: String,
    /// HTTP status code that triggered the request (401, 403)
    pub status_code: u16,
}

/// Result of a batch import
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportResult {
    pub successful: Vec<Download>,
    pub failed: Vec<ImportError>,
}

/// Error during import
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportError {
    pub url: String,
    pub error: String,
}

// ============================================================================
// Media / Video Download Types
// ============================================================================

/// Protocol used to deliver the media stream
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaProtocol {
    /// Direct file URL (.mp4, .webm, etc.)
    Direct,
    /// HTTP Live Streaming (.m3u8)
    Hls,
    /// Dynamic Adaptive Streaming over HTTP (.mpd)
    Dash,
}

/// A single variant/quality of a detected media stream
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaVariant {
    /// URL of this variant's manifest or direct file
    pub url: String,
    /// Human-readable label (e.g. "1080p", "720p", "audio-only")
    pub label: String,
    /// Width in pixels (if video)
    pub width: Option<u32>,
    /// Height in pixels (if video)
    pub height: Option<u32>,
    /// Bitrate in bits per second
    pub bandwidth: Option<u64>,
    /// Codec string (e.g. "avc1.4d401f", "mp4a.40.2")
    pub codecs: Option<String>,
    /// Whether this variant is audio-only
    #[serde(default)]
    pub audio_only: bool,
    /// Estimated file size in bytes (if known)
    pub estimated_size: Option<u64>,
    /// Companion audio stream/playlist URL (for adaptive DASH/HLS/YouTube dual-track muxing)
    #[serde(default)]
    pub audio_url: Option<String>,
    /// Companion audio codec string
    #[serde(default)]
    pub audio_codecs: Option<String>,
    /// Output container hint (e.g. "mp4", "webm")
    #[serde(default)]
    pub container: Option<String>,
}

/// A selectable audio language / dubbed track for multi-language streams (e.g. YouTube)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioTrackOption {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub mp4_url: Option<String>,
    #[serde(default)]
    pub webm_url: Option<String>,
    #[serde(default)]
    pub bitrate: Option<u64>,
    #[serde(default)]
    pub estimated_size: Option<u64>,
}

/// A media stream detected on a webpage
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedMedia {
    /// Unique ID for this detection
    pub id: String,
    /// Page URL where the media was found
    pub page_url: String,
    /// Page title
    pub page_title: Option<String>,
    /// The master/top-level URL of the stream
    pub master_url: String,
    /// Protocol (direct, hls, dash)
    pub protocol: MediaProtocol,
    /// Available variants/qualities (empty for direct files)
    pub variants: Vec<MediaVariant>,
    /// Selectable audio / dubbed tracks (populated when multiple tracks exist)
    #[serde(default)]
    pub audio_tracks: Vec<AudioTrackOption>,
    /// Detected MIME type
    pub mime_type: Option<String>,
    /// Suggested filename
    pub filename: Option<String>,
    /// Duration in seconds (if known)
    pub duration: Option<f64>,
    /// Thumbnail URL (if available)
    pub thumbnail: Option<String>,
    /// Browser cookies for authenticated streams
    pub cookies: Option<String>,
    /// HTTP referrer
    pub referrer: Option<String>,
    /// Captured request headers (`User-Agent`, `Origin`, `Referer`, etc.)
    #[serde(default)]
    pub headers: Option<std::collections::HashMap<String, String>>,
}

/// Request from extension to download a media stream
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaDownloadRequest {
    /// The detected media info
    pub media: DetectedMedia,
    /// Index of chosen variant (None = best quality)
    pub variant_index: Option<usize>,
    /// Explicit companion audio stream URL for dual-track downloads
    #[serde(default)]
    pub audio_url: Option<String>,
    /// Optional explicit HTTP headers override
    #[serde(default)]
    pub headers: Option<std::collections::HashMap<String, String>>,
    /// Desired output filename (without extension)
    pub output_filename: Option<String>,
    /// Target queue ID
    pub queue_id: Option<Uuid>,
    /// If true, start downloading immediately without opening the New Download confirmation dialog.
    #[serde(default)]
    pub direct_start: bool,
}

/// Response after initiating a media download
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaDownloadResponse {
    pub success: bool,
    pub download_id: Option<Uuid>,
    pub error: Option<String>,
}

// ============================================================================
// Playlist Download Types
// ============================================================================

/// A single item within a detected/parsed media playlist.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistItem {
    /// Zero-based or display position index
    pub index: usize,
    /// Item title (used as filename stem)
    pub title: String,
    /// Webpage URL (used for JIT resolution or referer)
    pub page_url: String,
    /// Direct stream or manifest (.m3u8/.mpd/.mp4/.mp3) URL if already known
    #[serde(default)]
    pub stream_url: Option<String>,
    /// Optional companion audio URL (for dual-track items)
    #[serde(default)]
    pub audio_url: Option<String>,
    /// Media protocol if `stream_url` is set
    #[serde(default)]
    pub protocol: Option<MediaProtocol>,
    /// Duration in seconds (if known)
    #[serde(default)]
    pub duration: Option<f64>,
    /// Thumbnail URL (if known)
    #[serde(default)]
    pub thumbnail: Option<String>,
    /// Estimated total byte size (if known)
    #[serde(default)]
    pub estimated_size: Option<u64>,
    /// Per-item captured HTTP headers override
    #[serde(default)]
    pub headers: Option<std::collections::HashMap<String, String>>,
    /// Per-item cookies override
    #[serde(default)]
    pub cookies: Option<String>,
}

/// A full playlist detected on a webpage or parsed from M3U / RSS / HTML.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistInfo {
    /// Stable detection ID
    pub id: String,
    /// Human-readable playlist/course/feed title
    pub title: String,
    /// Source webpage or playlist URL
    pub source_url: String,
    /// Ordered list of items
    pub items: Vec<PlaylistItem>,
    /// Pre-sanitized folder name derived from `title`
    #[serde(default)]
    pub subfolder_name: String,
    /// Referrer URL
    #[serde(default)]
    pub referrer: Option<String>,
    /// Browser cookies
    #[serde(default)]
    pub cookies: Option<String>,
    /// Captured request headers
    #[serde(default)]
    pub headers: Option<std::collections::HashMap<String, String>>,
}

/// Request from extension to open the Playlist Download Dialog in BarqBeam.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShowPlaylistRequest {
    pub playlist: PlaylistInfo,
}

/// Submission payload from PlaylistDialog / CLI to enqueue a playlist.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistDownloadOptions {
    pub title: String,
    pub source_url: String,
    /// Base destination directory (when `None`, uses Settings::default_download_path)
    #[serde(default)]
    pub base_destination: Option<PathBuf>,
    /// Create a dedicated `<base_destination>/<sanitized title>` subfolder
    #[serde(default = "default_true_opt")]
    pub create_subfolder: bool,
    /// Prefix filenames with zero-padded sequence numbers (`01 - Title.ext`)
    #[serde(default = "default_true_opt")]
    pub prefix_index: bool,
    /// Preferred maximum vertical resolution (`1080`, `720`, `480`, etc.; None = Best)
    #[serde(default)]
    pub preferred_quality: Option<u32>,
    /// Download audio tracks only when available
    #[serde(default)]
    pub audio_only: bool,
    /// Start queue immediately vs queue for later
    #[serde(default = "default_true_opt")]
    pub start_immediately: bool,
    /// Target queue ID (None = default queue)
    #[serde(default)]
    pub queue_id: Option<Uuid>,
    #[serde(default)]
    pub cookies: Option<String>,
    #[serde(default)]
    pub headers: Option<std::collections::HashMap<String, String>>,
    /// Selected items to download
    pub items: Vec<PlaylistItem>,
}

fn default_true_opt() -> bool {
    true
}

/// Entry parsed remotely from an HTTP ZIP Central Directory without downloading the archive
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteZipEntry {
    pub index: usize,
    pub path: String,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub compression_method: u16,
    pub crc32: u32,
    pub local_header_offset: u64,
    pub is_encrypted: bool,
    pub supported: bool,
}

/// Result of inspecting a remote `.zip` URL via HTTP `Range`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteZipProbeInfo {
    pub url: String,
    pub archive_size: u64,
    pub filename: String,
    pub entries: Vec<RemoteZipEntry>,
    pub total_uncompressed_size: u64,
}

// ============================================================================
// BitTorrent Types
// ============================================================================

/// A single file entry inside a probed `.torrent` or resolved magnet link.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TorrentFileEntry {
    pub index: usize,
    pub path: String,
    pub size: u64,
}

/// Result of probing a `.torrent` file, URL, or `magnet:` link.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TorrentProbeInfo {
    pub info_hash: String,
    pub name: String,
    pub total_size: u64,
    pub files: Vec<TorrentFileEntry>,
    pub is_magnet: bool,
    pub metadata_resolved: bool,
}
