<p align="center">
  <img src="screenshots/barqbeam-logo.png" alt="BarqBeam Logo" width="136" />
</p>

<h1 align="center">BarqBeam</h1>

<p align="center">
  <b>English</b> · <a href="README.ar.md">العربية</a>
</p>

<p align="center">
  A Windows download manager written in Rust, with built-in media support.<br />
  No ads · No trial · No sign-up · No FFmpeg or yt-dlp needed
</p>

<p align="center">
  <a href="https://github.com/qendral/barqbeam-releases/releases/latest"><img src="screenshots/badges/v9/latest-release.svg" alt="Latest Release" /></a><br />
  <sub><i>Latest Release</i></sub><br /><br />
  <a href="https://github.com/qendral/barqbeam-releases/releases"><img src="screenshots/badges/v9/downloads.svg" alt="Total Downloads" /></a><br />
  <sub><i>Total Downloads</i></sub><br /><br />
  <img src="screenshots/badges/v2/platform.svg" alt="Windows 10/11 (x64)" /><br />
  <sub><i>Windows 10/11 x64</i></sub><br /><br />
  <img src="screenshots/badges/v6/installer.svg" alt="6.4 MB Installer" /><br />
  <sub><i>6.4 MB Installer</i></sub><br /><br />
  <img src="screenshots/badges/v2/engine.svg" alt="Rust + Tauri v2" /><br />
  <sub><i>Rust + Tauri v2</i></sub>
</p>

<p align="center">
  <a href="https://github.com/qendral/barqbeam-releases/releases/latest"><img src="screenshots/badges/v2/btn-download.svg" alt="Download for Windows x64" height="40" /></a>
  &nbsp;
  <a href="https://youtu.be/6rKEOtQPAIc"><img src="screenshots/badges/v2/btn-video.svg" alt="Watch Setup Guide" height="40" /></a>
</p>

<p align="center">
  <sub>Installs per user without admin rights · English and Arabic setup · SmartScreen warning? <a href="#faq">See why</a>.</sub>
</p>

<p align="center">
  <a href="https://qendral.github.io/barqbeam-releases/">Website</a> ·
  <a href="#highlights">Highlights</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#barqbeam-vs-idm">Comparison</a> ·
  <a href="#screenshots">Screenshots</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="#security-and-requirements">Requirements</a> ·
  <a href="#faq">FAQ</a>
</p>

<p align="center">
  <img src="screenshots/barqbeam-home.png" alt="BarqBeam Main Interface" width="900" />
</p>

> New in [v1.4.0](https://github.com/qendral/barqbeam-releases/releases/tag/v1.4.0): Smart ZIP Peek (browse & extract individual files from remote ZIP archives over HTTP Range), Alarm-Clock Smart Clip picker with parallel ranged downloads and A/V/subtitle sync, multi-language YouTube dubbed audio tracks (`VISIONOS 1.02`), embedded `tx3g` subtitles + matching `.srt` sidecars for Windows 11 Media Player, localhost bridge token & `If-Range` hardening, native Win32 clipboard reader, Open File/Folder & updater auto-relaunch fixes, and BitTorrent completion fixes (built on `v1.3.0`'s pure-Rust BitTorrent engine). Open source under the [MIT License](LICENSE).

---

## Highlights

- Split downloads across 1 to 32 HTTP `Range` segments. Idle workers take remaining bytes from slower ones, and stalled connections retry after 12s. Each worker writes straight to disk, with no merge pause at the end.
- Save media from YouTube (MP4 and WebM up to 4K/8K, multi-language dubbed audio, Smart Clip range trimming downloaded in parallel, and embedded `tx3g` + synced `.srt` / `.vtt` subtitles), Vimeo, SoundCloud, HLS with AES-128 decryption, DASH, MEGA, and playlists. Direct host resolvers handle MediaFire, Pixeldrain, and GoFile automatically. Built-in Rust muxers handle MP4, WebM/EBML, and TS-to-MP4 output without FFmpeg or yt-dlp.
- Download `magnet:` links and `.torrent` files with the built-in pure-Rust BitTorrent engine (`librqbit`) featuring selective file download, lazy DHT startup (zero idle overhead), and auto-stop seeding on completion.
- Peek inside remote `.zip` archives over HTTP `Range` (`Smart ZIP Peek`) to browse contents and extract only the files you need (Zip64 + Zip Slip sanitization).
- Verify downloaded files with streaming `SHA-256` / `MD5` checksums, check live free disk space before downloading, keep Windows awake while transferring, optionally monitor your clipboard or group downloads by domain subfolder, retry all failed items, and export your URL list to `.txt`.
- Refresh an expired URL with updated cookies and headers, then resume your download from the last saved byte.
- Forward active browser cookies and store Basic Auth logins for protected sites.
- Capture videos, Reels, audio, images, and links with the bundled MV3 extension for Chrome, Edge, Brave, and Firefox. Select text on any page, right-click, and send every link inside to BarqBeam.
- Toggle the extension per site when you prefer your browser's own downloader.
- Paste or drag web selections that hide addresses behind link text; BarqBeam pulls out the real URLs for you.
- Open Details to inspect a live segmented progress bar and per-segment status table.
- Download with a 6.4 MB installer and a ~10 MB Rust core in Task Manager. Close the window to unload WebView2 while downloads continue in the system tray.
- Check for updates at startup, confirm before downloading, and install inside the app. Updates fetch across 8 connections and pass `minisign` verification before launch.
- Run shutdown, sleep, hibernate, or a custom command when a queue finishes. Wake BarqBeam silently in the background when links arrive.
- Detect filenames from HTTP headers and MIME types, move finished files, and export or import your download list.
- Switch between English, Arabic, Persian, and Simplified Chinese, with full RTL layout and an English/Arabic installer.

---

## Architecture

BarqBeam is built on a Tauri + React desktop shell powered by four dedicated subsystems:

- **Universal Highest-Quality Capture (MV3 Extension):** Early page hooks and stream sniffing across web players (YouTube, Reels/social feeds, embedded HTML5, HLS, and DASH players) to capture the highest available resolution and bitrate on any site — up to 4K/8K, never capped to low-res progressive streams — with automatic split video+audio pairing, HLS/playlist detection, a floating on-player quality/size picker, active cookie/header forwarding, and highlighted-text link extraction.
- **Pure-Rust Media & Muxing Stack:** Native YouTube (SABR + automatic expired-link refresh on resume), HLS with AES-128 decryption, DASH, MEGA, and playlists, backed by built-in Rust MP4, WebM/EBML, and TS-to-MP4 muxers with zero FFmpeg, Python, or yt-dlp dependencies.
- **Adaptive Multi-Segment Core:** 1–32 dynamic HTTP `Range` segments with work-stealing, direct-to-disk writes (no merge pause), and automatic stall recovery.
- **Windows-Native Footprint & Update Security:** 6.4 MB per-user installer, automatic WebView2 idle memory trimming, a lightweight native Win32 progress window (enabled by default) and WebView2 suspension on minimize, authenticated localhost extension bridge (`Host`/`Origin` + pairing token), `If-Range` ETag/Last-Modified pinning, full Arabic/RTL support, and 8-connection in-app updates verified with `minisign` (auto-relaunch after install).

---

## BarqBeam vs. IDM

| Feature | BarqBeam | IDM | Typical Electron Managers |
| :--- | :---: | :---: | :---: |
| Price and ads | Free, no ads, no trial | Paid after 30-day trial | Varies |
| Installer size | 6.4 MB | ~12 MB | 80 to 150 MB |
| Core engine | Native Rust, tray-first | Native C++ | Node / Chromium |
| Parallel segments | 1 to 32, work-stealing | Up to 32 | Varies |
| YouTube / HLS / DASH muxing | Built-in, no FFmpeg | Basic browser capture | Usually needs yt-dlp + FFmpeg |
| Refresh expired links | Built-in | Built-in | Often missing |
| Arabic and RTL UI | App and installer | Limited | Rarely complete |
| Signed in-app updates | 8-segment + `minisign` | Manual prompt | Single stream |
| Admin rights to install | Not required | Often required | Varies |

---

## Screenshots

| YouTube Watch (14 qualities + New Download) | YouTube Home (18 qualities) |
| :---: | :---: |
| ![BarqBeam YouTube Watch Overlay](screenshots/barqbeam-youtube-watch.jpg) | ![BarqBeam YouTube Home Pill](screenshots/barqbeam-youtube-home.jpg) |
| Pick MP4 or WebM qualities and file sizes directly on the player and in the New Download composer. | Compact floating pill and quality list on the YouTube home feed. |

### Memory Usage in Task Manager

<p align="center">
  <img src="screenshots/barqbeam-ram.png" alt="BarqBeam Memory Usage" width="840" /><br />
  <sub><code>BarqBeam</code> using only <code>7.0 MB</code> total RAM in Task Manager while actively downloading a 5-part file at <code>3.58 MB/s</code> with the lightweight native Win32 progress window open (1.4% CPU, zero WebView2 processes). Closing the main window unloads WebView2 completely while downloads continue in the system tray.</sub>
</p>

---

## Quick Start

1. Download `BarqBeam_*_x64-setup.exe` from [Releases](https://github.com/qendral/barqbeam-releases/releases/latest) and run it. No admin rights are required.
   Or install via [Scoop](https://scoop.sh):
   ```powershell
   scoop bucket add qendral https://github.com/qendral/scoop-bucket
   scoop install barqbeam
   ```
2. Follow the Welcome Guide on first launch to load the bundled extension in Chrome, Edge, Brave, or Firefox. Reopen it anytime from Settings → Extensions → Watch video guide.
3. Prefer a walkthrough? [Watch the setup video on YouTube](https://youtu.be/6rKEOtQPAIc), or share feedback in [GitHub Discussions](https://github.com/qendral/barqbeam-releases/discussions/1).

---

## Security and Requirements

| Item | Details |
| :--- | :--- |
| Supported OS | Windows 10 / 11 (x64). WebView2 installs automatically if missing. |
| Installer size | ~6.4 MB per-user NSIS setup, no admin rights required. |
| Update integrity | Every release ships with a `.sig` file verified via `minisign` against the bundled public key before launch. |
| License | Open source under the [MIT License](LICENSE). |
| Data and privacy | No ads, no accounts, and no telemetry. Downloads and settings stay locally in SQLite. |
| Directory metadata | [PAD XML v3.11](https://raw.githubusercontent.com/qendral/barqbeam-releases/main/pad.xml) · [Scoop bucket](https://github.com/qendral/scoop-bucket) |

---

## FAQ

<details>
<summary>Why does Windows SmartScreen show "Windows protected your PC"?</summary>
BarqBeam is an independent app without a paid Windows EV code-signing certificate yet. Click More info, then Run anyway on your first install. Later updates pass <code>minisign</code> verification before they run.
</details>

<details>
<summary>How do updates work?</summary>
BarqBeam checks for new releases on startup and shows a notification. Click it to open the About dialog and confirm the download. Updates fetch across 8 connections, verify their signature, and install inside the app without opening a browser.
</details>

<details>
<summary>Do I need to download the browser extension separately?</summary>
No. It ships inside BarqBeam's install folder. Open that folder or replay the setup video anytime from Settings → Extensions.
</details>

<details>
<summary>Does BarqBeam run on macOS or Linux?</summary>
Not yet. Only Windows 10 / 11 (x64) installers are published right now.
</details>

<details>
<summary>Is it free and open source?</summary>
Yes. BarqBeam is open source under the <a href="LICENSE">MIT License</a>, with no ads, no account, and no trial timer.
</details>

---

<p align="center">
  <sub>© 2026 BarqBeam · qendral · MIT License · Icons: Solar Icons by 480 Design (CC BY 4.0) · <a href="THIRD_PARTY_NOTICES.md">Third-Party Notices</a></sub>
</p>
