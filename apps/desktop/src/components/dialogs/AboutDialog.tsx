import { useState, useEffect } from 'react';
import { Heart, RefreshCw, ExternalLink, Sparkles } from 'lucide-react';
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
      <DialogContent className="max-w-md">
        <DialogHeader className="text-center">
          <div className="flex justify-center mb-4">
            <img src="/barqbeam-logo.png" alt="BarqBeam" className="h-20 w-20 object-contain drop-shadow-[0_0_16px_rgba(56,189,248,0.5)]" />
          </div>
          <DialogTitle className="text-2xl text-center">BarqBeam</DialogTitle>
          <DialogDescription className="text-center">
            {t('about.subtitle')}
          </DialogDescription>
        </DialogHeader>

        <div className="space-y-4 py-4">
          <div className="text-center">
            <p className="text-muted-foreground text-sm">{t('about.version', { version })}</p>
          </div>

          {/* Update Check Section */}
          <div className="flex flex-col items-center gap-2">
            <Button
              variant="ghost"
              size="sm"
              className="gap-2"
              onClick={handleCheckForUpdates}
              disabled={isCheckingUpdate}
            >
              <RefreshCw className={`h-4 w-4 ${isCheckingUpdate ? 'animate-spin' : ''}`} />
              {isCheckingUpdate ? t('about.checking') : t('about.checkUpdates')}
            </Button>
            
            {updateInfo && (
              <div className="text-center">
                {updateInfo.hasUpdate ? (
                  <div className="space-y-2">
                    <div className="flex items-center justify-center gap-2 text-sm text-green-600 dark:text-green-400">
                      <Sparkles className="h-4 w-4" />
                      <span>{t('about.newVersion', { version: updateInfo.latestVersion })}</span>
                    </div>
                    <Button
                      variant="default"
                      size="sm"
                      className="gap-2"
                      onClick={handleOpenReleasePage}
                      disabled={isInstalling}
                    >
                      <ExternalLink className="h-4 w-4" />
                      {isInstalling
                        ? `${installProgress ?? 0}%`
                        : t('about.downloadUpdate')}
                    </Button>
                  </div>
                ) : (
                  <p className="text-sm text-muted-foreground">
                    {t('about.upToDate')}
                  </p>
                )}
              </div>
            )}
          </div>

          <div className="text-center text-sm text-muted-foreground">
            <p>{t('about.tagline1')}</p>
            <p>{t('about.tagline2')}</p>
          </div>

          <div className="text-center text-xs text-muted-foreground pt-4">
            <p className="flex items-center justify-center gap-1">
              {t('about.madeWithPre')} <Heart className="h-3 w-3 text-red-500" /> {t('about.madeWithPost')}
            </p>
            <p className="mt-1">{t('about.copyright')}</p>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
