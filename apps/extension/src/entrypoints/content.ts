import { defineContentScript } from 'wxt/sandbox';
import { VideoDetector } from '@/lib/video-detector';
import { VideoOverlayManager, HoverTargetManager } from '@/lib/video-overlay';
import { resolveHlsVariants } from '@/lib/hls-parser';
import { detectPagePlaylist } from '@/lib/playlist-detector';
import type { RawCapturedTrack } from '@/lib/stream-pairing';
import type { MediaVariant } from '@/lib/media-types';
import {
  buildSabrDetectedMedia,
  attachPoTokenToMedia,
  sameSabrSession,
  type SabrPlayerPayload,
} from '@/lib/sabr-builder';
import type { DetectedMedia, MediaDownloadRequest, PlaylistInfo } from '@/lib/media-types';

/**
 * Content script for detecting downloadable links on web pages
 * and showing modern toast notifications when downloads are sent to BarqBeam.
 */
export default defineContentScript({
  matches: ['<all_urls>'],
  runAt: 'document_idle',
  allFrames: true,
  
  main() {
    const isTopFrame = window === window.top;
    console.log('[BarqBeam] Content script loaded');

    // Patterns for common downloadable file types
    const DOWNLOAD_PATTERNS = [
      // Archives
      /\.(zip|rar|7z|tar|gz|bz2|xz)$/i,
      // Executables
      /\.(exe|msi|dmg|pkg|deb|rpm|appimage)$/i,
      // Videos
      /\.(mp4|mkv|avi|mov|webm|m4v|flv|wmv)$/i,
      // Audio
      /\.(mp3|flac|wav|m4a|aac|ogg|wma)$/i,
      // Documents
      /\.(pdf|doc|docx|xls|xlsx|ppt|pptx)$/i,
      // Images (large)
      /\.(iso|img|bin)$/i,
      // Torrents
      /\.(torrent)$/i,
    ];

    /**
     * Check if a URL is potentially downloadable
     */
    function isDownloadableUrl(url: string): boolean {
      try {
        const urlObj = new URL(url);
        const pathname = urlObj.pathname.toLowerCase();
        return DOWNLOAD_PATTERNS.some(pattern => pattern.test(pathname));
      } catch {
        return false;
      }
    }

    /**
     * Extract file info from a URL
     */
    function extractFileInfo(url: string): { filename: string; extension: string } | null {
      try {
        const urlObj = new URL(url);
        const pathname = urlObj.pathname;
        const filename = decodeURIComponent(pathname.split('/').pop() || '');
        const extension = filename.split('.').pop()?.toLowerCase() || '';
        return { filename, extension };
      } catch {
        return null;
      }
    }

    /**
     * Get all downloadable links on the page
     */
    function getAllDownloadableLinks(): Array<{
      url: string;
      filename: string;
      text: string;
    }> {
      const links: Array<{ url: string; filename: string; text: string }> = [];
      const seenUrls = new Set<string>();

      document.querySelectorAll('a[href]').forEach((element) => {
        const anchor = element as HTMLAnchorElement;
        const href = anchor.href;

        if (!href || seenUrls.has(href)) return;

        if (isDownloadableUrl(href)) {
          seenUrls.add(href);
          const fileInfo = extractFileInfo(href);
          links.push({
            url: href,
            filename: fileInfo?.filename || href,
            text: anchor.textContent?.trim() || fileInfo?.filename || 'Download',
          });
        }
      });

      return links;
    }

    /**
     * Get all <a href> links within the current text selection.
     * Returns unique, absolute URLs from any anchor elements that
     * are fully or partially inside the selection range.
     */
    function getSelectedLinks(): string[] {
      const selection = window.getSelection();
      if (!selection || selection.isCollapsed || selection.rangeCount === 0) {
        return [];
      }

      const urls = new Set<string>();

      for (let i = 0; i < selection.rangeCount; i++) {
        const range = selection.getRangeAt(i);
        const container = range.commonAncestorContainer;

        // If the container itself is an element, search within it
        const root = container.nodeType === Node.ELEMENT_NODE
          ? container as Element
          : container.parentElement;

        if (!root) continue;

        // Find all anchors inside the common ancestor
        const anchors = root.querySelectorAll('a[href]');
        anchors.forEach((el) => {
          const anchor = el as HTMLAnchorElement;
          // Check if the anchor intersects with the selection range
          if (selection.containsNode(anchor, true) && anchor.href) {
            try {
              // Validate it's a proper http(s) URL
              const url = new URL(anchor.href);
              if (url.protocol === 'http:' || url.protocol === 'https:') {
                urls.add(anchor.href);
              }
            } catch {
              // Invalid URL, skip
            }
          }
        });

        // Also check: if the selection contains raw text that looks like URLs
        const selectedText = selection.toString();
        const urlRegex = /https?:\/\/[^\s<>"')\]]+/gi;
        let match;
        while ((match = urlRegex.exec(selectedText)) !== null) {
          try {
            const url = new URL(match[0]);
            if (url.protocol === 'http:' || url.protocol === 'https:') {
              urls.add(match[0]);
            }
          } catch {
            // Invalid URL fragment, skip
          }
        }
      }

      return Array.from(urls);
    }

    // ========================================================================
    // In-page Toast Notification
    // ========================================================================

    /** CSS keyframes + styles injected once */
    let toastStyleInjected = false;
    let toastContainer: HTMLDivElement | null = null;

    function ensureToastInfra() {
      if (toastStyleInjected) return;
      toastStyleInjected = true;

      const style = document.createElement('style');
      style.textContent = `
        @keyframes barqbeam-slide-in {
          from { transform: translateX(calc(100% + 16px)); opacity: 0; }
          to   { transform: translateX(0); opacity: 1; }
        }
        @keyframes barqbeam-slide-out {
          from { transform: translateX(0); opacity: 1; }
          to   { transform: translateX(calc(100% + 16px)); opacity: 0; }
        }
        #barqbeam-toast-container {
          position: fixed;
          top: 16px;
          right: 16px;
          z-index: 2147483647;
          display: flex;
          flex-direction: column;
          gap: 8px;
          pointer-events: none;
          font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, Oxygen, Ubuntu, sans-serif;
        }
        .barqbeam-toast {
          pointer-events: auto;
          display: flex;
          align-items: center;
          gap: 10px;
          padding: 12px 16px;
          border-radius: 10px;
          background: linear-gradient(135deg, #1e3a5f 0%, #0f1f36 100%);
          color: #e2e8f0;
          font-size: 13px;
          font-weight: 500;
          line-height: 1.4;
          box-shadow: 0 8px 32px rgba(0, 0, 0, 0.35), 0 2px 8px rgba(59, 130, 246, 0.15);
          border: 1px solid rgba(59, 130, 246, 0.25);
          animation: barqbeam-slide-in 0.35s cubic-bezier(0.16, 1, 0.3, 1) forwards;
          max-width: 340px;
          backdrop-filter: blur(12px);
          -webkit-backdrop-filter: blur(12px);
        }
        .barqbeam-toast.barqbeam-toast-exit {
          animation: barqbeam-slide-out 0.3s cubic-bezier(0.55, 0, 1, 0.45) forwards;
        }
        .barqbeam-toast-icon {
          flex-shrink: 0;
          width: 28px;
          height: 28px;
          border-radius: 8px;
          background: linear-gradient(135deg, #3b82f6, #2563eb);
          display: flex;
          align-items: center;
          justify-content: center;
          box-shadow: 0 2px 6px rgba(59, 130, 246, 0.35);
        }
        .barqbeam-toast-icon svg {
          width: 16px;
          height: 16px;
          color: white;
        }
        .barqbeam-toast-body {
          flex: 1;
          min-width: 0;
        }
        .barqbeam-toast-title {
          font-weight: 600;
          font-size: 13px;
          color: #f1f5f9;
          margin-bottom: 1px;
        }
        .barqbeam-toast-message {
          font-size: 12px;
          color: #94a3b8;
          white-space: nowrap;
          overflow: hidden;
          text-overflow: ellipsis;
        }
        .barqbeam-toast-accent {
          color: #60a5fa;
          font-weight: 600;
        }
      `;
      document.documentElement.appendChild(style);

      toastContainer = document.createElement('div');
      toastContainer.id = 'barqbeam-toast-container';
      document.documentElement.appendChild(toastContainer);
    }

    /**
     * Show a BarqBeam-branded toast notification in the page.
     * @param count Number of links sent
     */
    function showBarqBeamToast(count: number, errorMessage?: string) {
      if (!isTopFrame) {
        browser.runtime
          .sendMessage({ type: 'relay-toast', count, errorMessage })
          .catch(() => {});
        return;
      }
      ensureToastInfra();
      if (!toastContainer) return;

      const toast = document.createElement('div');
      toast.className = 'barqbeam-toast';
      if (errorMessage) {
        toast.style.background = 'linear-gradient(135deg, #451a1a 0%, #261014 100%)';
        toast.style.borderColor = 'rgba(239, 68, 68, 0.4)';
      }

      const noun = count === 1 ? 'link' : 'links';

      // Build toast DOM safely (no innerHTML) to pass Firefox addon validation
      const iconDiv = document.createElement('div');
      iconDiv.className = 'barqbeam-toast-icon';
      if (errorMessage) {
        iconDiv.style.background = 'linear-gradient(135deg, #ef4444, #dc2626)';
      }
      const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
      svg.setAttribute('viewBox', '0 0 24 24');
      svg.setAttribute('fill', 'none');
      svg.setAttribute('stroke', 'currentColor');
      svg.setAttribute('stroke-width', '2.5');
      svg.setAttribute('stroke-linecap', 'round');
      svg.setAttribute('stroke-linejoin', 'round');
      const path = document.createElementNS('http://www.w3.org/2000/svg', 'path');
      path.setAttribute('d', 'M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4');
      const polyline = document.createElementNS('http://www.w3.org/2000/svg', 'polyline');
      polyline.setAttribute('points', '7 10 12 15 17 10');
      const line = document.createElementNS('http://www.w3.org/2000/svg', 'line');
      line.setAttribute('x1', '12'); line.setAttribute('y1', '15');
      line.setAttribute('x2', '12'); line.setAttribute('y2', '3');
      svg.append(path, polyline, line);
      iconDiv.appendChild(svg);

      const bodyDiv = document.createElement('div');
      bodyDiv.className = 'barqbeam-toast-body';
      const titleDiv = document.createElement('div');
      titleDiv.className = 'barqbeam-toast-title';
      titleDiv.textContent = errorMessage ? 'BarqBeam Error' : 'Sent to BarqBeam';
      const msgDiv = document.createElement('div');
      msgDiv.className = 'barqbeam-toast-message';
      if (errorMessage) {
        msgDiv.style.color = '#fca5a5';
        msgDiv.textContent = errorMessage;
      } else {
        const accentSpan = document.createElement('span');
        accentSpan.className = 'barqbeam-toast-accent';
        accentSpan.textContent = String(count);
        msgDiv.append(accentSpan, ` ${noun} sent to download manager`);
      }
      bodyDiv.append(titleDiv, msgDiv);

      toast.append(iconDiv, bodyDiv);

      toastContainer.appendChild(toast);

      // Auto-dismiss after 3.5 seconds
      setTimeout(() => {
        toast.classList.add('barqbeam-toast-exit');
        toast.addEventListener('animationend', () => toast.remove(), { once: true });
      }, errorMessage ? 4500 : 3500);
    }

    // ========================================================================
    // Link click handler & message handling
    // ========================================================================

    /**
     * Handle right-click on links to prepare context for context menu
     */
    function setupLinkClickHandler() {
      document.addEventListener('contextmenu', (event) => {
        const target = event.target as HTMLElement;
        const anchor = target.closest('a[href]') as HTMLAnchorElement | null;
        
        if (anchor?.href) {
          // Store the link info for potential context menu action
          browser.storage.local.set({
            lastRightClickLink: {
              url: anchor.href,
              text: anchor.textContent?.trim() || '',
              referrer: window.location.href,
            },
          });
        }
      });
    }

    /**
     * Listen for messages from background script
     */
    interface Message {
      type: string;
    }

    // WXT types OnMessageListenerCallback as `() => true | Promise<any>`, while Chromium
    // expects runtime `false` when a subframe declines a message so top frame can reply.
    const DECLINE_MESSAGE = false as unknown as true;

    browser.runtime.onMessage.addListener((message: unknown, _sender, sendResponse) => {
      const msg = message as Message;
      
      switch (msg.type) {
        case 'get-all-links': {
          if (!isTopFrame) return DECLINE_MESSAGE;
          const links = getAllDownloadableLinks();
          // Send links to background for batch download
          browser.runtime.sendMessage({
            type: 'all-links',
            links: links.map(l => l.url),
          });
          sendResponse({ count: links.length });
          return true;
        }

        case 'get-selected-links': {
          if (!isTopFrame) return DECLINE_MESSAGE;
          const selectedLinks = getSelectedLinks();
          sendResponse({ links: selectedLinks });
          return true;
        }

        case 'get-page-info':
          if (!isTopFrame) return DECLINE_MESSAGE;
          sendResponse({
            title: document.title,
            url: window.location.href,
            hostname: window.location.hostname,
          });
          return true;

        case 'ping':
          sendResponse({ pong: true });
          return true;

        case 'show-toast': {
          if (!isTopFrame) return DECLINE_MESSAGE;
          const toastMsg = message as Message & { count?: number; errorMessage?: string };
          showBarqBeamToast(toastMsg.count ?? 1, toastMsg.errorMessage);
          sendResponse({ ok: true });
          return true;
        }
          
        default:
          return DECLINE_MESSAGE;
      }
    });

    // Alt+Click download bypass modifier (tracks brief window before browser starts download)
    document.addEventListener(
      'mousedown',
      (event) => {
        if (event.altKey) {
          browser.runtime
            .sendMessage({ type: 'alt-bypass-window' })
            .catch(() => {});
        }
      },
      true,
    );

    // Initialize
    setupLinkClickHandler();

    // Notify background we're ready — triggers delivery of any
    // stream URLs caught by webRequest before we loaded.
    browser.runtime.sendMessage({ type: 'content-script-ready' }).catch(() => {});

    // ========================================================================
    // Video Detection, Playlists & Overlay
    // ========================================================================

    const overlayManager = new VideoOverlayManager(
      async (request: MediaDownloadRequest) => {
        try {
          const resp = (await browser.runtime.sendMessage({
            type: 'media-download',
            request,
          })) as { success?: boolean; error?: string } | undefined;
          if (resp?.success) {
            showBarqBeamToast(1);
          } else {
            showBarqBeamToast(0, resp?.error || 'BarqBeam could not start download');
          }
        } catch (err) {
          console.error('[BarqBeam] Failed to send media download request:', err);
          showBarqBeamToast(0, 'Could not reach BarqBeam desktop app');
        }
      },
      async (playlist: PlaylistInfo) => {
        try {
          const resp = (await browser.runtime.sendMessage({
            type: 'playlist-download',
            playlist,
          })) as { success?: boolean; error?: string } | undefined;
          if (resp?.success) {
            showBarqBeamToast(playlist.items.length);
          } else {
            showBarqBeamToast(0, resp?.error || 'Failed to send playlist to BarqBeam');
          }
        } catch (err) {
          console.error('[BarqBeam] Failed to send playlist request:', err);
          showBarqBeamToast(0, 'Could not reach BarqBeam desktop app');
        }
      },
    );

    const resolveDashVariants = async (
      mpdUrl: string,
      cookies?: string,
      referrer?: string,
    ): Promise<MediaVariant[]> => {
      try {
        const headers: Record<string, string> = {};
        if (cookies) headers['Cookie'] = cookies;
        if (referrer) headers['Referer'] = referrer;
        const resp = await fetch(mpdUrl, { headers, credentials: 'include' });
        if (!resp.ok) return [];
        const xml = await resp.text();
        const doc = new DOMParser().parseFromString(xml, 'application/xml');
        const reps = Array.from(doc.querySelectorAll('Representation'));
        if (reps.length === 0) return [];

        const resolveMpdRel = (base: string, rel: string) => {
          try {
            return new URL(rel, base).toString();
          } catch {
            return rel;
          }
        };

        const mpdBase = doc.querySelector('MPD > BaseURL')?.textContent?.trim();
        const effectiveRoot = mpdBase ? resolveMpdRel(mpdUrl, mpdBase) : mpdUrl;

        let bestAudioUrl: string | undefined;
        let bestAudioCodecs: string | undefined;
        let bestAudioBw = -1;

        const collected: MediaVariant[] = [];
        for (const rep of reps) {
          const aset = rep.closest('AdaptationSet');
          const mime = (
            rep.getAttribute('mimeType') ||
            aset?.getAttribute('mimeType') ||
            ''
          ).toLowerCase();
          const ctype = (
            rep.getAttribute('contentType') ||
            aset?.getAttribute('contentType') ||
            ''
          ).toLowerCase();
          const isAudio = ctype === 'audio' || mime.startsWith('audio/');
          const bwAttr = rep.getAttribute('bandwidth');
          const bw = bwAttr ? parseInt(bwAttr, 10) : undefined;
          const wAttr = rep.getAttribute('width');
          const hAttr = rep.getAttribute('height');
          const width = wAttr ? parseInt(wAttr, 10) : undefined;
          const height = hAttr ? parseInt(hAttr, 10) : undefined;
          const codecs =
            rep.getAttribute('codecs') || aset?.getAttribute('codecs') || undefined;
          const repId = rep.getAttribute('id') || undefined;
          const fbQuality = rep.getAttribute('FBQualityLabel') || undefined;

          const baseEl = rep.querySelector(':scope > BaseURL')?.textContent?.trim();
          const hasSegTemplate = Boolean(
            rep.querySelector('SegmentTemplate, SegmentList, SegmentBase') ||
              aset?.querySelector('SegmentTemplate, SegmentList, SegmentBase'),
          );
          const repUrl =
            baseEl && !hasSegTemplate
              ? resolveMpdRel(effectiveRoot, baseEl)
              : repId
                ? `${mpdUrl}#barqbeam_rep=${repId}`
                : mpdUrl;

          if (isAudio) {
            if ((bw ?? 0) > bestAudioBw) {
              bestAudioBw = bw ?? 0;
              bestAudioUrl = repUrl;
              bestAudioCodecs = codecs;
            }
          }

          const container = mime.includes('webm') ? 'webm' : 'mp4';
          const kbps = bw ? `${Math.round(bw / 1000)} kbps` : '';
          const label = isAudio
            ? `Audio${kbps ? ` · ${kbps}` : ''}`
            : fbQuality
              ? `${fbQuality} ${container.toUpperCase()}`
              : height
                ? `${height}p ${container.toUpperCase()}`
                : kbps
                  ? `${kbps} ${container.toUpperCase()}`
                  : repId || 'Video';

          collected.push({
            url: repUrl,
            label,
            width,
            height,
            bandwidth: bw,
            codecs,
            audio_only: isAudio,
            container,
          });
        }

        for (const v of collected) {
          if (!v.audio_only && bestAudioUrl) {
            v.audio_url = bestAudioUrl;
            v.audio_codecs = bestAudioCodecs;
          }
        }

        collected.sort((a, b) => {
          const av = a.audio_only ? 0 : 1;
          const bv = b.audio_only ? 0 : 1;
          if (bv !== av) return bv - av;
          const hd = (b.height ?? 0) - (a.height ?? 0);
          if (hd !== 0) return hd;
          return (b.bandwidth ?? 0) - (a.bandwidth ?? 0);
        });
        return collected;
      } catch (err) {
        console.warn('[BarqBeam] Failed to resolve DASH variants:', err);
        return [];
      }
    };

    const detector = new VideoDetector({
      onDetected: async (media: DetectedMedia) => {
        console.log('[BarqBeam] Media detected:', media.protocol, media.master_url);

        let variants = media.variants;
        if (media.protocol === 'hls' && variants.length === 0) {
          try {
            variants = await resolveHlsVariants(
              media.master_url,
              media.cookies,
              media.referrer,
            );
            media.variants = variants;
          } catch (err) {
            console.warn('[BarqBeam] Failed to resolve HLS variants:', err);
          }
        } else if (media.protocol === 'dash' && variants.length === 0) {
          variants = await resolveDashVariants(
            media.master_url,
            media.cookies,
            media.referrer,
          );
          media.variants = variants;
        }

        overlayManager.addOverlay(media, variants);

        browser.runtime
          .sendMessage({
            type: 'media-detected',
            media,
          })
          .catch(() => {});
      },
      minDuration: 2.5,
      observeDOM: true,
    });

    detector.start();

    let okEmbedExtracted = false;
    let lastMegaTitle = '';
    let lastMegaDur: number | undefined;
    const extractMegaMetadata = () => {
      try {
        const host = location.hostname.toLowerCase();
        if (
          host !== 'mega.nz' &&
          !host.endsWith('.mega.nz') &&
          host !== 'mega.co.nz' &&
          !host.endsWith('.mega.co.nz')
        ) {
          return;
        }
        const m =
          location.href.match(/\/(?:embed|file)\/([A-Za-z0-9_-]{6,16})#([A-Za-z0-9_-]{32,64})/) ||
          location.href.match(/#!([A-Za-z0-9_-]{6,16})!([A-Za-z0-9_-]{32,64})/);
        if (!m) return;
        const fileId = m[1];

        let rawTitle = '';
        const titleSelectors = [
          '[title$=".mp4" i]',
          '[title$=".mkv" i]',
          '[title$=".webm" i]',
          '[title$=".mov" i]',
          '.video-title',
          '.file-name',
          '.title',
          '[class*="title"]',
        ];
        for (const sel of titleSelectors) {
          const el = document.querySelector(sel) as HTMLElement | null;
          const candidate = (el?.getAttribute('title') || el?.textContent || '')
            .replace(/\s+/g, ' ')
            .trim();
          if (
            candidate.length >= 4 &&
            candidate.length <= 160 &&
            !/^mega(?:\s*-\s*.*)?$/i.test(candidate)
          ) {
            rawTitle = candidate;
            break;
          }
        }
        if (!rawTitle && document.title) {
          const dt = document.title.replace(/\s*[-|·•]?\s*MEGA\s*$/i, '').trim();
          if (dt.length >= 4 && !/^mega$/i.test(dt)) {
            rawTitle = dt;
          }
        }

        const vidEl = document.querySelector('video') as HTMLVideoElement | null;
        const dur =
          vidEl?.duration && Number.isFinite(vidEl.duration) && vidEl.duration > 0
            ? vidEl.duration
            : undefined;

        const cleanTitle = rawTitle || 'MEGA Video';
        if (lastMegaTitle === cleanTitle && lastMegaDur === dur && detector.getDetectedById(`mega-${fileId}`)) {
          return;
        }
        lastMegaTitle = cleanTitle;
        lastMegaDur = dur;

        const safeBase = cleanTitle.replace(/[/\\:*?"<>|\r\n\t]+/g, '_').trim();
        const hasExt = /\.[A-Za-z0-9]{2,5}$/.test(safeBase);
        const filename = hasExt ? safeBase : `${safeBase}.mp4`;
        const ext = (filename.split('.').pop() || 'mp4').toLowerCase();

        detector.injectResolvedMedia({
          id: `mega-${fileId}`,
          page_url: location.href,
          page_title: cleanTitle,
          master_url: location.href,
          protocol: 'direct',
          filename,
          duration: dur,
          referrer: location.href,
          variants: [
            {
              url: location.href,
              label: 'MEGA Original (Direct Decrypt)',
              audio_only: false,
              container: ext === 'webm' ? 'webm' : 'mp4',
            },
          ],
        });
      } catch {
        /* ignore */
      }
    };

    const extractEmbeddedPlayerMetadata = () => {
      extractMegaMetadata();
      if (okEmbedExtracted) return;
      try {
        const el = document.querySelector('[data-options]');
        if (!el) return;
        const rawOpts = el.getAttribute('data-options');
        if (!rawOpts) return;
        const opts = JSON.parse(rawOpts);
        const fv = opts?.flashvars;
        if (!fv?.metadata) return;
        const meta = typeof fv.metadata === 'string' ? JSON.parse(fv.metadata) : fv.metadata;
        if (!meta || typeof meta !== 'object') return;

        const title = meta.movie?.title ? String(meta.movie.title) : undefined;
        const rawDur = meta.movie?.duration != null ? Number(meta.movie.duration) : NaN;
        const dur = Number.isFinite(rawDur) && rawDur > 0 ? rawDur : undefined;
        const qMap: Record<string, number> = {
          ultra: 2160,
          quad: 1440,
          full: 1080,
          hd: 720,
          sd: 480,
          low: 360,
          lowest: 240,
          mobile: 144,
        };

        if (Array.isArray(meta.videos) && meta.videos.length > 0) {
          const okTracks: RawCapturedTrack[] = [];
          for (const v of meta.videos) {
            if (!v?.url) continue;
            const h = v.name ? qMap[String(v.name).toLowerCase()] : undefined;
            okTracks.push({
              url: String(v.url),
              mimeType: 'video/mp4',
              height: h,
              qualityLabel: h ? `${h}p` : v.name ? String(v.name) : undefined,
              isMuxed: true,
            });
          }
          if (okTracks.length > 0) {
            okEmbedExtracted = true;
            detector.injectAdaptiveTracks(okTracks, title, dur);
            return;
          }
        }

        if (meta.hlsManifestUrl) {
          okEmbedExtracted = true;
          detector.injectStreamUrl(String(meta.hlsManifestUrl), 'hls', { title, duration: dur });
        } else if (meta.ondemandDash) {
          okEmbedExtracted = true;
          detector.injectStreamUrl(String(meta.ondemandDash), 'dash', { title, duration: dur });
        }
      } catch {
        /* ignore */
      }
    };

    extractEmbeddedPlayerMetadata();
    setTimeout(extractEmbeddedPlayerMetadata, 800);
    setTimeout(extractMegaMetadata, 2500);

    let lastExtractedYtKey = '';
    let liveSabrToken: {
      poToken?: string;
      sabrUrl?: string;
      clientName?: number;
      clientVersion?: string;
    } | null = null;
    let currentYtMediaId: string | null = null;

    const extractYouTubePageUrl = (
      pageUrl: string,
      explicitVideoId?: string | null,
      explicitTitle?: string | null,
      visitorData?: string | null,
    ): Promise<DetectedMedia | null> => {
      return browser.runtime
        .sendMessage({
          type: 'extract-page-media',
          pageUrl,
          videoId: explicitVideoId || undefined,
          visitorData: visitorData || undefined,
          title: explicitTitle || undefined,
        })
        .then((resp: any) => (resp?.media && resp.media.variants?.length > 0 ? (resp.media as DetectedMedia) : null))
        .catch(() => null);
    };

    const hoverManager = new HoverTargetManager({
      isInsideMainVideo: (x, y) =>
        overlayManager.hasPointInsideAnyVideo(x, y) ||
        (!isTopFrame && overlayManager.hasAnyOverlay()),
      onResolveUrl: (targetUrl, vid, title) =>
        extractYouTubePageUrl(targetUrl, vid, title, null),
      onDownload: async (request) => {
        try {
          const resp = (await browser.runtime.sendMessage({
            type: 'media-download',
            request,
          })) as { success?: boolean; error?: string } | undefined;
          if (resp?.success) {
            showBarqBeamToast(1);
          } else {
            showBarqBeamToast(0, resp?.error || 'BarqBeam could not start download');
          }
        } catch (err) {
          console.error('[BarqBeam] Hover download failed:', err);
          showBarqBeamToast(0, 'Could not reach BarqBeam desktop app');
        }
      },
      onLinkDownload: async (url, referrer, filename) => {
        try {
          const resp = (await browser.runtime.sendMessage({
            type: 'add-download',
            url,
            referrer,
            filename,
          })) as { success?: boolean; error?: string } | undefined;
          if (resp?.success) {
            showBarqBeamToast(1);
          } else {
            showBarqBeamToast(0, resp?.error || 'BarqBeam could not add download');
          }
        } catch {
          showBarqBeamToast(0, 'Could not reach BarqBeam desktop app');
        }
      },
    });

    const getCurrentYtVideoId = (): string | null => {
      try {
        const u = new URL(window.location.href);
        const v = u.searchParams.get('v');
        if (v) return v;
        const m = u.pathname.match(/^\/(shorts|live|embed)\/([A-Za-z0-9_-]{6,16})/);
        return m ? m[2] : null;
      } catch {
        return null;
      }
    };

    const hasDirectYouTubeStreams = (m?: DetectedMedia | null): boolean =>
      Boolean(
        m &&
          m.variants?.some((v) => v.url && !v.url.startsWith('barqbeam-sabr://')),
      );

    const extractYouTubeIfNeeded = (
      explicitVideoId?: string | null,
      explicitTitle?: string | null,
      visitorData?: string | null,
    ) => {
      try {
        const host = window.location.hostname.toLowerCase();
        if (!host.includes('youtube.com')) return;
        const u = new URL(window.location.href);
        const vid = explicitVideoId || getCurrentYtVideoId();
        if (!vid) return;
        const curPageVid = getCurrentYtVideoId();
        if (curPageVid && curPageVid !== vid) return;
        if (currentYtMediaId === `yt-${vid}`) {
          const existing = detector.getDetectedById(currentYtMediaId);
          if (existing && hasDirectYouTubeStreams(existing)) {
            return;
          }
        }
        const key = `${vid}:${u.pathname}`;
        if (lastExtractedYtKey === key) return;
        lastExtractedYtKey = key;

        extractYouTubePageUrl(
          window.location.href,
          vid,
          explicitTitle || document.title.replace(/ - YouTube$/i, '').trim() || undefined,
          visitorData,
        ).then((media) => {
          const activeVid = getCurrentYtVideoId();
          if (activeVid && activeVid !== vid) return;
          if (media) {
            const latestExisting = detector.getDetectedById(media.id);
            const incomingIsDirect = hasDirectYouTubeStreams(media);
            if (!incomingIsDirect && hasDirectYouTubeStreams(latestExisting)) {
              return;
            }
            if (!incomingIsDirect && (liveSabrToken?.poToken || liveSabrToken?.sabrUrl)) {
              media = attachPoTokenToMedia(
                media,
                liveSabrToken.poToken || '',
                liveSabrToken.clientName,
                liveSabrToken.clientVersion,
                undefined,
                liveSabrToken.sabrUrl,
              );
            }
            currentYtMediaId = media.id;
            detector.injectResolvedMedia(media);
          } else {
            lastExtractedYtKey = '';
          }
        });
      } catch {
        /* ignore */
      }
    };

    const refreshPlaylist = () => {
      if (!isTopFrame) return;
      const pl = detectPagePlaylist();
      overlayManager.setPlaylist(pl);
    };
    setTimeout(() => extractYouTubeIfNeeded(), 300);
    if (isTopFrame) {
      setTimeout(refreshPlaylist, 1200);
      setTimeout(refreshPlaylist, 3200);
    }

    // SPA route transitions (e.g. YouTube)
    window.addEventListener('yt-navigate-finish', () => {
      if (liveSabrToken) {
        liveSabrToken = { ...liveSabrToken, sabrUrl: undefined };
      }
      lastExtractedYtKey = '';
      currentYtMediaId = null;
      okEmbedExtracted = false;
      overlayManager.clearAll();
      detector.reset();
      detector.start();
      setTimeout(() => extractYouTubeIfNeeded(), 1100);
      setTimeout(refreshPlaylist, 1200);
    });

    // ========================================================================
    // MAIN-world media hook listener
    // ========================================================================

    window.addEventListener('message', (event) => {
      if (event.source !== window) return;
      if (!event.data || event.data.source !== 'barqbeam-media-hook') return;

      const {
        type: msgType,
        url,
        protocol,
        meta,
        tracks,
        title,
        duration,
        videoId,
        visitorData,
        payload,
        poToken,
        sabrUrl,
        clientName,
        clientVersion,
      } = event.data;

      if (msgType === 'youtube-sabr-token') {
        liveSabrToken = {
          poToken: poToken || liveSabrToken?.poToken,
          sabrUrl: sabrUrl || liveSabrToken?.sabrUrl,
          clientName: clientName || liveSabrToken?.clientName,
          clientVersion: clientVersion || liveSabrToken?.clientVersion,
        };
        browser.runtime
          .sendMessage({
            type: 'youtube-sabr-token-sync',
            poToken: liveSabrToken.poToken,
            sabrUrl: liveSabrToken.sabrUrl,
            clientName: liveSabrToken.clientName,
            clientVersion: liveSabrToken.clientVersion,
            videoId,
          })
          .catch(() => {});

        if ((liveSabrToken.poToken || liveSabrToken.sabrUrl) && currentYtMediaId) {
          const existing = detector.getDetectedById(currentYtMediaId);
          if (existing) {
            const upgraded = attachPoTokenToMedia(
              existing,
              liveSabrToken.poToken || '',
              liveSabrToken.clientName,
              liveSabrToken.clientVersion,
              undefined,
              liveSabrToken.sabrUrl,
            );
            detector.injectResolvedMedia(upgraded);
          }
        }
      }

      if (msgType === 'youtube-player-data' && payload) {
        const sabrPayload = payload as SabrPlayerPayload;
        const activeVid = getCurrentYtVideoId();
        if (activeVid && sabrPayload.videoId && activeVid !== sabrPayload.videoId) {
          return;
        }
        if (liveSabrToken?.poToken && !sabrPayload.poToken) {
          sabrPayload.poToken = liveSabrToken.poToken;
        }
        if (liveSabrToken?.sabrUrl && sameSabrSession(sabrPayload.sabrUrl, liveSabrToken.sabrUrl)) {
          sabrPayload.sabrUrl = liveSabrToken.sabrUrl;
        }
        if (liveSabrToken?.clientName) sabrPayload.clientName = liveSabrToken.clientName;
        if (liveSabrToken?.clientVersion) sabrPayload.clientVersion = liveSabrToken.clientVersion;

        const existingMedia = detector.getDetectedById(`yt-${sabrPayload.videoId}`);
        if (hasDirectYouTubeStreams(existingMedia)) {
          return;
        }

        const media = buildSabrDetectedMedia(sabrPayload);
        if (media && media.variants.length > 0) {
          currentYtMediaId = media.id;
          detector.injectResolvedMedia(media);
          lastExtractedYtKey = '';
          setTimeout(() => {
            if (!hasDirectYouTubeStreams(detector.getDetectedById(media.id))) {
              extractYouTubeIfNeeded(sabrPayload.videoId, sabrPayload.title, visitorData);
            }
          }, 50);
          return;
        }
      }

      if (msgType === 'youtube-video-page' && videoId) {
        setTimeout(() => extractYouTubeIfNeeded(videoId, title, visitorData), 700);
      }

      if (msgType === 'media-url-detected' && url) {
        detector.injectStreamUrl(url, protocol, meta || undefined);
      }

      if (msgType === 'adaptive-tracks-detected' && Array.isArray(tracks)) {
        detector.injectAdaptiveTracks(tracks, title || undefined, duration || undefined);
      }

      if (msgType === 'mse-blob-created') {
        console.log('[BarqBeam] MSE blob detected — streams will be caught by network hooks');
      }
    });

    // ========================================================================
    // Messages from background: stream detection + context menu lookups
    // ========================================================================

    browser.runtime.onMessage.addListener((message: unknown, _sender, sendResponse) => {
      const msg = message as {
        type: string;
        url?: string;
        protocol?: string;
        meta?: { mimeType?: string; contentLength?: number };
        x?: number;
        y?: number;
      };

      if (msg.type === 'stream-detected' && msg.url) {
        detector.injectStreamUrl(msg.url, msg.protocol as any, msg.meta);
        sendResponse({ ok: true });
        return true;
      }

      if (msg.type === 'get-page-playlist') {
        if (!isTopFrame) return DECLINE_MESSAGE;
        const playlist = detectPagePlaylist();
        overlayManager.setPlaylist(playlist);
        sendResponse({ playlist });
        return true;
      }

      if (msg.type === 'get-live-youtube-media') {
        const targetVid = (msg as { videoId?: string }).videoId;
        const live = targetVid ? detector.getDetectedById(`yt-${targetVid}`) : null;
        if (live && live.variants.length > 0) {
          const patched =
            liveSabrToken?.poToken
              ? attachPoTokenToMedia(
                  live,
                  liveSabrToken.poToken,
                  liveSabrToken.clientName,
                  liveSabrToken.clientVersion,
                )
              : live;
          sendResponse({ media: patched });
        } else {
          sendResponse({ media: null });
        }
        return true;
      }

      if (msg.type === 'get-video-at-point') {
        const x = msg.x ?? 0;
        const y = msg.y ?? 0;
        let media = detector.getMediaNearPoint(x, y);
        if (!media) {
          media = detector.getAnyDetectedMedia();
        }
        if (media) {
          const bestIdx = 0;
          const chosen = media.variants[bestIdx];
          const request: MediaDownloadRequest = {
            media,
            variant_index: media.variants.length > 0 ? bestIdx : undefined,
            audio_url: chosen?.audio_url,
            headers: media.headers,
            direct_start: false,
          };
          sendResponse({ request });
        } else {
          sendResponse({ request: null });
        }
        return true;
      }

      return DECLINE_MESSAGE;
    });

    // Store last right-click position for context menu video lookup
    document.addEventListener('contextmenu', (e) => {
      // Save last right-click coordinates in extension storage for the background
      browser.storage.local.set({
        lastRightClick: { x: e.clientX, y: e.clientY },
      });
    });

    // Clean up on page unload
    window.addEventListener('beforeunload', () => {
      hoverManager.destroy();
      detector.destroy();
      overlayManager.destroy();
    });
  },
});
