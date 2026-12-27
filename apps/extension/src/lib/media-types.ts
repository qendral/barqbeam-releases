/**
 * Media detection types — mirrors barqbeam-types Rust structs.
 *
 * These types define the contract between:
 * - Content script (detects media)
 * - Background script (manages state)
 * - Desktop app (receives download requests)
 */

// ============================================================================
// Protocol & Variant Types
// ============================================================================

/** Protocol used to deliver the media stream */
export type MediaProtocol = 'direct' | 'hls' | 'dash';

/** A single quality/variant of a detected media stream */
export interface MediaVariant {
  /** URL of this variant's manifest or direct file */
  url: string;
  /** Human-readable label (e.g. "1080p", "720p", "1080p (VP9 + Opus)") */
  label: string;
  /** Width in pixels */
  width?: number;
  /** Height in pixels */
  height?: number;
  /** Bitrate in bits per second */
  bandwidth?: number;
  /** Codec string */
  codecs?: string;
  /** Whether this variant is audio-only */
  audio_only?: boolean;
  /** Estimated file size in bytes */
  estimated_size?: number;
  /** Companion audio stream URL for dual-track Pure-Rust remuxing */
  audio_url?: string;
  /** Companion audio codec */
  audio_codecs?: string;
  /** Container extension hint ('mp4' | 'webm' | 'm4a') */
  container?: string;
}

/** A selectable audio language / dubbed track for multi-language streams */
export interface AudioTrackOption {
  id: string;
  label: string;
  language?: string;
  is_default?: boolean;
  mp4_url?: string;
  webm_url?: string;
  bitrate?: number;
  estimated_size?: number;
}

/** Playlist item detected on webpage or parsed from feed */
export interface PlaylistItem {
  index: number;
  title: string;
  page_url: string;
  stream_url?: string;
  audio_url?: string;
  protocol?: MediaProtocol;
  duration?: number;
  thumbnail?: string;
  estimated_size?: number;
  headers?: Record<string, string>;
  cookies?: string;
}

/** Detected webpage / course / RSS playlist */
export interface PlaylistInfo {
  id: string;
  title: string;
  source_url: string;
  items: PlaylistItem[];
  subfolder_name?: string;
  referrer?: string;
  cookies?: string;
  headers?: Record<string, string>;
}

// ============================================================================
// Detected Media
// ============================================================================

/** A media stream detected on a webpage */
export interface DetectedMedia {
  /** Unique ID for this detection */
  id: string;
  /** Page URL where the media was found */
  page_url: string;
  /** Page title */
  page_title?: string;
  /** The master/top-level URL of the stream */
  master_url: string;
  /** Protocol (direct, hls, dash) */
  protocol: MediaProtocol;
  /** Available quality variants (empty for direct files before resolution) */
  variants: MediaVariant[];
  /** Selectable dubbed / multi-language audio tracks (when multiple exist) */
  audio_tracks?: AudioTrackOption[];
  /** Detected MIME type */
  mime_type?: string;
  /** Suggested filename */
  filename?: string;
  /** Duration in seconds */
  duration?: number;
  /** Thumbnail URL */
  thumbnail?: string;
  /** Browser cookies for authenticated streams */
  cookies?: string;
  /** HTTP referrer */
  referrer?: string;
  /** Captured HTTP request headers (`User-Agent`, `Origin`, `Referer`, `Authorization`) */
  headers?: Record<string, string>;
  /** The HTMLVideoElement position info (for overlay positioning) */
  element_rect?: DOMRect;
}

// ============================================================================
// Download Request/Response
// ============================================================================

/** Request from extension to download a media stream */
export interface MediaDownloadRequest {
  media: DetectedMedia;
  /** Index of chosen variant (undefined = best quality) */
  variant_index?: number;
  /** Companion audio URL override */
  audio_url?: string;
  /** Captured HTTP headers override */
  headers?: Record<string, string>;
  /** Desired output filename */
  output_filename?: string;
  /** Target queue ID */
  queue_id?: string;
  /** If true, start downloading immediately without opening confirmation dialog */
  direct_start?: boolean;
}

/** Response after initiating a media download */
export interface MediaDownloadResponse {
  success: boolean;
  download_id?: string;
  error?: string;
}

// ============================================================================
// Internal messages (content script ↔ background)
// ============================================================================

/** Sent from content script to background when media is detected */
export interface MediaDetectedMessage {
  type: 'media-detected';
  media: DetectedMedia;
}

/** Sent from content script to background to trigger download */
export interface MediaDownloadMessage {
  type: 'media-download';
  request: MediaDownloadRequest;
}

/** Sent from background to content script to acknowledge detection */
export interface MediaDetectedAck {
  type: 'media-detected-ack';
  id: string;
  success: boolean;
}

/** Union type for all media-related messages */
export type MediaMessage =
  | MediaDetectedMessage
  | MediaDownloadMessage
  | MediaDetectedAck;
