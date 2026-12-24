import { useMemo } from "react";
import { PulseIcon as Activity } from "@solar-icons/react/linear";
import { useTranslation } from "react-i18next";
import { useDownloadStore } from "@/stores/downloads";
import { formatSpeed } from "@/lib/utils";

export function NetworkStats() {
  const { t } = useTranslation();
  // Get all downloads and calculate total speed only from actively downloading items
  const downloads = useDownloadStore((s) => s.downloads);

  const totalSpeed = useMemo(() => {
    let speed = 0;
    for (const d of downloads.values()) {
      // Only count speed from actively downloading items
      if (d.status === "downloading" && typeof d.speed === "number") {
        speed += d.speed;
      }
    }
    return speed;
  }, [downloads]);

  return (
    <div className="p-2.5 pt-0 shrink-0">
      <div className="rounded-xl border border-border/70 bg-background/70 px-3 py-2.5">
        <div className="flex items-center justify-between text-xs">
          <div className="flex items-center gap-2 text-muted-foreground">
            <span
              className={`h-2 w-2 rounded-full ${
                totalSpeed > 0 ? "bg-primary" : "bg-muted-foreground/40"
              }`}
            />
            <Activity className="h-3.5 w-3.5" />
            <span>{t('sidebar.network')}</span>
          </div>
          <span className="font-semibold tabular-nums text-foreground">
            {formatSpeed(totalSpeed)}
          </span>
        </div>
      </div>
    </div>
  );
}
