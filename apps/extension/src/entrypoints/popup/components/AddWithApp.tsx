import { useState } from 'react';
import {
  SquareTopDownIcon as ExternalLink,
  PlaylistMinimalistic2Icon as ListVideo,
} from '@solar-icons/react/linear';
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
    <div className="p-3 rounded-2xl border bg-card space-y-2.5">
      <div className="flex items-center justify-between">
        <h3 className="text-xs font-semibold text-foreground">Quick Add</h3>
        <span className="text-[10px] text-muted-foreground">Link or playlist</span>
      </div>

      <div className="flex gap-1.5">
        <input
          type="url"
          value={url}
          onChange={(e) => setUrl(e.target.value)}
          onKeyDown={(e) => e.key === 'Enter' && handleOpenApp()}
          placeholder="Paste URL (optional)"
          className="flex-1 h-8 px-3 text-xs bg-background/70 border border-border/70 rounded-xl focus:outline-none focus:ring-2 focus:ring-primary/40"
        />
        <button
          type="button"
          onClick={handlePaste}
          className="h-8 px-3 text-xs font-medium bg-secondary hover:bg-secondary/80 rounded-xl transition-colors shrink-0"
          title="Paste from clipboard"
        >
          Paste
        </button>
      </div>

      <div className="grid grid-cols-2 gap-2">
        <button
          type="button"
          onClick={handleOpenApp}
          disabled={!isConnected}
          className="h-8 px-3 bg-primary text-primary-foreground hover:bg-primary/90 rounded-full transition-colors disabled:opacity-45 disabled:cursor-not-allowed flex items-center justify-center gap-1.5 text-xs font-medium"
        >
          <ExternalLink className="w-3.5 h-3.5" />
          Open App
        </button>
        <button
          type="button"
          onClick={handleGrabPlaylist}
          disabled={!isConnected}
          className="h-8 px-3 bg-secondary text-secondary-foreground hover:bg-secondary/80 rounded-full transition-colors disabled:opacity-45 disabled:cursor-not-allowed flex items-center justify-center gap-1.5 text-xs font-medium"
        >
          <ListVideo className="w-3.5 h-3.5" />
          Scan Playlist
        </button>
      </div>

      {playlistNote && (
        <p className="text-[11px] text-primary text-center">{playlistNote}</p>
      )}
    </div>
  );
}
