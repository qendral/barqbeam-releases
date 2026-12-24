import { usePopupStore } from '../store';
import {
  CloseCircleIcon as XCircle,
  DangerTriangleIcon as AlertCircle,
  RestartIcon as RefreshCw,
} from '@solar-icons/react/linear';

export function ConnectionStatus() {
  const { isConnected, isConnecting, settings, retryConnection } = usePopupStore();

  if (!settings?.enabled) {
    return (
      <div className="px-3 py-2 rounded-2xl bg-muted/60 border border-border/70">
        <div className="flex items-center gap-2 text-muted-foreground">
          <AlertCircle className="w-4 h-4 shrink-0" />
          <span className="text-xs font-medium">Extension is turned off</span>
        </div>
      </div>
    );
  }

  if (isConnecting) {
    return (
      <div className="px-3 py-2 rounded-2xl bg-amber-500/10 border border-amber-500/25">
        <div className="flex items-center gap-2 text-amber-600 dark:text-amber-400">
          <RefreshCw className="w-3.5 h-3.5 animate-spin shrink-0" />
          <span className="text-xs font-medium">Connecting to BarqBeam...</span>
        </div>
      </div>
    );
  }

  if (isConnected) {
    return null;
  }

  return (
    <div className="px-3 py-2.5 rounded-2xl bg-amber-500/10 border border-amber-500/25">
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-2 text-amber-600 dark:text-amber-400 min-w-0">
          <XCircle className="w-4 h-4 shrink-0" />
          <div className="min-w-0">
            <p className="text-xs font-medium leading-tight">App is asleep</p>
            <p className="text-[11px] text-muted-foreground truncate">
              Downloads auto-wake BarqBeam
            </p>
          </div>
        </div>
        <button
          type="button"
          onClick={retryConnection}
          className="text-[11px] font-medium px-2.5 py-1 rounded-full bg-amber-500/20 hover:bg-amber-500/30 text-amber-700 dark:text-amber-300 transition-colors shrink-0"
        >
          Retry
        </button>
      </div>
    </div>
  );
}
