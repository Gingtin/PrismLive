# PrismLive v6

Modern cross-platform live streaming aggregator centered on an **11-crate Rust core workspace** (`prism-v6/crates/`) paired with a **120Hz Flutter UI shell** (`prism-v6/app/`).

See [prism-v6/README.md](prism-v6/README.md) for architecture details and local setup instructions.

## Repository Layout

- `prism-v6/`: v6 Rust core workspace (`crates/`, `xtask/`) and Flutter application (`app/`).
- `third_party/media_kit` & `third_party/media_kit_video`: vendored playback dependencies used by `prism-v6/app`.
- `toolchain.env`: pinned Flutter, Android SDK, NDK, and CMake versions read by Gradle and CI.
- `.github/workflows/v6-android-arm64.yml`: GitHub Actions build for the Android `arm64-v8a` APK (`com.mystyle.purelive.v4dev`).
- `assets/version.json` & `assets/releases.json`: retained solely so existing 3.x installations checking updates from `master` remain compatible.

## License

AGPL-3.0-only — see [LICENSE](LICENSE).
