/**
 * System Tray and Native Menu Setup for BarqBeam
 * 
 * Note: Native Rust (`tray.rs` & `window_manager.rs`) owns the system tray icon
 * and WebView2 close-to-tray teardown so BarqBeam can drop renderer RAM while
 * keeping downloads running in the background.
 */

import { invoke } from '@tauri-apps/api/core';
import { Menu, MenuItem, Submenu, PredefinedMenuItem } from '@tauri-apps/api/menu';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { exit } from '@tauri-apps/plugin-process';
import { useUIStore } from '@/stores/ui';
import { useQueueStore, selectQueuesArray } from '@/stores/queues';
import { getAppVersion } from '@/lib/version';
import i18n from '@/i18n';

// Track if the i18n language listener has been wired (avoid stacking on reload)
let menuI18nSubscribed = false;

/**
 * Tray icon is now managed natively in Rust (`tray.rs`).
 * Keep exported initializer as a no-op for caller compatibility.
 */
export async function initSystemTray(): Promise<void> {
  // Handled by Rust TrayIconBuilder in setup() so tray stays alive across WebView teardown.
}

/**
 * Initialize the native application menu
 */
export async function initAppMenu(): Promise<void> {
  const isMac =
    typeof navigator !== 'undefined' &&
    /Mac|iPhone|iPod|iPad/i.test(navigator.platform || navigator.userAgent);
  if (!isMac) {
    return;
  }

  try {
    const { current: version } = await getAppVersion();
    
    // Create About submenu (required first on macOS)
    const aboutSubmenu = await Submenu.new({
      text: 'BarqBeam',
      items: [
        await PredefinedMenuItem.new({
          item: {
            About: {
              name: 'BarqBeam',
              version,
              copyright: '© 2026 BarqBeam · qendral',
            },
          },
        }),
        await PredefinedMenuItem.new({ item: 'Separator' }),
        await MenuItem.new({
          id: 'settings',
          text: i18n.t('appMenu.settings'),
          accelerator: 'CmdOrCtrl+,',
          action: () => {
            useUIStore.getState().setShowSettingsDialog(true);
          },
        }),
        await PredefinedMenuItem.new({ item: 'Separator' }),
        await PredefinedMenuItem.new({ item: 'Services' }),
        await PredefinedMenuItem.new({ item: 'Separator' }),
        await PredefinedMenuItem.new({ item: 'Hide' }),
        await PredefinedMenuItem.new({ item: 'HideOthers' }),
        await PredefinedMenuItem.new({ item: 'ShowAll' }),
        await PredefinedMenuItem.new({ item: 'Separator' }),
        await PredefinedMenuItem.new({ item: 'Quit' }),
      ],
    });

    // Create File submenu
    const fileSubmenu = await Submenu.new({
      text: i18n.t('appMenu.file'),
      items: [
        await MenuItem.new({
          id: 'new-download',
          text: i18n.t('menu.newDownload'),
          accelerator: 'CmdOrCtrl+N',
          action: () => {
            useUIStore.getState().setShowNewDownloadDialog(true);
          },
        }),
        await MenuItem.new({
          id: 'batch-import',
          text: i18n.t('appMenu.batchImport'),
          accelerator: 'CmdOrCtrl+Shift+N',
          action: () => {
            useUIStore.getState().setShowBatchImportDialog(true);
          },
        }),
        await PredefinedMenuItem.new({ item: 'Separator' }),
        await MenuItem.new({
          id: 'export-downloads',
          text: i18n.t('appMenu.exportDownloads'),
          accelerator: 'CmdOrCtrl+E',
          action: () => {
            // TODO: Implement export
            console.log('Export downloads');
          },
        }),
        await MenuItem.new({
          id: 'import-downloads',
          text: i18n.t('appMenu.importDownloads'),
          accelerator: 'CmdOrCtrl+I',
          action: () => {
            // TODO: Implement import
            console.log('Import downloads');
          },
        }),
        await PredefinedMenuItem.new({ item: 'Separator' }),
        await PredefinedMenuItem.new({ item: 'CloseWindow' }),
      ],
    });

    // Create Edit submenu
    const editSubmenu = await Submenu.new({
      text: i18n.t('appMenu.edit'),
      items: [
        await PredefinedMenuItem.new({ item: 'Undo' }),
        await PredefinedMenuItem.new({ item: 'Redo' }),
        await PredefinedMenuItem.new({ item: 'Separator' }),
        await PredefinedMenuItem.new({ item: 'Cut' }),
        await PredefinedMenuItem.new({ item: 'Copy' }),
        await PredefinedMenuItem.new({ item: 'Paste' }),
        await PredefinedMenuItem.new({ item: 'SelectAll' }),
      ],
    });

    // Create Queues submenu
    const queuesSubmenu = await createQueuesSubmenu();

    // Create View submenu
    const viewSubmenu = await Submenu.new({
      text: i18n.t('appMenu.view'),
      items: [
        await MenuItem.new({
          id: 'toggle-sidebar',
          text: i18n.t('appMenu.toggleSidebar'),
          accelerator: 'CmdOrCtrl+B',
          action: () => {
            useUIStore.getState().toggleSidebar();
          },
        }),
        await PredefinedMenuItem.new({ item: 'Separator' }),
        await PredefinedMenuItem.new({ item: 'Fullscreen' }),
      ],
    });

    // Create Window submenu
    const windowSubmenu = await Submenu.new({
      text: i18n.t('appMenu.window'),
      items: [
        await PredefinedMenuItem.new({ item: 'Minimize' }),
        await PredefinedMenuItem.new({ item: 'Maximize' }),
        await PredefinedMenuItem.new({ item: 'Separator' }),
        await MenuItem.new({
          id: 'minimize-to-tray',
          text: i18n.t('appMenu.minimizeToTray'),
          action: async () => {
            await hideToTray();
          },
        }),
      ],
    });
    await windowSubmenu.setAsWindowsMenuForNSApp();

    // Create Help submenu
    const helpSubmenu = await Submenu.new({
      text: i18n.t('appMenu.help'),
      items: [
        await MenuItem.new({
          id: 'check-updates',
          text: i18n.t('appMenu.checkUpdates'),
          action: () => {
            useUIStore.getState().setShowAboutDialog(true);
          },
        }),
      ],
    });
    await helpSubmenu.setAsHelpMenuForNSApp();

    // Create main menu
    const menu = await Menu.new({
      items: [
        aboutSubmenu,
        fileSubmenu,
        editSubmenu,
        queuesSubmenu,
        viewSubmenu,
        windowSubmenu,
        helpSubmenu,
      ],
    });

    await menu.setAsAppMenu();
    console.log('Native app menu initialized successfully');
  } catch (err) {
    console.error('Failed to initialize app menu:', err);
  }
}

/**
 * Create the Queues submenu with dynamic queue items
 */
async function createQueuesSubmenu(): Promise<Submenu> {
  const queues = selectQueuesArray(useQueueStore.getState());
  
  const queueItems: (MenuItem | PredefinedMenuItem)[] = [
    await MenuItem.new({
      id: 'manage-queues',
      text: i18n.t('appMenu.manageQueues'),
      action: () => {
        useUIStore.getState().setShowQueueManagerDialog(true);
      },
    }),
    await PredefinedMenuItem.new({ item: 'Separator' }),
  ];

  // Add queue items
  for (const queue of queues) {
    queueItems.push(
      await MenuItem.new({
        id: `queue-${queue.id}`,
        text: i18n.t('appMenu.startQueue', { name: queue.name }),
        action: () => {
          // TODO: Start specific queue
          console.log('Start queue:', queue.name);
        },
      })
    );
  }

  if (queues.length === 0) {
    queueItems.push(
      await MenuItem.new({
        id: 'no-queues',
        text: i18n.t('appMenu.noQueues'),
        enabled: false,
      })
    );
  }

  return Submenu.new({
    text: i18n.t('menu.queues'),
    items: queueItems,
  });
}

/**
 * Show the main window and bring it to front
 */
export async function showMainWindow(): Promise<void> {
  try {
    const window = getCurrentWindow();
    await window.show();
    await window.unminimize();
    await window.setFocus();
  } catch (err) {
    console.error('Failed to show main window:', err);
  }
}

/**
 * Hide/close the main window to tray (releases WebView2 RAM on Windows/Linux).
 */
export async function hideToTray(): Promise<void> {
  try {
    await invoke('minimize_to_tray_cmd');
  } catch (err) {
    console.warn('minimize_to_tray_cmd fallback to window.hide():', err);
    try {
      const window = getCurrentWindow();
      await window.hide();
    } catch (hideErr) {
      console.error('Failed to hide to tray:', hideErr);
    }
  }
}

/**
 * Quit BarqBeam cleanly (bypasses ExitRequested tray-preservation guard).
 */
export async function quitApplication(): Promise<void> {
  try {
    await invoke('quit_app');
  } catch {
    await exit(0);
  }
}

/**
 * Window close behavior is owned natively in Rust (`lib.rs` on_window_event).
 */
export async function setupCloseHandler(): Promise<void> {
  // Handled by Rust WindowEvent::CloseRequested + RunEvent::ExitRequested
}

/**
 * Clean up system tray on app shutdown (managed by Rust).
 */
export async function cleanupSystemTray(): Promise<void> {
  // Managed by Rust tray lifecycle
}

/**
 * Initialize all system integrations (app menu & i18n listener; tray is Rust-owned).
 */
export async function initSystemIntegrations(): Promise<void> {
  await Promise.all([
    initSystemTray(),
    initAppMenu(),
    setupCloseHandler(),
  ]);

  // Rebuild the macOS application menu when UI language changes (Rust refreshes tray menu via update_settings).
  if (!menuI18nSubscribed) {
    menuI18nSubscribed = true;
    i18n.on('languageChanged', () => {
      initAppMenu().catch(console.error);
    });
  }
}
