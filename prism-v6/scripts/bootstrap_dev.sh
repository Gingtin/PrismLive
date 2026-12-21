#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

echo "==> [1/4] Checking Rust & Flutter toolchains..."
command -v cargo >/dev/null 2>&1 || { echo "ERROR: cargo not found. Install Rust via https://rustup.rs"; exit 1; }
command -v flutter >/dev/null 2>&1 || { echo "ERROR: flutter not found. Install Flutter >= 3.27"; exit 1; }

echo "==> [2/4] Running Rust workspace gates (fmt + clippy + tests)..."
cargo run -p xtask -- check

echo "==> [3/4] Generating flutter_rust_bridge bindings (using root flutter_rust_bridge.yaml)..."
if command -v flutter_rust_bridge_codegen >/dev/null 2>&1; then
  flutter_rust_bridge_codegen generate
else
  echo "INFO: flutter_rust_bridge_codegen not found; skipping codegen."
  echo "      Install with: cargo install flutter_rust_bridge_codegen"
fi

echo "==> [4/4] Running Flutter pub get, analyze, and unit tests..."
cd app
flutter pub get
flutter analyze
flutter test

echo "ALL CHECKS PASSED. Run 'cd app && flutter run' to launch PrismLive v6."
