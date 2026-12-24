import { useState, useCallback, useEffect, useRef, useMemo } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { open as openDialog } from '@tauri-apps/plugin-dialog';
import { motion, AnimatePresence } from 'framer-motion';
import { toast } from 'sonner';
import { useTranslation } from 'react-i18next';
import {
  Link, 
  Folder, 
  Download, 
  Loader2, 
  CheckCircle2,
  XCircle,
  Clipboard,
  Tag,
  Save,
  Clock,
  FileText,
  ChevronDown,
  ChevronUp,
  KeyRound,
  ShieldAlert,
  ListVideo,
} from 'lucide-react';

import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
  DialogDescription,
  DialogFooter,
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
import { useUIStore } from '@/stores/ui';
import { useQueuesArray, useQueueStore } from '@/stores/queues';
import { useDownloadStore } from '@/stores/downloads';
import { useCategoryStore } from '@/stores/categories';
import { getPendingClipboardUrls, getPendingDropUrls, getPendingCookies, getPendingMediaMeta, setPendingPlaylist, type MediaVariantPayload, type PlaylistInfoPayload } from '@/lib/events';
import { getDefaultBasePath, getCategoryDownloadPath, detectCategoryFromFilename } from '@/lib/download-path';
import type { LinkInfo, Download as DownloadType } from '@/types';

// Check if we're in Tauri context
const isTauri = () => typeof window !== 'undefined' && (window as any).__TAURI_INTERNALS__ !== undefined;

interface NewDownloadDialogProps {
  onStandaloneStarted?: (download: DownloadType) => void;
}

export function NewDownloadDialog({ onStandaloneStarted }: NewDownloadDialogProps = {}) {
  const { t } = useTranslation();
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
  const [isProbing, setIsProbing] = useState(false);
  const [probeError, setProbeError] = useState<string | null>(null);
  const [requiresAuth, setRequiresAuth] = useState(false);
  const [isAdding, setIsAdding] = useState(false); // Button disabled/spinner while starting standalone download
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
    filename?: string;
    variants?: MediaVariantPayload[];
  } | undefined>(undefined);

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
    
    if (pendingUrls.length > 0) {
      setUrl(pendingUrls[0]);
    } else {
      setUrl('');
    }

    const preTitle =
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
    setProbeError(null);
    setCategoryId(null);
    setRememberPathForCategory(false);
    setPathCustomized(false);
    pathCustomizedRef.current = false;
    // Force re-probe even if URL is the same as before
    setProbeTrigger(prev => prev + 1);
    
    // Set queue to selected queue if viewing a queue, otherwise use Main queue
    setQueueId(selectedQueueId ?? DEFAULT_QUEUE_ID);
    
    // Set default path
    initializeDefaultPath();
  }, [showNewDownloadDialog, selectedQueueId, urlIntakeNonce]);

  const initializeDefaultPath = async () => {
    const basePath = await getDefaultBasePath();
    setDestination(basePath);
  };

  // Update category and path when filename changes (auto-detect)
  const updateCategoryFromFilename = useCallback(async (newFilename: string) => {
    const detectedCategory = detectCategoryFromFilename(newFilename);
    if (detectedCategory) {
      setCategoryId(detectedCategory.id);
      // Only update path if user hasn't customized it
      if (!pathCustomizedRef.current) {
        const newPath = await getCategoryDownloadPath(detectedCategory.id);
        setDestination(newPath);
      }
    }
  }, []);

  // Handle manual category change
  const handleCategoryChange = async (newCategoryId: string) => {
    const id = newCategoryId === 'none' ? null : newCategoryId;
    setCategoryId(id);
    // Only update path if user hasn't customized it
    if (!pathCustomizedRef.current) {
      const newPath = await getCategoryDownloadPath(id);
      setDestination(newPath);
    }
  };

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

  const isYoutubePageUrl = (raw: string) => {
    try {
      const u = new URL(raw);
      const h = u.hostname.toLowerCase();
      return (
        h === 'youtu.be' ||
        h.endsWith('.youtu.be') ||
        h === 'youtube.com' ||
        h.endsWith('.youtube.com')
      ) && (u.searchParams.has('v') || /\/(shorts|live|embed)\//.test(u.pathname) || h.includes('youtu.be'));
    } catch {
      return false;
    }
  };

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

    setMediaMeta({
      ...mediaMeta,
      variant_index: idx,
      master_url: mediaMeta.protocol === 'direct' ? chosen.url : mediaMeta.master_url,
      audio_url: chosen.audio_url,
      estimated_size: chosen.estimated_size,
      filename: nextName,
    });
    if (mediaMeta.protocol === 'direct' && !chosen.url.startsWith('barqbeam-sabr://')) {
      setUrl(chosen.url);
    }
    if (!filenameEdited) {
      setFilename(nextName);
      setCustomFilename(nextName);
    }
    setFileSize(chosen.estimated_size ?? null);
  };

  // Probe URL when it changes (debounced)
  useEffect(() => {
    if (!showNewDownloadDialog) {
      return;
    }

    if (!url) {
      setFilename('');
      setFileSize(null);
      setProbeError(null);
      setRequiresAuth(false);
      return;
    }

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

        if (isYoutubePageUrl(url)) {
          const resolved = await invoke<{
            page_title?: string;
            master_url: string;
            protocol: string;
            variants: MediaVariantPayload[];
            filename?: string;
            headers?: Record<string, string>;
          }>('resolve_media_url', {
            url,
            cookies: browserCookies || null,
            visitor_data: null,
          });
          if (cancelled) return;
          const v0 = resolved.variants?.[0];
          const ext = v0?.container || 'mp4';
          const resolvedName =
            resolved.filename ||
            (resolved.page_title ? `${resolved.page_title.replace(/[\/\\:*?"<>|]/g, '_').trim()}.${ext}` : 'video.mp4');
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
            filename: resolvedName,
            variants: resolved.variants,
          });
          setFilename(resolvedName);
          if (!filenameEdited) {
            setCustomFilename(resolvedName);
          }
          setFileSize(v0?.estimated_size ?? null);
          updateCategoryFromFilename(resolvedName);
          return;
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
  }, [url, probeTrigger, updateCategoryFromFilename, showNewDownloadDialog, mediaMeta, browserCookies, filenameEdited, t]);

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
      const text = await navigator.clipboard.readText();
      if (text && (text.startsWith('http://') || text.startsWith('https://'))) {
        setUrl(text);
      }
    } catch (err) {
      console.error('Failed to read clipboard:', err);
    }
  }, []);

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

  const handleAddDownload = useCallback(async (startLater: boolean = false) => {
    if (!url || !destination) {
      toast.error(t('toasts.enterUrlAndDest'));
      return;
    }

    const filenameToUse = filenameEdited && customFilename ? customFilename : filename;
    const isStandaloneImmediate = Boolean(onStandaloneStarted && !startLater);

    if (isStandaloneImmediate) {
      setIsAdding(true);
    }

    const tempId = crypto.randomUUID();
    if (!isStandaloneImmediate) {
      const optimisticDownload: DownloadType = {
        id: tempId,
        url,
        final_url: null,
        filename: filenameToUse || url.split('/').pop() || 'downloading...',
        destination,
        size: fileSize,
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

        if (
          mediaMeta &&
          (mediaMeta.protocol === 'hls' ||
            mediaMeta.protocol === 'dash' ||
            mediaMeta.master_url.startsWith('barqbeam-sabr://') ||
            (mediaMeta.protocol === 'direct' && Boolean(mediaMeta.audio_url)))
        ) {
          createdDownload = await invoke<DownloadType>('start_media_download', {
            master_url: mediaMeta.master_url,
            protocol: mediaMeta.protocol,
            audio_url: mediaMeta.audio_url ?? null,
            variant_index: mediaMeta.variant_index ?? null,
            filename: filenameToUse || null,
            page_title: mediaMeta.page_title || null,
            cookies: browserCookies || null,
            referrer: mediaMeta.referrer || (url !== mediaMeta.master_url ? url : null),
            headers: mediaMeta.headers ?? null,
            destination: destination || null,
            start_later: startLater,
            suppress_progress_popup: suppressPopup,
          });
        } else {
          const probedInfo = (filenameToUse || fileSize) ? {
            filename: filenameToUse || undefined,
            size: fileSize ?? undefined,
            final_url: undefined,
          } : undefined;

          createdDownload = await invoke<DownloadType>('add_download', {
            url,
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
  }, [url, destination, queueId, categoryId, filename, customFilename, filenameEdited, fileSize, browserCookies, mediaMeta, addDownload, removeDownload, setShowNewDownloadDialog, rememberPathForCategory, updateCategory, selectedCategoryId, setSelectedCategory, setFilter, setSelectedQueue, selectedQueueId, onStandaloneStarted, t]);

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

  return (
    <Dialog open={showNewDownloadDialog} onOpenChange={setShowNewDownloadDialog}>
      <DialogContent className="sm:max-w-[640px] max-h-[88vh] overflow-hidden flex flex-col gap-0 p-0">
        <DialogHeader className="shrink-0 flex-row items-center gap-3 space-y-0 border-b px-5 py-3">
          <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-primary/10 text-primary ring-1 ring-inset ring-primary/20">
            <Download className="h-4 w-4" />
          </div>
          <div className="min-w-0 flex-1 text-left">
            <DialogTitle className="text-sm font-semibold">{t('menu.newDownload')}</DialogTitle>
            <DialogDescription className="mt-0.5 text-xs">
              {t('newDownload.desc')}
            </DialogDescription>
          </div>
        </DialogHeader>

        <div className="flex-1 min-h-0 overflow-y-auto">
          <div className="space-y-3 px-5 py-3.5">
          {/* URL Input */}
          <div className="space-y-1.5">
            <Label htmlFor="url" className="flex items-center gap-2 text-xs font-medium text-muted-foreground">
              <Link className="h-3.5 w-3.5" />
              {t('newDownload.url')}
            </Label>
            <div className="flex gap-2">
              <div className="relative flex-1">
                <Input
                  id="url"
                  value={url}
                  onChange={(e) => setUrl(e.target.value)}
                  placeholder={t('newDownload.urlPlaceholder')}
                  className="h-9 pr-10 text-sm"
                />
                <AnimatePresence>
                  {isProbing && (
                    <motion.div
                      initial={{ opacity: 0 }}
                      animate={{ opacity: 1 }}
                      exit={{ opacity: 0 }}
                      className="absolute right-3 inset-y-0 flex items-center"
                    >
                      <Loader2 className="h-4 w-4 animate-spin text-muted-foreground" />
                    </motion.div>
                  )}
                  {!isProbing && filename && !probeError && !requiresAuth && (
                    <motion.div
                      initial={{ opacity: 0, scale: 0.8 }}
                      animate={{ opacity: 1, scale: 1 }}
                      exit={{ opacity: 0, scale: 0.8 }}
                      className="absolute right-3 inset-y-0 flex items-center"
                    >
                      <CheckCircle2 className="h-4 w-4 text-green-500" />
                    </motion.div>
                  )}
                  {!isProbing && requiresAuth && !probeError && (
                    <motion.div
                      initial={{ opacity: 0, scale: 0.8 }}
                      animate={{ opacity: 1, scale: 1 }}
                      exit={{ opacity: 0, scale: 0.8 }}
                      className="absolute right-3 inset-y-0 flex items-center"
                    >
                      <ShieldAlert className="h-4 w-4 text-amber-500" />
                    </motion.div>
                  )}
                  {!isProbing && probeError && (
                    <motion.div
                      initial={{ opacity: 0, scale: 0.8 }}
                      animate={{ opacity: 1, scale: 1 }}
                      exit={{ opacity: 0, scale: 0.8 }}
                      className="absolute right-3 inset-y-0 flex items-center"
                    >
                      <XCircle className="h-4 w-4 text-destructive" />
                    </motion.div>
                  )}
                </AnimatePresence>
              </div>
              <Button
                variant="outline"
                size="icon"
                className="h-9 w-9 shrink-0"
                onClick={handlePasteFromClipboard}
                title={t('newDownload.pasteClipboard')}
              >
                <Clipboard className="h-4 w-4" />
              </Button>
              <Button
                variant="outline"
                size="icon"
                className="h-9 w-9 shrink-0"
                disabled={!url || isProbingPlaylist}
                onClick={handleLoadAsPlaylist}
                title={t('newDownload.loadAsPlaylist')}
              >
                {isProbingPlaylist ? (
                  <Loader2 className="h-4 w-4 animate-spin" />
                ) : (
                  <ListVideo className="h-4 w-4" />
                )}
              </Button>
            </div>
            {probeError && (
              <p className="text-sm text-destructive">{probeError}</p>
            )}
          </div>

          {/* Authentication Required Warning */}
          <AnimatePresence>
            {requiresAuth && !probeError && (
              <motion.div
                initial={{ opacity: 0, height: 0 }}
                animate={{ opacity: 1, height: 'auto' }}
                exit={{ opacity: 0, height: 0 }}
                className="rounded-md border border-amber-500/30 bg-amber-500/5 p-3"
              >
                <div className="flex items-center gap-3">
                  <ShieldAlert className="h-5 w-5 text-amber-500 flex-shrink-0" />
                  <div className="flex-1 min-w-0">
                    <p className="text-sm font-medium text-amber-600 dark:text-amber-400">
                      {t('newDownload.authRequired')}
                    </p>
                    <p className="text-xs text-muted-foreground mt-0.5">
                      {t('newDownload.authHint')}
                    </p>
                  </div>
                  <Button
                    variant="outline"
                    size="sm"
                    className="flex-shrink-0 border-amber-500/30 text-amber-600 hover:bg-amber-500/10 dark:text-amber-400"
                    onClick={() => {
                      useUIStore.getState().setShowSettingsDialog(true);
                    }}
                  >
                    <KeyRound className="h-3.5 w-3.5 mr-1.5" />
                    {t('newDownload.savedLogins')}
                  </Button>
                </div>
              </motion.div>
            )}
          </AnimatePresence>

          {/* File Info - Shows detected file name and size */}
          <AnimatePresence>
            {filename && !probeError && (
              <motion.div
                initial={{ opacity: 0, height: 0 }}
                animate={{ opacity: 1, height: 'auto' }}
                exit={{ opacity: 0, height: 0 }}
                className="rounded-xl border bg-muted/40 p-2.5 space-y-2"
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-2.5 flex-1 min-w-0">
                    <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-background text-muted-foreground ring-1 ring-inset ring-border">
                      <FileText className="h-4 w-4" />
                    </div>
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2 min-w-0">
                        <span className="text-sm font-medium truncate">{effectiveFilename}</span>
                        {filenameEdited && (
                          <span className="shrink-0 text-[10px] text-primary bg-primary/10 px-1.5 py-0.5 rounded">{t('newDownload.customBadge')}</span>
                        )}
                      </div>
                      <span className="text-xs text-muted-foreground">
                        {fileSize ? formatFileSize(fileSize) : (isProbing ? t('newDownload.adding') : '—')}
                      </span>
                    </div>
                  </div>
                  <div className="flex items-center gap-2 flex-shrink-0">
                    <Button
                      variant="ghost"
                      size="sm"
                      onClick={() => setShowAdvancedPath(!showAdvancedPath)}
                      className="h-7 px-2 text-xs"
                    >
                      {showAdvancedPath ? (
                        <>
                          <ChevronUp className="h-3 w-3 mr-1" />
                          {t('newDownload.less')}
                        </>
                      ) : (
                        <>
                          <ChevronDown className="h-3 w-3 mr-1" />
                          {t('newDownload.rename')}
                        </>
                      )}
                    </Button>
                  </div>
                </div>

                {/* Quality Picker for Adaptive Media / YouTube */}
                {mediaMeta?.variants && mediaMeta.variants.length > 0 && (
                  <div className="pt-2 border-t flex items-center justify-between gap-3">
                    <Label className="text-xs text-muted-foreground shrink-0">
                      {t('playlist.qualityLabel')}
                    </Label>
                    <Select
                      value={String(mediaMeta.variant_index ?? 0)}
                      onValueChange={handleVariantSelect}
                    >
                      <SelectTrigger className="h-8 text-xs flex-1">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {mediaMeta.variants.map((v, i) => (
                          <SelectItem key={`${v.label}-${i}`} value={String(i)}>
                            {v.label}
                            {v.estimated_size ? ` · ${formatFileSize(v.estimated_size)}` : ''}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                )}

                {/* Expanded filename editing */}
                <AnimatePresence>
                  {showAdvancedPath && (
                    <motion.div
                      initial={{ opacity: 0, height: 0 }}
                      animate={{ opacity: 1, height: 'auto' }}
                      exit={{ opacity: 0, height: 0 }}
                      className="space-y-2"
                    >
                      <Label htmlFor="custom-filename" className="text-xs text-muted-foreground">
                        {t('newDownload.fileName')}
                      </Label>
                      <Input
                        id="custom-filename"
                        value={customFilename}
                        onChange={(e) => handleFilenameChange(e.target.value)}
                        placeholder={t('newDownload.filenamePlaceholder')}
                        className="h-8 text-sm"
                      />
                      {filenameEdited && customFilename !== filename && (
                        <div className="flex items-center gap-2">
                          <span className="text-xs text-muted-foreground">{t('newDownload.original', { name: filename })}</span>
                          <Button
                            variant="ghost"
                            size="sm"
                            onClick={() => {
                              setCustomFilename(filename);
                              setFilenameEdited(false);
                            }}
                            className="h-5 px-1.5 text-xs"
                          >
                            {t('newDownload.reset')}
                          </Button>
                        </div>
                      )}
                    </motion.div>
                  )}
                </AnimatePresence>
              </motion.div>
            )}
          </AnimatePresence>

          {/* Destination */}
          <div className="space-y-1.5">
            <Label htmlFor="destination" className="flex items-center gap-2 text-xs font-medium text-muted-foreground">
              <Folder className="h-3.5 w-3.5" />
              {t('newDownload.saveTo')}
            </Label>
            <div className="flex gap-2">
              <Input
                id="destination"
                value={destination}
                onChange={(e) => handleDestinationChange(e.target.value)}
                placeholder={t('newDownload.destinationPlaceholder')}
                className="h-9 flex-1 text-sm"
              />
              <Button
                variant="outline"
                className="h-9"
                onClick={handleBrowseDestination}
              >
                {t('newDownload.browse')}
              </Button>
            </div>
            {/* Remember path for category - only show when path is customized and category is selected */}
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
                  <Label htmlFor="remember-path" className="flex items-center gap-2 text-sm text-muted-foreground cursor-pointer">
                    <Save className="h-3 w-3" />
                    {t('newDownload.rememberPath', { category: categories.get(categoryId)?.name || thisCategoryLabel })}
                  </Label>
                </motion.div>
              )}
            </AnimatePresence>
          </div>

          {/* Category & Queue Selection (side-by-side compact 2-column layout) */}
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
          <div className="space-y-1.5">
            <Label htmlFor="category" className="flex items-center gap-2 text-xs font-medium text-muted-foreground">
              <Tag className="h-3.5 w-3.5" />
              {t('newDownload.category')}
              {categoryId && (
                <span className="text-[10px] font-normal text-primary">{t('newDownload.autoDetected')}</span>
              )}
            </Label>
            <Select value={categoryId || 'none'} onValueChange={handleCategoryChange}>
              <SelectTrigger className="h-9">
                <SelectValue placeholder={t('newDownload.selectCategory')} />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="none">
                  <div className="flex items-center gap-2 text-muted-foreground">
                    {t('newDownload.noCategory')}
                  </div>
                </SelectItem>
                {Array.from(categories.values()).map((category) => (
                  <SelectItem key={category.id} value={category.id}>
                    <div className="flex items-center gap-2">
                      <div
                        className="h-3 w-3 rounded-full"
                        style={{ backgroundColor: category.color }}
                      />
                      {category.name}
                    </div>
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>

          <div className="space-y-1.5">
            <Label htmlFor="queue" className="text-xs font-medium text-muted-foreground">{t('newDownload.queue')}</Label>
            <Select value={queueId} onValueChange={setQueueId}>
              <SelectTrigger className="h-9">
                <SelectValue placeholder={t('newDownload.selectQueue')} />
              </SelectTrigger>
              <SelectContent>
                {queues.map((queue) => (
                  <SelectItem key={queue.id} value={queue.id}>
                    <div className="flex items-center gap-2">
                      <div
                        className="h-3 w-3 rounded-full"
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

        {/* Footer. Start / Download Later only require a URL + destination — they
            are intentionally NOT gated on the probe, so a download can be started
            immediately even while the file size is still being detected. */}
        <DialogFooter className="shrink-0 flex-row items-center justify-end gap-2 border-t px-5 py-3">
          <Button
            variant="ghost"
            onClick={() => setShowNewDownloadDialog(false)}
          >
            {t('common.cancel')}
          </Button>
          <Button
            variant="outline"
            onClick={() => handleAddDownload(true)}
            disabled={!url || !destination || isAdding}
            title={t('newDownload.downloadLaterTitle')}
          >
            <Clock className="mr-2 h-4 w-4" />
            {t('newDownload.downloadLater')}
          </Button>
          <Button
            onClick={() => handleAddDownload(false)}
            disabled={!url || !destination || isAdding}
          >
            {isAdding ? (
              <>
                <Loader2 className="mr-2 h-4 w-4 animate-spin" />
                {t('newDownload.adding')}
              </>
            ) : (
              <>
                <Download className="mr-2 h-4 w-4" />
                {t('newDownload.startDownload')}
              </>
            )}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
