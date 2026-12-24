import { usePopupStore } from '../store';
import { GlobalIcon as Globe } from '@solar-icons/react/linear';

export function SiteToggle() {
  const { currentHostname, isSiteDisabled, toggleSite, settings } = usePopupStore();

  if (!settings?.enabled || !currentHostname) {
    return null;
  }

  const active = !isSiteDisabled;

  return (
    <div className="bg-card rounded-2xl border px-3 py-2.5 flex items-center justify-between gap-2">
      <div className="flex items-center gap-2.5 min-w-0">
        <div className="w-8 h-8 rounded-xl bg-muted/70 flex items-center justify-center shrink-0">
          <Globe className={`w-4 h-4 ${active ? 'text-primary' : 'text-muted-foreground'}`} />
        </div>
        <div className="min-w-0">
          <p className="text-xs font-semibold truncate max-w-[195px]" title={currentHostname}>
            {currentHostname}
          </p>
          <p className="text-[11px] text-muted-foreground leading-tight mt-0.5">
            {active ? 'Capture active on this site' : 'Paused on this site'}
          </p>
        </div>
      </div>

      <button
        type="button"
        role="switch"
        aria-checked={active}
        onClick={toggleSite}
        className={`relative w-10 h-6 rounded-full transition-colors shrink-0 ${
          active ? 'bg-primary' : 'bg-muted'
        }`}
        title={active ? 'Disable on this site' : 'Enable on this site'}
      >
        <span
          className={`absolute top-0.5 left-0.5 w-5 h-5 rounded-full bg-white shadow-sm transition-transform duration-200 ${
            active ? 'translate-x-4' : 'translate-x-0'
          }`}
        />
      </button>
    </div>
  );
}
