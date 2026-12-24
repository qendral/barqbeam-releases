import {
  SettingsMinimalisticIcon as Settings,
  SquareTopDownIcon as ExternalLink,
} from '@solar-icons/react/linear';
import { Loader2 } from 'lucide-react';
import { useState } from 'react';

export function Footer() {
  const [isOpening, setIsOpening] = useState(false);

  const openBarqBeam = async () => {
    setIsOpening(true);
    
    try {
      const opened = await tryOpenProtocol('barqbeam://open');

      if (!opened) {
        browser.notifications.create({
          type: 'basic',
          iconUrl: 'icon/128.png',
          title: 'Open BarqBeam',
          message: 'Please open the BarqBeam app',
        });
      }
    } finally {
      setIsOpening(false);
    }
  };

  const tryOpenProtocol = async (url: string): Promise<boolean> => {
    return new Promise((resolve) => {
      // Create a hidden iframe to test protocol handler
      const iframe = document.createElement('iframe');
      iframe.style.display = 'none';
      document.body.appendChild(iframe);
      
      let handled = false;
      
      // Set timeout - if we're still here, the protocol wasn't handled
      const timeout = setTimeout(() => {
        if (!handled) {
          document.body.removeChild(iframe);
          resolve(false);
        }
      }, 500);
      
      // Try to navigate the iframe
      try {
        iframe.contentWindow?.location.replace(url);
        // If we're still here after a short delay, it worked
        setTimeout(() => {
          handled = true;
          clearTimeout(timeout);
          document.body.removeChild(iframe);
          resolve(true);
        }, 100);
      } catch {
        clearTimeout(timeout);
        document.body.removeChild(iframe);
        resolve(false);
      }
    });
  };

  const openOptions = () => {
    browser.runtime.openOptionsPage();
  };

  return (
    <footer className="flex items-center justify-between px-2 py-1.5 rounded-2xl border bg-card">
      <button
        type="button"
        onClick={openBarqBeam}
        disabled={isOpening}
        className="flex items-center gap-1.5 px-3 py-1.5 rounded-full text-xs font-medium text-muted-foreground hover:text-foreground hover:bg-muted/70 transition-colors disabled:opacity-50"
      >
        {isOpening ? (
          <Loader2 className="w-3.5 h-3.5 animate-spin" />
        ) : (
          <ExternalLink className="w-3.5 h-3.5" />
        )}
        Open BarqBeam
      </button>

      <button
        type="button"
        onClick={openOptions}
        className="flex items-center gap-1.5 px-3 py-1.5 rounded-full text-xs font-medium text-muted-foreground hover:text-foreground hover:bg-muted/70 transition-colors"
      >
        <Settings className="w-3.5 h-3.5" />
        Settings
      </button>
    </footer>
  );
}
