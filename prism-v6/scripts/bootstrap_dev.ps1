$ErrorActionPreference = "Stop"

$RootDir = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $RootDir

Write-Host "==> [1/4] Checking Rust & Flutter toolchains..." -ForegroundColor Cyan
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "cargo not found. Install Rust via https://rustup.rs"
}
if (-not (Get-Command flutter -ErrorAction SilentlyContinue)) {
    throw "flutter not found. Install Flutter >= 3.27"
}

Write-Host "==> [2/4] Running Rust workspace gates (fmt + clippy + tests)..." -ForegroundColor Cyan
cargo run -p xtask -- check

Write-Host "==> [3/4] Generating flutter_rust_bridge bindings (using root flutter_rust_bridge.yaml)..." -ForegroundColor Cyan
if (Get-Command flutter_rust_bridge_codegen -ErrorAction SilentlyContinue) {
    flutter_rust_bridge_codegen generate
} else {
    Write-Host "INFO: flutter_rust_bridge_codegen not found; install with: cargo install flutter_rust_bridge_codegen" -ForegroundColor Yellow
}

Write-Host "==> [4/4] Running Flutter pub get, analyze, and unit tests..." -ForegroundColor Cyan
Push-Location app
flutter pub get
flutter analyze
flutter test
Pop-Location

Write-Host "ALL CHECKS PASSED. Run 'cd app; flutter run -d windows' to launch PrismLive v6." -ForegroundColor Green
