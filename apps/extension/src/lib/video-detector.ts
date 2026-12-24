/**
 * Video Detector — observes DOM for media elements and accepts
 * externally-detected stream URLs from the background script.
 *
 * Detection strategies:
 * 1. DOM scan: enumerate existing <video>, <audio>, <source> elements
 * 2. MutationObserver: watch for newly-added media elements
 * 3. External injection: accept URLs from background (via webRequest API)
 * 4. Media events: listen for loadedmetadata / canplay / playing
 *
 * Why no in-content-script network interception?
 * Content scripts run in an isolated JavaScript world. Hooking
 * window.fetch / XHR in the content script only intercepts our own
 * requests, NOT the page's JS. Background script's webRequest API
 * is used instead for reliable cross-world network monitoring.
 */

import type { DetectedMedia, MediaProtocol, MediaVariant } from './media-types';
import {
  StreamPairingEngine,
  type RawCapturedTrack,
  stripStreamingRangeParams,
  hasStreamingByteRange,
  isBrowserServiceWorkerMediaUrl,
  parseMetaEfg,
} from './stream-pairing';

// ============================================================================
// Constants
// ============================================================================

const DIRECT_VIDEO_EXT = /\.(mp4|webm|mkv|avi|mov|m4v|flv|wmv|ogv)(\?|#|$)/i;
const DIRECT_AUDIO_EXT = /\.(mp3|m4a|aac|ogg|opus|flac|wav)(\?|#|$)/i;
const HLS_PATTERN = /\.m3u8(\?|#|$)/i;
const DASH_PATTERN = /\.mpd(\?|#|$)/i;

/** Ad / tracking domains — never treat these as real media even if they match */
const AD_DOMAINS = /doubleclick\.net|googlesyndication|googleadservices|facebook\.com\/tr|analytics|adserver|adsystem|sabavision\.com|imasdk\.googleapis|moatads|serving-sys\.com/i;
/** Hidden startup codec probes / dummy test videos — never treat as user-watchable media */
const PROBE_MEDIA_PATTERN =
  /tiktok_web_login_static|ttwstatic\.com\/obj\/.*playback\d*\.mp4|(?:^|[/_-])(?:codec[_-]?test|hevc[_-]?test|av1[_-]?test|blank|empty|silent|spacer|dummy)\.(?:mp4|webm)/i;

const MEDIA_MIMES: Record<string, MediaProtocol> = {
  'application/vnd.apple.mpegurl': 'hls',
  'application/x-mpegurl': 'hls',
  'audio/mpegurl': 'hls',
  'audio/x-mpegurl': 'hls',
  'application/dash+xml': 'dash',
  'video/mp4': 'direct',
  'video/webm': 'direct',
  'video/ogg': 'direct',
  'audio/mpeg': 'direct',
  'audio/mp4': 'direct',
  'audio/ogg': 'direct',
  'audio/webm': 'direct',
};

/** Minimum video element dimensions to show overlay (supports vertical Reels/Shorts & small players) */
const MIN_WIDTH = 150;
const MIN_HEIGHT = 120;

/** Minimum duration in seconds — skip short clips / ads */
const MIN_DURATION = 2.5;

/** Data attribute used to tag video elements we've processed */
const VID_ATTR = 'data-barqbeam-vid';

// ============================================================================
// Classification Helpers
// ============================================================================

function classifyUrl(url: string): MediaProtocol | null {
  if (HLS_PATTERN.test(url)) return 'hls';
  if (DASH_PATTERN.test(url)) return 'dash';
  if (DIRECT_VIDEO_EXT.test(url)) return 'direct';
  if (DIRECT_AUDIO_EXT.test(url)) return 'direct';
  return null;
}

function classifyMime(mime: string): MediaProtocol | null {
  return MEDIA_MIMES[mime.toLowerCase().split(';')[0].trim()] ?? null;
}

function stableId(url: string): string {
  try {
    const clean = stripStreamingRangeParams(url);
    const u = new URL(clean);
    const keepKeys = [
      'itag',
      'id',
      'type',
      'ct',
      'sig',
      'v',
      'vid',
      'item_id',
      'video_id',
      'file',
      'key',
      'hash',
      'quality',
      'res',
      'mime',
    ];
    const kept: string[] = [];
    for (const k of keepKeys) {
      const val = u.searchParams.get(k);
      if (val !== null && val !== '') {
        kept.push(`${k}=${val}`);
      }
    }
    return kept.length > 0 ? `${u.origin}${u.pathname}?${kept.join('&')}` : `${u.origin}${u.pathname}`;
  } catch {
    return url;
  }
}

function suggestFilename(url: string): string | undefined {
  try {
    const pathname = new URL(url).pathname;
    // Walk backwards through path segments, skipping manifest names
    const parts = pathname.split('/').filter(Boolean);
    for (let i = parts.length - 1; i >= 0; i--) {
      const seg = decodeURIComponent(parts[i].split('?')[0]).toLowerCase();
      // Skip HLS/DASH manifest files — these are not meaningful filenames
      if (seg.endsWith('.m3u8') || seg.endsWith('.mpd') ||
          seg === 'master' || seg === 'index' || seg === 'playlist' ||
          seg === 'hls' || seg === 'dash' || !seg.includes('.')) {
        continue;
      }
      return decodeURIComponent(parts[i].split('?')[0]);
    }
  } catch {
    /* ignore */
  }
  return undefined;
}

const GENERIC_TITLE_RE =
  /^(?:facebook|instagram|tiktok|tiktok\s*-\s*make your day|reels?|watch|home|x|twitter|youtube|ok\.ru|vk\s*video|video|download|index|player|untitled|إعجاب|تعليق|مشاركة|متابعة|ريلز|فيديو|الرئيسية)$/i;

const AUDIO_OR_UI_NOISE_RE =
  /^(?:المقطع الصوتي الأصلي|الصوت الأصلي|صوت أصلي|original audio|original sound|audio|sound|follow|following|متابعة|أتابع|see translation|عرض الترجمة|more|المزيد|تسجيلات الإعجاب|liked by\b.*)$/i;

export function isGenericTitle(text?: string | null): boolean {
  const cleaned = (text || '').replace(/^\(\d+\+?\)\s*/, '').trim();
  if (cleaned.length < 4) return true;
  return GENERIC_TITLE_RE.test(cleaned) || AUDIO_OR_UI_NOISE_RE.test(cleaned);
}

function cleanTitleText(raw: string): string {
  let s = raw
    .replace(/\s+/g, ' ')
    .trim()
    .replace(/^\(\d+\+?\)\s*/, '')
    .replace(/\s*[•·|-]\s*(?:المقطع الصوتي الأصلي|الصوت الأصلي|صوت أصلي|original audio|original sound).*$/i, '')
    .replace(/\s*[-|·•]\s*(?:YouTube|Facebook|TikTok|Instagram|X|Twitter|OK\.RU|VK)\s*$/i, '')
    .trim();
  if (s.length > 90) {
    s = `${s.slice(0, 89).trimEnd()}…`;
  }
  return s;
}

export function buildSafeFilename(title: string | undefined, ext: string): string | undefined {
  if (!title || isGenericTitle(title)) return undefined;
  const stem = title
    .replace(/[/\\:*?"<>|\r\n\t]+/g, ' ')
    .replace(/\s+/g, ' ')
    .replace(/^[.\s]+|[.\s]+$/g, '')
    .slice(0, 80)
    .trim();
  if (!stem) return undefined;
  return `${stem}.${ext}`;
}

export function extractTitleForVideo(video?: HTMLVideoElement | null): string | undefined {
  if (video) {
    for (const attr of [video.getAttribute('title'), video.getAttribute('aria-label')]) {
      if (attr) {
        const cleaned = cleanTitleText(attr);
        if (
          !isGenericTitle(cleaned) &&
          !/^(?:video player|play|pause|mute|unmute|fullscreen|مشغل الفيديو)$/i.test(cleaned)
        ) {
          return cleaned;
        }
      }
    }

    let fallbackAncestor: HTMLElement | null = video.parentElement;
    for (let i = 0; i < 5 && fallbackAncestor?.parentElement; i++) {
      fallbackAncestor = fallbackAncestor.parentElement;
    }

    let container: Element | null = video.closest(
      '[role="dialog"], [role="article"], [data-e2e="recommend-list-item-container"], [data-e2e="browse-video"], article, [data-pagelet]',
    );
    if (!container) {
      let anc: HTMLElement | null = video.parentElement;
      let singleVideoContainer: HTMLElement | null = null;
      for (let i = 0; i < 12 && anc; i++) {
        const tag = anc.tagName;
        if (tag === 'MAIN' || tag === 'BODY' || anc.getAttribute('role') === 'main') {
          break;
        }
        if (anc.querySelectorAll('video').length <= 1) {
          singleVideoContainer = anc;
        } else {
          break;
        }
        anc = anc.parentElement;
      }
      container = singleVideoContainer || fallbackAncestor;
    }

    if (container) {
      const prioritySelectors = [
        '[data-ad-preview="message"], [data-ad-comet-preview="message"]',
        '[data-e2e="browse-video-desc"], [data-e2e="video-desc"], [data-e2e="new-desc-span"]',
        '[data-testid="tweetText"]',
        'h1, h2, h3, .video-title, [class*="video-title"], [class*="VideoTitle"]',
      ];
      for (const sel of prioritySelectors) {
        const el = container.querySelector(sel);
        if (el?.closest('a[href*="/audio/"], a[href*="/music/"]')) continue;
        const raw = el?.textContent;
        if (raw) {
          const cleaned = cleanTitleText(raw);
          if (!isGenericTitle(cleaned)) {
            return cleaned;
          }
        }
      }

      const host = location.hostname.toLowerCase();
      if (host.includes('instagram.com')) {
        const captionNodes = container.querySelectorAll('h1, span[dir="auto"], div[dir="auto"]');
        const capLimit = Math.min(captionNodes.length, 50);
        for (let i = 0; i < capLimit; i++) {
          const el = captionNodes[i] as HTMLElement;
          if (
            el.closest(
              'button, nav, header, [role="navigation"], [contenteditable="true"], [role="textbox"], form, a[href*="/audio/"], a[href*="/music/"]',
            )
          ) {
            continue;
          }
          const parentLink = el.closest('a[href]');
          if (parentLink && !parentLink.getAttribute('href')?.includes('/explore/tags/')) {
            continue;
          }
          const raw = el.textContent?.replace(/\s+/g, ' ').trim() || '';
          if (raw.length < 4 || raw.length > 180) continue;
          if (
            /^[\d.,:\sKkMmBb]+$/.test(raw) ||
            /^\d+\s*[smhdwy]$/i.test(raw) ||
            /^(?:منذ|قبل)\s+\d+/.test(raw)
          ) {
            continue;
          }
          const cleaned = cleanTitleText(raw);
          if (!isGenericTitle(cleaned)) {
            return cleaned;
          }
        }

        const reservedPaths = new Set([
          'reels',
          'reel',
          'p',
          'explore',
          'stories',
          'direct',
          'accounts',
          'audio',
        ]);
        let username: string | undefined;
        const userLinks = container.querySelectorAll('a[href^="/"]');
        const uLimit = Math.min(userLinks.length, 30);
        for (let i = 0; i < uLimit; i++) {
          const href = userLinks[i].getAttribute('href') || '';
          const m = href.match(/^\/([A-Za-z0-9._]{2,35})\/?$/);
          if (m && !reservedPaths.has(m[1].toLowerCase())) {
            username = m[1];
            break;
          }
        }
        const scHref =
          container.querySelector('a[href*="/reel/"], a[href*="/p/"]')?.getAttribute('href') || '';
        const scMatch =
          scHref.match(/\/(?:reel|reels|p)\/([A-Za-z0-9_-]{5,20})/) ||
          location.pathname.match(/\/(?:reel|reels|p)\/([A-Za-z0-9_-]{5,20})/);
        const shortcode = scMatch?.[1];
        if (username) {
          return shortcode ? `@${username} · ${shortcode}` : `@${username}`;
        }
        if (shortcode) {
          return `Instagram · ${shortcode}`;
        }
      } else if (host.includes('facebook.com') || host.includes('fb.com')) {
        const nodes = container.querySelectorAll('span[dir="auto"], div[dir="auto"]');
        const limit = Math.min(nodes.length, 40);
        let firstFallback: string | undefined;
        for (let i = 0; i < limit; i++) {
          const el = nodes[i] as HTMLElement;
          if (
            el.closest(
              'button, nav, [role="navigation"], [contenteditable="true"], [role="textbox"], form, a[href*="/audio/"], a[href*="/music/"]',
            )
          ) {
            continue;
          }
          const raw = el.textContent?.replace(/\s+/g, ' ').trim() || '';
          if (raw.length < 8 || raw.length > 180) continue;
          if (/^[\d.,:\sKkMmBb]+$/.test(raw) || /^\d+\s*[smhdwy]$/i.test(raw) || /^(?:منذ|قبل)\s+\d+/.test(raw)) {
            continue;
          }
          const cleaned = cleanTitleText(raw);
          if (isGenericTitle(cleaned)) continue;
          if (!firstFallback) firstFallback = cleaned;
          if (cleaned.length >= 16 && !el.closest('strong, h2, h3, h4')) {
            return cleaned;
          }
        }
        if (firstFallback) return firstFallback;

        const links = container.querySelectorAll('a[aria-label]');
        const linkLimit = Math.min(links.length, 20);
        for (let i = 0; i < linkLimit; i++) {
          if (links[i].closest('a[href*="/audio/"], a[href*="/music/"]')) continue;
          const label = links[i].getAttribute('aria-label')?.trim() || '';
          if (
            label.length >= 6 &&
            !/^(?:close|play|pause|mute|unmute|fullscreen|profile|more|share|like|comment|إغلاق|تشغيل|مشاركة|إعجاب|تعليق)$/i.test(label)
          ) {
            const cleaned = cleanTitleText(label);
            if (!isGenericTitle(cleaned)) return cleaned;
          }
        }

        const imgs = container.querySelectorAll('img[alt]');
        const imgLimit = Math.min(imgs.length, 15);
        for (let i = 0; i < imgLimit; i++) {
          const alt = imgs[i].getAttribute('alt')?.trim() || '';
          if (alt.length >= 10 && !/no photo description available/i.test(alt)) {
            const cleaned = cleanTitleText(alt);
            if (!isGenericTitle(cleaned)) return cleaned;
          }
        }
      }
    }
  }

  const ogTitle = document.querySelector('meta[property="og:title"]')?.getAttribute('content');
  if (ogTitle) {
    const cleaned = cleanTitleText(ogTitle);
    if (!isGenericTitle(cleaned)) return cleaned;
  }

  if (document.title) {
    const cleaned = cleanTitleText(document.title);
    if (!isGenericTitle(cleaned)) return cleaned;
    return cleaned || undefined;
  }

  return undefined;
}

function isVideoLargeEnough(el: HTMLVideoElement): boolean {
  const r = el.getBoundingClientRect();
  return r.width >= MIN_WIDTH && r.height >= MIN_HEIGHT;
}

/**
 * Detect if a video element is a thumbnail/preview — NOT the main player.
 * Thumbnail heuristics:
 * - `loop` attribute = auto-replaying preview
 * - `muted` + `autoplay` + small = hover/inline preview
 * - Very short known duration = preview clip
 *
 * NOTE: Many main video players use `muted + autoplay` to comply with
 * browser autoplay policies. We only flag muted+autoplay as thumbnail
 * when the video is ALSO small or has `loop`. Large muted+autoplay
 * videos are likely the main player that will be unmuted after
 * user interaction.
 */
function isThumbnailVideo(el: HTMLVideoElement): boolean {
  const r = el.getBoundingClientRect();
  const isSmall = r.width < MIN_WIDTH || r.height < MIN_HEIGHT;

  // Looping is NOT a thumbnail signal on its own (Facebook/Instagram/TikTok Reels all loop).
  // Only tiny looping clips are hover previews.
  if (el.loop && isSmall) return true;

  // Muted + autoplay + small = thumbnail preview
  // Large muted+autoplay videos are likely the main player (browser policy)
  if (el.muted && el.autoplay && isSmall) return true;

  // If we know the duration and it's extremely short, it's a preview
  if (el.duration && Number.isFinite(el.duration) && el.duration < 2) return true;

  return false;
}

// ============================================================================
// VideoDetector
// ============================================================================

export type OnMediaDetected = (media: DetectedMedia) => void;

export interface VideoDetectorOptions {
  /** Called when new media is detected */
  onDetected: OnMediaDetected;
  /** Minimum video duration in seconds (default: 8) */
  minDuration?: number;
  /** Whether to observe DOM mutations (default: true) */
  observeDOM?: boolean;
}

export class VideoDetector {
  private cb: OnMediaDetected;
  private minDur: number;
  private seen = new Set<string>();
  private observer: MutationObserver | null = null;
  private cleanups: Array<() => void> = [];
  private dead = false;

  /** All detected media keyed by ID — accessible for context menu lookups */
  readonly detected = new Map<string, DetectedMedia>();

  /** Stream URLs detected externally but not yet attached to a video element */
  private pendingStreams: Array<{ url: string; protocol: MediaProtocol; meta?: RawCapturedTrack }> = [];
  private pairingEngines = new Map<
    string,
    { engine: StreamPairingEngine; mediaId?: string; title?: string; duration?: number }
  >();
  private pairedMediaId: string | null = null;
  private pairedTitle: string | undefined = undefined;
  private pairedDuration: number | undefined = undefined;
  private pendingResolved: DetectedMedia | null = null;

  constructor(opts: VideoDetectorOptions) {
    this.cb = opts.onDetected;
    this.minDur = opts.minDuration ?? MIN_DURATION;
  }

  /** Start all detection strategies */
  start(): void {
    if (this.dead) return;

    // Strategy 1 + 2: Scan existing elements + observe new ones
    this.scanDOM();
    this.startObserver();
    this.startEventListeners();

    // Periodically re-check pending streams against visible videos
    const interval = setInterval(() => this.matchPendingStreams(), 2500);
    this.cleanups.push(() => clearInterval(interval));
  }

  /** Stop all detection and clean up */
  destroy(): void {
    this.dead = true;
    this.observer?.disconnect();
    this.observer = null;
    this.cleanups.forEach((fn) => fn());
    this.cleanups = [];
    this.seen.clear();
    this.detected.clear();
    this.pendingStreams = [];
  }

  /**
   * Inject a URL detected externally (e.g. via webRequest in background).
   * If a matching large video element exists, attaches to it immediately.
   * Otherwise the URL is queued and matched when a suitable video appears.
   *
   * The optional `protocol` parameter allows the caller (background script)
   * to pass the already-determined protocol, so URLs without obvious file
   * extensions (e.g. CDN endpoints) are still properly handled.
   */
  /** Clear detected state on SPA navigation */
  reset(): void {
    this.seen.clear();
    this.detected.clear();
    this.pendingStreams = [];
    this.pairingEngines.clear();
    this.pairedMediaId = null;
    this.pairedTitle = undefined;
    this.pairedDuration = undefined;
    this.pendingResolved = null;
    document.querySelectorAll(`[${VID_ATTR}]`).forEach((el) => el.removeAttribute(VID_ATTR));
  }

  /**
   * Inject adaptive track formats (e.g. from player `streamingData`, `videoplayback`, or Meta DASH/progressive).
   * Pairs video-only streams with matching audio streams via `StreamPairingEngine`.
   */
  injectAdaptiveTracks(tracks: RawCapturedTrack[], title?: string, duration?: number): void {
    if (this.dead || tracks.length === 0) return;
    if (title) this.pairedTitle = title;
    if (duration && Number.isFinite(duration)) this.pairedDuration = duration;

    const grouped = new Map<string, RawCapturedTrack[]>();
    for (const t of tracks) {
      if (!t?.url) continue;
      const efg = parseMetaEfg(t.url);
      const groupKey = efg?.videoId
        ? `fb:${efg.videoId}`
        : `paired:${window.location.origin}${window.location.pathname}`;
      let arr = grouped.get(groupKey);
      if (!arr) {
        arr = [];
        grouped.set(groupKey, arr);
      }
      arr.push(t);
    }

    for (const [groupKey, groupTracks] of grouped.entries()) {
      let group = this.pairingEngines.get(groupKey);
      if (!group) {
        group = { engine: new StreamPairingEngine() };
        this.pairingEngines.set(groupKey, group);
      }
      if (title) group.title = title;
      if (duration && Number.isFinite(duration)) group.duration = duration;

      let addedAny = false;
      for (const t of groupTracks) {
        if (group.engine.addTrack(t)) {
          addedAny = true;
        }
      }
      if (!addedAny && group.mediaId) continue;

      const targetId = group.mediaId || groupKey;
      const isFbGroup = groupKey.startsWith('fb:');
      const video = isFbGroup
        ? this.findVideoForFbGroup(targetId, group.engine.knownDuration)
        : this.findActiveVideoForAdaptive(group.mediaId);
      if (isFbGroup && !video) continue;
      const effectiveDur =
        group.duration ||
        this.pairedDuration ||
        (video?.duration && Number.isFinite(video.duration) ? video.duration : undefined);
      const variants: MediaVariant[] = group.engine.buildPairedVariants(effectiveDur);
      if (variants.length === 0) continue;

      const mediaId = group.mediaId || groupKey;
      group.mediaId = mediaId;
      this.pairedMediaId = mediaId;

      const firstVideo = variants.find((v) => !v.audio_only) || variants[0];
      const explicitCandidate =
        group.title && !isGenericTitle(group.title)
          ? cleanTitleText(group.title)
          : this.pairedTitle && !isGenericTitle(this.pairedTitle)
            ? cleanTitleText(this.pairedTitle)
            : undefined;
      const resolvedTitle = explicitCandidate || extractTitleForVideo(video);
      const media: DetectedMedia = {
        id: mediaId,
        page_url: window.location.href,
        page_title: resolvedTitle,
        master_url: firstVideo.url,
        protocol: 'direct',
        variants,
        filename: buildSafeFilename(resolvedTitle, firstVideo.container || 'mp4'),
        duration: effectiveDur,
        thumbnail:
          video?.poster && !video.poster.startsWith('data:') ? video.poster : undefined,
        referrer: document.referrer || window.location.href,
        element_rect: video?.getBoundingClientRect(),
      };

      if (video) {
        video.setAttribute(VID_ATTR, mediaId);
      }
      this.detected.set(mediaId, media);
      this.cb(media);
    }
  }

  /**
   * Facebook/Instagram: pick the <video> that really belongs to this CDN video id.
   * The CDN advertises the clip duration in `efg`; compare it with each element's duration so
   * prefetched neighbours (next Reel, other feed posts) never get attached to the wrong player.
   */
  private findVideoForFbGroup(mediaId: string, dur?: number): HTMLVideoElement | null {
    const tagged = document.querySelector(
      `[${VID_ATTR}="${CSS.escape(mediaId)}"]`,
    ) as HTMLVideoElement | null;
    if (tagged && tagged.isConnected) {
      if (
        dur &&
        Number.isFinite(tagged.duration) &&
        tagged.duration > 0 &&
        Math.abs(tagged.duration - dur) > 2.0
      ) {
        // Recycled <video> now playing a different Reel — clear stale tag and keep looking.
        tagged.removeAttribute(VID_ATTR);
      } else {
        return tagged;
      }
    }

    const videos = Array.from(document.querySelectorAll('video')) as HTMLVideoElement[];
    let best: HTMLVideoElement | null = null;
    let bestScore = -1;
    for (const el of videos) {
      const r = el.getBoundingClientRect();
      if (r.width < MIN_WIDTH || r.height < MIN_HEIGHT) continue;
      const known = Number.isFinite(el.duration) && el.duration > 0;
      const otherTag = el.getAttribute(VID_ATTR);
      if (otherTag && otherTag !== mediaId && otherTag.startsWith('fb:')) {
        const otherDur =
          this.pairingEngines.get(otherTag)?.engine.knownDuration ||
          this.detected.get(otherTag)?.duration;
        const stillMatchesOther =
          otherDur && known
            ? Math.abs(el.duration - otherDur) <= 2.0
            : !(known && dur && Math.abs(el.duration - dur) <= 1.6);
        if (stillMatchesOther) continue;
      }

      let score = 0;
      if (dur && known) {
        if (Math.abs(el.duration - dur) <= 1.6) score += 100;
        else continue; // known duration that does not match -> different video
      }
      if (!el.paused && el.readyState >= 2) score += 40;
      const inView = r.bottom > 0 && r.top < window.innerHeight && r.right > 0 && r.left < window.innerWidth;
      if (inView) {
        score += 20;
        const vh = document.documentElement.clientHeight || window.innerHeight || 1;
        const centerDist = Math.abs((r.top + r.bottom) / 2 - vh / 2);
        const closeness = Math.max(0, 1 - centerDist / (vh * 0.75));
        score += Math.round(closeness * 25);
      }
      if (!el.muted) score += 5;
      score += Math.min(10, (r.width * r.height) / 100000);
      if (score > bestScore) {
        bestScore = score;
        best = el;
      }
    }
    // Without a duration signal on either side, only trust a playing in-view player.
    if (best && !(dur && Number.isFinite(best.duration) && best.duration > 0) && bestScore < 60) {
      return null;
    }
    return best;
  }

  private findActiveVideoForAdaptive(existingMediaId?: string): HTMLVideoElement | null {
    if (existingMediaId) {
      const tagged = document.querySelector(
        `[${VID_ATTR}="${CSS.escape(existingMediaId)}"]`,
      ) as HTMLVideoElement | null;
      if (tagged) return tagged;
    }
    const videos = Array.from(document.querySelectorAll('video')) as HTMLVideoElement[];
    if (existingMediaId?.startsWith('fb:')) {
      const fbVid = existingMediaId.slice(3);
      for (const el of videos) {
        const container = el.closest('[role="article"], [data-pagelet]');
        if (container?.querySelector(`a[href*="${fbVid}"]`)) {
          return el;
        }
      }
    }
    const isInViewport = (el: HTMLVideoElement) => {
      const r = el.getBoundingClientRect();
      return (
        r.width >= MIN_WIDTH &&
        r.height >= MIN_HEIGHT &&
        r.bottom > 0 &&
        r.top < window.innerHeight &&
        r.right > 0 &&
        r.left < window.innerWidth
      );
    };
    const isFbMedia = Boolean(existingMediaId?.startsWith('fb:'));
    let playingFallback: HTMLVideoElement | null = null;
    for (const el of videos) {
      if (!el.paused && el.readyState >= 2 && !el.loop && isInViewport(el)) {
        const existingTag = el.getAttribute(VID_ATTR);
        if (!existingTag) return el;
        if (isFbMedia && existingTag.startsWith('fb:') && existingTag !== existingMediaId) continue;
        if (!playingFallback) playingFallback = el;
      }
    }
    if (playingFallback) return playingFallback;
    let bestUntagged: HTMLVideoElement | null = null;
    let bestUntaggedArea = 0;
    let bestVisible: HTMLVideoElement | null = null;
    let bestVisibleArea = 0;
    for (const el of videos) {
      if (el.loop || !isInViewport(el)) continue;
      const r = el.getBoundingClientRect();
      const area = r.width * r.height;
      const existingTag = el.getAttribute(VID_ATTR);
      if (!existingTag && area > bestUntaggedArea) {
        bestUntaggedArea = area;
        bestUntagged = el;
      }
      if (isFbMedia && existingTag && existingTag.startsWith('fb:') && existingTag !== existingMediaId) {
        continue;
      }
      if (area > bestVisibleArea) {
        bestVisibleArea = area;
        bestVisible = el;
      }
    }
    if (bestUntagged || bestVisible) return bestUntagged || bestVisible;
    if (isFbMedia) return this.findLargestUntaggedVideo();
    return this.findLargestUntaggedVideo() || this.findLargestVideoAnywhere();
  }

  /**
   * Inject fully resolved multi-variant media (e.g. YouTube InnerTube 1080p+Audio paired list).
   */
  injectResolvedMedia(resolved: DetectedMedia): void {
    if (this.dead) return;
    const video =
      (this.pairedMediaId
        ? (document.querySelector(`[${VID_ATTR}="${CSS.escape(this.pairedMediaId)}"]`) as HTMLVideoElement | null)
        : null) ||
      this.findLargestVideoAnywhere();

    const media: DetectedMedia = {
      ...resolved,
      page_url: window.location.href,
      referrer: resolved.referrer || window.location.href,
      element_rect: video?.getBoundingClientRect(),
    };

    if (video) {
      const prevVidAttr = video.getAttribute(VID_ATTR);
      if (prevVidAttr && prevVidAttr !== media.id) {
        this.detected.delete(prevVidAttr);
      }
      video.setAttribute(VID_ATTR, media.id);
      this.pendingResolved = null;
    } else {
      this.pendingResolved = media;
    }

    this.pairedMediaId = media.id;
    this.detected.set(media.id, media);
    this.seen.add(media.id);
    this.cb(media);
  }

  getDetectedById(id: string): DetectedMedia | null {
    return this.detected.get(id) || null;
  }

  private findLargestVideoAnywhere(): HTMLVideoElement | null {
    let best: HTMLVideoElement | null = null;
    let bestArea = 0;
    for (const v of document.querySelectorAll('video')) {
      const el = v as HTMLVideoElement;
      if (isThumbnailVideo(el)) continue;
      const r = el.getBoundingClientRect();
      const area = r.width * r.height;
      if (area > bestArea && r.width >= MIN_WIDTH && r.height >= MIN_HEIGHT) {
        bestArea = area;
        best = el;
      }
    }
    return best;
  }

  injectStreamUrl(
    url: string,
    protocol?: MediaProtocol,
    meta?: {
      mimeType?: string;
      contentLength?: number;
      title?: string;
      duration?: number;
      hasByteRange?: boolean;
    },
  ): void {
    if (this.dead) return;
    if (AD_DOMAINS.test(url) || PROBE_MEDIA_PATTERN.test(url)) return;
    // Ignore YouTube SABR chunk URLs (`sabr=1` / `ump=1`) — resolved natively via InnerTube instead
    if (/[?&](?:sabr|ump)=1\b/i.test(url)) return;

    // Adaptive CDN direct tracks (`videoplayback`, byte-range chunks, Meta `efg=`, `/DASH_`, or audio tracks) feed pairing engine
    const isRangeChunk = Boolean(meta?.hasByteRange) || hasStreamingByteRange(url);
    const isAdaptiveStream =
      url.includes('videoplayback') ||
      isRangeChunk ||
      parseMetaEfg(url) !== null ||
      /\/DASH_/i.test(url) ||
      Boolean(meta?.mimeType && meta.mimeType.toLowerCase().startsWith('audio/'));

    if (isAdaptiveStream && (!protocol || protocol === 'direct')) {
      let mime = meta?.mimeType;
      let clen = isRangeChunk ? undefined : meta?.contentLength;
      try {
        const u = new URL(url);
        mime = mime || u.searchParams.get('mime') || undefined;
        const cParam = u.searchParams.get('clen');
        if (!clen && cParam && !isRangeChunk) clen = parseInt(cParam, 10);
      } catch {
        /* ignore */
      }
      this.injectAdaptiveTracks(
        [{ url: stripStreamingRangeParams(url), mimeType: mime, contentLength: clen }],
        meta?.title,
        meta?.duration,
      );
      return;
    }

    // Use provided protocol, or try to classify from URL
    const proto = protocol || classifyUrl(url);
    const finalProto: MediaProtocol = proto || 'direct';

    const id = stableId(url);
    if (this.seen.has(id)) return;

    // 1. Prefer a visible <video> whose direct src matches this stream URL
    let video: HTMLVideoElement | null = null;
    for (const v of document.querySelectorAll('video')) {
      const el = v as HTMLVideoElement;
      const src = el.currentSrc || el.src;
      if (src && !src.startsWith('blob:') && !src.startsWith('data:')) {
        if (stableId(src) === id && isVideoLargeEnough(el)) {
          video = el;
          break;
        }
      }
    }

    // 2. Otherwise attach to largest untagged video
    if (!video) {
      video = this.findLargestUntaggedVideo();
    }

    // 3. Otherwise re-tag an actively playing in-viewport video (SPA scrolling like TikTok or embedded players)
    if (!video) {
      for (const v of document.querySelectorAll('video')) {
        const el = v as HTMLVideoElement;
        if (isThumbnailVideo(el) || !isVideoLargeEnough(el)) continue;
        const existingAttr = el.getAttribute(VID_ATTR);
        if (existingAttr && (existingAttr.startsWith('fb:') || existingAttr.startsWith('yt-'))) continue;
        const r = el.getBoundingClientRect();
        const inView = r.bottom > 0 && r.top < window.innerHeight && r.right > 0 && r.left < window.innerWidth;
        if (!el.paused && el.readyState >= 2 && inView) {
          video = el;
          break;
        }
      }
    }

    if (video) {
      this.seen.add(id);
      this.emitMediaForVideo(url, finalProto, video);
    } else {
      if (!this.pendingStreams.some((s) => stableId(s.url) === id)) {
        this.pendingStreams.push({ url, protocol: finalProto });
      }
    }
  }

  /**
   * Get DetectedMedia for the video element closest to given viewport point.
   * Used by right-click context menu.
   */
  getMediaNearPoint(x: number, y: number): DetectedMedia | null {
    // Check elements directly at the point
    const elements = document.elementsFromPoint(x, y);
    for (const el of elements) {
      const video =
        el instanceof HTMLVideoElement ? el : (el.closest?.('video') as HTMLVideoElement | null);
      if (video) {
        const attr = video.getAttribute(VID_ATTR);
        if (attr && this.detected.has(attr)) {
          return this.detected.get(attr)!;
        }
        // Check by URL match
        for (const media of this.detected.values()) {
          if (this.videoMatchesMedia(video, media)) return media;
        }
      }
    }

    // Fallback: nearest large video within 500px
    let bestMedia: DetectedMedia | null = null;
    let bestDist = Infinity;
    for (const v of document.querySelectorAll('video')) {
      const rect = v.getBoundingClientRect();
      const cx = rect.left + rect.width / 2;
      const cy = rect.top + rect.height / 2;
      const dist = Math.hypot(x - cx, y - cy);
      if (dist < bestDist && dist < 500) {
        for (const media of this.detected.values()) {
          if (this.videoMatchesMedia(v as HTMLVideoElement, media)) {
            bestDist = dist;
            bestMedia = media;
            break;
          }
        }
      }
    }
    return bestMedia;
  }

  /**
   * Get any detected media — returns the first detected item.
   * Useful as a fallback for context menu when point matching fails.
   */
  getAnyDetectedMedia(): DetectedMedia | null {
    for (const media of this.detected.values()) {
      return media;
    }
    return null;
  }

  // --------------------------------------------------------------------------
  // DOM Scanning
  // --------------------------------------------------------------------------

  private scanDOM(): void {
    document.querySelectorAll('video').forEach((v) => {
      this.processVideoElement(v as HTMLVideoElement);
    });
    document.querySelectorAll('audio').forEach((a) => {
      this.processAudioElement(a as HTMLAudioElement);
    });
    document.querySelectorAll('source').forEach((s) => {
      const src = (s as HTMLSourceElement).src;
      const type = (s as HTMLSourceElement).type;
      if (src) this.processMediaUrl(src, type || undefined);
    });
  }

  private startObserver(): void {
    this.observer = new MutationObserver((mutations) => {
      for (const m of mutations) {
        for (const node of m.addedNodes) {
          if (node.nodeType !== Node.ELEMENT_NODE) continue;
          const el = node as Element;
          if (el.tagName === 'VIDEO') this.processVideoElement(el as HTMLVideoElement);
          else if (el.tagName === 'AUDIO') this.processAudioElement(el as HTMLAudioElement);
          else if (el.tagName === 'SOURCE') {
            const src = (el as HTMLSourceElement).src;
            if (src) this.processMediaUrl(src, (el as HTMLSourceElement).type || undefined);
          }
          el.querySelectorAll?.('video')?.forEach((v) =>
            this.processVideoElement(v as HTMLVideoElement),
          );
          el.querySelectorAll?.('audio')?.forEach((a) =>
            this.processAudioElement(a as HTMLAudioElement),
          );
        }
        if (
          m.type === 'attributes' &&
          m.target instanceof HTMLVideoElement &&
          m.attributeName === 'src'
        ) {
          this.processVideoElement(m.target);
        }
      }
    });
    this.observer.observe(document.documentElement, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ['src'],
    });
  }

  private startEventListeners(): void {
    const handler = (e: Event) => {
      if (e.target instanceof HTMLVideoElement) this.processVideoElement(e.target);
      else if (e.target instanceof HTMLAudioElement) this.processAudioElement(e.target);
    };
    const durationChangeHandler = (e: Event) => {
      if (!(e.target instanceof HTMLVideoElement)) return;
      const video = e.target;
      const attr = video.getAttribute(VID_ATTR);
      if (attr) {
        const prev = this.detected.get(attr);
        if (
          prev?.duration &&
          Number.isFinite(video.duration) &&
          video.duration > 0 &&
          Math.abs(video.duration - prev.duration) > 1.8
        ) {
          video.removeAttribute(VID_ATTR);
          this.matchPendingStreams();
        }
      }
      this.processVideoElement(video);
    };
    const emptiedHandler = (e: Event) => {
      if (!(e.target instanceof HTMLVideoElement)) return;
      const video = e.target;
      const attr = video.getAttribute(VID_ATTR);
      if (attr && !attr.startsWith('fb:') && !attr.startsWith('yt-')) {
        video.removeAttribute(VID_ATTR);
        this.detected.delete(attr);
      }
    };
    document.addEventListener('loadedmetadata', handler, true);
    document.addEventListener('canplay', handler, true);
    document.addEventListener('playing', handler, true);
    document.addEventListener('durationchange', durationChangeHandler, true);
    document.addEventListener('emptied', emptiedHandler, true);
    this.cleanups.push(() => {
      document.removeEventListener('loadedmetadata', handler, true);
      document.removeEventListener('canplay', handler, true);
      document.removeEventListener('playing', handler, true);
      document.removeEventListener('durationchange', durationChangeHandler, true);
      document.removeEventListener('emptied', emptiedHandler, true);
    });
  }

  // --------------------------------------------------------------------------
  // Element Processing
  // --------------------------------------------------------------------------

  private processVideoElement(video: HTMLVideoElement): void {
    // Skip thumbnail/preview videos (loop, muted+autoplay, etc.)
    if (isThumbnailVideo(video)) return;

    // Must be large enough to be a real player (skip small thumbnails)
    if (!isVideoLargeEnough(video)) return;

    const url = video.currentSrc || video.src;

    // blob: or data: URLs — these come from MediaSource API (HLS/DASH players).
    // The actual stream URL was fetched by the page's JS and caught by webRequest.
    // Try to match this video element with a pending stream from background.
    if (!url || url.startsWith('blob:') || url.startsWith('data:')) {
      // First check <source> children for real URLs
      let foundSrc = false;
      for (const source of video.querySelectorAll('source')) {
        const src = (source as HTMLSourceElement).src;
        if (src && !src.startsWith('blob:') && !src.startsWith('data:')) {
          this.processMediaUrl(src, (source as HTMLSourceElement).type || undefined, video);
          foundSrc = true;
        }
      }
      // If no real source found, try matching with a webRequest-detected stream
      if (!foundSrc) {
        this.tryMatchPendingStream(video);
      }
      return;
    }

    // Filter short clips (ads, previews)
    if (video.duration && Number.isFinite(video.duration) && video.duration < this.minDur) {
      return;
    }

    this.processMediaUrl(url, undefined, video);
  }

  private processAudioElement(audio: HTMLAudioElement): void {
    const url = audio.currentSrc || audio.src;
    if (!url || url.startsWith('blob:') || url.startsWith('data:')) return;
    this.processMediaUrl(url);
  }

  // --------------------------------------------------------------------------
  // Core URL Processing
  // --------------------------------------------------------------------------

  private processMediaUrl(
    url: string,
    mimeType?: string,
    video?: HTMLVideoElement,
  ): void {
    if (this.dead) return;
    // Skip ad/tracking domains, hidden probe videos & browser Service-Worker virtual streams
    if (
      AD_DOMAINS.test(url) ||
      PROBE_MEDIA_PATTERN.test(url) ||
      isBrowserServiceWorkerMediaUrl(url)
    ) {
      return;
    }
    url = stripStreamingRangeParams(url);

    let protocol = classifyUrl(url);
    if (!protocol && mimeType) protocol = classifyMime(mimeType);
    if (!protocol) return;

    const id = stableId(url);
    if (this.seen.has(id)) return;
    this.seen.add(id);

    if (video) {
      this.emitMediaForVideo(url, protocol, video);
    } else {
      const media: DetectedMedia = {
        id,
        page_url: window.location.href,
        page_title: document.title || undefined,
        master_url: url,
        protocol,
        variants: [],
        mime_type: mimeType,
        filename: suggestFilename(url),
        referrer: document.referrer || window.location.href,
      };
      this.detected.set(id, media);
      this.cb(media);
    }
  }

  private emitMediaForVideo(
    url: string,
    protocol: MediaProtocol,
    video: HTMLVideoElement,
  ): void {
    const id = stableId(url);
    const ext = (() => {
      try {
        const p = new URL(url).pathname.toLowerCase();
        const m = p.match(/\.(mp4|webm|mkv|mov|m4v|flv|mp3|m4a|opus|aac|ogg)$/);
        return m ? m[1] : 'mp4';
      } catch {
        return 'mp4';
      }
    })();
    const vh = video.videoHeight && video.videoHeight >= 144 ? video.videoHeight : undefined;
    const vw = video.videoWidth && video.videoWidth >= 144 ? video.videoWidth : undefined;
    const directVariants: MediaVariant[] =
      protocol === 'direct'
        ? [
            {
              url,
              label: vh ? `${vh}p ${ext.toUpperCase()}` : `Video ${ext.toUpperCase()}`,
              width: vw,
              height: vh,
              audio_only: false,
              container: ext === 'webm' ? 'webm' : 'mp4',
            },
          ]
        : [];

    const resolvedTitle = extractTitleForVideo(video);
    const media: DetectedMedia = {
      id,
      page_url: window.location.href,
      page_title: resolvedTitle,
      master_url: url,
      protocol,
      variants: directVariants,
      filename: buildSafeFilename(resolvedTitle, ext) || suggestFilename(url),
      duration:
        video.duration && Number.isFinite(video.duration) ? video.duration : undefined,
      thumbnail:
        video.poster && !video.poster.startsWith('data:') ? video.poster : undefined,
      referrer: document.referrer || window.location.href,
      element_rect: video.getBoundingClientRect(),
    };
    const prevAttr = video.getAttribute(VID_ATTR);
    if (prevAttr && prevAttr !== id) {
      this.detected.delete(prevAttr);
    }
    video.setAttribute(VID_ATTR, id);
    this.detected.set(id, media);
    this.cb(media);
  }

  // --------------------------------------------------------------------------
  // Pending Stream Matching
  // --------------------------------------------------------------------------

  private tryMatchPendingStream(video: HTMLVideoElement): void {
    if (this.pendingStreams.length === 0) return;
    if (!isVideoLargeEnough(video)) return;
    if (video.getAttribute(VID_ATTR)) return;

    const stream = this.pendingStreams.shift()!;
    const id = stableId(stream.url);
    if (this.seen.has(id)) return;
    this.seen.add(id);
    this.emitMediaForVideo(stream.url, stream.protocol, video);
  }

  private matchPendingStreams(): void {
    for (const [key, g] of this.pairingEngines) {
      if (key.startsWith('fb:') && !g.mediaId) {
        this.injectAdaptiveTracks(g.engine.snapshotTracks());
      }
    }
    if (this.pendingResolved) {
      const video = this.findLargestVideoAnywhere();
      if (video && !video.getAttribute(VID_ATTR)) {
        const media = this.pendingResolved;
        this.pendingResolved = null;
        this.injectResolvedMedia(media);
      }
    }
    if (this.pendingStreams.length === 0) return;
    const video = this.findLargestUntaggedVideo();
    if (!video) return;
    this.tryMatchPendingStream(video);
  }

  // --------------------------------------------------------------------------
  // Video Element Utilities
  // --------------------------------------------------------------------------

  private findLargestUntaggedVideo(): HTMLVideoElement | null {
    let best: HTMLVideoElement | null = null;
    let bestArea = 0;
    for (const v of document.querySelectorAll('video')) {
      const el = v as HTMLVideoElement;
      if (el.getAttribute(VID_ATTR)) continue;
      if (isThumbnailVideo(el)) continue;
      const r = el.getBoundingClientRect();
      const area = r.width * r.height;
      if (area > bestArea && r.width >= MIN_WIDTH && r.height >= MIN_HEIGHT) {
        bestArea = area;
        best = el;
      }
    }
    return best;
  }

  private videoMatchesMedia(video: HTMLVideoElement, media: DetectedMedia): boolean {
    // Match by data attribute
    if (video.getAttribute(VID_ATTR) === media.id) return true;
    // Match by URL
    const src = video.currentSrc || video.src;
    if (src && !src.startsWith('blob:')) {
      try {
        const a = new URL(src);
        const b = new URL(media.master_url);
        if (a.origin === b.origin && a.pathname === b.pathname) return true;
      } catch {
        /* ignore */
      }
    }
    return false;
  }
}
