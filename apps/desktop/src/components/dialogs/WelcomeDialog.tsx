import { useState, useEffect } from 'react';
import { Download, CheckCircle2, Copy, FolderOpen, PlayCircle, ExternalLink } from 'lucide-react';
import { invoke } from '@tauri-apps/api/core';
import { open as openUrl } from '@tauri-apps/plugin-shell';
import { toast } from 'sonner';
import { useTranslation } from 'react-i18next';
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
  DialogDescription,
} from '@/components/ui/dialog';
import { Button } from '@/components/ui/button';
import { useUIStore } from '@/stores/ui';

const ONBOARDING_KEY = 'barqbeam-onboarding-done';
const EXTENSION_GUIDE_VIDEO_URL = 'https://youtu.be/tR4X2Kdfq98';
const EXTENSION_GUIDE_EMBED_URL = 'https://www.youtube-nocookie.com/embed/tR4X2Kdfq98?rel=0&modestbranding=1';

function cleanDisplayPath(raw: string): string {
  return raw.replace(/^\\\\\?\\/, '');
}

/**
 * First-run welcome dialog. Shows once after install (and anytime from
 * Settings -> Extensions) with a compact side-by-side layout that fits
 * cleanly on laptop screens with zero vertical clipping.
 */
export function WelcomeDialog() {
  const { t } = useTranslation();
  const { showWelcomeDialog, welcomeDialogShowVideo, setShowWelcomeDialog } = useUIStore();
  const [open, setOpen] = useState(false);
  const [showVideo, setShowVideo] = useState(false);
  const [extensionPath, setExtensionPath] = useState<string>('');

  useEffect(() => {
    try {
      if (!localStorage.getItem(ONBOARDING_KEY)) {
        const timer = setTimeout(() => setOpen(true), 600);
        return () => clearTimeout(timer);
      }
    } catch {
      // localStorage unavailable: skip onboarding rather than block startup.
    }
  }, []);

  useEffect(() => {
    if (showWelcomeDialog) {
      setOpen(true);
      if (welcomeDialogShowVideo) {
        setShowVideo(true);
      }
    }
  }, [showWelcomeDialog, welcomeDialogShowVideo]);

  const finish = () => {
    try {
      localStorage.setItem(ONBOARDING_KEY, '1');
    } catch {
      // ignore
    }
    setOpen(false);
    setShowWelcomeDialog(false);
  };

  useEffect(() => {
    invoke<string>('get_extension_path')
      .then((p) => setExtensionPath(cleanDisplayPath(p)))
      .catch(() => setExtensionPath(''));
  }, []);

  const copyText = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      toast.success(t('onboarding.copied', { address: text }));
    } catch {
      toast.error(text);
    }
  };

  const steps = [
    t('onboarding.step1'),
    t('onboarding.step2'),
    t('onboarding.step3'),
    t('onboarding.step4'),
  ];

  return (
    <Dialog open={open} onOpenChange={(next) => { if (!next) finish(); }}>
      <DialogContent className="max-w-3xl max-h-[90vh] overflow-y-auto p-5 gap-4">
        {/* Compact Header */}
        <DialogHeader className="flex flex-row items-center gap-3 space-y-0 text-start">
          <img
            src="/barqbeam-logo.png"
            alt="BarqBeam"
            className="h-11 w-11 shrink-0 object-contain drop-shadow-[0_0_10px_rgba(56,189,248,0.45)]"
          />
          <div className="min-w-0">
            <DialogTitle className="text-lg font-bold leading-tight">
              {t('onboarding.title')}
            </DialogTitle>
            <DialogDescription className="text-xs mt-0.5 leading-snug">
              {t('onboarding.subtitle')}
            </DialogDescription>
          </div>
        </DialogHeader>

        {/* Balanced 2-Column Body */}
        <div className="grid grid-cols-1 md:grid-cols-12 gap-4 items-start">
          {/* Left Column: Steps + Path + Quick Links */}
          <div className="md:col-span-5 space-y-3 min-w-0">
            <div className="rounded-lg border bg-card/50 p-3 space-y-2">
              <p className="text-xs font-semibold text-foreground">
                {t('onboarding.extensionTitle')}
              </p>
              <ol className="list-decimal space-y-1.5 ps-4 text-[11.5px] leading-relaxed text-muted-foreground">
                {steps.map((step, i) => (
                  <li key={i}>{step}</li>
                ))}
              </ol>
            </div>

            {extensionPath && (
              <div className="rounded-lg border bg-card/50 p-2.5 space-y-2">
                <p className="text-[11px] font-medium text-muted-foreground">
                  {t('onboarding.pathLabel')}
                </p>
                <code
                  className="block truncate rounded bg-muted px-2 py-1.5 text-[11px] font-mono"
                  dir="ltr"
                  title={extensionPath}
                >
                  {extensionPath}
                </code>
                <div className="grid grid-cols-2 gap-2">
                  <Button variant="outline" size="sm" className="h-8 text-xs" onClick={() => copyText(extensionPath)}>
                    <Copy className="me-1.5 h-3.5 w-3.5" />
                    {t('onboarding.copyPath')}
                  </Button>
                  <Button
                    variant="outline"
                    size="sm"
                    className="h-8 text-xs"
                    onClick={() => invoke('open_extension_folder').catch(() => {})}
                  >
                    <FolderOpen className="me-1.5 h-3.5 w-3.5" />
                    {t('onboarding.openFolder')}
                  </Button>
                </div>
              </div>
            )}

            <div className="grid grid-cols-2 gap-2">
              <Button
                variant="ghost"
                size="sm"
                className="h-7 text-[11px] font-mono px-2"
                onClick={() => copyText('chrome://extensions')}
              >
                <Copy className="me-1.5 h-3 w-3 shrink-0" />
                <span className="truncate">chrome://extensions</span>
              </Button>
              <Button
                variant="ghost"
                size="sm"
                className="h-7 text-[11px] font-mono px-2"
                onClick={() => copyText('edge://extensions')}
              >
                <Copy className="me-1.5 h-3 w-3 shrink-0" />
                <span className="truncate">edge://extensions</span>
              </Button>
            </div>
          </div>

          {/* Right Column: Embedded Video Guide */}
          <div className="md:col-span-7 flex flex-col gap-2 min-w-0">
            <div className="aspect-video w-full overflow-hidden rounded-lg border border-border/80 bg-slate-950 relative">
              {showVideo ? (
                <iframe
                  src={EXTENSION_GUIDE_EMBED_URL}
                  title={t('onboarding.watchGuide')}
                  className="h-full w-full"
                  allow="accelerometer; autoplay; clipboard-write; encrypted-media; gyroscope; picture-in-picture"
                  allowFullScreen
                />
              ) : (
                <button
                  type="button"
                  onClick={() => setShowVideo(true)}
                  className="h-full w-full flex flex-col items-center justify-center gap-2.5 bg-gradient-to-br from-slate-950 via-slate-900 to-blue-950/60 hover:to-blue-900/60 transition-colors cursor-pointer"
                >
                  <div className="rounded-full bg-blue-600/20 border border-blue-500/40 p-3.5 text-sky-400">
                    <PlayCircle className="h-10 w-10" />
                  </div>
                  <span className="text-sm font-semibold text-slate-100">
                    {t('onboarding.watchGuide')}
                  </span>
                </button>
              )}
            </div>

            <div className="flex items-center justify-between gap-2 px-0.5">
              <button
                type="button"
                onClick={() => openUrl(EXTENSION_GUIDE_VIDEO_URL).catch(() => {})}
                className="inline-flex items-center gap-1.5 text-[11px] text-muted-foreground hover:text-foreground transition-colors"
                dir="ltr"
              >
                <ExternalLink className="h-3 w-3" />
                <span>youtu.be/tR4X2Kdfq98</span>
              </button>
              {showVideo && (
                <Button
                  variant="ghost"
                  size="sm"
                  className="h-6 px-2 text-[11px]"
                  onClick={() => setShowVideo(false)}
                >
                  Hide
                </Button>
              )}
            </div>
          </div>
        </div>

        {/* Compact Footer */}
        <div className="flex items-center justify-between gap-3 pt-2 border-t border-border/60">
          <p className="flex items-center gap-1.5 text-[11px] text-muted-foreground min-w-0 truncate">
            <Download className="h-3.5 w-3.5 shrink-0" />
            <span className="truncate">{t('onboarding.note')}</span>
          </p>
          <div className="flex items-center gap-2 shrink-0">
            <Button variant="ghost" size="sm" onClick={finish}>
              {t('onboarding.skip')}
            </Button>
            <Button size="sm" onClick={finish}>
              <CheckCircle2 className="me-1.5 h-4 w-4" />
              {t('onboarding.done')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
