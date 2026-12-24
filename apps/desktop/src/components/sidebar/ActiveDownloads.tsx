import { useState, useMemo, useCallback } from "react";
import { motion, AnimatePresence } from "framer-motion";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";
import {
  AltArrowDownIcon as ChevronDown,
  AltArrowRightIcon as ChevronRight,
  DownloadMinimalisticIcon as Download,
  PauseIcon as Pause,
  PlayIcon as Play,
  CloseIcon as X,
} from "@solar-icons/react/linear";
import { useTranslation } from "react-i18next";
import { Progress } from "@/components/ui/progress";
import { Button } from "@/components/ui/button";
import { useDownloadStore } from "@/stores/downloads";
import { formatSpeed, cn } from "@/lib/utils";
import type { DownloadStatus } from "@/types";

// Check if we're in Tauri context
const isTauri = () => typeof window !== 'undefined' && (window as any).__TAURI_INTERNALS__ !== undefined;

export function ActiveDownloads() {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(true);
  const downloads = useDownloadStore((s) => s.downloads);
  const updateStatus = useDownloadStore((s) => s.updateStatus);
  
  const activeDownloads = useMemo(() => 
    Array.from(downloads.values()).filter(
      (d) => d.status === "downloading" || d.status === "paused"
    ),
    [downloads]
  );

  if (activeDownloads.length === 0) {
    return null;
  }

  return (
    <div className="min-w-0 overflow-hidden">
      {/* Header */}
      <button
        onClick={() => setExpanded(!expanded)}
        className="flex items-center gap-1.5 w-full px-2.5 py-1.5 rounded-xl text-xs font-medium text-muted-foreground hover:text-foreground hover:bg-muted/40 transition-colors"
      >
        {expanded ? (
          <ChevronDown className="h-3.5 w-3.5 flex-shrink-0" />
        ) : (
          <ChevronRight className="h-3.5 w-3.5 flex-shrink-0 rtl:rotate-180" />
        )}
        <Download className="h-3.5 w-3.5 me-0.5 flex-shrink-0" />
        <span className="truncate">{t('sidebar.active')}</span>
        <span className="ms-auto text-[10px] tabular-nums px-1.5 py-0.5 rounded-full bg-primary/15 text-primary flex-shrink-0">
          {activeDownloads.length}
        </span>
      </button>

      {/* Active Downloads */}
      <AnimatePresence initial={false}>
        {expanded && (
          <motion.div
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: "auto", opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            transition={{ duration: 0.2 }}
            className="overflow-hidden"
          >
            <div className="mt-1 space-y-1 min-w-0 overflow-hidden">
              {activeDownloads.map((download) => (
                <ActiveDownloadItem
                  key={download.id}
                  id={download.id}
                  filename={download.filename}
                  progress={
                    download.size
                      ? (download.downloaded / download.size) * 100
                      : 0
                  }
                  speed={download.speed || 0}
                  isPaused={download.status === "paused"}
                  updateStatus={updateStatus}
                />
              ))}
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}

interface ActiveDownloadItemProps {
  id: string;
  filename: string;
  progress: number;
  speed: number;
  isPaused: boolean;
  updateStatus: (id: string, status: DownloadStatus, error: string | null) => void;
}

function ActiveDownloadItem({
  id,
  filename,
  progress,
  speed,
  isPaused,
  updateStatus,
}: ActiveDownloadItemProps) {
  const { t } = useTranslation();
  const handlePauseResume = useCallback(async () => {
    if (isPaused) {
      // Resume
      updateStatus(id, "downloading", null);
      if (isTauri()) {
        try {
          await invoke("resume_download", { id });
          toast.success(t('toasts.downloadResumed'));
        } catch (err) {
          console.error("Failed to resume:", err);
          updateStatus(id, "paused", null);
          toast.error(t('toasts.resumeFailed'));
        }
      }
    } else {
      // Pause
      updateStatus(id, "paused", null);
      if (isTauri()) {
        try {
          await invoke("pause_download", { id });
          toast.success(t('toasts.downloadPaused'));
        } catch (err) {
          console.error("Failed to pause:", err);
          updateStatus(id, "downloading", null);
          toast.error(t('toasts.pauseFailed'));
        }
      }
    }
  }, [id, isPaused, updateStatus, t]);

  const handleCancel = useCallback(async () => {
    updateStatus(id, "cancelled", null);

    if (isTauri()) {
      try {
        await invoke("cancel_download", { id });
        toast.success(t('toasts.downloadCancelled'));
      } catch (err) {
        console.error("Failed to cancel:", err);
        toast.error(t('toasts.cancelFailed'));
      }
    }
  }, [id, updateStatus, t]);

  return (
    <div className="px-2.5 py-2 rounded-xl bg-background/70 border border-border/70 hover:border-primary/30 transition-colors group min-w-0 overflow-hidden">
      {/* Filename */}
      <div className="flex items-center gap-2 mb-1.5 min-w-0 overflow-hidden">
        <span className="text-xs font-medium truncate flex-1 min-w-0 block" title={filename}>{filename}</span>
        <div className="flex items-center gap-0.5 opacity-0 group-hover:opacity-100 transition-opacity flex-shrink-0">
          <Button 
            variant="ghost" 
            size="icon" 
            className="h-6 w-6 rounded-full"
            onClick={handlePauseResume}
            title={isPaused ? t('common.resume') : t('common.pause')}
          >
            {isPaused ? (
              <Play className="h-3 w-3" />
            ) : (
              <Pause className="h-3 w-3" />
            )}
          </Button>
          <Button 
            variant="ghost" 
            size="icon" 
            className="h-6 w-6 rounded-full hover:text-destructive"
            onClick={handleCancel}
            title={t('common.cancel')}
          >
            <X className="h-3 w-3" />
          </Button>
        </div>
      </div>

      {/* Progress */}
      <Progress value={progress} className="h-1.5 rounded-full" />

      {/* Stats */}
      <div className="flex items-center justify-between mt-1.5 text-[10px] tabular-nums text-muted-foreground">
        <span className="flex-shrink-0 font-medium">{Math.round(progress)}%</span>
        <span className={cn("truncate ms-2", isPaused ? "text-amber-500" : "text-primary")}>
          {isPaused ? t('status.paused') : formatSpeed(speed)}
        </span>
      </div>
    </div>
  );
}
