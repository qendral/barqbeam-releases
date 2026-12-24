import { motion } from "framer-motion";
import {
  DownloadMinimalisticIcon as Download,
  DownloadTwiceSquareIcon as FolderDown,
  AddIcon as Plus,
} from "@solar-icons/react/linear";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { useUIStore } from "@/stores/ui";

interface EmptyStateProps {
  hasAnyDownloads: boolean;
}

export function EmptyState({ hasAnyDownloads }: EmptyStateProps) {
  const { setShowNewDownloadDialog, setShowBatchImportDialog } = useUIStore();
  const { t } = useTranslation();

  if (hasAnyDownloads) {
    return (
      <div className="flex flex-col items-center justify-center h-full text-muted-foreground p-6">
        <motion.div
          initial={{ opacity: 0, y: 8 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.25 }}
          className="text-center rounded-3xl border border-border/60 bg-background/50 px-8 py-10 max-w-sm"
        >
          <div className="w-14 h-14 mx-auto mb-4 rounded-2xl bg-muted/70 flex items-center justify-center">
            <Download className="h-6 w-6 opacity-60" />
          </div>
          <p className="text-base font-medium text-foreground">{t('downloads.empty.noMatch.title')}</p>
          <p className="text-xs mt-1.5 leading-relaxed">
            {t('downloads.empty.noMatch.hint')}
          </p>
        </motion.div>
      </div>
    );
  }

  return (
    <div className="flex flex-col items-center justify-center h-full p-6">
      <motion.div
        initial={{ opacity: 0, y: 12 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ duration: 0.3, ease: "easeOut" }}
        className="text-center max-w-md w-full rounded-3xl border border-border/60 bg-background/50 px-8 py-10"
      >
        <div className="mx-auto mb-6 w-20 h-20 rounded-3xl bg-primary/10 border border-primary/20 flex items-center justify-center">
          <img
            src="/barqbeam-logo.png"
            alt="BarqBeam"
            className="w-14 h-14 rounded-2xl object-cover"
          />
        </div>

        <h2 className="text-xl font-semibold mb-2 text-foreground">{t('welcome.title')}</h2>
        <p className="text-sm text-muted-foreground mb-7 leading-relaxed">
          {t('welcome.subtitle')}
        </p>

        <div className="flex flex-col sm:flex-row items-center justify-center gap-2.5">
          <Button
            onClick={() => setShowNewDownloadDialog(true)}
            size="lg"
            className="gap-2 rounded-full px-6 w-full sm:w-auto"
          >
            <Plus className="h-4 w-4" />
            {t('welcome.addDownload')}
          </Button>
          <Button
            variant="outline"
            size="lg"
            onClick={() => setShowBatchImportDialog(true)}
            className="gap-2 rounded-full px-6 w-full sm:w-auto bg-background/60"
          >
            <FolderDown className="h-4 w-4" />
            {t('welcome.importLinks')}
          </Button>
        </div>

        <p className="text-xs text-muted-foreground mt-7">
          {t('welcome.tip')}
        </p>
      </motion.div>
    </div>
  );
}
