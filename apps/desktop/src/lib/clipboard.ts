import { invoke } from '@tauri-apps/api/core';

const isTauri = () =>
  typeof window !== 'undefined' && (window as any).__TAURI_INTERNALS__ !== undefined;

/**
 * Read text from the system clipboard. Uses the native Win32 Tauri command in desktop builds
 * so menu/context-menu/shortcut pastes never fail due to WebView2 focus or permission prompts.
 */
export async function readClipboardText(): Promise<string> {
  if (isTauri()) {
    try {
      const nativeText = await invoke<string>('read_clipboard_text');
      if (typeof nativeText === 'string') {
        return nativeText;
      }
    } catch {
      // Fall back to browser clipboard API if native command fails
    }
  }
  return navigator.clipboard.readText();
}
