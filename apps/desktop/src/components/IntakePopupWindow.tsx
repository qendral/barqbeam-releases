import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { Toaster } from 'sonner';

import {
  NewDownloadDialog,
  BatchImportDialog,
  PlaylistDialog,
  SettingsDialog,
} from '@/components/dialogs';
import { StandaloneDialogProvider } from '@/components/ui/dialog';
import { FloatingProgressWindow } from '@/components/FloatingProgressWindow';
import { MultiProgressView } from '@/components/MultiProgressView';
import { useApplyLocale } from '@/i18n/useApplyLocale';
import { useSettingsStore, loadSettingsFromBackend } from '@/stores/settings';
import { loadCredentialsFromBackend } from '@/stores/credentials';
import { useUIStore } from '@/stores/ui';
import { applyIntakeEvent } from '@/lib/events';
import type { Download } from '@/types';

interface IntakeUpdatePayload {
  event: string;
  payload: unknown;
}

type PopupMode =
  | { kind: 'confirm' }
  | { kind: 'single-progress'; download: Download }
  | { kind: 'multi-progress'; downloads: Download[]; folderHint?: string; expectedCount?: number };

export function IntakePopupWindow() {
  useApplyLocale();

  const theme = useSettingsStore((s) => s.settings.theme);
  const showNewDownloadDialog = useUIStore((s) => s.showNewDownloadDialog);
  const showBatchImportDialog = useUIStore((s) => s.showBatchImportDialog);
  const showPlaylistDialog = useUIStore((s) => s.showPlaylistDialog);
  const showSettingsDialog = useUIStore((s) => s.showSettingsDialog);
  const pendingIntakeSubmits = useUIStore((s) => s.pendingIntakeSubmits);

  const [mode, setMode] = useState<PopupMode>({ kind: 'confirm' });
  const [hasOpened, setHasOpened] = useState(false);
  const [handingOff, setHandingOff] = useState(false);
  const [actualTheme, setActualTheme] = useState<'light' | 'dark'>('dark');
  const initializedRef = useRef(false);

  // Keep frameless popup background opaque to prevent WebView2 move/resize flicker
  useEffect(() => {
    document.documentElement.classList.add('window-frameless');
    document.body.classList.add('window-frameless');
    return () => {
      document.documentElement.classList.remove('window-frameless');
      document.body.classList.remove('window-frameless');
    };
  }, []);

  // Sync light/dark class matching user settings
  useEffect(() => {
    const computeTheme = (): 'light' | 'dark' => {
      if (theme !== 'system') return theme === 'light' ? 'light' : 'dark';
      return window.matchMedia?.('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';
    };

    const applyTheme = () => {
      const resolved = computeTheme();
      setActualTheme(resolved);
      const root = document.documentElement;
      root.classList.remove('light', 'dark');
      root.classList.add(resolved);
    };

    applyTheme();
    const mq = window.matchMedia?.('(prefers-color-scheme: dark)');
    if (!mq || theme !== 'system') return;
    mq.addEventListener('change', applyTheme);
    return () => mq.removeEventListener('change', applyTheme);
  }, [theme]);

  // Load persisted settings & credentials first, then consume initial intake + listen for live updates
  useEffect(() => {
    let disposed = false;
    let unlistenFn: (() => void) | undefined;
    const queuedUpdates: IntakeUpdatePayload[] = [];

    const setup = async () => {
      try {
        unlistenFn = await listen<IntakeUpdatePayload>('intake-update', (ev) => {
          if (disposed || !ev.payload) return;
          if (!initializedRef.current) {
            queuedUpdates.push(ev.payload);
            return;
          }
          if (applyIntakeEvent(ev.payload.event, ev.payload.payload)) {
            setHasOpened(true);
          }
        });
      } catch {
        /* ignore */
      }

      await Promise.all([
        loadSettingsFromBackend().catch(() => {}),
        loadCredentialsFromBackend().catch(() => {}),
      ]);
      if (disposed) return;

      initializedRef.current = true;

      try {
        const pending = await invoke<IntakeUpdatePayload | null>('take_pending_intake');
        if (!disposed && pending && applyIntakeEvent(pending.event, pending.payload)) {
          setHasOpened(true);
        }
      } catch {
        /* ignore */
      }

      while (queuedUpdates.length > 0 && !disposed) {
        const item = queuedUpdates.shift()!;
        if (applyIntakeEvent(item.event, item.payload)) {
          setHasOpened(true);
        }
      }
    };

    setup();

    return () => {
      disposed = true;
      if (unlistenFn) unlistenFn();
    };
  }, []);

  const handleSingleStarted = useCallback(async (dl: Download) => {
    setHandingOff(true);
    invoke('mark_intake_started').catch(() => {});

    let openedNative = false;
    try {
      openedNative = await invoke<boolean>('open_native_progress_if_enabled', {
        download_id: dl.id,
        filename: dl.filename,
      });
    } catch {
      openedNative = false;
    }

    if (openedNative) {
      // Rust already destroys this intake window after opening the native Win32 popup.
      return;
    }

    setMode({ kind: 'single-progress', download: dl });
    setHandingOff(false);
    // Resize after React paints the compact view so the old large dialog never flashes/clips mid-resize.
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        invoke('resize_popup_window', {
          width: 520,
          height: 235,
          title: `BarqBeam — ${dl.filename}`,
        }).catch(() => {});
      });
    });
  }, []);

  const handleMultiStarted = useCallback(
    (downloads: Download[], folderHint?: string, expectedCount?: number) => {
      invoke('mark_intake_started').catch(() => {});
      setMode({ kind: 'multi-progress', downloads, folderHint, expectedCount });
      requestAnimationFrame(() => {
        requestAnimationFrame(() => {
          invoke('resize_popup_window', {
            width: 580,
            height: 380,
            title: `BarqBeam — ${Math.max(downloads.length, expectedCount ?? 0)} Downloads`,
          }).catch(() => {});
        });
      });
    },
    [],
  );

  // Close window when user cancels or selects "Download Later" in confirm mode
  useEffect(() => {
    if (mode.kind !== 'confirm') return;
    if (!hasOpened || handingOff) return;
    if (showNewDownloadDialog || showBatchImportDialog || showPlaylistDialog || showSettingsDialog) {
      return;
    }

    if (pendingIntakeSubmits > 0) {
      return;
    }

    const timer = setTimeout(() => {
      getCurrentWindow()
        .close()
        .catch(() => {});
    }, 60);

    return () => clearTimeout(timer);
  }, [
    mode.kind,
    hasOpened,
    handingOff,
    showNewDownloadDialog,
    showBatchImportDialog,
    showPlaylistDialog,
    showSettingsDialog,
    pendingIntakeSubmits,
  ]);

  if (mode.kind === 'single-progress') {
    return (
      <FloatingProgressWindow
        downloadId={mode.download.id}
        initialDownload={mode.download}
        enableDetailsToggle={true}
        preserveTheme={true}
      />
    );
  }

  if (mode.kind === 'multi-progress') {
    return (
      <MultiProgressView
        initialDownloads={mode.downloads}
        folderHint={mode.folderHint}
        expectedCount={mode.expectedCount}
      />
    );
  }

  return (
    <div className="w-screen h-screen bg-transparent text-foreground overflow-hidden">
      <StandaloneDialogProvider value={true}>
        <NewDownloadDialog onStandaloneStarted={handleSingleStarted} />
        <BatchImportDialog onStandaloneStarted={handleMultiStarted} />
        <PlaylistDialog onStandaloneStarted={handleMultiStarted} />
      </StandaloneDialogProvider>

      <StandaloneDialogProvider value={false}>
        <SettingsDialog />
      </StandaloneDialogProvider>

      <Toaster theme={actualTheme} position="bottom-right" richColors closeButton duration={3000} />
    </div>
  );
}
