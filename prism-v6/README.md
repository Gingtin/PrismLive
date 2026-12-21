# PrismLive v6 (Rust Core + Modern Apple HIG Flutter Shell)

PrismLive v6 is a ground-up rewrite of PrismLive centered on an **11-crate Rust core workspace** paired with a thin, 120Hz **Modern Apple HIG Flutter UI shell** targeting Windows, Linux (Debian/KDE), macOS, Android, Android TV, and iOS.

## Architecture Overview

- **Rust Core Workspace (`crates/`)**:
  - `prism-core-types`: Shared multi-genre domain models (`ContentDomainKind`, `AspectProfile`, `ScenePreset`, `ContentFilterPolicy`).
  - `prism-net`: Hardened TLS client (`rustls` + `webpki-roots`), `SafeDnsResolver` SSRF firewall (explicitly allowing transparent proxy Fake-IP `198.18.0.0/15` while blocking loopback/RFC1918/CGNAT/IPv4-mapped & compatible IPv6).
  - `prism-core`: Multi-platform Tier-1 site adapters (Bilibili, Douyu, Huya, Douyin, Twitch, YouTube) + multi-genre domain classifier + resilient share-text URL extractor.
  - `prism-danmaku`: Binary protocol decoders (Bilibili zlib with zip-bomb/nesting limits, Douyu STT), SimHash spam deduplication, dual-lane bounded ring buffer (100% SuperChat preservation), and 120Hz frame batching.
  - `prism-record`: Authenticated local loopback HTTP relay (`127.0.0.1`), zero-copy `StreamTee` recording, FLV/Enhanced-FLV (HEVC/AV1) & HLS (fMP4/TS) remuxers, and EWMA + circuit-breaker multi-CDN failover.
  - `prism-iptv`: Streaming M3U/M3U8 parser + XMLTV EPG Now/Next indexer.
  - `prism-plugin`: Ed25519 signature verification + host-allowlisted plugin sandbox actor.
  - `prism-store`: SQLite WAL database + one-way legacy PureLive / PrismLive v5 JSON backup importer.
  - `prism-ffi`: Thin `flutter_rust_bridge` v2 boundary owning the Tokio runtime and mobile pause/resume lifecycle.
  - `prism-cli` & `xtask`: Headless CLI diagnostics and workspace quality gate (`cargo run -p xtask -- check`).

- **Thin Flutter UI Shell (`app/`)**:
  - Modern Apple HIG design system (`AppleHigTheme`, Light/Dark/System modes, `IndexedStack` navigation shell).
  - Adaptive 9:16 portrait shelf + 16:9 landscape grid, `MultiViewScreen` (up to 4 streams with exclusive audio focus), 3-layer `RepaintBoundary`-isolated `PlayerScreen`, live zero-copy recording HUD & sheet, `DanmakuCanvasOverlay`, and Android TV `FocusTraversalGroup` support.
  - `PrismVideoEngine` abstraction (`app/lib/player/prism_video_engine.dart`) ready for drop-in `media_kit` / native texture integration.

## Quick Start (Local Development)

### Windows 11 (PowerShell)
```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\bootstrap_dev.ps1
```

### Debian 13 / Linux / macOS
```bash
./scripts/bootstrap_dev.sh
```

### Android 16KB Page Size Compliance
When compiling `libprism_ffi.so` for Google Play Android builds, pass the 16KB page alignment linker flag:
```bash
RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384" cargo build -p prism-ffi --release --target aarch64-linux-android
```

## Engineering Redlines
- Production Rust crates forbid `unsafe_code`, `unwrap()`, `expect()`, `panic!()`, and `dbg!()`.
- NSFW content is strictly opt-in (`allow_nsfw: false` by default) with thumbnail Gaussian blur and living-room `tv_safe_lock: true`.
