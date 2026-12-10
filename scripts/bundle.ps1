# Builds the NSIS installer on Windows.
# Requires tauri-cli: cargo install tauri-cli --version "^2"
$ErrorActionPreference = 'Stop'
# Cargo 1.100 or newer: tauri-build 2.6 expects the old build folder layout
# (see scripts/bundle.sh).
$env:__CARGO_TEMPORARY_BUILD_DIR_NEW_LAYOUT_OPT_OUT = '1'
Set-Location (Join-Path $PSScriptRoot '..')
$triple = (rustc -vV | Select-String '^host: (.+)$').Matches[0].Groups[1].Value
cargo build --release -p aidm-native-host
if ($LASTEXITCODE) { exit $LASTEXITCODE }
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path (Get-Location) 'target' }
New-Item -ItemType Directory -Force app/binaries | Out-Null
Copy-Item (Join-Path $target 'release/aidm-native-host.exe') "app/binaries/aidm-native-host-$triple.exe"
& (Join-Path $PSScriptRoot 'fetch-tools.ps1') $triple
Set-Location app
cargo tauri build --config tauri.bundle.json --config binaries/bundle-tools.json @args
if ($LASTEXITCODE) { exit $LASTEXITCODE }
Set-Location ..
# The installers go to dist/, outside version control.
New-Item -ItemType Directory -Force dist | Out-Null
Get-ChildItem (Join-Path $target 'release/bundle') -Recurse -File -Include *.exe, *.msi |
    Copy-Item -Destination dist -Force
Get-ChildItem dist | ForEach-Object { "dist/$($_.Name)" }
