import { usePopupStore } from '../store';
import {
  PowerIcon as Power,
  RestartIcon as RefreshCw,
} from '@solar-icons/react/linear';

export function Header() {
  const { settings, toggleEnabled, isConnected, refresh } = usePopupStore();
  const isEnabled = Boolean(settings?.enabled);

  return (
    <header className="flex items-center justify-between px-3 py-2.5 rounded-2xl border bg-card shadow-sm">
      <div className="flex items-center gap-2.5 min-w-0">
        <img
          src="/icon/128.png"
          alt="BarqBeam"
          className="w-9 h-9 rounded-xl object-cover shrink-0 ring-1 ring-primary/25"
        />
        <div className="min-w-0">
          <h1 className="font-semibold text-sm leading-tight text-foreground">BarqBeam</h1>
          <div className="flex items-center gap-1.5 mt-0.5">
            <span
              className={`w-1.5 h-1.5 rounded-full shrink-0 ${
                !isEnabled
                  ? 'bg-muted-foreground/50'
                  : isConnected
                    ? 'bg-emerald-500'
                    : 'bg-amber-500'
              }`}
            />
            <span className="text-[11px] text-muted-foreground leading-none truncate">
              {!isEnabled ? 'Paused' : isConnected ? 'Connected' : 'Standby'}
            </span>
          </div>
        </div>
      </div>

      <div className="flex items-center gap-1.5 shrink-0">
        {isEnabled && isConnected && (
          <button
            type="button"
            onClick={refresh}
            className="h-8 w-8 rounded-full inline-flex items-center justify-center text-muted-foreground hover:text-foreground hover:bg-muted transition-colors"
            title="Refresh"
          >
            <RefreshCw className="w-3.5 h-3.5" />
          </button>
        )}
        <button
          type="button"
          onClick={toggleEnabled}
          className={`
            h-8 px-2.5 rounded-full transition-colors inline-flex items-center gap-1.5 text-[11px] font-medium
            ${isEnabled
              ? 'bg-primary/15 text-primary hover:bg-primary/25'
              : 'bg-muted text-muted-foreground hover:bg-muted/80'
            }
          `}
          title={isEnabled ? 'Disable extension' : 'Enable extension'}
        >
          <Power className="w-3.5 h-3.5" />
          <span>{isEnabled ? 'On' : 'Off'}</span>
        </button>
      </div>
    </header>
  );
}
