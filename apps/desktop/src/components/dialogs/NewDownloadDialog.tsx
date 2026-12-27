import { useState, useCallback, useEffect, useRef, useMemo } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { open as openDialog } from '@tauri-apps/plugin-dialog';
import { motion, AnimatePresence } from 'framer-motion';
import { toast } from 'sonner';
import { useTranslation } from 'react-i18next';
import {
  LinkIcon as Link,
  Folder2Icon as Folder,
  DownloadMinimalisticIcon as Download,
  CheckCircleIcon as CheckCircle2,
  CloseCircleIcon as XCircle,
  ClipboardIcon as Clipboard,
  TagIcon as Tag,
  DisketteIcon as Save,
  ClockCircleIcon as Clock,
  KeyMinimalisticIcon as KeyRound,
  DangerTriangleIcon as ShieldAlert,
  PlaylistMinimalistic2Icon as ListVideo,
  MinusIcon as Minus,
  CloseIcon as X,
  FileIcon,
} from '@solar-icons/react/linear';
import { Captions, FileArchive, Languages, Loader2, Music, Pencil, Scissors, Search, Video } from 'lucide-react';

import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
  DialogDescription,
  DialogFooter,
  useIsStandaloneDialog,
} from '@/components/ui/dialog';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { Switch } from '@/components/ui/switch';
import { Checkbox } from '@/components/ui/checkbox';
import { useUIStore } from '@/stores/ui';
import { useQueuesArray, useQueueStore } from '@/stores/queues';
import { useDownloadStore } from '@/stores/downloads';
import { useCategoryStore } from '@/stores/categories';
import { useSettingsStore } from '@/stores/settings';
import { getPendingClipboardUrls, getPendingDropUrls, getPendingCookies, getPendingMediaMeta, getPendingTorrentFile, setPendingPlaylist, type AudioTrackOptionPayload, type MediaVariantPayload, type PlaylistInfoPayload } from '@/lib/events';
import { readClipboardText } from '@/lib/clipboard';
import { ClipTimePicker } from './ClipTimePicker';
import { getDefaultBasePath, getCategoryDownloadPath, detectCategoryFromFilename } from '@/lib/download-path';
import { getCategoryIcon } from '@/lib/categoryIcons';
import type { LinkInfo, Download as DownloadType } from '@/types';

// Check if we're in Tauri context
const isTauri = () => typeof window !== 'undefined' && (window as any).__TAURI_INTERNALS__ !== undefined;

interface SubtitleTrackPayload {
  language_code: string;
  name: string;
  url: string;
  is_auto: boolean;
}

interface ResolvedHosterPayload {
  direct_url: string;
  filename?: string | null;
  cookies?: string | null;
  referrer?: string | null;
}

interface TorrentFileEntry {
  index: number;
  path: string;
  size: number;
}

interface TorrentProbeInfo {
  info_hash: string;
  name: string;
  total_size: number;
  files: TorrentFileEntry[];
  is_magnet: boolean;
  metadata_resolved: boolean;
}

interface RemoteZipEntry {
  index: number;
  path: string;
  compressed_size: number;
  uncompressed_size: number;
  compression_method: number;
  crc32: number;
  local_header_offset: number;
  is_encrypted: boolean;
  supported: boolean;
}

interface RemoteZipProbeInfo {
  url: string;
  archive_size: number;
  filename: string;
  entries: RemoteZipEntry[];
  total_uncompressed_size: number;
}

const isTorrentInput = (raw: string) => {
  const t = raw.trim().toLowerCase();
  return (
    t.startsWith('magnet:?') ||
    t.startsWith('torrent://') ||
    /^https?:\/\/.+\.torrent([?#].*)?$/i.test(t)
  );
};

function isYoutubePageUrl(raw: string): boolean {
  try {
    const u = new URL(raw);
    const h = u.hostname.toLowerCase();
    return (
      (h === 'youtu.be' ||
        h.endsWith('.youtu.be') ||
        h === 'youtube.com' ||
        h.endsWith('.youtube.com')) &&
      (u.searchParams.has('v') ||
        /\/(shorts|live|embed)\//.test(u.pathname) ||
        h.includes('youtu.be'))
    );
  } catch {
    return false;
  }
}

function isVimeoPageUrl(raw: string): boolean {
  try {
    const u = new URL(raw);
    const h = u.hostname.toLowerCase();
    if (h === 'player.vimeo.com') {
      return /^\/video\/\d+/.test(u.pathname);
    }
    if (h === 'vimeo.com' || h === 'www.vimeo.com') {
      return u.pathname.split('/').some((seg) => /^\d{5,}$/.test(seg));
    }
    return false;
  } catch {
    return false;
  }
}

function isSoundcloudPageUrl(raw: string): boolean {
  try {
    const u = new URL(raw);
    const h = u.hostname.toLowerCase();
    if (h !== 'soundcloud.com' && !h.endsWith('.soundcloud.com')) return false;
    const segs = u.pathname.split('/').filter(Boolean);
    return (
      segs.length >= 2 &&
      !['discover', 'stream', 'search', 'you', 'charts'].includes(segs[0].toLowerCase())
    );
  } catch {
    return false;
  }
}

function isHosterPageUrl(raw: string): boolean {
  try {
    const u = new URL(raw);
    const h = u.hostname.toLowerCase();
    if (h === 'mediafire.com' || h.endsWith('.mediafire.com')) return true;
    if ((h === 'pixeldrain.com' || h.endsWith('.pixeldrain.com')) && u.pathname.startsWith('/u/')) return true;
    if ((h === 'gofile.io' || h.endsWith('.gofile.io')) && u.pathname.startsWith('/d/')) return true;
    return false;
  } catch {
    return false;
  }
}

function formatSecondsToTimestamp(sec: number): string {
  const total = Math.max(0, Math.floor(sec));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) {
    return `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
  }
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

function formatCompactDuration(secs: number): string {
  const total = Math.max(0, Math.floor(secs));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) return `${h}h ${m}m ${s}s`;
  if (m > 0) return `${m}m ${s}s`;
  return `${s}s`;
}

function formatClipTagTime(secs: number): string {
  const total = Math.max(0, Math.floor(secs));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) {
    return `${h}h${String(m).padStart(2, '0')}m${String(s).padStart(2, '0')}s`;
  }
  return `${m}m${String(s).padStart(2, '0')}s`;
}

function applyClipSuffixPreview(filename: string, startSec: number, endSec: number | null): string {
  const rangeStr =
    endSec !== null
      ? `${formatClipTagTime(startSec)}-${formatClipTagTime(endSec)}`
      : `from ${formatClipTagTime(startSec)}`;
  const tag = `[${rangeStr}]`;
  if (filename.includes(tag)) return filename;
  const dot = filename.lastIndexOf('.');
  if (dot > 0 && filename.length - dot <= 9) {
    return `${filename.slice(0, dot)} ${tag}${filename.slice(dot)}`;
  }
  return `${filename} ${tag}`;
}

interface NewDownloadDialogProps {
  onStandaloneStarted?: (download: DownloadType) => void;
}

export function NewDownloadDialog({ onStandaloneStarted }: NewDownloadDialogProps = {}) {
  const { t } = useTranslation();
  const isStandalone = useIsStandaloneDialog();
  const { showNewDownloadDialog, setShowNewDownloadDialog } = useUIStore();
  // Bumped whenever URLs are routed here (drop/paste/extension). We re-consume
  // on every change so a link dropped while the dialog is already open still
  // populates the field instead of being ignored.
  const urlIntakeNonce = useUIStore((s) => s.urlIntakeNonce);
  const queues = useQueuesArray();
  const selectedQueueId = useQueueStore((s) => s.selectedQueueId);
  const setSelectedQueue = useQueueStore((s) => s.setSelectedQueue);
  const categories = useMemo(
    () => useCategoryStore.getState().categories,
    []
  );
  const updateCategory = useCategoryStore((s) => s.updateCategory);
  const setSelectedCategory = useCategoryStore((s) => s.setSelectedCategory);
  const selectedCategoryId = useCategoryStore((s) => s.selectedCategoryId);
  const addDownload = useDownloadStore((s) => s.addDownload);
  const removeDownload = useDownloadStore((s) => s.removeDownload);
  const setFilter = useDownloadStore((s) => s.setFilter);
  const autoSubfolderByDomain = useSettingsStore((s) => Boolean(s.settings.auto_subfolder_by_domain));

  // Default queue UUID (Main queue)
  const DEFAULT_QUEUE_ID = '00000000-0000-0000-0000-000000000000';
  
  const [url, setUrl] = useState('');
  const [destination, setDestination] = useState('');
  const [queueId, setQueueId] = useState(DEFAULT_QUEUE_ID);
  const [categoryId, setCategoryId] = useState<string | null>(null);
  const [filename, setFilename] = useState('');
  const [customFilename, setCustomFilename] = useState(''); // User-edited filename
  const [filenameEdited, setFilenameEdited] = useState(false); // Track if user edited filename
  const [showAdvancedPath, setShowAdvancedPath] = useState(false); // Show separate filename field
  const [fileSize, setFileSize] = useState<number | null>(null);
  const [freeSpace, setFreeSpace] = useState<number | null>(null);
  const [isProbing, setIsProbing] = useState(false);
  const [probeError, setProbeError] = useState<string | null>(null);
  const [requiresAuth, setRequiresAuth] = useState(false);
  const [isAdding, setIsAdding] = useState(false); // Button disabled/spinner while starting standalone download
  const [subtitleTracks, setSubtitleTracks] = useState<SubtitleTrackPayload[]>([]);
  const [selectedSubtitleIdx, setSelectedSubtitleIdx] = useState('none');
  const [embedSubtitleMode, setEmbedSubtitleMode] = useState(true);
  const [subtitleFormat, setSubtitleFormat] = useState<'srt' | 'vtt'>('srt');
  const [isLoadingSubtitles, setIsLoadingSubtitles] = useState(false);
  const subtitlesRequestedForRef = useRef<string | null>(null);
  const [torrentInfo, setTorrentInfo] = useState<TorrentProbeInfo | null>(null);
  const [selectedTorrentFiles, setSelectedTorrentFiles] = useState<Set<number>>(new Set());
  const [torrentFilePath, setTorrentFilePath] = useState<string | null>(null);
  const [torrentBase64, setTorrentBase64] = useState<string | null>(null);
  const [zipInfo, setZipInfo] = useState<RemoteZipProbeInfo | null>(null);
  const [isPeekingZip, setIsPeekingZip] = useState(false);
  const [zipPeekError, setZipPeekError] = useState<string | null>(null);
  const [selectedZipIndices, setSelectedZipIndices] = useState<Set<number>>(new Set());
  const [zipSearchQuery, setZipSearchQuery] = useState('');
  const [isSavingSubtitle, setIsSavingSubtitle] = useState(false);
  const [subtitlesLoaded, setSubtitlesLoaded] = useState(false);
  const [rememberPathForCategory, setRememberPathForCategory] = useState(false);
  const [pathCustomized, setPathCustomized] = useState(false);
  // Track if user has manually customized the path (ref for logic, state for UI reactivity)
  const pathCustomizedRef = useRef(false);
  // Trigger to force re-probe when dialog opens (even with same URL)
  const [probeTrigger, setProbeTrigger] = useState(0);
  // Browser cookies passed from extension for session-based auth
  const [browserCookies, setBrowserCookies] = useState<string | undefined>(undefined);
  // Media metadata for HLS/DASH streaming or Direct Dual-Track downloads
  const [mediaMeta, setMediaMeta] = useState<{
    protocol: string;
    master_url: string;
    audio_url?: string;
    page_title?: string;
    variant_index?: number;
    referrer?: string;
    page_url?: string;
    headers?: Record<string, string>;
    estimated_size?: number;
    duration?: number;
    filename?: string;
    variants?: MediaVariantPayload[];
    audio_tracks?: AudioTrackOptionPayload[];
  } | undefined>(undefined);
  const [selectedAudioTrackId, setSelectedAudioTrackId] = useState<string>('');
  const [audioOnlyMode, setAudioOnlyMode] = useState(false);
  const lastVideoVariantIdxRef = useRef<number>(0);
  const [clipEnabled, setClipEnabled] = useState(false);
  const [clipStartSec, setClipStartSec] = useState<number | null>(null);
  const [clipEndSec, setClipEndSec] = useState<number | null>(null);
  const [forceShowHours, setForceShowHours] = useState(false);

  // Tracks which intake we've already processed. Keyed on the intake nonce so
  // the effect runs once per open AND once per new drop/paste while open, but
  // not on unrelated re-renders (which would clobber consume-once pending reads
  // under React StrictMode).
  const processedIntakeRef = useRef<string>('');

  // Reset state and check for pending URLs when the dialog opens or a new URL
  // is routed in while it's already open.
  useEffect(() => {
    if (!showNewDownloadDialog) {
      // Dialog closing — arm the next open to re-process.
      processedIntakeRef.current = '';
      return;
    }

    const intakeKey = String(urlIntakeNonce);
    if (processedIntakeRef.current === intakeKey) return;
    processedIntakeRef.current = intakeKey;

    // Check for pending clipboard/drop URLs
    const clipboardUrls = getPendingClipboardUrls();
    const dropUrls = getPendingDropUrls();
    const pendingUrls = clipboardUrls.length > 0 ? clipboardUrls : dropUrls;
    
    // Check for pending cookies from browser extension
    const cookies = getPendingCookies();
    setBrowserCookies(cookies);
    
    // Check for media metadata (HLS/DASH streaming)
    const meta = getPendingMediaMeta();
    setMediaMeta(meta);
    const defaultAudTrack =
      meta?.audio_tracks?.find((tr) => tr.is_default) ?? meta?.audio_tracks?.[0];
    setSelectedAudioTrackId(defaultAudTrack?.id || '');

    // Check for dropped .torrent file
    const droppedTorrent = getPendingTorrentFile();
    if (droppedTorrent) {
      setTorrentBase64(droppedTorrent.base64);
      setTorrentFilePath(null);
      setTorrentInfo(null);
      setSelectedTorrentFiles(new Set());
      setUrl('');
    } else {
      setTorrentBase64(null);
      setTorrentFilePath(null);
      setTorrentInfo(null);
      setSelectedTorrentFiles(new Set());
      if (pendingUrls.length > 0) {
        setUrl(pendingUrls[0]);
      } else {
        setUrl('');
      }
    }

    const preTitle =
      droppedTorrent?.name?.replace(/\.torrent$/i, '') ||
      meta?.filename ||
      (meta?.page_title
        ? `${meta.page_title.replace(/[\/\\:*?"<>|]/g, '_').trim()}.${
            meta.variants?.[meta.variant_index ?? 0]?.container || 'mp4'
          }`
        : '');
    setFilename(preTitle);
    setCustomFilename(preTitle);
    setFilenameEdited(false);
    setShowAdvancedPath(false);
    setFileSize(meta?.estimated_size ?? meta?.variants?.[meta?.variant_index ?? 0]?.estimated_size ?? null);
    const initVariantIdx = meta?.variant_index ?? 0;
    const initVariantIsAudio = Boolean(meta?.variants?.[initVariantIdx]?.audio_only);
    setAudioOnlyMode(initVariantIsAudio);
    const firstVideoIdx = meta?.variants?.findIndex((v) => !v.audio_only) ?? 0;
    lastVideoVariantIdxRef.current = initVariantIsAudio ? Math.max(0, firstVideoIdx) : initVariantIdx;
    setClipEnabled(false);
    setClipStartSec(null);
    setClipEndSec(null);
    setForceShowHours(false);
    setProbeError(null);
    setSubtitleTracks([]);
    setSelectedSubtitleIdx('none');
    setEmbedSubtitleMode(true);
    setSubtitlesLoaded(false);
    setIsLoadingSubtitles(false);
    subtitlesRequestedForRef.current = null;
    setZipInfo(null);
    setIsPeekingZip(false);
    setZipPeekError(null);
    setSelectedZipIndices(new Set());
    setZipSearchQuery('');
    setCategoryId(null);
    setRememberPathForCategory(false);
    setPathCustomized(false);
    pathCustomizedRef.current = false;
    // Force re-probe even if URL is the same as before
    setProbeTrigger(prev => prev + 1);
    
    // Set queue to selected queue if viewing a queue, otherwise use Main queue
    setQueueId(selectedQueueId ?? DEFAULT_QUEUE_ID);
    
    // Set default path
    initializeDefaultPath(pendingUrls[0] || '');
  }, [showNewDownloadDialog, selectedQueueId, urlIntakeNonce]);

  const appendDomainSubfolder = useCallback((basePath: string, rawUrl: string) => {
    if (!autoSubfolderByDomain || !basePath || !rawUrl) return basePath;
    try {
      const host = new URL(rawUrl).hostname.toLowerCase().replace(/^www\./, '');
      const safeHost = host.replace(/[\/\\:*?"<>|]/g, '_').trim();
      if (!safeHost) return basePath;
      const sep = basePath.includes('\\') ? '\\' : '/';
      const cleanBase = basePath.replace(/[\\/]+$/, '');
      const lastSeg = cleanBase.split(/[\\/]/).pop()?.toLowerCase();
      if (lastSeg === safeHost) return cleanBase;
      return `${cleanBase}${sep}${safeHost}`;
    } catch {
      return basePath;
    }
  }, [autoSubfolderByDomain]);

  const initializeDefaultPath = async (initialUrl = '') => {
    const basePath = await getDefaultBasePath();
    setDestination(appendDomainSubfolder(basePath, initialUrl));
  };

  // Update category and path when filename changes (auto-detect)
  const updateCategoryFromFilename = useCallback(async (newFilename: string) => {
    const detectedCategory = detectCategoryFromFilename(newFilename);
    if (detectedCategory) {
      setCategoryId(detectedCategory.id);
      // Only update path if user hasn't customized it
      if (!pathCustomizedRef.current) {
        const newPath = await getCategoryDownloadPath(detectedCategory.id);
        setDestination(appendDomainSubfolder(newPath, url));
      }
    }
  }, [appendDomainSubfolder, url]);

  // Handle manual category change
  const handleCategoryChange = async (newCategoryId: string) => {
    const id = newCategoryId === 'none' ? null : newCategoryId;
    setCategoryId(id);
    // Only update path if user hasn't customized it
    if (!pathCustomizedRef.current) {
      const newPath = await getCategoryDownloadPath(id);
      setDestination(appendDomainSubfolder(newPath, url));
    }
  };

  // Keep domain subfolder synced when URL or setting changes (unless manually customized)
  useEffect(() => {
    if (!showNewDownloadDialog || pathCustomizedRef.current || !autoSubfolderByDomain) return;
    let active = true;
    (async () => {
      const base = await getCategoryDownloadPath(categoryId);
      if (!active || pathCustomizedRef.current) return;
      setDestination(appendDomainSubfolder(base, url));
    })();
    return () => {
      active = false;
    };
  }, [url, categoryId, autoSubfolderByDomain, showNewDownloadDialog, appendDomainSubfolder]);

  const youtubePageUrl = useMemo(() => {
    if (isYoutubePageUrl(url)) return url.trim();
    if (mediaMeta?.page_url && isYoutubePageUrl(mediaMeta.page_url)) {
      return mediaMeta.page_url.trim();
    }
    return null;
  }, [url, mediaMeta?.page_url]);

  useEffect(() => {
    setZipInfo(null);
    setIsPeekingZip(false);
    setZipPeekError(null);
    setSelectedZipIndices(new Set());
    setZipSearchQuery('');
  }, [url]);

  // Reset and auto-load subtitles whenever the resolved YouTube page URL changes
  useEffect(() => {
    setSubtitleTracks([]);
    setSelectedSubtitleIdx('none');
    setSubtitlesLoaded(false);
    subtitlesRequestedForRef.current = null;
  }, [youtubePageUrl]);

  useEffect(() => {
    if (!showNewDownloadDialog || !youtubePageUrl || probeError || !isTauri()) return;
    if (subtitlesRequestedForRef.current === youtubePageUrl) return;
    subtitlesRequestedForRef.current = youtubePageUrl;
    let cancelled = false;
    setIsLoadingSubtitles(true);
    invoke<SubtitleTrackPayload[]>('list_video_subtitles', { url: youtubePageUrl })
      .then((tracks) => {
        if (cancelled) return;
        setSubtitleTracks(tracks || []);
        setSelectedSubtitleIdx('none');
        setSubtitlesLoaded(true);
      })
      .catch(() => {
        if (!cancelled) {
          setSubtitleTracks([]);
          setSubtitlesLoaded(true);
        }
      })
      .finally(() => {
        if (!cancelled) setIsLoadingSubtitles(false);
      });
    return () => {
      cancelled = true;
    };
  }, [showNewDownloadDialog, youtubePageUrl, probeError]);

  // Query free disk space on the destination volume
  useEffect(() => {
    if (!showNewDownloadDialog || !destination || destination.startsWith('~') || !isTauri()) {
      setFreeSpace(null);
      return;
    }
    let cancelled = false;
    const timer = setTimeout(() => {
      invoke<number>('get_free_disk_space', { path: destination })
        .then((bytes) => {
          if (!cancelled) setFreeSpace(typeof bytes === 'number' ? bytes : null);
        })
        .catch(() => {
          if (!cancelled) setFreeSpace(null);
        });
    }, 200);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [showNewDownloadDialog, destination]);

  // Handle manual path change (marks as customized)
  const handleDestinationChange = (newPath: string) => {
    pathCustomizedRef.current = true;
    setPathCustomized(true);
    setDestination(newPath);
  };

  // Handle custom filename change
  const handleFilenameChange = (newFilename: string) => {
    setCustomFilename(newFilename);
    setFilenameEdited(true);
  };

  // Get the effective filename to use (custom if edited, otherwise probed)
  const effectiveFilename = filenameEdited && customFilename ? customFilename : filename;

  // Standalone t() (not nested in another t()'s args) so i18next-parser sees it.
  const thisCategoryLabel = t('newDownload.thisCategory');

  const resolveDubbedUrl = useCallback(
    (track: AudioTrackOptionPayload | undefined, wantWebm: boolean): string | undefined => {
      if (!track) return undefined;
      return wantWebm ? track.webm_url || track.mp4_url : track.mp4_url || track.webm_url;
    },
    []
  );

  const handleSaveSubtitle = useCallback(async () => {
    const track =
      selectedSubtitleIdx !== 'none'
        ? subtitleTracks[parseInt(selectedSubtitleIdx, 10)]
        : undefined;
    if (!track || !destination || !isTauri()) return;
    setIsSavingSubtitle(true);
    try {
      const stem = (effectiveFilename || mediaMeta?.page_title || 'subtitles')
        .replace(/\.[^.]+$/, '')
        .trim();
      const savedPath = await invoke<string>('download_subtitle', {
        track_url: track.url,
        destination,
        filename: `${stem}.${track.language_code}`,
        format: subtitleFormat,
      });
      toast.success('Subtitle saved', { description: savedPath });
    } catch (err) {
      toast.error(err instanceof Error ? err.message : 'Failed to save subtitle');
    } finally {
      setIsSavingSubtitle(false);
    }
  }, [subtitleTracks, selectedSubtitleIdx, destination, effectiveFilename, mediaMeta?.page_title, subtitleFormat]);

  const handleAudioTrackSelect = useCallback(
    (trackId: string) => {
      setSelectedAudioTrackId(trackId);
      const track = mediaMeta?.audio_tracks?.find((tr) => tr.id === trackId);
      if (!track || !mediaMeta) return;
      const curVariant = mediaMeta.variants?.[mediaMeta.variant_index ?? 0];
      const wantWebm = curVariant?.container === 'webm';
      const chosenAudioUrl = resolveDubbedUrl(track, wantWebm);
      if (!chosenAudioUrl) return;

      if (audioOnlyMode) {
        setMediaMeta((prev) =>
          prev
            ? {
                ...prev,
                master_url: prev.protocol === 'direct' ? chosenAudioUrl : prev.master_url,
                audio_url: chosenAudioUrl,
                estimated_size: track.estimated_size ?? prev.estimated_size,
              }
            : prev
        );
        if (mediaMeta.protocol === 'direct' && !chosenAudioUrl.startsWith('barqbeam-sabr://')) {
          setUrl(chosenAudioUrl);
        }
        if (track.estimated_size) setFileSize(track.estimated_size);
      } else {
        setMediaMeta((prev) =>
          prev
            ? {
                ...prev,
                audio_url: chosenAudioUrl,
              }
            : prev
        );
      }
    },
    [audioOnlyMode, mediaMeta, resolveDubbedUrl]
  );

  const handleVariantSelect = (indexStr: string) => {
    const idx = parseInt(indexStr, 10);
    if (!mediaMeta?.variants || Number.isNaN(idx) || !mediaMeta.variants[idx]) return;
    const chosen = mediaMeta.variants[idx];
    const titleStem = (mediaMeta.page_title || filename || 'video')
      .replace(/\.(mp4|webm|mkv|m4a|ts|opus)$/i, '')
      .replace(/[\/\\:*?"<>|]/g, '_')
      .trim();
    const ext = chosen.container || (chosen.audio_only ? 'm4a' : 'mp4');
    const nextName = `${titleStem}.${ext}`;
    const dubbedTrack =
      mediaMeta.audio_tracks && mediaMeta.audio_tracks.length > 1
        ? mediaMeta.audio_tracks.find((tr) => tr.id === selectedAudioTrackId)
        : undefined;
    const wantWebm = chosen.container === 'webm';
    const overrideAudioUrl = dubbedTrack ? resolveDubbedUrl(dubbedTrack, wantWebm) : undefined;
    const effectiveMasterUrl = chosen.audio_only && overrideAudioUrl ? overrideAudioUrl : chosen.url;
    const effectiveCompanionUrl = chosen.audio_only
      ? undefined
      : overrideAudioUrl ?? chosen.audio_url;

    setMediaMeta({
      ...mediaMeta,
      variant_index: idx,
      master_url: mediaMeta.protocol === 'direct' ? effectiveMasterUrl : mediaMeta.master_url,
      audio_url: effectiveCompanionUrl,
      estimated_size: chosen.estimated_size,
      filename: nextName,
    });
    if (mediaMeta.protocol === 'direct' && !effectiveMasterUrl.startsWith('barqbeam-sabr://')) {
      setUrl(effectiveMasterUrl);
    }
    if (!filenameEdited) {
      setFilename(nextName);
      setCustomFilename(nextName);
      updateCategoryFromFilename(nextName);
    }
    setFileSize(chosen.estimated_size ?? null);
    if (chosen.audio_only) {
      setAudioOnlyMode(true);
    } else {
      lastVideoVariantIdxRef.current = idx;
      setAudioOnlyMode(false);
    }
  };

  const handleToggleAudioOnly = useCallback(
    (wantAudio: boolean) => {
      const variants = mediaMeta?.variants;
      const dubbedTrack =
        mediaMeta?.audio_tracks && mediaMeta.audio_tracks.length > 1
          ? mediaMeta.audio_tracks.find((tr) => tr.id === selectedAudioTrackId)
          : undefined;
      if (variants && variants.length > 0) {
        const audioCandidates = variants
          .map((v, i) => ({ v, i }))
          .filter(({ v }) => v.audio_only);
        const videoCandidates = variants
          .map((v, i) => ({ v, i }))
          .filter(({ v }) => !v.audio_only);

        if (wantAudio && audioCandidates.length > 0) {
          const curIdx = mediaMeta?.variant_index ?? 0;
          if (!variants[curIdx]?.audio_only) {
            lastVideoVariantIdxRef.current = curIdx;
          }
          const m4aPick = audioCandidates.find(({ v }) => v.container === 'm4a') ?? audioCandidates[0];
          const chosen = m4aPick.v;
          const overrideAudioUrl = dubbedTrack
            ? resolveDubbedUrl(dubbedTrack, chosen.container === 'webm')
            : undefined;
          const effectiveAudioMaster = overrideAudioUrl || chosen.url;
          const titleStem = (mediaMeta?.page_title || filename || 'audio')
            .replace(/\.(mp4|webm|mkv|m4a|ts|opus|m3u8|mpd)$/i, '')
            .replace(/[\/\\:*?"<>|]/g, '_')
            .trim();
          const ext = chosen.container || 'm4a';
          const nextName = `${titleStem}.${ext}`;
          setMediaMeta((prev) =>
            prev
              ? {
                  ...prev,
                  variant_index: m4aPick.i,
                  master_url: prev.protocol === 'direct' ? effectiveAudioMaster : prev.master_url,
                  audio_url: overrideAudioUrl ?? chosen.audio_url,
                  estimated_size: dubbedTrack?.estimated_size ?? chosen.estimated_size,
                  filename: nextName,
                }
              : prev
          );
          if (mediaMeta?.protocol === 'direct' && !effectiveAudioMaster.startsWith('barqbeam-sabr://')) {
            setUrl(effectiveAudioMaster);
          }
          if (!filenameEdited) {
            setFilename(nextName);
            setCustomFilename(nextName);
            updateCategoryFromFilename(nextName);
          }
          setFileSize(dubbedTrack?.estimated_size ?? chosen.estimated_size ?? null);
          setAudioOnlyMode(true);
          return;
        }

        if (!wantAudio && videoCandidates.length > 0) {
          const savedIdx = lastVideoVariantIdxRef.current;
          const fallbackIdx =
            !variants[savedIdx]?.audio_only && variants[savedIdx]
              ? savedIdx
              : videoCandidates[0].i;
          const chosen = variants[fallbackIdx];
          const overrideAudioUrl = dubbedTrack
            ? resolveDubbedUrl(dubbedTrack, chosen.container === 'webm')
            : undefined;
          const titleStem = (mediaMeta?.page_title || filename || 'video')
            .replace(/\.(mp4|webm|mkv|m4a|ts|opus|m3u8|mpd)$/i, '')
            .replace(/[\/\\:*?"<>|]/g, '_')
            .trim();
          const ext = chosen.container || 'mp4';
          const nextName = `${titleStem}.${ext}`;
          setMediaMeta((prev) =>
            prev
              ? {
                  ...prev,
                  variant_index: fallbackIdx,
                  master_url: prev.protocol === 'direct' ? chosen.url : prev.master_url,
                  audio_url: overrideAudioUrl ?? chosen.audio_url,
                  estimated_size: chosen.estimated_size,
                  filename: nextName,
                }
              : prev
          );
          if (mediaMeta?.protocol === 'direct' && !chosen.url.startsWith('barqbeam-sabr://')) {
            setUrl(chosen.url);
          }
          if (!filenameEdited) {
            setFilename(nextName);
            setCustomFilename(nextName);
            updateCategoryFromFilename(nextName);
          }
          setFileSize(chosen.estimated_size ?? null);
          setAudioOnlyMode(false);
          return;
        }
      }

      // Single muxed/playlist stream without separate audio variant
      setAudioOnlyMode(wantAudio);
      if (!filenameEdited && filename) {
        const stem = filename.replace(/\.(mp4|webm|mkv|m4a|ts|opus|m3u8|mpd)$/i, '').trim();
        const chosenContainer =
          mediaMeta?.variants?.[mediaMeta?.variant_index ?? 0]?.container || 'mp4';
        const nextExt = wantAudio ? (chosenContainer === 'webm' ? 'webm' : 'm4a') : chosenContainer;
        const nextName = `${stem}.${nextExt}`;
        setFilename(nextName);
        setCustomFilename(nextName);
        updateCategoryFromFilename(nextName);
      }
    },
    [mediaMeta, filename, filenameEdited, updateCategoryFromFilename, selectedAudioTrackId, resolveDubbedUrl]
  );

  // Probe URL or .torrent file when source changes (debounced for typed URLs)
  useEffect(() => {
    if (!showNewDownloadDialog) {
      return;
    }

    const hasLocalTorrent = Boolean(torrentFilePath || torrentBase64);
    if (!url && !hasLocalTorrent) {
      setFilename('');
      setFileSize(null);
      setProbeError(null);
      setRequiresAuth(false);
      setTorrentInfo(null);
      setSelectedTorrentFiles(new Set());
      return;
    }

    if (hasLocalTorrent || isTorrentInput(url)) {
      let cancelled = false;
      const delay = hasLocalTorrent ? 0 : 400;
      const timer = setTimeout(async () => {
        try {
          if (cancelled) return;
          setIsProbing(true);
          setProbeError(null);
          setRequiresAuth(false);

          const info = await invoke<TorrentProbeInfo>('probe_torrent', {
            url: hasLocalTorrent ? null : url.trim(),
            torrent_base64: torrentBase64,
            file_path: torrentFilePath,
          });
          if (cancelled) return;
          setTorrentInfo(info);
          setSelectedTorrentFiles(new Set(info.files.map((f) => f.index)));
          setFilename(info.name);
          if (!filenameEdited) {
            setCustomFilename(info.name);
          }
          setFileSize(info.total_size > 0 ? info.total_size : null);
          updateCategoryFromFilename(info.name);
        } catch (err) {
          if (cancelled) return;
          setTorrentInfo(null);
          setSelectedTorrentFiles(new Set());
          setProbeError(err instanceof Error ? err.message : String(err));
        } finally {
          if (!cancelled) setIsProbing(false);
        }
      }, delay);

      return () => {
        cancelled = true;
        clearTimeout(timer);
      };
    }

    setTorrentInfo(null);
    setSelectedTorrentFiles(new Set());

    // If extension already supplied resolved media variants or metadata, apply cleanly without raw CDN re-probe
    if (mediaMeta && (mediaMeta.variants?.length || mediaMeta.audio_url || mediaMeta.protocol === 'hls' || mediaMeta.protocol === 'dash')) {
      const chosen = mediaMeta.variants?.[mediaMeta.variant_index ?? 0];
      const ext = chosen?.container || 'mp4';
      const bestName =
        mediaMeta.filename ||
        (mediaMeta.page_title
          ? `${mediaMeta.page_title.replace(/[\/\\:*?"<>|]/g, '_').trim()}.${ext}`
          : filename || 'video.mp4');
      if (!filenameEdited) {
        setFilename(bestName);
        setCustomFilename(bestName);
      }
      if (chosen?.estimated_size || mediaMeta.estimated_size) {
        setFileSize(chosen?.estimated_size ?? mediaMeta.estimated_size ?? null);
      }
      if (bestName) {
        updateCategoryFromFilename(bestName);
      }
      return;
    }

    let cancelled = false;

    const timer = setTimeout(async () => {
      try {
        if (cancelled) return;
        setIsProbing(true);
        setProbeError(null);
        setRequiresAuth(false);

        if (isYoutubePageUrl(url) || isVimeoPageUrl(url) || isSoundcloudPageUrl(url)) {
          const resolved = await invoke<{
            page_title?: string;
            master_url: string;
            protocol: string;
            variants: MediaVariantPayload[];
            audio_tracks?: AudioTrackOptionPayload[];
            duration?: number;
            filename?: string;
            headers?: Record<string, string>;
          }>('resolve_media_url', {
            url,
            cookies: browserCookies || null,
            visitor_data: null,
          });
          if (cancelled) return;
          const v0 = resolved.variants?.[0];
          const ext = v0?.container || (isSoundcloudPageUrl(url) ? 'mp3' : 'mp4');
          const resolvedName =
            resolved.filename ||
            (resolved.page_title ? `${resolved.page_title.replace(/[\/\\:*?"<>|]/g, '_').trim()}.${ext}` : `media.${ext}`);
          setMediaMeta({
            protocol: resolved.protocol || 'direct',
            master_url: v0?.url || resolved.master_url,
            audio_url: v0?.audio_url,
            page_title: resolved.page_title,
            variant_index: 0,
            referrer: url,
            page_url: url,
            headers: resolved.headers,
            estimated_size: v0?.estimated_size,
            duration: resolved.duration,
            filename: resolvedName,
            variants: resolved.variants,
            audio_tracks: resolved.audio_tracks,
          });
          const defTr =
            resolved.audio_tracks?.find((tr) => tr.is_default) ?? resolved.audio_tracks?.[0];
          setSelectedAudioTrackId(defTr?.id || '');
          const v0IsAudio = Boolean(v0?.audio_only);
          setAudioOnlyMode(v0IsAudio);
          const firstVid = resolved.variants?.findIndex((v) => !v.audio_only) ?? 0;
          lastVideoVariantIdxRef.current = v0IsAudio ? Math.max(0, firstVid) : 0;
          setFilename(resolvedName);
          if (!filenameEdited) {
            setCustomFilename(resolvedName);
          }
          setFileSize(v0?.estimated_size ?? null);
          updateCategoryFromFilename(resolvedName);
          return;
        }

        if (isHosterPageUrl(url)) {
          const hoster = await invoke<ResolvedHosterPayload | null>('resolve_hoster_url', { url });
          if (cancelled) return;
          if (hoster?.direct_url) {
            const results = await invoke<LinkInfo[]>('probe_links', { urls: [hoster.direct_url] }).catch(() => [] as LinkInfo[]);
            if (cancelled) return;
            const info = results[0];
            const hosterName = hoster.filename || info?.filename || 'download';
            setFilename(hosterName);
            if (!filenameEdited) {
              setCustomFilename(hosterName);
            }
            setFileSize(info?.size ?? null);
            setProbeError(null);
            setRequiresAuth(false);
            updateCategoryFromFilename(hosterName);
            return;
          }
        }

        const results = await invoke<LinkInfo[]>('probe_links', { urls: [url] });
        if (cancelled) return;
        const info = results[0];

        if (info?.error) {
          setProbeError(info.error);
          setFilename('');
          setFileSize(null);
          setRequiresAuth(false);
        } else if (info) {
          let probedName = info.filename;
          const lower = probedName.toLowerCase();
          if (lower.endsWith('.m3u8') || lower.endsWith('.mpd') ||
              lower === 'master' || lower === 'index' || lower === 'playlist') {
            if (mediaMeta?.page_title) {
              const sanitized = mediaMeta.page_title.replace(/[\/\\:*?"<>|]/g, '_').trim();
              probedName = sanitized.length > 0 && sanitized.length <= 200 ? sanitized + '.mp4' : 'video.mp4';
            } else {
              probedName = 'video.mp4';
            }
          }
          setFilename(probedName);
          if (!filenameEdited) {
            setCustomFilename(probedName);
          }
          setFileSize(info.size ?? null);
          setProbeError(null);
          setRequiresAuth(info.requires_auth ?? false);
          updateCategoryFromFilename(probedName);
        } else {
          setProbeError(null);
        }
      } catch (err) {
        if (cancelled) return;
        setProbeError(err instanceof Error ? err.message : t('newDownload.probeFailed'));
      } finally {
        if (cancelled) return;
        setIsProbing(false);
      }
    }, 500);

    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [url, torrentFilePath, torrentBase64, probeTrigger, updateCategoryFromFilename, showNewDownloadDialog, mediaMeta, browserCookies, filenameEdited, t]);

  const [isProbingPlaylist, setIsProbingPlaylist] = useState(false);

  const handleLoadAsPlaylist = useCallback(async () => {
    if (!url || !isTauri()) return;
    setIsProbingPlaylist(true);
    try {
      const pl = await invoke<PlaylistInfoPayload>('probe_playlist', {
        url,
        cookies: browserCookies || null,
        headers: mediaMeta?.headers || null,
      });
      if (pl && pl.items && pl.items.length > 0) {
        setPendingPlaylist(pl);
        setShowNewDownloadDialog(false);
        useUIStore.setState((s) => ({
          urlIntakeNonce: s.urlIntakeNonce + 1,
          showPlaylistDialog: true,
        }));
      } else {
        toast.info(t('playlist.noPlaylistFound'));
      }
    } catch {
      toast.info(t('playlist.noPlaylistFound'));
    } finally {
      setIsProbingPlaylist(false);
    }
  }, [url, browserCookies, mediaMeta, setShowNewDownloadDialog, t]);

  const handlePasteFromClipboard = useCallback(async () => {
    try {
      const text = (await readClipboardText()).trim();
      const lower = text.toLowerCase();
      if (lower.startsWith('http://') || lower.startsWith('https://') || lower.startsWith('magnet:?')) {
        setTorrentFilePath(null);
        setTorrentBase64(null);
        setUrl(text);
      } else {
        toast.info(t('toasts.noUrlsInClipboard'));
      }
    } catch (err) {
      console.error('Failed to read clipboard:', err);
      toast.error(t('toasts.clipboardReadFailed'));
    }
  }, [t]);

  const handleOpenTorrentFile = useCallback(async () => {
    if (!isTauri()) {
      toast.error(t('toasts.browseDesktopOnly'));
      return;
    }
    try {
      const selected = await openDialog({
        directory: false,
        multiple: false,
        filters: [{ name: 'Torrent', extensions: ['torrent'] }],
      });
      if (selected && typeof selected === 'string') {
        setUrl('');
        setMediaMeta(undefined);
        setTorrentBase64(null);
        setTorrentFilePath(selected);
        setFilenameEdited(false);
        setProbeError(null);
      }
    } catch (err) {
      console.error('Failed to open .torrent file:', err);
    }
  }, [t]);

  const handleBrowseDestination = useCallback(async () => {
    // Check if we're in Tauri context
    if (!isTauri()) {
      toast.error(t('toasts.browseDesktopOnly'));
      return;
    }

    try {
      const selected = await openDialog({
        directory: true,
        multiple: false,
        defaultPath: destination.startsWith('~')
          ? undefined // Let Tauri use default
          : destination,
      });

      if (selected) {
        pathCustomizedRef.current = true;
        setPathCustomized(true);
        setDestination(selected as string);
      }
    } catch (err) {
      console.error('Failed to open directory picker:', err);
      toast.error(t('toasts.dirPickerFailed'));
    }
  }, [destination, t]);

  const isTorrentMode = Boolean(torrentFilePath || torrentBase64 || isTorrentInput(url));

  const showMediaControls =
    !isTorrentMode &&
    Boolean(filename && !probeError) &&
    (Boolean(mediaMeta) ||
      /\.(mp4|webm|mkv|m4a|mov|m3u8|mpd|ts)$/i.test(effectiveFilename || url));

  const handleToggleClip = useCallback(
    (checked: boolean) => {
      setClipEnabled(checked);
      if (checked) {
        if (clipStartSec === null) setClipStartSec(0);
        if (clipEndSec === null && mediaMeta?.duration && mediaMeta.duration > 0) {
          setClipEndSec(Math.floor(mediaMeta.duration));
        }
      }
    },
    [clipStartSec, clipEndSec, mediaMeta?.duration]
  );

  const clipShowHours =
    forceShowHours ||
    (mediaMeta?.duration ?? 0) >= 3600 ||
    (clipStartSec ?? 0) >= 3600 ||
    (clipEndSec ?? 0) >= 3600;

  const clipState = useMemo(() => {
    if (!clipEnabled) {
      return {
        active: false,
        valid: true,
        startSec: null as number | null,
        endSec: null as number | null,
        error: null as string | null,
        durationSec: null as number | null,
        estBytes: null as number | null,
      };
    }

    const s = Math.max(0, clipStartSec ?? 0);
    const parsedEnd = clipEndSec;
    if (s <= 0 && parsedEnd === null) {
      return {
        active: true,
        valid: false,
        startSec: 0,
        endSec: null,
        error: t('newDownload.clipInvalidRange'),
        durationSec: null,
        estBytes: null,
      };
    }

    const totalDur = mediaMeta?.duration;
    if (totalDur && totalDur > 0 && s >= totalDur) {
      return {
        active: true,
        valid: false,
        startSec: s,
        endSec: parsedEnd,
        error: t('newDownload.clipInvalidRange'),
        durationSec: null,
        estBytes: null,
      };
    }

    if (parsedEnd !== null && parsedEnd <= s + 0.05) {
      return {
        active: true,
        valid: false,
        startSec: s,
        endSec: parsedEnd,
        error: t('newDownload.clipInvalidRange'),
        durationSec: null,
        estBytes: null,
      };
    }

    const clampedEnd =
      parsedEnd !== null && totalDur && totalDur > 0 ? Math.min(parsedEnd, totalDur) : parsedEnd;
    const clipDur =
      clampedEnd !== null
        ? Math.max(0, clampedEnd - s)
        : totalDur && totalDur > s
          ? totalDur - s
          : null;
    const estBytes =
      clipDur !== null && totalDur && totalDur > 0 && fileSize && fileSize > 0
        ? Math.max(1024, Math.round((fileSize * clipDur) / totalDur))
        : null;

    return {
      active: true,
      valid: true,
      startSec: s,
      endSec: parsedEnd,
      error: null,
      durationSec: clipDur,
      estBytes,
    };
  }, [clipEnabled, clipStartSec, clipEndSec, mediaMeta?.duration, fileSize, t]);

  const selectedTorrentSize = useMemo(() => {
    if (!torrentInfo || torrentInfo.files.length === 0) return null;
    const sum = torrentInfo.files
      .filter((f) => selectedTorrentFiles.has(f.index))
      .reduce((acc, f) => acc + f.size, 0);
    return sum > 0 ? sum : null;
  }, [torrentInfo, selectedTorrentFiles]);

  const showZipPeekOption =
    !isTorrentMode &&
    !mediaMeta &&
    Boolean(filename && !probeError) &&
    /\.zip(\?|#|$)/i.test((effectiveFilename || url).trim());

  const zipSelectedEntries = useMemo(
    () => (zipInfo ? zipInfo.entries.filter((e) => e.supported && selectedZipIndices.has(e.index)) : []),
    [zipInfo, selectedZipIndices]
  );

  const isZipPeekActive = Boolean(zipInfo && zipInfo.entries.length > 0 && !isTorrentMode);

  const selectedZipSize = useMemo(() => {
    if (!isZipPeekActive) return null;
    const sum = zipSelectedEntries.reduce((acc, e) => acc + e.uncompressed_size, 0);
    return sum > 0 ? sum : null;
  }, [isZipPeekActive, zipSelectedEntries]);

  const filteredZipEntries = useMemo(() => {
    if (!zipInfo) return [];
    const q = zipSearchQuery.trim().toLowerCase();
    if (!q) return zipInfo.entries;
    return zipInfo.entries.filter((e) => e.path.toLowerCase().includes(q));
  }, [zipInfo, zipSearchQuery]);

  const handlePeekZip = useCallback(async () => {
    if (!url.trim() || !isTauri()) return;
    setIsPeekingZip(true);
    setZipPeekError(null);
    try {
      const info = await invoke<RemoteZipProbeInfo>('probe_remote_zip', {
        url: url.trim(),
        cookies: browserCookies || null,
        headers: mediaMeta?.headers || null,
      });
      setZipInfo(info);
      setSelectedZipIndices(new Set(info.entries.filter((e) => e.supported).map((e) => e.index)));
      setZipSearchQuery('');
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setZipPeekError(msg);
      toast.error(msg);
    } finally {
      setIsPeekingZip(false);
    }
  }, [url, browserCookies, mediaMeta?.headers]);

  const displayFileSize =
    torrentInfo && torrentInfo.files.length > 0
      ? selectedTorrentSize
      : isZipPeekActive
        ? selectedZipSize
        : clipState.active && clipState.valid && clipState.estBytes !== null
          ? clipState.estBytes
          : fileSize;

  const hasSource = Boolean(url.trim() || torrentFilePath || torrentBase64);

  const handleAddDownload = useCallback(async (startLater: boolean = false) => {
    if (!hasSource || !destination) {
      toast.error(t('toasts.enterUrlAndDest'));
      return;
    }

    if (isTorrentMode && torrentInfo && torrentInfo.files.length > 0 && selectedTorrentFiles.size === 0) {
      toast.error(t('newDownload.selectAtLeastOneFile'));
      return;
    }

    if (isZipPeekActive && zipSelectedEntries.length === 0) {
      toast.error(t('newDownload.zipPeekSelectAtLeastOne'));
      return;
    }

    if (clipEnabled && !clipState.valid) {
      toast.error(clipState.error || t('newDownload.clipInvalidRange'));
      return;
    }

    const filenameToUse = filenameEdited && customFilename ? customFilename : filename;
    const clipStartArg =
      clipState.active && clipState.valid ? clipState.startSec : null;
    const clipEndArg =
      clipState.active && clipState.valid ? clipState.endSec : null;
    const previewFilename =
      clipState.active && clipState.valid && filenameToUse && (clipStartArg !== null && (clipStartArg > 0 || clipEndArg !== null))
        ? applyClipSuffixPreview(filenameToUse, clipStartArg, clipEndArg)
        : filenameToUse;
    const isStandaloneImmediate = Boolean(onStandaloneStarted && !startLater);

    if (isStandaloneImmediate) {
      setIsAdding(true);
    }

    const tempId = crypto.randomUUID();
    if (!isStandaloneImmediate) {
      const optimisticDownload: DownloadType = {
        id: tempId,
        url: url.trim() || (torrentInfo?.info_hash ? `torrent://${torrentInfo.info_hash}` : 'torrent://local'),
        final_url: null,
        filename: previewFilename || url.split('/').pop() || 'downloading...',
        destination,
        size: displayFileSize,
        downloaded: 0,
        status: startLater ? 'queued' : 'pending',
        segments: [],
        queue_id: queueId,
        category_id: categoryId,
        color: null,
        error: null,
        speed_limit: null,
        created_at: new Date().toISOString(),
        completed_at: null,
      };
      addDownload(optimisticDownload);
      setShowNewDownloadDialog(false);

      if (startLater) {
        toast.success(t('toasts.downloadAddedToQueue'));
      } else {
        toast.success(t('toasts.downloadStarting'));
      }
    }

    if (rememberPathForCategory && categoryId) {
      updateCategory(categoryId, { customPath: destination });
    }

    if (!isStandaloneImmediate) {
      setFilter('all');
      if (selectedQueueId !== null && selectedQueueId !== queueId) {
        setSelectedQueue(queueId);
      }
      if (categoryId && selectedCategoryId !== null && selectedCategoryId !== categoryId) {
        setSelectedCategory(categoryId);
      }
    }

    if (isTauri()) {
      useUIStore.getState().beginIntakeSubmit();
      try {
        let createdDownload: DownloadType;
        const suppressPopup = Boolean(onStandaloneStarted);

        const selectedSubTrack =
          selectedSubtitleIdx !== 'none'
            ? subtitleTracks[parseInt(selectedSubtitleIdx, 10)]
            : undefined;
        const activeContainer =
          mediaMeta?.variants?.[mediaMeta?.variant_index ?? 0]?.container || 'mp4';
        const embedSubtitleActive = Boolean(
          selectedSubTrack &&
            embedSubtitleMode &&
            !audioOnlyMode &&
            activeContainer !== 'webm' &&
            !isTorrentMode
        );

        const routeToMediaPipeline = Boolean(
          (mediaMeta &&
            (mediaMeta.protocol === 'hls' ||
              mediaMeta.protocol === 'dash' ||
              mediaMeta.master_url.startsWith('barqbeam-sabr://') ||
              (mediaMeta.protocol === 'direct' && Boolean(mediaMeta.audio_url)))) ||
            clipState.active ||
            audioOnlyMode ||
            embedSubtitleActive
        );

        if (isTorrentMode) {
          const allSelected =
            Boolean(torrentInfo && torrentInfo.files.length > 0 && selectedTorrentFiles.size === torrentInfo.files.length);
          const onlyFiles =
            torrentInfo && torrentInfo.files.length > 0 && !allSelected
              ? Array.from(selectedTorrentFiles)
              : null;

          createdDownload = await invoke<DownloadType>('start_torrent_download', {
            url: isTorrentInput(url) ? url.trim() : null,
            torrent_base64: torrentBase64,
            file_path: torrentFilePath,
            destination,
            queue_id: queueId,
            category_id: categoryId || null,
            filename: filenameToUse || null,
            total_size: displayFileSize ?? null,
            only_files: onlyFiles,
            start_later: startLater,
            suppress_progress_popup: suppressPopup,
          });
        } else if (routeToMediaPipeline) {
          const masterTarget =
            mediaMeta?.master_url ||
            url.trim();
          const detectedProto =
            mediaMeta?.protocol ||
            (/\.m3u8(\?|#|$)/i.test(masterTarget)
              ? 'hls'
              : /\.mpd(\?|#|$)/i.test(masterTarget)
                ? 'dash'
                : 'direct');
          createdDownload = await invoke<DownloadType>('start_media_download', {
            master_url: masterTarget,
            protocol: detectedProto,
            audio_url: mediaMeta?.audio_url ?? null,
            variant_index: mediaMeta?.variant_index ?? null,
            filename: filenameToUse || null,
            page_title: mediaMeta?.page_title || null,
            cookies: browserCookies || null,
            referrer:
              mediaMeta?.referrer ||
              (url !== masterTarget ? url : null),
            headers: mediaMeta?.headers ?? null,
            destination: destination || null,
            clip_start_sec: clipStartArg,
            clip_end_sec: clipEndArg,
            audio_only: audioOnlyMode,
            subtitle_url: embedSubtitleActive ? selectedSubTrack?.url ?? null : null,
            subtitle_lang: embedSubtitleActive ? selectedSubTrack?.language_code ?? null : null,
            start_later: startLater,
            suppress_progress_popup: suppressPopup,
          });
        } else if (isZipPeekActive && zipInfo) {
          createdDownload = await invoke<DownloadType>('start_zip_peek_download', {
            url: zipInfo.url || url.trim(),
            entries: zipSelectedEntries,
            destination,
            queue_id: queueId,
            category_id: categoryId || null,
            filename: filenameToUse || null,
            cookies: browserCookies || null,
            headers: mediaMeta?.headers || null,
            start_later: startLater,
            suppress_progress_popup: suppressPopup,
          });
        } else {
          const probedInfo = (filenameToUse || fileSize) ? {
            filename: filenameToUse || undefined,
            size: fileSize ?? undefined,
            final_url: undefined,
          } : undefined;

          const targetUrl =
            mediaMeta?.protocol === 'direct' &&
            mediaMeta.master_url &&
            !mediaMeta.master_url.startsWith('barqbeam-sabr://')
              ? mediaMeta.master_url
              : url;

          createdDownload = await invoke<DownloadType>('add_download', {
            url: targetUrl,
            destination,
            queue_id: queueId,
            category_id: categoryId || undefined,
            probed_info: probedInfo,
            start_later: startLater,
            cookies: browserCookies || undefined,
            headers: mediaMeta?.headers || undefined,
            page_url: mediaMeta?.page_url || undefined,
            suppress_progress_popup: suppressPopup,
          });
        }

        if (!isStandaloneImmediate) {
          removeDownload(tempId);
        } else if (onStandaloneStarted) {
          setShowNewDownloadDialog(false);
          onStandaloneStarted(createdDownload);
        }
      } catch (err) {
        console.error('Backend add_download failed:', err);
        if (!isStandaloneImmediate) {
          removeDownload(tempId);
        }
        const errorMsg = err instanceof Error ? err.message : String(err);
        toast.error(t('toasts.addDownloadFailed'), { description: errorMsg });
      } finally {
        if (isStandaloneImmediate) {
          setIsAdding(false);
        }
        useUIStore.getState().endIntakeSubmit();
      }
    }
  }, [hasSource, isTorrentMode, torrentInfo, selectedTorrentFiles, torrentBase64, torrentFilePath, isZipPeekActive, zipInfo, zipSelectedEntries, displayFileSize, url, destination, queueId, categoryId, filename, customFilename, filenameEdited, fileSize, browserCookies, mediaMeta, clipEnabled, clipState, audioOnlyMode, subtitleTracks, selectedSubtitleIdx, embedSubtitleMode, addDownload, removeDownload, setShowNewDownloadDialog, rememberPathForCategory, updateCategory, selectedCategoryId, setSelectedCategory, setFilter, setSelectedQueue, selectedQueueId, onStandaloneStarted, t]);

  const formatFileSize = (bytes: number) => {
    if (bytes >= 1024 * 1024 * 1024) {
      return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
    }
    if (bytes >= 1024 * 1024) {
      return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
    }
    if (bytes >= 1024) {
      return `${(bytes / 1024).toFixed(2)} KB`;
    }
    return `${bytes} B`;
  };

  const splitFilename = (name: string) => {
    const clean = name.trim();
    const dot = clean.lastIndexOf('.');
    if (dot > 0 && clean.length - dot <= 7) {
      return {
        stem: clean.slice(0, dot).trim(),
        ext: clean.slice(dot + 1).toUpperCase(),
      };
    }
    return { stem: clean, ext: '' };
  };

  const activeCategory = categoryId ? categories.get(categoryId) : undefined;
  const catIconCfg = getCategoryIcon(activeCategory?.id ?? '', activeCategory?.name ?? '');
  const CatIcon = catIconCfg.icon;
  const nameParts = splitFilename(effectiveFilename);
  const protocolLabel = isTorrentMode
    ? 'TORRENT'
    : mediaMeta?.protocol
      ? mediaMeta.protocol.toUpperCase()
      : filename && !probeError
        ? 'DIRECT'
        : null;

  return (
    <Dialog open={showNewDownloadDialog} onOpenChange={setShowNewDownloadDialog}>
      <DialogContent className="sm:max-w-[740px] max-h-[90vh] overflow-hidden flex flex-col gap-0 p-0 bg-background">
        {/* Compact Draggable Top Bar */}
        <DialogHeader
          data-tauri-drag-region={isStandalone ? '' : undefined}
          className="shrink-0 flex-row items-center justify-between gap-3 space-y-0 px-5 pt-3.5 pb-2.5"
        >
          <div
            data-tauri-drag-region={isStandalone ? '' : undefined}
            className="flex items-center gap-2.5 min-w-0"
          >
            <div
              data-tauri-drag-region={isStandalone ? '' : undefined}
              className="flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-primary text-primary-foreground shadow-sm"
            >
              <Download className="h-4 w-4 pointer-events-none" />
            </div>
            <div
              data-tauri-drag-region={isStandalone ? '' : undefined}
              className="flex items-center gap-2 min-w-0"
            >
              <DialogTitle
                data-tauri-drag-region={isStandalone ? '' : undefined}
                className="text-sm font-semibold tracking-tight truncate"
              >
                {t('menu.newDownload')}
              </DialogTitle>
              <span
                data-tauri-drag-region={isStandalone ? '' : undefined}
                className={`hidden sm:inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[10px] font-medium ${
                  isProbing
                    ? 'bg-primary/10 text-primary'
                    : probeError
                      ? 'bg-destructive/15 text-destructive'
                      : requiresAuth
                        ? 'bg-amber-500/15 text-amber-500'
                        : filename
                          ? 'bg-emerald-500/15 text-emerald-500'
                          : 'bg-muted text-muted-foreground'
                }`}
              >
                <span
                  className={`h-1.5 w-1.5 rounded-full ${
                    isProbing
                      ? 'bg-primary animate-pulse'
                      : probeError
                        ? 'bg-destructive'
                        : requiresAuth
                          ? 'bg-amber-500'
                          : filename
                            ? 'bg-emerald-500'
                            : 'bg-muted-foreground/60'
                  }`}
                />
                {isProbing
                  ? 'Analyzing'
                  : probeError
                    ? 'Error'
                    : requiresAuth
                      ? 'Auth'
                      : filename
                        ? 'Ready'
                        : 'BarqBeam'}
              </span>
            </div>
            <DialogDescription className="sr-only">
              {t('newDownload.desc')}
            </DialogDescription>
          </div>
          {isStandalone && isTauri() && (
            <div className="flex items-center gap-1 shrink-0">
              <button
                type="button"
                onClick={() => getCurrentWindow().minimize().catch(() => {})}
                className="h-7 w-7 rounded-full inline-flex items-center justify-center text-muted-foreground hover:text-foreground hover:bg-muted transition-colors"
                title="Minimize"
                aria-label="Minimize"
              >
                <Minus className="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                onClick={() => setShowNewDownloadDialog(false)}
                className="h-7 w-7 rounded-full inline-flex items-center justify-center text-muted-foreground hover:text-white hover:bg-destructive transition-colors"
                title="Close"
                aria-label="Close"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          )}
        </DialogHeader>

        {/* Main Body */}
        <div className="flex-1 min-h-0 overflow-y-auto px-5 pb-4 space-y-3.5">
          {/* Integrated Hero URL Composer Pill */}
          <div className="space-y-1.5">
            <div className="flex items-center gap-1.5 rounded-2xl border border-border/90 bg-card px-2 py-1.5 shadow-sm focus-within:border-primary/60 focus-within:ring-2 focus-within:ring-primary/20 transition-all">
              <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-xl bg-muted/60 text-muted-foreground">
                <Link className="h-3.5 w-3.5" />
              </div>
              <Input
                id="url"
                value={url}
                onChange={(e) => {
                  const next = e.target.value;
                  if (next) {
                    setTorrentFilePath(null);
                    setTorrentBase64(null);
                  }
                  setUrl(next);
                }}
                placeholder={
                  torrentFilePath
                    ? torrentFilePath.split(/[\\/]/).pop() || t('newDownload.urlPlaceholder')
                    : torrentBase64
                      ? `${filename || 'file'}.torrent`
                      : t('newDownload.urlPlaceholder')
                }
                className="h-8 flex-1 min-w-0 border-0 bg-transparent px-1 text-sm shadow-none focus-visible:ring-0 focus-visible:ring-offset-0"
              />
              <div className="flex items-center shrink-0 pr-1">
                {isProbing && <Loader2 className="h-4 w-4 animate-spin text-primary" />}
                {!isProbing && filename && !probeError && !requiresAuth && (
                  <CheckCircle2 className="h-4 w-4 text-emerald-500" />
                )}
                {!isProbing && requiresAuth && !probeError && (
                  <ShieldAlert className="h-4 w-4 text-amber-500" />
                )}
                {!isProbing && probeError && (
                  <XCircle className="h-4 w-4 text-destructive" />
                )}
              </div>
              <div className="h-5 w-px bg-border/80 shrink-0" />
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="h-7 px-2.5 rounded-xl text-xs gap-1.5 shrink-0"
                onClick={handlePasteFromClipboard}
                title={t('newDownload.pasteClipboard')}
              >
                <Clipboard className="h-3.5 w-3.5" />
                <span className="hidden sm:inline">Paste</span>
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="h-7 px-2.5 rounded-xl text-xs gap-1.5 shrink-0"
                onClick={handleOpenTorrentFile}
                title={t('newDownload.openTorrent')}
              >
                <FileIcon className="h-3.5 w-3.5" />
                <span className="hidden sm:inline">.torrent</span>
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="h-7 px-2.5 rounded-xl text-xs gap-1.5 shrink-0"
                disabled={!url || isProbingPlaylist || isTorrentMode}
                onClick={handleLoadAsPlaylist}
                title={t('newDownload.loadAsPlaylist')}
              >
                {isProbingPlaylist ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <ListVideo className="h-3.5 w-3.5" />
                )}
                <span className="hidden sm:inline">Playlist</span>
              </Button>
            </div>
            {probeError && (
              <p className="text-xs text-destructive px-2">{probeError}</p>
            )}
          </div>

          {/* Auth Required Banner */}
          <AnimatePresence>
            {requiresAuth && !probeError && (
              <motion.div
                initial={{ opacity: 0, height: 0 }}
                animate={{ opacity: 1, height: 'auto' }}
                exit={{ opacity: 0, height: 0 }}
                className="rounded-2xl border border-amber-500/30 bg-amber-500/10 px-3.5 py-2.5"
              >
                <div className="flex items-center gap-3">
                  <ShieldAlert className="h-4 w-4 text-amber-500 shrink-0" />
                  <div className="flex-1 min-w-0">
                    <p className="text-xs font-medium text-amber-600 dark:text-amber-400">
                      {t('newDownload.authRequired')}
                    </p>
                    <p className="text-[11px] text-muted-foreground truncate">
                      {t('newDownload.authHint')}
                    </p>
                  </div>
                  <Button
                    variant="outline"
                    size="sm"
                    className="h-7 rounded-full shrink-0 border-amber-500/30 text-amber-600 hover:bg-amber-500/10 dark:text-amber-400 text-xs"
                    onClick={() => useUIStore.getState().setShowSettingsDialog(true)}
                  >
                    <KeyRound className="h-3 w-3 mr-1" />
                    {t('newDownload.savedLogins')}
                  </Button>
                </div>
              </motion.div>
            )}
          </AnimatePresence>

          {/* 2-Column Split Workbench */}
          <div className="grid grid-cols-1 sm:grid-cols-[1.22fr_0.92fr] gap-3.5 items-stretch">
            {/* LEFT: Media / File Identity Card */}
            <div className="rounded-2xl border border-border/80 bg-card/80 p-4 flex flex-col justify-between gap-3 min-w-0">
              {filename && !probeError ? (
                <>
                  <div className="flex items-start gap-3 min-w-0">
                    <div
                      className={`flex h-12 w-12 shrink-0 items-center justify-center rounded-2xl border border-border/40 ${catIconCfg.bgColor} ${catIconCfg.color}`}
                    >
                      <CatIcon className="h-6 w-6" />
                    </div>
                    <div className="min-w-0 flex-1 space-y-1.5">
                      {!showAdvancedPath ? (
                        <div className="flex items-start justify-between gap-2 min-w-0">
                          <div className="min-w-0 flex-1">
                            <p
                              dir="auto"
                              className="text-sm font-semibold leading-snug line-clamp-2 break-words"
                              title={effectiveFilename}
                            >
                              {nameParts.stem || effectiveFilename}
                            </p>
                          </div>
                          <button
                            type="button"
                            onClick={() => setShowAdvancedPath(true)}
                            className="h-7 w-7 shrink-0 rounded-lg inline-flex items-center justify-center text-muted-foreground hover:text-foreground hover:bg-muted transition-colors"
                            title={t('newDownload.rename')}
                            aria-label={t('newDownload.rename')}
                          >
                            <Pencil className="h-3.5 w-3.5" />
                          </button>
                        </div>
                      ) : (
                        <div className="space-y-1.5">
                          <div className="flex items-center gap-1.5">
                            <Input
                              id="custom-filename"
                              dir="auto"
                              value={customFilename}
                              onChange={(e) => handleFilenameChange(e.target.value)}
                              placeholder={t('newDownload.filenamePlaceholder')}
                              className="h-8 text-xs flex-1 rounded-lg"
                              autoFocus
                            />
                            <Button
                              type="button"
                              variant="ghost"
                              size="sm"
                              onClick={() => setShowAdvancedPath(false)}
                              className="h-8 px-2 text-xs rounded-lg shrink-0"
                            >
                              Done
                            </Button>
                          </div>
                          {filenameEdited && customFilename !== filename && (
                            <button
                              type="button"
                              onClick={() => {
                                setCustomFilename(filename);
                                setFilenameEdited(false);
                              }}
                              className="text-[11px] text-primary hover:underline"
                            >
                              {t('newDownload.reset')}
                            </button>
                          )}
                        </div>
                      )}

                      {/* Clean BiDi-safe metadata pills (size + isolated format badge + protocol) */}
                      <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
                        {nameParts.ext && (
                          <span className="rounded-md bg-primary/10 px-1.5 py-0.5 text-[10px] font-semibold tracking-wide text-primary">
                            {nameParts.ext}
                          </span>
                        )}
                        <span className="rounded-md bg-muted px-1.5 py-0.5 text-[11px] font-medium tabular-nums text-foreground/85">
                          {displayFileSize ? formatFileSize(displayFileSize) : isProbing ? (isTorrentMode ? t('newDownload.fetchingMetadata') : t('newDownload.adding')) : 'Unknown size'}
                        </span>
                        {protocolLabel && (
                          <span className="rounded-md border border-border/70 px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground">
                            {protocolLabel}
                          </span>
                        )}
                        {torrentInfo && torrentInfo.files.length > 0 && (
                          <span className="rounded-md border border-border/70 px-1.5 py-0.5 text-[10px] font-medium tabular-nums text-muted-foreground">
                            {t('newDownload.torrentFiles', { selected: selectedTorrentFiles.size, total: torrentInfo.files.length })}
                          </span>
                        )}
                        {filenameEdited && (
                          <span className="rounded-md bg-primary/10 px-1.5 py-0.5 text-[10px] font-medium text-primary">
                            {t('newDownload.customBadge')}
                          </span>
                        )}
                      </div>
                    </div>
                  </div>

                  {/* Torrent Selective File Picker / Quality & Subtitles Controls */}
                  <div className="space-y-2.5 pt-2.5 border-t border-border/60 empty:hidden">
                    {isTorrentMode && torrentInfo && torrentInfo.files.length > 0 && (
                      <div className="space-y-1.5">
                        <div className="flex items-center justify-between gap-2">
                          <span className="text-[11px] font-medium text-muted-foreground">
                            {t('newDownload.torrentFiles', {
                              selected: selectedTorrentFiles.size,
                              total: torrentInfo.files.length,
                            })}
                          </span>
                          <div className="flex items-center gap-2 text-[11px]">
                            <button
                              type="button"
                              className="text-primary hover:underline"
                              onClick={() =>
                                setSelectedTorrentFiles(new Set(torrentInfo.files.map((f) => f.index)))
                              }
                            >
                              {t('newDownload.selectAll')}
                            </button>
                            <span className="text-border">·</span>
                            <button
                              type="button"
                              className="text-muted-foreground hover:text-foreground hover:underline"
                              onClick={() => setSelectedTorrentFiles(new Set())}
                            >
                              {t('newDownload.selectNone')}
                            </button>
                          </div>
                        </div>
                        <div className="max-h-[145px] overflow-y-auto space-y-1 pr-1 rounded-xl border border-border/60 bg-background/60 p-1.5">
                          {torrentInfo.files.map((f) => {
                            const checked = selectedTorrentFiles.has(f.index);
                            return (
                              <label
                                key={f.index}
                                className="flex items-center gap-2 rounded-lg px-2 py-1 text-xs hover:bg-muted/60 cursor-pointer select-none"
                              >
                                <Checkbox
                                  checked={checked}
                                  onCheckedChange={(val) => {
                                    setSelectedTorrentFiles((prev) => {
                                      const next = new Set(prev);
                                      if (val === true) next.add(f.index);
                                      else next.delete(f.index);
                                      return next;
                                    });
                                  }}
                                />
                                <span dir="auto" className="flex-1 min-w-0 truncate" title={f.path}>
                                  {f.path}
                                </span>
                                <span className="shrink-0 text-[11px] tabular-nums text-muted-foreground">
                                  {formatFileSize(f.size)}
                                </span>
                              </label>
                            );
                          })}
                        </div>
                      </div>
                    )}
                    {isTorrentMode && torrentInfo && !torrentInfo.metadata_resolved && (
                      <p className="text-[11px] text-muted-foreground">
                        {t('newDownload.magnetMetadataLater')}
                      </p>
                    )}
                    {showZipPeekOption && !isZipPeekActive && (
                      <div className="space-y-1.5">
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          disabled={isPeekingZip}
                          onClick={handlePeekZip}
                          className="w-full h-9 rounded-xl text-xs justify-center gap-2 border-dashed border-primary/40 hover:border-primary hover:bg-primary/5"
                        >
                          {isPeekingZip ? (
                            <Loader2 className="h-3.5 w-3.5 animate-spin text-primary" />
                          ) : (
                            <FileArchive className="h-3.5 w-3.5 text-primary" />
                          )}
                          <span>
                            {isPeekingZip ? t('newDownload.zipPeekLoading') : t('newDownload.zipPeekButton')}
                          </span>
                        </Button>
                        {zipPeekError && (
                          <p className="text-[11px] text-destructive leading-tight">{zipPeekError}</p>
                        )}
                      </div>
                    )}
                    {isZipPeekActive && zipInfo && (
                      <div className="space-y-2">
                        <div className="flex items-center justify-between gap-2">
                          <div className="flex items-center gap-1.5 min-w-0">
                            <FileArchive className="h-3.5 w-3.5 text-primary shrink-0" />
                            <span className="text-[11px] font-medium truncate">
                              {t('newDownload.zipPeekTitle', {
                                selected: zipSelectedEntries.length,
                                total: zipInfo.entries.length,
                              })}
                            </span>
                            {selectedZipSize !== null && zipInfo.total_uncompressed_size > 0 && (
                              <span className="rounded-md bg-primary/10 px-1.5 py-0.5 text-[10px] font-medium tabular-nums text-primary shrink-0">
                                {formatFileSize(selectedZipSize)} / {formatFileSize(zipInfo.total_uncompressed_size)}
                              </span>
                            )}
                          </div>
                          <div className="flex items-center gap-2 text-[11px] shrink-0">
                            <button
                              type="button"
                              className="text-primary hover:underline"
                              onClick={() =>
                                setSelectedZipIndices(
                                  new Set(zipInfo.entries.filter((e) => e.supported).map((e) => e.index))
                                )
                              }
                            >
                              {t('newDownload.selectAll')}
                            </button>
                            <span className="text-border">·</span>
                            <button
                              type="button"
                              className="text-muted-foreground hover:text-foreground hover:underline"
                              onClick={() => setSelectedZipIndices(new Set())}
                            >
                              {t('newDownload.selectNone')}
                            </button>
                            <span className="text-border">·</span>
                            <button
                              type="button"
                              className="text-muted-foreground hover:text-destructive hover:underline"
                              onClick={() => {
                                setZipInfo(null);
                                setSelectedZipIndices(new Set());
                              }}
                            >
                              {t('newDownload.zipPeekCancel')}
                            </button>
                          </div>
                        </div>

                        <div className="relative">
                          <Search className="h-3.5 w-3.5 text-muted-foreground absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none" />
                          <Input
                            value={zipSearchQuery}
                            onChange={(e) => setZipSearchQuery(e.target.value)}
                            autoComplete="off"
                            spellCheck={false}
                            placeholder={t('newDownload.zipPeekSearch')}
                            className="h-7 pl-8 rounded-lg text-xs bg-background"
                          />
                        </div>

                        <div className="max-h-[145px] overflow-y-auto space-y-1 pr-1 rounded-xl border border-border/60 bg-background/60 p-1.5">
                          {filteredZipEntries.map((entry) => {
                            const checked = entry.supported && selectedZipIndices.has(entry.index);
                            return (
                              <label
                                key={entry.index}
                                className={`flex items-center gap-2 rounded-lg px-2 py-1 text-xs select-none ${
                                  entry.supported
                                    ? 'hover:bg-muted/60 cursor-pointer'
                                    : 'opacity-50 cursor-not-allowed'
                                }`}
                              >
                                <Checkbox
                                  disabled={!entry.supported}
                                  checked={checked}
                                  onCheckedChange={(val) => {
                                    if (!entry.supported) return;
                                    setSelectedZipIndices((prev) => {
                                      const next = new Set(prev);
                                      if (val === true) next.add(entry.index);
                                      else next.delete(entry.index);
                                      return next;
                                    });
                                  }}
                                />
                                <span dir="auto" className="flex-1 min-w-0 truncate" title={entry.path}>
                                  {entry.path}
                                </span>
                                {!entry.supported && (
                                  <span className="shrink-0 text-[10px] text-amber-500">
                                    {t('newDownload.zipPeekUnsupported')}
                                  </span>
                                )}
                                <span className="shrink-0 text-[11px] tabular-nums text-muted-foreground">
                                  {formatFileSize(entry.uncompressed_size)}
                                </span>
                              </label>
                            );
                          })}
                        </div>
                      </div>
                    )}
                    {showMediaControls && (
                      <div className="space-y-2.5">
                        {/* 1-Click Video / Audio-Only Segmented Switch */}
                        <div className="inline-flex w-full rounded-xl border border-border/80 bg-muted/40 p-0.5">
                          <button
                            type="button"
                            onClick={() => handleToggleAudioOnly(false)}
                            className={`flex-1 inline-flex items-center justify-center gap-1.5 rounded-lg px-2.5 py-1.5 text-xs font-medium transition-all ${
                              !audioOnlyMode
                                ? 'bg-background text-foreground shadow-sm'
                                : 'text-muted-foreground hover:text-foreground'
                            }`}
                          >
                            <Video className="h-3.5 w-3.5" />
                            {t('newDownload.modeVideo')}
                          </button>
                          <button
                            type="button"
                            onClick={() => handleToggleAudioOnly(true)}
                            className={`flex-1 inline-flex items-center justify-center gap-1.5 rounded-lg px-2.5 py-1.5 text-xs font-medium transition-all ${
                              audioOnlyMode
                                ? 'bg-primary text-primary-foreground shadow-sm'
                                : 'text-muted-foreground hover:text-foreground'
                            }`}
                          >
                            <Music className="h-3.5 w-3.5" />
                            {t('newDownload.modeAudioOnly')}
                          </button>
                        </div>

                        {mediaMeta?.variants && mediaMeta.variants.length > 0 && (() => {
                          const audioVars = mediaMeta.variants.filter((v) => v.audio_only);
                          const videoVars = mediaMeta.variants.filter((v) => !v.audio_only);
                          const splitModes = audioVars.length > 0 && videoVars.length > 0;
                          const shownVariants = mediaMeta.variants
                            .map((v, i) => ({ v, i }))
                            .filter(({ v }) =>
                              !splitModes ? true : audioOnlyMode ? v.audio_only : !v.audio_only
                            );
                          return (
                            <div className="space-y-1">
                              <Label className="text-[11px] font-medium text-muted-foreground">
                                {t('playlist.qualityLabel')}
                              </Label>
                              <Select
                                value={String(mediaMeta.variant_index ?? 0)}
                                onValueChange={handleVariantSelect}
                              >
                                <SelectTrigger className="h-9 rounded-xl text-xs bg-background">
                                  <SelectValue />
                                </SelectTrigger>
                                <SelectContent>
                                  {shownVariants.map(({ v, i }) => (
                                    <SelectItem key={`${v.label}-${i}`} value={String(i)}>
                                      {v.label}
                                      {v.estimated_size ? ` · ${formatFileSize(v.estimated_size)}` : ''}
                                    </SelectItem>
                                  ))}
                                </SelectContent>
                              </Select>
                            </div>
                          );
                        })()}

                        {mediaMeta?.audio_tracks && mediaMeta.audio_tracks.length > 1 && (
                          <div className="space-y-1">
                            <Label className="text-[11px] font-medium text-muted-foreground flex items-center gap-1">
                              <Languages className="h-3 w-3 text-primary" />
                              {t('newDownload.audioTrackLabel')}
                            </Label>
                            <Select
                              value={selectedAudioTrackId || mediaMeta.audio_tracks[0]?.id}
                              onValueChange={handleAudioTrackSelect}
                            >
                              <SelectTrigger className="h-9 rounded-xl text-xs bg-background">
                                <SelectValue />
                              </SelectTrigger>
                              <SelectContent>
                                {mediaMeta.audio_tracks.map((tr) => (
                                  <SelectItem key={tr.id} value={tr.id}>
                                    {tr.label}
                                    {tr.is_default ? ` ${t('newDownload.audioTrackDefaultSuffix')}` : ''}
                                  </SelectItem>
                                ))}
                              </SelectContent>
                            </Select>
                          </div>
                        )}

                        {/* Smart Clip (From -> To) */}
                        <div className="rounded-xl border border-border/70 bg-background/60 p-2.5 space-y-2">
                          <div className="flex items-center justify-between gap-2">
                            <div className="flex items-center gap-1.5 min-w-0">
                              <Scissors className="h-3.5 w-3.5 text-primary shrink-0" />
                              <span className="text-xs font-medium truncate">
                                {t('newDownload.smartClip')}
                              </span>
                              {mediaMeta?.duration && mediaMeta.duration > 0 && (
                                <span className="rounded-md bg-muted px-1.5 py-0.5 text-[10px] tabular-nums text-muted-foreground shrink-0">
                                  {t('newDownload.totalDuration', {
                                    duration: formatSecondsToTimestamp(mediaMeta.duration),
                                  })}
                                </span>
                              )}
                            </div>
                            <Switch
                              id="smart-clip-toggle"
                              checked={clipEnabled}
                              onCheckedChange={handleToggleClip}
                            />
                          </div>

                          <AnimatePresence initial={false}>
                            {clipEnabled && (
                              <motion.div
                                initial={{ opacity: 0, height: 0 }}
                                animate={{ opacity: 1, height: 'auto' }}
                                exit={{ opacity: 0, height: 0 }}
                                className="space-y-1.5"
                              >
                                <div className="grid grid-cols-2 gap-2 pt-0.5">
                                  <ClipTimePicker
                                    label={t('newDownload.clipFrom')}
                                    valueSec={clipStartSec}
                                    onChangeSec={setClipStartSec}
                                    maxSec={mediaMeta?.duration}
                                    showHours={clipShowHours}
                                    onEnableHours={() => setForceShowHours(true)}
                                    unitLabels={{
                                      h: t('newDownload.clipUnitH'),
                                      m: t('newDownload.clipUnitM'),
                                      s: t('newDownload.clipUnitS'),
                                      addHours: t('newDownload.addHours'),
                                    }}
                                  />
                                  <ClipTimePicker
                                    label={t('newDownload.clipTo')}
                                    valueSec={clipEndSec}
                                    onChangeSec={setClipEndSec}
                                    maxSec={mediaMeta?.duration}
                                    showHours={clipShowHours}
                                    onEnableHours={() => setForceShowHours(true)}
                                    unitLabels={{
                                      h: t('newDownload.clipUnitH'),
                                      m: t('newDownload.clipUnitM'),
                                      s: t('newDownload.clipUnitS'),
                                      addHours: t('newDownload.addHours'),
                                    }}
                                  />
                                </div>

                                {clipState.error ? (
                                  <p className="text-[11px] text-destructive leading-tight">
                                    {clipState.error}
                                  </p>
                                ) : (
                                  <div className="flex items-center justify-between gap-2 text-[10px] text-muted-foreground">
                                    <span className="truncate">{t('newDownload.smartClipHint')}</span>
                                    {clipState.durationSec !== null && (
                                      <span className="shrink-0 font-medium tabular-nums text-primary">
                                        {t('newDownload.clipSummary', {
                                          duration: formatCompactDuration(clipState.durationSec),
                                        })}
                                        {clipState.estBytes ? ` · ~${formatFileSize(clipState.estBytes)}` : ''}
                                      </span>
                                    )}
                                  </div>
                                )}
                              </motion.div>
                            )}
                          </AnimatePresence>
                        </div>
                      </div>
                    )}

                    {youtubePageUrl && !probeError && (
                      <div className="space-y-1.5 rounded-xl border border-border/70 bg-background/60 p-2.5">
                        <div className="flex items-center justify-between gap-2">
                          <span className="text-[11px] font-medium text-muted-foreground flex items-center gap-1.5">
                            <Captions className="h-3.5 w-3.5 text-primary" />
                            {t('newDownload.subtitleLabel')}
                          </span>
                          {isLoadingSubtitles && (
                            <Loader2 className="h-3.5 w-3.5 animate-spin text-muted-foreground" />
                          )}
                        </div>
                        {subtitlesLoaded && subtitleTracks.length > 0 && (
                          <div className="space-y-1.5">
                            <Select value={selectedSubtitleIdx} onValueChange={setSelectedSubtitleIdx}>
                              <SelectTrigger className="h-8 rounded-xl text-xs bg-background">
                                <SelectValue />
                              </SelectTrigger>
                              <SelectContent>
                                <SelectItem value="none">{t('newDownload.subtitleNone')}</SelectItem>
                                {subtitleTracks.map((tr, i) => (
                                  <SelectItem key={`${tr.language_code}-${i}-${tr.is_auto}`} value={String(i)}>
                                    {tr.name} ({tr.language_code})
                                    {tr.is_auto ? ` · ${t('newDownload.subtitleAuto')}` : ''}
                                  </SelectItem>
                                ))}
                              </SelectContent>
                            </Select>
                            {selectedSubtitleIdx !== 'none' && (
                              <div className="flex items-center justify-between gap-1.5 flex-wrap">
                                {!audioOnlyMode &&
                                  (mediaMeta?.variants?.[mediaMeta?.variant_index ?? 0]?.container || 'mp4') !==
                                    'webm' && (
                                    <button
                                      type="button"
                                      onClick={() => setEmbedSubtitleMode((v) => !v)}
                                      className={`inline-flex items-center gap-1 rounded-lg border px-2 py-1 text-[10px] font-medium transition-colors ${
                                        embedSubtitleMode
                                          ? 'border-primary/50 bg-primary/15 text-primary'
                                          : 'border-border bg-background text-muted-foreground hover:text-foreground'
                                      }`}
                                    >
                                      <CheckCircle2 className="h-3 w-3" />
                                      {t('newDownload.subtitleEmbedBadge')}
                                    </button>
                                  )}
                                <div className="flex items-center gap-1 ml-auto">
                                  <div className="inline-flex rounded-lg border bg-background p-0.5 shrink-0">
                                    {(['srt', 'vtt'] as const).map((fmt) => (
                                      <button
                                        key={fmt}
                                        type="button"
                                        onClick={() => setSubtitleFormat(fmt)}
                                        className={`px-1.5 py-0.5 text-[10px] font-semibold rounded-md uppercase transition-colors ${
                                          subtitleFormat === fmt
                                            ? 'bg-primary text-primary-foreground'
                                            : 'text-muted-foreground hover:text-foreground'
                                        }`}
                                      >
                                        {fmt}
                                      </button>
                                    ))}
                                  </div>
                                  <Button
                                    type="button"
                                    variant="outline"
                                    size="sm"
                                    className="h-7 px-2 rounded-lg text-[11px] shrink-0"
                                    disabled={isSavingSubtitle || !destination}
                                    onClick={handleSaveSubtitle}
                                  >
                                    {isSavingSubtitle ? (
                                      <Loader2 className="h-3 w-3 animate-spin" />
                                    ) : (
                                      t('newDownload.subtitleSaveFile')
                                    )}
                                  </Button>
                                </div>
                              </div>
                            )}
                          </div>
                        )}
                        {subtitlesLoaded && subtitleTracks.length === 0 && (
                          <p className="text-[11px] text-muted-foreground">
                            {t('newDownload.subtitleNone')}
                          </p>
                        )}
                      </div>
                    )}
                  </div>
                </>
              ) : (
                <div className="flex-1 flex flex-col items-center justify-center text-center py-6 px-3 gap-2.5">
                  <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-primary/10 text-primary">
                    {isProbing ? (
                      <Loader2 className="h-5 w-5 animate-spin" />
                    ) : (
                      <Download className="h-5 w-5" />
                    )}
                  </div>
                  <div className="space-y-1">
                    <p className="text-sm font-medium">
                      {isProbing ? 'Inspecting link…' : 'Ready to capture'}
                    </p>
                    <p className="text-xs text-muted-foreground max-w-[260px]">
                      {isProbing
                        ? 'Detecting file name, size, and available stream qualities.'
                        : 'Paste a direct file URL or a supported media page above.'}
                    </p>
                  </div>
                  {!isProbing && (
                    <div className="flex flex-wrap justify-center gap-1 pt-1">
                      {['YouTube', 'Vimeo', 'SoundCloud', 'MediaFire', 'Pixeldrain', 'GoFile', 'Torrents'].map((site) => (
                        <span
                          key={site}
                          className="rounded-full border border-border/70 bg-muted/40 px-2 py-0.5 text-[10px] text-muted-foreground"
                        >
                          {site}
                        </span>
                      ))}
                    </div>
                  )}
                </div>
              )}
            </div>

            {/* RIGHT: Destination & Routing Panel */}
            <div className="rounded-2xl border border-border/80 bg-muted/25 p-3.5 flex flex-col gap-3 min-w-0">
              {/* Save to */}
              <div className="space-y-1.5">
                <div className="flex items-center justify-between gap-2">
                  <Label htmlFor="destination" className="flex items-center gap-1.5 text-[11px] font-medium text-muted-foreground">
                    <Folder className="h-3.5 w-3.5" />
                    {t('newDownload.saveTo')}
                  </Label>
                  {freeSpace !== null && (
                    <span
                      className={`inline-flex items-center rounded-full px-2 py-0.5 text-[10px] font-medium tabular-nums ${
                        displayFileSize !== null && displayFileSize > freeSpace
                          ? 'bg-destructive/15 text-destructive ring-1 ring-inset ring-destructive/30'
                          : 'bg-background/80 text-muted-foreground border border-border/60'
                      }`}
                    >
                      {displayFileSize !== null && displayFileSize > freeSpace
                        ? `Low: ${formatFileSize(freeSpace)}`
                        : `${formatFileSize(freeSpace)} free`}
                    </span>
                  )}
                </div>
                <div className="flex gap-1.5">
                  <Input
                    id="destination"
                    value={destination}
                    onChange={(e) => handleDestinationChange(e.target.value)}
                    placeholder={t('newDownload.destinationPlaceholder')}
                    className="h-9 flex-1 min-w-0 text-xs rounded-xl bg-background"
                  />
                  <Button
                    type="button"
                    variant="outline"
                    className="h-9 px-3 rounded-xl text-xs shrink-0 bg-background"
                    onClick={handleBrowseDestination}
                  >
                    {t('newDownload.browse')}
                  </Button>
                </div>
                <AnimatePresence>
                  {pathCustomized && categoryId && (
                    <motion.div
                      initial={{ opacity: 0, height: 0 }}
                      animate={{ opacity: 1, height: 'auto' }}
                      exit={{ opacity: 0, height: 0 }}
                      className="flex items-center gap-2 pt-1"
                    >
                      <Switch
                        id="remember-path"
                        checked={rememberPathForCategory}
                        onCheckedChange={setRememberPathForCategory}
                      />
                      <Label htmlFor="remember-path" className="flex items-center gap-1.5 text-[11px] text-muted-foreground cursor-pointer">
                        <Save className="h-3 w-3" />
                        {t('newDownload.rememberPath', { category: categories.get(categoryId)?.name || thisCategoryLabel })}
                      </Label>
                    </motion.div>
                  )}
                </AnimatePresence>
              </div>

              {/* Category */}
              <div className="space-y-1.5">
                <Label htmlFor="category" className="flex items-center gap-1.5 text-[11px] font-medium text-muted-foreground">
                  <Tag className="h-3.5 w-3.5" />
                  {t('newDownload.category')}
                  {categoryId && (
                    <span className="text-[10px] font-normal text-primary">{t('newDownload.autoDetected')}</span>
                  )}
                </Label>
                <Select value={categoryId || 'none'} onValueChange={handleCategoryChange}>
                  <SelectTrigger className="h-9 rounded-xl text-xs bg-background">
                    <SelectValue placeholder={t('newDownload.selectCategory')} />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="none">
                      <span className="text-muted-foreground">{t('newDownload.noCategory')}</span>
                    </SelectItem>
                    {Array.from(categories.values()).map((category) => (
                      <SelectItem key={category.id} value={category.id}>
                        <div className="flex items-center gap-2">
                          <div
                            className="h-2.5 w-2.5 rounded-full"
                            style={{ backgroundColor: category.color }}
                          />
                          {category.name}
                        </div>
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>

              {/* Queue */}
              <div className="space-y-1.5">
                <Label htmlFor="queue" className="text-[11px] font-medium text-muted-foreground">
                  {t('newDownload.queue')}
                </Label>
                <Select value={queueId} onValueChange={setQueueId}>
                  <SelectTrigger className="h-9 rounded-xl text-xs bg-background">
                    <SelectValue placeholder={t('newDownload.selectQueue')} />
                  </SelectTrigger>
                  <SelectContent>
                    {queues.map((queue) => (
                      <SelectItem key={queue.id} value={queue.id}>
                        <div className="flex items-center gap-2">
                          <div
                            className="h-2.5 w-2.5 rounded-full"
                            style={{ backgroundColor: queue.color }}
                          />
                          {queue.name}
                        </div>
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            </div>
          </div>
        </div>

        {/* Split Floating Action Rail */}
        <DialogFooter className="shrink-0 flex-row items-center justify-between gap-2 border-t border-border/60 bg-card/60 px-5 py-3 sm:space-x-0">
          <Button
            type="button"
            variant="ghost"
            className="rounded-full px-4 text-xs text-muted-foreground hover:text-foreground"
            onClick={() => setShowNewDownloadDialog(false)}
          >
            {t('common.cancel')}
          </Button>
          <div className="flex items-center gap-2">
            <Button
              type="button"
              variant="outline"
              className="rounded-full px-4 text-xs"
              onClick={() => handleAddDownload(true)}
              disabled={!hasSource || !destination || isAdding}
              title={t('newDownload.downloadLaterTitle')}
            >
              <Clock className="mr-1.5 h-3.5 w-3.5" />
              {t('newDownload.downloadLater')}
            </Button>
            <Button
              type="button"
              className="rounded-full px-5 text-xs font-semibold shadow-sm"
              onClick={() => handleAddDownload(false)}
              disabled={!hasSource || !destination || isAdding}
            >
              {isAdding ? (
                <>
                  <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />
                  {t('newDownload.adding')}
                </>
              ) : (
                <>
                  <Download className="mr-1.5 h-3.5 w-3.5" />
                  {t('newDownload.startDownload')}
                </>
              )}
            </Button>
          </div>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
