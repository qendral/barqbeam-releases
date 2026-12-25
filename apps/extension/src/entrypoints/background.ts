import { defineBackground } from 'wxt/sandbox';
import { getBarqBeamClient, resetBarqBeamClient } from '@/lib/api-client';
import type { WsEvent } from '@/lib/api-client';
import { settingsStorage, disabledSitesStorage } from '@/lib/storage';
import { isDownloadableUrl, extractFilename } from '@/lib/utils';
import {
  StreamPairingEngine,
  stripStreamingRangeParams,
  hasStreamingByteRange,
  isBrowserServiceWorkerMediaUrl,
} from '@/lib/stream-pairing';
import {
  buildSabrDetectedMedia,
  attachPoTokenToMedia,
  decodeSabrDescriptorUrl,
  encodeSabrDescriptorUrl,
  sabrMediaNeedsPoToken,
} from '@/lib/sabr-builder';
import {
  extractYouTubeVisionOs,
  isNonVisionYouTubeUrl,
  parseYouTubeVideoId,
  pickMatchingYouTubeVariantIndex,
} from '@/lib/youtube-visionos';
import type { ExtensionSettings } from '@/types';
import type { MediaDownloadRequest, DetectedMedia, PlaylistInfo } from '@/lib/media-types';

interface CapturedRequestMeta {
  method?: string;
  headers: Record<string, string>;
  contentDisposition?: string;
  contentType?: string;
  contentLength?: number;
  ts: number;
}

export default defineBackground(() => {
  console.log('[BarqBeam] Background service worker started');

  const actionApi = browser.action ?? (browser as any).browserAction;

  let currentSettings: ExtensionSettings | null = null;
  let connectionStatus: 'connected' | 'disconnected' | 'connecting' = 'disconnected';
  let nativeHostRegistered = false;
  let altBypassUntil = 0;
  let latestYtSession: {
    videoId?: string;
    poToken?: string;
    sabrUrl?: string;
    clientName?: number;
    clientVersion?: string;
    updatedAt: number;
  } | null = null;

  const RECONNECT_ALARM = 'barqbeam-reconnect';
  const MAX_CAPTURED_URLS = 300;
  const capturedMeta = new Map<string, CapturedRequestMeta>();
  const interceptedDownloadIds = new Set<number>();

  // ============================================================================
  // Request Metadata Ring Buffer
  // ============================================================================

  function recordCaptured(url: string, updater: (entry: CapturedRequestMeta) => void) {
    if (!url || url.startsWith('http://127.0.0.1') || url.startsWith('http://localhost')) return;
    const key = stripStreamingRangeParams(url);
    let entry = capturedMeta.get(key);
    if (!entry) {
      if (capturedMeta.size >= MAX_CAPTURED_URLS) {
        const oldestKey = capturedMeta.keys().next().value;
        if (oldestKey) capturedMeta.delete(oldestKey);
      }
      entry = { headers: {}, ts: Date.now() };
      capturedMeta.set(key, entry);
    }
    entry.ts = Date.now();
    updater(entry);
  }

  function getCapturedForUrl(url: string): CapturedRequestMeta | undefined {
    return capturedMeta.get(url) || capturedMeta.get(stripStreamingRangeParams(url));
  }

  // ============================================================================
  // Initialization
  // ============================================================================

  let settingsLoadPromise: Promise<ExtensionSettings> | null = null;
  const inFlightDownloadIds = new Set<number>();

  async function getSettingsSafe(): Promise<ExtensionSettings> {
    if (currentSettings) return currentSettings;
    if (!settingsLoadPromise) {
      settingsLoadPromise = settingsStorage
        .get()
        .then((loaded) => {
          if (!currentSettings) currentSettings = loaded;
          return currentSettings;
        })
        .catch((err) => {
          settingsLoadPromise = null;
          throw err;
        });
    }
    return settingsLoadPromise;
  }

  async function init() {
    await getSettingsSafe().catch(() => {});
    updateBadge();

    try {
      await setupContextMenus();
    } catch (e) {
      console.warn('[BarqBeam] Context menu setup error:', e);
    }

    try {
      browser.alarms.create(RECONNECT_ALARM, { periodInMinutes: 0.5 });
    } catch {
      /* ignore */
    }

    await connectToBarqBeam(true);
    updateBadge();
  }

  // ============================================================================
  // Periodic Reconnection & Connection Management
  // ============================================================================

  function registerReconnectAlarmListener() {
    browser.alarms.onAlarm.addListener(async (alarm) => {
      if (alarm.name !== RECONNECT_ALARM) return;
      const settings = await getSettingsSafe().catch(() => currentSettings);
      if (!settings?.enabled || connectionStatus === 'connected') return;
      await connectToBarqBeam(false);
    });
  }

  async function ensureDesktopConnected(allowWake = true): Promise<boolean> {
    const settings = await getSettingsSafe().catch(() => currentSettings);
    const client = getBarqBeamClient({ port: settings?.port || 7899 });
    if (await client.ping()) {
      if (!nativeHostRegistered && browser.runtime?.id) {
        nativeHostRegistered = true;
        client.registerNativeHost(browser.runtime.id).catch(() => {});
      }
      return true;
    }

    if (allowWake && settings?.autoWakeApp) {
      const woken = await client.tryWakeNativeHost();
      if (woken) {
        if (browser.runtime?.id) {
          nativeHostRegistered = true;
          client.registerNativeHost(browser.runtime.id).catch(() => {});
        }
        await client.connect().catch(() => false);
        return true;
      }
    }
    return false;
  }

  async function connectToBarqBeam(allowAutoWake = false) {
    const settings = await getSettingsSafe().catch(() => currentSettings);
    if (!settings?.enabled) {
      connectionStatus = 'disconnected';
      updateBadge();
      return;
    }

    connectionStatus = 'connecting';
    updateBadge();

    const client = getBarqBeamClient({
      port: settings.port,
      onConnect: () => {
        connectionStatus = 'connected';
        updateBadge();
      },
      onDisconnect: () => {
        connectionStatus = 'disconnected';
        updateBadge();
      },
      onEvent: (event: WsEvent) => {
        if (event.type === 'resolve_page_media' && event.request_id && event.page_url) {
          resolvePageMediaForRpc(event.request_id, event.page_url).catch((e) => {
            console.warn('[BarqBeam] RPC resolve failed:', e);
            client.sendWsResponse(event.request_id!, null).catch(() => {});
          });
          return;
        }

        if (event.type === 'progress' && event.id) {
          browser.runtime
            .sendMessage({
              type: 'download_progress',
              payload: {
                id: event.id,
                downloaded: event.downloaded ?? 0,
                total: event.total ?? null,
                speed: event.speed ?? 0,
                eta: event.eta ?? null,
              },
            })
            .catch(() => {});
        } else if (event.type === 'status_changed' || event.type === 'download_added') {
          browser.runtime.sendMessage({ type: 'data_changed' }).catch(() => {});
        }
      },
      onError: (error: string) => {
        console.error('[BarqBeam] Server error:', error);
      },
    });

    let isRunning = await client.ping();
    if (!isRunning && allowAutoWake && currentSettings?.autoWakeApp) {
      isRunning = await client.tryWakeNativeHost();
    }
    if (!isRunning) {
      connectionStatus = 'disconnected';
      updateBadge();
      return;
    }

    if (!nativeHostRegistered && browser.runtime?.id) {
      nativeHostRegistered = true;
      client.registerNativeHost(browser.runtime.id).catch(() => {});
    }

    await client.connect();
    connectionStatus = 'connected';
    updateBadge();
  }

  // ============================================================================
  // JIT Webpage Media Resolution for Queued Playlist Items
  // ============================================================================

  function extractJsonAfterMarker(html: string, marker: string): any | null {
    const idx = html.indexOf(marker);
    if (idx < 0) return null;
    const braceStart = html.indexOf('{', idx);
    if (braceStart < 0) return null;
    let depth = 0;
    let inStr = false;
    let escaped = false;
    for (let i = braceStart; i < html.length && i < braceStart + 600_000; i++) {
      const ch = html[i];
      if (escaped) {
        escaped = false;
        continue;
      }
      if (ch === '\\' && inStr) {
        escaped = true;
        continue;
      }
      if (ch === '"') {
        inStr = !inStr;
        continue;
      }
      if (inStr) continue;
      if (ch === '{') depth++;
      else if (ch === '}') {
        depth--;
        if (depth === 0) {
          try {
            return JSON.parse(html.slice(braceStart, i + 1));
          } catch {
            return null;
          }
        }
      }
    }
    return null;
  }

  function parseYtVideoId(rawUrl: string): string | null {
    try {
      const u = new URL(rawUrl);
      const h = u.hostname.toLowerCase();
      if (h.includes('youtu.be')) {
        const s = u.pathname.split('/').filter(Boolean)[0];
        return s && /^[A-Za-z0-9_-]{6,16}$/.test(s) ? s : null;
      }
      if (!h.includes('youtube.com')) return null;
      const v = u.searchParams.get('v');
      if (v && /^[A-Za-z0-9_-]{6,16}$/.test(v)) return v;
      const m = u.pathname.match(/^\/(shorts|live|embed)\/([A-Za-z0-9_-]{6,16})/);
      return m ? m[2] : null;
    } catch {
      return null;
    }
  }

  async function extractYouTubeInExtension(
    pageUrl: string,
    explicitVideoId?: string,
  ): Promise<DetectedMedia | null> {
    const vid = explicitVideoId || parseYtVideoId(pageUrl);
    if (!vid) return null;

    const ytCookies = await getCookiesForUrl('https://www.youtube.com');
    const freshToken =
      latestYtSession && Date.now() - latestYtSession.updatedAt < 2 * 3600_000
        ? latestYtSession
        : null;

    // 1. Check any open YouTube tab already holding live player payload + PO token
    try {
      const tabs = await browser.tabs.query({ url: ['*://www.youtube.com/*', '*://youtube.com/*'] });
      for (const tab of tabs) {
        if (!tab.id || !tab.url?.includes(vid)) continue;
        try {
          const resp = (await browser.tabs.sendMessage(tab.id, {
            type: 'get-live-youtube-media',
            videoId: vid,
          })) as { media?: DetectedMedia | null } | undefined;
          if (resp?.media && resp.media.variants?.length > 0) {
            const matchesVid = !freshToken?.videoId || freshToken.videoId === vid;
            return attachPoTokenToMedia(
              resp.media,
              matchesVid ? freshToken?.poToken || '' : '',
              matchesVid ? freshToken?.clientName : undefined,
              matchesVid ? freshToken?.clientVersion : undefined,
              ytCookies,
              matchesVid ? freshToken?.sabrUrl : undefined,
            );
          }
        } catch {
          /* tab content script unavailable */
        }
      }
    } catch {
      /* ignore */
    }

    // 2. Fetch watch HTML with user's authenticated Chrome cookies + parse ytInitialPlayerResponse
    const canonicalUrl = `https://www.youtube.com/watch?v=${vid}`;
    try {
      const resp = await fetch(canonicalUrl, {
        credentials: 'include',
        headers: {
          'Accept-Language': 'en-US,en;q=0.9,ar;q=0.8',
        },
        signal: AbortSignal.timeout(10_000),
      });
      if (!resp.ok) return null;
      const html = await resp.text();
      const playerObj =
        extractJsonAfterMarker(html, 'ytInitialPlayerResponse =') ||
        extractJsonAfterMarker(html, 'var ytInitialPlayerResponse =');
      const sd = playerObj?.streamingData;
      if (!sd) return null;

      const title = playerObj?.videoDetails?.title
        ? String(playerObj.videoDetails.title)
        : undefined;
      const dur = playerObj?.videoDetails?.lengthSeconds
        ? parseFloat(playerObj.videoDetails.lengthSeconds)
        : undefined;
      const thumbs = playerObj?.videoDetails?.thumbnail?.thumbnails;
      const thumbUrl = Array.isArray(thumbs) && thumbs.length > 0 ? thumbs[thumbs.length - 1].url : undefined;
      const ucfg =
        playerObj?.playerConfig?.mediaCommonConfig?.mediaUstreamerRequestConfig
          ?.videoPlaybackUstreamerConfig;

      const formats = [
        ...(Array.isArray(sd.formats) ? sd.formats.map((f: any) => ({ ...f, isMuxed: true })) : []),
        ...(Array.isArray(sd.adaptiveFormats)
          ? sd.adaptiveFormats.map((f: any) => ({ ...f, isMuxed: false }))
          : []),
      ];

      if (sd.serverAbrStreamingUrl && ucfg && formats.length > 0) {
        const matchesVid = !freshToken?.videoId || freshToken.videoId === vid;
        const sabrMedia = buildSabrDetectedMedia({
          videoId: vid,
          pageUrl,
          title,
          duration: Number.isFinite(dur) ? dur : undefined,
          thumbnail: thumbUrl,
          sabrUrl: String(sd.serverAbrStreamingUrl),
          ustreamerConfig: String(ucfg),
          formats,
          poToken: matchesVid ? freshToken?.poToken : undefined,
          clientName: (matchesVid ? freshToken?.clientName : undefined) ?? 1,
          clientVersion: (matchesVid ? freshToken?.clientVersion : undefined) || '2.20250923.00.00',
          userAgent: navigator.userAgent,
          cookies: ytCookies,
        });
        if (sabrMedia && sabrMedia.variants.length > 0) {
          return sabrMedia;
        }
      }

      if (sd.hlsManifestUrl) {
        return {
          id: `yt-${vid}`,
          page_url: pageUrl,
          page_title: title,
          master_url: String(sd.hlsManifestUrl),
          protocol: 'hls',
          variants: [],
          duration: Number.isFinite(dur) ? dur : undefined,
          thumbnail: thumbUrl,
          cookies: ytCookies,
          referrer: pageUrl,
        };
      }
    } catch {
      /* ignore */
    }
    return null;
  }

  async function resolvePageMediaForRpc(requestId: string, pageUrl: string): Promise<void> {
    const client = getBarqBeamClient({ port: currentSettings?.port || 7899 });
    const ytVid = parseYtVideoId(pageUrl);
    if (ytVid && (await ensureDesktopConnected(false))) {
      try {
        const directRes = await client.extractMedia({ page_url: pageUrl, video_id: ytVid });
        if (
          directRes.success &&
          directRes.media &&
          directRes.media.variants?.some((v) => v.url && !v.url.startsWith('barqbeam-sabr://'))
        ) {
          await client.sendWsResponse(requestId, {
            ...directRes.media,
            cookies: undefined,
            referrer: undefined,
          });
          return;
        }
      } catch {
        /* Fall through to extension VISIONOS fallback */
      }
    }
    const visionResolved = await extractYouTubeVisionOs(pageUrl);
    if (visionResolved) {
      await client.sendWsResponse(requestId, visionResolved);
      return;
    }
    const ytResolved = await extractYouTubeInExtension(pageUrl);
    if (ytResolved) {
      if (!sabrMediaNeedsPoToken(ytResolved)) {
        await client.sendWsResponse(requestId, ytResolved);
        return;
      }
      await client.sendWsResponse(requestId, null);
      return;
    }

    const cookies = await getCookiesForUrl(pageUrl);
    try {
      const resp = await fetch(pageUrl, {
        credentials: 'include',
        headers: {
          'Accept-Language': 'en-US,en;q=0.9,ar;q=0.8',
        },
        signal: AbortSignal.timeout(10_000),
      });
      if (!resp.ok) {
        await client.sendWsResponse(requestId, null);
        return;
      }
      const html = await resp.text();
      const playerObj =
        extractJsonAfterMarker(html, 'ytInitialPlayerResponse =') ||
        extractJsonAfterMarker(html, 'var ytInitialPlayerResponse =');

      const pairing = new StreamPairingEngine();
      let title: string | undefined;
      let durationSec: number | undefined;
      let hlsUrl: string | undefined;
      let dashUrl: string | undefined;

      if (playerObj?.streamingData) {
        const sd = playerObj.streamingData;
        title = playerObj.videoDetails?.title;
        if (playerObj.videoDetails?.lengthSeconds) {
          durationSec = parseFloat(playerObj.videoDetails.lengthSeconds);
        }
        hlsUrl = sd.hlsManifestUrl;
        dashUrl = sd.dashManifestUrl;
        const pushFormats = (arr: any[], isMuxed: boolean) => {
          if (!Array.isArray(arr)) return;
          for (const f of arr) {
            if (!f?.url || /[?&](?:sabr|ump)=1\b/i.test(String(f.url))) continue;
            const mimeRaw = String(f.mimeType || '');
            const codecMatch = mimeRaw.match(/codecs="([^"]+)"/i);
            pairing.addTrack({
              url: String(f.url),
              mimeType: mimeRaw.split(';')[0].trim(),
              codecs: codecMatch?.[1],
              width: f.width,
              height: f.height,
              bitrate: f.averageBitrate || f.bitrate,
              contentLength: f.contentLength ? parseInt(f.contentLength, 10) : undefined,
              audioChannels: f.audioChannels,
              isMuxed,
              qualityLabel: f.qualityLabel,
            });
          }
        };
        pushFormats(sd.formats, true);
        pushFormats(sd.adaptiveFormats, false);
      }

      const variants = pairing.buildPairedVariants(durationSec);
      if (variants.length > 0) {
        const media: DetectedMedia = {
          id: `rpc-${Date.now()}`,
          page_url: pageUrl,
          page_title: title,
          master_url: variants[0].url,
          protocol: 'direct',
          variants,
          duration: durationSec,
          cookies,
          referrer: pageUrl,
        };
        await client.sendWsResponse(requestId, media);
        return;
      }

      // Check inline .m3u8 / .mpd / .mp4 links in HTML
      const m3u8Match = html.match(/https?:\/\/[^"'\\\s<>]+\.m3u8(?:\?[^"'\\\s<>]*)?/i);
      const mpdMatch = html.match(/https?:\/\/[^"'\\\s<>]+\.mpd(?:\?[^"'\\\s<>]*)?/i);
      const mp4Match = html.match(/https?:\/\/[^"'\\\s<>]+\.mp4(?:\?[^"'\\\s<>]*)?/i);
      const streamUrl = hlsUrl || dashUrl || m3u8Match?.[0] || mpdMatch?.[0] || mp4Match?.[0];
      if (streamUrl) {
        const protocol =
          hlsUrl || m3u8Match
            ? 'hls'
            : dashUrl || mpdMatch
              ? 'dash'
              : 'direct';
        await client.sendWsResponse(requestId, {
          id: `rpc-${Date.now()}`,
          page_url: pageUrl,
          page_title: title,
          master_url: streamUrl.replace(/\\u0026/g, '&'),
          protocol,
          variants: [],
          cookies,
          referrer: pageUrl,
        });
        return;
      }
    } catch (e) {
      console.warn('[BarqBeam] Page media scan error:', e);
    }

    await client.sendWsResponse(requestId, null);
  }

  // ============================================================================
  // Context Menus
  // ============================================================================

  async function setupContextMenus() {
    await browser.contextMenus.removeAll();

    browser.contextMenus.create({
      id: 'download-with-barqbeam',
      title: 'Download with BarqBeam',
      contexts: ['link', 'video', 'audio', 'image'],
    });

    browser.contextMenus.create({
      id: 'download-video-barqbeam',
      title: 'Download Video with BarqBeam',
      contexts: ['video', 'page'],
    });

    browser.contextMenus.create({
      id: 'download-playlist-barqbeam',
      title: 'Download Playlist with BarqBeam',
      contexts: ['page'],
    });

    browser.contextMenus.create({
      id: 'download-selected-links',
      title: 'Download selected links with BarqBeam',
      contexts: ['selection'],
    });

    browser.contextMenus.create({
      id: 'download-all-links',
      title: 'Download all links with BarqBeam',
      contexts: ['page'],
    });

    browser.contextMenus.create({
      id: 'separator-1',
      type: 'separator',
      contexts: ['page', 'link', 'selection'],
    });

    browser.contextMenus.create({
      id: 'toggle-site',
      title: 'Disable BarqBeam on this site',
      contexts: ['page', 'link'],
    });
  }

  browser.contextMenus.onClicked.addListener(async (info, tab) => {
    switch (info.menuItemId) {
      case 'download-with-barqbeam':
        if (info.linkUrl) {
          await handleDownload(info.linkUrl, tab?.url);
          if (tab?.id) browser.tabs.sendMessage(tab.id, { type: 'show-toast', count: 1 }).catch(() => {});
        } else if (info.srcUrl) {
          await handleDownload(info.srcUrl, tab?.url);
          if (tab?.id) browser.tabs.sendMessage(tab.id, { type: 'show-toast', count: 1 }).catch(() => {});
        }
        break;

      case 'download-video-barqbeam':
        if (tab?.id) {
          const fallbackToTabMedia = async (): Promise<boolean> => {
            const tabMap = tabDetectedMedia.get(tab.id!);
            const list = tabMap ? Array.from(tabMap.values()) : [];
            const fallbackMedia = list.length > 0 ? list[list.length - 1] : null;
            if (!fallbackMedia) return false;
            const ready = await ensureDesktopConnected(true);
            if (ready) {
              const bestIdx = 0;
              const chosen = fallbackMedia.variants[bestIdx];
              const enriched = await enrichMediaRequest({
                media: fallbackMedia,
                variant_index: fallbackMedia.variants.length > 0 ? bestIdx : undefined,
                audio_url: chosen?.audio_url,
                headers: fallbackMedia.headers,
                direct_start: false,
              });
              await getBarqBeamClient().downloadMedia(enriched);
              browser.tabs.sendMessage(tab.id!, { type: 'show-toast', count: 1 }, { frameId: 0 }).catch(() => {});
              return true;
            }
            return false;
          };

          try {
            const stored = (await browser.storage.local.get('lastRightClick')) as {
              lastRightClick?: { x: number; y: number };
            };
            const targetFrameId = info.frameId ?? 0;
            const resp = (await browser.tabs.sendMessage(
              tab.id,
              {
                type: 'get-video-at-point',
                x: stored?.lastRightClick?.x ?? 0,
                y: stored?.lastRightClick?.y ?? 0,
              },
              { frameId: targetFrameId },
            )) as { request?: MediaDownloadRequest };

            if (resp?.request) {
              const ready = await ensureDesktopConnected(true);
              if (ready) {
                const enriched = await enrichMediaRequest({ ...resp.request, direct_start: false });
                await getBarqBeamClient().downloadMedia(enriched);
                browser.tabs.sendMessage(tab.id, { type: 'show-toast', count: 1 }, { frameId: 0 }).catch(() => {});
              } else if (resp.request.media.protocol === 'direct') {
                await handleDownload(
                  resp.request.media.master_url,
                  resp.request.media.referrer,
                  resp.request.media.filename || undefined,
                );
              }
            } else if (!(await fallbackToTabMedia()) &&
              info.srcUrl &&
              !info.srcUrl.startsWith('blob:') &&
              !info.srcUrl.startsWith('data:') &&
              /\.(mp4|webm|m3u8|mpd|mkv|mov|m4v|flv)/i.test(info.srcUrl)
            ) {
              await handleDownload(info.srcUrl, tab.url);
              browser.tabs.sendMessage(tab.id, { type: 'show-toast', count: 1 }, { frameId: 0 }).catch(() => {});
            }
          } catch {
            if (!(await fallbackToTabMedia()) &&
              info.srcUrl &&
              !info.srcUrl.startsWith('blob:') &&
              !info.srcUrl.startsWith('data:') &&
              /\.(mp4|webm|m3u8|mpd|mkv|mov|m4v|flv)/i.test(info.srcUrl)
            ) {
              await handleDownload(info.srcUrl, tab?.url);
            }
          }
        }
        break;

      case 'download-playlist-barqbeam':
        if (tab?.id) {
          try {
            const resp = (await browser.tabs.sendMessage(tab.id, {
              type: 'get-page-playlist',
            })) as { playlist?: PlaylistInfo | null };
            if (resp?.playlist && resp.playlist.items.length > 0) {
              await handlePlaylistDownload(resp.playlist);
              browser.tabs
                .sendMessage(tab.id, { type: 'show-toast', count: resp.playlist.items.length })
                .catch(() => {});
            } else {
              browser.notifications.create({
                type: 'basic',
                iconUrl: 'icon/128.png',
                title: 'BarqBeam',
                message: 'No playlist items detected on this page.',
              });
            }
          } catch (e) {
            console.warn('[BarqBeam] Playlist query failed:', e);
          }
        }
        break;

      case 'download-selected-links':
        if (tab?.id) {
          try {
            const response = (await browser.tabs.sendMessage(tab.id, {
              type: 'get-selected-links',
            })) as { links?: string[] };
            const links = response?.links || [];
            if (links.length === 0) {
              browser.notifications.create({
                type: 'basic',
                iconUrl: 'icon/128.png',
                title: 'BarqBeam',
                message: 'No links found in selection',
              });
            } else if (links.length === 1) {
              await handleDownload(links[0], tab.url);
              browser.tabs.sendMessage(tab.id, { type: 'show-toast', count: 1 }).catch(() => {});
            } else {
              await handleBatchDownload(links, tab.url);
              browser.tabs.sendMessage(tab.id, { type: 'show-toast', count: links.length }).catch(() => {});
            }
          } catch (error) {
            console.error('[BarqBeam] Failed to get selected links:', error);
          }
        }
        break;

      case 'download-all-links':
        if (tab?.id) {
          browser.tabs.sendMessage(tab.id, { type: 'get-all-links' }).catch(() => {});
        }
        break;

      case 'toggle-site':
        if (tab?.url) {
          try {
            const hostname = new URL(tab.url).hostname;
            const isNowDisabled = await disabledSitesStorage.toggle(hostname);
            if (currentSettings?.showNotifications) {
              browser.notifications.create({
                type: 'basic',
                iconUrl: 'icon/128.png',
                title: 'BarqBeam',
                message: isNowDisabled ? `Disabled on ${hostname}` : `Enabled on ${hostname}`,
              });
            }
          } catch (error) {
            console.error('[BarqBeam] Failed to toggle site:', error);
          }
        }
        break;
    }
  });

  // ============================================================================
  // Download Interception (onDeterminingFilename + onCreated + Content-Disposition)
  // ============================================================================

  const DOWNLOADABLE_MIME_TYPES = new Set([
    'application/zip',
    'application/x-rar-compressed',
    'application/vnd.rar',
    'application/x-7z-compressed',
    'application/x-tar',
    'application/gzip',
    'application/x-bzip2',
    'application/x-xz',
    'application/octet-stream',
    'application/x-msdownload',
    'application/x-msi',
    'application/vnd.microsoft.portable-executable',
    'application/x-apple-diskimage',
    'application/x-iso9660-image',
    'application/vnd.android.package-archive',
    'video/mp4',
    'video/x-matroska',
    'video/x-msvideo',
    'video/quicktime',
    'video/webm',
    'audio/mpeg',
    'audio/flac',
    'audio/wav',
    'audio/mp4',
    'audio/aac',
    'audio/ogg',
    'audio/opus',
    'application/pdf',
    'application/epub+zip',
    'application/vnd.ms-excel',
    'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
    'application/msword',
    'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
    'application/vnd.ms-powerpoint',
    'application/vnd.openxmlformats-officedocument.presentationml.presentation',
    'image/jpeg',
    'image/png',
    'image/webp',
    'image/gif',
    'image/avif',
    'image/bmp',
    'image/svg+xml',
    'image/tiff',
    'image/x-icon',
    'image/vnd.microsoft.icon',
  ]);

  function isDownloadableMimeType(mimeType: string | undefined): boolean {
    if (!mimeType) return false;
    const lowerMime = mimeType.toLowerCase().split(';')[0].trim();
    return lowerMime.startsWith('image/') || DOWNLOADABLE_MIME_TYPES.has(lowerMime);
  }

  function isAttachmentDisposition(headerVal: string | undefined): boolean {
    if (!headerVal) return false;
    return /^\s*attachment/i.test(headerVal);
  }

  function filenameFromContentDisposition(headerVal: string | undefined): string {
    if (!headerVal) return '';
    const star = headerVal.match(/filename\*\s*=\s*(?:UTF-8''|utf-8'')([^;]+)/i);
    if (star?.[1]) {
      const raw = star[1].trim().replace(/^"|"$/g, '');
      try {
        return decodeURIComponent(raw);
      } catch {
        return raw;
      }
    }
    const plain = headerVal.match(/filename\s*=\s*"?([^";]+)"?/i);
    return plain?.[1]?.trim() || '';
  }

  const headerProbeCache = new Map<
    string,
    { ts: number; contentDisposition?: string; contentType?: string }
  >();

  /**
   * Ask the server how it describes this download when neither the browser download
   * item nor webRequest has given us Content-Disposition/Content-Type yet. HEAD first,
   * then a 1-byte ranged GET for hosts that reject HEAD (same as the desktop engine).
   */
  async function probeDownloadHeaders(
    url: string,
  ): Promise<{ contentDisposition?: string; contentType?: string }> {
    const cached = headerProbeCache.get(url);
    if (cached && Date.now() - cached.ts < 10_000) return cached;
    const pick = (res: Response) => ({
      contentDisposition: res.headers.get('content-disposition') || undefined,
      contentType: res.headers.get('content-type') || undefined,
    });
    let result: { contentDisposition?: string; contentType?: string } = {};
    try {
      const head = await fetch(url, {
        method: 'HEAD',
        credentials: 'include',
        redirect: 'follow',
        signal: AbortSignal.timeout(3000),
      });
      if (head.ok || head.status === 206) {
        const h = pick(head);
        if (h.contentDisposition || h.contentType) result = h;
      }
    } catch {
      /* fall through to ranged GET */
    }
    if (!result.contentDisposition && !result.contentType) {
      try {
        const res = await fetch(url, {
          method: 'GET',
          credentials: 'include',
          redirect: 'follow',
          headers: { Range: 'bytes=0-0' },
          signal: AbortSignal.timeout(3000),
        });
        const h = pick(res);
        try {
          await res.body?.cancel();
        } catch {
          /* ignore */
        }
        if (res.ok || res.status === 206) result = h;
      } catch {
        /* ignore */
      }
    }
    headerProbeCache.set(url, { ts: Date.now(), ...result });
    if (headerProbeCache.size > 100) {
      const oldest = headerProbeCache.keys().next().value;
      if (oldest !== undefined) headerProbeCache.delete(oldest);
    }
    return result;
  }

  interface BrowserDownloadItem {
    id: number;
    url: string;
    finalUrl?: string;
    referrer?: string;
    filename?: string;
    mime?: string;
    totalBytes: number;
  }

  async function maybeInterceptBrowserDownload(
    downloadItem: BrowserDownloadItem,
    suggestedFilename?: string,
  ): Promise<boolean> {
    if (interceptedDownloadIds.has(downloadItem.id) || inFlightDownloadIds.has(downloadItem.id)) {
      return false;
    }
    inFlightDownloadIds.add(downloadItem.id);
    try {
      const settings = await getSettingsSafe();
      if (!settings.enabled || !settings.autoIntercept) return false;

      if (Date.now() < altBypassUntil) {
        return false;
      }

      const targetUrl = downloadItem.finalUrl || downloadItem.url;
      if (
        !targetUrl ||
        targetUrl.startsWith('blob:') ||
        targetUrl.startsWith('data:') ||
        targetUrl.startsWith('chrome-extension:') ||
        targetUrl.startsWith('moz-extension:') ||
        targetUrl.startsWith('http://127.0.0.1') ||
        targetUrl.startsWith('http://localhost') ||
        isBrowserServiceWorkerMediaUrl(targetUrl) ||
        isBrowserServiceWorkerMediaUrl(downloadItem.url)
      ) {
        return false;
      }

      try {
        const host = new URL(downloadItem.referrer || targetUrl).hostname;
        if (host && (await disabledSitesStorage.isDisabled(host))) return false;
      } catch {
        /* ignore */
      }

      const captured = getCapturedForUrl(targetUrl) || getCapturedForUrl(downloadItem.url);
      let contentDisposition = captured?.contentDisposition;
      let contentType = captured?.contentType;
      const isAttachment = isAttachmentDisposition(contentDisposition);

      if (settings.skipPostDownloads && captured?.method === 'POST' && !isAttachment) {
        return false;
      }

      const knownSize =
        downloadItem.totalBytes > 0
          ? downloadItem.totalBytes
          : captured?.contentLength || 0;
      const minBytes = (settings.minInterceptSizeKb || 0) * 1024;
      if (minBytes > 0 && knownSize > 0 && knownSize < minBytes && !isAttachment) {
        return false;
      }

      const baseName = (name?: string) => (name || '').split(/[\\/]/).pop() || '';
      let rawName =
        suggestedFilename ||
        downloadItem.filename ||
        filenameFromContentDisposition(contentDisposition) ||
        '';

      const matchDownload = (name: string, disposition: string | undefined, mime: string | undefined) => {
        const clean = baseName(name);
        const attachment =
          Boolean(settings.interceptOnContentDisposition) && isAttachmentDisposition(disposition);
        const pattern =
          isDownloadableUrl(targetUrl, settings.interceptPatterns) ||
          (clean.length > 0 &&
            isDownloadableUrl(`https://local.invalid/${encodeURIComponent(clean)}`, settings.interceptPatterns));
        const byMime = isDownloadableMimeType(mime);
        return attachment || pattern || byMime;
      };

      let matched = matchDownload(rawName, contentDisposition, downloadItem.mime || contentType);

      // Download endpoints without a file extension (e.g. /api/file/ID?download) carry
      // the real filename in Content-Disposition/Content-Type. If neither the browser
      // nor webRequest exposed those headers yet, ask the server directly.
      if (!matched && !isAttachment) {
        const probed = await probeDownloadHeaders(targetUrl);
        if (probed.contentDisposition) contentDisposition = probed.contentDisposition;
        if (probed.contentType) contentType = probed.contentType;
        if (!rawName && contentDisposition) {
          rawName = filenameFromContentDisposition(contentDisposition);
        }
        matched = matchDownload(rawName, contentDisposition, downloadItem.mime || contentType);
      }

      if (!matched) {
        return false;
      }

      interceptedDownloadIds.add(downloadItem.id);
      if (interceptedDownloadIds.size > 200) {
        const first = interceptedDownloadIds.values().next().value;
        if (first !== undefined) interceptedDownloadIds.delete(first);
      }

      const ready = await ensureDesktopConnected(true);
      if (!ready) {
        interceptedDownloadIds.delete(downloadItem.id);
        if (settings.fallbackToBrowser) return false;
        browser.notifications.create({
          type: 'basic',
          iconUrl: 'icon/128.png',
          title: 'BarqBeam Not Running',
          message: 'Start BarqBeam to intercept downloads',
        });
        return false;
      }

      try {
        await browser.downloads.cancel(downloadItem.id);
        await browser.downloads.erase({ id: downloadItem.id });
      } catch (error) {
        console.warn('[BarqBeam] Could not cancel browser download cleanly:', error);
      }

      const fname = baseName(rawName) || undefined;
      await handleDownload(targetUrl, downloadItem.referrer, fname, captured);
      showToastInTab(1);
      return true;
    } finally {
      inFlightDownloadIds.delete(downloadItem.id);
    }
  }

  function setupDownloadInterception() {
    const downloadsApi = browser.downloads as any;
    if (downloadsApi.onDeterminingFilename) {
      downloadsApi.onDeterminingFilename.addListener(
        (item: BrowserDownloadItem, suggest: (suggestion?: any) => void) => {
          const fallbackTimer = setTimeout(() => {
            try {
              suggest();
            } catch {
              /* already called */
            }
          }, 3500);

          maybeInterceptBrowserDownload(item, item.filename)
            .catch(() => false)
            .finally(() => {
              clearTimeout(fallbackTimer);
              try {
                suggest();
              } catch {
                /* ignore */
              }
            });
          return true;
        },
      );
    }

    browser.downloads.onCreated.addListener(async (downloadItem) => {
      // Wait briefly when onDeterminingFilename exists so final redirect/Content-Disposition runs first
      if ((browser.downloads as any).onDeterminingFilename) {
        const tryFromCreated = async (attempt: number) => {
          if (interceptedDownloadIds.has(downloadItem.id)) return;
          if (inFlightDownloadIds.has(downloadItem.id)) {
            if (attempt < 5) setTimeout(() => void tryFromCreated(attempt + 1), 400);
            return;
          }
          let fresh: BrowserDownloadItem | undefined;
          try {
            const [found] = await browser.downloads.search({ id: downloadItem.id });
            if (found) fresh = found as unknown as BrowserDownloadItem;
          } catch {
            /* ignore */
          }
          await maybeInterceptBrowserDownload(fresh || (downloadItem as BrowserDownloadItem)).catch(
            () => {},
          );
          // The download may only receive its real filename/mime a moment after creation;
          // retry once when the first pass had no metadata to match against.
          if (
            attempt < 2 &&
            !interceptedDownloadIds.has(downloadItem.id) &&
            !inFlightDownloadIds.has(downloadItem.id)
          ) {
            setTimeout(() => void tryFromCreated(attempt + 1), 400);
          }
        };
        setTimeout(() => void tryFromCreated(0), 180);
      } else {
        await maybeInterceptBrowserDownload(downloadItem as BrowserDownloadItem);
      }
    });
  }

  // ============================================================================
  // Stream + Live Request Header Capture via webRequest
  // ============================================================================

  const EXT_PATTERN = /\.(m3u8|mpd|mp4|webm|mkv|mov|m4v|flv)(\?|#|$)/i;
  const MANIFEST_MIMES = new Set([
    'application/vnd.apple.mpegurl',
    'application/x-mpegurl',
    'audio/mpegurl',
    'audio/x-mpegurl',
    'application/dash+xml',
  ]);
  const VIDEO_MIMES = new Set([
    'video/mp4',
    'video/webm',
    'video/x-matroska',
    'video/mp2t',
    'video/quicktime',
    'video/x-flv',
  ]);
  const AD_DOMAINS =
    /doubleclick\.net|googlesyndication|googleadservices|facebook\.com\/tr|analytics|adserver|adsystem|sabavision\.com|imasdk\.googleapis|moatads|serving-sys\.com/i;
  const PROBE_MEDIA_PATTERN =
    /tiktok_web_login_static|ttwstatic\.com\/obj\/.*playback\d*\.mp4|(?:^|[/_-])(?:codec[_-]?test|hevc[_-]?test|av1[_-]?test|blank|empty|silent|spacer|dummy)\.(?:mp4|webm)/i;
  const SKIP_TYPES = new Set(['image', 'stylesheet', 'font', 'beacon', 'csp_report', 'ping']);

  const sentUrls = new Map<string, Set<string>>();
  const pendingStreamUrls = new Map<
    string,
    Array<{
      url: string;
      protocol?: string;
      meta?: { mimeType?: string; contentLength?: number; hasByteRange?: boolean };
    }>
  >();
  const tabDetectedMedia = new Map<number, Map<string, DetectedMedia>>();
  const MAX_TAB_MEDIA = 25;

  function urlBase(url: string): string {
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

  function updateTabBadge(tabId: number): void {
    if (!actionApi || tabId < 0) return;
    if (!currentSettings?.enabled || connectionStatus !== 'connected') return;
    const count = tabDetectedMedia.get(tabId)?.size ?? 0;
    try {
      actionApi.setBadgeText({ text: count > 0 ? String(count) : '', tabId });
      if (count > 0) {
        actionApi.setBadgeBackgroundColor({ color: '#2563eb', tabId });
      }
    } catch {
      /* ignore */
    }
  }

  function recordTabMedia(tabId: number, media: DetectedMedia, replaceRaw = false): void {
    if (tabId < 0) return;
    let tabMap = tabDetectedMedia.get(tabId);
    if (!tabMap) {
      tabMap = new Map();
      tabDetectedMedia.set(tabId, tabMap);
    }

    if (replaceRaw) {
      const targetBase = urlBase(media.master_url);
      for (const [k, existing] of tabMap.entries()) {
        if (k.startsWith('raw:') && urlBase(existing.master_url) === targetBase) {
          tabMap.delete(k);
        }
      }
    }

    if (!tabMap.has(media.id) && tabMap.size >= MAX_TAB_MEDIA) {
      const oldestKey = tabMap.keys().next().value;
      if (oldestKey) tabMap.delete(oldestKey);
    }
    // Re-insert so newest / updated stays at the end
    tabMap.delete(media.id);
    tabMap.set(media.id, media);
    updateTabBadge(tabId);
    browser.runtime.sendMessage({ type: 'tab_media_changed', tabId }).catch(() => {});
  }

  function clearTabStreams(tabId: number): void {
    const prefix = `${tabId}:`;
    for (const key of Array.from(sentUrls.keys())) {
      if (key.startsWith(prefix)) sentUrls.delete(key);
    }
    for (const key of Array.from(pendingStreamUrls.keys())) {
      if (key.startsWith(prefix)) pendingStreamUrls.delete(key);
    }
    tabDetectedMedia.delete(tabId);
    updateTabBadge(tabId);
    browser.runtime.sendMessage({ type: 'tab_media_changed', tabId }).catch(() => {});
  }

  function markSent(tabId: number, frameId: number, url: string): boolean {
    const tfKey = `${tabId}:${frameId}`;
    let set = sentUrls.get(tfKey);
    if (!set) {
      set = new Set();
      sentUrls.set(tfKey, set);
    }
    const key = urlBase(url);
    if (set.has(key)) return false;
    set.add(key);
    return true;
  }

  function notifyContentScript(
    tabId: number,
    url: string,
    protocol?: string,
    meta?: { mimeType?: string; contentLength?: number; hasByteRange?: boolean },
    frameId = 0,
  ): void {
    const proto = protocol || 'direct';
    const mimeLower = (meta?.mimeType || '').toLowerCase();
    const isAdaptiveNoise =
      Boolean(meta?.hasByteRange) ||
      url.includes('videoplayback') ||
      url.includes('efg=') ||
      /\/DASH_/i.test(url) ||
      mimeLower.startsWith('audio/');
    if (proto === 'hls' || proto === 'dash' || (proto === 'direct' && !isAdaptiveNoise)) {
      const rawKey = `raw:${urlBase(url)}`;
      const captured = getCapturedForUrl(url);
      const rawHeaders = stripCookieFromHeaders(captured?.headers);
      browser.tabs
        .get(tabId)
        .then((tab) => {
          const fname = extractFilename(url);
          const rawMedia: DetectedMedia = {
            id: rawKey,
            page_url: tab?.url || '',
            page_title: tab?.title || fname || undefined,
            master_url: url,
            protocol: proto as 'hls' | 'dash' | 'direct',
            variants: [],
            mime_type: meta?.mimeType,
            filename: fname || undefined,
            referrer: rawHeaders?.Referer || rawHeaders?.referer || tab?.url || undefined,
            headers: rawHeaders,
          };
          const existingMap = tabDetectedMedia.get(tabId);
          // Do not insert raw placeholder if a rich detected media for same URL already exists
          const alreadyDetailed = existingMap
            ? Array.from(existingMap.entries()).some(
                ([k, m]) => !k.startsWith('raw:') && urlBase(m.master_url) === urlBase(url),
              )
            : false;
          if (!alreadyDetailed) {
            recordTabMedia(tabId, rawMedia, false);
          }
        })
        .catch(() => {});
    }

    if (!markSent(tabId, frameId, url)) return;
    const tfKey = `${tabId}:${frameId}`;
    browser.tabs
      .sendMessage(tabId, { type: 'stream-detected', url, protocol, meta }, { frameId })
      .catch(() => {
        const set = sentUrls.get(tfKey);
        if (set) set.delete(urlBase(url));
        let pending = pendingStreamUrls.get(tfKey);
        if (!pending) {
          pending = [];
          pendingStreamUrls.set(tfKey, pending);
        }
        if (!pending.some((p) => urlBase(p.url) === urlBase(url))) {
          pending.push({ url, protocol, meta });
        }
      });
  }

  function setupStreamAndHeaderCapture(): void {
    browser.tabs.onRemoved.addListener((tabId) => {
      clearTabStreams(tabId);
    });
    browser.tabs.onUpdated.addListener((tabId, info) => {
      if (info.status === 'loading') {
        clearTabStreams(tabId);
      }
    });

    // 1. Track request methods & detect manifest/adaptive URLs
    try {
      browser.webRequest.onBeforeRequest.addListener(
        (details) => {
          const url = details.url;
          if (!url || url.startsWith('http://localhost') || url.startsWith('http://127.0.0.1')) return;
          recordCaptured(url, (entry) => {
            entry.method = details.method;
          });

          if (details.tabId < 0) return;
          if (SKIP_TYPES.has(details.type as string)) return;
          if (AD_DOMAINS.test(url) || PROBE_MEDIA_PATTERN.test(url) || isBrowserServiceWorkerMediaUrl(url)) return;
          if (/[?&](?:sabr|ump)=1\b/i.test(url)) return;

          const frameId = details.frameId >= 0 ? details.frameId : 0;
          const isRangeUrl = hasStreamingByteRange(url);
          if (url.includes('videoplayback')) {
            const clean = stripStreamingRangeParams(url);
            notifyContentScript(
              details.tabId,
              clean,
              'direct',
              isRangeUrl ? { hasByteRange: true } : undefined,
              frameId,
            );
            return;
          }

          if (!EXT_PATTERN.test(url)) return;
          let protocol: string = 'direct';
          if (/\.m3u8(\?|#|$)/i.test(url)) protocol = 'hls';
          else if (/\.mpd(\?|#|$)/i.test(url)) protocol = 'dash';

          const clean = stripStreamingRangeParams(url);
          notifyContentScript(
            details.tabId,
            clean,
            protocol,
            isRangeUrl ? { hasByteRange: true } : undefined,
            frameId,
          );
        },
        { urls: ['<all_urls>'] },
        [],
      );
    } catch (e) {
      console.warn('[BarqBeam] webRequest.onBeforeRequest unavailable:', e);
    }

    // 2. Capture live outbound Auth/Cookie/User-Agent/Referer/Origin headers
    const attachSendHeadersListener = (specs: any[]) => {
      browser.webRequest.onBeforeSendHeaders.addListener(
        (details) => {
          if (!details.requestHeaders) return;
          const url = details.url;
          if (!url || url.startsWith('http://localhost') || url.startsWith('http://127.0.0.1')) return;

          recordCaptured(url, (entry) => {
            for (const h of details.requestHeaders || []) {
              if (!h.value) continue;
              const lname = h.name.toLowerCase();
              if (
                lname === 'cookie' ||
                lname === 'user-agent' ||
                lname === 'referer' ||
                lname === 'origin' ||
                lname === 'authorization'
              ) {
                entry.headers[h.name] = h.value;
              }
            }
          });
        },
        { urls: ['<all_urls>'] },
        specs,
      );
    };

    try {
      attachSendHeadersListener(['requestHeaders', 'extraHeaders']);
    } catch {
      try {
        attachSendHeadersListener(['requestHeaders']);
      } catch (e) {
        console.warn('[BarqBeam] webRequest.onBeforeSendHeaders unavailable:', e);
      }
    }

    // 3. Inspect response headers for Content-Disposition & streaming MIMEs
    try {
      browser.webRequest.onHeadersReceived.addListener(
        (details) => {
          const url = details.url;
          if (!details.responseHeaders || !url) return;
          if (url.startsWith('http://localhost') || url.startsWith('http://127.0.0.1')) return;

          let ctValue: string | undefined;
          let clValue: number | undefined;
          let totalSize: number | undefined;
          let cdValue: string | undefined;

          for (const h of details.responseHeaders) {
            if (!h.value) continue;
            const lname = h.name.toLowerCase();
            if (lname === 'content-type') ctValue = h.value;
            else if (lname === 'content-disposition') cdValue = h.value;
            else if (lname === 'content-length') {
              const parsed = parseInt(h.value, 10);
              if (!Number.isNaN(parsed)) clValue = parsed;
            } else if (lname === 'content-range') {
              const m = h.value.match(/^bytes\s+\d+-\d+\/(\d+)/i);
              if (m) {
                const parsedTotal = parseInt(m[1], 10);
                if (!Number.isNaN(parsedTotal)) totalSize = parsedTotal;
              }
            }
          }

          recordCaptured(url, (entry) => {
            if (ctValue) entry.contentType = ctValue;
            if (totalSize !== undefined || clValue !== undefined) {
              entry.contentLength = totalSize ?? clValue;
            }
            if (cdValue) entry.contentDisposition = cdValue;
          });

          if (details.tabId < 0 || AD_DOMAINS.test(url) || PROBE_MEDIA_PATTERN.test(url) || isBrowserServiceWorkerMediaUrl(url) || !ctValue) return;
          if (/[?&](?:sabr|ump)=1\b/i.test(url)) return;
          const mime = ctValue.toLowerCase().split(';')[0].trim();
          const isManifest = MANIFEST_MIMES.has(mime);
          const isRangeUrl = hasStreamingByteRange(url);
          const isAdaptive =
            url.includes('videoplayback') ||
            isRangeUrl ||
            url.includes('efg=') ||
            /\/DASH_/i.test(url);
          const isAudio = mime.startsWith('audio/') && mime !== 'audio/mpegurl';
          const isVideo = VIDEO_MIMES.has(mime) || mime.startsWith('video/');

          if (!isManifest && !isVideo && !(isAudio && isAdaptive)) return;

          const effectiveSize = totalSize ?? clValue;
          if ((isVideo || isAudio) && !isManifest && !isAdaptive) {
            if (
              effectiveSize !== undefined &&
              effectiveSize > 0 &&
              effectiveSize < 100_000 &&
              !(details.statusCode === 206 && totalSize === undefined)
            ) {
              return;
            }
          }

          const protocol = isManifest
            ? mime.includes('mpegurl')
              ? 'hls'
              : 'dash'
            : 'direct';

          const cleanUrl = stripStreamingRangeParams(url);
          const frameId = details.frameId >= 0 ? details.frameId : 0;
          notifyContentScript(
            details.tabId,
            cleanUrl,
            protocol,
            {
              mimeType: mime,
              contentLength: totalSize ?? (isRangeUrl ? undefined : clValue),
              ...(isRangeUrl ? { hasByteRange: true } : {}),
            },
            frameId,
          );
        },
        { urls: ['<all_urls>'] },
        ['responseHeaders'],
      );
    } catch (e) {
      console.warn('[BarqBeam] webRequest.onHeadersReceived unavailable:', e);
    }
  }

  // ============================================================================
  // Download Handlers
  // ============================================================================

  function showToastInTab(count: number) {
    browser.tabs
      .query({ active: true, currentWindow: true })
      .then((tabs) => {
        const tabId = tabs[0]?.id;
        if (tabId) browser.tabs.sendMessage(tabId, { type: 'show-toast', count }).catch(() => {});
      })
      .catch(() => {});
  }

  async function getCookiesForUrl(url: string): Promise<string | undefined> {
    try {
      const cookies = await browser.cookies.getAll({ url });
      if (!cookies || cookies.length === 0) return undefined;
      return cookies.map((c) => `${c.name}=${c.value}`).join('; ') || undefined;
    } catch {
      return undefined;
    }
  }

  function stripCookieFromHeaders(headers?: Record<string, string>): Record<string, string> | undefined {
    if (!headers) return undefined;
    const cleaned: Record<string, string> = {};
    for (const [k, v] of Object.entries(headers)) {
      if (k.toLowerCase() !== 'cookie' && v) {
        cleaned[k] = v;
      }
    }
    return Object.keys(cleaned).length > 0 ? cleaned : undefined;
  }

  function ensureBrowserHeaders(
    existing?: Record<string, string>,
    fallbackReferer?: string,
  ): Record<string, string> | undefined {
    const merged: Record<string, string> = existing ? { ...existing } : {};
    const hasUa = Object.keys(merged).some((k) => k.toLowerCase() === 'user-agent');
    if (!hasUa && typeof navigator !== 'undefined' && navigator.userAgent) {
      merged['User-Agent'] = navigator.userAgent;
    }
    const hasRef = Object.keys(merged).some((k) => k.toLowerCase() === 'referer');
    if (!hasRef && fallbackReferer && /^https?:\/\//i.test(fallbackReferer)) {
      merged['Referer'] = fallbackReferer;
    }
    return Object.keys(merged).length > 0 ? merged : undefined;
  }

  async function enrichMediaRequest(req: MediaDownloadRequest): Promise<MediaDownloadRequest> {
    const primaryUrl =
      req.variant_index !== undefined && req.media.variants[req.variant_index]
        ? req.media.variants[req.variant_index].url
        : req.media.master_url;

    const sabrSpec = decodeSabrDescriptorUrl(primaryUrl);
    const needsYtUpgrade =
      Boolean(sabrSpec) || isNonVisionYouTubeUrl(primaryUrl, req.media.headers, req.headers);

    if (needsYtUpgrade) {
      const ytPageUrl =
        req.media.page_url ||
        (sabrSpec?.video_id ? `https://www.youtube.com/watch?v=${sabrSpec.video_id}` : '');
      const ytVid = sabrSpec?.video_id || parseYouTubeVideoId(ytPageUrl) || parseYtVideoId(ytPageUrl);
      const origVar =
        req.variant_index !== undefined
          ? req.media.variants[req.variant_index]
          : req.media.variants[0];

      if (ytVid) {
        // Prefer desktop Rust InnerTube first (no Chromium chrome-extension:// Origin header -> avoids 403),
        // then fall back to extension VISIONOS before SABR.
        if (sabrSpec) {
          try {
            const directRes = await getBarqBeamClient({ port: currentSettings?.port || 7899 }).extractMedia({
              page_url: ytPageUrl || `https://www.youtube.com/watch?v=${ytVid}`,
              video_id: ytVid,
            });
            const directVariants = directRes.media?.variants;
            if (
              directRes.success &&
              directRes.media &&
              directVariants &&
              directVariants.some((v) => v.url && !v.url.startsWith('barqbeam-sabr://'))
            ) {
              const nextIdx = pickMatchingYouTubeVariantIndex(directVariants, origVar);
              const chosenDirect = directVariants[nextIdx] || directVariants[0];
              return {
                ...req,
                direct_start: false,
                variant_index: nextIdx,
                audio_url: chosenDirect?.audio_url,
                headers: directRes.media.headers,
                media: {
                  ...directRes.media,
                  cookies: undefined,
                  referrer: undefined,
                },
              };
            }
          } catch {
            /* Fall back to extension VISIONOS / SABR below */
          }
        }

        try {
          const visionMedia = await extractYouTubeVisionOs(
            ytPageUrl || `https://www.youtube.com/watch?v=${ytVid}`,
            ytVid,
          );
          if (visionMedia && visionMedia.variants.length > 0) {
            const nextIdx = pickMatchingYouTubeVariantIndex(visionMedia.variants, origVar);
            const chosenDirect = visionMedia.variants[nextIdx] || visionMedia.variants[0];
            return {
              ...req,
              direct_start: false,
              variant_index: nextIdx,
              audio_url: chosenDirect?.audio_url,
              headers: visionMedia.headers,
              media: visionMedia,
            };
          }
        } catch {
          /* Fall back to enriched SABR payload below */
        }
      }
    }

    if (sabrSpec) {
      const ytCookies = sabrSpec.cookies || req.media.cookies || (await getCookiesForUrl('https://www.youtube.com'));
      const freshSession =
        latestYtSession && Date.now() - latestYtSession.updatedAt < 2 * 3600_000
          ? latestYtSession
          : undefined;
      const matchesVid =
        !freshSession?.videoId ||
        !sabrSpec.video_id ||
        freshSession.videoId === sabrSpec.video_id;
      const freshToken = sabrSpec.po_token || freshSession?.poToken;
      const patchedVariants = req.media.variants.map((v) => {
        const spec = decodeSabrDescriptorUrl(v.url);
        if (!spec || spec.cookies || !ytCookies) return v;
        return {
          ...v,
          url: encodeSabrDescriptorUrl({ ...spec, cookies: ytCookies }),
        };
      });
      const baseMedia: DetectedMedia = {
        ...req.media,
        cookies: req.media.cookies || ytCookies,
        variants: patchedVariants,
        master_url: patchedVariants[0]?.url || req.media.master_url,
      };
      const updatedMedia = attachPoTokenToMedia(
        baseMedia,
        freshToken || '',
        freshSession?.clientName,
        freshSession?.clientVersion,
        ytCookies,
        matchesVid ? freshSession?.sabrUrl : undefined,
      );
      return {
        ...req,
        direct_start: false,
        headers: req.headers || updatedMedia.headers,
        media: updatedMedia,
      };
    }

    const captured = getCapturedForUrl(primaryUrl) || getCapturedForUrl(req.media.master_url);
    const liveCookieHeader = Object.entries(captured?.headers || {}).find(
      ([k]) => k.toLowerCase() === 'cookie',
    )?.[1];
    const mergedRaw = {
      ...(stripCookieFromHeaders(captured?.headers) || {}),
      ...(stripCookieFromHeaders(req.media.headers) || {}),
      ...(stripCookieFromHeaders(req.headers) || {}),
    };
    const isYtAndroidCdn = Boolean(
      Object.values(mergedRaw).some(
        (v) => v.includes('com.google.android.') || v.includes('com.google.ios.youtube'),
      ),
    );
    const headers = isYtAndroidCdn
      ? (() => {
          const clean: Record<string, string> = {};
          for (const [k, v] of Object.entries(mergedRaw)) {
            const low = k.toLowerCase();
            if (low !== 'referer' && low !== 'origin') clean[k] = v;
          }
          return Object.keys(clean).length > 0 ? clean : undefined;
        })()
      : ensureBrowserHeaders(mergedRaw, req.media.page_url || req.media.referrer);
    const cookies = isYtAndroidCdn
      ? undefined
      : req.media.cookies || (await getCookiesForUrl(primaryUrl)) || liveCookieHeader;

    return {
      ...req,
      direct_start: false,
      headers,
      media: {
        ...req.media,
        cookies,
        headers,
      },
    };
  }

  async function handleDownload(
    url: string,
    referrer?: string,
    suggestedFilename?: string,
    capturedMetaOverride?: CapturedRequestMeta,
  ) {
    if (isBrowserServiceWorkerMediaUrl(url)) {
      browser.notifications.create({
        type: 'basic',
        iconUrl: 'icon/128.png',
        title: 'BarqBeam — Telegram Web',
        message: 'Telegram Web encrypts media in-browser. Click Download inside Telegram directly (BarqBeam will let your browser save the real video).',
      });
      return;
    }

    const settings = await getSettingsSafe().catch(() => currentSettings);
    const ready = await ensureDesktopConnected(true);
    const client = getBarqBeamClient({ port: settings?.port || 7899 });

    if (!ready) {
      if (settings?.fallbackToBrowser) {
        browser.downloads.download({ url });
        return;
      }
      browser.notifications.create({
        type: 'basic',
        iconUrl: 'icon/128.png',
        title: 'BarqBeam Not Running',
        message: 'Please start BarqBeam to download files',
      });
      return;
    }

    const captured = capturedMetaOverride || getCapturedForUrl(url);
    const liveCookieHeader = Object.entries(captured?.headers || {}).find(
      ([k]) => k.toLowerCase() === 'cookie',
    )?.[1];
    const cookies = (await getCookiesForUrl(url)) || liveCookieHeader;
    const headers = ensureBrowserHeaders(stripCookieFromHeaders(captured?.headers), referrer);

    const urlPath = url.split('?')[0].toLowerCase();
    const isHls = urlPath.endsWith('.m3u8') || urlPath.includes('.m3u8/');
    const isDash = urlPath.endsWith('.mpd') || urlPath.includes('.mpd/');

    if (isHls || isDash) {
      let pageTitle: string | undefined;
      let pageUrl: string | undefined;
      try {
        const tabs = await browser.tabs.query({ active: true, currentWindow: true });
        pageTitle = tabs[0]?.title;
        pageUrl = tabs[0]?.url;
      } catch {
        /* ignore */
      }

      const result = await client.downloadMedia({
        media: {
          id: `manual-${Date.now()}`,
          page_url: pageUrl || referrer || '',
          page_title: pageTitle,
          master_url: url,
          protocol: isHls ? 'hls' : 'dash',
          variants: [],
          filename: suggestedFilename || undefined,
          cookies,
          referrer: referrer || pageUrl || undefined,
          headers,
        },
        direct_start: false,
      });
      if (!result.success) {
        browser.notifications.create({
          type: 'basic',
          iconUrl: 'icon/128.png',
          title: 'BarqBeam Error',
          message: result.error || 'Failed to start media download',
        });
      }
      return;
    }

    const result = await client.showDialog({
      url,
      filename: suggestedFilename || extractFilename(url),
      referrer,
      page_url: referrer,
      cookies,
      headers,
    });

    if (!result.success) {
      browser.notifications.create({
        type: 'basic',
        iconUrl: 'icon/128.png',
        title: 'BarqBeam Error',
        message: result.error || 'Failed to open download dialog',
      });
    }
  }

  async function handleBatchDownload(urls: string[], referrer?: string) {
    const ready = await ensureDesktopConnected(true);
    const client = getBarqBeamClient({ port: currentSettings?.port || 7899 });
    if (!ready) {
      if (currentSettings?.fallbackToBrowser) {
        for (const url of urls) browser.downloads.download({ url });
        return;
      }
      browser.notifications.create({
        type: 'basic',
        iconUrl: 'icon/128.png',
        title: 'BarqBeam Not Running',
        message: 'Please start BarqBeam to download files',
      });
      return;
    }

    const result = await client.showBatchDialog({ urls, referrer });
    if (!result.success) {
      browser.notifications.create({
        type: 'basic',
        iconUrl: 'icon/128.png',
        title: 'BarqBeam Error',
        message: result.error || 'Failed to open batch download dialog',
      });
    }
  }

  async function handlePlaylistDownload(playlist: PlaylistInfo) {
    const ready = await ensureDesktopConnected(true);
    if (!ready) {
      browser.notifications.create({
        type: 'basic',
        iconUrl: 'icon/128.png',
        title: 'BarqBeam Not Running',
        message: 'Start BarqBeam to download playlists',
      });
      return { success: false, error: 'BarqBeam is not running' };
    }

    const cookies = playlist.cookies || (await getCookiesForUrl(playlist.source_url));
    const captured = getCapturedForUrl(playlist.source_url);
    const headers = playlist.headers || stripCookieFromHeaders(captured?.headers);

    return getBarqBeamClient({ port: currentSettings?.port || 7899 }).showPlaylist({
      ...playlist,
      cookies,
      headers,
    });
  }

  // ============================================================================
  // Badge Management
  // ============================================================================

  function updateBadge() {
    if (!actionApi) return;

    if (!currentSettings?.enabled) {
      actionApi.setBadgeText({ text: 'OFF' });
      actionApi.setBadgeBackgroundColor({ color: '#6b7280' });
      return;
    }

    switch (connectionStatus) {
      case 'connected':
        actionApi.setBadgeText({ text: '' });
        break;
      case 'connecting':
        actionApi.setBadgeText({ text: '...' });
        actionApi.setBadgeBackgroundColor({ color: '#f59e0b' });
        break;
      case 'disconnected':
        actionApi.setBadgeText({ text: '!' });
        actionApi.setBadgeBackgroundColor({ color: '#ef4444' });
        break;
    }
  }

  // ============================================================================
  // Message Handling (from popup, content scripts)
  // ============================================================================

  interface Message {
    type: string;
    url?: string;
    referrer?: string;
    pageUrl?: string;
    videoId?: string;
    visitorData?: string;
    links?: string[];
    media?: DetectedMedia;
    request?: MediaDownloadRequest;
    playlist?: PlaylistInfo;
  }

  browser.runtime.onMessage.addListener((message: unknown, sender, sendResponse) => {
    const msg = message as Message;

    switch (msg.type) {
      case 'alt-bypass-window':
        altBypassUntil = Date.now() + 2500;
        sendResponse({ ok: true });
        return true;

      case 'youtube-sabr-token-sync': {
        const m = msg as Message & {
          videoId?: string;
          poToken?: string;
          sabrUrl?: string;
          clientName?: number;
          clientVersion?: string;
        };
        const sameVideo = !m.videoId || !latestYtSession?.videoId || m.videoId === latestYtSession.videoId;
        latestYtSession = {
          videoId: m.videoId || (sameVideo ? latestYtSession?.videoId : undefined),
          poToken: m.poToken || (sameVideo ? latestYtSession?.poToken : undefined),
          sabrUrl: m.sabrUrl || (sameVideo ? latestYtSession?.sabrUrl : undefined),
          clientName: m.clientName || (sameVideo ? latestYtSession?.clientName : undefined),
          clientVersion: m.clientVersion || (sameVideo ? latestYtSession?.clientVersion : undefined),
          updatedAt: Date.now(),
        };
        sendResponse({ ok: true });
        return true;
      }

      case 'extract-page-media':
        (async () => {
          try {
            const pageUrl = msg.pageUrl || sender.tab?.url || '';
            if (!pageUrl) {
              sendResponse({ media: null });
              return;
            }
            const ytVid = msg.videoId || parseYtVideoId(pageUrl);
            const ready = await ensureDesktopConnected(false);
            const cookies = await getCookiesForUrl(pageUrl);
            const poToken =
              latestYtSession && Date.now() - latestYtSession.updatedAt < 2 * 3600_000
                ? latestYtSession.poToken
                : undefined;

            const callDesktopExtract = () =>
              getBarqBeamClient({ port: currentSettings?.port || 7899 }).extractMedia({
                page_url: pageUrl,
                video_id: msg.videoId || ytVid || undefined,
                cookies,
                po_token: poToken,
              });

            if (ready && ytVid) {
              const res = await callDesktopExtract();
              if (res.success && res.media && res.media.variants?.length > 0) {
                sendResponse({ media: res.media });
                return;
              }
            }

            if (ytVid) {
              const visionMedia = await extractYouTubeVisionOs(pageUrl, ytVid, msg.visitorData);
              if (visionMedia && visionMedia.variants.length > 0) {
                sendResponse({ media: visionMedia });
                return;
              }
            }

            const ytExt = await extractYouTubeInExtension(pageUrl, msg.videoId);
            if (ytExt && ytExt.variants.length > 0) {
              sendResponse({ media: ytExt });
              return;
            }

            if (!ready || ytVid) {
              sendResponse({ media: null });
              return;
            }
            const res = await callDesktopExtract();
            sendResponse({ media: res.success ? res.media || null : null });
          } catch {
            sendResponse({ media: null });
          }
        })();
        return true;

      case 'get-status':
        (async () => {
          const client = getBarqBeamClient({ port: currentSettings?.port || 7899 });
          const isAvailable = await client.ping();
          if (isAvailable && connectionStatus !== 'connected') {
            connectionStatus = 'connected';
            updateBadge();
          } else if (!isAvailable && connectionStatus === 'connected') {
            connectionStatus = 'disconnected';
            updateBadge();
          }
          sendResponse({
            enabled: currentSettings?.enabled,
            connected: isAvailable,
            connectionStatus: isAvailable ? 'connected' : connectionStatus,
          });
        })();
        return true;

      case 'add-download':
        (async () => {
          try {
            const targetUrl = msg.url || '';
            if (isBrowserServiceWorkerMediaUrl(targetUrl)) {
              browser.notifications.create({
                type: 'basic',
                iconUrl: 'icon/128.png',
                title: 'BarqBeam — Telegram Web',
                message: 'Telegram Web encrypts media in-browser. Click Download inside Telegram directly (BarqBeam will let your browser save the real video).',
              });
              sendResponse({
                success: false,
                error: 'Telegram Web media must be downloaded directly inside Telegram.',
              });
              return;
            }
            let ready = await ensureDesktopConnected(true);
            if (!ready) {
              sendResponse({ success: false, error: 'BarqBeam is not running' });
              return;
            }
            const captured = targetUrl ? getCapturedForUrl(targetUrl) : undefined;
            const liveCookieHeader = Object.entries(captured?.headers || {}).find(
              ([k]) => k.toLowerCase() === 'cookie',
            )?.[1];
            const cookies = (targetUrl ? await getCookiesForUrl(targetUrl) : undefined) || liveCookieHeader;
            const ref = msg.referrer || sender.tab?.url;
            const headers = ensureBrowserHeaders(stripCookieFromHeaders(captured?.headers), ref);
            const payload = {
              url: targetUrl,
              filename: (msg as any).filename || undefined,
              referrer: ref,
              page_url: ref,
              cookies,
              headers,
            };
            let result = await getBarqBeamClient().showDialog(payload);
            if (!result.success) {
              await new Promise((r) => setTimeout(r, 400));
              ready = await ensureDesktopConnected(true);
              if (ready) {
                result = await getBarqBeamClient().showDialog(payload);
              }
            }
            sendResponse({ success: result.success, error: result.error });
          } catch (error) {
            sendResponse({ success: false, error: (error as Error).message });
          }
        })();
        return true;

      case 'connect':
        (async () => {
          await connectToBarqBeam();
          sendResponse({ connected: connectionStatus === 'connected' });
        })();
        return true;

      case 'all-links':
        if (msg.links && Array.isArray(msg.links) && msg.links.length > 0) {
          handleBatchDownload(msg.links, sender.tab?.url).then(() => {
            if (sender.tab?.id) {
              browser.tabs.sendMessage(sender.tab.id, { type: 'show-toast', count: msg.links!.length }).catch(() => {});
            }
          });
        }
        return true;

      case 'content-script-ready':
        if (sender.tab?.id != null) {
          const tabId = sender.tab.id;
          const frameId = sender.frameId ?? 0;
          const tfKey = `${tabId}:${frameId}`;
          const pending = pendingStreamUrls.get(tfKey);
          if (pending && pending.length > 0) {
            pendingStreamUrls.delete(tfKey);
            for (const item of pending) {
              notifyContentScript(tabId, item.url, item.protocol, item.meta, frameId);
            }
          }
        }
        sendResponse({ ok: true });
        return true;

      case 'media-detected':
        if (sender.tab?.id != null && msg.media) {
          recordTabMedia(sender.tab.id, msg.media, true);
        }
        sendResponse({ success: true });
        return true;

      case 'get-tab-media':
        (async () => {
          try {
            let tid = (msg as Message & { tabId?: number }).tabId;
            if (tid == null) {
              const tabs = await browser.tabs.query({ active: true, currentWindow: true });
              tid = tabs[0]?.id;
            }
            const list = tid != null ? Array.from(tabDetectedMedia.get(tid)?.values() ?? []).reverse() : [];
            sendResponse({ media: list });
          } catch {
            sendResponse({ media: [] });
          }
        })();
        return true;

      case 'relay-toast':
        if (sender.tab?.id != null) {
          const m = msg as Message & { count?: number; errorMessage?: string };
          browser.tabs
            .sendMessage(
              sender.tab.id,
              { type: 'show-toast', count: m.count ?? 1, errorMessage: m.errorMessage },
              { frameId: 0 },
            )
            .catch(() => {});
        }
        sendResponse({ ok: true });
        return true;

      case 'media-download':
        (async () => {
          if (!msg.request) {
            sendResponse({ success: false, error: 'No download request provided' });
            return;
          }
          if (isBrowserServiceWorkerMediaUrl(msg.request.media.master_url)) {
            browser.notifications.create({
              type: 'basic',
              iconUrl: 'icon/128.png',
              title: 'BarqBeam — Telegram Web',
              message: 'Telegram Web encrypts media in-browser. Click Download inside Telegram directly (BarqBeam will let your browser save the real video).',
            });
            sendResponse({
              success: false,
              error: 'Telegram Web media must be downloaded directly inside Telegram.',
            });
            return;
          }
          try {
            const settings = await getSettingsSafe().catch(() => currentSettings);
            let ready = await ensureDesktopConnected(true);
            if (!ready) {
              if (msg.request.media.protocol === 'direct' && settings?.fallbackToBrowser) {
                await browser.downloads.download({ url: msg.request.media.master_url });
                sendResponse({ success: true });
              } else {
                sendResponse({ success: false, error: 'BarqBeam is not running' });
              }
              return;
            }
            const enriched = await enrichMediaRequest(msg.request);
            let result = await getBarqBeamClient().downloadMedia(enriched);
            if (!result.success) {
              await new Promise((r) => setTimeout(r, 400));
              ready = await ensureDesktopConnected(true);
              if (ready) {
                result = await getBarqBeamClient().downloadMedia(enriched);
              }
            }
            sendResponse({ success: result.success, error: result.error });
          } catch (error) {
            sendResponse({ success: false, error: (error as Error).message });
          }
        })();
        return true;

      case 'playlist-download':
        (async () => {
          if (!msg.playlist) {
            sendResponse({ success: false, error: 'No playlist provided' });
            return;
          }
          const res = await handlePlaylistDownload(msg.playlist);
          sendResponse(res);
        })();
        return true;

      default:
        return true;
    }
  });

  // Register MV3 persistent event listeners synchronously at top-level before any await
  // so Service Worker wakeup from idle sleep never misses downloads or webRequest headers.
  settingsStorage.watch((settings) => {
    if (settings) {
      const portChanged = currentSettings?.port !== settings.port;
      currentSettings = settings;
      if (portChanged) {
        resetBarqBeamClient();
        nativeHostRegistered = false;
        connectToBarqBeam(false);
      }
      updateBadge();
    }
  });
  registerReconnectAlarmListener();
  setupDownloadInterception();
  setupStreamAndHeaderCapture();

  init();
});
