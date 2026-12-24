import { defineConfig } from 'wxt';
import react from '@vitejs/plugin-react';
import fs from 'fs';
import path from 'path';

// Custom plugin to copy icons and MAIN-world media-hook.js into build output
function copyIconsPlugin() {
  return {
    name: 'copy-icons',
    writeBundle(options: any) {
      const outputDir = options.dir || 'dist/chrome-mv3';
      const publicDir = path.resolve(__dirname, 'public');
      const iconSourceDir = path.resolve(publicDir, 'icon');
      const iconOutputDir = path.resolve(outputDir, 'icon');

      if (!fs.existsSync(iconOutputDir)) {
        fs.mkdirSync(iconOutputDir, { recursive: true });
      }

      if (fs.existsSync(iconSourceDir)) {
        const files = fs.readdirSync(iconSourceDir);
        files.forEach((file) => {
          if (file.endsWith('.png')) {
            const src = path.join(iconSourceDir, file);
            const dst = path.join(iconOutputDir, file);
            fs.copyFileSync(src, dst);
          }
        });
      }

      const hookSrc = path.join(publicDir, 'media-hook.js');
      const hookDst = path.join(outputDir, 'media-hook.js');
      if (fs.existsSync(hookSrc)) {
        fs.copyFileSync(hookSrc, hookDst);
      }
    },
  };
}

// See https://wxt.dev/api/config.html
export default defineConfig({
  srcDir: 'src',
  outDir: 'dist',
  publicDir: 'public',
  manifest: {
    name: 'BarqBeam - Download Manager',
    description: 'High-speed multi-segment download manager & pure-Rust video/playlist capturer for BarqBeam desktop.',
    version: '1.1.0',
    // Firefox-specific settings - REQUIRED for Firefox Add-ons
    browser_specific_settings: {
      gecko: {
        id: 'barqbeam@qendral.dev',
        strict_min_version: '109.0',
        // Required since Nov 2025 - declares NO external data collection
        // Extension only communicates with localhost (BarqBeam desktop app)
        // Cast to any because WXT types haven't been updated for data_collection_permissions
        data_collection_permissions: {
          required: ['none'],
        },
      } as any,
    },
    permissions: [
      'storage',         // Store user preferences (theme, port, disabled sites)
      'downloads',       // Intercept browser downloads to redirect to BarqBeam
      'contextMenus',    // "Download with BarqBeam" context menu option
      'notifications',   // Notify when download is added or app not running
      'activeTab',       // Get current tab URL for referrer header
      'clipboardRead',   // Paste URLs from clipboard in popup
      'alarms',          // Periodic reconnection to BarqBeam desktop app
      'cookies',         // Read browser cookies to pass session auth to downloads
      'webRequest',      // Capture live request/response headers & media streams
      'nativeMessaging', // Auto-wake BarqBeam desktop when closed
      'scripting',       // Inject / resolve adaptive streams safely
    ],
    host_permissions: [
      'http://127.0.0.1:*/*', // Communicate with BarqBeam desktop app HTTP API (no IPv6 delay)
      'ws://127.0.0.1:*/*',   // WebSocket connection for real-time download progress & RPC
      'http://localhost:*/*',
      'ws://localhost:*/*',
      '<all_urls>',           // Read cookies & headers for downloads
    ],
    // Extension icons - copied from desktop app by copy-icons script
    icons: {
      16: 'icon/16.png',
      32: 'icon/32.png',
      48: 'icon/48.png',
      128: 'icon/128.png',
    },
    action: {
      default_title: 'BarqBeam',
      default_icon: {
        16: 'icon/16.png',
        32: 'icon/32.png',
        48: 'icon/48.png',
        128: 'icon/128.png',
      },
    },
    web_accessible_resources: [
      {
        resources: ['icon/*', 'media-hook.js'],
        matches: ['<all_urls>'],
      },
    ],
  },
  vite: () => ({
    plugins: [react(), copyIconsPlugin()],
    publicDir: 'public',
    build: {
      target: 'esnext',
    },
  }),
});
