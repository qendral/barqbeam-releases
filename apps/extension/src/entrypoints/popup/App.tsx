import { useEffect } from 'react';
import { usePopupStore } from './store';
import { Header } from './components/Header';
import { ConnectionStatus } from './components/ConnectionStatus';
import { AddWithApp } from './components/AddWithApp';
import { ActiveDownloads } from './components/ActiveDownloads';
import { SiteToggle } from './components/SiteToggle';
import { TabMediaList } from './components/TabMediaList';
import { Footer } from './components/Footer';

export default function App() {
  const { init, isConnecting, settings } = usePopupStore();

  useEffect(() => {
    init();

    // Cleanup on unmount
    return () => {
      usePopupStore.getState().cleanup();
    };
  }, [init]);

  // Detect theme
  const isDark = settings?.theme === 'dark' || 
    (settings?.theme === 'system' && window.matchMedia('(prefers-color-scheme: dark)').matches);

  return (
    <div className={`${isDark ? 'dark' : ''}`}>
      <div className="w-[360px] min-h-[420px] bg-background text-foreground flex flex-col p-3 gap-2.5">
        <Header />

        {isConnecting ? (
          <div className="flex-1 flex items-center justify-center rounded-2xl border bg-card/80 p-8">
            <div className="flex flex-col items-center gap-3 text-muted-foreground">
              <div className="h-7 w-7 rounded-full border-2 border-primary/25 border-t-primary animate-spin" />
              <span className="text-xs font-medium">Connecting to BarqBeam...</span>
            </div>
          </div>
        ) : (
          <div className="flex-1 flex flex-col gap-2.5 min-h-0">
            <ConnectionStatus />
            <SiteToggle />
            <TabMediaList />
            <AddWithApp />
            <ActiveDownloads />
          </div>
        )}

        <Footer />
      </div>
    </div>
  );
}
