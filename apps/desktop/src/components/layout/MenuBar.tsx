import React from "react";
import {
  AddIcon as Plus,
  TrashBinTrashIcon as Trash2,
  ChecklistMinimalisticIcon as ListTodo,
  SettingsMinimalisticIcon as Settings,
  DownloadTwiceSquareIcon as FolderDown,
  MenuDotsIcon as MoreHorizontal,
  ClipboardCheckIcon as ClipboardPaste,
  DownloadMinimalisticIcon as DownloadIcon,
  UploadMinimalisticIcon as Upload,
  InfoCircleIcon as Info,
  PlayIcon as Play,
  PauseIcon as Pause,
  CheckCircleIcon as CheckCircle,
  DangerTriangleIcon as AlertCircle,
  BugIcon as Bug,
  RestartIcon as RefreshCw,
  DatabaseIcon as Database,
  MinusIcon as Minus,
  MaximizeSquareMinimalisticIcon as Square,
  CopyIcon as Copy,
  CloseIcon as X,
} from "@solar-icons/react/linear";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { save, open } from "@tauri-apps/plugin-dialog";
import { writeTextFile, readTextFile } from "@tauri-apps/plugin-fs";
import { toast } from "sonner";
import { useTranslation } from "react-i18next";
import { readClipboardText } from "@/lib/clipboard";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { useUIStore } from "@/stores/ui";
import { useDownloadStore, useFilteredDownloads } from "@/stores/downloads";
import { useQueuesArray } from "@/stores/queues";
import { useSettingsStore } from "@/stores/settings";
import { parseUrls, cn } from "@/lib/utils";
import { setPendingClipboardUrls } from "@/lib/events";
import { UpdateBadge } from "@/components/UpdateNotification";
import type { Download } from "@/types";

const isTauri = () =>
  typeof window !== "undefined" &&
  (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ !==
    undefined;

type MenuVariant = "default" | "primary" | "destructive" | "success" | "warning" | "info";

interface MenuButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  icon: React.ElementType;
  label?: string;
  variant?: MenuVariant;
  compact?: boolean;
}

const MenuButton = React.forwardRef<HTMLButtonElement, MenuButtonProps>(
  ({ icon: Icon, label, disabled, variant = "default", compact = false, className, ...props }, ref) => {
    const colors: Record<MenuVariant, string> = {
      default: "text-muted-foreground hover:bg-accent hover:text-foreground",
      primary: "bg-primary text-primary-foreground hover:bg-primary/90 shadow-sm",
      destructive: "text-muted-foreground hover:bg-destructive/15 hover:text-destructive",
      success: "text-foreground hover:bg-primary/15 hover:text-primary",
      warning: "text-muted-foreground hover:bg-amber-500/15 hover:text-amber-500",
      info: "text-muted-foreground hover:bg-primary/15 hover:text-primary",
    };

    return (
      <button
        ref={ref}
        type="button"
        disabled={disabled}
        title={label}
        aria-label={label}
        className={cn(
          "inline-flex items-center justify-center rounded-full transition-colors select-none shrink-0",
          compact ? "h-8 w-8" : "h-9 px-3.5 gap-1.5 text-xs font-medium",
          "disabled:opacity-35 disabled:cursor-not-allowed disabled:hover:bg-transparent",
          colors[variant],
          className
        )}
        {...props}
      >
        <Icon className="h-4 w-4 shrink-0" strokeWidth={1.9} />
        {!compact && label && <span className="leading-none whitespace-nowrap">{label}</span>}
      </button>
    );
  }
);
MenuButton.displayName = "MenuButton";

interface MenuBarProps {
  isMaximized?: boolean;
  onToggleMaximize?: () => void;
}

export function MenuBar({ isMaximized = false, onToggleMaximize }: MenuBarProps) {
  const { t } = useTranslation();
  const {
    setShowNewDownloadDialog,
    setShowBatchImportDialog,
    setShowQueueManagerDialog,
    setShowSettingsDialog,
    setShowAboutDialog,
    setShowBulkDeleteDialog,
    openConfirmDialog,
  } = useUIStore();

  const { selectedIds, removeDownload } = useDownloadStore();
  const downloads = useFilteredDownloads();
  const queues = useQueuesArray();
  const devMode = useSettingsStore((s) => s.settings.dev_mode);

  const canStartAny = downloads.some(
    (d) => d.status === "paused" || d.status === "queued" || d.status === "pending"
  );
  const canPauseAny = downloads.some((d) => d.status === "downloading");

  const startableQueues = queues.filter((q) =>
    downloads.some(
      (d) =>
        d.queue_id === q.id &&
        (d.status === "paused" || d.status === "queued" || d.status === "pending")
    )
  );
  const pausableQueues = queues.filter((q) =>
    downloads.some((d) => d.queue_id === q.id && d.status === "downloading")
  );

  const hasCompletedDownloads = downloads.some((d) => d.status === "completed");
  const hasFailedDownloads = downloads.some((d) => d.status === "failed");
  const hasSelection = selectedIds.size > 0;

  const handleAddFromClipboard = async () => {
    try {
      const text = await readClipboardText();
      const urls = parseUrls(text);
      if (urls.length === 0) {
        toast.info(t('toasts.noUrlsInClipboard'));
        return;
      }
      setPendingClipboardUrls(urls);

      if (urls.length === 1) {
        setShowNewDownloadDialog(true);
      } else {
        setShowBatchImportDialog(true);
      }
    } catch (error) {
      console.error("Failed to read clipboard:", error);
      toast.error(t('toasts.clipboardReadFailed'));
    }
  };

  const handleExportData = async () => {
    if (!isTauri()) {
      toast.error(t('toasts.exportDesktopOnly'));
      return;
    }

    try {
      const filePath = await save({
        filters: [{ name: "JSON", extensions: ["json"] }],
        defaultPath: "barqbeam-export.json",
      });

      if (!filePath) return;

      const exportData = {
        version: "1.0",
        exportedAt: new Date().toISOString(),
        downloads: downloads.map((d: Download) => ({
          url: d.url,
          filename: d.filename,
          destination: d.destination,
          status: d.status,
          size: d.size,
          queue_id: d.queue_id,
        })),
        queues,
      };

      await writeTextFile(filePath, JSON.stringify(exportData, null, 2));
      toast.success(t('toasts.dataExported'));
    } catch (error) {
      console.error("Failed to export data:", error);
      toast.error(t('toasts.exportFailed'));
    }
  };

  const handleImportData = async () => {
    if (!isTauri()) {
      toast.error(t('toasts.importDesktopOnly'));
      return;
    }

    try {
      const filePath = await open({
        filters: [{ name: "JSON", extensions: ["json"] }],
        multiple: false,
      });

      if (!filePath) return;

      const content = await readTextFile(filePath as string);
      const importData = JSON.parse(content);

      if (!importData.version || !importData.downloads) {
        toast.error(t('toasts.invalidExportFormat'));
        return;
      }

      for (const dl of importData.downloads) {
        try {
          await invoke("add_download", {
            url: dl.url,
            destination: dl.destination,
            queue_id: dl.queue_id,
          });
        } catch (err) {
          console.error("Failed to import download:", err);
        }
      }

      toast.success(t('toasts.imported', { n: importData.downloads.length }));
    } catch (error) {
      console.error("Failed to import data:", error);
      toast.error(t('toasts.importFailed'));
    }
  };

  const handleDeleteSelected = () => {
    if (selectedIds.size === 0) return;
    setShowBulkDeleteDialog(true);
  };

  const startQueue = async (id: string, name: string) => {
    try {
      await invoke("start_queue", { id });
      toast.success(t('toasts.queueStarted', { name }));
    } catch (error) {
      console.error("Failed to start queue:", error);
      toast.error(t('toasts.queueStartFailed'));
    }
  };

  const pauseQueue = async (id: string, name: string) => {
    try {
      await invoke("stop_queue", { id });
      toast.success(t('toasts.queueStopped', { name }));
    } catch (error) {
      console.error("Failed to pause queue:", error);
      toast.error(t('toasts.queueStopFailed'));
    }
  };

  const handleStartAll = async () => {
    const targets = startableQueues;
    if (targets.length === 0) return;

    for (const q of targets) {
      // eslint-disable-next-line no-await-in-loop
      await startQueue(q.id, q.name);
    }
  };

  const handlePauseAll = async () => {
    const targets = pausableQueues;
    if (targets.length === 0) return;

    for (const q of targets) {
      // eslint-disable-next-line no-await-in-loop
      await pauseQueue(q.id, q.name);
    }
  };

  const handleClearCompleted = async () => {
    const completedDownloads = downloads.filter((d) => d.status === "completed");
    if (completedDownloads.length === 0) return;

    openConfirmDialog({
      title: t('menu.confirmClearCompleted.title'),
      description: t('menu.confirmClearCompleted.description', { n: completedDownloads.length }),
      confirmLabel: t('common.clear'),
      cancelLabel: t('common.cancel'),
      variant: "primary",
      onConfirm: async () => {
        for (const d of completedDownloads) {
          removeDownload(d.id);
          if (isTauri()) {
            try {
              // eslint-disable-next-line no-await-in-loop
              await invoke("delete_download", { id: d.id, delete_file: false });
            } catch (err) {
              console.error(`Failed to delete download ${d.id}:`, err);
            }
          }
        }
        toast.success(t('toasts.clearedCompleted', { n: completedDownloads.length }));
      },
    });
  };

  const handleExportUrlList = async () => {
    if (!isTauri()) {
      toast.error(t('toasts.exportDesktopOnly'));
      return;
    }
    const urls = downloads.map((d: Download) => d.url).filter(Boolean);
    if (urls.length === 0) {
      toast.info('No download URLs to export');
      return;
    }
    try {
      const filePath = await save({
        filters: [{ name: "Text", extensions: ["txt"] }],
        defaultPath: "barqbeam-urls.txt",
      });
      if (!filePath) return;
      await writeTextFile(filePath, urls.join("\n"));
      toast.success(`Exported ${urls.length} URLs`);
    } catch (error) {
      console.error("Failed to export URL list:", error);
      toast.error(t('toasts.exportFailed'));
    }
  };

  const handleRetryAllFailed = async () => {
    const failedDownloads = downloads.filter(
      (d) => d.status === "failed" || d.status === "expired_link"
    );
    if (failedDownloads.length === 0) return;
    let retried = 0;
    for (const d of failedDownloads) {
      try {
        if (isTauri()) {
          // eslint-disable-next-line no-await-in-loop
          await invoke("retry_download", { id: d.id });
        }
        retried++;
      } catch (err) {
        console.error(`Failed to retry ${d.id}:`, err);
      }
    }
    toast.success(`Retrying ${retried} download${retried === 1 ? "" : "s"}`);
  };

  const handleClearFailed = async () => {
    const failedDownloads = downloads.filter((d) => d.status === "failed");
    if (failedDownloads.length === 0) return;

    openConfirmDialog({
      title: t('menu.confirmClearFailed.title'),
      description: t('menu.confirmClearFailed.description', { n: failedDownloads.length }),
      confirmLabel: t('common.clear'),
      cancelLabel: t('common.cancel'),
      variant: "destructive",
      onConfirm: async () => {
        for (const d of failedDownloads) {
          removeDownload(d.id);
          if (isTauri()) {
            try {
              // eslint-disable-next-line no-await-in-loop
              await invoke("delete_download", { id: d.id, delete_file: false });
            } catch (err) {
              console.error(`Failed to delete download ${d.id}:`, err);
            }
          }
        }
        toast.success(t('toasts.clearedFailed', { n: failedDownloads.length }));
      },
    });
  };

  // Dev Mode handlers
  const handleClearAllData = async () => {
    openConfirmDialog({
      title: t('menu.confirmResetData.title'),
      description: t('menu.confirmResetData.description'),
      confirmLabel: t('menu.confirmResetData.confirm'),
      variant: "destructive",
      onConfirm: async () => {
        // Clear all localStorage for this app
        const keysToRemove = ['barqbeam-downloads', 'barqbeam-categories', 'barqbeam-queues', 'barqbeam-settings', 'barqbeam-ui'];
        keysToRemove.forEach(key => localStorage.removeItem(key));
        
        // Also clear backend if in Tauri
        if (isTauri()) {
          try {
            await invoke("clear_all_downloads");
          } catch (err) {
            console.warn("Backend clear failed:", err);
          }
        }
        
        toast.success(t('toasts.allDataCleared'));
        setTimeout(() => window.location.reload(), 1000);
      },
    });
  };

  const handleOpenDevTools = () => {
    if (isTauri()) {
      invoke("open_devtools").catch(() => {
        toast.error(t('toasts.devtoolsUnavailable'));
      });
    } else {
      toast.info(t('toasts.devtoolsBrowserHint'));
    }
  };

  const startDisabled = !canStartAny || startableQueues.length === 0;
  const pauseDisabled = !canPauseAny || pausableQueues.length === 0;

  const handleMinimize = () => {
    if (isTauri()) {
      getCurrentWindow().minimize().catch(() => {});
    }
  };

  const handleToggleMaximize = () => {
    if (onToggleMaximize) {
      onToggleMaximize();
    } else if (isTauri()) {
      getCurrentWindow().toggleMaximize().catch(() => {});
    }
  };

  const handleClose = () => {
    if (isTauri()) {
      getCurrentWindow().close().catch(() => {});
    }
  };

  return (
    <header
      data-tauri-drag-region
      className="flex items-center gap-2 px-3 py-2 rounded-2xl border bg-card/90 shadow-sm shrink-0"
    >
      {/* Brand */}
      <div
        data-tauri-drag-region
        className="flex items-center gap-2.5 pe-3 me-1 border-e border-border/70 shrink-0"
      >
        <img
          data-tauri-drag-region
          src="/barqbeam-logo.png"
          alt="BarqBeam"
          className="h-8 w-8 rounded-xl object-cover shrink-0 ring-1 ring-primary/25 pointer-events-none"
        />
        <span
          data-tauri-drag-region
          className="text-sm font-semibold tracking-tight text-foreground hidden sm:inline"
        >
          BarqBeam
        </span>
      </div>

      {/* Primary Add CTA */}
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <MenuButton icon={Plus} label={t('common.add')} variant="primary" />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" className="rounded-xl">
          <DropdownMenuItem onClick={() => setShowNewDownloadDialog(true)}>
            <Plus className="h-4 w-4 me-2" />
            {t('menu.newDownload')}
          </DropdownMenuItem>
          <DropdownMenuItem onClick={handleAddFromClipboard}>
            <ClipboardPaste className="h-4 w-4 me-2" />
            {t('menu.fromClipboard')}
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem onClick={() => setShowBatchImportDialog(true)}>
            <FolderDown className="h-4 w-4 me-2" />
            {t('menu.importLinks')}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>

      {/* Playback & Clear Pill Cluster */}
      <div className="flex items-center gap-0.5 p-1 rounded-full bg-muted/60 border border-border/60 shrink-0">
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <MenuButton
              icon={Play}
              label={t('common.start')}
              variant="info"
              disabled={startDisabled}
              className="h-7 px-3 text-xs"
            />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start" className="rounded-xl">
            <DropdownMenuItem onClick={handleStartAll} disabled={startableQueues.length === 0}>
              <Play className="h-4 w-4 me-2" />
              {t('queues.startAll')}
            </DropdownMenuItem>
            {startableQueues.length > 0 && (
              <>
                <DropdownMenuSeparator />
                {startableQueues.map((q) => (
                  <DropdownMenuItem key={q.id} onClick={() => startQueue(q.id, q.name)}>
                    <div
                      className="h-2.5 w-2.5 rounded-full me-2 bg-muted"
                      style={{ backgroundColor: q.color || undefined }}
                    />
                    {t('menu.startQueueNamed', { name: q.name })}
                  </DropdownMenuItem>
                ))}
              </>
            )}
          </DropdownMenuContent>
        </DropdownMenu>

        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <MenuButton
              icon={Pause}
              label={t('common.pause')}
              variant="warning"
              disabled={pauseDisabled}
              className="h-7 px-3 text-xs"
            />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start" className="rounded-xl">
            <DropdownMenuItem onClick={handlePauseAll} disabled={pausableQueues.length === 0}>
              <Pause className="h-4 w-4 me-2" />
              {t('queues.pauseAll')}
            </DropdownMenuItem>
            {pausableQueues.length > 0 && (
              <>
                <DropdownMenuSeparator />
                {pausableQueues.map((q) => (
                  <DropdownMenuItem key={q.id} onClick={() => pauseQueue(q.id, q.name)}>
                    <div
                      className="h-2.5 w-2.5 rounded-full me-2 bg-muted"
                      style={{ backgroundColor: q.color || undefined }}
                    />
                    {t('menu.pauseQueueNamed', { name: q.name })}
                  </DropdownMenuItem>
                ))}
              </>
            )}
          </DropdownMenuContent>
        </DropdownMenu>

        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <MenuButton
              icon={Trash2}
              label={t('common.remove')}
              variant="destructive"
              disabled={!hasSelection && !hasCompletedDownloads && !hasFailedDownloads}
              compact
              className="h-7 w-7"
            />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start" className="rounded-xl">
            <DropdownMenuItem onClick={handleDeleteSelected} disabled={!hasSelection}>
              <Trash2 className="h-4 w-4 me-2" />
              {t('menu.removeSelected')}
            </DropdownMenuItem>
            <DropdownMenuSeparator />
            <DropdownMenuItem onClick={handleClearCompleted} disabled={!hasCompletedDownloads}>
              <CheckCircle className="h-4 w-4 me-2 text-green-500" />
              {t('menu.clearCompleted')}
            </DropdownMenuItem>
            <DropdownMenuItem onClick={handleRetryAllFailed} disabled={!hasFailedDownloads}>
              <RefreshCw className="h-4 w-4 me-2 text-primary" />
              Retry All Failed
            </DropdownMenuItem>
            <DropdownMenuItem onClick={handleClearFailed} disabled={!hasFailedDownloads}>
              <AlertCircle className="h-4 w-4 me-2 text-red-500" />
              {t('menu.clearFailed')}
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </div>

      {/* Queues */}
      <MenuButton
        icon={ListTodo}
        label={t('menu.queues')}
        onClick={() => setShowQueueManagerDialog(true)}
        className="h-9 px-3 bg-muted/40 border border-border/50 text-foreground"
      />

      <div
        data-tauri-drag-region
        onDoubleClick={handleToggleMaximize}
        className="flex-1 min-w-[24px] h-9 cursor-default"
      />

      {/* Utility Controls */}
      <div className="flex items-center gap-1 p-1 rounded-full bg-muted/50 border border-border/60 shrink-0">
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <MenuButton icon={MoreHorizontal} label={t('menu.tools')} compact />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="rounded-xl">
            <DropdownMenuItem onClick={handleExportData}>
              <DownloadIcon className="h-4 w-4 me-2" />
              {t('menu.exportData')}
            </DropdownMenuItem>
            <DropdownMenuItem onClick={handleImportData}>
              <Upload className="h-4 w-4 me-2" />
              {t('menu.importData')}
            </DropdownMenuItem>
            <DropdownMenuSeparator />
            <DropdownMenuItem onClick={handleExportUrlList}>
              <DownloadIcon className="h-4 w-4 me-2" />
              Export URL List (.txt)
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>

        {devMode && (
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <MenuButton icon={Bug} label={t('menu.dev')} variant="warning" compact />
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="rounded-xl">
              <DropdownMenuItem onClick={handleOpenDevTools}>
                <Bug className="h-4 w-4 me-2" />
                {t('menu.openDevtools')}
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem onClick={handleClearAllData} className="text-destructive">
                <Database className="h-4 w-4 me-2" />
                {t('menu.resetAllData')}
              </DropdownMenuItem>
              <DropdownMenuItem onClick={() => window.location.reload()}>
                <RefreshCw className="h-4 w-4 me-2" />
                {t('menu.reloadApp')}
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        )}

        <div className="relative">
          <MenuButton icon={Info} label={t('menu.about')} compact onClick={() => setShowAboutDialog(true)} />
          <UpdateBadge />
        </div>

        <MenuButton icon={Settings} label={t('settings.title')} compact onClick={() => setShowSettingsDialog(true)} />
      </div>

      {/* Window Controls */}
      {isTauri() && (
        <div className="flex items-center gap-1 ps-2 ms-0.5 border-s border-border/70 shrink-0">
          <button
            type="button"
            onClick={handleMinimize}
            title="Minimize"
            aria-label="Minimize"
            className="h-8 w-8 rounded-full inline-flex items-center justify-center text-muted-foreground hover:text-foreground hover:bg-muted transition-colors"
          >
            <Minus className="h-3.5 w-3.5" strokeWidth={2} />
          </button>
          <button
            type="button"
            onClick={handleToggleMaximize}
            title={isMaximized ? "Restore" : "Maximize"}
            aria-label={isMaximized ? "Restore" : "Maximize"}
            className="h-8 w-8 rounded-full inline-flex items-center justify-center text-muted-foreground hover:text-foreground hover:bg-muted transition-colors"
          >
            {isMaximized ? (
              <Copy className="h-3 w-3" strokeWidth={2} />
            ) : (
              <Square className="h-3 w-3" strokeWidth={2} />
            )}
          </button>
          <button
            type="button"
            onClick={handleClose}
            title="Close"
            aria-label="Close"
            className="h-8 w-8 rounded-full inline-flex items-center justify-center text-muted-foreground hover:text-white hover:bg-destructive transition-colors"
          >
            <X className="h-3.5 w-3.5" strokeWidth={2} />
          </button>
        </div>
      )}
    </header>
  );
}
