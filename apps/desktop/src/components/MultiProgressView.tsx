import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { CoreEvent, Download } from '@/types';
import { formatBytes, formatSpeed } from '@/lib/utils';

interface MultiProgressViewProps {
  initialDownloads: Download[];
  folderHint?: string;
  expectedCount?: number;
}

interface TrackedRow extends Download {
  speed?: number;
}

function normDir(p?: string | null): string {
  return (p || '').replace(/[\\/]+$/, '').toLowerCase();
}

export function MultiProgressView({
  initialDownloads,
  folderHint,
  expectedCount,
}: MultiProgressViewProps) {
  const [rows, setRows] = useState<Map<string, TrackedRow>>(() => {
    const m = new Map<string, TrackedRow>();
    for (const d of initialDownloads) m.set(d.id, d);
    return m;
  });
  const trackedIdsRef = useRef<Set<string>>(new Set(initialDownloads.map((d) => d.id)));
  const normHint = useMemo(() => normDir(folderHint), [folderHint]);
  const hasActiveDownloads = useMemo(() => {
    const list = Array.from(rows.values());
    if (expectedCount !== undefined && list.length < expectedCount) return true;
    return list.some((d) => d.status === 'downloading' || d.status === 'pending');
  }, [rows, expectedCount]);

  const syncFromBackend = useCallback(async () => {
    try {
      const all = await invoke<Download[]>('get_downloads');
      setRows((prev) => {
        const next = new Map(prev);
        for (const d of all) {
          const matchesId = trackedIdsRef.current.has(d.id);
          const matchesFolder = normHint.length > 0 && normDir(d.destination) === normHint;
          if (!matchesId && !matchesFolder) continue;
          trackedIdsRef.current.add(d.id);
          const old = next.get(d.id);
          const bestDl =
            d.status === 'completed'
              ? (d.size ?? d.downloaded)
              : d.status === 'cancelled'
                ? d.downloaded
                : Math.max(d.downloaded ?? 0, old?.downloaded ?? 0);
          next.set(d.id, {
            ...d,
            downloaded: bestDl,
            size: d.size ?? old?.size ?? null,
            speed: d.status === 'downloading' ? (old?.speed ?? 0) : 0,
          });
        }
        return next;
      });
    } catch {
      /* ignore */
    }
  }, [normHint]);

  useEffect(() => {
    let disposed = false;
    const unlisteners: Array<() => void> = [];

    const setup = async () => {
      const uAdd = await listen<CoreEvent>('download-added', (ev) => {
        if (disposed || ev.payload.type !== 'DownloadAdded') return;
        const d = ev.payload.payload.download;
        const matchesFolder = normHint.length > 0 && normDir(d.destination) === normHint;
        if (!trackedIdsRef.current.has(d.id) && !matchesFolder) return;
        trackedIdsRef.current.add(d.id);
        setRows((prev) => {
          const next = new Map(prev);
          next.set(d.id, d);
          return next;
        });
      });
      if (disposed) {
        uAdd();
        return;
      }
      unlisteners.push(uAdd);

      const uProg = await listen<CoreEvent>('download-progress', (ev) => {
        if (disposed || ev.payload.type !== 'DownloadProgress') return;
        const p = ev.payload.payload;
        if (!trackedIdsRef.current.has(p.id)) return;
        setRows((prev) => {
          const existing = prev.get(p.id);
          if (!existing) return prev;
          const next = new Map(prev);
          next.set(p.id, {
            ...existing,
            downloaded: p.downloaded,
            size: p.total ?? existing.size,
            speed: p.speed,
          });
          return next;
        });
      });
      if (disposed) {
        uProg();
        return;
      }
      unlisteners.push(uProg);

      const uStat = await listen<CoreEvent>('download-status', (ev) => {
        if (disposed || ev.payload.type !== 'DownloadStatusChanged') return;
        const p = ev.payload.payload;
        if (!trackedIdsRef.current.has(p.id)) return;
        setRows((prev) => {
          const existing = prev.get(p.id);
          if (!existing) return prev;
          const next = new Map(prev);
          next.set(p.id, {
            ...existing,
            status: p.status,
            error: p.error ?? null,
            downloaded:
              p.status === 'completed' ? (existing.size ?? existing.downloaded) : existing.downloaded,
            speed: p.status === 'downloading' ? existing.speed : 0,
          });
          return next;
        });
      });
      if (disposed) {
        uStat();
        return;
      }
      unlisteners.push(uStat);

      const uUpd = await listen<CoreEvent>('download-updated', (ev) => {
        if (disposed || ev.payload.type !== 'DownloadUpdated') return;
        const d = ev.payload.payload.download;
        if (!trackedIdsRef.current.has(d.id)) return;
        setRows((prev) => {
          const old = prev.get(d.id);
          const next = new Map(prev);
          next.set(d.id, {
            ...d,
            downloaded: Math.max(d.downloaded ?? 0, old?.downloaded ?? 0),
            size: d.size ?? old?.size ?? null,
            speed: d.status === 'downloading' ? (old?.speed ?? 0) : 0,
          });
          return next;
        });
      });
      if (disposed) {
        uUpd();
        return;
      }
      unlisteners.push(uUpd);
    };

    setup().then(() => {
      if (!disposed) syncFromBackend();
    });

    return () => {
      disposed = true;
      unlisteners.forEach((fn) => fn());
    };
  }, [normHint, syncFromBackend]);

  // Only poll as a safety net while at least one tracked download is actively running or expected.
  useEffect(() => {
    if (!hasActiveDownloads) return;
    const timer = window.setInterval(() => {
      syncFromBackend();
    }, 1500);
    return () => window.clearInterval(timer);
  }, [hasActiveDownloads, syncFromBackend]);

  const list = useMemo(() => Array.from(rows.values()), [rows]);
  const totalCount = Math.max(list.length, expectedCount ?? 0);
  const completedCount = list.filter((d) => d.status === 'completed').length;
  const activeCount = list.filter((d) => d.status === 'downloading' || d.status === 'pending').length;
  const totalSpeed = list.reduce((sum, d) => sum + (d.status === 'downloading' ? (d.speed ?? 0) : 0), 0);
  const targetFolder = list[0]?.destination || folderHint || '';

  return (
    <div className="h-screen w-screen flex flex-col bg-background text-foreground p-4 select-none overflow-hidden border border-border/80">
      <div data-tauri-drag-region className="flex items-center justify-between gap-2 pb-2.5 border-b border-slate-800/80 shrink-0 cursor-move">
        <div className="min-w-0">
          <div className="text-[11px] font-semibold uppercase tracking-wider text-blue-400">
            BarqBeam · {completedCount} / {totalCount} Completed
          </div>
          <div className="text-xs text-slate-400 truncate">
            {totalSpeed > 0 ? formatSpeed(totalSpeed) : activeCount > 0 ? 'Preparing...' : 'Finished'}
            {targetFolder ? ` · ${targetFolder}` : ''}
          </div>
        </div>
        <span className="px-2 py-0.5 text-[11px] font-semibold rounded border bg-blue-500/15 text-blue-300 border-blue-500/30 shrink-0">
          {totalCount} items
        </span>
      </div>

      <div className="flex-1 min-h-0 overflow-y-auto py-2 space-y-2 pr-1">
        {list.length === 0 ? (
          <div className="text-xs text-slate-400 py-8 text-center">Starting batch items...</div>
        ) : (
          list.map((d) => {
            const total = d.size ?? 0;
            const pct =
              d.status === 'completed'
                ? 100
                : total > 0
                  ? Math.min(100, Math.round((d.downloaded / total) * 100))
                  : 0;
            const itemFullPath = `${d.destination.replace(/[\\/]+$/, '')}${d.destination.includes('\\') ? '\\' : '/'}${d.filename}`;
            return (
              <div
                key={d.id}
                className="rounded-lg border border-slate-800 bg-slate-900/70 p-2.5 space-y-1.5"
              >
                <div className="flex items-center justify-between gap-2">
                  <bdi dir="auto" className="text-xs font-medium truncate flex-1" title={d.filename}>
                    {d.filename}
                  </bdi>
                  <div className="flex items-center gap-1.5 shrink-0">
                    {d.status === 'completed' ? (
                      <button
                        type="button"
                        onClick={() => invoke('open_file', { path: itemFullPath }).catch(() => {})}
                        className="px-2 py-0.5 text-[10px] font-semibold rounded bg-blue-600 hover:bg-blue-500 text-white"
                      >
                        Open
                      </button>
                    ) : d.status === 'paused' || d.status === 'failed' || d.status === 'expired_link' ? (
                      <button
                        type="button"
                        onClick={() => invoke('resume_download', { id: d.id }).catch(() => {})}
                        className="px-2 py-0.5 text-[10px] font-semibold rounded bg-blue-600 hover:bg-blue-500 text-white"
                      >
                        Resume
                      </button>
                    ) : (
                      <button
                        type="button"
                        onClick={() => invoke('pause_download', { id: d.id }).catch(() => {})}
                        className="px-2 py-0.5 text-[10px] font-semibold rounded bg-amber-600 hover:bg-amber-500 text-white"
                      >
                        Pause
                      </button>
                    )}
                  </div>
                </div>
                <div className="w-full h-1.5 bg-slate-800 rounded-full overflow-hidden">
                  <div
                    className={`h-full transition-all duration-200 ${
                      d.status === 'completed'
                        ? 'bg-emerald-500'
                        : d.status === 'failed' || d.status === 'expired_link'
                          ? 'bg-red-500'
                          : d.status === 'paused'
                            ? 'bg-amber-500'
                            : 'bg-blue-500'
                    }`}
                    style={{ width: `${pct}%` }}
                  />
                </div>
                <div className="flex items-center justify-between text-[11px] text-slate-400">
                  <span>
                    {formatBytes(d.downloaded)}
                    {total > 0 ? ` / ${formatBytes(total)} (${pct}%)` : ''}
                  </span>
                  <span className="truncate max-w-[210px]">
                    {d.status === 'downloading'
                      ? formatSpeed(d.speed ?? 0)
                      : d.error || d.status.replace('_', ' ')}
                  </span>
                </div>
              </div>
            );
          })
        )}
      </div>

      <div className="flex items-center justify-end gap-2 pt-2.5 border-t border-slate-800/80 shrink-0">
        {targetFolder && (
          <button
            type="button"
            onClick={() => invoke('open_folder', { path: targetFolder }).catch(() => {})}
            className="px-3 py-1.5 text-xs font-semibold rounded-md bg-slate-800 hover:bg-slate-700 text-slate-200 cursor-pointer"
          >
            Open Folder
          </button>
        )}
        <button
          type="button"
          onClick={() => getCurrentWindow().close().catch(console.error)}
          className="px-3 py-1.5 text-xs font-semibold rounded-md bg-blue-600 hover:bg-blue-500 text-white cursor-pointer"
        >
          {activeCount > 0 ? 'Hide' : 'Close'}
        </button>
      </div>
    </div>
  );
}
