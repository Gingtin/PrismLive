# PrismLive v6 (Rust Core + Modern Apple HIG Flutter Shell)

PrismLive v6 is a ground-up rewrite of PrismLive centered on an **11-crate Rust core workspace** paired with a thin, 120Hz **Modern Apple HIG Flutter UI shell** targeting Windows, Linux (Debian/KDE), macOS, Android, Android TV, and iOS.

## Architecture Overview

- **Rust Core Workspace (`crates/`)**:
  - `prism-core-types`: Shared multi-genre domain models (`ContentDomain`, `AspectProfile`, `ScenePreset`, `ContentFilterPolicy`, `AuthLoginSpec`, `AuthChallenge`).
  - `prism-net`: Hardened TLS client (`rustls` + `webpki-roots`), bounded short-TTL DNS cache (30s / 512 entries), `SafeDnsResolver` SSRF firewall (allowing transparent proxy Fake-IP `198.18.0.0/15` while blocking loopback/RFC1918/CGNAT/IPv4-mapped & compatible IPv6), and 3.5s fast connect timeout on streaming clients.
  - `prism-core`: 34 native platform adapters, `DomainClassifier`, share-text URL extractor, data-driven visible WebView login specs (`auth.rs`), and persistent keep-alive session handles (`NiconicoSeatHandle`, `Fc2ControlHandle`).
  - `prism-danmaku`: 30 live danmaku protocols (including NDGR chunked streaming, WS/binary/HTTP poll loops), SimHash spam deduplication, dual-lane bounded ring buffer, and 120Hz frame batching.
  - `prism-record`: Authenticated local loopback relay (`127.0.0.1`) with `TCP_NODELAY`, vectored chunk writes, HLS manifest rewriting + dynamic path-scoped Cookie `HeaderProvider` + HTTP Keep-Alive, zero-copy `StreamTee` (pre-parsed FLV direct write + `HlsSliceRecorder`), bounded FLV buffer (`8 MiB`), EWMA + circuit-breaker failover, sustained low-bitrate switching, and proactive lease renewal.
  - `prism-iptv`: Streaming M3U/M3U8 parser + XMLTV EPG Now/Next indexer.
  - `prism-plugin`: Ed25519 signature verification, SHA-256 script integrity, optional `auth_spec` validation & signing, and isolated QuickJS-NG sandbox runtime (see [docs/PLUGIN_SPEC.md](docs/PLUGIN_SPEC.md)).
  - `prism-store`: SQLite WAL database, `EncryptedSqliteVault` (`XChaCha20-Poly1305` with OS-keystore-injected 32-byte key), `SessionManager` (Netscape `cookies.txt` import & expiry tracking), and one-way legacy v5 follows JSON importer.
  - `prism-ffi`: Thin `flutter_rust_bridge` v2 boundary owning the Tokio runtime, mobile pause/resume lifecycle, keep-alive stream leases (shared `niconico` seat reuse for playback + danmaku), auth vault APIs, relay registration, and plugin probing.
  - `prism-cli` & `xtask`: Headless CLI diagnostics (`status`, `room`, `play --hold`, `popular`, `search`, `danmaku`, `auth`, `plugin verify|test`) and workspace quality gate (`cargo run -p xtask -- check`).

- **Thin Flutter UI Shell (`app/`)**:
  - `MediaKitVideoEngine` backed by the vendored `third_party/media_kit` fork, paired with `DecoderPolicyConfig` (`1 MiB / 1s` fast probe, bounded RAM-only live cache, Android `mediacodec_embed` → `gpu` software fallback, Windows RTX VSR `d3d11va`, audio-only mode) and `DecoderBudgetScheduler` (LRU hardware decoder slots).
  - Typed `PrismCoreClient` bridge contract (`app/lib/bridge/prism_core_client.dart`) aligned with `prism-ffi`.
  - Release profile tunes `prism-record` and `prism-danmaku` to `opt-level = 3` while keeping the workspace compact at `opt-level = "z"`.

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
- Private mode content is strictly opt-in (`allow_nsfw: false` by default) with thumbnail Gaussian blur and living-room `tv_safe_lock: true`.
- Authenticated playback uses user-owned sessions captured via visible Android WebView / Windows WebView2 or scoped Netscape `cookies.txt` import; secrets never enter Git or CLI arguments.
