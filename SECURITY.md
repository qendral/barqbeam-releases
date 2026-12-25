# Security Policy

## Supported Versions

| Version | Supported |
| :--- | :--- |
| 1.2.x | Yes |
| < 1.2.0 | No (please update to the latest release) |

## Reporting a Vulnerability

If you discover a security vulnerability in **BarqBeam** or its browser extension, please **do not** open a public issue with exploit details.

Instead, report it privately via [GitHub Private Vulnerability Reporting](https://github.com/qendral/barqbeam-releases/security/advisories/new) (or open a brief issue asking for a private contact without posting exploit details).

## Integrity & Update Verification

- Official Windows installers are published exclusively under [GitHub Releases](https://github.com/qendral/barqbeam-releases/releases).
- Each release ships with a `SHA-256` checksum listed in the release notes and a `minisign` signature (`.sig`) verified automatically by the in-app updater before launching.
- GitHub Actions CI builds verify the desktop app and Rust core on every push to `main`.
