import { useState, useEffect } from 'react';
import {
  RestartIcon as RefreshCw,
  SquareTopDownIcon as ExternalLink,
  StarsIcon as Sparkles,
} from '@solar-icons/react/linear';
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
import { useUpdateStore } from '@/stores/update';
import { getAppVersion, checkForUpdates, downloadAndInstallUpdate, type UpdateInfo } from '@/lib/version';

export function AboutDialog() {
  const { t } = useTranslation();
  const { showAboutDialog, setShowAboutDialog } = useUIStore();
  const markAboutSeen = useUpdateStore((s) => s.markAboutSeen);
  const storeUpdateInfo = useUpdateStore((s) => s.updateInfo);
  const setStoreUpdateInfo = useUpdateStore((s) => s.setUpdateInfo);
  const [version, setVersion] = useState<string>('...');
  const [updateInfo, setUpdateInfo] = useState<UpdateInfo | null>(null);
  const [isCheckingUpdate, setIsCheckingUpdate] = useState(false);
  const [isInstalling, setIsInstalling] = useState(false);
  const [installProgress, setInstallProgress] = useState<number | null>(null);

  // Mark about as seen when dialog opens (dismisses update badge for this session)
  useEffect(() => {
    if (showAboutDialog) {
      markAboutSeen();
      getAppVersion().then((info) => setVersion(info.current));
      if (storeUpdateInfo) {
        setUpdateInfo(storeUpdateInfo);
      }
    }
  }, [showAboutDialog, markAboutSeen, storeUpdateInfo]);

  const handleCheckForUpdates = async () => {
    setIsCheckingUpdate(true);
    try {
      const info = await checkForUpdates();
      setUpdateInfo(info);
      setStoreUpdateInfo(info);
    } finally {
      setIsCheckingUpdate(false);
    }
  };

  const handleOpenReleasePage = async () => {
    setIsInstalling(true);
    setInstallProgress(0);
    try {
      const installed = await downloadAndInstallUpdate((pct) => setInstallProgress(pct));
      if (!installed) {
        toast.error('Updater is only available inside the desktop app');
      }
    } catch (err) {
      console.error('Failed to install update:', err);
      const msg = err instanceof Error ? err.message : String(err);
      toast.error('Update failed', { description: msg });
    } finally {
      setIsInstalling(false);
      setInstallProgress(null);
    }
  };

  return (
    <Dialog open={showAboutDialog} onOpenChange={setShowAboutDialog}>
      <DialogContent className="max-w-sm p-7">
        <DialogHeader className="text-center items-center">
          <div className="mb-4 p-3 rounded-3xl bg-primary/10 border border-primary/20">
            <img
              src="/barqbeam-logo.png"
              alt="BarqBeam"
              className="h-16 w-16 rounded-2xl object-cover"
            />
          </div>
          <DialogTitle className="text-xl font-semibold text-center">BarqBeam</DialogTitle>
          <DialogDescription className="text-center text-xs">
            {t('about.subtitle')}
          </DialogDescription>
        </DialogHeader>

        <div className="space-y-4 pt-2">
          <div className="flex justify-center">
            <span className="inline-flex items-center px-3 py-1 rounded-full bg-muted text-muted-foreground text-xs font-medium tabular-nums">
              {t('about.version', { version })}
            </span>
          </div>

          {/* Update Check Section */}
          <div className="flex flex-col items-center gap-2.5 rounded-2xl border border-border/70 bg-background/60 p-3.5">
            <Button
              variant="secondary"
              size="sm"
              className="gap-2"
              onClick={handleCheckForUpdates}
              disabled={isCheckingUpdate}
            >
              <RefreshCw className={`h-3.5 w-3.5 ${isCheckingUpdate ? 'animate-spin' : ''}`} />
              {isCheckingUpdate ? t('about.checking') : t('about.checkUpdates')}
            </Button>
            
            {updateInfo && (
              <div className="text-center">
                {updateInfo.hasUpdate ? (
                  <div className="space-y-2">
                    <div className="flex items-center justify-center gap-1.5 text-xs text-emerald-500 font-medium">
                      <Sparkles className="h-3.5 w-3.5" />
                      <span>{t('about.newVersion', { version: updateInfo.latestVersion })}</span>
                    </div>
                    <Button
                      variant="default"
                      size="sm"
                      className="gap-2"
                      onClick={handleOpenReleasePage}
                      disabled={isInstalling}
                    >
                      <ExternalLink className="h-3.5 w-3.5" />
                      {isInstalling
                        ? `${installProgress ?? 0}%`
                        : t('about.downloadUpdate')}
                    </Button>
                  </div>
                ) : (
                  <p className="text-xs text-muted-foreground">
                    {t('about.upToDate')}
                  </p>
                )}
              </div>
            )}
          </div>

          <div className="text-center text-xs text-muted-foreground leading-relaxed">
            <p>{t('about.tagline1')}</p>
            <p>{t('about.tagline2')}</p>
          </div>

          <div className="text-center text-[11px] text-muted-foreground pt-3 border-t border-border/60 space-y-1">
            <p className="font-medium text-foreground/80">
              BarqBeam · MIT License · Built by qendral
            </p>
            <p className="text-[10px] text-muted-foreground">
              Icons: Solar Icons by 480 Design (CC BY 4.0)
            </p>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
