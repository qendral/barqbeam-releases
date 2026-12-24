import { useEffect, useState, useCallback, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { CoreEvent, Download, DownloadStatus, Segment } from '@/types';
import { formatBytes, formatSpeed } from '@/lib/utils';

const MAX_KNOWN_RANGE_END = 1e15;

function getSegmentSize(seg: Segment): number {
  if (!Number.isFinite(seg.end) || seg.end >= MAX_KNOWN_RANGE_END || seg.end < seg.start) {
    return 0;
  }
  return seg.end - seg.start + 1;
}

interface FloatingProgressWindowProps {
  downloadId: string;
  initialDownload?: Download | null;
  enableDetailsToggle?: boolean;
  preserveTheme?: boolean;
}

export function FloatingProgressWindow({
  downloadId,
  initialDownload = null,
  enableDetailsToggle = false,
  preserveTheme = false,
}: FloatingProgressWindowProps) {
  const [download, setDownload] = useState<Download | null>(initialDownload);
  const [speed, setSpeed] = useState<number>(0);
  const [eta, setEta] = useState<number | null>(null);
  const [showDetails, setShowDetails] = useState<boolean>(false);
  const [segments, setSegments] = useState<Segment[]>(initialDownload?.segments ?? []);
  const lastEventAtRef = useRef<number>(0);
  const liveProgressRef = useRef<{ downloaded: number; total?: number | null } | null>(null);
  const segmentLiveRef = useRef<Map<number, number>>(new Map());
  const statusRef = useRef<DownloadStatus>(initialDownload?.status ?? 'downloading');
  const hasInitialDownloadRef = useRef<boolean>(Boolean(initialDownload));

  const loadInitial = useCallback(async () => {
    try {
      const list = await invoke<Download[]>('get_downloads');
      const found = list.find((d) => d.id === downloadId);
      if (!found) return;
      statusRef.current = found.status;
      if (found.status === 'cancelled') {
        liveProgressRef.current = null;
        segmentLiveRef.current.clear();
      }
      if (found.segments && found.segments.length > 0) {
        setSegments(
          found.segments.map((seg) => {
            const liveBytes = segmentLiveRef.current.get(seg.index) ?? 0;
            const segSize = getSegmentSize(seg);
            const mergedDl =
              found.status === 'completed'
                ? segSize || Math.max(seg.downloaded, liveBytes)
                : found.status === 'cancelled'
                  ? 0
                  : Math.max(seg.downloaded, liveBytes);
            return {
              ...seg,
              downloaded: mergedDl,
              complete: found.status === 'completed' || seg.complete || (segSize > 0 && mergedDl >= segSize),
            };
          }),
        );
      }
      setDownload((prev) => {
        const live = liveProgressRef.current;
        if (found.status !== 'cancelled' && (live || (prev && prev.downloaded > 0))) {
          const prevBytes = Math.max(found.downloaded ?? 0, live?.downloaded ?? 0, prev?.downloaded ?? 0);
          return {
            ...found,
            downloaded: found.status === 'completed' ? (found.size ?? prevBytes) : prevBytes,
            size: live?.total ?? found.size ?? prev?.size ?? null,
          };
        }
        return found;
      });
      if (
        found.status === 'completed' ||
        found.status === 'failed' ||
        found.status === 'paused' ||
        found.status === 'cancelled' ||
        found.status === 'expired_link'
      ) {
        setSpeed(0);
        setEta(null);
      }
    } catch {
      /* ignore */
    }
  }, [downloadId]);

  useEffect(() => {
    if (!preserveTheme) {
      document.documentElement.classList.add('dark');
    }

    let disposed = false;
    const unlisteners: Array<() => void> = [];
    let progressRafId: number | null = null;
    let pendingProgress: { downloaded: number; total?: number | null; speed: number; eta: number | null } | null = null;
    let segmentsDirty = false;

    const flushProgress = () => {
      progressRafId = null;
      if (disposed) return;
      if (pendingProgress) {
        const p = pendingProgress;
        pendingProgress = null;
        setSpeed(p.speed);
        setEta(p.eta);
        setDownload((prev) =>
          prev
            ? {
                ...prev,
                downloaded: p.downloaded,
                size: p.total ?? prev.size,
              }
            : prev,
        );
      }
      if (segmentsDirty) {
        segmentsDirty = false;
        setSegments((prev) => {
          if (prev.length === 0) return prev;
          let changed = false;
          const next = prev.map((seg) => {
            const live = segmentLiveRef.current.get(seg.index);
            if (live === undefined || live === seg.downloaded) return seg;
            const segSize = getSegmentSize(seg);
            const clamped = segSize > 0 ? Math.min(live, segSize) : live;
            if (clamped === seg.downloaded) return seg;
            changed = true;
            return {
              ...seg,
              downloaded: Math.max(seg.downloaded, clamped),
              complete: seg.complete || (segSize > 0 && clamped >= segSize),
            };
          });
          return changed ? next : prev;
        });
      }
    };

    const scheduleFlush = () => {
      if (progressRafId === null) {
        progressRafId = requestAnimationFrame(flushProgress);
      }
    };

    const sub = async () => {
      const u1 = await listen<CoreEvent>('download-progress', (ev) => {
        if (disposed || ev.payload.type !== 'DownloadProgress') return;
        const p = ev.payload.payload;
        if (p.id !== downloadId) return;
        lastEventAtRef.current = Date.now();
        liveProgressRef.current = { downloaded: p.downloaded, total: p.total };
        pendingProgress = {
          downloaded: p.downloaded,
          total: p.total,
          speed: p.speed,
          eta: p.eta ?? null,
        };
        scheduleFlush();
      });
      if (disposed) {
        u1();
        return;
      }
      unlisteners.push(u1);

      const u2 = await listen<CoreEvent>('download-status', (ev) => {
        if (disposed || ev.payload.type !== 'DownloadStatusChanged') return;
        const p = ev.payload.payload;
        if (p.id !== downloadId) return;
        lastEventAtRef.current = Date.now();
        statusRef.current = p.status;
        if (p.status === 'cancelled') {
          liveProgressRef.current = null;
        }
        setDownload((prev) => {
          if (!prev) return prev;
          const preserved =
            p.status === 'completed'
              ? (prev.size ?? prev.downloaded)
              : p.status === 'cancelled'
                ? 0
                : prev.downloaded;
          return {
            ...prev,
            status: p.status,
            downloaded: preserved,
            error: p.error ?? null,
          };
        });
        if (
          p.status === 'completed' ||
          p.status === 'failed' ||
          p.status === 'paused' ||
          p.status === 'cancelled' ||
          p.status === 'expired_link'
        ) {
          setSpeed(0);
          setEta(null);
          loadInitial();
        }
      });
      if (disposed) {
        u2();
        return;
      }
      unlisteners.push(u2);

      const u3 = await listen<CoreEvent>('download-updated', (ev) => {
        if (disposed || ev.payload.type !== 'DownloadUpdated') return;
        const updated = ev.payload.payload.download;
        if (updated.id === downloadId) {
          lastEventAtRef.current = Date.now();
          const preserved =
            updated.status === 'completed'
              ? (updated.size ?? updated.downloaded ?? liveProgressRef.current?.downloaded ?? 0)
              : updated.status === 'cancelled'
                ? updated.downloaded
                : Math.max(updated.downloaded ?? 0, liveProgressRef.current?.downloaded ?? 0);
          statusRef.current = updated.status;
          setDownload({
            ...updated,
            downloaded: preserved,
            size: updated.size ?? liveProgressRef.current?.total ?? null,
          });
          if (updated.segments && updated.segments.length > 0) {
            setSegments(
              updated.segments.map((seg) => {
                const live = segmentLiveRef.current.get(seg.index) ?? 0;
                const segSize = getSegmentSize(seg);
                const mergedDl =
                  updated.status === 'completed'
                    ? segSize || Math.max(seg.downloaded, live)
                    : updated.status === 'cancelled'
                      ? 0
                      : Math.max(seg.downloaded, live);
                return {
                  ...seg,
                  downloaded: mergedDl,
                  complete:
                    updated.status === 'completed' ||
                    seg.complete ||
                    (segSize > 0 && mergedDl >= segSize),
                };
              }),
            );
          }
        }
      });
      if (disposed) {
        u3();
        return;
      }
      unlisteners.push(u3);

      const u4 = await listen<CoreEvent>('segment-progress', (ev) => {
        if (disposed || ev.payload.type !== 'SegmentProgress') return;
        const p = ev.payload.payload;
        if (p.downloadId !== downloadId) return;
        lastEventAtRef.current = Date.now();
        const prevLive = segmentLiveRef.current.get(p.segmentIndex) ?? 0;
        if (p.downloaded > prevLive) {
          segmentLiveRef.current.set(p.segmentIndex, p.downloaded);
          segmentsDirty = true;
          scheduleFlush();
        }
      });
      if (disposed) {
        u4();
        return;
      }
      unlisteners.push(u4);
    };

    sub()
      .then(() => {
        if (!disposed && !hasInitialDownloadRef.current) {
          loadInitial();
        }
      })
      .catch(() => {
        if (!disposed && !hasInitialDownloadRef.current) {
          loadInitial();
        }
      });

    const pollTimer = window.setInterval(() => {
      if (disposed) return;
      const st = statusRef.current;
      // Only poll as a safety net while actively transferring; paused/failed/queued/completed
      // downloads stay event-driven so idle popup windows let OS trim RAM down cleanly.
      if (st !== 'downloading' && st !== 'pending') return;
      if (Date.now() - lastEventAtRef.current >= 1500) {
        loadInitial();
      }
    }, 1500);

    return () => {
      disposed = true;
      if (progressRafId !== null) cancelAnimationFrame(progressRafId);
      window.clearInterval(pollTimer);
      unlisteners.forEach((u) => u());
    };
  }, [downloadId, loadInitial, preserveTheme]);

  const fullPath = download
    ? `${download.destination.replace(/[\\/]+$/, '')}${download.destination.includes('\\') ? '\\' : '/'}${download.filename}`
    : '';

  const total = download?.size ?? 0;
  const downloaded = download?.downloaded ?? 0;
  const pct = total > 0 ? Math.min(100, Math.round((downloaded / total) * 100)) : 0;
  const status: DownloadStatus = download?.status ?? 'downloading';

  const statusBadgeClass =
    status === 'completed'
      ? 'bg-emerald-500/20 text-emerald-400 border-emerald-500/40'
      : status === 'failed' || status === 'expired_link'
        ? 'bg-red-500/20 text-red-400 border-red-500/40'
        : status === 'paused'
          ? 'bg-amber-500/20 text-amber-400 border-amber-500/40'
          : 'bg-blue-500/20 text-blue-400 border-blue-500/40';

  const formatEtaText = (sec: number | null) => {
    if (sec === null || sec <= 0 || !Number.isFinite(sec)) return '—';
    if (sec < 60) return `${Math.round(sec)}s`;
    const m = Math.floor(sec / 60);
    const s = Math.round(sec % 60);
    return `${m}m ${s}s`;
  };

  const rawName = download?.filename || '';
  const dotIdx = rawName.lastIndexOf('.');
  const hasSplitExt =
    dotIdx > 0 && rawName.length - dotIdx - 1 >= 2 && rawName.length - dotIdx - 1 <= 8;
  const nameStem = hasSplitExt ? rawName.slice(0, dotIdx) : rawName;
  const nameExt = hasSplitExt ? rawName.slice(dotIdx) : '';

  return (
    <div className="h-screen w-screen flex flex-col justify-between bg-background text-foreground p-4 select-none overflow-hidden border border-border/80">
      <div className="space-y-2">
        <div data-tauri-drag-region className="flex items-start justify-between gap-2 cursor-move">
          <div data-tauri-drag-region className="min-w-0 flex-1">
            <div data-tauri-drag-region className="text-[11px] font-semibold uppercase tracking-wider text-blue-400 pointer-events-none">
              BarqBeam
            </div>
            <div
              dir="ltr"
              className="text-sm font-semibold text-slate-100 mt-0.5 flex items-baseline min-w-0 pointer-events-none"
              title={rawName || downloadId}
            >
              {rawName ? (
                hasSplitExt ? (
                  <>
                    <bdi dir="auto" className="truncate">
                      {nameStem}
                    </bdi>
                    <span dir="ltr" className="text-slate-400 shrink-0">
                      {nameExt}
                    </span>
                  </>
                ) : (
                  <bdi dir="auto" className="truncate">
                    {rawName}
                  </bdi>
                )
              ) : (
                'Starting download...'
              )}
            </div>
          </div>
          <span
            className={`px-2 py-0.5 text-[11px] font-semibold uppercase rounded border shrink-0 pointer-events-none ${statusBadgeClass}`}
          >
            {status.replace('_', ' ')}
          </span>
        </div>

        <div className="space-y-1.5 pt-1">
          {segments.length > 1 ? (
            <div
              className="w-full h-2.5 flex gap-[2px] rounded-full overflow-hidden"
              title={`${segments.length} segments`}
            >
              {segments
                .slice()
                .sort((a, b) => a.index - b.index)
                .map((seg) => {
                  const segSize = getSegmentSize(seg);
                  const segPct =
                    status === 'completed' || seg.complete
                      ? 100
                      : segSize > 0
                        ? Math.min(100, (seg.downloaded / segSize) * 100)
                        : 0;
                  const fillColor =
                    status === 'failed' || status === 'expired_link'
                      ? 'bg-red-500'
                      : status === 'paused'
                        ? 'bg-amber-500'
                        : status === 'completed'
                          ? 'bg-emerald-500'
                          : seg.complete
                            ? 'bg-sky-400'
                            : 'bg-blue-500';
                  return (
                    <div
                      key={seg.index}
                      className="h-full bg-slate-800/95 overflow-hidden first:rounded-l-full last:rounded-r-full"
                      style={{ flexGrow: Math.max(segSize, 1), flexBasis: 0 }}
                    >
                      <div
                        className={`h-full w-full origin-left transition-transform duration-150 will-change-transform ${fillColor}`}
                        style={{ transform: `scaleX(${segPct / 100})` }}
                      />
                    </div>
                  );
                })}
            </div>
          ) : (
            <div className="w-full h-2.5 bg-slate-800 rounded-full overflow-hidden">
              <div
                className={`h-full w-full origin-left transition-transform duration-150 will-change-transform ${
                  status === 'completed'
                    ? 'bg-emerald-500'
                    : status === 'failed' || status === 'expired_link'
                      ? 'bg-red-500'
                      : status === 'paused'
                        ? 'bg-amber-500'
                        : 'bg-blue-500'
                }`}
                style={{ transform: `scaleX(${(status === 'completed' ? 100 : pct) / 100})` }}
              />
            </div>
          )}
          <div className="flex items-center justify-between text-xs text-slate-400 tabular-nums">
            <span className="flex items-center gap-1.5">
              <span>
                {formatBytes(downloaded)}
                {total > 0 ? ` / ${formatBytes(total)} (${pct}%)` : ''}
              </span>
              {segments.length > 1 && (
                <span className="px-1.5 py-0.2 rounded bg-blue-500/15 text-blue-300 border border-blue-500/25 text-[10px] font-semibold">
                  {segments.length} parts
                </span>
              )}
            </span>
            <span>
              {status === 'downloading'
                ? `${formatSpeed(speed)} · ETA ${formatEtaText(eta)}`
                : status === 'completed'
                  ? 'Ready'
                  : download?.error || status}
            </span>
          </div>
        </div>
      </div>

      {enableDetailsToggle && showDetails && download && (
        <div className="mt-2 pt-2 border-t border-slate-800/80 text-[11px] text-slate-400 space-y-2 min-w-0">
          <div className="space-y-1">
            <div className="flex gap-2">
              <span className="text-slate-500 shrink-0">Save to:</span>
              <span className="truncate font-mono text-slate-300" title={fullPath}>
                {fullPath || download.destination}
              </span>
            </div>
            <div className="flex gap-2">
              <span className="text-slate-500 shrink-0">URL:</span>
              <span className="truncate font-mono text-slate-300" title={download.url}>
                {download.url}
              </span>
            </div>
          </div>

          {segments.length > 0 && (
            <div className="max-h-[124px] overflow-y-auto rounded border border-slate-800/90 bg-slate-900/60">
              <table className="w-full text-[10.5px] tabular-nums">
                <thead className="sticky top-0 bg-slate-900 text-slate-500 border-b border-slate-800">
                  <tr>
                    <th className="py-1 px-2 text-left font-semibold w-10">#</th>
                    <th className="py-1 px-2 text-left font-semibold">Progress</th>
                    <th className="py-1 px-2 text-right font-semibold w-28">Downloaded</th>
                    <th className="py-1 px-2 text-right font-semibold w-20">Status</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-slate-800/60">
                  {segments
                    .slice()
                    .sort((a, b) => a.index - b.index)
                    .map((seg) => {
                      const segSize = getSegmentSize(seg);
                      const isDone = status === 'completed' || seg.complete;
                      const segPct = isDone
                        ? 100
                        : segSize > 0
                          ? Math.min(100, Math.round((seg.downloaded / segSize) * 100))
                          : 0;
                      const segStatus = isDone
                        ? 'Done'
                        : status === 'paused'
                          ? 'Paused'
                          : status === 'failed' || status === 'expired_link'
                            ? 'Error'
                            : seg.downloaded > 0
                              ? 'Active'
                              : 'Waiting';
                      const statusCls = isDone
                        ? 'text-emerald-400'
                        : segStatus === 'Active'
                          ? 'text-sky-400'
                          : segStatus === 'Paused'
                            ? 'text-amber-400'
                            : segStatus === 'Error'
                              ? 'text-red-400'
                              : 'text-slate-500';
                      return (
                        <tr key={seg.index} className="hover:bg-slate-800/30">
                          <td className="py-1 px-2 text-slate-400 font-mono">#{seg.index + 1}</td>
                          <td className="py-1 px-2">
                            <div className="h-1.5 w-full bg-slate-800 rounded-full overflow-hidden">
                              <div
                                className={`h-full w-full origin-left will-change-transform ${
                                  isDone ? 'bg-emerald-500' : segStatus === 'Paused' ? 'bg-amber-500' : 'bg-blue-500'
                                }`}
                                style={{ transform: `scaleX(${segPct / 100})` }}
                              />
                            </div>
                          </td>
                          <td className="py-1 px-2 text-right text-slate-300 font-mono whitespace-nowrap">
                            {formatBytes(isDone && segSize > 0 ? segSize : seg.downloaded)}
                            {segSize > 0 ? ` / ${formatBytes(segSize)}` : ''}
                          </td>
                          <td className={`py-1 px-2 text-right font-semibold ${statusCls}`}>
                            {segStatus}
                          </td>
                        </tr>
                      );
                    })}
                </tbody>
              </table>
            </div>
          )}
        </div>
      )}

      <div className="flex items-center justify-between gap-2 pt-2 border-t border-slate-800/80">
        {enableDetailsToggle ? (
          <button
            type="button"
            onClick={() => {
              const next = !showDetails;
              setShowDetails(next);
              invoke('resize_popup_window', {
                width: 520,
                height: next ? (segments.length > 0 ? 415 : 315) : 235,
              }).catch(() => {});
            }}
            className="px-2.5 py-1.5 text-xs font-medium rounded-md bg-slate-900 hover:bg-slate-800 text-slate-300 border border-slate-800 cursor-pointer"
          >
            {showDetails ? 'Details ▴' : 'Details ▾'}
          </button>
        ) : (
          <span />
        )}
        <div className="flex items-center justify-end gap-2">
        {status === 'completed' ? (
          <>
            <button
              type="button"
              onClick={() => invoke('open_file', { path: fullPath }).catch(console.error)}
              className="px-3 py-1.5 text-xs font-semibold rounded-md bg-blue-600 hover:bg-blue-500 text-white cursor-pointer"
            >
              Open File
            </button>
            <button
              type="button"
              onClick={() => invoke('show_in_folder', { path: fullPath }).catch(console.error)}
              className="px-3 py-1.5 text-xs font-semibold rounded-md bg-slate-800 hover:bg-slate-700 text-slate-200 cursor-pointer"
            >
              Open Folder
            </button>
            <button
              type="button"
              onClick={() => getCurrentWindow().close().catch(console.error)}
              className="px-3 py-1.5 text-xs font-semibold rounded-md bg-slate-800 hover:bg-slate-700 text-slate-300 cursor-pointer"
            >
              Close
            </button>
          </>
        ) : (
          <>
            {status === 'paused' || status === 'failed' || status === 'expired_link' ? (
              <button
                type="button"
                onClick={() => invoke('resume_download', { id: downloadId }).catch(console.error)}
                className="px-3 py-1.5 text-xs font-semibold rounded-md bg-blue-600 hover:bg-blue-500 text-white cursor-pointer"
              >
                Resume
              </button>
            ) : (
              <button
                type="button"
                onClick={() => invoke('pause_download', { id: downloadId }).catch(console.error)}
                className="px-3 py-1.5 text-xs font-semibold rounded-md bg-amber-600 hover:bg-amber-500 text-white cursor-pointer"
              >
                Pause
              </button>
            )}
            <button
              type="button"
              onClick={async () => {
                await invoke('cancel_download', { id: downloadId }).catch(() => {});
                getCurrentWindow().close().catch(() => {});
              }}
              className="px-3 py-1.5 text-xs font-semibold rounded-md bg-slate-800 hover:bg-slate-700 text-red-400 cursor-pointer"
            >
              Cancel
            </button>
            <button
              type="button"
              onClick={() => getCurrentWindow().close().catch(console.error)}
              className="px-3 py-1.5 text-xs font-semibold rounded-md bg-slate-800 hover:bg-slate-700 text-slate-300 cursor-pointer"
            >
              Hide
            </button>
          </>
        )}
        </div>
      </div>
    </div>
  );
}
