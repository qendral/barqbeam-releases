/**
 * StreamPairingEngine — canonical adaptive track collector & video+audio pairer.
 *
 * Strips chunk/byte-range parameters from adaptive CDNs (`&range=`, `&rn=`, `&rbuf=`),
 * distinguishes muxed vs video-only vs audio-only tracks, pairs video-only HD streams
 * (e.g. 1080p MP4/WebM) with their matching container audio tracks (M4A/Opus), and
 * outputs clean sorted `MediaVariant[]` ready for BarqBeam's Pure-Rust muxers.
 */

import type { MediaVariant } from './media-types';

export interface RawCapturedTrack {
  url: string;
  mimeType?: string;
  codecs?: string;
  width?: number;
  height?: number;
  bitrate?: number;
  contentLength?: number;
  audioChannels?: number;
  isMuxed?: boolean;
  qualityLabel?: string;
}

export interface MetaEfgInfo {
  videoId?: string;
  vencodeTag?: string;
  durationSec?: number;
  bitrate?: number;
  isAudio: boolean;
  isMuxed: boolean;
  height?: number;
  codecs?: string;
}

const RANGE_QUERY_KEYS = new Set(['range', 'rn', 'rbuf', 'bytestart', 'byteend', 'bytes', 'frombytes', 'tobytes']);

/** Returns true if a URL carries chunk/byte-range query params (YouTube range=, Meta bytestart=/byteend=, or OK.ru bytes=). */
export function hasStreamingByteRange(rawUrl: string): boolean {
  return /[?&](?:bytestart|byteend|range|bytes|frombytes|tobytes)=/i.test(rawUrl);
}

/** Decode Facebook / Instagram CDN `efg` JSON metadata parameter if present. */
export function parseMetaEfg(rawUrl: string): MetaEfgInfo | null {
  try {
    let rawEfg: string | null = null;
    try {
      rawEfg = new URL(rawUrl).searchParams.get('efg');
    } catch {
      const m = rawUrl.match(/[?&]efg=([^&#]+)/i);
      if (m) rawEfg = decodeURIComponent(m[1]);
    }
    if (!rawEfg) return null;

    let b64 = rawEfg.replace(/-/g, '+').replace(/_/g, '/');
    while (b64.length % 4 !== 0) b64 += '=';
    const jsonStr =
      typeof atob === 'function'
        ? atob(b64)
        : Buffer.from(b64, 'base64').toString('utf-8');
    const obj = JSON.parse(jsonStr);
    if (!obj || typeof obj !== 'object') return null;

    const vencodeTag = typeof obj.vencode_tag === 'string' ? obj.vencode_tag : undefined;
    const hasVideoMarker = Boolean(
      vencodeTag && /(?:\d{3,4}p|progressive|^sve_|vp9|av0?1|avc|h264|x264)/i.test(vencodeTag),
    );
    const isAudio = Boolean(
      vencodeTag && /audio|heaac|aac|opus/i.test(vencodeTag) && !hasVideoMarker,
    );
    const isMuxed = Boolean(
      vencodeTag && /(?:progressive|^sve_|_mux)/i.test(vencodeTag) && !isAudio,
    );

    let height: number | undefined;
    if (vencodeTag && !isAudio) {
      const pm = vencodeTag.match(/(\d{3,4})p/i);
      if (pm) {
        height = parseInt(pm[1], 10);
      } else if (/(?:^|_)hd(?:$|_)/i.test(vencodeTag)) {
        height = 720;
      } else if (/(?:^|_)sd(?:$|_)/i.test(vencodeTag)) {
        height = 360;
      }
    }

    let codecs: string | undefined;
    if (vencodeTag) {
      if (/av0?1/i.test(vencodeTag)) codecs = 'av01';
      else if (/vp9/i.test(vencodeTag)) codecs = 'vp9';
      else if (/avc|h264|x264/i.test(vencodeTag)) codecs = 'avc1';
      else if (/heaac|aac/i.test(vencodeTag)) codecs = 'mp4a.40.5';
      else if (/opus/i.test(vencodeTag)) codecs = 'opus';
    }

    const vidRaw = obj.video_id ?? obj.xpv_asset_id;
    const videoId = vidRaw != null ? String(vidRaw) : undefined;
    const durationSec =
      typeof obj.duration_s === 'number' && Number.isFinite(obj.duration_s)
        ? obj.duration_s
        : undefined;
    const bitrate =
      typeof obj.bitrate === 'number' && Number.isFinite(obj.bitrate)
        ? obj.bitrate
        : undefined;

    return {
      videoId,
      vencodeTag,
      durationSec,
      bitrate,
      isAudio,
      isMuxed,
      height,
      codecs,
    };
  } catch {
    return null;
  }
}

/**
 * Returns true if the URL is a browser Service-Worker virtual media/download endpoint
 * (such as Telegram Web MTProto Service Worker URLs `/k/d/...`, `/k/stream/...`, `/a/progressive/...`)
 * that cannot be downloaded outside the browser tab session.
 */
export function isBrowserServiceWorkerMediaUrl(rawUrl: string): boolean {
  if (!rawUrl) return false;
  try {
    const u = new URL(rawUrl);
    const host = u.hostname.toLowerCase();
    if (host === 'web.telegram.org' || /^web[a-z]\.telegram\.org$/.test(host)) {
      return /^\/(?:[a-z]\/)?(?:d|stream|progressive|download|documents?)(?:\/|$)/i.test(
        u.pathname,
      );
    }
    return false;
  } catch {
    return false;
  }
}

/** Strip transient streaming range/buffer query params while keeping signatures/tokens intact. */
export function stripStreamingRangeParams(rawUrl: string): string {
  try {
    const u = new URL(rawUrl);
    for (const k of Array.from(u.searchParams.keys())) {
      if (RANGE_QUERY_KEYS.has(k.toLowerCase())) {
        u.searchParams.delete(k);
      }
    }
    return u.toString();
  } catch {
    return rawUrl
      .replace(/([?&])(range|rn|rbuf|bytestart|byteend|bytes|frombytes|tobytes)=[^&]*/gi, '$1')
      .replace(/[?&]&+/g, '?')
      .replace(/[?&]$/, '');
  }
}

export function extractTrackIdentity(rawUrl: string): string {
  try {
    const u = new URL(rawUrl);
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
    return rawUrl;
  }
}

function inferContainer(mime?: string, codecs?: string, url?: string): 'webm' | 'mp4' {
  const m = (mime || '').toLowerCase();
  const c = (codecs || '').toLowerCase();
  const u = (url || '').toLowerCase();
  const uPath = u.split('?')[0];
  if (
    m.includes('webm') ||
    uPath.endsWith('.webm') ||
    u.includes('mime=video%2fwebm') ||
    u.includes('mime=audio%2fwebm')
  ) {
    return 'webm';
  }
  if (
    m.includes('mp4') ||
    uPath.endsWith('.mp4') ||
    uPath.endsWith('.m4a') ||
    u.includes('mime=video%2fmp4') ||
    u.includes('mime=audio%2fmp4')
  ) {
    return 'mp4';
  }
  if (
    c.includes('vp9') ||
    c.includes('vp8') ||
    c.includes('vp09') ||
    c.includes('opus') ||
    c.includes('vorbis')
  ) {
    return 'webm';
  }
  return 'mp4';
}

function isAudioTrack(t: RawCapturedTrack): boolean {
  const efg = parseMetaEfg(t.url);
  if (efg) return efg.isAudio;
  const m = (t.mimeType || '').toLowerCase();
  const u = t.url.toLowerCase();
  if (m.startsWith('audio/')) return true;
  if (u.includes('mime=audio%2f') || u.includes('mime=audio/')) return true;
  if (/dash_audio|audio_only|\/audio\//i.test(u)) return true;
  if (!t.width && !t.height && t.audioChannels && t.audioChannels > 0) return true;
  return false;
}

function heightFromUrlOrLabel(t: RawCapturedTrack): number | undefined {
  if (t.height && t.height > 0) return t.height;
  const efgHeight = parseMetaEfg(t.url)?.height;
  if (efgHeight && efgHeight > 0) return efgHeight;
  const labelMatch = t.qualityLabel?.match(/(\d{3,4})p/i);
  if (labelMatch) return parseInt(labelMatch[1], 10);
  const urlMatch = t.url.match(/[/_=-](\d{3,4})p(?:\b|[._&])/i);
  if (urlMatch) return parseInt(urlMatch[1], 10);
  return undefined;
}

export class StreamPairingEngine {
  private tracks = new Map<string, RawCapturedTrack>();
  private efgDuration?: number;

  addTrack(track: RawCapturedTrack): boolean {
    if (
      !track.url ||
      track.url.startsWith('blob:') ||
      track.url.startsWith('data:') ||
      isBrowserServiceWorkerMediaUrl(track.url)
    ) {
      return false;
    }
    const cleanUrl = stripStreamingRangeParams(track.url);
    const efg = parseMetaEfg(cleanUrl);
    if (efg?.durationSec && !this.efgDuration) {
      this.efgDuration = efg.durationSec;
    }

    let okHeight: number | undefined;
    let okMuxed: boolean | undefined;
    try {
      const u = new URL(cleanUrl);
      const host = u.hostname.toLowerCase();
      if (host.includes('okcdn.ru') || host.includes('mycdn.me') || host.includes('vkuser.net')) {
        const ct = u.searchParams.get('ct');
        const typeParam = u.searchParams.get('type');
        if (ct === '0' || ct === '4') {
          const okTypeMap: Record<string, number> = {
            '4': 144,
            '0': 240,
            '1': 360,
            '2': 480,
            '3': 720,
            '5': 1080,
          };
          if (typeParam && okTypeMap[typeParam]) {
            okHeight = okTypeMap[typeParam];
          }
          if (ct === '0') {
            okMuxed = true;
          }
        }
      }
    } catch {
      /* ignore */
    }

    const key = extractTrackIdentity(cleanUrl);
    const existing = this.tracks.get(key);
    const merged: RawCapturedTrack = {
      ...existing,
      ...track,
      url: cleanUrl,
      width: track.width ?? existing?.width,
      height: track.height ?? existing?.height ?? efg?.height ?? okHeight,
      bitrate: track.bitrate ?? existing?.bitrate ?? efg?.bitrate,
      contentLength: track.contentLength ?? existing?.contentLength,
      mimeType: track.mimeType ?? existing?.mimeType ?? (efg ? (efg.isAudio ? 'audio/mp4' : 'video/mp4') : undefined),
      codecs: track.codecs ?? existing?.codecs ?? efg?.codecs,
      qualityLabel: track.qualityLabel ?? existing?.qualityLabel,
      isMuxed: track.isMuxed ?? existing?.isMuxed ?? okMuxed ?? (efg?.isMuxed ? true : undefined),
    };
    this.tracks.set(key, merged);
    return !existing;
  }

  get size(): number {
    return this.tracks.size;
  }

  /** Duration (seconds) advertised by Meta CDN `efg` metadata, if any track carried one. */
  get knownDuration(): number | undefined {
    return this.efgDuration;
  }

  snapshotTracks(): RawCapturedTrack[] {
    return Array.from(this.tracks.values());
  }

  buildPairedVariants(fallbackDurationSec?: number): MediaVariant[] {
    const effectiveDur = fallbackDurationSec || this.efgDuration;
    const videos: RawCapturedTrack[] = [];
    const audios: RawCapturedTrack[] = [];

    for (const t of this.tracks.values()) {
      if (isAudioTrack(t)) {
        audios.push(t);
      } else {
        videos.push(t);
      }
    }

    // Best audio per container (MP4/AAC vs WebM/Opus), then overall fallback.
    const sortedAudios = [...audios].sort((a, b) => (b.bitrate || 0) - (a.bitrate || 0));
    const bestMp4Audio = sortedAudios.find(
      (a) => inferContainer(a.mimeType, a.codecs, a.url) === 'mp4',
    );
    const bestWebmAudio = sortedAudios.find(
      (a) => inferContainer(a.mimeType, a.codecs, a.url) === 'webm',
    );

    const videoEntries: Array<{ variant: MediaVariant; hasAudio: boolean; qBucket: string; qNum: number }> = [];

    for (const v of videos) {
      const container = inferContainer(v.mimeType, v.codecs, v.url);
      const height = heightFromUrlOrLabel(v);
      const matchingAudio =
        v.isMuxed
          ? undefined
          : container === 'webm'
            ? bestWebmAudio || bestMp4Audio
            : bestMp4Audio || bestWebmAudio;

      const estimatedVideoSize =
        v.contentLength ||
        (v.bitrate && effectiveDur
          ? Math.round((v.bitrate / 8) * effectiveDur)
          : undefined);

      const estimatedAudioSize = matchingAudio
        ? matchingAudio.contentLength ||
          (matchingAudio.bitrate && effectiveDur
            ? Math.round((matchingAudio.bitrate / 8) * effectiveDur)
            : undefined)
        : 0;

      const combinedSize =
        estimatedVideoSize != null
          ? estimatedVideoSize + (estimatedAudioSize || 0)
          : undefined;

      const qualityPrefix = height
        ? `${height}p`
        : v.qualityLabel || (v.bitrate ? `${Math.round(v.bitrate / 1000)}kbps` : 'Video');

      const shortCodec = (v.codecs || '').split('.')[0].toUpperCase();
      const hdTag = !shortCodec && height && height >= 720 ? ' (HD)' : '';
      const label = shortCodec
        ? `${qualityPrefix} ${container.toUpperCase()} (${shortCodec})`
        : `${qualityPrefix} ${container.toUpperCase()}${hdTag}`;

      const qBucket = (
        qualityPrefix.match(/^(\d+p)/i)?.[1] || (height ? `${height}p` : qualityPrefix)
      ).toLowerCase();
      const qNum = height || parseInt(qBucket, 10) || 0;
      const hasAudio = Boolean(v.isMuxed || matchingAudio || v.codecs?.includes(','));

      videoEntries.push({
        hasAudio,
        qBucket,
        qNum,
        variant: {
          url: v.url,
          label,
          width: v.width,
          height,
          bandwidth: (v.bitrate || 0) + (matchingAudio?.bitrate || 0) || undefined,
          codecs: v.codecs,
          audio_only: false,
          estimated_size: combinedSize,
          audio_url: matchingAudio?.url,
          audio_codecs: matchingAudio?.codecs,
          container,
        },
      });
    }

    const codecRank = (c?: string) => {
      const lc = (c || '').toLowerCase();
      if (lc.startsWith('avc') || lc.includes('h264')) return 3;
      if (!lc) return 2;
      if (lc.startsWith('vp9') || lc.startsWith('vp09')) return 1;
      return 0;
    };

    videoEntries.sort((a, b) => {
      if (b.qNum !== a.qNum) return b.qNum - a.qNum;
      if (a.hasAudio !== b.hasAudio) return (b.hasAudio ? 1 : 0) - (a.hasAudio ? 1 : 0);
      const cDiff = codecRank(b.variant.codecs) - codecRank(a.variant.codecs);
      if (cDiff !== 0) return cDiff;
      return (b.variant.bandwidth || 0) - (a.variant.bandwidth || 0);
    });

    const out: MediaVariant[] = [];
    const seenVideoBuckets = new Set<string>();
    for (const entry of videoEntries) {
      const dedupeKey = `${entry.qBucket}:${entry.variant.container || 'mp4'}`;
      if (!seenVideoBuckets.has(dedupeKey)) {
        seenVideoBuckets.add(dedupeKey);
        out.push(entry.variant);
      }
    }

    // Add Audio-Only choices after video variants
    const seenAudioContainers = new Set<string>();
    for (const a of sortedAudios) {
      const container = inferContainer(a.mimeType, a.codecs, a.url);
      const outContainer = container === 'webm' ? 'webm' : 'm4a';
      if (seenAudioContainers.has(outContainer)) continue;
      seenAudioContainers.add(outContainer);
      const kbps = a.bitrate ? `${Math.round(a.bitrate / 1000)}kbps` : '';
      const estSize =
        a.contentLength ||
        (a.bitrate && effectiveDur
          ? Math.round((a.bitrate / 8) * effectiveDur)
          : undefined);
      out.push({
        url: a.url,
        label: `Audio (${container === 'webm' ? 'Opus WebM' : 'AAC M4A'}${kbps ? ` · ${kbps}` : ''})`,
        bandwidth: a.bitrate,
        codecs: a.codecs,
        audio_only: true,
        estimated_size: estSize,
        container: outContainer,
      });
    }

    return out;
  }
}
