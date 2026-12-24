import { useState } from 'react';
import { usePopupStore } from '../store';
import type { DetectedMedia, MediaDownloadRequest } from '@/lib/media-types';
import {
  DownloadMinimalisticIcon as Download,
  SettingsMinimalisticIcon as Settings,
  ClapperboardPlayIcon as Film,
  CheckCircleIcon as Check,
} from '@solar-icons/react/linear';

function displayTitle(media: DetectedMedia): string {
  if (media.page_title?.trim()) return media.page_title.trim();
  if (media.filename?.trim()) return media.filename.trim();
  try {
    const u = new URL(media.master_url);
    const tail = u.pathname.split('/').filter(Boolean).pop();
    return tail ? `${u.hostname}/${tail}` : u.hostname;
  } catch {
    return media.master_url;
  }
}

function fmtDuration(sec?: number): string | null {
  if (!sec || !Number.isFinite(sec) || sec <= 0) return null;
  const total = Math.round(sec);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  const pad = (n: number) => String(n).padStart(2, '0');
  return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${m}:${pad(s)}`;
}

function protocolBadge(media: DetectedMedia): string {
  const bestHeight = media.variants.find((v) => !v.audio_only)?.height;
  const base = bestHeight
    ? `${bestHeight}p`
    : media.protocol === 'hls'
      ? 'HLS'
      : media.protocol === 'dash'
        ? 'DASH'
        : 'MP4';
  const dur = fmtDuration(media.duration);
  return dur ? `${base} · ${dur}` : base;
}

export function TabMediaList() {
  const { tabMedia } = usePopupStore();

  if (tabMedia.length === 0) {
    return null;
  }

  return (
    <div className="bg-card rounded-2xl border p-3 flex flex-col gap-2.5 shadow-sm">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2">
          <div className="w-6 h-6 rounded-lg bg-primary/15 flex items-center justify-center">
            <Film className="w-3.5 h-3.5 text-primary" />
          </div>
          <span className="text-xs font-semibold">Detected Media</span>
        </div>
        <span className="text-[10px] tabular-nums font-medium px-2 py-0.5 rounded-full bg-primary/15 text-primary">
          {tabMedia.length}
        </span>
      </div>

      <div className="max-h-52 overflow-y-auto space-y-2 pe-0.5">
        {tabMedia.map((media) => (
          <TabMediaRow key={media.id} media={media} />
        ))}
      </div>
    </div>
  );
}

function TabMediaRow({ media }: { media: DetectedMedia }) {
  const [selectedIdx, setSelectedIdx] = useState(0);
  const [status, setStatus] = useState<'idle' | 'sending' | 'sent' | 'error'>('idle');
  const [errorText, setErrorText] = useState<string>('');

  const handleTrigger = async (directStart: boolean) => {
    setStatus('sending');
    setErrorText('');
    const hasVariants = media.variants.length > 0;
    const chosen = hasVariants ? media.variants[selectedIdx] ?? media.variants[0] : undefined;
    const request: MediaDownloadRequest = {
      media,
      variant_index: hasVariants ? selectedIdx : undefined,
      audio_url: chosen?.audio_url,
      headers: media.headers,
      direct_start: directStart,
    };

    try {
      const resp = (await browser.runtime.sendMessage({
        type: 'media-download',
        request,
      })) as { success?: boolean; error?: string } | undefined;

      if (resp?.success) {
        setStatus('sent');
        setTimeout(() => setStatus('idle'), 2000);
      } else {
        setStatus('error');
        setErrorText(resp?.error || 'Failed');
      }
    } catch {
      setStatus('error');
      setErrorText('App offline');
    }
  };

  return (
    <div className="rounded-xl border border-border/70 bg-background/70 p-2.5 flex flex-col gap-2">
      <div className="flex items-center justify-between gap-2">
        <span
          dir="auto"
          className="text-xs font-medium truncate flex-1"
          title={media.page_title || media.master_url}
        >
          {displayTitle(media)}
        </span>
        <span className="px-2 py-0.5 text-[10px] font-semibold tabular-nums rounded-full bg-primary/15 text-primary shrink-0">
          {protocolBadge(media)}
        </span>
      </div>

      <div className="flex items-center gap-1.5">
        {media.variants.length > 1 ? (
          <select
            value={selectedIdx}
            onChange={(e) => setSelectedIdx(Number(e.target.value))}
            className="flex-1 min-w-0 h-8 px-2.5 text-[11px] rounded-xl border border-border/70 bg-card text-foreground focus:outline-none focus:ring-2 focus:ring-primary/40"
          >
            {media.variants.map((v, idx) => (
              <option key={`${v.url}:${idx}`} value={idx}>
                {v.label}
              </option>
            ))}
          </select>
        ) : (
          <span className="flex-1 min-w-0 text-[11px] text-muted-foreground truncate px-1">
            {media.variants[0]?.label || media.mime_type || media.protocol.toUpperCase()}
          </span>
        )}

        <button
          type="button"
          disabled={status === 'sending'}
          onClick={() => handleTrigger(false)}
          className="h-8 px-3 rounded-full bg-primary text-primary-foreground hover:bg-primary/90 text-[11px] font-medium inline-flex items-center gap-1 shrink-0 transition-colors disabled:opacity-50"
          title="Open download confirmation dialog in BarqBeam"
        >
          {status === 'sent' ? (
            <>
              <Check className="w-3.5 h-3.5" />
              <span>Sent</span>
            </>
          ) : (
            <>
              <Download className="w-3.5 h-3.5" />
              <span>Download</span>
            </>
          )}
        </button>

        <button
          type="button"
          disabled={status === 'sending'}
          onClick={() => handleTrigger(false)}
          className="h-8 w-8 rounded-full border border-border/70 bg-card hover:bg-muted inline-flex items-center justify-center shrink-0 transition-colors disabled:opacity-50"
          title="Save As & Options"
        >
          <Settings className="w-3.5 h-3.5 text-muted-foreground" />
        </button>
      </div>

      {status === 'error' && errorText && (
        <p className="text-[10px] text-destructive truncate">{errorText}</p>
      )}
    </div>
  );
}
