/**
 * BarqBeam MAIN-world media interception hooks.
 *
 * Injected into the page's MAIN JavaScript world at document_start to capture:
 * 1. fetch() — manifests (.m3u8/.mpd), direct video/audio, adaptive CDN streams (range-stripped),
 *    and player JSON responses containing `streamingData` (formats / adaptiveFormats / hlsManifestUrl).
 * 2. XMLHttpRequest — same for legacy players.
 * 3. URL.createObjectURL(MediaSource) + MediaSource.addSourceBuffer() — tracks MSE MIME types.
 * 4. Initial page player state (when already embedded on page load / SPA navigation).
 */
(function () {
  'use strict';

  var HOOK_ID = '__barqbeam_media_hook__';
  if (window[HOOK_ID]) return;
  window[HOOK_ID] = true;

  var HLS_PATTERN = /\.m3u8(\?|#|$)/i;
  var DASH_PATTERN = /\.mpd(\?|#|$)/i;
  var VIDEO_PATTERN = /\.(mp4|webm|mkv|mov|m4v|flv|mp3|m4a|opus|aac)(\?|#|$)/i;
  var MANIFEST_MIMES = /mpegurl|dash\+xml/i;
  var MEDIA_MIMES = /^(video|audio)\//i;
  var AD_DOMAINS = /doubleclick\.net|googlesyndication|googleadservices|facebook\.com\/tr|analytics|adserver|adsystem|sabavision\.com|imasdk\.googleapis|moatads|serving-sys\.com/i;
  var PROBE_MEDIA_PATTERN = /tiktok_web_login_static|ttwstatic\.com\/obj\/.*playback\d*\.mp4|(?:^|[/_-])(?:codec[_-]?test|hevc[_-]?test|av1[_-]?test|blank|empty|silent|spacer|dummy)\.(?:mp4|webm)/i;

  var sent = {};
  var sentTracks = {};
  var lastPlayerEmittedKey = '';
  window.__barqbeam_sabr_token = window.__barqbeam_sabr_token || null;

  function toBase64UrlBytes(bytes) {
    try {
      var bin = '';
      for (var i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
      return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
    } catch (e) {
      return null;
    }
  }

  function pbReadVarint(buf, state) {
    var val = 0;
    var mul = 1;
    while (state.pos < buf.length) {
      var b = buf[state.pos++];
      val += (b & 0x7f) * mul;
      if ((b & 0x80) === 0) return val;
      mul *= 128;
      if (mul > 1e15) break;
    }
    return null;
  }

  function parsePbFields(buf) {
    var out = [];
    var st = { pos: 0 };
    while (st.pos < buf.length) {
      var tag = pbReadVarint(buf, st);
      if (tag === null) break;
      var fn = Math.floor(tag / 8);
      var wt = tag % 8;
      if (wt === 0) {
        var v = pbReadVarint(buf, st);
        if (v === null) break;
        out.push([fn, 0, v]);
      } else if (wt === 2) {
        var ln = pbReadVarint(buf, st);
        if (ln === null || st.pos + ln > buf.length) break;
        out.push([fn, 2, buf.subarray(st.pos, st.pos + ln)]);
        st.pos += ln;
      } else if (wt === 5) {
        if (st.pos + 4 > buf.length) break;
        out.push([fn, 5, buf.subarray(st.pos, st.pos + 4)]);
        st.pos += 4;
      } else if (wt === 1) {
        if (st.pos + 8 > buf.length) break;
        out.push([fn, 1, buf.subarray(st.pos, st.pos + 8)]);
        st.pos += 8;
      } else {
        break;
      }
    }
    return out;
  }

  function inspectSabrRequestBody(url, body) {
    try {
      if (!url || !/[?&](?:sabr|ump)=1\b/i.test(url) || !body) return;
      var u8 = null;
      if (body instanceof Uint8Array) u8 = body;
      else if (body instanceof ArrayBuffer) u8 = new Uint8Array(body);
      else if (ArrayBuffer.isView(body)) u8 = new Uint8Array(body.buffer, body.byteOffset, body.byteLength);
      if (!u8 || u8.length < 10) return;

      var top = parsePbFields(u8);
      var poToken = null;
      var clientName = null;
      var clientVersion = null;
      for (var i = 0; i < top.length; i++) {
        if (top[i][0] === 19 && top[i][1] === 2) {
          var sctx = parsePbFields(top[i][2]);
          for (var j = 0; j < sctx.length; j++) {
            if (sctx[j][0] === 2 && sctx[j][1] === 2 && sctx[j][2].length > 8) {
              poToken = toBase64UrlBytes(sctx[j][2]);
            } else if (sctx[j][0] === 1 && sctx[j][1] === 2) {
              var cinfo = parsePbFields(sctx[j][2]);
              for (var k = 0; k < cinfo.length; k++) {
                if (cinfo[k][0] === 16 && cinfo[k][1] === 0) clientName = cinfo[k][2];
                else if (cinfo[k][0] === 17 && cinfo[k][1] === 2) {
                  try { clientVersion = new TextDecoder().decode(cinfo[k][2]); } catch (e) {}
                }
              }
            }
          }
        }
      }

      if (poToken || clientVersion) {
        var cleanSabrUrl = null;
        try {
          var su = new URL(url, location.href);
          su.searchParams.delete('rn');
          cleanSabrUrl = su.toString();
        } catch (e) {}
        var meta = {
          poToken: poToken,
          sabrUrl: cleanSabrUrl,
          clientName: clientName,
          clientVersion: clientVersion,
          videoId: getYouTubeVideoId()
        };
        if (poToken) window.__barqbeam_sabr_token = meta;
        window.postMessage({
          source: 'barqbeam-media-hook',
          type: 'youtube-sabr-token',
          poToken: poToken,
          sabrUrl: cleanSabrUrl,
          clientName: clientName,
          clientVersion: clientVersion,
          videoId: meta.videoId
        }, '*');
      }
    } catch (e) { /* ignore */ }
  }

  function getYouTubeVideoId() {
    try {
      var u = new URL(location.href);
      var v = u.searchParams.get('v');
      if (v) return v;
      var m = u.pathname.match(/^\/(shorts|live|embed)\/([A-Za-z0-9_-]{6,16})/);
      return m ? m[2] : null;
    } catch (e) {
      return null;
    }
  }

  function stripRangeParams(rawUrl) {
    try {
      var u = new URL(rawUrl, location.href);
      u.searchParams.delete('range');
      u.searchParams.delete('rn');
      u.searchParams.delete('rbuf');
      u.searchParams.delete('bytestart');
      u.searchParams.delete('byteend');
      u.searchParams.delete('bytes');
      u.searchParams.delete('fromBytes');
      u.searchParams.delete('toBytes');
      u.searchParams.delete('frombytes');
      u.searchParams.delete('tobytes');
      return u.toString();
    } catch (e) {
      return rawUrl;
    }
  }

  function hasByteRangeParams(rawUrl) {
    return /[?&](?:bytestart|byteend|range|bytes|frombytes|tobytes)=/i.test(rawUrl || '');
  }

  function isMetaHost() {
    try {
      var h = location.hostname.toLowerCase();
      return (
        h === 'facebook.com' || h.slice(-13) === '.facebook.com' ||
        h === 'instagram.com' || h.slice(-14) === '.instagram.com' ||
        h === 'threads.net' || h.slice(-12) === '.threads.net' ||
        h === 'fb.com' || h.slice(-7) === '.fb.com'
      );
    } catch (e) {
      return false;
    }
  }

  function urlBase(url) {
    try {
      var u = new URL(url, location.href);
      var keepKeys = ['itag', 'id', 'type', 'ct', 'sig', 'v', 'vid', 'item_id', 'video_id', 'file', 'key', 'hash', 'quality', 'res', 'mime'];
      var kept = [];
      for (var i = 0; i < keepKeys.length; i++) {
        var k = keepKeys[i];
        var val = u.searchParams.get(k);
        if (val !== null && val !== '') {
          kept.push(k + '=' + val);
        }
      }
      return u.origin + u.pathname + (kept.length > 0 ? '?' + kept.join('&') : '');
    } catch (e) {
      return url;
    }
  }

  function classify(url, mime) {
    if (!url || AD_DOMAINS.test(url) || PROBE_MEDIA_PATTERN.test(url)) return null;
    // YouTube Web Player uses SABR chunks (`sabr=1` / `ump=1`) that fail as plain GETs (31 bytes).
    if (/[?&](?:sabr|ump)=1\b/i.test(url)) return null;
    if (HLS_PATTERN.test(url) || (mime && MANIFEST_MIMES.test(mime) && mime.indexOf('mpegurl') >= 0)) return 'hls';
    if (DASH_PATTERN.test(url) || (mime && MANIFEST_MIMES.test(mime) && mime.indexOf('dash') >= 0)) return 'dash';
    if (url.indexOf('videoplayback') >= 0 || VIDEO_PATTERN.test(url) || (mime && MEDIA_MIMES.test(mime))) return 'direct';
    return null;
  }

  function emitUrl(rawUrl, protocol, meta) {
    if (!rawUrl || rawUrl.indexOf('blob:') === 0 || rawUrl.indexOf('data:') === 0) return;
    if (rawUrl.indexOf('http://localhost') === 0 || rawUrl.indexOf('http://127.0.0.1') === 0) return;
    if (/^https?:\/\/web[a-z]?\.telegram\.org\/(?:[a-z]\/)?(?:d|stream|progressive|download|documents?)(?:\/|$)/i.test(rawUrl)) return;
    if (AD_DOMAINS.test(rawUrl) || PROBE_MEDIA_PATTERN.test(rawUrl)) return;

    var isRangeChunk = hasByteRangeParams(rawUrl);
    var cleanUrl = stripRangeParams(rawUrl);
    var key = urlBase(cleanUrl);
    if (sent[key] && !meta && !isRangeChunk) return;
    sent[key] = true;

    var finalMeta = meta ? Object.assign({}, meta) : (isRangeChunk ? {} : null);
    if (finalMeta && isRangeChunk) {
      finalMeta.hasByteRange = true;
      delete finalMeta.contentLength;
    }

    window.postMessage({
      source: 'barqbeam-media-hook',
      type: 'media-url-detected',
      url: cleanUrl,
      protocol: protocol,
      meta: finalMeta
    }, '*');
  }

  function emitAdaptiveTracks(tracks, title, durationSec) {
    var fresh = [];
    for (var i = 0; i < tracks.length; i++) {
      var t = tracks[i];
      if (!t || !t.url || AD_DOMAINS.test(t.url) || PROBE_MEDIA_PATTERN.test(t.url)) continue;
      var k = urlBase(t.url);
      if (sentTracks[k]) continue;
      sentTracks[k] = true;
      fresh.push(t);
    }
    if (fresh.length === 0) return;
    window.postMessage({
      source: 'barqbeam-media-hook',
      type: 'adaptive-tracks-detected',
      tracks: fresh,
      title: title || null,
      duration: durationSec || null
    }, '*');
  }

  function extractFromPlayerPayload(data) {
    if (!data || typeof data !== 'object') return;
    try {
      var sd = data.streamingData;
      var details = data.videoDetails;
      if (!sd) return;

      var title = details && details.title ? String(details.title) : null;
      var dur = details && details.lengthSeconds ? parseFloat(details.lengthSeconds) : null;
      var vid = (details && details.videoId ? String(details.videoId) : null) || getYouTubeVideoId();
      var thumbs = details && details.thumbnail && Array.isArray(details.thumbnail.thumbnails)
        ? details.thumbnail.thumbnails
        : null;
      var thumbUrl = thumbs && thumbs.length > 0 ? thumbs[thumbs.length - 1].url : null;

      // Capture full Chrome WEB SABR player config + formats + any sniffed PO token
      var ucfg = null;
      try {
        ucfg = data.playerConfig &&
          data.playerConfig.mediaCommonConfig &&
          data.playerConfig.mediaCommonConfig.mediaUstreamerRequestConfig &&
          data.playerConfig.mediaCommonConfig.mediaUstreamerRequestConfig.videoPlaybackUstreamerConfig;
      } catch (e) {}

      var allFormats = [];
      function collectRaw(list, isMuxed) {
        if (!Array.isArray(list)) return;
        for (var i = 0; i < list.length; i++) {
          var f = list[i];
          if (!f || !f.itag) continue;
          allFormats.push({
            itag: f.itag,
            url: f.url || undefined,
            mimeType: f.mimeType || undefined,
            width: f.width || undefined,
            height: f.height || undefined,
            bitrate: f.averageBitrate || f.bitrate || undefined,
            contentLength: f.contentLength || undefined,
            lastModified: f.lastModified || undefined,
            qualityLabel: f.qualityLabel || undefined,
            xtags: f.xtags || undefined,
            audioChannels: f.audioChannels || undefined,
            isDrc: Boolean(f.isDrc),
            isMuxed: isMuxed
          });
        }
      }
      collectRaw(sd.formats, true);
      collectRaw(sd.adaptiveFormats, false);

      if (sd.serverAbrStreamingUrl && ucfg && allFormats.length > 0 && vid) {
        var playerKey = vid + ':' + sd.serverAbrStreamingUrl.slice(0, 64);
        if (lastPlayerEmittedKey !== playerKey) {
          lastPlayerEmittedKey = playerKey;
          var clientVer = '2.20250923.00.00';
          try {
            clientVer = (window.ytcfg && window.ytcfg.data_ && window.ytcfg.data_.INNERTUBE_CLIENT_VERSION) ||
              (window.__barqbeam_sabr_token && window.__barqbeam_sabr_token.clientVersion) ||
              clientVer;
          } catch (e) {}
          window.postMessage({
            source: 'barqbeam-media-hook',
            type: 'youtube-player-data',
            payload: {
              videoId: vid,
              pageUrl: location.href,
              title: title || (document.title || '').replace(/ - YouTube$/i, '').trim() || undefined,
              duration: dur || undefined,
              thumbnail: thumbUrl || undefined,
              sabrUrl: String(sd.serverAbrStreamingUrl),
              ustreamerConfig: String(ucfg),
              formats: allFormats,
              poToken: (window.__barqbeam_sabr_token && window.__barqbeam_sabr_token.poToken) || undefined,
              clientName: 1,
              clientVersion: String(clientVer),
              userAgent: navigator.userAgent
            }
          }, '*');
        }
      }

      if (sd.hlsManifestUrl) emitUrl(sd.hlsManifestUrl, 'hls', { title: title, duration: dur });
      if (sd.dashManifestUrl) emitUrl(sd.dashManifestUrl, 'dash', { title: title, duration: dur });

      var outTracks = [];
      function pushList(list, isMuxed) {
        if (!Array.isArray(list)) return;
        for (var i = 0; i < list.length; i++) {
          var f = list[i];
          if (!f || !f.url) continue;
          var mimeRaw = f.mimeType || '';
          var mimeBase = mimeRaw.split(';')[0].trim();
          var codecMatch = mimeRaw.match(/codecs="([^"]+)"/i);
          outTracks.push({
            url: stripRangeParams(String(f.url)),
            mimeType: mimeBase,
            codecs: codecMatch ? codecMatch[1] : undefined,
            width: f.width || undefined,
            height: f.height || undefined,
            bitrate: f.averageBitrate || f.bitrate || undefined,
            contentLength: f.contentLength ? parseInt(f.contentLength, 10) : undefined,
            audioChannels: f.audioChannels || undefined,
            isMuxed: isMuxed,
            qualityLabel: f.qualityLabel || undefined
          });
        }
      }
      pushList(sd.formats, true);
      pushList(sd.adaptiveFormats, false);
      if (outTracks.length > 0) emitAdaptiveTracks(outTracks, title, dur);
    } catch (e) { /* ignore */ }
  }

  function emitYouTubePageInfo() {
    try {
      var host = location.hostname.toLowerCase();
      if (host.indexOf('youtube.com') < 0) return;
      var u = new URL(location.href);
      var vid = u.searchParams.get('v');
      if (!vid) {
        var m = u.pathname.match(/^\/(shorts|live|embed)\/([A-Za-z0-9_-]{6,16})/);
        if (m) vid = m[2];
      }
      if (!vid) return;
      var vd = null;
      try {
        vd = (window.ytcfg && window.ytcfg.data_ && window.ytcfg.data_.INNERTUBE_CONTEXT && window.ytcfg.data_.INNERTUBE_CONTEXT.client && window.ytcfg.data_.INNERTUBE_CONTEXT.client.visitorData) || null;
      } catch (e) {}
      window.postMessage({
        source: 'barqbeam-media-hook',
        type: 'youtube-video-page',
        videoId: vid,
        pageUrl: location.href,
        title: (document.title || '').replace(/ - YouTube$/i, '').trim() || null,
        visitorData: vd
      }, '*');
    } catch (e) {}
  }

  function extractOkRuEmbed() {
    try {
      var el = document.querySelector('[data-options]');
      if (!el) return;
      var rawOpts = el.getAttribute('data-options');
      if (!rawOpts) return;
      var opts = JSON.parse(rawOpts);
      var fv = opts && opts.flashvars;
      if (!fv || !fv.metadata) return;
      var meta = typeof fv.metadata === 'string' ? JSON.parse(fv.metadata) : fv.metadata;
      if (!meta || typeof meta !== 'object') return;
      var title = meta.movie && meta.movie.title ? String(meta.movie.title) : null;
      var dur = meta.movie && meta.movie.duration ? Number(meta.movie.duration) : null;
      if (!Number.isFinite(dur)) dur = null;
      var qMap = { ultra: 2160, quad: 1440, full: 1080, hd: 720, sd: 480, low: 360, lowest: 240, mobile: 144 };
      if (Array.isArray(meta.videos) && meta.videos.length > 0) {
        var okTracks = [];
        for (var i = 0; i < meta.videos.length; i++) {
          var v = meta.videos[i];
          if (!v || !v.url) continue;
          var h = v.name ? qMap[String(v.name).toLowerCase()] : undefined;
          okTracks.push({
            url: stripRangeParams(String(v.url)),
            mimeType: 'video/mp4',
            height: h || undefined,
            qualityLabel: h ? h + 'p' : (v.name ? String(v.name) : undefined),
            isMuxed: true
          });
        }
        if (okTracks.length > 0) {
          emitAdaptiveTracks(okTracks, title, dur);
        }
      }
      if (meta.hlsManifestUrl) emitUrl(meta.hlsManifestUrl, 'hls', { title: title, duration: dur });
      if (meta.ondemandDash) emitUrl(meta.ondemandDash, 'dash', { title: title, duration: dur });
    } catch (e) { /* ignore */ }
  }

  function scanGlobalPlayer() {
    try {
      emitYouTubePageInfo();
      extractOkRuEmbed();
      if (window.ytInitialPlayerResponse) {
        extractFromPlayerPayload(window.ytInitialPlayerResponse);
      }
      var mp = document.getElementById('movie_player');
      if (mp && typeof mp.getPlayerResponse === 'function') {
        var pr = mp.getPlayerResponse();
        if (pr) extractFromPlayerPayload(pr);
      }
      var flexy = document.querySelector('ytd-watch-flexy');
      if (flexy && flexy.playerData) {
        extractFromPlayerPayload(flexy.playerData);
      }
    } catch (e) { /* ignore */ }
  }

  // =========================================================================
  // 1. Hook fetch()
  // =========================================================================
  var originalFetch = window.fetch;
  if (originalFetch) {
    window.fetch = function (input, init) {
      var url;
      try {
        if (typeof input === 'string') {
          url = new URL(input, location.href).toString();
        } else if (input instanceof URL) {
          url = input.toString();
        } else if (input && typeof input === 'object' && input.url) {
          url = input.url;
        }
      } catch (e) { /* ignore */ }

      if (url) {
        if (init && init.body) {
          inspectSabrRequestBody(url, init.body);
        } else if (input && typeof input === 'object' && input.clone) {
          try {
            input.clone().arrayBuffer().then(function (ab) {
              inspectSabrRequestBody(url, ab);
            }).catch(function () {});
          } catch (e) {}
        }
        var proto = classify(url);
        if (proto) {
          var meta = null;
          try {
            var u = new URL(url, location.href);
            var mimeParam = u.searchParams.get('mime');
            var clenParam = u.searchParams.get('clen');
            if (mimeParam || clenParam) {
              meta = {
                mimeType: mimeParam || undefined,
                contentLength: clenParam ? parseInt(clenParam, 10) : undefined
              };
            }
          } catch (e) {}
          emitUrl(url, proto, meta);
        }
      }

      return originalFetch.apply(this, arguments).then(function (resp) {
        if (url && resp.ok) {
          try {
            var ct = resp.headers.get('content-type') || '';
            var cl = resp.headers.get('content-length');
            var p = classify(url, ct);
            if (p) {
              emitUrl(url, p, {
                mimeType: ct.split(';')[0].trim() || undefined,
                contentLength: cl ? parseInt(cl, 10) : undefined
              });
            } else if (
              ct.indexOf('application/json') >= 0 &&
              (url.indexOf('/youtubei/v1/player') >= 0 || url.indexOf('get_video_info') >= 0)
            ) {
              resp.clone().json().then(extractFromPlayerPayload).catch(function () {});
            }
          } catch (e) { /* ignore */ }
        }
        return resp;
      });
    };
  }

  // =========================================================================
  // 2. Hook XMLHttpRequest
  // =========================================================================
  var XHRProto = XMLHttpRequest.prototype;
  var originalOpen = XHRProto.open;
  var originalSend = XHRProto.send;

  XHRProto.open = function (method, url) {
    try {
      var resolved = new URL(typeof url === 'string' ? url : url.toString(), location.href).toString();
      this.__barqbeam_url = resolved;
      var proto = classify(resolved);
      if (proto) emitUrl(resolved, proto);
    } catch (e) { /* ignore */ }
    return originalOpen.apply(this, arguments);
  };

  XHRProto.send = function (body) {
    var self = this;
    if (body && self.__barqbeam_url) {
      inspectSabrRequestBody(self.__barqbeam_url, body);
    }
    self.addEventListener('load', function () {
      var url = self.__barqbeam_url;
      if (!url) return;
      try {
        var ct = self.getResponseHeader('content-type') || '';
        var cl = self.getResponseHeader('content-length');
        var proto = classify(url, ct);
        if (proto) {
          emitUrl(url, proto, {
            mimeType: ct.split(';')[0].trim() || undefined,
            contentLength: cl ? parseInt(cl, 10) : undefined
          });
        } else if (
          ct.indexOf('application/json') >= 0 &&
          (url.indexOf('/youtubei/v1/player') >= 0 || url.indexOf('get_video_info') >= 0) &&
          typeof self.responseText === 'string'
        ) {
          extractFromPlayerPayload(JSON.parse(self.responseText));
        }
      } catch (e) { /* ignore */ }
    }, { once: true });
    return originalSend.apply(this, arguments);
  };

  // =========================================================================
  // 3. Hook URL.createObjectURL & MediaSource.addSourceBuffer
  // =========================================================================
  var originalCreateObjectURL = URL.createObjectURL;
  if (originalCreateObjectURL) {
    URL.createObjectURL = function (obj) {
      var blobUrl = originalCreateObjectURL.call(this, obj);
      if (typeof MediaSource !== 'undefined' && obj instanceof MediaSource) {
        scanGlobalPlayer();
        window.postMessage({
          source: 'barqbeam-media-hook',
          type: 'mse-blob-created',
          blobUrl: blobUrl,
          pageUrl: location.href
        }, '*');
      }
      return blobUrl;
    };
  }

  if (typeof MediaSource !== 'undefined') {
    var originalAddSourceBuffer = MediaSource.prototype.addSourceBuffer;
    MediaSource.prototype.addSourceBuffer = function (mimeType) {
      window.postMessage({
        source: 'barqbeam-media-hook',
        type: 'mse-source-buffer',
        mimeType: mimeType,
        pageUrl: location.href
      }, '*');
      return originalAddSourceBuffer.call(this, mimeType);
    };
  }

  // Scan page player state on DOM ready and SPA navigation transitions
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', scanGlobalPlayer, { once: true });
  } else {
    scanGlobalPlayer();
  }
  window.addEventListener('yt-navigate-finish', function () {
    sentTracks = {};
    lastPlayerEmittedKey = '';
    setTimeout(scanGlobalPlayer, 250);
    setTimeout(scanGlobalPlayer, 900);
  });
  window.addEventListener('yt-page-data-updated', function () {
    setTimeout(scanGlobalPlayer, 150);
  });
})();
