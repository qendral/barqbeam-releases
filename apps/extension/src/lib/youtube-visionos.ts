import type { AudioTrackOption, DetectedMedia, MediaVariant } from './media-types';

export const VISIONOS_UA =
  'com.google.ios.youtube/20.10.4 (Apple_Vision_Pro; U; CPU visionOS 2_0 like Mac OS X)';
const VISIONOS_CLIENT_NAME = 'VISIONOS';
const VISIONOS_CLIENT_VERSION = '0.1';
const VISIONOS_OS_NAME = 'visionOS';
const VISIONOS_OS_VERSION = '2.0';

let cachedVisitorData: { value: string; expiresAt: number } | null = null;

interface YtRawFormat {
  url: string;
  mime: string;
  codecs?: string;
  width?: number;
  height?: number;
  bitrate?: number;
  contentLength?: number;
  qualityLabel?: string;
  isMuxed: boolean;
  isAudio: boolean;
  container: 'mp4' | 'webm' | 'm4a';
  isDrc: boolean;
  audioIsDefault: boolean;
  audioTrackId?: string;
  audioTrackName?: string;
  itag: number;
}

export function parseYouTubeVideoId(rawUrl: string): string | null {
  try {
    const u = new URL(rawUrl);
    const host = u.hostname.toLowerCase();
    if (host === 'youtu.be' || host.endsWith('.youtu.be')) {
      const seg = u.pathname.replace(/^\/+/, '').split('/')[0];
      return seg && /^[A-Za-z0-9_-]{6,16}$/.test(seg) ? seg : null;
    }
    if (
      host === 'youtube.com' ||
      host.endsWith('.youtube.com') ||
      host === 'youtube-nocookie.com' ||
      host.endsWith('.youtube-nocookie.com')
    ) {
      const v = u.searchParams.get('v');
      if (v && /^[A-Za-z0-9_-]{6,16}$/.test(v)) return v;
      const m = u.pathname.match(/^\/(shorts|live|embed|v)\/([A-Za-z0-9_-]{6,16})/);
      return m ? m[2] : null;
    }
    return null;
  } catch {
    return null;
  }
}

export function isNonVisionYouTubeUrl(
  url: string,
  mediaHeaders?: Record<string, string>,
  reqHeaders?: Record<string, string>,
): boolean {
  if (!url) return false;
  if (url.startsWith('barqbeam-sabr://')) return true;
  if (!/googlevideo\.com\/videoplayback/i.test(url)) return false;
  const ua =
    reqHeaders?.['User-Agent'] ||
    reqHeaders?.['user-agent'] ||
    mediaHeaders?.['User-Agent'] ||
    mediaHeaders?.['user-agent'] ||
    '';
  return !ua.includes('Apple_Vision_Pro');
}

function parseCodecFromMime(mime: string): string | undefined {
  const m = mime.match(/codecs="([^"]+)"/i);
  return m ? m[1] : undefined;
}

function extractVisitorDataFromHtml(html: string): string | null {
  const m = html.match(/"visitorData":"([^"]+)"/);
  return m?.[1] || null;
}

/**
 * Fetch and cache YouTube `visitorData` compatible with browser `fetch()` InnerTube requests.
 * Uses the WEB client `visitor_id` endpoint (returns compact token accepted by VISIONOS under Chrome UA),
 * falling back to parsing the watch page HTML if needed.
 */
export async function fetchVisionOsVisitorData(
  pageUrl: string,
  videoId?: string | null,
): Promise<string | undefined> {
  if (cachedVisitorData && Date.now() < cachedVisitorData.expiresAt) {
    return cachedVisitorData.value;
  }

  try {
    const resp = await fetch('https://www.youtube.com/youtubei/v1/visitor_id?prettyPrint=false', {
      method: 'POST',
      credentials: 'omit',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        context: {
          client: {
            clientName: VISIONOS_CLIENT_NAME,
            clientVersion: VISIONOS_CLIENT_VERSION,
            osName: VISIONOS_OS_NAME,
            osVersion: VISIONOS_OS_VERSION,
          },
        },
      }),
      signal: AbortSignal.timeout(6000),
    });
    if (resp.ok) {
      const json = (await resp.json()) as any;
      const vd = json?.responseContext?.visitorData;
      if (typeof vd === 'string' && vd.length > 0) {
        cachedVisitorData = { value: vd, expiresAt: Date.now() + 25 * 60_000 };
        return vd;
      }
    }
  } catch {
    /* Fall back to watch HTML */
  }

  try {
    const watchUrl = videoId ? `https://www.youtube.com/watch?v=${videoId}` : pageUrl;
    const resp = await fetch(watchUrl, {
      credentials: 'include',
      headers: { 'Accept-Language': 'en-US,en;q=0.9' },
      signal: AbortSignal.timeout(8000),
    });
    if (resp.ok) {
      const html = await resp.text();
      const vd = extractVisitorDataFromHtml(html);
      if (vd) {
        cachedVisitorData = { value: vd, expiresAt: Date.now() + 25 * 60_000 };
        return vd;
      }
    }
  } catch {
    /* ignore */
  }

  return undefined;
}

function parseVisionOsFormats(sd: any): YtRawFormat[] {
  const out: YtRawFormat[] = [];
  const collect = (list: any[], isMuxed: boolean) => {
    if (!Array.isArray(list)) return;
    for (const item of list) {
      const url = typeof item?.url === 'string' ? item.url : '';
      if (!url || /[?&](?:sabr|ump)=1\b/i.test(url)) continue;
      const mimeRaw = String(item?.mimeType || 'video/mp4');
      const mime = mimeRaw.split(';')[0].trim().toLowerCase();
      const isAudio = mime.startsWith('audio/');
      const container: 'mp4' | 'webm' | 'm4a' = mime.includes('webm')
        ? 'webm'
        : isAudio
          ? 'm4a'
          : 'mp4';
      const itag = Number(item?.itag || 0);
      if (!itag) continue;
      const isDrc = Boolean(item?.isDrc) || url.includes('drc=1');
      const audioTrack = item?.audioTrack;
      const audioIsDefault = !audioTrack || audioTrack.audioIsDefault !== false;
      const audioTrackId =
        typeof audioTrack?.id === 'string' && audioTrack.id.trim()
          ? audioTrack.id.trim()
          : undefined;
      const audioTrackName =
        typeof audioTrack?.displayName === 'string' && audioTrack.displayName.trim()
          ? audioTrack.displayName.trim()
          : undefined;
      const clRaw = item?.contentLength;
      const clNum =
        typeof clRaw === 'number'
          ? clRaw
          : typeof clRaw === 'string'
            ? parseInt(clRaw, 10)
            : NaN;
      const bitrateRaw = item?.averageBitrate ?? item?.bitrate;
      const bitrate = typeof bitrateRaw === 'number' && Number.isFinite(bitrateRaw) ? bitrateRaw : undefined;
      out.push({
        url,
        mime,
        codecs: parseCodecFromMime(mimeRaw),
        width: typeof item?.width === 'number' ? item.width : undefined,
        height: typeof item?.height === 'number' ? item.height : undefined,
        bitrate,
        contentLength: Number.isFinite(clNum) && clNum > 0 ? clNum : undefined,
        qualityLabel: typeof item?.qualityLabel === 'string' ? item.qualityLabel : undefined,
        isMuxed,
        isAudio,
        container,
        isDrc,
        audioIsDefault,
        audioTrackId,
        audioTrackName,
        itag,
      });
    }
  };
  collect(sd?.formats, true);
  collect(sd?.adaptiveFormats, false);
  return out;
}

function pickBestAudio(audios: YtRawFormat[], wantWebm: boolean): YtRawFormat | undefined {
  let pool = audios.filter((a) =>
    wantWebm
      ? a.mime.includes('webm')
      : a.mime.includes('mp4') &&
        !a.codecs?.includes('ec-3') &&
        !a.codecs?.includes('ac-3'),
  );
  if (pool.length === 0) pool = audios;
  if (pool.length === 0) return undefined;

  const sorted = [...pool].sort((a, b) => {
    const defCmp = Number(b.audioIsDefault) - Number(a.audioIsDefault);
    if (defCmp !== 0) return defCmp;
    const drcCmp = Number(!b.isDrc) - Number(!a.isDrc);
    if (drcCmp !== 0) return drcCmp;
    const prefA = a.itag === 140 || a.itag === 251 ? 1 : 0;
    const prefB = b.itag === 140 || b.itag === 251 ? 1 : 0;
    if (prefB !== prefA) return prefB - prefA;
    return (b.bitrate || 0) - (a.bitrate || 0);
  });
  return sorted[0];
}

function getQualityBucket(label: string, height?: number): { num: number; bucket: string } {
  const m = label.match(/^(\d+)p/i);
  if (m) {
    const n = parseInt(m[1], 10);
    return { num: n, bucket: `${n}p` };
  }
  const h = height || 0;
  return { num: h, bucket: `${h}p` };
}

function pairVisionOsVariants(formats: YtRawFormat[], duration?: number): MediaVariant[] {
  const audios = formats.filter((f) => f.isAudio);
  const videos = formats.filter((f) => !f.isAudio);
  const bestMp4Audio = pickBestAudio(audios, false);
  const bestWebmAudio = pickBestAudio(audios, true);

  const estimateBytes = (f?: YtRawFormat): number | undefined => {
    if (!f) return undefined;
    if (f.contentLength && f.contentLength > 0) return f.contentLength;
    if (f.bitrate && duration && duration > 0) return Math.round((f.bitrate / 8) * duration);
    return undefined;
  };

  const variants: MediaVariant[] = [];
  const seenLabels = new Set<string>();

  for (const v of videos) {
    const isWebm = v.container === 'webm';
    const audio = v.isMuxed ? undefined : isWebm ? bestWebmAudio || bestMp4Audio : bestMp4Audio || bestWebmAudio;
    const estV = estimateBytes(v);
    const estA = estimateBytes(audio) || 0;
    const combinedSize = estV !== undefined ? estV + estA : undefined;
    const q = v.qualityLabel || (v.height ? `${v.height}p` : 'Video');
    const shortCodec = (v.codecs || '').split('.')[0].toUpperCase();
    const label = shortCodec
      ? `${q} ${v.container.toUpperCase()} (${shortCodec})`
      : `${q} ${v.container.toUpperCase()}`;

    if (seenLabels.has(`${label}-${v.itag}`)) continue;
    seenLabels.add(`${label}-${v.itag}`);

    variants.push({
      url: v.url,
      label,
      width: v.width,
      height: v.height,
      bandwidth: (v.bitrate || 0) + (audio?.bitrate || 0),
      codecs: v.codecs,
      audio_only: false,
      estimated_size: combinedSize,
      audio_url: audio?.url,
      audio_codecs: audio?.codecs,
      container: v.container,
    });
  }

  variants.sort((a, b) => {
    const aNum = getQualityBucket(a.label, a.height).num;
    const bNum = getQualityBucket(b.label, b.height).num;
    if (bNum !== aNum) return bNum - aNum;
    const aMp4 = a.container === 'mp4' ? 1 : 0;
    const bMp4 = b.container === 'mp4' ? 1 : 0;
    if (bMp4 !== aMp4) return bMp4 - aMp4;
    const aAvc = (a.codecs || '').startsWith('avc1') ? 1 : 0;
    const bAvc = (b.codecs || '').startsWith('avc1') ? 1 : 0;
    if (bAvc !== aAvc) return bAvc - aAvc;
    return (b.bandwidth || 0) - (a.bandwidth || 0);
  });

  const compact: MediaVariant[] = [];
  const keptBuckets = new Set<string>();
  for (const v of variants) {
    const key = `${getQualityBucket(v.label, v.height).bucket}:${v.container || ''}`;
    if (!keptBuckets.has(key)) {
      keptBuckets.add(key);
      compact.push(v);
    }
  }

  if (bestMp4Audio) {
    compact.push({
      url: bestMp4Audio.url,
      label: `Audio M4A (${Math.round((bestMp4Audio.bitrate || 128_000) / 1000)} kbps)`,
      bandwidth: bestMp4Audio.bitrate,
      codecs: bestMp4Audio.codecs,
      audio_only: true,
      estimated_size: estimateBytes(bestMp4Audio),
      container: 'm4a',
    });
  }
  if (bestWebmAudio) {
    compact.push({
      url: bestWebmAudio.url,
      label: `Audio Opus WebM (${Math.round((bestWebmAudio.bitrate || 128_000) / 1000)} kbps)`,
      bandwidth: bestWebmAudio.bitrate,
      codecs: bestWebmAudio.codecs,
      audio_only: true,
      estimated_size: estimateBytes(bestWebmAudio),
      container: 'webm',
    });
  }

  return compact;
}

function collectVisionOsAudioTracks(formats: YtRawFormat[], duration?: number): AudioTrackOption[] {
  const audios = formats.filter((f) => f.isAudio);
  const groups = new Map<string, YtRawFormat[]>();
  for (const a of audios) {
    const key = a.audioTrackId || (a.audioIsDefault ? 'default' : `alt-${a.itag}`);
    const list = groups.get(key) || [];
    list.push(a);
    groups.set(key, list);
  }
  if (groups.size < 2) return [];

  const options: AudioTrackOption[] = [];
  for (const [id, pool] of groups.entries()) {
    const mp4 = pickBestAudio(pool, false);
    const webm = pickBestAudio(pool, true);
    const best = mp4 || webm;
    if (!best) continue;
    const isDefault = pool.some((a) => a.audioIsDefault);
    const rawName = pool.find((a) => a.audioTrackName)?.audioTrackName;
    const langCode = id !== 'default' ? id.split('.')[0] : undefined;
    const label = rawName || (isDefault ? 'Original (Default)' : `Audio (${id})`);
    const est =
      best.contentLength && best.contentLength > 0
        ? best.contentLength
        : best.bitrate && duration && duration > 0
          ? Math.round((best.bitrate / 8) * duration)
          : undefined;
    options.push({
      id,
      label,
      language: langCode,
      is_default: isDefault,
      mp4_url: mp4?.url,
      webm_url: webm?.url,
      bitrate: best.bitrate,
      estimated_size: est,
    });
  }
  options.sort((a, b) => Number(Boolean(b.is_default)) - Number(Boolean(a.is_default)));
  return options;
}

export function pickMatchingYouTubeVariantIndex(
  variants: MediaVariant[],
  origVar?: MediaVariant,
): number {
  if (!variants.length || !origVar) return 0;
  if (origVar.audio_only) {
    const exact = variants.findIndex(
      (v) => v.audio_only && (!origVar.container || v.container === origVar.container),
    );
    const anyAud = variants.findIndex((v) => v.audio_only);
    return exact >= 0 ? exact : anyAud >= 0 ? anyAud : 0;
  }

  const targetH = origVar.height ?? 0;
  const targetCont = origVar.container || '';
  let bestIdx = 0;
  let bestScore = -1;
  variants.forEach((v, idx) => {
    if (v.audio_only || v.url.startsWith('barqbeam-sabr://')) return;
    let score = 0;
    const vh = v.height ?? 0;
    if (targetH > 0) {
      score += vh === targetH ? 1000 : vh > 0 ? Math.max(0, 500 - Math.abs(vh - targetH)) : 0;
    } else {
      score += vh;
    }
    if (targetCont && v.container === targetCont) score += 100;
    if (score > bestScore) {
      bestScore = score;
      bestIdx = idx;
    }
  });
  return bestIdx;
}

/**
 * Resolve direct 0%-100% HTTP-200/206 YouTube streams via InnerTube `VISIONOS` client directly
 * inside the browser extension (no PO token, no SABR cutoffs, no 80% 403).
 */
export async function extractYouTubeVisionOs(
  pageUrl: string,
  explicitVideoId?: string | null,
  explicitVisitorData?: string | null,
): Promise<DetectedMedia | null> {
  const vid = explicitVideoId || parseYouTubeVideoId(pageUrl);
  if (!vid) return null;

  // Browser WEB visitorData (~48 chars) triggers bot checks on VISIONOS; require non-WEB token length
  const visitorData =
    (explicitVisitorData && explicitVisitorData.length >= 100 ? explicitVisitorData : undefined) ||
    (await fetchVisionOsVisitorData(pageUrl, vid));
  if (!visitorData) return null;

  const callPlayer = async (vd: string): Promise<any | null> => {
    try {
      const resp = await fetch('https://www.youtube.com/youtubei/v1/player?prettyPrint=false', {
        method: 'POST',
        credentials: 'omit',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          context: {
            client: {
              clientName: VISIONOS_CLIENT_NAME,
              clientVersion: VISIONOS_CLIENT_VERSION,
              osName: VISIONOS_OS_NAME,
              osVersion: VISIONOS_OS_VERSION,
              hl: 'en',
              gl: 'US',
              visitorData: vd,
            },
          },
          videoId: vid,
          contentCheckOk: true,
          racyCheckOk: true,
        }),
        signal: AbortSignal.timeout(9000),
      });
      if (!resp.ok) return null;
      return await resp.json();
    } catch {
      return null;
    }
  };

  let json = await callPlayer(visitorData);
  if (!json || json?.playabilityStatus?.status !== 'OK') {
    // Retry once if page visitorData was stale
    cachedVisitorData = null;
    const freshVd = await fetchVisionOsVisitorData(pageUrl, vid);
    if (freshVd && freshVd !== visitorData) {
      json = await callPlayer(freshVd);
    }
  }
  if (!json || json?.playabilityStatus?.status !== 'OK') return null;

  const rawFormats = parseVisionOsFormats(json.streamingData);
  const title = json?.videoDetails?.title ? String(json.videoDetails.title) : undefined;
  const durRaw = json?.videoDetails?.lengthSeconds ? parseFloat(json.videoDetails.lengthSeconds) : NaN;
  const duration = Number.isFinite(durRaw) ? durRaw : undefined;
  const thumbs = json?.videoDetails?.thumbnail?.thumbnails;
  const thumbnail =
    Array.isArray(thumbs) && thumbs.length > 0 ? String(thumbs[thumbs.length - 1].url) : undefined;

  const variants = pairVisionOsVariants(rawFormats, duration);
  let audioTracks = collectVisionOsAudioTracks(rawFormats, duration);
  if (audioTracks.length < 2) {
    // VISIONOS 0.1 exposes only the original audio; 1.02 lists every dubbed language.
    try {
      const dubResp = await fetch('https://www.youtube.com/youtubei/v1/player?prettyPrint=false', {
        method: 'POST',
        credentials: 'omit',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          context: {
            client: {
              clientName: VISIONOS_CLIENT_NAME,
              clientVersion: '1.02',
              osName: VISIONOS_OS_NAME,
              osVersion: '1.2.21O589',
              hl: 'en',
              gl: 'US',
              visitorData,
            },
          },
          videoId: vid,
          contentCheckOk: true,
          racyCheckOk: true,
        }),
        signal: AbortSignal.timeout(9000),
      });
      if (dubResp.ok) {
        const dubJson = await dubResp.json();
        if (dubJson?.playabilityStatus?.status === 'OK') {
          const harvested = collectVisionOsAudioTracks(
            parseVisionOsFormats(dubJson.streamingData),
            duration,
          );
          if (harvested.length > 1) audioTracks = harvested;
        }
      }
    } catch {
      /* keep original-only audio */
    }
  }
  if (variants.length > 0) {
    const cleanTitle = (title || 'YouTube Video').replace(/[\\/:*?"<>|]/g, '_').trim();
    return {
      id: `yt-${vid}`,
      page_url: pageUrl,
      page_title: title,
      master_url: variants[0].url,
      protocol: 'direct',
      variants,
      audio_tracks: audioTracks.length > 1 ? audioTracks : undefined,
      mime_type: 'video/mp4',
      filename: `${cleanTitle}.mp4`,
      duration,
      thumbnail,
      cookies: undefined,
      referrer: undefined,
      headers: { 'User-Agent': VISIONOS_UA },
    };
  }

  const hlsUrl = json?.streamingData?.hlsManifestUrl;
  if (typeof hlsUrl === 'string' && hlsUrl.startsWith('http')) {
    const cleanTitle = (title || 'YouTube Video').replace(/[\\/:*?"<>|]/g, '_').trim();
    return {
      id: `yt-${vid}`,
      page_url: pageUrl,
      page_title: title,
      master_url: hlsUrl,
      protocol: 'hls',
      variants: [],
      mime_type: 'application/vnd.apple.mpegurl',
      filename: `${cleanTitle}.mp4`,
      duration,
      thumbnail,
      cookies: undefined,
      referrer: undefined,
      headers: { 'User-Agent': VISIONOS_UA },
    };
  }

  return null;
}
