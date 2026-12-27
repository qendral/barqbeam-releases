import { useState, useCallback, useEffect } from "react";
import { motion, AnimatePresence } from "framer-motion";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";
import { useTranslation } from "react-i18next";
import {
  FileIcon,
  CheckCircleIcon as CheckCircle2,
  CloseCircleIcon as XCircle,
  PauseIcon as Pause,
  PlayIcon as Play,
  ClockCircleIcon as Clock,
  MenuDotsIcon as MoreHorizontal,
  FolderOpenIcon as FolderOpen,
  TrashBinTrashIcon as Trash2,
  SquareTopDownIcon as ExternalLink,
  InfoCircleIcon as Info,
  CopyIcon as Copy,
  RestartIcon as RefreshCw,
  DangerTriangleIcon as AlertTriangle,
  LinkIcon as Link2,
  StopIcon as Square,
  ChecklistMinimalisticIcon as ListTodo,
  AltArrowDownIcon as ChevronDown,
  AltArrowRightIcon as ChevronRight,
  SpeedometerMaxIcon as Gauge,
  BoltIcon as Zap,
  CheckSquareIcon as CheckSquare,
} from "@solar-icons/react/linear";
import { Progress } from "@/components/ui/progress";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
  ContextMenuSub,
  ContextMenuSubContent,
  ContextMenuSubTrigger,
} from "@/components/ui/context-menu";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
} from "@/components/ui/dropdown-menu";
import { DeleteConfirmDialog } from "@/components/dialogs/DeleteConfirmDialog";
import { useDownloadStore } from "@/stores/downloads";
import { useQueueStore, useQueuesArray } from "@/stores/queues";
import { useCategoryStore } from "@/stores/categories";
import { getCategoryIcon } from "@/lib/categoryIcons";
import { formatBytes, formatSpeed, formatDuration } from "@/lib/utils";
import { cn } from "@/lib/utils";
import { DownloadInfoDialog } from "@/components/dialogs/DownloadInfoDialog";
import { useFileDrag, canDragDownload } from "@/hooks/useFileDrag";
import type { Download, DownloadStatus } from "@/types";

// Check if we're in Tauri context
const isTauri = () => typeof window !== 'undefined' && (window as any).__TAURI_INTERNALS__ !== undefined;

interface DownloadItemProps {
  download: Download & { speed?: number; eta?: number | null };
  isFocused?: boolean;
}

export function DownloadItem({ download, isFocused = false }: DownloadItemProps) {
  const { t } = useTranslation();
  const { selectedIds, toggleSelected, removeDownload, updateStatus, updateDownload, moveToQueue, setFocusedId } = useDownloadStore();
  const isSelected = selectedIds.has(download.id);
  const isSelectionMode = selectedIds.size > 0; // Selection mode is active when any items are selected
  const queue = useQueueStore((s) => s.queues.get(download.queue_id));
  const queues = useQueuesArray();
  const category = useCategoryStore((s) => download.category_id ? s.categories.get(download.category_id) : null);
  const [showInfoDialog, setShowInfoDialog] = useState(false);
  const [openInfoInRefreshMode, setOpenInfoInRefreshMode] = useState(false);
  const [isExpanded, setIsExpanded] = useState(false);
  const [showRemoveDialog, setShowRemoveDialog] = useState(false);
  const [speedLimitInput, setSpeedLimitInput] = useState<string>(
    download.speed_limit ? Math.round(download.speed_limit / 1024).toString() : ""
  );
  
  // File drag-out support for completed downloads
  const { handleDragStart: handleFileDragStart, isSupported: isDragSupported } = useFileDrag({
    onDragEnd: (dropped) => {
      if (dropped) {
        toast.success(t('toasts.fileDropped'));
      }
    },
  });
  const canDrag = canDragDownload(download) && isDragSupported;

  // Sync speedLimitInput when download changes
  useEffect(() => {
    if (download.speed_limit) {
      setSpeedLimitInput(Math.round(download.speed_limit / 1024).toString());
    } else {
      setSpeedLimitInput("");
    }
  }, [download.speed_limit]);
  const [fileExists, setFileExists] = useState<boolean | null>(null);

  const progress = download.size
    ? (download.downloaded / download.size) * 100
    : 0;

  // Get effective speed limit for display
  const effectiveSpeedLimit = download.speed_limit || null;

  // Check if file exists for completed downloads
  useEffect(() => {
    if (isTauri() && download.status === "completed" && fileExists === null) {
      const checkFile = async () => {
        try {
          const exists = await invoke<boolean>("file_exists", { 
            path: `${download.destination}/${download.filename}` 
          });
          setFileExists(exists);
        } catch (err) {
          console.error("Failed to check file existence:", err);
          setFileExists(true); // Assume exists on error
        }
      };
      checkFile();
    }
  }, [download.status, download.destination, download.filename, fileExists]);


  const handlePause = useCallback(async (e?: React.MouseEvent) => {
    e?.stopPropagation();
    // Update local state immediately
    updateStatus(download.id, "paused", null);
    
    if (isTauri()) {
      try {
        await invoke("pause_download", { id: download.id });
        toast.success(t('toasts.downloadPaused'));
      } catch (err) {
        console.error("Failed to pause download:", err);
        // Revert on failure
        updateStatus(download.id, "downloading", null);
        toast.error(t('toasts.pauseFailed'));
      }
    }
  }, [download.id, updateStatus, t]);

  const handleResume = useCallback(async (e?: React.MouseEvent) => {
    e?.stopPropagation();
    // Update local state immediately
    updateStatus(download.id, "downloading", null);
    
    if (isTauri()) {
      try {
        await invoke("resume_download", { id: download.id });
        toast.success(t('toasts.downloadResumed'));
      } catch (err) {
        console.error("Failed to resume download:", err);
        // Revert on failure
        updateStatus(download.id, "paused", null);
        toast.error(t('toasts.resumeFailed'));
      }
    }
  }, [download.id, updateStatus, t]);

  const handleCancel = useCallback(async (e?: React.MouseEvent) => {
    e?.stopPropagation();
    if (isTauri()) {
      try {
        await invoke("cancel_download", { id: download.id });
        toast.success(t('toasts.downloadCancelled'));
      } catch (err) {
        console.error("Failed to cancel download:", err);
        toast.error(t('toasts.cancelFailed'));
      }
    }
    updateStatus(download.id, "cancelled", null);
  }, [download.id, updateStatus, t]);

  const handleRemove = useCallback(async (e?: React.MouseEvent) => {
    e?.stopPropagation();
    // Show the dialog
    setShowRemoveDialog(true);
  }, []);

  const handleCopyUrl = useCallback(async (e?: React.MouseEvent) => {
    e?.stopPropagation();
    try {
      await navigator.clipboard.writeText(download.url);
      toast.success(t('toasts.urlCopied'));
    } catch (err) {
      toast.error(t('toasts.copyUrlFailed'));
    }
  }, [download.url, t]);

  const handleOpenFolder = useCallback(async (e?: React.MouseEvent) => {
    e?.stopPropagation();
    if (isTauri()) {
      try {
        if (download.status === "completed") {
          const filePath = `${download.destination}/${download.filename}`;
          try {
            await invoke("show_in_folder", { path: filePath });
            return;
          } catch {
            // Fall through to opening the folder itself if the file was moved
          }
        }
        await invoke("open_folder", { path: download.destination });
      } catch (err) {
        console.error("Failed to open folder:", err);
        toast.error(t('toasts.openFolderFailed'));
      }
    } else {
      toast.info(t('toasts.openFolderDesktopOnly'));
    }
  }, [download.destination, download.filename, download.status, t]);

  const handleOpenFile = useCallback(async (e?: React.MouseEvent) => {
    e?.stopPropagation();
    if (isTauri() && download.status === "completed") {
      try {
        const filePath = `${download.destination}/${download.filename}`;
        await invoke("open_file", { path: filePath });
      } catch (err) {
        console.error("Failed to open file:", err);
        toast.error(t('toasts.openFileFailed'));
      }
    } else {
      toast.info(t('toasts.fileNotAvailable'));
    }
  }, [download.destination, download.filename, download.status, t]);

  const handleShowInfo = useCallback((e?: React.MouseEvent) => {
    e?.stopPropagation();
    setShowInfoDialog(true);
  }, []);

  const handleRedownload = useCallback(async (e?: React.MouseEvent) => {
    e?.stopPropagation();
    
    if (isTauri()) {
      try {
        // Retry the existing download instead of creating a new one
        await invoke("retry_download", { id: download.id });
        toast.success(t('toasts.downloadRestarted'));
      } catch (err) {
        console.error("Failed to retry download:", err);
        toast.error(t('toasts.restartFailed'));
      }
    } else {
      // Fallback: just update status to pending
      updateStatus(download.id, "pending", null);
      toast.info(t('toasts.queuedForRetry'));
    }
  }, [download.url, download.destination, download.queue_id, download.id, updateStatus, t]);

  const handleMoveToQueue = useCallback((newQueueId: string) => {
    moveToQueue([download.id], newQueueId);
    toast.success(t('toasts.movedToQueue'));
  }, [download.id, moveToQueue, t]);

  const handleSpeedLimitChange = useCallback(async (newLimit: number | null) => {
    // Convert KB/s to bytes/s, 0 means unlimited
    const limitBytes = newLimit === 0 ? 0 : newLimit ? newLimit * 1024 : null;
    
    // Update local state
    updateDownload(download.id, { speed_limit: limitBytes });
    
    // Update backend
    if (isTauri()) {
      try {
        await invoke("update_download", { 
          id: download.id, 
          updates: { speed_limit: limitBytes }
        });
        toast.success(limitBytes === 0 ? t('toasts.speedLimitDisabled') :
                     limitBytes ? t('toasts.speedLimitSet', { n: newLimit }) : t('toasts.usingQueueSpeedLimit'));
      } catch (err) {
        console.error("Failed to update speed limit:", err);
      }
    }
  }, [download.id, updateDownload, t]);

  const handleToggleExpand = useCallback((e: React.MouseEvent) => {
    e.stopPropagation();
    setIsExpanded(!isExpanded);
  }, [isExpanded]);

  // Determine which primary action button to show
  const renderPrimaryAction = () => {
    switch (download.status) {
      case "downloading":
        return (
          <Button
            variant="ghost"
            size="icon"
            className="h-8 w-8 rounded-full shrink-0 text-amber-500 hover:text-amber-500 hover:bg-amber-500/15"
            onClick={handlePause}
            title={t('common.pause')}
          >
            <Pause className="h-4 w-4" />
          </Button>
        );
      case "paused":
        return (
          <Button
            variant="ghost"
            size="icon"
            className="h-8 w-8 rounded-full shrink-0 text-emerald-500 hover:text-emerald-500 hover:bg-emerald-500/15"
            onClick={handleResume}
            title={t('common.resume')}
          >
            <Play className="h-4 w-4" />
          </Button>
        );
      case "failed":
        return (
          <Button
            variant="ghost"
            size="icon"
            className="h-8 w-8 rounded-full shrink-0 text-primary hover:bg-primary/15"
            onClick={handleRedownload}
            title={t('common.retry')}
          >
            <RefreshCw className="h-4 w-4" />
          </Button>
        );
      case "expired_link": {
        const canAutoRefreshYouTube =
          download.url.includes("googlevideo.com/videoplayback") &&
          Boolean(download.page_url && /(youtube\.com|youtu\.be)/i.test(download.page_url));
        if (canAutoRefreshYouTube) {
          return (
            <Button
              variant="ghost"
              size="icon"
              className="h-8 w-8 rounded-full shrink-0 text-amber-500 hover:text-amber-500 hover:bg-amber-500/15"
              onClick={handleResume}
              title={t('common.resume')}
            >
              <Play className="h-4 w-4" />
            </Button>
          );
        }
        return (
          <Button
            variant="ghost"
            size="icon"
            className="h-8 w-8 rounded-full shrink-0 text-amber-500 hover:text-amber-500 hover:bg-amber-500/15"
            onClick={() => {
              setOpenInfoInRefreshMode(true);
              setShowInfoDialog(true);
            }}
            title={t('downloadItem.refreshAddress')}
          >
            <Link2 className="h-4 w-4" />
          </Button>
        );
      }
      case "cancelled":
        return (
          <Button
            variant="ghost"
            size="icon"
            className="h-8 w-8 rounded-full shrink-0 text-primary hover:bg-primary/15"
            onClick={handleRedownload}
            title={t('downloadItem.redownload')}
          >
            <RefreshCw className="h-4 w-4" />
          </Button>
        );
      case "completed":
        return (
          <Button
            variant="ghost"
            size="icon"
            className="h-8 w-8 rounded-full shrink-0 text-muted-foreground hover:text-foreground hover:bg-muted"
            onClick={handleOpenFolder}
            title={t('categories.openFolder')}
          >
            <FolderOpen className="h-4 w-4" />
          </Button>
        );
      case "queued":
      case "pending":
        return (
          <Button
            variant="ghost"
            size="icon"
            className="h-8 w-8 rounded-full shrink-0 text-emerald-500 hover:text-emerald-500 hover:bg-emerald-500/15"
            onClick={handleResume}
            title={t('common.start')}
          >
            <Play className="h-4 w-4" />
          </Button>
        );
      default:
        return null;
    }
  };

  // Menu items for both context menu and dropdown
  const renderMenuItems = (isDropdown: boolean) => {
    const MenuItem = isDropdown ? DropdownMenuItem : ContextMenuItem;
    const MenuSeparator = isDropdown ? DropdownMenuSeparator : ContextMenuSeparator;
    const MenuSub = isDropdown ? DropdownMenuSub : ContextMenuSub;
    const MenuSubTrigger = isDropdown ? DropdownMenuSubTrigger : ContextMenuSubTrigger;
    const MenuSubContent = isDropdown ? DropdownMenuSubContent : ContextMenuSubContent;

    return (
      <>
        {/* Status-specific actions */}
        {download.status === "completed" && (
          <>
            <MenuItem onClick={handleOpenFile}>
              <ExternalLink className="h-4 w-4 me-2" />
              {t('downloadItem.openFile')}
            </MenuItem>
            <MenuItem onClick={handleOpenFolder}>
              <FolderOpen className="h-4 w-4 me-2" />
              {t('categories.openFolder')}
            </MenuItem>
            <MenuSeparator />
          </>
        )}

        {download.status === "downloading" && (
          <MenuItem onClick={handlePause}>
            <Pause className="h-4 w-4 me-2" />
            {t('common.pause')}
          </MenuItem>
        )}

        {download.status === "paused" && (
          <MenuItem onClick={handleResume}>
            <Play className="h-4 w-4 me-2" />
            {t('common.resume')}
          </MenuItem>
        )}

        {download.status === "failed" && (
          <MenuItem onClick={handleRedownload}>
            <RefreshCw className="h-4 w-4 me-2" />
            {t('downloadItem.retryDownload')}
          </MenuItem>
        )}

        {(download.status === "expired_link" ||
          download.status === "failed" ||
          download.status === "paused") && (
          <MenuItem
            onClick={() => {
              setOpenInfoInRefreshMode(true);
              setShowInfoDialog(true);
            }}
          >
            <Link2 className="h-4 w-4 me-2" />
            {t('downloadItem.refreshAddress')}
          </MenuItem>
        )}

        {download.status === "cancelled" && (
          <MenuItem onClick={handleRedownload}>
            <RefreshCw className="h-4 w-4 me-2" />
            {t('downloadItem.redownload')}
          </MenuItem>
        )}

        {(download.status === "downloading" || download.status === "paused") && (
          <MenuItem onClick={handleCancel}>
            <Square className="h-4 w-4 me-2" />
            {t('downloadItem.stopDownload')}
          </MenuItem>
        )}

        {(download.status === "queued" || download.status === "pending") && (
          <MenuItem onClick={handleResume}>
            <Play className="h-4 w-4 me-2" />
            {t('downloadItem.startNow')}
          </MenuItem>
        )}

        <MenuSeparator />

        {/* Info */}
        <MenuItem onClick={handleShowInfo}>
          <Info className="h-4 w-4 me-2" />
          {t('downloadItem.showInfo')}
        </MenuItem>

        {/* Copy URL */}
        <MenuItem onClick={handleCopyUrl}>
          <Copy className="h-4 w-4 me-2" />
          {t('downloadItem.copyUrl')}
        </MenuItem>

        {/* Move to Queue */}
        <MenuSub>
          <MenuSubTrigger>
            <ListTodo className="h-4 w-4 me-2" />
            {t('toolbar.moveToQueue')}
          </MenuSubTrigger>
          <MenuSubContent>
            {queues.map((q) => (
              <MenuItem
                key={q.id}
                onClick={() => handleMoveToQueue(q.id)}
                className={q.id === download.queue_id ? "bg-accent" : ""}
              >
                <div
                  className="w-2.5 h-2.5 rounded-full me-2"
                  style={{ backgroundColor: q.color }}
                />
                {q.name}
              </MenuItem>
            ))}
          </MenuSubContent>
        </MenuSub>

        <MenuSeparator />

        {/* Select option - enters selection mode */}
        <MenuItem onClick={() => toggleSelected(download.id)}>
          <CheckSquare className="h-4 w-4 me-2" />
          {isSelected ? t('downloadItem.deselect') : t('downloadItem.select')}
        </MenuItem>

        {/* Remove option */}
        <MenuItem onClick={handleRemove} className="text-destructive focus:text-destructive">
          <Trash2 className="h-4 w-4 me-2" />
          {t('common.remove')}
        </MenuItem>
      </>
    );
  };

  return (
    <>
      <ContextMenu>
        <ContextMenuTrigger asChild>
          <div
            data-download-item="true"
            draggable={canDrag}
            onDragStart={(e) => handleFileDragStart(e, download)}
            className={cn(
              "rounded-2xl border border-border/80 bg-background/70 hover:bg-background/95 hover:border-primary/30 transition-[background-color,border-color,box-shadow] group overflow-hidden",
              isSelected && "border-primary/60 bg-primary/10",
              isFocused && "ring-2 ring-primary/40 ring-inset",
              canDrag && "cursor-grab active:cursor-grabbing",
            )}
            onClick={() => {
              // ALWAYS set focus when clicking anywhere on the item
              setFocusedId(download.id);
            }}
          >
            {/* Main Row — BarqBeam precision strip */}
            <div
              className="flex items-center gap-3.5 px-3.5 py-3 cursor-pointer"
              onClick={(e) => {
                const target = e.target as HTMLElement;
                const isCheckbox = target.closest('.checkbox') || target.closest('[role="checkbox"]');
                const isButton = target.closest('button');
                const isDropdown = target.closest('[data-radix-dropdown-menu-trigger]');

                if (isCheckbox || isButton || isDropdown) return;

                if (isSelectionMode || e.shiftKey) {
                  toggleSelected(download.id, e.shiftKey);
                } else {
                  setIsExpanded(!isExpanded);
                }
              }}
            >
              {/* Checkbox - only visible in selection mode */}
              {isSelectionMode && (
                <Checkbox
                  className="checkbox"
                  checked={isSelected}
                  onCheckedChange={() => toggleSelected(download.id)}
                  onClick={(e) => e.stopPropagation()}
                />
              )}

              {/* Category / File Icon Well + Status Corner Dot */}
              {(() => {
                const iconConfig = category
                  ? getCategoryIcon(category.icon, category.name)
                  : null;
                const CategoryIcon = iconConfig?.icon;
                const dotColor: Record<DownloadStatus, string> = {
                  completed: "bg-emerald-500",
                  downloading: "bg-primary",
                  paused: "bg-amber-500",
                  failed: "bg-destructive",
                  deleted: "bg-destructive",
                  expired_link: "bg-amber-500",
                  queued: "bg-muted-foreground/60",
                  pending: "bg-muted-foreground/60",
                  cancelled: "bg-muted-foreground/50",
                };
                return (
                  <div className="relative shrink-0 w-10 h-10 rounded-xl bg-muted/70 border border-border/60 flex items-center justify-center">
                    {download.status === "downloading" ? (
                      <div className="h-[18px] w-[18px] border-2 border-primary/25 border-t-primary rounded-full animate-spin" />
                    ) : CategoryIcon && category ? (
                      <CategoryIcon className="h-[18px] w-[18px]" style={{ color: category.color }} />
                    ) : (
                      <StatusIcon status={download.status} />
                    )}
                    <span
                      className={cn(
                        "absolute -bottom-0.5 -end-0.5 h-3 w-3 rounded-full ring-2 ring-background",
                        dotColor[download.status]
                      )}
                    />
                  </div>
                );
              })()}

              {/* Primary Identity: Filename + Quiet Dot-Separated Metadata */}
              <div className="flex-1 min-w-0 overflow-hidden">
                <div className="flex items-center gap-1.5 min-w-0">
                  <span className="text-sm font-medium text-foreground truncate" dir="auto">
                    {download.filename}
                  </span>
                  {(download.url.toLowerCase().startsWith("magnet:") ||
                    download.url.toLowerCase().startsWith("torrent://") ||
                    /\.torrent(\?|$)/i.test(download.url)) && (
                    <span className="shrink-0 rounded-md bg-primary/10 px-1.5 py-0.5 text-[10px] font-semibold tracking-wide text-primary">
                      {t('newDownload.torrentBadge')}
                    </span>
                  )}
                </div>
                <div className="flex items-center gap-1.5 mt-0.5 text-[11px] text-muted-foreground tabular-nums truncate">
                  <span>
                    {formatBytes(download.downloaded)}
                    {download.size ? ` / ${formatBytes(download.size)}` : ""}
                  </span>
                  {category && (
                    <>
                      <span className="opacity-50">·</span>
                      <span style={{ color: category.color }}>{category.name}</span>
                    </>
                  )}
                  {queue && (
                    <>
                      <span className="opacity-50">·</span>
                      <span className="inline-flex items-center gap-1">
                        <span
                          className="h-1.5 w-1.5 rounded-full shrink-0"
                          style={{ backgroundColor: queue.color }}
                        />
                        {queue.name}
                      </span>
                    </>
                  )}
                  {effectiveSpeedLimit && (
                    <>
                      <span className="opacity-50">·</span>
                      <span className="inline-flex items-center gap-0.5">
                        <Gauge className="h-3 w-3" />
                        {Math.round(effectiveSpeedLimit / 1024)} KB/s
                      </span>
                    </>
                  )}
                  {download.status === "completed" && fileExists === false && (
                    <>
                      <span className="opacity-50">·</span>
                      <span className="text-amber-500 font-medium">{t('downloadItem.moved')}</span>
                    </>
                  )}
                </div>
              </div>

              {/* Dedicated Status / Progress Column */}
              <div className="w-40 shrink-0 hidden sm:flex flex-col items-end justify-center gap-1 tabular-nums">
                {(download.status === "downloading" || download.status === "paused") ? (
                  <>
                    <div className="w-full flex items-center gap-2">
                      <div className="flex-1">
                        {download.size ? (
                          <Progress value={progress} className="h-1.5 rounded-full" />
                        ) : (
                          <div className="relative h-1.5 w-full overflow-hidden rounded-full bg-muted">
                            <div
                              className={cn(
                                "h-full bg-primary rounded-full",
                                download.status === "downloading"
                                  ? "animate-[indeterminate_1.5s_ease-in-out_infinite]"
                                  : "w-1/4"
                              )}
                              style={download.status === "paused" ? { width: '25%' } : undefined}
                            />
                          </div>
                        )}
                      </div>
                      <span className="text-[11px] font-medium text-foreground w-8 text-end">
                        {download.size ? `${Math.round(progress)}%` : "—"}
                      </span>
                    </div>
                    <div className="text-[11px] text-muted-foreground truncate max-w-full">
                      {download.status === "downloading" ? (
                        <span className="text-primary font-medium">
                          {download.speed ? formatSpeed(download.speed) : t('status.downloading')}
                          {download.eta ? ` · ${formatDuration(download.eta)}` : ""}
                        </span>
                      ) : (
                        <span className="text-amber-500">{t('status.paused')}</span>
                      )}
                    </div>
                  </>
                ) : (
                  <div className="flex flex-col items-end gap-0.5">
                    <StatusBadge status={download.status} />
                    {download.status === "failed" && download.error && (
                      <span
                        className="text-[10px] text-destructive truncate max-w-[155px]"
                        title={download.error}
                      >
                        {download.error}
                      </span>
                    )}
                  </div>
                )}
              </div>

              {/* Actions */}
              <div className="flex items-center gap-0.5 shrink-0">
                {renderPrimaryAction()}

                <Button
                  variant="ghost"
                  size="icon"
                  className="h-8 w-8 rounded-full shrink-0 text-muted-foreground hover:text-foreground"
                  onClick={handleToggleExpand}
                  title={isExpanded ? "Collapse" : "Details"}
                >
                  {isExpanded ? (
                    <ChevronDown className="h-4 w-4" />
                  ) : (
                    <ChevronRight className="h-4 w-4 rtl:rotate-180" />
                  )}
                </Button>

                <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <Button
                      variant="ghost"
                      size="icon"
                      className="h-8 w-8 rounded-full text-muted-foreground hover:text-foreground"
                      onClick={(e) => e.stopPropagation()}
                    >
                      <MoreHorizontal className="h-4 w-4" />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end" className="rounded-xl">
                    {renderMenuItems(true)}
                  </DropdownMenuContent>
                </DropdownMenu>
              </div>
            </div>

            {/* Expanded Details Panel */}
            <AnimatePresence>
              {isExpanded && (
                <motion.div
                  initial={{ height: 0, opacity: 0 }}
                  animate={{ height: "auto", opacity: 1 }}
                  exit={{ height: 0, opacity: 0 }}
                  transition={{ duration: 0.2 }}
                  className="overflow-hidden border-t border-border/60"
                >
                  <div className="p-3.5 bg-muted/20">
                    <div className="grid grid-cols-1 md:grid-cols-12 gap-3">
                      {/* Transfer Controls & Metadata (compact side panel) */}
                      <div className="md:col-span-5 rounded-2xl border border-border/60 bg-card/80 p-3 flex flex-col gap-3">
                        <div className="grid grid-cols-2 gap-2 text-[11px]">
                          <div className="rounded-xl bg-background/60 border border-border/50 px-2.5 py-2">
                            <div className="text-[10px] text-muted-foreground">{t('downloadItem.queueLabel')}</div>
                            <div className="font-medium text-foreground truncate mt-0.5">
                              {queue?.name ?? t('downloadItem.unknown')}
                            </div>
                          </div>
                          <div className="rounded-xl bg-background/60 border border-border/50 px-2.5 py-2">
                            <div className="text-[10px] text-muted-foreground">{t('downloadItem.createdLabel')}</div>
                            <div className="font-medium text-foreground tabular-nums truncate mt-0.5" title={new Date(download.created_at).toLocaleString()}>
                              {new Date(download.created_at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}
                            </div>
                          </div>
                        </div>

                        <div className="space-y-1.5 pt-1 border-t border-border/50">
                          <div className="flex items-center justify-between">
                            <Label className="text-[11px] font-medium text-muted-foreground flex items-center gap-1.5">
                              <Gauge className="h-3.5 w-3.5 text-primary" />
                              {t('downloadItem.speedLimit')}
                            </Label>
                            <button
                              type="button"
                              onClick={() => handleSpeedLimitChange(0)}
                              className="inline-flex items-center gap-1 text-[10px] font-medium text-muted-foreground hover:text-primary px-2 py-0.5 rounded-full hover:bg-primary/10 transition-colors"
                            >
                              <Zap className="h-3 w-3" />
                              {t('downloadItem.unlimited')}
                            </button>
                          </div>
                          <div className="flex items-center gap-1.5">
                            <div className="relative flex-1 min-w-0">
                              <Input
                                type="number"
                                placeholder={t('downloadItem.unlimited')}
                                value={speedLimitInput}
                                onChange={(e) => setSpeedLimitInput(e.target.value)}
                                className="h-8 text-xs rounded-full bg-background/70 pe-11 tabular-nums"
                                min={0}
                              />
                              <span className="absolute end-3 top-1/2 -translate-y-1/2 text-[10px] text-muted-foreground pointer-events-none">
                                {t('settings.speedLimitUnit')}
                              </span>
                            </div>
                            <Button
                              size="sm"
                              variant="default"
                              className="h-8 px-3.5 text-xs shrink-0"
                              onClick={() => {
                                if (speedLimitInput.trim()) {
                                  const value = parseInt(speedLimitInput);
                                  if (!isNaN(value) && value >= 0) {
                                    handleSpeedLimitChange(value > 0 ? value : 0);
                                  }
                                } else {
                                  handleSpeedLimitChange(0);
                                }
                              }}
                            >
                              {t('common.apply')}
                            </Button>
                          </div>
                        </div>
                      </div>

                      {/* Segments Beam Matrix */}
                      {download.segments && download.segments.length > 0 ? (
                        <div className="md:col-span-7 rounded-2xl border border-border/60 bg-card/80 p-3 flex flex-col gap-2.5">
                          <div className="flex items-center justify-between">
                            <Label className="text-[11px] font-medium text-muted-foreground">
                              {t('downloadItem.segments')}
                            </Label>
                            <span className="text-[10px] tabular-nums font-medium px-2 py-0.5 rounded-full bg-primary/10 text-primary">
                              {download.segments.length}
                            </span>
                          </div>

                          {/* Segmented Beam Bar */}
                          <div className="relative h-2.5 bg-muted rounded-full overflow-hidden">
                            {download.segments.map((segment, idx) => {
                              const isUnknownSize = segment.end > Number.MAX_SAFE_INTEGER / 2;
                              const segmentSize = isUnknownSize ? segment.downloaded : (segment.end - segment.start + 1);
                              const segmentProgress = segment.complete
                                ? 100
                                : (isUnknownSize
                                    ? (segment.downloaded > 0 ? 50 : 0)
                                    : (segmentSize > 0 ? (segment.downloaded / segmentSize) * 100 : 0));
                              const segmentWidth = download.size && download.size > 0 && !isUnknownSize
                                ? (segmentSize / download.size) * 100
                                : 100 / download.segments.length;
                              const leftPosition = isUnknownSize
                                ? (idx * 100 / download.segments.length)
                                : download.segments.slice(0, idx).reduce((acc, s) => {
                                    const sIsUnknown = s.end > Number.MAX_SAFE_INTEGER / 2;
                                    const sSize = sIsUnknown ? s.downloaded : (s.end - s.start + 1);
                                    return acc + (sSize / (download.size || 1)) * 100;
                                  }, 0);

                              return (
                                <div
                                  key={idx}
                                  className="absolute top-0 h-full"
                                  style={{
                                    left: `${leftPosition}%`,
                                    width: `${segmentWidth}%`,
                                  }}
                                  title={t('downloadItem.segmentTitle', { n: idx + 1, detail: isUnknownSize ? formatBytes(segment.downloaded) : Math.round(segmentProgress) + '%' })}
                                >
                                  <div
                                    className={cn(
                                      "h-full transition-[width] duration-300",
                                      segment.complete
                                        ? "bg-emerald-500"
                                        : segment.downloaded > 0
                                          ? "bg-primary"
                                          : "bg-transparent"
                                    )}
                                    style={{
                                      width: segment.complete ? '100%' : `${segmentProgress}%`,
                                    }}
                                  />
                                </div>
                              );
                            })}
                          </div>

                          {/* Compact Aligned Segment Rows */}
                          <div className="max-h-28 overflow-y-auto space-y-1.5 pe-1">
                            {download.segments.map((segment, idx) => {
                              const isUnknownSize = segment.end > Number.MAX_SAFE_INTEGER / 2;
                              const segmentSize = isUnknownSize ? segment.downloaded : (segment.end - segment.start + 1);
                              const segmentProgress = segment.complete
                                ? 100
                                : (isUnknownSize
                                    ? (segment.downloaded > 0 ? 50 : 0)
                                    : (segmentSize > 0 ? (segment.downloaded / segmentSize) * 100 : 0));

                              return (
                                <div
                                  key={idx}
                                  className="flex items-center gap-2.5 px-2.5 py-1.5 rounded-xl bg-background/60 border border-border/50 text-[10px] tabular-nums"
                                >
                                  <span
                                    className={cn(
                                      "h-1.5 w-1.5 rounded-full shrink-0",
                                      segment.complete
                                        ? "bg-emerald-500"
                                        : segment.downloaded > 0
                                          ? "bg-primary"
                                          : "bg-muted-foreground/40"
                                    )}
                                  />
                                  <span className="font-medium text-foreground/80 w-10 shrink-0">
                                    #{idx + 1}
                                  </span>
                                  <div className="flex-1 min-w-0">
                                    <Progress value={segmentProgress} className="h-1.5 rounded-full" />
                                  </div>
                                  <span className="text-muted-foreground shrink-0 text-end min-w-[78px]">
                                    {segment.complete
                                      ? t('downloadItem.complete')
                                      : isUnknownSize
                                        ? t('downloadItem.streaming', { size: formatBytes(segment.downloaded) })
                                        : `${formatBytes(segment.downloaded)} / ${formatBytes(segmentSize)}`}
                                  </span>
                                </div>
                              );
                            })}
                          </div>
                        </div>
                      ) : (
                        <div className="md:col-span-7 rounded-2xl border border-dashed border-border/60 bg-card/50 p-3 flex items-center justify-center text-xs text-muted-foreground">
                          {t('downloadItem.segments')}: —
                        </div>
                      )}
                    </div>
                  </div>
                </motion.div>
              )}
            </AnimatePresence>
          </div>
        </ContextMenuTrigger>

        {/* Context Menu */}
        <ContextMenuContent>
          {renderMenuItems(false)}
        </ContextMenuContent>
      </ContextMenu>

      {/* Info Dialog */}
      <DownloadInfoDialog
        open={showInfoDialog}
        onOpenChange={(v) => {
          setShowInfoDialog(v);
          if (!v) setOpenInfoInRefreshMode(false);
        }}
        download={download}
        initialEditUrl={openInfoInRefreshMode}
      />

      {/* Remove Confirmation Dialog - now using the smart DeleteConfirmDialog */}
      <DeleteConfirmDialog
        open={showRemoveDialog}
        onOpenChange={setShowRemoveDialog}
        download={download}
        onConfirm={async (deleteFile) => {
          setShowRemoveDialog(false);
          
          // Remove from store first
          removeDownload(download.id);
          
          if (isTauri()) {
            try {
              await invoke("delete_download", { id: download.id, delete_file: deleteFile });
              if (deleteFile) {
                toast.success(t('toasts.downloadRemovedWithFile'));
              } else {
                toast.success(t('toasts.downloadRemoved'));
              }
            } catch (err) {
              console.error("Failed to delete download:", err);
              toast.error(t('toasts.removeFailed'));
            }
          } else {
            toast.success(t('toasts.downloadRemoved'));
          }
        }}
      />
    </>
  );
}

function StatusIcon({ status }: { status: DownloadStatus }) {
  switch (status) {
    case "completed":
      return <CheckCircle2 className="h-[18px] w-[18px] text-emerald-500" />;
    case "failed":
      return <XCircle className="h-[18px] w-[18px] text-destructive" />;
    case "expired_link":
      return <AlertTriangle className="h-[18px] w-[18px] text-amber-500" />;
    case "paused":
      return <Pause className="h-[18px] w-[18px] text-amber-500" />;
    case "downloading":
      return (
        <div className="h-[18px] w-[18px] border-2 border-primary/25 border-t-primary rounded-full animate-spin" />
      );
    case "queued":
    case "pending":
      return <Clock className="h-[18px] w-[18px] text-muted-foreground" />;
    default:
      return <FileIcon className="h-[18px] w-[18px] text-muted-foreground" />;
  }
}

function StatusBadge({ status }: { status: DownloadStatus }) {
  const { t } = useTranslation();
  const variants: Record<DownloadStatus, string> = {
    pending: "bg-muted text-muted-foreground",
    downloading: "bg-primary/15 text-primary",
    paused: "bg-amber-500/15 text-amber-500",
    completed: "bg-emerald-500/15 text-emerald-500",
    failed: "bg-destructive/15 text-destructive",
    queued: "bg-muted text-muted-foreground",
    cancelled: "bg-muted text-muted-foreground",
    deleted: "bg-destructive/15 text-destructive",
    expired_link: "bg-amber-500/15 text-amber-500",
  };

  const labels: Record<DownloadStatus, string> = {
    pending: t('status.pending'),
    downloading: t('status.downloading'),
    paused: t('status.paused'),
    completed: t('status.completed'),
    failed: t('status.failed'),
    queued: t('status.queued'),
    cancelled: t('status.cancelled'),
    deleted: t('status.deleted'),
    expired_link: t('status.expiredLink'),
  };

  return (
    <span
      className={cn(
        "text-[10px] font-medium px-2 py-0.5 rounded-full leading-tight",
        variants[status]
      )}
    >
      {labels[status]}
    </span>
  );
}
