<p align="center">
  <img src="screenshots/voltget-logo.png" alt="VoltGet Logo" width="136" />
</p>

<h1 align="center">VoltGet</h1>

<p align="center">
  <strong>Fast, lightweight Windows download manager with a native media engine — built in Rust.</strong><br />
  No ads · No trial · No sign-up · No external FFmpeg or yt-dlp required
</p>

<p align="center">
  <a href="https://github.com/qendral/voltget-releases/releases/latest"><img src="https://img.shields.io/github/v/release/qendral/voltget-releases?color=2563eb&label=latest%20release&style=flat-square" alt="Latest Release" /></a>
  <a href="https://github.com/qendral/voltget-releases/releases"><img src="https://img.shields.io/github/downloads/qendral/voltget-releases/total?color=0ea5e9&label=downloads&style=flat-square" alt="Total Downloads" /></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20(x64)-1e3a8a?style=flat-square" alt="Windows 10/11 x64" />
  <img src="https://img.shields.io/badge/installer-5.4%20MB-0284c7?style=flat-square" alt="5.4 MB Installer" />
  <img src="https://img.shields.io/badge/engine-Rust%20%2B%20Tauri%20v2-0f172a?style=flat-square" alt="Rust + Tauri v2" />
</p>

<p align="center">
  <a href="https://github.com/qendral/voltget-releases/releases/latest"><img src="https://img.shields.io/badge/Download%20for%20Windows%20x64-2563EB?style=for-the-badge&logo=windows&logoColor=white" alt="Download for Windows x64" height="40" /></a>
  &nbsp;
  <a href="https://youtu.be/tR4X2Kdfq98"><img src="https://img.shields.io/badge/Watch%20Setup%20Guide-0F172A?style=for-the-badge&logo=youtube&logoColor=38BDF8" alt="Watch Setup Guide" height="40" /></a>
</p>

<p align="center">
  <sub>Per-user installer (no Administrator rights needed) · English &amp; Arabic installer · First launch shows SmartScreen? <a href="#faq">See why</a>.</sub>
</p>

<p align="center">
  <a href="#highlights">Highlights</a> ·
  <a href="#voltget-vs-idm">Comparison</a> ·
  <a href="#screenshots">Screenshots</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="#faq">FAQ</a>
</p>

<p align="center">
  <img src="screenshots/voltget-home.png" alt="VoltGet Main Interface" width="900" />
</p>

---

## Highlights

- **Multi-segment acceleration (1–32 parts):** True parallel HTTP `Range` connections with **dynamic work-stealing** (finished workers split remaining bytes from slower ones), a `12s` Stall Guard auto-reconnect, and direct random-access writing — no post-download merge freeze.
- **Native media engine (zero external tools):** Built-in Rust support for **YouTube** (SABR, multi-quality MP4/WebM up to 4K/8K), **HLS** with **AES-128 decryption**, **DASH**, **MEGA**, and **playlists** — with native MP4, WebM/EBML, and TS-to-MP4 muxers.
- **Live segmented progress:** Watch each segment fill in real time with a proportional segmented bar and an IDM-style per-segment breakdown inside **Details ▾**.
- **Tiny footprint:** **5.4 MB** installer and a **~10 MB Rust core** while actively downloading. Closing the window unloads WebView2 completely while active downloads stay running in the system tray.
- **Bundled browser extension (MV3):** Ships right inside the installer for **Chrome, Edge, Brave, and Firefox** — captures downloads, offers multi-quality menus on video players, and shows a compact hover pill on YouTube Home.
- **Fast signed auto-updates:** In-app updates download across **8 parallel segments**, verify a **`minisign` cryptographic signature** before execution, and install with zero browser redirects.
- **Queues, scheduler & recovery:** Categories, batch import, drag-and-drop, speed limits, configurable temp storage, and SQLite crash-safe resume.
- **4 languages with full RTL:** English, **العربية (Arabic)**, **فارسی (Persian)**, and **简体中文 (Chinese)**.

---

## VoltGet vs. IDM

| Feature | VoltGet | IDM | Typical Electron Managers |
| :--- | :---: | :---: | :---: |
| **Price & ads** | **Free, no ads, no trial** | Paid after 30-day trial | Varies |
| **Installer size** | **5.4 MB** | ~12 MB | 80–150 MB |
| **Core engine** | **Native Rust (tray-first)** | Native C++ | Node / Chromium |
| **Parallel segments** | **1–32 + work-stealing** | Up to 32 | Varies |
| **YouTube / HLS / DASH muxing** | **Built-in (no FFmpeg)** | Basic / browser capture | Usually needs yt-dlp + FFmpeg |
| **Arabic & RTL UI** | **Built-in (app + installer)** | Limited | Rarely complete |
| **Signed in-app updates** | **8-segment + `minisign`** | Manual / popup | Standard single-stream |
| **Admin rights to install** | **Not required** | Often required | Varies |

---

## Screenshots

### YouTube Player — Multi-Quality Selection
![VoltGet YouTube Watch Overlay](screenshots/voltget-youtube-watch.jpg)

### YouTube Home — Compact Hover Pill
![VoltGet YouTube Home Pill](screenshots/voltget-youtube-home.jpg)

### Lightweight Core Footprint
![VoltGet Core RAM Footprint](screenshots/voltget-ram.png)
<sub>Core `VoltGet` Rust engine row shown in Windows Task Manager (~10.0 MB RAM, 0.2% CPU) while actively downloading at 2.3 Mbps. While a UI window is open, Windows WebView2 runs separate renderer processes and unloads them automatically when minimized to the system tray.</sub>

---

## Quick Start

1. Download the latest **`VoltGet_*_x64-setup.exe`** from [Releases](https://github.com/qendral/voltget-releases/releases/latest) and run it (no admin rights required).
2. On first launch, follow the built-in **Welcome Guide** (or open it anytime via **Settings → Extensions → Watch video guide**) to load the bundled browser extension in Chrome, Edge, Brave, or Firefox.
3. Prefer a visual walkthrough? [Watch the setup video on YouTube](https://youtu.be/tR4X2Kdfq98).

---

## FAQ

<details>
<summary><strong>Why does Windows SmartScreen show "Windows protected your PC"?</strong></summary>
VoltGet is an independent desktop app and does not yet carry a paid Windows EV code-signing certificate. Click <strong>More info → Run anyway</strong> on first install. All in-app updates are cryptographically verified with <code>minisign</code> against our bundled public key before launching.
</details>

<details>
<summary><strong>How do updates work?</strong></summary>
VoltGet checks for new releases automatically on startup and notifies you with a toast — clicking it opens the About dialog so you can confirm before downloading. Updates download across 8 parallel connections, verify their digital signature, and install in-app without opening a browser.
</details>

<details>
<summary><strong>Where is the browser extension? Do I need to download it separately?</strong></summary>
No separate download is needed. The extension ships inside VoltGet's installation folder. You can open that folder and replay the embedded setup video anytime from <strong>Settings → Extensions</strong>.
</details>

<details>
<summary><strong>Does VoltGet work on macOS or Linux?</strong></summary>
Only <strong>Windows 10 / 11 (x64)</strong> installers are published here right now.
</details>

<details>
<summary><strong>Does VoltGet have ads, accounts, or trials?</strong></summary>
No — VoltGet is free to use with no sign-up, no trial timer, and no ads.
</details>

---

<p align="center">
  <sub>© 2026 VoltGet · qendral</sub>
</p>
