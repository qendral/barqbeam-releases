<p align="center">
  <img src="screenshots/voltget-logo.png" alt="VoltGet Logo" width="136" />
</p>

<h1 align="center">VoltGet</h1>

<p align="center">
  <b>English</b> · <a href="README.ar.md">العربية</a>
</p>

<p align="center">
  <strong>Fast, lightweight Windows download manager with a native media engine — built in Rust.</strong><br />
  No ads · No trial · No sign-up · No external FFmpeg or yt-dlp required
</p>

<p align="center">
  <a href="https://github.com/qendral/voltget-releases/releases/latest"><img src="screenshots/badges/v2/latest-release.svg" alt="Latest Release" /></a><br />
  <sub><i>Latest Release</i></sub><br /><br />
  <a href="https://github.com/qendral/voltget-releases/releases"><img src="screenshots/badges/v2/downloads.svg" alt="Total Downloads" /></a><br />
  <sub><i>Total Downloads</i></sub><br /><br />
  <img src="screenshots/badges/v2/platform.svg" alt="Windows 10/11 (x64)" /><br />
  <sub><i>Windows 10/11 x64</i></sub><br /><br />
  <img src="screenshots/badges/v2/installer.svg" alt="5.4 MB Installer" /><br />
  <sub><i>5.4 MB Installer</i></sub><br /><br />
  <img src="screenshots/badges/v2/engine.svg" alt="Rust + Tauri v2" /><br />
  <sub><i>Rust + Tauri v2</i></sub>
</p>

<p align="center">
  <a href="https://github.com/qendral/voltget-releases/releases/latest"><img src="screenshots/badges/v2/btn-download.svg" alt="Download for Windows x64" height="40" /></a>
  &nbsp;
  <a href="https://youtu.be/tR4X2Kdfq98"><img src="screenshots/badges/v2/btn-video.svg" alt="Watch Setup Guide" height="40" /></a>
</p>

<p align="center">
  <sub>Per-user installer (no Administrator rights needed) · English &amp; Arabic installer · First launch shows SmartScreen? <a href="#faq">See why</a>.</sub>
</p>

<p align="center">
  <a href="#why-voltget">Why VoltGet</a> ·
  <a href="#voltget-vs-idm">Comparison</a> ·
  <a href="#screenshots">Screenshots</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="#security-and-requirements">Requirements</a> ·
  <a href="#faq">FAQ</a>
</p>

<p align="center">
  <img src="screenshots/voltget-home.png" alt="VoltGet Main Interface" width="900" />
</p>

> **What's New in [v1.0.2](https://github.com/qendral/voltget-releases/releases/tag/v1.0.2):** Fast **8-segment `minisign`-verified** in-app updater (zero browser redirects), redesigned compact 2-column Welcome Guide with embedded setup video, live segmented progress bar + IDM-style table in **Details ▾**, up to **32 parallel segments**, and a brand-new electric-blue icon.

---

## Why VoltGet

| | |
| :--- | :--- |
| ⚡ **1–32 parallel segments** | True HTTP `Range` workers with **dynamic work-stealing** (finished workers split remaining bytes from slower ones), `12s` Stall Guard reconnect, and direct random-access writes — no post-download merge freeze. |
| 🎬 **Native media engine** | Built-in Rust support for **YouTube** (SABR, MP4/WebM up to 4K/8K), **HLS** with **AES-128 decryption**, **DASH**, **MEGA**, and **playlists** — with native MP4, WebM/EBML, and TS-to-MP4 muxers. **Zero FFmpeg or yt-dlp needed.** |
| 🔄 **Refresh expired links** | Swap in a fresh URL (with updated cookies & headers) and resume a multi-gigabyte download right from the last saved byte. |
| 🔐 **Session cookies & logins** | Forwards your active browser cookies and stores site credentials (Basic Auth) for protected downloads. |
| 🌐 **Captures everything** | Bundled MV3 extension for **Chrome, Edge, Brave & Firefox**. One-click hover grabs on videos, **Reels**, **audio**, **images**, and links — plus **right-click → Download selected links**. |
| 📋 **Smart HTML link extraction** | Paste or drag a text selection (even when URLs hide behind link text) and VoltGet extracts the real target URLs automatically. |
| 📊 **Live segmented progress** | Proportional segmented bar + IDM-style per-segment breakdown inside **Details ▾**, rendered smoothly on the GPU. |
| 🪶 **Tiny footprint** | **5.4 MB** installer and a **~10 MB Rust core** while actively downloading. Closing the window unloads WebView2 while downloads keep running in the tray. |
| 🛡️ **Fast signed updates** | Checks automatically on startup and asks before downloading. Updates pull across **8 parallel connections** and pass **`minisign`** verification before running. |
| 🌙 **Power tools built in** | **Shutdown / Sleep / Hibernate / custom command** after queues, **per-site extension toggle**, silent background auto-wake, smart filename/MIME detection, **Export / Import**, and move-file management. |
| 🌍 **4 languages (full RTL)** | English, **العربية (Arabic)**, **فارسی (Persian)**, and **简体中文 (Chinese)** — plus an English/Arabic installer. |

---

## VoltGet vs. IDM

| Feature | VoltGet | IDM | Typical Electron Managers |
| :--- | :---: | :---: | :---: |
| **Price & ads** | **Free, no ads, no trial** | Paid after 30-day trial | Varies |
| **Installer size** | **5.4 MB** | ~12 MB | 80–150 MB |
| **Core engine** | **Native Rust (tray-first)** | Native C++ | Node / Chromium |
| **Parallel segments** | **1–32 + work-stealing** | Up to 32 | Varies |
| **YouTube / HLS / DASH muxing** | **Built-in (no FFmpeg)** | Basic / browser capture | Usually needs yt-dlp + FFmpeg |
| **Refresh expired links** | **Built-in** | Built-in | Often missing |
| **Arabic & RTL UI** | **Built-in (app + installer)** | Limited | Rarely complete |
| **Signed in-app updates** | **8-segment + `minisign`** | Manual / popup | Standard single-stream |
| **Admin rights to install** | **Not required** | Often required | Varies |

---

## Screenshots

| YouTube Watch — 14 Qualities | YouTube Home — Compact Hover Pill |
| :---: | :---: |
| ![VoltGet YouTube Watch Overlay](screenshots/voltget-youtube-watch.jpg) | ![VoltGet YouTube Home Pill](screenshots/voltget-youtube-home.jpg) |
| Choose MP4 / WebM qualities & sizes right on the player | Clean compact pill — never covers player controls |

### Lightweight Core Footprint
<p align="center">
  <img src="screenshots/voltget-ram.png" alt="VoltGet Core RAM Footprint" width="840" /><br />
  <sub>Core <code>VoltGet</code> Rust engine in Task Manager (~10.0 MB RAM, 0.2% CPU) while actively downloading at 2.3 Mbps. While a UI window is open, Windows WebView2 runs separate renderer processes and unloads them automatically when minimized to the system tray.</sub>
</p>

---

## Quick Start

1. Download **`VoltGet_*_x64-setup.exe`** from [Releases](https://github.com/qendral/voltget-releases/releases/latest) and run it (no admin rights required).
2. Follow the built-in **Welcome Guide** on first launch (or reopen it anytime via **Settings → Extensions → Watch video guide**) to load the bundled browser extension in Chrome, Edge, Brave, or Firefox.
3. Prefer a visual walkthrough? [Watch the setup video on YouTube](https://youtu.be/tR4X2Kdfq98).

---

## Security and Requirements

| Item | Details |
| :--- | :--- |
| **Supported OS** | Windows 10 / 11 (x64) — WebView2 installs automatically if missing |
| **Installer Size** | ~5.4 MB (per-user NSIS, no Administrator rights required) |
| **Update Integrity** | Every update includes a `.sig` verified via `minisign` against the bundled public key before launching |
| **Data & Privacy** | Zero ads, zero accounts, zero tracking — downloads & settings stay locally in SQLite |

---

## FAQ

<details>
<summary><strong>Why does Windows SmartScreen show "Windows protected your PC"?</strong></summary>
VoltGet is an independent desktop app and does not yet carry a paid Windows EV code-signing certificate. Click <strong>More info → Run anyway</strong> on first install. All in-app updates are cryptographically verified with <code>minisign</code> before launching.
</details>

<details>
<summary><strong>How do updates work?</strong></summary>
VoltGet checks automatically on startup and shows a toast — clicking it opens the About dialog so you can confirm before downloading. Updates download across 8 parallel connections, verify their digital signature, and install in-app without opening a browser.
</details>

<details>
<summary><strong>Do I need to download the browser extension separately?</strong></summary>
No. It is bundled inside VoltGet's install folder. Open the folder and replay the embedded video guide anytime from <strong>Settings → Extensions</strong>.
</details>

<details>
<summary><strong>Does VoltGet work on macOS or Linux?</strong></summary>
Only <strong>Windows 10 / 11 (x64)</strong> installers are published right now.
</details>

<details>
<summary><strong>Is it really free with no ads or trial?</strong></summary>
Yes — no sign-up, no trial timer, and no ads.
</details>

---

<p align="center">
  <sub>© 2026 VoltGet · qendral</sub>
</p>
