import { useState } from 'react';
import { usePopupStore } from '../store';
import { formatBytes, truncate } from '@/lib/utils';
import {
  DownloadMinimalisticIcon as Download,
  DownloadSquareIcon as FileDown,
  PauseIcon as Pause,
  PlayIcon as Play,
  CloseIcon as X,
  CheckCircleIcon as CheckCircle,
} from '@solar-icons/react/linear';
import { Loader2 } from 'lucide-react';
import { getBarqBeamClient } from '@/lib/api-client';

export function ActiveDownloads() {
  const { activeDownloads, isConnected } = usePopupStore();

  if (!isConnected) {
    return null;
  }

  if (activeDownloads.length === 0) {
    return (
      <div className="flex-1 flex flex-col items-center justify-center rounded-2xl border border-dashed border-border/70 bg-card/40 py-6 px-4 text-muted-foreground">
        <div className="w-10 h-10 rounded-2xl bg-muted/70 flex items-center justify-center mb-2">
          <FileDown className="w-5 h-5 opacity-60" />
        </div>
        <p className="text-xs font-medium text-foreground/80">No active downloads</p>
        <p className="text-[11px] mt-0.5">Live transfers appear here</p>
      </div>
    );
  }

  return (
    <div className="flex-1 overflow-auto min-h-0">
      <div className="flex items-center justify-between px-1 mb-2">
        <div className="flex items-center gap-1.5">
          <Download className="w-3.5 h-3.5 text-primary" />
          <span className="text-xs font-semibold">Active Downloads</span>
        </div>
        <span className="text-[10px] tabular-nums font-medium px-2 py-0.5 rounded-full bg-muted text-muted-foreground">
          {activeDownloads.length}
        </span>
      </div>
      
      <div className="space-y-2">
        {activeDownloads.slice(0, 5).map((download) => (
          <DownloadItem key={download.id} download={download} />
        ))}
        
        {activeDownloads.length > 5 && (
          <button
            type="button"
            onClick={() => window.location.href = 'barqbeam://'}
            className="w-full py-1.5 rounded-full text-xs text-primary hover:bg-primary/10 transition-colors"
          >
            +{activeDownloads.length - 5} more — Open in App
          </button>
        )}
      </div>
    </div>
  );
}

interface DownloadItemProps {
  download: {
    id: string;
    filename: string;
    downloaded: number;
    size: number | null;
    status: string;
    speed?: number;
  };
}

function formatSpeed(bytesPerSecond: number): string {
  if (bytesPerSecond < 1024) {
    return `${bytesPerSecond} B/s`;
  } else if (bytesPerSecond < 1024 * 1024) {
    return `${(bytesPerSecond / 1024).toFixed(1)} KB/s`;
  } else {
    return `${(bytesPerSecond / (1024 * 1024)).toFixed(1)} MB/s`;
  }
}

function DownloadItem({ download }: DownloadItemProps) {
  const [isLoading, setIsLoading] = useState(false);
  const progress = download.size 
    ? (download.downloaded / download.size) * 100 
    : 0;

  const handlePause = async () => {
    setIsLoading(true);
    try {
      const client = getBarqBeamClient();
      await client.pauseDownload(download.id);
    } catch (err) {
      console.error('Failed to pause:', err);
    } finally {
      setIsLoading(false);
    }
  };

  const handleResume = async () => {
    setIsLoading(true);
    try {
      const client = getBarqBeamClient();
      await client.resumeDownload(download.id);
    } catch (err) {
      console.error('Failed to resume:', err);
    } finally {
      setIsLoading(false);
    }
  };

  const handleCancel = async () => {
    setIsLoading(true);
    try {
      const client = getBarqBeamClient();
      await client.cancelDownload(download.id);
    } catch (err) {
      console.error('Failed to cancel:', err);
    } finally {
      setIsLoading(false);
    }
  };

  const isDownloading = download.status === 'downloading';
  const isPaused = download.status === 'paused';
  const isPending = download.status === 'pending' || download.status === 'queued';

  // Status indicator
  const StatusIcon = () => {
    if (isDownloading) {
      return <Loader2 className="w-3 h-3 text-blue-500 animate-spin" />;
    }
    if (isPaused) {
      return <Pause className="w-3 h-3 text-orange-500" />;
    }
    if (isPending) {
      return <div className="w-3 h-3 rounded-full bg-yellow-500/50" />;
    }
    return <CheckCircle className="w-3 h-3 text-green-500" />;
  };

  return (
    <div className="bg-card border border-border/80 rounded-2xl p-2.5">
      <div className="flex items-start gap-2.5">
        <div className="w-8 h-8 rounded-xl bg-primary/10 flex items-center justify-center flex-shrink-0">
          <FileDown className="w-4 h-4 text-primary" />
        </div>
        
        <div className="flex-1 min-w-0">
          <div className="flex items-center gap-1.5">
            <StatusIcon />
            <p className="text-xs font-medium truncate flex-1" title={download.filename}>
              {truncate(download.filename, 28)}
            </p>
          </div>
          
          <div className="flex items-center gap-2 mt-1.5">
            <div className="flex-1 h-1.5 bg-muted rounded-full overflow-hidden">
              <div
                className={`h-full rounded-full transition-[width] duration-300 ${
                  isDownloading ? 'bg-primary' : isPaused ? 'bg-amber-500' : 'bg-primary'
                }`}
                style={{ width: `${progress}%` }}
              />
            </div>
            <span className="text-[10px] tabular-nums text-muted-foreground w-8 text-end">
              {progress.toFixed(0)}%
            </span>
          </div>
          
          <div className="flex items-center justify-between mt-1.5">
            <div className="flex items-center gap-1.5 text-[11px] tabular-nums text-muted-foreground">
              <span>{formatBytes(download.downloaded)}</span>
              {download.size && (
                <>
                  <span>/</span>
                  <span>{formatBytes(download.size)}</span>
                </>
              )}
              {isDownloading && download.speed && download.speed > 0 && (
                <>
                  <span>·</span>
                  <span className="text-primary font-medium">{formatSpeed(download.speed)}</span>
                </>
              )}
            </div>
            
            {/* Controls */}
            <div className="flex items-center gap-0.5">
              {isLoading ? (
                <Loader2 className="w-3.5 h-3.5 animate-spin text-muted-foreground" />
              ) : (
                <>
                  {isDownloading && (
                    <button
                      type="button"
                      onClick={handlePause}
                      className="p-1.5 hover:bg-muted rounded-full transition-colors"
                      title="Pause"
                    >
                      <Pause className="w-3 h-3 text-muted-foreground hover:text-foreground" />
                    </button>
                  )}
                  {(isPaused || isPending) && (
                    <button
                      type="button"
                      onClick={handleResume}
                      className="p-1.5 hover:bg-muted rounded-full transition-colors"
                      title="Resume"
                    >
                      <Play className="w-3 h-3 text-muted-foreground hover:text-foreground" />
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={handleCancel}
                    className="p-1.5 hover:bg-destructive/15 rounded-full transition-colors"
                    title="Cancel"
                  >
                    <X className="w-3 h-3 text-muted-foreground hover:text-destructive" />
                  </button>
                </>
              )}
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
