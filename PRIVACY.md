# BarqBeam Privacy Policy

**Effective Date:** December 25, 2026  
**Publisher:** qendral (`https://github.com/qendral/barqbeam-releases`)

BarqBeam is a free, open-source (MIT) Windows download manager designed with a local-first architecture. BarqBeam has no user accounts, no developer-operated servers or cloud databases, no advertisements, and no telemetry or analytics tracking.

## 1. Data Stored Locally on Your Device

To provide persistent download management and user customization, BarqBeam stores operational data locally on your device inside your Windows user profile directory (`%APPDATA%\com.barqbeam.app\` for standard releases) and your chosen download or temporary directories:

- **Download State and History:** Download URLs, filenames, destination paths, file sizes, HTTP `ETag`/`Last-Modified` validators, segment progress offsets, timestamps, queue assignments, and transfer status/errors stored in local application state and SQLite history databases.
- **User Preferences and Settings:** Theme, interface language, folder locations, concurrent segment settings, proxy configuration, speed limits, and category rules.
- **Optional Saved Site Credentials:** Only if you explicitly choose to save credentials for HTTP/authentication prompts or site settings, usernames and passwords are stored locally on your device for reuse on matching domains.
- **Local Browser Extension Pairing Token:** A randomly generated local secret (`X-BarqBeam-Token`) stored on your device so only the companion BarqBeam browser extension can authenticate to the local loopback listener (`127.0.0.1`) or Native Messaging host.
- **Diagnostic Logs:** If enabled or during runtime error handling, local rotating log files (which record transfer diagnostics without transmitting them off your device).

All of the data above remains strictly on your device unless transmitted as part of a user-initiated network request described below.

## 2. Network Requests and Authenticated Download Context

When you add or start a download, BarqBeam connects **directly from your computer** to the remote host or media server required to fulfill your request (or through a proxy server that you explicitly configure):

- **Direct & Media Downloads (HTTP/HTTPS, HLS, DASH, Supported Hosters):** Sends standard HTTP/HTTPS requests directly to the target URL you entered or captured.
- **Authenticated Context (Cookies, Headers, Referrer, Credentials):** When a download is initiated from the companion browser extension or with site credentials, BarqBeam forwards the relevant `Cookie`, `Referer`, `User-Agent`, or authorization headers **only to the target origin needed to download your requested file**. BarqBeam never sends your cookies, browsing history, or credentials to qendral or any third-party analytics service.
- **BitTorrent Downloads (User-Initiated Only):** When you explicitly start a `.torrent` file or `magnet:` download, BarqBeam connects to the peers and trackers defined by that torrent using standard peer-to-peer BitTorrent protocols.
- **Optional Update Check:** When checking for application updates (automatically if enabled, or manually via About/Settings), BarqBeam queries the public GitHub Releases API (`https://api.github.com/repos/qendral/barqbeam-releases/releases`) directly to compare version numbers and fetch release installer metadata.

## 3. Companion Browser Extension (Chrome, Edge, Brave, Firefox)

When installed and enabled by you, the companion MV3 extension reads download links or captured media stream URLs (plus destination referrer/headers required to authorize the download) strictly to hand them to your local BarqBeam desktop app via Native Messaging or local loopback (`127.0.0.1`) authenticated with your local pairing token. The extension does not collect browsing history or transmit telemetry externally.

## 4. Data Retention, Control, and Deletion

You have complete control over all data stored by BarqBeam on your device:

- Clear individual downloads or download history directly inside the application.
- Remove saved site credentials inside **Settings -> Saved Logins**.
- Delete the `%APPDATA%\com.barqbeam.app\` directory (or uninstall BarqBeam) to remove all local databases, settings, tokens, and logs.

## 5. Contact

If you have questions about this privacy policy or how BarqBeam handles local or network data, please open an issue on the project repository:  
`https://github.com/qendral/barqbeam-releases/issues`
