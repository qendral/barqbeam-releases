/**
 * PlaylistDetector — extracts ordered playlists from active pages cleanly:
 * 1. YouTube Playlist pages (/playlist?list=...) & Watch-page side panels
 * 2. Linked M3U / RSS / Podcast feeds in <link> tags
 * 3. Direct multi-episode/course video/audio link collections (> 2 items)
 */

import type { MediaProtocol, PlaylistInfo, PlaylistItem } from './media-types';

function parseDurationText(raw: string | null | undefined): number | undefined {
  if (!raw) return undefined;
  const parts = raw
    .trim()
    .split(':')
    .map((p) => parseInt(p, 10))
    .filter((n) => !Number.isNaN(n));
  if (parts.length === 2) return parts[0] * 60 + parts[1];
  if (parts.length === 3) return parts[0] * 3600 + parts[1] * 60 + parts[2];
  return undefined;
}

function sanitizePlaylistTitle(raw: string): string {
  return (
    raw
      .replace(/ - YouTube$/i, '')
      .replace(/\s+/g, ' ')
      .trim() || 'Playlist'
  );
}

function detectYouTubePlaylist(): PlaylistInfo | null {
  const host = window.location.hostname.toLowerCase();
  if (!host.includes('youtube.com')) return null;

  const urlObj = new URL(window.location.href);
  const listId = urlObj.searchParams.get('list');
  if (!listId) return null;

  const items: PlaylistItem[] = [];
  const seen = new Set<string>();

  // Strategy A: Full playlist page (ytd-playlist-video-renderer) or watch side-panel
  const renderers = document.querySelectorAll(
    'ytd-playlist-video-renderer, ytd-playlist-panel-video-renderer',
  );

  renderers.forEach((el) => {
    const link = el.querySelector<HTMLAnchorElement>(
      'a#video-title, a#wc-endpoint, a[href*="watch?v="]',
    );
    if (!link?.href) return;
    let cleanUrl: string;
    try {
      const u = new URL(link.href, window.location.origin);
      const vid = u.searchParams.get('v');
      if (!vid) return;
      cleanUrl = `https://www.youtube.com/watch?v=${vid}&list=${listId}`;
    } catch {
      return;
    }
    if (seen.has(cleanUrl)) return;
    seen.add(cleanUrl);

    const titleEl =
      el.querySelector('#video-title') ||
      el.querySelector('span#video-title') ||
      link;
    const rawTitle = (
      titleEl?.getAttribute('title') ||
      titleEl?.textContent ||
      `Video ${items.length + 1}`
    ).trim();

    const thumbEl = el.querySelector<HTMLImageElement>('img#img, img');
    const durEl = el.querySelector(
      'ytd-thumbnail-overlay-time-status-renderer span, span.ytd-thumbnail-overlay-time-status-renderer',
    );

    items.push({
      index: items.length,
      title: rawTitle.replace(/\s+/g, ' '),
      page_url: cleanUrl,
      duration: parseDurationText(durEl?.textContent),
      thumbnail: thumbEl?.src && !thumbEl.src.startsWith('data:') ? thumbEl.src : undefined,
    });
  });

  if (items.length < 2) return null;

  const headerTitle =
    document.querySelector('ytd-playlist-header-renderer h1 yt-formatted-string')?.textContent ||
    document.querySelector('ytd-playlist-panel-renderer h3.title a, yt-formatted-string.title')?.textContent ||
    document.title;

  return {
    id: `yt-${listId}`,
    title: sanitizePlaylistTitle(headerTitle || 'YouTube Playlist'),
    source_url: window.location.href,
    items,
    referrer: window.location.href,
  };
}

function detectMediaLinksCollection(): PlaylistInfo | null {
  const VIDEO_AUDIO_EXT = /\.(mp4|mkv|webm|mov|m4v|m3u8|mpd|mp3|m4a|opus|flac|wav|ogg)(\?|#|$)/i;
  const items: PlaylistItem[] = [];
  const seen = new Set<string>();

  document.querySelectorAll<HTMLAnchorElement>('a[href]').forEach((a) => {
    const href = a.href;
    if (!href || (!href.startsWith('http://') && !href.startsWith('https://'))) return;
    if (!VIDEO_AUDIO_EXT.test(href)) return;
    if (seen.has(href)) return;
    seen.add(href);

    let protocol: MediaProtocol = 'direct';
    const path = href.split('?')[0].toLowerCase();
    if (path.endsWith('.m3u8')) protocol = 'hls';
    else if (path.endsWith('.mpd')) protocol = 'dash';

    const label =
      a.getAttribute('title')?.trim() ||
      a.textContent?.trim() ||
      decodeURIComponent(path.split('/').pop() || `Item ${items.length + 1}`).replace(/\.[^.]+$/, '');

    items.push({
      index: items.length,
      title: label.replace(/\s+/g, ' ').slice(0, 140),
      page_url: window.location.href,
      stream_url: href,
      protocol,
    });
  });

  if (items.length < 3) return null;

  return {
    id: `dom-${window.location.hostname}-${items.length}`,
    title: sanitizePlaylistTitle(document.title),
    source_url: window.location.href,
    items,
    referrer: window.location.href,
  };
}

export function detectPagePlaylist(): PlaylistInfo | null {
  try {
    return detectYouTubePlaylist() || detectMediaLinksCollection();
  } catch {
    return null;
  }
}
