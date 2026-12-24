/**
 * Shared types for BarqBeam browser extension
 * These types match the barqbeam-types Rust crate for seamless integration
 */

// ============================================================================
// Download Types
// ============================================================================

export interface Download {
  id: string;
  url: string;
  final_url: string | null;
  filename: string;
  destination: string;
  size: number | null;
  downloaded: number;
  status: DownloadStatus;
  segments: Segment[];
  queue_id: string;
  category_id: string | null;
  color: string | null;
  error: string | null;
  speed_limit: number | null;
  speed?: number; // Current download speed (bytes/sec)
  created_at: string;
  completed_at: string | null;
  retry_count: number;
}

export type DownloadStatus =
  | 'pending'
  | 'downloading'
  | 'paused'
  | 'completed'
  | 'failed'
  | 'expired_link'
  | 'queued'
  | 'cancelled'
  | 'deleted';

export interface Segment {
  index: number;
  start: number;
  end: number;
  downloaded: number;
  complete: boolean;
}

// ============================================================================
// Queue Types
// ============================================================================

export interface Queue {
  id: string;
  name: string;
  color: string;
  icon: string | null;
  max_concurrent: number;
  speed_limit: number | null;
  segment_count: number | null;
  schedule: Schedule | null;
  post_action: PostAction;
  created_at: string;
}

export interface Schedule {
  enabled: boolean;
  start_time: string | null;
  stop_time: string | null;
  days: Weekday[];
}

export type Weekday = 'mon' | 'tue' | 'wed' | 'thu' | 'fri' | 'sat' | 'sun';

export type PostAction =
  | 'none'
  | 'shutdown'
  | 'sleep'
  | 'hibernate'
  | 'notify'
  | { runCommand: string };

// ============================================================================
// Settings Types
// ============================================================================

export interface Settings {
  default_download_path: string;
  max_concurrent_downloads: number;
  default_segments: number;
  global_speed_limit: number | null;
  theme: Theme;
  dev_mode: boolean;
  minimize_to_tray: boolean;
  start_on_boot: boolean;
  browser_integration_port: number;
  remember_last_path: boolean;
  max_retries: number;
  retry_delay_seconds: number;
}

export type Theme = 'light' | 'dark' | 'system';

// ============================================================================
// Link Types
// ============================================================================

export interface LinkInfo {
  url: string;
  final_url: string | null;
  filename: string;
  size: number | null;
  content_type: string | null;
  resumable: boolean;
  error: string | null;
}

// ============================================================================
// API Types (used by browser extension ↔ desktop app HTTP communication)
// ============================================================================

// ============================================================================
// Request/Response Types
// ============================================================================

export interface AddDownloadRequest {
  url: string;
  filename?: string;
  destination?: string;
  queue_id?: string;
  referrer?: string;
  cookies?: string;
  headers?: Record<string, string>;
}

export interface AddDownloadResponse {
  success: boolean;
  download?: Download;
  error?: string;
}

/** Request to show the single download dialog in the desktop app */
export interface ShowDialogRequest {
  url: string;
  referrer?: string;
  page_url?: string;
  filename?: string;
  cookies?: string;
  headers?: Record<string, string>;
}

/** Request to show the batch download dialog in the desktop app */
export interface ShowBatchDialogRequest {
  urls: string[];
  referrer?: string;
}

/** Response from show-dialog endpoints */
export interface ShowDialogResponse {
  success: boolean;
  error?: string;
}

export interface StatusResponse {
  connected: boolean;
  version: string;
  active_downloads: number;
  queues: number;
}

export interface DownloadProgressEvent {
  id: string;
  downloaded: number;
  total: number | null;
  speed: number;
  eta: number | null;
}

// ============================================================================
// Extension Storage Types
// ============================================================================

export interface ExtensionSettings {
  enabled: boolean;
  port: number;
  autoIntercept: boolean;
  interceptOnContentDisposition: boolean;
  skipPostDownloads: boolean;
  minInterceptSizeKb: number;
  autoWakeApp: boolean;
  detectPlaylists: boolean;
  clipboardMonitor: boolean;
  interceptPatterns: string[];
  disabledSites: string[];
  fallbackToBrowser: boolean;
  showNotifications: boolean;
  defaultQueueId: string | null;
  theme: 'light' | 'dark' | 'system';
  uiLanguage: 'auto' | 'en' | 'ar';
  imageInterceptMigrated?: boolean;
}

export const DEFAULT_EXTENSION_SETTINGS: ExtensionSettings = {
  enabled: true,
  port: 7899,
  autoIntercept: true,
  interceptOnContentDisposition: true,
  skipPostDownloads: true,
  minInterceptSizeKb: 0,
  autoWakeApp: true,
  detectPlaylists: true,
  clipboardMonitor: false,
  interceptPatterns: [
    '*.zip', '*.rar', '*.7z', '*.tar', '*.gz', '*.bz2', '*.xz',
    '*.exe', '*.msi', '*.dmg', '*.pkg', '*.deb', '*.rpm', '*.appimage', '*.apk',
    '*.mp4', '*.mkv', '*.avi', '*.mov', '*.webm', '*.m4v', '*.ts',
    '*.mp3', '*.flac', '*.wav', '*.m4a', '*.aac', '*.ogg', '*.opus',
    '*.pdf', '*.doc', '*.docx', '*.xls', '*.xlsx', '*.ppt', '*.pptx', '*.epub',
    '*.jpg', '*.jpeg', '*.png', '*.webp', '*.gif', '*.bmp', '*.svg', '*.avif', '*.tiff', '*.ico',
    '*.iso', '*.img', '*.bin', '*.torrent',
  ],
  disabledSites: [],
  fallbackToBrowser: true,
  showNotifications: true,
  defaultQueueId: null,
  theme: 'system',
  uiLanguage: 'auto',
  imageInterceptMigrated: true,
};

// ============================================================================
// Site Rule Types
// ============================================================================

export interface SiteRule {
  pattern: string;
  enabled: boolean;
  queueId?: string;
}
