/**
 * Video & Hover Overlay — IDM-style floating download bars & quality menus.
 *
 * Includes:
 * 1. VideoOverlayManager: persistent, ResizeObserver-tracked floating pill on main
 *    HTML5 <video> elements. Never lost on dynamic resize/upgrade, reappears
 *    instantly when hovering anywhere over the video rect (even through transparent
 *    player controls), and starts downloads in 1 click (with optional Settings button).
 * 2. HoverTargetManager: smart hover detection across the page for YouTube video
 *    cards/thumbnails (Home/Search/Sidebar), <audio> elements, and downloadable <a href> links.
 *
 * ISOLATION: Rendered inside closed Shadow DOM hosts positioned via `position: fixed`.
 */

import type { DetectedMedia, MediaVariant, MediaDownloadRequest, PlaylistInfo } from './media-types';
import { extractTitleForVideo, isGenericTitle, buildSafeFilename } from './video-detector';
import { isBrowserServiceWorkerMediaUrl } from './stream-pairing';

const OVERLAY_ATTR = 'data-barqbeam-overlay-id';
const Z = 2147483647;
const dismissed = new Set<string>();

const DOWNLOADABLE_LINK_EXT =
  /\.(zip|rar|7z|tar|gz|bz2|xz|iso|img|bin|exe|msi|dmg|pkg|deb|rpm|appimage|apk|mp4|mkv|avi|mov|webm|m4v|flv|wmv|mp3|flac|wav|m4a|aac|ogg|opus|pdf|doc|docx|xls|xlsx|ppt|pptx|torrent)(\?|#|$)/i;

// ============================================================================
// Styles (inside Shadow DOM — fully isolated from host page)
// ============================================================================

function shadowCSS(): string {
  return `
:host{all:initial;position:fixed;z-index:${Z};display:block;pointer-events:none;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,Helvetica,Arial,sans-serif;direction:ltr}
*,*::before,*::after{box-sizing:border-box;margin:0;padding:0}

/* Main pill button */
.pill{display:inline-flex;align-items:center;gap:7px;height:34px;padding:0 12px 0 6px;background:rgba(11,15,23,.94);color:#f1f5f9;font-size:12px;font-weight:600;border:1px solid rgba(96,165,250,.35);border-radius:9999px;cursor:pointer;pointer-events:auto;white-space:nowrap;backdrop-filter:blur(14px);-webkit-backdrop-filter:blur(14px);box-shadow:0 6px 20px rgba(0,0,0,.55),0 0 0 1px rgba(255,255,255,.05);opacity:0;transform:translateY(-4px) scale(.97);transition:opacity .18s ease,transform .18s ease,background .15s,border-color .15s;position:relative;user-select:none}
.pill.compact{height:30px;padding:0 10px 0 5px;font-size:11.5px;border-radius:9999px}
.pill.show{opacity:.92;transform:translateY(0) scale(1)}
.pill.show:hover,.pill.open{opacity:1;background:rgba(18,24,36,.98);border-color:rgba(96,165,250,.75)}
.pill:hover{background:rgba(18,24,36,.98);border-color:rgba(96,165,250,.75)}
.pill-name{max-width:140px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-weight:500;color:#cbd5e1;font-size:11px;border-left:1px solid rgba(255,255,255,.14);padding-left:7px}

/* Logo badge */
.logo{width:22px;height:22px;border-radius:9999px;flex-shrink:0;background:linear-gradient(135deg,#3b82f6,#2563eb);display:flex;align-items:center;justify-content:center;box-shadow:0 1px 4px rgba(37,99,235,.4)}
.pill.compact .logo{width:20px;height:20px;border-radius:9999px}
.logo svg{width:11px;height:11px;color:#fff}

/* Chevron */
.chev{width:11px;height:11px;color:#94a3b8;margin-left:1px;transition:color .15s,transform .18s}
.pill:hover .chev{color:#e2e8f0}
.pill.open .chev{transform:rotate(180deg)}

/* Close X */
.x{position:absolute;top:-5px;right:-4px;width:17px;height:17px;border-radius:9999px;background:#161c28;color:#94a3b8;border:1px solid rgba(148,163,184,.35);font-size:10px;line-height:15px;text-align:center;cursor:pointer;opacity:0;transition:opacity .15s,background .12s,color .12s;pointer-events:auto}
.pill:hover .x{opacity:1}
.x:hover{background:#dc2626;color:#fff;border-color:#dc2626}

/* Dropdown */
.dd{position:absolute;top:calc(100% + 8px);right:0;min-width:308px;max-width:404px;max-height:368px;overflow-y:auto;background:rgba(12,16,24,.97);border:1px solid rgba(96,165,250,.28);border-radius:16px;box-shadow:0 16px 40px rgba(0,0,0,.78);backdrop-filter:blur(18px);-webkit-backdrop-filter:blur(18px);padding:6px;opacity:0;transform:translateY(-4px);transition:opacity .15s,transform .15s;pointer-events:none}
.dd.flip-left{right:auto;left:0}
.dd.flip-up{top:auto;bottom:calc(100% + 8px)}
.dd.open{opacity:1;transform:translateY(0);pointer-events:auto}
.dd::-webkit-scrollbar{width:5px}
.dd::-webkit-scrollbar-thumb{background:rgba(148,163,184,.28);border-radius:9999px}
.dd-hdr{display:flex;align-items:center;justify-content:space-between;gap:8px;padding:6px 10px 7px;font-size:11px;font-weight:600;color:#94a3b8;border-bottom:1px solid rgba(255,255,255,.06);margin-bottom:4px}
.dd-title{max-width:200px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;color:#cbd5e1;font-weight:600}
.dd-video-bar{display:flex;align-items:flex-start;justify-content:space-between;gap:8px;padding:8px 10px;background:rgba(59,130,246,.1);border:1px solid rgba(59,130,246,.16);border-radius:12px;margin-bottom:5px}
.dd-video-name{font-size:11.5px;font-weight:600;color:#f1f5f9;line-height:1.35;flex:1;min-width:0;display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden;word-break:break-word}
.dd-dur{flex-shrink:0;padding:2px 7px;border-radius:9999px;background:rgba(148,163,184,.16);color:#cbd5e1;font-size:10px;font-weight:600;font-variant-numeric:tabular-nums;margin-top:1px}
.dd-item{display:flex;align-items:center;justify-content:space-between;gap:8px;padding:7px 8px 7px 10px;font-size:12px;color:#e2e8f0;border-radius:10px;cursor:pointer;transition:background .12s,color .12s}
.dd-item:hover{background:rgba(59,130,246,.22);color:#fff}
.dd-left{display:flex;align-items:center;gap:7px;min-width:0;flex:1}
.dd-lbl{font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.dd-badge{padding:2px 7px;border-radius:9999px;font-size:9px;font-weight:700;letter-spacing:.02em;background:rgba(59,130,246,.2);color:#60a5fa;border:1px solid rgba(59,130,246,.32);flex-shrink:0}
.dd-badge.uhd{background:rgba(168,85,247,.2);color:#c084fc;border-color:rgba(168,85,247,.36)}
.dd-badge.audio{background:rgba(16,185,129,.18);color:#34d399;border-color:rgba(16,185,129,.32)}
.dd-right{display:flex;align-items:center;gap:6px;flex-shrink:0}
.dd-meta{font-size:10.5px;color:#94a3b8;white-space:nowrap;font-variant-numeric:tabular-nums}
.dd-item:hover .dd-meta{color:#cbd5e1}
.dd-opt{width:24px;height:24px;border-radius:9999px;border:1px solid transparent;background:rgba(255,255,255,.06);color:#94a3b8;display:inline-flex;align-items:center;justify-content:center;font-size:11px;cursor:pointer;transition:background .12s,color .12s,border-color .12s}
.dd-opt:hover{background:rgba(59,130,246,.4);color:#fff;border-color:rgba(96,165,250,.55)}
.dd-item-pl .dd-lbl{color:#38bdf8}
.dd-item-pl:hover{background:rgba(14,165,233,.22)}
.dd-loading,.dd-err{padding:10px 12px;font-size:11.5px;color:#94a3b8;display:flex;align-items:center;gap:8px;border-radius:10px}
.dd-err{color:#fca5a5}
.pl-badge{display:inline-flex;align-items:center;gap:4px;margin-left:2px;padding:2px 7px;border-radius:9999px;background:rgba(14,165,233,.2);border:1px solid rgba(56,189,248,.4);color:#7dd3fc;font-size:10px;font-weight:600;cursor:pointer}
.pl-badge:hover{background:rgba(14,165,233,.36);color:#fff}
`;
}

// ============================================================================
// SVG & Formatting Helpers
// ============================================================================

function logoSvg(): string {
  return `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/></svg>`;
}

function chevSvg(): string {
  return `<svg class="chev" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"><polyline points="6 9 12 15 18 9"/></svg>`;
}

function gearSvg(): string {
  return `<svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1 0 2.83 2 2 0 0 1-2.83 0l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>`;
}

function fmtSize(b: number): string {
  if (b < 1024) return `${b} B`;
  if (b < 1048576) return `${(b / 1024).toFixed(0)} KB`;
  if (b < 1073741824) return `${(b / 1048576).toFixed(1)} MB`;
  return `${(b / 1073741824).toFixed(2)} GB`;
}

function fmtBitrate(bps: number): string {
  if (bps < 1000) return `${bps} bps`;
  if (bps < 1e6) return `${(bps / 1000).toFixed(0)} kbps`;
  return `${(bps / 1e6).toFixed(1)} Mbps`;
}

function fmtDuration(sec?: number): string | null {
  if (!sec || !Number.isFinite(sec) || sec <= 0) return null;
  const total = Math.round(sec);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  const pad = (n: number) => String(n).padStart(2, '0');
  return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${m}:${pad(s)}`;
}

function fallbackHostName(url: string): string | null {
  try {
    return new URL(url).hostname.replace(/^www\./i, '') || null;
  } catch {
    return null;
  }
}

function variantBadge(v: MediaVariant): { text: string; cls: string } | null {
  if (v.audio_only) return { text: (v.container || 'AUD').toUpperCase(), cls: 'dd-badge audio' };
  const h = v.height || 0;
  if (h >= 2160) return { text: '4K', cls: 'dd-badge uhd' };
  if (h >= 1440) return { text: '2K', cls: 'dd-badge uhd' };
  if (h >= 720) return { text: 'HD', cls: 'dd-badge' };
  return null;
}

function extractYtIdFromUrl(rawUrl: string): string | null {
  try {
    const u = new URL(rawUrl, location.href);
    const host = u.hostname.toLowerCase();
    if (host.includes('youtu.be')) {
      const id = u.pathname.split('/').filter(Boolean)[0];
      return id && /^[A-Za-z0-9_-]{6,16}$/.test(id) ? id : null;
    }
    if (!host.includes('youtube.com')) return null;
    const v = u.searchParams.get('v');
    if (v && /^[A-Za-z0-9_-]{6,16}$/.test(v)) return v;
    const m = u.pathname.match(/^\/(shorts|live|embed)\/([A-Za-z0-9_-]{6,16})/);
    return m ? m[2] : null;
  } catch {
    return null;
  }
}

function sanitizeFileStem(name: string): string {
  return name.replace(/[\\/:*?"<>|]/g, '_').trim();
}

function effectiveDropdownVariants(media: DetectedMedia, variants?: MediaVariant[]): MediaVariant[] {
  const list = variants?.length ? variants : media.variants;
  if (list && list.length > 0) return list;
  const protoLabel =
    media.protocol === 'hls' ? 'HLS' : media.protocol === 'dash' ? 'DASH' : 'MP4';
  return [
    {
      url: media.master_url,
      label: media.filename ? `${media.filename} (${protoLabel})` : `Download Video (${protoLabel})`,
      audio_only: false,
      container: 'mp4',
    },
  ];
}

function buildQualityDropdownItems(
  dd: HTMLElement,
  media: DetectedMedia,
  variants: MediaVariant[],
  playlist: PlaylistInfo | null,
  onDownload: (variantIdx: number | undefined, directStart: boolean) => void,
  onDownloadAll: () => void,
  onPlaylist: ((pl: PlaylistInfo) => void) | undefined,
  onClose: () => void,
): void {
  const hdr = document.createElement('div');
  hdr.className = 'dd-hdr';
  const hdrBrand = document.createElement('span');
  hdrBrand.textContent = 'BarqBeam';
  const hdrTitle = document.createElement('span');
  hdrTitle.className = 'dd-title';
  const durStr = fmtDuration(media.duration);
  hdrTitle.textContent = `${variants.length} ${variants.length === 1 ? 'quality' : 'qualities'}`;
  hdr.append(hdrBrand, hdrTitle);
  dd.appendChild(hdr);

  const displayName =
    (media.page_title && !isGenericTitle(media.page_title) ? media.page_title : null) ||
    media.page_title ||
    media.filename?.replace(/\.[^.]+$/, '') ||
    fallbackHostName(media.master_url) ||
    'Video';
  const bar = document.createElement('div');
  bar.className = 'dd-video-bar';
  const nameEl = document.createElement('span');
  nameEl.className = 'dd-video-name';
  nameEl.dir = 'auto';
  nameEl.textContent = displayName;
  bar.appendChild(nameEl);
  if (durStr) {
    const durEl = document.createElement('span');
    durEl.className = 'dd-dur';
    durEl.textContent = durStr;
    bar.appendChild(durEl);
  }
  dd.appendChild(bar);

  if (playlist && playlist.items.length > 1 && onPlaylist) {
    const plItem = document.createElement('div');
    plItem.className = 'dd-item dd-item-pl';
    const plLbl = document.createElement('span');
    plLbl.className = 'dd-lbl';
    plLbl.textContent = 'Download Full Playlist';
    const plMeta = document.createElement('span');
    plMeta.className = 'dd-meta';
    plMeta.textContent = `${playlist.items.length} videos`;
    plItem.append(plLbl, plMeta);
    plItem.addEventListener('click', (e) => {
      e.stopPropagation();
      e.preventDefault();
      onPlaylist(playlist);
      onClose();
    });
    dd.appendChild(plItem);
  }

  if (variants.length > 1) {
    const allItem = document.createElement('div');
    allItem.className = 'dd-item';
    const allLbl = document.createElement('span');
    allLbl.className = 'dd-lbl';
    allLbl.textContent = 'Download All Variants';
    const allMeta = document.createElement('span');
    allMeta.className = 'dd-meta';
    allMeta.textContent = `${variants.length}`;
    allItem.append(allLbl, allMeta);
    allItem.addEventListener('click', (e) => {
      e.stopPropagation();
      e.preventDefault();
      onDownloadAll();
      onClose();
    });
    dd.appendChild(allItem);

    const sep = document.createElement('div');
    sep.style.cssText = 'height:1px;background:rgba(255,255,255,.08);margin:4px 8px';
    dd.appendChild(sep);
  }

  variants.forEach((v, i) => {
    const item = document.createElement('div');
    item.className = 'dd-item';
    item.title = 'Click to open Save As & Options dialog';

    const left = document.createElement('div');
    left.className = 'dd-left';
    const badgeInfo = variantBadge(v);
    if (badgeInfo) {
      const b = document.createElement('span');
      b.className = badgeInfo.cls;
      b.textContent = badgeInfo.text;
      left.appendChild(b);
    }
    const lbl = document.createElement('span');
    lbl.className = 'dd-lbl';
    lbl.textContent = v.label;
    left.appendChild(lbl);

    const right = document.createElement('div');
    right.className = 'dd-right';
    const parts: string[] = [];
    if (v.estimated_size) parts.push(fmtSize(v.estimated_size));
    else if (v.bandwidth) parts.push(fmtBitrate(v.bandwidth));
    if (parts.length) {
      const meta = document.createElement('span');
      meta.className = 'dd-meta';
      meta.textContent = parts.join(' · ');
      right.appendChild(meta);
    }

    const optBtn = document.createElement('button');
    optBtn.type = 'button';
    optBtn.className = 'dd-opt';
    optBtn.title = 'Open Save As & Options dialog';
    optBtn.innerHTML = gearSvg();
    optBtn.addEventListener('click', (e) => {
      e.stopPropagation();
      e.preventDefault();
      onDownload(i, false);
      onClose();
    });
    right.appendChild(optBtn);

    item.append(left, right);
    item.addEventListener('click', (e) => {
      e.stopPropagation();
      e.preventDefault();
      onDownload(i, false);
      onClose();
    });
    dd.appendChild(item);
  });
}

function adjustDropdownBounds(dd: HTMLElement, pill: HTMLElement): void {
  const pr = pill.getBoundingClientRect();
  if (pr.right < 290) dd.classList.add('flip-left');
  if (window.innerHeight - pr.bottom < 300 && pr.top > 240) dd.classList.add('flip-up');
}

// ============================================================================
// VideoOverlayManager — Main Video Player Pill
// ============================================================================

export type OnDownloadRequest = (request: MediaDownloadRequest) => void;
export type OnPlaylistRequest = (playlist: PlaylistInfo) => void;

interface Overlay {
  media: DetectedMedia;
  video: HTMLVideoElement | null;
  host: HTMLElement;
  shadow: ShadowRoot;
  pill: HTMLElement;
  labelEl: HTMLElement;
  nameEl: HTMLElement;
  chevEl: HTMLElement;
  plBadge: HTMLElement;
  dropdown: HTMLElement | null;
  rafId: number | null;
  resizeObserver: ResizeObserver | null;
  outsideListener: ((e: MouseEvent) => void) | null;
}

function queryAllVideosDeep(): HTMLVideoElement[] {
  const direct = Array.from(document.querySelectorAll('video')) as HTMLVideoElement[];
  if (direct.length > 0) return direct;
  const out: HTMLVideoElement[] = [];
  const walk = (root: Document | ShadowRoot) => {
    for (const v of root.querySelectorAll('video')) {
      out.push(v as HTMLVideoElement);
    }
    for (const el of root.querySelectorAll('*')) {
      if (el.shadowRoot) walk(el.shadowRoot);
    }
  };
  walk(document);
  return out;
}

function isYouTubeHost(): boolean {
  const host = location.hostname.toLowerCase();
  return host === 'youtube.com' || host.endsWith('.youtube.com');
}

function isYouTubeWatchLikePage(): boolean {
  return /^\/(watch|shorts|live|embed)(\/|$)/.test(location.pathname);
}

function isYouTubeInlinePreview(video: HTMLVideoElement): boolean {
  if (!isYouTubeHost()) return false;
  if (
    video.closest(
      'ytd-video-preview, #video-preview, #inline-preview-player, .ytp-inline-preview-mode',
    )
  ) {
    return true;
  }
  const inCard = video.closest(
    'ytd-rich-item-renderer, ytd-rich-grid-media, ytd-video-renderer, ytd-compact-video-renderer, ytd-grid-video-renderer, ytd-playlist-video-renderer, yt-lockup-view-model',
  );
  if (inCard && !video.closest('#movie_player')) return true;
  // Positive allowlist: on YouTube browse/home/search/channel pages, only allow the real miniplayer/watch player.
  if (!isYouTubeWatchLikePage() && !video.closest('#movie_player, ytd-miniplayer')) {
    return true;
  }
  return false;
}

function getVisibleVideoRect(
  video: HTMLVideoElement,
  vw: number,
  vh: number,
): { vr: DOMRect; left: number; top: number; right: number; bottom: number } {
  const vr = video.getBoundingClientRect();
  let left = Math.max(0, vr.left);
  let top = Math.max(0, vr.top);
  let right = Math.min(vw, vr.right);
  let bottom = Math.min(vh, vr.bottom);

  let anc: HTMLElement | null = video.parentElement;
  for (let i = 0; i < 16 && anc && anc !== document.body && anc !== document.documentElement; i++) {
    const cs = getComputedStyle(anc);
    const ox = cs.overflowX;
    const oy = cs.overflowY;
    const clipX = ox === 'hidden' || ox === 'clip' || ox === 'scroll' || ox === 'auto';
    const clipY = oy === 'hidden' || oy === 'clip' || oy === 'scroll' || oy === 'auto';
    if (clipX || clipY) {
      const ar = anc.getBoundingClientRect();
      if (clipX) {
        left = Math.max(left, ar.left);
        right = Math.min(right, ar.right);
      }
      if (clipY) {
        top = Math.max(top, ar.top);
        bottom = Math.min(bottom, ar.bottom);
      }
    }
    anc = anc.parentElement;
  }

  return { vr, left, top, right, bottom };
}

export class VideoOverlayManager {
  private overlays = new Map<string, Overlay>();
  private queuedMedia = new Map<string, { media: DetectedMedia; variants?: MediaVariant[] }>();
  private onDownload: OnDownloadRequest;
  private onPlaylist?: OnPlaylistRequest;
  private currentPlaylist: PlaylistInfo | null = null;
  private scrollHandler: (() => void) | null = null;
  private resizeHandler: (() => void) | null = null;
  private pointerMoveHandler: ((e: PointerEvent) => void) | null = null;
  private syncTimer: ReturnType<typeof setInterval> | null = null;
  private repoRafId: number | null = null;
  private lastPointerHitCheck = 0;

  constructor(onDownload: OnDownloadRequest, onPlaylist?: OnPlaylistRequest) {
    this.onDownload = onDownload;
    this.onPlaylist = onPlaylist;
    this.scrollHandler = () => this.repositionAll();
    this.resizeHandler = () => this.repositionAll();
    this.pointerMoveHandler = (e: PointerEvent) => this.handlePointerMove(e);

    window.addEventListener('scroll', this.scrollHandler, { passive: true, capture: true });
    window.addEventListener('resize', this.resizeHandler, { passive: true });
    document.addEventListener('pointermove', this.pointerMoveHandler, { passive: true, capture: true });

    // Keeps layout in sync across SPA transitions / late player expansion (0x0 -> 854x480)
    this.syncTimer = setInterval(() => {
      this.flushQueuedMedia();
      this.repositionAll();
    }, 350);
  }

  /** Attach or clear a page playlist so active video overlays expose one-click Playlist download. */
  setPlaylist(playlist: PlaylistInfo | null): void {
    this.currentPlaylist = playlist;
    for (const o of this.overlays.values()) {
      if (playlist && playlist.items.length > 1) {
        o.plBadge.textContent = `Playlist (${playlist.items.length})`;
        o.plBadge.style.display = 'inline-flex';
      } else {
        o.plBadge.style.display = 'none';
      }
    }
  }

  hasAnyOverlay(): boolean {
    return this.overlays.size > 0;
  }

  hasPointInsideAnyVideo(x: number, y: number): boolean {
    for (const o of this.overlays.values()) {
      if (!o.video) {
        if (window.innerWidth >= 200 && window.innerHeight >= 150) return true;
        continue;
      }
      if (!o.video.isConnected || isYouTubeInlinePreview(o.video)) continue;
      const vr = o.video.getBoundingClientRect();
      if (vr.width >= 150 && vr.height >= 90 && x >= vr.left && x <= vr.right && y >= vr.top && y <= vr.bottom) {
        return true;
      }
    }
    return false;
  }

  clearAll(): void {
    if (this.repoRafId !== null) {
      cancelAnimationFrame(this.repoRafId);
      this.repoRafId = null;
    }
    this.queuedMedia.clear();
    for (const o of this.overlays.values()) this.cleanup(o);
    this.overlays.clear();
  }

  // ---------- Public API ----------

  addOverlay(media: DetectedMedia, variants?: MediaVariant[]): void {
    if (dismissed.has(media.id)) return;
    // Never attach or queue the full player overlay on YouTube browse/home/search pages —
    // HoverTargetManager owns the compact card pill there.
    if (window === window.top && isYouTubeHost() && !isYouTubeWatchLikePage()) {
      const hasMiniplayer = Boolean(document.querySelector('ytd-miniplayer video'));
      if (!hasMiniplayer) return;
    }

    if (this.overlays.has(media.id)) {
      const o = this.overlays.get(media.id)!;
      const mergedVariants = variants?.length ? variants : media.variants;
      o.media = mergedVariants?.length ? { ...media, variants: mergedVariants } : media;
      o.chevEl.style.display = 'inline-flex';
      this.refreshMediaFromDom(o);
      if (o.dropdown) {
        const ddVariants = effectiveDropdownVariants(o.media);
        o.dropdown.replaceChildren();
        buildQualityDropdownItems(
          o.dropdown,
          o.media,
          ddVariants,
          this.currentPlaylist,
          (idx, directStart) => this.doDownload(o.media, ddVariants, idx, directStart),
          () => this.doDownloadAll(o.media, ddVariants),
          this.onPlaylist,
          () => this.closeDropdown(o),
        );
        adjustDropdownBounds(o.dropdown, o.pill);
      }
      this.revealOverlay(o);
      this.positionFixed(o.host, o.video);
      this.resolveOverlaps();
      return;
    }

    const video = this.findVideo(media);
    const isIframeFallback = window !== window.top && window.innerWidth >= 200 && window.innerHeight >= 150;
    if (!video && !isIframeFallback) {
      this.queuedMedia.set(media.id, { media, variants });
      return;
    }
    this.queuedMedia.delete(media.id);

    if (video) {
      // Replace any older placeholder or iframe-anchored overlay on the same <video> / player
      const prevOverlayId = video.getAttribute(OVERLAY_ATTR);
      if (prevOverlayId && prevOverlayId !== media.id) {
        this.removeOverlay(prevOverlayId);
      }
    }
    if (!video || isIframeFallback) {
      for (const [oid, existing] of Array.from(this.overlays.entries())) {
        if (existing.video === null && oid !== media.id) {
          this.removeOverlay(oid);
        }
      }
    }

    const effectiveVariants = variants?.length ? variants : media.variants;

    const host = document.createElement('barqbeam-overlay');
    host.style.cssText = `all:initial;position:fixed;z-index:${Z};display:block;pointer-events:none`;
    const shadow = host.attachShadow({ mode: 'closed' });

    const style = document.createElement('style');
    style.textContent = shadowCSS();
    shadow.appendChild(style);

    const pill = document.createElement('div');
    pill.className = 'pill';

    const logo = document.createElement('div');
    logo.className = 'logo';
    logo.innerHTML = logoSvg();
    pill.appendChild(logo);

    const labelEl = document.createElement('span');
    pill.appendChild(labelEl);

    const nameEl = document.createElement('span');
    nameEl.className = 'pill-name';
    nameEl.dir = 'auto';
    nameEl.style.display = 'none';
    pill.appendChild(nameEl);

    const plBadge = document.createElement('span');
    plBadge.className = 'pl-badge';
    if (this.currentPlaylist && this.currentPlaylist.items.length > 1) {
      plBadge.textContent = `Playlist (${this.currentPlaylist.items.length})`;
      plBadge.style.display = 'inline-flex';
    } else {
      plBadge.style.display = 'none';
    }
    plBadge.addEventListener('click', (e) => {
      e.stopPropagation();
      e.preventDefault();
      if (this.currentPlaylist && this.onPlaylist) {
        this.onPlaylist(this.currentPlaylist);
      }
    });
    pill.appendChild(plBadge);

    const chevEl = document.createElement('span');
    chevEl.innerHTML = chevSvg();
    chevEl.style.display = 'inline-flex';
    pill.appendChild(chevEl);

    const x = document.createElement('div');
    x.className = 'x';
    x.textContent = '×';
    x.addEventListener('click', (e) => {
      e.stopPropagation();
      e.preventDefault();
      dismissed.add(media.id);
      this.removeOverlay(media.id);
    });
    pill.appendChild(x);

    shadow.appendChild(pill);

    const overlay: Overlay = {
      media: effectiveVariants?.length ? { ...media, variants: effectiveVariants } : media,
      video,
      host,
      shadow,
      pill,
      labelEl,
      nameEl,
      chevEl,
      plBadge,
      dropdown: null,
      rafId: null,
      resizeObserver: null,
      outsideListener: null,
    };

    this.refreshMediaFromDom(overlay);

    pill.addEventListener('pointerenter', () => {
      this.refreshMediaFromDom(overlay);
      this.revealOverlay(overlay);
    });
    pill.addEventListener('click', (e) => {
      e.stopPropagation();
      e.preventDefault();
      const currentOverlay = this.overlays.get(media.id);
      const curMedia = currentOverlay?.media || overlay.media;
      const menuVariants = effectiveDropdownVariants(curMedia);
      this.toggleDropdown(media.id, pill, menuVariants);
    });

    if (video && typeof ResizeObserver !== 'undefined') {
      const ro = new ResizeObserver(() => this.positionFixed(host, video));
      ro.observe(video);
      if (video.parentElement) ro.observe(video.parentElement);
      overlay.resizeObserver = ro;
    }

    document.documentElement.appendChild(host);
    this.overlays.set(media.id, overlay);
    if (video) {
      video.setAttribute(OVERLAY_ATTR, media.id);
    }

    this.positionFixed(host, video);
    this.resolveOverlaps();
    this.revealOverlay(overlay);
  }

  removeOverlay(id: string): void {
    this.queuedMedia.delete(id);
    const o = this.overlays.get(id);
    if (o) {
      this.cleanup(o);
      this.overlays.delete(id);
    }
  }

  destroy(): void {
    if (this.syncTimer) clearInterval(this.syncTimer);
    if (this.scrollHandler) window.removeEventListener('scroll', this.scrollHandler, true);
    if (this.resizeHandler) window.removeEventListener('resize', this.resizeHandler);
    if (this.pointerMoveHandler) {
      document.removeEventListener('pointermove', this.pointerMoveHandler, true);
    }
    this.clearAll();
  }

  // ---------- Pinned Visibility & Positioning ----------

  private syncPillDisplay(o: Overlay): void {
    const vw = o.video?.isConnected ? o.video.getBoundingClientRect().width : window.innerWidth;
    const isNarrow = vw > 0 && vw < 520;
    o.pill.classList.toggle('compact', isNarrow);

    const topLabel = o.media.variants?.find((v) => !v.audio_only)?.height;
    const pillDur = fmtDuration(o.media.duration);
    if (isNarrow) {
      o.labelEl.textContent = topLabel ? `BarqBeam · ${topLabel}p` : 'BarqBeam';
      o.nameEl.textContent = '';
      o.nameEl.style.display = 'none';
    } else {
      o.labelEl.textContent =
        topLabel && pillDur
          ? `BarqBeam · ${topLabel}p · ${pillDur}`
          : topLabel
            ? `BarqBeam · ${topLabel}p`
            : pillDur
              ? `BarqBeam · ${pillDur}`
              : 'BarqBeam Video';

      const realTitle =
        o.media.page_title && !isGenericTitle(o.media.page_title) ? o.media.page_title : '';
      o.nameEl.textContent = realTitle;
      o.nameEl.style.display = realTitle ? 'inline-block' : 'none';
    }
    o.pill.title = o.media.page_title || o.media.filename || '';
  }

  private refreshMediaFromDom(o: Overlay): void {
    if (!o.video) {
      this.syncPillDisplay(o);
      return;
    }
    if (!o.video.isConnected) return;
    if (!o.media.page_title || isGenericTitle(o.media.page_title)) {
      const fresh = extractTitleForVideo(o.video);
      if (fresh && !isGenericTitle(fresh)) {
        const ext = o.media.variants?.[0]?.container || 'mp4';
        o.media = {
          ...o.media,
          page_title: fresh,
          filename: buildSafeFilename(fresh, ext) || o.media.filename,
        };
      }
    }
    if (!o.media.duration && Number.isFinite(o.video.duration) && o.video.duration > 0) {
      o.media = { ...o.media, duration: o.video.duration };
    }
    this.syncPillDisplay(o);
  }

  private handlePointerMove(e: PointerEvent): void {
    const now = performance.now();
    if (now - this.lastPointerHitCheck < 65) return;
    this.lastPointerHitCheck = now;

    const x = e.clientX;
    const y = e.clientY;
    for (const o of this.overlays.values()) {
      if (!o.video) {
        this.syncPillDisplay(o);
        this.revealOverlay(o);
        this.positionFixed(o.host, null);
        continue;
      }
      if (!o.video.isConnected || isYouTubeInlinePreview(o.video)) continue;
      const vr = o.video.getBoundingClientRect();
      if (vr.width < 120 || vr.height < 80) continue;
      const insideVideo = x >= vr.left && x <= vr.right && y >= vr.top && y <= vr.bottom;
      if (insideVideo || o.dropdown) {
        this.refreshMediaFromDom(o);
        this.revealOverlay(o);
        this.positionFixed(o.host, o.video);
      }
    }
  }

  private revealOverlay(o: Overlay): void {
    if (!o.pill.classList.contains('show')) {
      requestAnimationFrame(() => o.pill.classList.add('show'));
    }
  }

  private flushQueuedMedia(): void {
    if (this.queuedMedia.size === 0) return;
    for (const [id, item] of Array.from(this.queuedMedia.entries())) {
      if (this.findVideo(item.media)) {
        this.queuedMedia.delete(id);
        this.addOverlay(item.media, item.variants);
      }
    }
  }

  private resolveOverlaps(): void {
    const vh = document.documentElement.clientHeight || window.innerHeight || 1;
    const visible = Array.from(this.overlays.values()).filter(
      (o) => o.host.style.display !== 'none',
    );
    if (visible.length <= 1) return;

    visible.sort((a, b) => {
      const score = (o: Overlay): number => {
        let s = 0;
        if (o.dropdown) s += 100_000;
        if (o.video && !o.video.paused) s += 10_000;
        if (o.video) {
          const r = o.video.getBoundingClientRect();
          const centerDist = Math.abs((r.top + r.bottom) / 2 - vh / 2);
          s -= centerDist;
        }
        return s;
      };
      return score(b) - score(a);
    });

    const placed: Array<{ top: number; right: number }> = [];
    for (const o of visible) {
      const top = Number(o.host.dataset.barqbeamTop || '0');
      const right = Number(o.host.dataset.barqbeamRight || '0');
      const collides = placed.some(
        (p) => Math.abs(top - p.top) < 42 && Math.abs(right - p.right) < 220,
      );
      if (collides) {
        o.host.style.display = 'none';
      } else {
        placed.push({ top, right });
      }
    }
  }

  private repositionAll(): void {
    if (this.repoRafId !== null) return;
    this.repoRafId = requestAnimationFrame(() => {
      this.repoRafId = null;
      for (const [id, o] of Array.from(this.overlays.entries())) {
        if (!o.video) {
          const mounted = this.findVideo(o.media);
          if (mounted) {
            o.video = mounted;
            mounted.setAttribute(OVERLAY_ATTR, id);
            if (typeof ResizeObserver !== 'undefined' && !o.resizeObserver) {
              const ro = new ResizeObserver(() => this.repositionAll());
              ro.observe(mounted);
              if (mounted.parentElement) ro.observe(mounted.parentElement);
              o.resizeObserver = ro;
            }
            this.refreshMediaFromDom(o);
          }
        } else {
          const vidAttr = o.video.getAttribute('data-barqbeam-vid');
          if (
            !o.video.isConnected ||
            isYouTubeInlinePreview(o.video) ||
            (vidAttr && vidAttr !== id) ||
            o.video.getAttribute(OVERLAY_ATTR) !== id
          ) {
            this.removeOverlay(id);
            continue;
          }
        }
        this.positionFixed(o.host, o.video);
      }
      this.resolveOverlaps();
    });
  }

  private positionFixed(host: HTMLElement, video: HTMLVideoElement | null): void {
    const vw = document.documentElement.clientWidth || window.innerWidth;
    const vh = document.documentElement.clientHeight || window.innerHeight;
    if (!video) {
      if (vw >= 200 && vh >= 150) {
        host.style.display = 'block';
        host.style.top = '10px';
        host.style.right = '10px';
        host.style.left = 'auto';
        host.dataset.barqbeamTop = '10';
        host.dataset.barqbeamRight = '10';
      } else {
        host.style.display = 'none';
      }
      return;
    }
    const cs = getComputedStyle(video);
    if (
      cs.display === 'none' ||
      cs.visibility === 'hidden' ||
      cs.opacity === '0' ||
      isYouTubeInlinePreview(video)
    ) {
      host.style.display = 'none';
      return;
    }
    const { vr, left: visLeft, top: visTop, right: visRight, bottom: visBot } =
      getVisibleVideoRect(video, vw, vh);
    if (
      vr.width < 150 ||
      vr.height < 100 ||
      visRight - visLeft < 120 ||
      visBot - visTop < Math.min(150, vr.height * 0.4) ||
      vr.top < -Math.min(120, vr.height * 0.35)
    ) {
      host.style.display = 'none';
      return;
    }
    const top = Math.max(visTop + 8, vr.top + 8);
    if (top + 36 > visBot) {
      host.style.display = 'none';
      return;
    }
    const right = Math.max(10, vw - visRight + 10);
    host.style.display = 'block';
    host.style.top = `${top}px`;
    host.style.right = `${right}px`;
    host.style.left = 'auto';
    host.dataset.barqbeamTop = String(Math.round(top));
    host.dataset.barqbeamRight = String(Math.round(right));
  }

  // ---------- Dropdown ----------

  private toggleDropdown(id: string, anchor: HTMLElement, variants: MediaVariant[]): void {
    const o = this.overlays.get(id);
    if (!o) return;
    if (o.dropdown) {
      this.closeDropdown(o);
      return;
    }

    // Close any other open overlay dropdown so two menus never collide
    for (const other of this.overlays.values()) {
      if (other !== o && other.dropdown) {
        this.closeDropdown(other);
      }
    }

    this.refreshMediaFromDom(o);

    const dd = document.createElement('div');
    dd.className = 'dd';

    const effectiveVariants = effectiveDropdownVariants(o.media, variants);
    buildQualityDropdownItems(
      dd,
      o.media,
      effectiveVariants,
      this.currentPlaylist,
      (idx, directStart) => this.doDownload(o.media, effectiveVariants, idx, directStart),
      () => this.doDownloadAll(o.media, effectiveVariants),
      this.onPlaylist,
      () => this.closeDropdown(o),
    );

    anchor.appendChild(dd);
    adjustDropdownBounds(dd, anchor);
    o.dropdown = dd;
    anchor.classList.add('open');
    requestAnimationFrame(() => dd.classList.add('open'));

    const outside = (e: MouseEvent) => {
      const path = e.composedPath();
      if (!path.includes(o.host)) {
        this.closeDropdown(o);
      }
    };
    o.outsideListener = outside;
    setTimeout(() => document.addEventListener('click', outside, true), 0);
  }

  private closeDropdown(o: Overlay): void {
    if (!o.dropdown) return;
    o.pill.classList.remove('open');
    o.dropdown.classList.remove('open');
    if (o.outsideListener) {
      document.removeEventListener('click', o.outsideListener, true);
      o.outsideListener = null;
    }
    const dd = o.dropdown;
    o.dropdown = null;
    setTimeout(() => dd.remove(), 180);
  }

  // ---------- Download ----------

  private doDownload(
    media: DetectedMedia,
    variants: MediaVariant[] | undefined,
    idx: number | undefined,
    directStart: boolean,
  ): void {
    const hasRealVariants = Boolean(media.variants && media.variants.length > 0);
    const effectiveIdx = hasRealVariants ? idx : undefined;
    const chosen = effectiveIdx !== undefined && variants ? variants[effectiveIdx] : variants?.[0];
    this.onDownload({
      media: hasRealVariants && variants ? { ...media, variants } : media,
      variant_index: effectiveIdx,
      audio_url: chosen?.audio_url,
      headers: media.headers,
      direct_start: directStart,
    });
  }

  private doDownloadAll(media: DetectedMedia, variants: MediaVariant[]): void {
    for (let i = 0; i < variants.length; i++) {
      this.onDownload({
        media: { ...media, variants },
        variant_index: i,
        audio_url: variants[i]?.audio_url,
        headers: media.headers,
        direct_start: false,
      });
    }
  }

  // ---------- Find Video ----------

  private findVideo(media: DetectedMedia): HTMLVideoElement | null {
    const allVideos = queryAllVideosDeep().filter((el) => !isYouTubeInlinePreview(el));

    // 0. The detector already tagged the exact <video> this media belongs to (data-barqbeam-vid)
    const exact = allVideos.find((el) => el.getAttribute('data-barqbeam-vid') === media.id) || null;
    if (exact) {
      const r = exact.getBoundingClientRect();
      if (r.width >= 120 && r.height >= 80) return exact;
    }
    // Facebook/Instagram CDN streams are only ever attached to their verified player — never guess
    if (media.id.startsWith('fb:')) return null;

    // 1. Reuse existing tagged video for this exact media ID if connected
    for (const el of allVideos) {
      if (el.getAttribute(OVERLAY_ATTR) === media.id) {
        const r = el.getBoundingClientRect();
        if (r.width >= 150 && r.height >= 90) return el;
      }
    }
    // 2. Direct source URL match
    for (const el of allVideos) {
      const src = el.currentSrc || el.src;
      if (src && this.urlMatch(src, media.master_url)) {
        const r = el.getBoundingClientRect();
        if (r.width >= 150 && r.height >= 90) return el;
      }
      for (const s of el.querySelectorAll('source')) {
        if ((s as HTMLSourceElement).src && this.urlMatch((s as HTMLSourceElement).src, media.master_url)) {
          const r = el.getBoundingClientRect();
          if (r.width >= 150 && r.height >= 90) return el;
        }
      }
    }
    // 3. Fallback: largest visible main player video (even if upgrading an older placeholder tag!)
    let best: HTMLVideoElement | null = null;
    let area = 0;
    for (const el of allVideos) {
      const r = el.getBoundingClientRect();
      const a = r.width * r.height;
      if (a > area && r.width >= 150 && r.height >= 120) {
        area = a;
        best = el;
      }
    }
    return best;
  }

  private urlMatch(a: string, b: string): boolean {
    try {
      const ua = new URL(a);
      const ub = new URL(b);
      return ua.origin === ub.origin && ua.pathname === ub.pathname;
    } catch {
      return a === b;
    }
  }

  // ---------- Cleanup ----------

  private cleanup(o: Overlay): void {
    if (o.rafId) cancelAnimationFrame(o.rafId);
    o.resizeObserver?.disconnect();
    o.host.remove();
    if (o.video?.getAttribute(OVERLAY_ATTR) === o.media.id) {
      o.video.removeAttribute(OVERLAY_ATTR);
    }
    if (o.outsideListener) document.removeEventListener('click', o.outsideListener, true);
  }
}

// ============================================================================
// HoverTargetManager — IDM-Style Smart Hover Picker on Cards / Audio / Links
// ============================================================================

export type HoverResolveFn = (
  url: string,
  videoId?: string,
  title?: string,
) => Promise<DetectedMedia | null>;

export type HoverLinkDownloadFn = (url: string, referrer: string, filename?: string) => void;

type HoverKind = 'youtube-card' | 'reel-card' | 'video' | 'image' | 'audio' | 'link';

interface DetectedHoverTarget {
  kind: HoverKind;
  key: string;
  anchorEl: HTMLElement;
  url: string;
  videoId?: string;
  title?: string;
  filename?: string;
}

function isVideoPlatformHost(): boolean {
  const h = location.hostname.toLowerCase();
  return (
    h === 'youtube.com' ||
    h.endsWith('.youtube.com') ||
    h === 'youtu.be' ||
    h.endsWith('.youtu.be') ||
    h === 'facebook.com' ||
    h.endsWith('.facebook.com') ||
    h === 'fb.com' ||
    h.endsWith('.fb.com') ||
    h === 'instagram.com' ||
    h.endsWith('.instagram.com') ||
    h === 'tiktok.com' ||
    h.endsWith('.tiktok.com')
  );
}

function isMetaVideoHost(): boolean {
  const h = location.hostname.toLowerCase();
  return (
    h === 'facebook.com' ||
    h.endsWith('.facebook.com') ||
    h === 'fb.com' ||
    h.endsWith('.fb.com') ||
    h === 'instagram.com' ||
    h.endsWith('.instagram.com')
  );
}

function isPointInsideAnyVideoElement(x: number, y: number): boolean {
  for (const v of document.querySelectorAll('video')) {
    if (isYouTubeInlinePreview(v)) continue;
    const r = v.getBoundingClientRect();
    if (r.width >= 150 && r.height >= 100 && x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) {
      return true;
    }
  }
  return false;
}

export class HoverTargetManager {
  private host: HTMLElement;
  private shadow: ShadowRoot;
  private pill: HTMLElement;
  private labelEl: HTMLElement;
  private chevEl: HTMLElement;
  private dropdown: HTMLElement | null = null;
  private currentTarget: DetectedHoverTarget | null = null;
  private resolvedCache = new Map<string, DetectedMedia>();
  private hoveringPill = false;
  private hideTimer: ReturnType<typeof setTimeout> | null = null;
  private lastMoveAt = 0;

  private isInsideMainVideo: (x: number, y: number) => boolean;
  private onResolveUrl: HoverResolveFn;
  private onDownload: OnDownloadRequest;
  private onLinkDownload: HoverLinkDownloadFn;

  private moveHandler: (e: PointerEvent) => void;
  private scrollHandler: () => void;
  private outsideHandler: ((e: MouseEvent) => void) | null = null;

  constructor(opts: {
    isInsideMainVideo: (x: number, y: number) => boolean;
    onResolveUrl: HoverResolveFn;
    onDownload: OnDownloadRequest;
    onLinkDownload: HoverLinkDownloadFn;
  }) {
    this.isInsideMainVideo = opts.isInsideMainVideo;
    this.onResolveUrl = opts.onResolveUrl;
    this.onDownload = opts.onDownload;
    this.onLinkDownload = opts.onLinkDownload;

    this.host = document.createElement('barqbeam-hover-overlay');
    this.host.style.cssText = `all:initial;position:fixed;z-index:${Z};display:none;pointer-events:none`;
    this.shadow = this.host.attachShadow({ mode: 'closed' });

    const style = document.createElement('style');
    style.textContent = shadowCSS();
    this.shadow.appendChild(style);

    this.pill = document.createElement('div');
    this.pill.className = 'pill compact';

    const logo = document.createElement('div');
    logo.className = 'logo';
    logo.innerHTML = logoSvg();
    this.pill.appendChild(logo);

    this.labelEl = document.createElement('span');
    this.labelEl.textContent = 'BarqBeam';
    this.pill.appendChild(this.labelEl);

    this.chevEl = document.createElement('span');
    this.chevEl.innerHTML = chevSvg();
    this.pill.appendChild(this.chevEl);

    this.shadow.appendChild(this.pill);
    document.documentElement.appendChild(this.host);

    this.pill.addEventListener('pointerenter', () => {
      this.hoveringPill = true;
      this.clearHide();
    });
    this.pill.addEventListener('pointerleave', () => {
      this.hoveringPill = false;
      if (!this.dropdown) this.scheduleHide(900);
    });
    this.pill.addEventListener('click', (e) => {
      e.stopPropagation();
      e.preventDefault();
      this.handlePillClick();
    });

    this.moveHandler = (e: PointerEvent) => this.onPointerMove(e);
    this.scrollHandler = () => this.onScroll();

    document.addEventListener('pointermove', this.moveHandler, { passive: true, capture: true });
    window.addEventListener('scroll', this.scrollHandler, { passive: true, capture: true });
  }

  destroy(): void {
    this.clearHide();
    this.closeDropdown();
    document.removeEventListener('pointermove', this.moveHandler, true);
    window.removeEventListener('scroll', this.scrollHandler, true);
    this.host.remove();
  }

  private onPointerMove(e: PointerEvent): void {
    const now = performance.now();
    if (now - this.lastMoveAt < 70) return;
    this.lastMoveAt = now;

    if (this.hoveringPill || this.dropdown) return;

    const path = e.composedPath();
    if (path.some((n) => n instanceof HTMLElement && n.tagName?.startsWith('BARQBEAM-'))) {
      return;
    }

    if (this.isInsideMainVideo(e.clientX, e.clientY)) {
      if (this.currentTarget) this.scheduleHide(200);
      return;
    }

    const found = this.detectTargetAtPoint(e.clientX, e.clientY);
    if (!found) {
      if (this.currentTarget) {
        const ar = this.currentTarget.anchorEl.getBoundingClientRect();
        const pad = 16;
        const stillInside =
          e.clientX >= ar.left - pad &&
          e.clientX <= ar.right + pad &&
          e.clientY >= ar.top - pad &&
          e.clientY <= ar.bottom + pad;
        if (!stillInside) this.scheduleHide(550);
      }
      return;
    }

    this.clearHide();
    if (this.currentTarget?.key !== found.key) {
      this.currentTarget = found;
      if (found.kind === 'youtube-card') {
        this.labelEl.textContent = 'BarqBeam';
        this.chevEl.style.display = 'inline-flex';
      } else if (found.kind === 'reel-card') {
        this.labelEl.textContent = 'BarqBeam Reel';
        this.chevEl.style.display = 'none';
      } else if (found.kind === 'video') {
        this.labelEl.textContent = 'BarqBeam Video';
        this.chevEl.style.display = 'none';
      } else if (found.kind === 'image') {
        this.labelEl.textContent = 'BarqBeam Image';
        this.chevEl.style.display = 'none';
      } else if (found.kind === 'audio') {
        this.labelEl.textContent = 'BarqBeam Audio';
        this.chevEl.style.display = 'none';
      } else {
        this.labelEl.textContent = 'BarqBeam';
        this.chevEl.style.display = 'none';
      }
    }
    this.reposition();
    requestAnimationFrame(() => this.pill.classList.add('show'));
  }

  private tryExtractImageTarget(img: HTMLImageElement, isVideoHost: boolean): DetectedHoverTarget | null {
    const isVideoThumb = isVideoHost
      ? Boolean(
          img.closest('a[href*="/reel/"], a[href*="/reels/"], a[href*="/videos/"], a[href*="/watch"], a[href*="/shorts/"]') ||
            img.parentElement?.querySelector('video') ||
            img.closest('[role="article"], [role="button"]')?.querySelector('video'),
        )
      : Boolean(img.parentElement?.querySelector('video'));
    if (isVideoThumb) return null;

    const imgSrc = img.currentSrc || img.src;
    if (
      !imgSrc ||
      (!imgSrc.startsWith('http://') && !imgSrc.startsWith('https://')) ||
      isBrowserServiceWorkerMediaUrl(imgSrc)
    ) {
      return null;
    }
    const ir = img.getBoundingClientRect();
    const isSvg = imgSrc.toLowerCase().includes('.svg');
    if (
      ir.width >= 56 &&
      ir.height >= 56 &&
      ((img.naturalWidth >= 64 && img.naturalHeight >= 64) || isSvg)
    ) {
      let fname: string | undefined;
      try {
        fname = decodeURIComponent(new URL(imgSrc).pathname.split('/').pop() || '') || undefined;
      } catch {
        /* ignore */
      }
      return {
        kind: 'image',
        key: `img:${imgSrc}`,
        anchorEl: img,
        url: imgSrc,
        filename: fname,
      };
    }
    return null;
  }

  private detectTargetAtPoint(x: number, y: number): DetectedHoverTarget | null {
    const els = document.elementsFromPoint(x, y);
    const isVideoHost = isVideoPlatformHost();
    const isMetaHost = isMetaVideoHost();
    const insideVideoEl = isPointInsideAnyVideoElement(x, y);

    for (const raw of els) {
      if (!(raw instanceof HTMLElement)) continue;
      if (
        raw.closest('#movie_player, ytd-player') &&
        !raw.closest('ytd-video-preview, #video-preview, #inline-preview-player')
      ) {
        return null;
      }

      // 1. HTML5 <audio> player
      const audioEl = raw.tagName === 'AUDIO' ? (raw as HTMLAudioElement) : (raw.closest('audio') as HTMLAudioElement | null);
      if (audioEl) {
        const ar = audioEl.getBoundingClientRect();
        const src =
          audioEl.currentSrc ||
          audioEl.src ||
          (audioEl.querySelector('source') as HTMLSourceElement | null)?.src;
        if (
          src &&
          !src.startsWith('blob:') &&
          !isBrowserServiceWorkerMediaUrl(src) &&
          ar.width >= 80 &&
          ar.height >= 20
        ) {
          return {
            kind: 'audio',
            key: `audio:${src}`,
            anchorEl: audioEl,
            url: src,
            filename: undefined,
          };
        }
      }

      // 1b. Universal HTML5 <video> fallback on ANY website/player (direct HTTP source)
      const videoEl = raw.tagName === 'VIDEO' ? (raw as HTMLVideoElement) : (raw.closest('video') as HTMLVideoElement | null);
      if (videoEl && !isYouTubeInlinePreview(videoEl)) {
        const vr = videoEl.getBoundingClientRect();
        const src =
          videoEl.currentSrc ||
          videoEl.src ||
          (videoEl.querySelector('source') as HTMLSourceElement | null)?.src;
        if (
          src &&
          (src.startsWith('http://') || src.startsWith('https://')) &&
          !isBrowserServiceWorkerMediaUrl(src) &&
          vr.width >= 160 &&
          vr.height >= 120
        ) {
          let fname: string | undefined;
          try {
            fname = decodeURIComponent(new URL(src).pathname.split('/').pop() || '') || undefined;
          } catch {
            /* ignore */
          }
          return {
            kind: 'video',
            key: `video:${src}`,
            anchorEl: videoEl,
            url: src,
            filename: fname,
          };
        }
      }

      // 2. YouTube video card / thumbnail (Home, Search, Sidebar, Subscriptions)
      const ytCard = raw.closest(
        'ytd-thumbnail, ytd-rich-grid-media, ytd-video-renderer, ytd-compact-video-renderer, ytd-grid-video-renderer, ytd-playlist-video-renderer, yt-lockup-view-model',
      ) as HTMLElement | null;
      if (ytCard && !ytCard.closest('#movie_player')) {
        const link = (ytCard.querySelector('a[href*="/watch?"], a[href*="/shorts/"]') ||
          raw.closest('a[href*="/watch?"], a[href*="/shorts/"]')) as HTMLAnchorElement | null;
        if (link?.href) {
          const vid = extractYtIdFromUrl(link.href);
          if (vid) {
            const thumbBox =
              (ytCard.querySelector('ytd-thumbnail, #thumbnail, yt-thumbnail-view-model, a#thumbnail') as HTMLElement | null) ||
              ytCard;
            const tr = thumbBox.getBoundingClientRect();
            if (tr.width >= 110 && tr.height >= 60) {
              const titleEl = ytCard.querySelector('#video-title, h3 a, .yt-lockup-metadata-view-model__title');
              const title =
                titleEl?.textContent?.trim() ||
                link.getAttribute('title') ||
                link.getAttribute('aria-label') ||
                undefined;
              const canonical = link.href.includes('/shorts/')
                ? `https://www.youtube.com/shorts/${vid}`
                : `https://www.youtube.com/watch?v=${vid}`;
              return {
                kind: 'youtube-card',
                key: `ytcard:${vid}:${Math.round(tr.left)}:${Math.round(tr.top)}`,
                anchorEl: thumbBox,
                url: canonical,
                videoId: vid,
                title,
              };
            }
          }
        }
      }

      // 3. Direct YouTube watch/shorts anchor wrapping a thumbnail anywhere else on page
      const aEl = raw.closest('a[href]') as HTMLAnchorElement | null;
      if (aEl?.href) {
        const vid = extractYtIdFromUrl(aEl.href);
        const ar = aEl.getBoundingClientRect();
        if (vid && ar.width >= 110 && ar.height >= 60 && aEl.querySelector('img')) {
          const canonical = aEl.href.includes('/shorts/')
            ? `https://www.youtube.com/shorts/${vid}`
            : `https://www.youtube.com/watch?v=${vid}`;
          return {
            kind: 'youtube-card',
            key: `ytcard:${vid}:${Math.round(ar.left)}:${Math.round(ar.top)}`,
            anchorEl: aEl,
            url: canonical,
            videoId: vid,
            title: aEl.title || aEl.textContent?.trim() || undefined,
          };
        }

        // 3b. Facebook / Instagram Reels / Videos card link
        const reelNumericMatch = aEl.href.match(/\/(?:reel|reels|videos)\/(\d{6,25})/i);
        const isMetaReelLink = isMetaHost && /\/(?:reel|reels|videos)\b/i.test(aEl.href);
        if (!insideVideoEl && (reelNumericMatch || isMetaReelLink) && ar.width >= 90 && ar.height >= 90 && !aEl.querySelector('video')) {
          const reelId = reelNumericMatch?.[1];
          return {
            kind: 'reel-card',
            key: `reel:${reelId || aEl.href}:${Math.round(ar.left)}:${Math.round(ar.top)}`,
            anchorEl: aEl,
            url: aEl.href,
            videoId: reelId,
            title: aEl.getAttribute('aria-label') || aEl.title || undefined,
          };
        }

        // 4. Downloadable file link (<a download> or direct media/archive/doc extension)
        try {
          const parsed = new URL(aEl.href);
          if (
            (parsed.protocol === 'http:' || parsed.protocol === 'https:') &&
            !isBrowserServiceWorkerMediaUrl(parsed.href) &&
            (aEl.hasAttribute('download') || DOWNLOADABLE_LINK_EXT.test(parsed.href))
          ) {
            const fname =
              aEl.getAttribute('download') ||
              decodeURIComponent(parsed.pathname.split('/').pop() || '') ||
              undefined;
            if (ar.width >= 20 && ar.height >= 12) {
              return {
                kind: 'link',
                key: `link:${parsed.href}`,
                anchorEl: aEl,
                url: parsed.href,
                filename: fname || undefined,
              };
            }
          }
        } catch {
          /* ignore */
        }
      }

      // 5. Universal <img> photo detection on ANY website (skipping video/Reels thumbnails)
      if (!insideVideoEl && raw.tagName === 'IMG') {
        const target = this.tryExtractImageTarget(raw as HTMLImageElement, isVideoHost);
        if (target) return target;
      }
    }

    if (insideVideoEl) return null;

    // 6. Fallback pass: pointer-events-none descendant <img> (cards/overlays) & CSS background-image
    const vpArea = Math.max(1, window.innerWidth * window.innerHeight);
    for (const raw of els.slice(0, 8)) {
      if (!(raw instanceof HTMLElement)) continue;
      if (raw.closest('#movie_player, ytd-player')) continue;
      const rr = raw.getBoundingClientRect();
      const rArea = rr.width * rr.height;

      if (rArea > 0 && rArea < vpArea * 0.8) {
        const childImgs = raw.querySelectorAll('img');
        const limit = Math.min(childImgs.length, 6);
        for (let i = 0; i < limit; i++) {
          const img = childImgs[i] as HTMLImageElement;
          const ir = img.getBoundingClientRect();
          if (
            ir.width > 0 &&
            ir.height > 0 &&
            x >= ir.left &&
            x <= ir.right &&
            y >= ir.top &&
            y <= ir.bottom
          ) {
            const target = this.tryExtractImageTarget(img, isVideoHost);
            if (target) return target;
          }
        }
      }

      if (rr.width >= 64 && rr.height >= 64 && rArea < vpArea * 0.85) {
        const bg = getComputedStyle(raw).backgroundImage;
        const m = bg && bg.match(/url\(["']?(https?:\/\/[^"')]+)["']?\)/i);
        if (m?.[1] && !isBrowserServiceWorkerMediaUrl(m[1])) {
          const bgUrl = m[1];
          let fname: string | undefined;
          try {
            fname = decodeURIComponent(new URL(bgUrl).pathname.split('/').pop() || '') || undefined;
          } catch {
            /* ignore */
          }
          return {
            kind: 'image',
            key: `bg:${bgUrl}`,
            anchorEl: raw,
            url: bgUrl,
            filename: fname,
          };
        }
      }
    }

    return null;
  }

  private onScroll(): void {
    if (!this.dropdown && !this.hoveringPill) {
      this.clearHide();
      this.pill.classList.remove('show');
      this.host.style.display = 'none';
      this.currentTarget = null;
      return;
    }
    this.reposition();
  }

  private reposition(): void {
    const t = this.currentTarget;
    if (!t || !t.anchorEl.isConnected) {
      this.host.style.display = 'none';
      return;
    }
    const r = t.anchorEl.getBoundingClientRect();
    if (r.bottom < 0 || r.top > window.innerHeight || r.right < 0 || r.left > window.innerWidth) {
      this.host.style.display = 'none';
      return;
    }
    this.host.style.display = 'block';
    const top =
      t.kind === 'link' || (t.kind === 'image' && r.height < 110)
        ? Math.max(4, Math.min(window.innerHeight - 34, r.top - 30))
        : Math.max(4, Math.min(window.innerHeight - 34, r.top + 6));
    const right = Math.max(6, window.innerWidth - r.right + 6);
    this.host.style.top = `${top}px`;
    this.host.style.right = `${right}px`;
  }

  private clearHide(): void {
    if (this.hideTimer) {
      clearTimeout(this.hideTimer);
      this.hideTimer = null;
    }
  }

  private scheduleHide(ms: number): void {
    this.clearHide();
    this.hideTimer = setTimeout(() => {
      this.hideTimer = null;
      if (!this.hoveringPill && !this.dropdown) {
        this.pill.classList.remove('show');
        this.host.style.display = 'none';
        this.currentTarget = null;
      }
    }, ms);
  }

  private async handlePillClick(): Promise<void> {
    const t = this.currentTarget;
    if (!t) return;

    if (t.kind === 'reel-card') {
      const anchor = t.anchorEl as HTMLAnchorElement;
      if (anchor && typeof anchor.click === 'function') {
        anchor.click();
      } else {
        window.location.href = t.url;
      }
      this.scheduleHide(250);
      return;
    }

    if (t.kind === 'link' || t.kind === 'audio' || t.kind === 'video' || t.kind === 'image') {
      this.onLinkDownload(t.url, window.location.href, t.filename);
      this.scheduleHide(250);
      return;
    }

    if (this.dropdown) {
      this.closeDropdown();
      return;
    }

    const dd = document.createElement('div');
    dd.className = 'dd';
    const cacheKey = t.videoId || t.url;
    const cached = this.resolvedCache.get(cacheKey);

    if (cached && cached.variants.length > 0) {
      this.populateCardDropdown(dd, cached, t);
    } else {
      const loading = document.createElement('div');
      loading.className = 'dd-loading';
      loading.textContent = 'Detecting video qualities...';
      dd.appendChild(loading);
    }

    this.pill.appendChild(dd);
    adjustDropdownBounds(dd, this.pill);
    this.dropdown = dd;
    this.pill.classList.add('open');
    requestAnimationFrame(() => dd.classList.add('open'));

    const outside = (ev: MouseEvent) => {
      const p = ev.composedPath();
      if (!p.includes(this.host)) this.closeDropdown();
    };
    this.outsideHandler = outside;
    setTimeout(() => document.addEventListener('click', outside, true), 0);

    if (!cached || cached.variants.length === 0) {
      try {
        const media = await this.onResolveUrl(t.url, t.videoId, t.title);
        if (media && media.variants.length > 0) {
          this.resolvedCache.set(cacheKey, media);
          if (this.dropdown === dd) {
            dd.innerHTML = '';
            this.populateCardDropdown(dd, media, t);
          }
        } else if (this.dropdown === dd) {
          dd.innerHTML = '';
          const err = document.createElement('div');
          err.className = 'dd-err';
          err.textContent = 'Click to open video page first or retry';
          err.style.cursor = 'pointer';
          err.addEventListener('click', () => {
            this.onLinkDownload(t.url, window.location.href, t.title ? `${sanitizeFileStem(t.title)}.mp4` : undefined);
            this.closeDropdown();
          });
          dd.appendChild(err);
        }
      } catch {
        if (this.dropdown === dd) {
          dd.innerHTML = '<div class="dd-err">Failed to resolve video qualities</div>';
        }
      }
    }
  }

  private populateCardDropdown(
    dd: HTMLElement,
    media: DetectedMedia,
    target: DetectedHoverTarget,
  ): void {
    const mergedTitle = media.page_title || target.title;
    const mergedMedia: DetectedMedia = {
      ...media,
      page_title: mergedTitle,
      page_url: target.url,
      referrer: target.url,
    };
    buildQualityDropdownItems(
      dd,
      mergedMedia,
      mergedMedia.variants,
      null,
      (idx, directStart) => {
        const chosen = idx !== undefined ? mergedMedia.variants[idx] : mergedMedia.variants[0];
        this.onDownload({
          media: mergedMedia,
          variant_index: idx,
          audio_url: chosen?.audio_url,
          headers: mergedMedia.headers,
          direct_start: directStart,
        });
      },
      () => {
        mergedMedia.variants.forEach((v, i) =>
          this.onDownload({
            media: mergedMedia,
            variant_index: i,
            audio_url: v.audio_url,
            headers: mergedMedia.headers,
            direct_start: false,
          }),
        );
      },
      undefined,
      () => this.closeDropdown(),
    );
  }

  private closeDropdown(): void {
    if (!this.dropdown) return;
    this.pill.classList.remove('open');
    this.dropdown.classList.remove('open');
    if (this.outsideHandler) {
      document.removeEventListener('click', this.outsideHandler, true);
      this.outsideHandler = null;
    }
    const dd = this.dropdown;
    this.dropdown = null;
    setTimeout(() => dd.remove(), 180);
    if (!this.hoveringPill) this.scheduleHide(800);
  }
}
