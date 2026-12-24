import { useState, useEffect, useMemo } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { open } from '@tauri-apps/plugin-dialog';
import { toast } from 'sonner';
import { useTranslation } from 'react-i18next';
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
  DialogFooter,
  useIsStandaloneDialog,
} from '@/components/ui/dialog';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { Checkbox } from '@/components/ui/checkbox';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { ScrollArea } from '@/components/ui/scroll-area';
import { useUIStore } from '@/stores/ui';
import { useSettingsStore } from '@/stores/settings';
import { useQueueStore } from '@/stores/queues';
import { getPendingPlaylist, type PlaylistInfoPayload } from '@/lib/events';
import {
  PlaylistMinimalistic2Icon as ListVideo,
  FolderOpenIcon as FolderOpen,
  DownloadMinimalisticIcon as Download,
  ClockCircleIcon as Clock,
  CheckSquareIcon as CheckSquare,
  StopIcon as Square,
  AddFolderIcon as FolderPlus,
  MusicNoteIcon as Music,
  MinusIcon as Minus,
  CloseIcon as X,
} from '@solar-icons/react/linear';
import { Loader2 } from 'lucide-react';

const isTauri = () =>
  typeof window !== 'undefined' && (window as any).__TAURI_INTERNALS__ !== undefined;

function sanitizePreviewFolder(raw: string): string {
  const cleaned = raw
    .replace(/[/\\:*?"<>|]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
    .replace(/^[. ]+|[. ]+$/g, '');
  return (cleaned || 'Playlist').slice(0, 120);
}

function formatDuration(sec?: number): string {
  if (!sec || !Number.isFinite(sec) || sec <= 0) return '';
  const total = Math.floor(sec);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) {
    return `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
  }
  return `${m}:${String(s).padStart(2, '0')}`;
}

import type { Download as DownloadType } from '@/types';

interface PlaylistDialogProps {
  onStandaloneStarted?: (downloads: DownloadType[], folderHint?: string, expectedCount?: number) => void;
}

export function PlaylistDialog({ onStandaloneStarted }: PlaylistDialogProps = {}) {
  const { t } = useTranslation();
  const isStandalone = useIsStandaloneDialog();
  const { showPlaylistDialog, setShowPlaylistDialog, urlIntakeNonce } = useUIStore();
  const defaultPath = useSettingsStore((s) => s.settings.default_download_path);
  const queuesMap = useQueueStore((s) => s.queues);
  const queues = useMemo(() => Array.from(queuesMap.values()), [queuesMap]);

  const [playlist, setPlaylist] = useState<PlaylistInfoPayload | null>(null);
  const [title, setTitle] = useState('');
  const [baseDest, setBaseDest] = useState('');
  const [createSubfolder, setCreateSubfolder] = useState(true);
  const [prefixIndex, setPrefixIndex] = useState(true);
  const [qualityPolicy, setQualityPolicy] = useState<string>('best');
  const [queueId, setQueueId] = useState<string>('00000000-0000-0000-0000-000000000000');
  const [selectedIndices, setSelectedIndices] = useState<Set<number>>(new Set());
  const [rangeFrom, setRangeFrom] = useState('1');
  const [rangeTo, setRangeTo] = useState('1');
  const [searchFilter, setSearchFilter] = useState('');
  const [isSubmitting, setIsSubmitting] = useState(false);

  useEffect(() => {
    if (!showPlaylistDialog) return;
    const incoming = getPendingPlaylist();
    if (!incoming) return;
    setPlaylist(incoming);
    setTitle(incoming.title || 'Playlist');
    setBaseDest(defaultPath || '');
    setCreateSubfolder(true);
    setPrefixIndex(true);
    setQualityPolicy('best');
    setSearchFilter('');
    const all = new Set<number>(incoming.items.map((_, i) => i));
    setSelectedIndices(all);
    setRangeFrom('1');
    setRangeTo(String(Math.max(1, incoming.items.length)));
  }, [showPlaylistDialog, urlIntakeNonce, defaultPath]);

  const previewFolder = useMemo(() => {
    const base = baseDest || defaultPath || 'Downloads/BarqBeam';
    if (!createSubfolder) return base;
    const sep = base.includes('\\') ? '\\' : '/';
    const trimmedBase = base.replace(/[\\/]+$/, '');
    return `${trimmedBase}${sep}${sanitizePreviewFolder(title)}`;
  }, [baseDest, defaultPath, createSubfolder, title]);

  const filteredItems = useMemo(() => {
    if (!playlist) return [];
    const q = searchFilter.trim().toLowerCase();
    return playlist.items
      .map((item, idx) => ({ item, idx }))
      .filter(({ item }) => !q || item.title.toLowerCase().includes(q));
  }, [playlist, searchFilter]);

  const toggleItem = (idx: number) => {
    setSelectedIndices((prev) => {
      const next = new Set(prev);
      if (next.has(idx)) next.delete(idx);
      else next.add(idx);
      return next;
    });
  };

  const selectAll = () => {
    if (!playlist) return;
    setSelectedIndices(new Set(filteredItems.map((x) => x.idx)));
  };

  const selectNone = () => {
    setSelectedIndices(new Set());
  };

  const applyRange = () => {
    if (!playlist) return;
    const from = Math.max(1, parseInt(rangeFrom, 10) || 1);
    const to = Math.min(playlist.items.length, parseInt(rangeTo, 10) || playlist.items.length);
    const lo = Math.min(from, to);
    const hi = Math.max(from, to);
    const next = new Set<number>();
    for (let i = lo - 1; i < hi; i++) next.add(i);
    setSelectedIndices(next);
  };

  const handleBrowse = async () => {
    if (!isTauri()) return;
    try {
      const selected = await open({
        directory: true,
        multiple: false,
        defaultPath: baseDest || defaultPath || undefined,
      });
      if (selected && typeof selected === 'string') {
        setBaseDest(selected);
      }
    } catch {
      toast.error(t('toasts.dirPickerFailed'));
    }
  };

  const handleSubmit = async (startImmediately: boolean) => {
    if (!playlist || selectedIndices.size === 0 || !isTauri()) return;
    setIsSubmitting(true);
    try {
      const selectedItems = playlist.items.filter((_, i) => selectedIndices.has(i));
      const audioOnly = qualityPolicy === 'audio';
      const preferredQuality =
        qualityPolicy !== 'best' && qualityPolicy !== 'audio'
          ? parseInt(qualityPolicy, 10)
          : null;

      const created = await invoke<DownloadType[]>('submit_playlist_download', {
        options: {
          title: title.trim() || playlist.title || 'Playlist',
          source_url: playlist.source_url,
          base_destination: baseDest || defaultPath || null,
          create_subfolder: createSubfolder,
          prefix_index: prefixIndex,
          preferred_quality: preferredQuality,
          audio_only: audioOnly,
          start_immediately: startImmediately,
          queue_id: queueId,
          cookies: playlist.cookies || null,
          headers: playlist.headers || null,
          items: selectedItems,
        },
      });

      toast.success(
        startImmediately
          ? t('playlist.startedToast', { count: selectedItems.length, folder: sanitizePreviewFolder(title) })
          : t('playlist.queuedToast', { count: selectedItems.length, folder: sanitizePreviewFolder(title) })
      );
      if (onStandaloneStarted && startImmediately) {
        onStandaloneStarted(created || [], previewFolder, selectedItems.length);
      }
      setShowPlaylistDialog(false);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      toast.error(t('toasts.addDownloadsFailed'), { description: msg });
    } finally {
      setIsSubmitting(false);
    }
  };

  const firstItemSample = useMemo(() => {
    if (!playlist) return '';
    const first = playlist.items.find((_, i) => selectedIndices.has(i)) || playlist.items[0];
    if (!first) return '';
    const stem = sanitizePreviewFolder(first.title);
    const ext = qualityPolicy === 'audio' ? 'm4a' : 'mp4';
    return prefixIndex ? `01 - ${stem}.${ext}` : `${stem}.${ext}`;
  }, [playlist, selectedIndices, prefixIndex, qualityPolicy]);

  if (!playlist) return null;

  return (
    <Dialog open={showPlaylistDialog} onOpenChange={setShowPlaylistDialog}>
      <DialogContent className="sm:max-w-[680px] max-h-[88vh] flex flex-col bg-background">
        <DialogHeader
          data-tauri-drag-region={isStandalone ? '' : undefined}
          className="shrink-0 flex-row items-center gap-3 space-y-0"
        >
          <DialogTitle
            data-tauri-drag-region={isStandalone ? '' : undefined}
            className="flex items-center gap-2 flex-1 min-w-0"
          >
            <ListVideo className="w-5 h-5 text-primary pointer-events-none shrink-0" />
            <span>{t('playlist.title')}</span>
            <span className="text-xs font-normal text-muted-foreground ms-auto px-2 py-0.5 rounded-full bg-muted tabular-nums">
              {t('playlist.itemCount', {
                selected: selectedIndices.size,
                total: playlist.items.length,
              })}
            </span>
          </DialogTitle>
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
                onClick={() => setShowPlaylistDialog(false)}
                className="h-7 w-7 rounded-full inline-flex items-center justify-center text-muted-foreground hover:text-white hover:bg-destructive transition-colors"
                title="Close"
                aria-label="Close"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          )}
        </DialogHeader>

        <div className="space-y-4 overflow-y-auto pr-1">
          {/* Playlist Name & Subfolder */}
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
            <div className="space-y-1.5">
              <Label>{t('playlist.nameLabel')}</Label>
              <Input
                value={title}
                onChange={(e) => setTitle(e.target.value)}
                placeholder="Playlist Title"
              />
            </div>

            <div className="space-y-1.5">
              <Label>{t('playlist.saveLocation')}</Label>
              <div className="flex gap-2">
                <Input
                  value={baseDest}
                  onChange={(e) => setBaseDest(e.target.value)}
                  className="font-mono text-xs"
                />
                <Button type="button" variant="outline" size="icon" onClick={handleBrowse}>
                  <FolderOpen className="w-4 h-4" />
                </Button>
              </div>
            </div>
          </div>

          {/* Dedicated Subfolder Preview & Naming Options */}
          <div className="rounded-lg border bg-muted/40 p-3 space-y-2.5 text-xs">
            <div className="flex flex-wrap items-center gap-5">
              <label className="flex items-center gap-2 cursor-pointer">
                <Checkbox
                  checked={createSubfolder}
                  onCheckedChange={(v) => setCreateSubfolder(Boolean(v))}
                />
                <FolderPlus className="w-3.5 h-3.5 text-primary" />
                <span className="font-medium">{t('playlist.createSubfolder')}</span>
              </label>

              <label className="flex items-center gap-2 cursor-pointer">
                <Checkbox
                  checked={prefixIndex}
                  onCheckedChange={(v) => setPrefixIndex(Boolean(v))}
                />
                <span className="font-medium">{t('playlist.prefixIndex')}</span>
              </label>
            </div>

            <div className="text-muted-foreground font-mono truncate" title={previewFolder}>
              📁 {previewFolder}
              {firstItemSample ? (createSubfolder ? `/${firstItemSample}` : `/${firstItemSample}`) : ''}
            </div>
          </div>

          {/* Quality + Queue + Range Bar */}
          <div className="grid grid-cols-2 sm:grid-cols-4 gap-3 items-end">
            <div className="space-y-1">
              <Label className="text-xs">{t('playlist.qualityLabel')}</Label>
              <Select value={qualityPolicy} onValueChange={setQualityPolicy}>
                <SelectTrigger className="h-8 text-xs">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="best">{t('playlist.qualityBest')}</SelectItem>
                  <SelectItem value="1080">1080p HD</SelectItem>
                  <SelectItem value="720">720p HD</SelectItem>
                  <SelectItem value="480">480p SD</SelectItem>
                  <SelectItem value="audio">
                    <span className="flex items-center gap-1">
                      <Music className="w-3 h-3" /> {t('playlist.audioOnly')}
                    </span>
                  </SelectItem>
                </SelectContent>
              </Select>
            </div>

            <div className="space-y-1">
              <Label className="text-xs">{t('downloads.queue')}</Label>
              <Select value={queueId} onValueChange={setQueueId}>
                <SelectTrigger className="h-8 text-xs">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="00000000-0000-0000-0000-000000000000">
                    {t('queues.default')}
                  </SelectItem>
                  {queues
                    .filter((q) => q.id !== '00000000-0000-0000-0000-000000000000')
                    .map((q) => (
                      <SelectItem key={q.id} value={q.id}>
                        {q.name}
                      </SelectItem>
                    ))}
                </SelectContent>
              </Select>
            </div>

            <div className="col-span-2 flex items-center gap-1.5">
              <Input
                value={rangeFrom}
                onChange={(e) => setRangeFrom(e.target.value)}
                className="h-8 w-16 text-xs text-center"
                type="number"
                min={1}
                max={playlist.items.length}
              />
              <span className="text-xs text-muted-foreground">–</span>
              <Input
                value={rangeTo}
                onChange={(e) => setRangeTo(e.target.value)}
                className="h-8 w-16 text-xs text-center"
                type="number"
                min={1}
                max={playlist.items.length}
              />
              <Button type="button" variant="secondary" size="sm" className="h-8 text-xs" onClick={applyRange}>
                {t('playlist.applyRange')}
              </Button>
            </div>
          </div>

          {/* Selection toolbar */}
          <div className="flex items-center justify-between gap-2">
            <Input
              value={searchFilter}
              onChange={(e) => setSearchFilter(e.target.value)}
              placeholder={t('playlist.filterPlaceholder')}
              className="h-8 text-xs max-w-[240px]"
            />
            <div className="flex items-center gap-2">
              <Button type="button" variant="ghost" size="sm" className="h-7 text-xs" onClick={selectAll}>
                <CheckSquare className="w-3.5 h-3.5 me-1" />
                {t('batchImport.selectAll')}
              </Button>
              <Button type="button" variant="ghost" size="sm" className="h-7 text-xs" onClick={selectNone}>
                <Square className="w-3.5 h-3.5 me-1" />
                {t('batchImport.selectNone')}
              </Button>
            </div>
          </div>

          {/* Scrollable Item List */}
          <ScrollArea className="h-[220px] rounded-md border">
            <div className="divide-y">
              {filteredItems.map(({ item, idx }) => {
                const checked = selectedIndices.has(idx);
                return (
                  <label
                    key={`${idx}-${item.page_url}`}
                    className="flex items-center gap-3 px-3 py-2 hover:bg-muted/50 cursor-pointer text-xs"
                  >
                    <Checkbox checked={checked} onCheckedChange={() => toggleItem(idx)} />
                    <span className="w-7 text-muted-foreground font-mono text-right shrink-0">
                      {String(idx + 1).padStart(2, '0')}
                    </span>
                    <span className="flex-1 truncate font-medium" title={item.title}>
                      {item.title}
                    </span>
                    {item.duration ? (
                      <span className="text-muted-foreground font-mono shrink-0">
                        {formatDuration(item.duration)}
                      </span>
                    ) : null}
                  </label>
                );
              })}
            </div>
          </ScrollArea>
        </div>

        <DialogFooter className="gap-2 pt-3 border-t">
          <Button
            type="button"
            variant="outline"
            disabled={isSubmitting || selectedIndices.size === 0}
            onClick={() => handleSubmit(false)}
          >
            <Clock className="w-4 h-4 me-1.5" />
            {t('playlist.addToQueue')}
          </Button>
          <Button
            type="button"
            disabled={isSubmitting || selectedIndices.size === 0}
            onClick={() => handleSubmit(true)}
          >
            {isSubmitting ? (
              <Loader2 className="w-4 h-4 me-1.5 animate-spin" />
            ) : (
              <Download className="w-4 h-4 me-1.5" />
            )}
            {t('playlist.downloadSelected', { count: selectedIndices.size })}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
