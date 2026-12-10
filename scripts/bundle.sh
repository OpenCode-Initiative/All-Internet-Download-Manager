#!/bin/sh
# Builds the installers (deb and AppImage on Linux, dmg on macOS).
# Requires tauri-cli: cargo install tauri-cli --version "^2"
set -eu
# Cargo 1.100 changed the build folders (build/<package>/<hash>/out) and
# tauri-build 2.6 still copies the sidecars using the old layout, landing in
# target/release/build/ and hitting the aidm-native-host folder. Go back to the
# old layout until a compatible tauri-build is released.
export __CARGO_TEMPORARY_BUILD_DIR_NEW_LAYOUT_OPT_OUT=1
cd "$(dirname "$0")/.."
triple=$(rustc -vV | sed -n 's/^host: //p')
cargo build --release -p aidm-native-host
mkdir -p app/binaries
target=${CARGO_TARGET_DIR:-$PWD/target}
cp "$target/release/aidm-native-host" "app/binaries/aidm-native-host-$triple"
sh scripts/fetch-tools.sh "$triple"
cd app
cargo tauri build --config tauri.bundle.json --config binaries/bundle-tools.json "$@"
cd ..
# The installers go to dist/, outside version control.
mkdir -p dist
find "$target/release/bundle" -maxdepth 2 -type f \( -name '*.deb' -o -name '*.AppImage' -o -name '*.dmg' \) -exec cp {} dist/ \;
ls dist
