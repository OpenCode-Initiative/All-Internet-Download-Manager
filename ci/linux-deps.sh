#!/usr/bin/env bash
# System packages needed to build the Tauri app (aidm-app) on Debian/Ubuntu.
# Same list as scripts/container/deb.Containerfile, plus what the AppImage
# bundler uses. Runs apt-get directly as root (containers) or through sudo.
set -euo pipefail
SUDO=""; [ "$(id -u)" = 0 ] || SUDO=sudo
$SUDO apt-get update
$SUDO apt-get install -y --no-install-recommends \
  build-essential pkg-config file curl unzip xz-utils \
  libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev \
  libxdo-dev libssl-dev libdbus-1-dev xdg-utils
