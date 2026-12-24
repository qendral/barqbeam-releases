import { useState } from 'react';
import { ExternalLink, ListVideo } from 'lucide-react';
import { usePopupStore } from '../store';

export function AddWithApp() {
  const { isConnected } = usePopupStore();
  const [url, setUrl] = useState('');
  const [playlistNote, setPlaylistNote] = useState<string | null>(null);

  const handleOpenApp = () => {
    if (!url.trim()) {
      window.location.href = 'barqbeam://add-download';
      return;
    }

    const encodedUrl = encodeURIComponent(url.trim());
    window.location.href = `barqbeam://add-download?url=${encodedUrl}`;
  };

  const handleGrabPlaylist = async () => {
    setPlaylistNote(null);
    try {
      const [tab] = await browser.tabs.query({ active: true, currentWindow: true });
      if (!tab?.id) return;
      const resp = (await browser.tabs.sendMessage(tab.id, {
        type: 'get-page-playlist',
      })) as { playlist?: any };
      if (resp?.playlist && resp.playlist.items?.length > 0) {
        await browser.runtime.sendMessage({
          type: 'playlist-download',
          playlist: resp.playlist,
        });
        setPlaylistNote(`Sent ${resp.playlist.items.length} items to BarqBeam`);
      } else {
        setPlaylistNote('No playlist detected on this tab');
      }
    } catch {
      setPlaylistNote('Reload tab to scan for playlists');
    }
  };

  const handlePaste = async () => {
    try {
      const text = await navigator.clipboard.readText();
      if (text && (text.startsWith('http://') || text.startsWith('https://'))) {
        setUrl(text);
      }
    } catch (err) {
      console.error('Failed to read clipboard:', err);
    }
  };

  return (
    <div className="p-4 bg-card border-b space-y-3">
      <div className="flex items-center justify-between">
        <h3 className="text-sm font-semibold">Add with BarqBeam App</h3>
        {isConnected && (
          <span className="text-xs text-green-500 flex items-center gap-1">
            <div className="w-2 h-2 bg-green-500 rounded-full animate-pulse" />
            Connected
          </span>
        )}
      </div>

      <p className="text-xs text-muted-foreground">
        Send a URL or capture an entire page playlist into dedicated subfolders.
      </p>

      <div className="flex gap-2">
        <input
          type="url"
          value={url}
          onChange={(e) => setUrl(e.target.value)}
          onKeyDown={(e) => e.key === 'Enter' && handleOpenApp()}
          placeholder="Paste URL (optional)"
          className="flex-1 px-3 py-2 text-sm bg-background border rounded-md focus:outline-none focus:ring-2 focus:ring-primary/50"
        />
        <button
          onClick={handlePaste}
          className="px-3 py-2 text-sm bg-secondary hover:bg-secondary/80 rounded-md"
          title="Paste from clipboard"
        >
          Paste
        </button>
      </div>

      <div className="grid grid-cols-2 gap-2">
        <button
          onClick={handleOpenApp}
          disabled={!isConnected}
          className="px-3 py-2 bg-primary text-primary-foreground hover:bg-primary/90 rounded-md transition-colors disabled:opacity-50 disabled:cursor-not-allowed flex items-center justify-center gap-1.5 text-xs font-medium"
        >
          <ExternalLink className="w-3.5 h-3.5" />
          Open BarqBeam
        </button>
        <button
          onClick={handleGrabPlaylist}
          disabled={!isConnected}
          className="px-3 py-2 bg-secondary text-secondary-foreground hover:bg-secondary/80 rounded-md transition-colors disabled:opacity-50 disabled:cursor-not-allowed flex items-center justify-center gap-1.5 text-xs font-medium"
        >
          <ListVideo className="w-3.5 h-3.5" />
          Scan Playlist
        </button>
      </div>

      {playlistNote && (
        <p className="text-xs text-primary text-center">{playlistNote}</p>
      )}

      {!isConnected && (
        <p className="text-xs text-orange-500 text-center">
          BarqBeam is asleep — any download will auto-wake it.
        </p>
      )}
    </div>
  );
}
