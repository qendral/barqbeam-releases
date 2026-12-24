# VoltGet Browser Extension

Modern browser extension for VoltGet — capture downloads directly from your browser.

## 📥 Download

Get the latest extension from [GitHub Releases](https://github.com/voltget/voltget/releases/latest):

| Browser | Download |
|---------|----------|
| ![Chrome](https://img.shields.io/badge/Chrome-4285F4?logo=googlechrome&logoColor=white) | [Download for Chrome](https://github.com/voltget/voltget/releases/latest) |
| ![Firefox](https://img.shields.io/badge/Firefox-FF7139?logo=firefox&logoColor=white) | [Download for Firefox](https://github.com/voltget/voltget/releases/latest) |
| ![Edge](https://img.shields.io/badge/Edge-0078D7?logo=microsoftedge&logoColor=white) | Use Chrome version |
| ![Brave](https://img.shields.io/badge/Brave-FB542B?logo=brave&logoColor=white) | Use Chrome version |

> **Note:** Extension files are named `voltget-extension-chrome-vX.Y.Z.zip` and `voltget-extension-firefox-vX.Y.Z.zip`

---

## 🔧 Installation

### Chrome / Edge / Brave

1. Download the Chrome extension zip from the latest release
2. Extract the zip file to a folder
3. Open your browser and go to `chrome://extensions` (or `edge://extensions`)
4. Enable **Developer mode** (toggle in the top right)
5. Click **Load unpacked**
6. Select the extracted folder
7. Done! The VoltGet icon will appear in your toolbar

### Firefox

1. Download the Firefox extension zip from the latest release
2. Extract the zip file
3. Open Firefox and go to `about:debugging#/runtime/this-firefox`
4. Click **Load Temporary Add-on**
5. Select any file from the extracted folder
6. Done! The VoltGet icon will appear in your toolbar

> **Note:** Firefox temporary add-ons are removed when Firefox closes. For permanent installation, the extension would need to be signed by Mozilla.

---

## ✨ Features

- 🚀 **Download Interception** — Automatically capture downloads and send to VoltGet
- 🎯 **Context Menu** — Right-click any link → "Download with VoltGet"
- 📋 **Batch Downloads** — Download multiple files at once
- ⚡ **Real-time Updates** — See download progress in the popup
- 🔒 **Per-Site Control** — Enable/disable on specific sites
- 🌙 **Dark Mode** — System-aware theme support

---

## 🔗 How It Works

The extension connects to the VoltGet desktop app running on your computer.

**Requirements:**
- VoltGet desktop app must be running
- Default integration port: `7899` (configurable in VoltGet Settings → Extensions)

When you click a download link or right-click → "Download with VoltGet", the extension sends the URL to VoltGet, which handles the download with:
- Multi-segment parallel downloading
- Pause and resume capability
- Queue management
- Speed limiting

---

## ⚙️ Settings

Click the extension icon → Settings to configure:

- **Auto-intercept** — Capture downloads automatically
- **File patterns** — Which file types to intercept
- **Disabled sites** — Sites where VoltGet won't intercept

---

## 🔍 Troubleshooting

### Extension not connecting?

1. Make sure VoltGet desktop app is running
2. Check the connection port in VoltGet Settings → Extensions
3. Look for the extension icon — a red badge means connection failed
4. Click the extension icon to see detailed connection status

### Downloads not being intercepted?

1. Verify the extension shows "Connected" when you click it
2. Check that "Auto-intercept downloads" is enabled
3. Verify the file type matches your intercept patterns
4. Make sure the website isn't in your disabled sites list

---

## 🛠️ Development

```bash
# Install dependencies
pnpm install

# Development mode
pnpm --filter @voltget/extension dev          # Chrome
pnpm --filter @voltget/extension dev:firefox  # Firefox

# Build
pnpm --filter @voltget/extension build:chrome   # Chrome
pnpm --filter @voltget/extension build:firefox  # Firefox
```

### Building from Source

```bash
# Clone the repository
git clone https://github.com/voltget/voltget.git
cd voltget

# Install dependencies
pnpm install

# Build extensions
pnpm --filter @voltget/extension build:chrome
pnpm --filter @voltget/extension build:firefox
```

Built extensions will be in `apps/extension/dist/`.

---

## 📜 License

MIT — Same as the main VoltGet project.
