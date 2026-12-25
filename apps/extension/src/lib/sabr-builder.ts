import type { DetectedMedia, MediaVariant } from './media-types';

export interface RawYouTubeFormat {
  itag?: number;
  url?: string;
  mimeType?: string;
  width?: number;
  height?: number;
  bitrate?: number;
  averageBitrate?: number;
  contentLength?: string | number;
  lastModified?: string | number;
  qualityLabel?: string;
  xtags?: string;
  audioChannels?: number;
  isDrc?: boolean;
  isMuxed?: boolean;
}

export interface SabrPlayerPayload {
  videoId: string;
  pageUrl: string;
  title?: string;
  duration?: number;
  thumbnail?: string;
  sabrUrl: string;
  ustreamerConfig: string;
  formats: RawYouTubeFormat[];
  poToken?: string;
  clientName?: number;
  clientVersion?: string;
  userAgent?: string;
  cookies?: string;
}

interface SabrFormatId {
  itag: number;
  last_modified?: number;
  xtags?: string;
}

interface SabrStreamRequest {
  sabr_url: string;
  ustreamer_config: string;
  po_token?: string;
  client_name: number;
  client_version: string;
  user_agent: string;
  cookies?: string;
  video?: SabrFormatId;
  audio?: SabrFormatId;
  estimated_size?: number;
  video_id?: string;
}

function toBase64UrlUtf8(str: string): string {
  const bytes = new TextEncoder().encode(str);
  let bin = '';
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

function fromBase64UrlUtf8(b64u: string): string | null {
  try {
    let std = b64u.replace(/-/g, '+').replace(/_/g, '/');
    while (std.length % 4) std += '=';
    const bin = atob(std);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    return new TextDecoder().decode(bytes);
  } catch {
    return null;
  }
}

export function encodeSabrDescriptorUrl(spec: SabrStreamRequest): string {
  return `barqbeam-sabr://${toBase64UrlUtf8(JSON.stringify(spec))}`;
}

export function decodeSabrDescriptorUrl(url: string): SabrStreamRequest | null {
  if (!url.startsWith('barqbeam-sabr://')) return null;
  const raw = fromBase64UrlUtf8(url.slice('barqbeam-sabr://'.length));
  if (!raw) return null;
  try {
    return JSON.parse(raw) as SabrStreamRequest;
  } catch {
    return null;
  }
}

function parseCodec(mimeRaw: string): string | undefined {
  const m = mimeRaw.match(/codecs="([^"]+)"/i);
  return m ? m[1] : undefined;
}

function toNum(v: string | number | undefined): number | undefined {
  if (typeof v === 'number' && Number.isFinite(v)) return v;
  if (typeof v === 'string' && v.trim()) {
    const n = Number(v);
    if (Number.isFinite(n)) return n;
  }
  return undefined;
}

export function buildSabrDetectedMedia(payload: SabrPlayerPayload): DetectedMedia | null {
  if (!payload.sabrUrl || !payload.ustreamerConfig || !payload.formats?.length) {
    return null;
  }

  const clientName = payload.clientName ?? 1;
  const clientVersion = payload.clientVersion || '2.20250923.00.00';
  const userAgent =
    payload.userAgent ||
    (typeof navigator !== 'undefined'
      ? navigator.userAgent
      : 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/134.0.0.0 Safari/537.36');

  const parsed = payload.formats
    .map((f) => {
      const itag = toNum(f.itag);
      const mimeRaw = String(f.mimeType || 'video/mp4');
      const mimeBase = mimeRaw.split(';')[0].trim().toLowerCase();
      if (!itag || itag <= 0) return null;
      const isAudio = mimeBase.startsWith('audio/');
      const container = mimeBase.includes('webm') ? 'webm' : isAudio ? 'm4a' : 'mp4';
      const codecs = parseCodec(mimeRaw);
      const isDrc = Boolean(f.isDrc) || (f.url ? f.url.includes('drc=1') : false);
      const bitrate = toNum(f.averageBitrate) ?? toNum(f.bitrate);
      const clen = toNum(f.contentLength);
      const lmt = toNum(f.lastModified);
      return {
        itag,
        mimeBase,
        codecs,
        isAudio,
        container,
        width: toNum(f.width),
        height: toNum(f.height),
        bitrate,
        contentLength: clen,
        lastModified: lmt,
        qualityLabel: f.qualityLabel,
        xtags: f.xtags,
        isMuxed: Boolean(f.isMuxed),
        isDrc,
      };
    })
    .filter((x): x is NonNullable<typeof x> => x !== null);

  const audios = parsed.filter((f) => f.isAudio);
  const videos = parsed.filter((f) => !f.isAudio);
  if (videos.length === 0 && audios.length === 0) return null;

  const pickAudio = (wantWebm: boolean) => {
    let pool = audios.filter((a) =>
      wantWebm
        ? a.mimeBase.includes('webm')
        : a.mimeBase.includes('mp4') &&
          !(a.codecs || '').includes('ec-3') &&
          !(a.codecs || '').includes('ac-3'),
    );
    if (pool.length === 0) pool = audios;
    if (pool.length === 0) return undefined;
    return [...pool].sort((a, b) => {
      const aScore = (!a.isDrc ? 1e9 : 0) + (a.itag === 140 || a.itag === 251 ? 1e8 : 0) + (a.bitrate || 0);
      const bScore = (!b.isDrc ? 1e9 : 0) + (b.itag === 140 || b.itag === 251 ? 1e8 : 0) + (b.bitrate || 0);
      return bScore - aScore;
    })[0];
  };

  const bestMp4Audio = pickAudio(false);
  const bestWebmAudio = pickAudio(true);

  const duration = payload.duration;
  const estBytes = (f: { contentLength?: number; bitrate?: number } | undefined) => {
    if (!f) return undefined;
    if (f.contentLength && f.contentLength > 0) return f.contentLength;
    if (f.bitrate && duration && duration > 0) return Math.round((f.bitrate / 8) * duration);
    return undefined;
  };

  const makeFmtId = (f: { itag: number; lastModified?: number; xtags?: string }): SabrFormatId => ({
    itag: f.itag,
    ...(f.lastModified ? { last_modified: f.lastModified } : {}),
    ...(f.xtags ? { xtags: f.xtags } : {}),
  });

  const rawVariants: MediaVariant[] = [];
  for (const v of videos) {
    const audio = v.isMuxed
      ? undefined
      : v.container === 'webm'
        ? bestWebmAudio || bestMp4Audio
        : bestMp4Audio || bestWebmAudio;
    const ev = estBytes(v);
    const ea = estBytes(audio) || 0;
    const combinedSize = ev !== undefined ? ev + ea : undefined;
    const q = v.qualityLabel || (v.height ? `${v.height}p` : 'Video');
    const shortCodec = (v.codecs || '').split('.')[0].toUpperCase();
    const label = shortCodec
      ? `${q} ${v.container.toUpperCase()} (${shortCodec})`
      : `${q} ${v.container.toUpperCase()}`;

    const sabrUrl = encodeSabrDescriptorUrl({
      sabr_url: payload.sabrUrl,
      ustreamer_config: payload.ustreamerConfig,
      ...(payload.poToken ? { po_token: payload.poToken } : {}),
      client_name: clientName,
      client_version: clientVersion,
      user_agent: userAgent,
      ...(payload.cookies ? { cookies: payload.cookies } : {}),
      video: makeFmtId(v),
      ...(audio ? { audio: makeFmtId(audio) } : {}),
      ...(combinedSize ? { estimated_size: combinedSize } : {}),
      video_id: payload.videoId,
    });

    rawVariants.push({
      url: sabrUrl,
      label,
      width: v.width,
      height: v.height,
      bandwidth: (v.bitrate || 0) + (audio?.bitrate || 0),
      codecs: v.codecs,
      audio_only: false,
      estimated_size: combinedSize,
      audio_codecs: audio?.codecs,
      container: v.container,
    });
  }

  const getQualityBucket = (v: MediaVariant) => {
    const qBucket = (
      v.label.match(/^(\d+p)/i)?.[1] || (v.height ? `${v.height}p` : '0p')
    ).toLowerCase();
    const qNum = parseInt(qBucket, 10) || v.height || 0;
    return { qBucket, qNum };
  };

  rawVariants.sort((a, b) => {
    const { qNum: aNum } = getQualityBucket(a);
    const { qNum: bNum } = getQualityBucket(b);
    const hCmp = bNum - aNum;
    if (hCmp !== 0) return hCmp;
    const aMp4 = a.container === 'mp4' ? 1 : 0;
    const bMp4 = b.container === 'mp4' ? 1 : 0;
    if (aMp4 !== bMp4) return bMp4 - aMp4;
    const aAvc = (a.codecs || '').startsWith('avc1') ? 1 : 0;
    const bAvc = (b.codecs || '').startsWith('avc1') ? 1 : 0;
    if (aAvc !== bAvc) return bAvc - aAvc;
    return (b.bandwidth || 0) - (a.bandwidth || 0);
  });

  const compact: MediaVariant[] = [];
  const seenRes = new Set<string>();
  for (const v of rawVariants) {
    const { qBucket } = getQualityBucket(v);
    const key = `${qBucket}:${v.container || ''}`;
    if (!seenRes.has(key)) {
      seenRes.add(key);
      compact.push(v);
    }
  }

  for (const [aud, ext, lblPrefix] of [
    [bestMp4Audio, 'm4a', 'Audio M4A'],
    [bestWebmAudio, 'webm', 'Audio Opus WebM'],
  ] as const) {
    if (!aud) continue;
    const sz = estBytes(aud);
    const kbps = aud.bitrate ? Math.round(aud.bitrate / 1000) : 128;
    compact.push({
      url: encodeSabrDescriptorUrl({
        sabr_url: payload.sabrUrl,
        ustreamer_config: payload.ustreamerConfig,
        ...(payload.poToken ? { po_token: payload.poToken } : {}),
        client_name: clientName,
        client_version: clientVersion,
        user_agent: userAgent,
        ...(payload.cookies ? { cookies: payload.cookies } : {}),
        audio: makeFmtId(aud),
        ...(sz ? { estimated_size: sz } : {}),
        video_id: payload.videoId,
      }),
      label: `${lblPrefix} (${kbps} kbps)`,
      bandwidth: aud.bitrate,
      codecs: aud.codecs,
      audio_only: true,
      estimated_size: sz,
      container: ext,
    });
  }

  if (compact.length === 0) return null;

  const cleanTitle = (payload.title || 'YouTube Video').replace(/[\\/:*?"<>|]/g, '_').trim();
  const headers: Record<string, string> = { 'User-Agent': userAgent };

  return {
    id: `yt-${payload.videoId}`,
    page_url: payload.pageUrl,
    page_title: payload.title,
    master_url: compact[0].url,
    protocol: 'direct',
    variants: compact,
    mime_type: 'video/mp4',
    filename: `${cleanTitle}.${compact[0].container || 'mp4'}`,
    duration,
    thumbnail: payload.thumbnail,
    cookies: payload.cookies,
    referrer: payload.pageUrl,
    headers,
  };
}

/** Returns true if a SABR descriptor uses WEB (client_name=1) without a live po_token. */
export function sabrMediaNeedsPoToken(media: DetectedMedia): boolean {
  const firstUrl = media.variants?.[0]?.url || media.master_url;
  if (!firstUrl) return false;
  const spec = decodeSabrDescriptorUrl(firstUrl);
  return Boolean(spec && spec.client_name === 1 && !spec.po_token);
}

/** Returns true only when two SABR URLs belong to the exact same playback session (`ei` + `id`). */
export function sameSabrSession(urlA?: string, urlB?: string): boolean {
  if (!urlA || !urlB) return false;
  try {
    const a = new URL(urlA);
    const b = new URL(urlB);
    const eiA = a.searchParams.get('ei');
    const eiB = b.searchParams.get('ei');
    const idA = a.searchParams.get('id');
    const idB = b.searchParams.get('id');
    return Boolean(eiA && eiB && eiA === eiB && idA && idB && idA === idB);
  } catch {
    return false;
  }
}

/** Update existing `barqbeam-sabr://` variants cleanly with a freshly sniffed PO Token / client meta. */
export function attachPoTokenToMedia(
  media: DetectedMedia,
  poToken: string,
  clientName?: number,
  clientVersion?: string,
  cookies?: string,
  sabrUrl?: string,
): DetectedMedia {
  if (!poToken && !cookies && !sabrUrl) return media;
  const variants = media.variants.map((v) => {
    const spec = decodeSabrDescriptorUrl(v.url);
    if (!spec) return v;
    const allowPatch =
      spec.client_name === 1 || (clientName != null && clientName === spec.client_name);
    if (!allowPatch) return v;
    const updated: SabrStreamRequest = {
      ...spec,
      ...(sabrUrl && sameSabrSession(spec.sabr_url, sabrUrl) ? { sabr_url: sabrUrl } : {}),
      ...(poToken ? { po_token: poToken } : {}),
      ...(clientName && spec.client_name === 1 ? { client_name: clientName } : {}),
      ...(clientVersion && spec.client_name === 1 ? { client_version: clientVersion } : {}),
      ...(cookies && !spec.cookies ? { cookies } : {}),
    };
    return { ...v, url: encodeSabrDescriptorUrl(updated) };
  });
  return {
    ...media,
    master_url: variants[0]?.url || media.master_url,
    variants,
    ...(cookies && !media.cookies ? { cookies } : {}),
  };
}
