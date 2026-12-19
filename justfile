# PureLive 4.x NextGen justfile
# Unified DX tasks across developer machines and CI pipelines

default:
    @just --list

# 1. Environment setup: apply Flutter SDK patch and resolve workspace dependencies
setup:
    python3 tools/flutter_sdk/prepare.py --apply
    flutter pub get

# 2. Workspace verification: architecture lint & full-workspace package tests
test:
    python3 tools/arch_lint/check_architecture.py
    cargo test --manifest-path rust/purelive_core_rs/Cargo.toml
    dart test packages/live_bridge
    dart test packages/live_iptv
    dart test packages/live_store
    flutter test packages/live_ui
    flutter test apps/pure_live/test/features/privacy/private_mode_test.dart
    flutter test packages/live_player/test/decoder_budget_manager_test.dart

# 3. Android build with specified target ABI (default: arm64-v8a)
build-android abi="arm64-v8a":
    cd apps/pure_live && flutter build apk --target-platform android-{{abi}} --split-per-abi

# Build ARMv8 (arm64-v8a) release APK with Rust native engine bundled
build-armv8:
    pwsh -NoProfile -File tools/release/build_armv8.ps1 -Mode Release

# Build ARMv8 (arm64-v8a) debug APK
build-armv8-debug:
    pwsh -NoProfile -File tools/release/build_armv8.ps1 -Mode Debug

# Build ARMv8 (arm64-v8a) release/debug APK on Linux/macOS
build-armv8-sh mode="release":
    bash tools/release/build_armv8.sh {{mode}}

# 4. Stream probe: inspect live stream media parameters as JSON
probe url:
    ffprobe -v quiet -print_format json -show_format -show_streams "{{url}}"

# 5. Full quality gate: architecture rules, dependency direction, fixtures, docs, owners, Rust safety, UI structure
gate:
    python3 tools/arch_lint/check_architecture.py
    python3 tools/gate/check_deps.py
    python3 tools/gate/check_fixtures.py
    python3 tools/gate/check_rust_safety.py
    python3 tools/docs/docs.py --check
    python3 tools/docs/owners.py --check
    python3 tools/gate/check_ui_structure.py
