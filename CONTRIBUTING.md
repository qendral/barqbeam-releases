# Contributing to BarqBeam

Thanks for taking the time to contribute to BarqBeam. Bug reports, site compatibility fixes, documentation improvements, and pull requests are all welcome.

## Ways to Help

- **Report bugs or broken streams:** Open an [issue](https://github.com/qendral/barqbeam-releases/issues) with your Windows version, BarqBeam version, the target URL or host name, and steps to reproduce.
- **Discuss features:** Share ideas (for example, BitTorrent/magnet support or site resolvers) in [GitHub Discussions](https://github.com/qendral/barqbeam-releases/discussions/1) before writing large changes.
- **Security vulnerabilities:** Do **not** open a public issue. Follow [SECURITY.md](SECURITY.md) instead.

## Prerequisites

- **OS:** Windows 10 or Windows 11 (x64)
- **Rust:** stable toolchain (`rustup`)
- **Node.js:** `>= 20.0.0`
- **pnpm:** `>= 9.0.0` (`packageManager: pnpm@9.15.0`)
- **WebView2 Runtime** (pre-installed on Windows 11 and current Windows 10 builds)

## Local Setup

```powershell
git clone https://github.com/qendral/barqbeam-releases.git
cd barqbeam-releases
pnpm install
```

## Development Commands

### Desktop App (Tauri v2 + React + Rust)

```powershell
# Run in development mode
pnpm dev

# Build the frontend bundle
pnpm build
```

### Browser Extension (Chrome / Edge / Brave / Firefox)

```powershell
# Chrome / Edge / Brave (MV3)
pnpm ext:dev
pnpm ext:build

# Firefox
pnpm ext:dev:firefox
pnpm ext:build:firefox

# Build all browser targets
pnpm ext:build:all
```

### Rust Core & Workspace Checks

```powershell
# Run core unit tests
cargo test -p barqbeam-core

# Type-check / lint JS & TS packages
pnpm lint
```

## Pull Request Guidelines

1. Keep changes focused on a single fix or feature.
2. Do not bundle external binaries (`ffmpeg`, `yt-dlp`, Python) or commit secrets/signing keys.
3. Keep the UI lightweight and test memory impact if you touch Tauri windows, WebView2 lifecycle, or `native_popup.rs`.
4. Ensure both English and Arabic (RTL) strings stay consistent when changing UI text.
5. Make sure `cargo test -p barqbeam-core` and relevant `pnpm` builds pass before opening your PR.

## License

By contributing to BarqBeam, you agree that your contributions will be licensed under the [MIT License](LICENSE). Third-party attributions are tracked in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
