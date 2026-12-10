# Development and packaging shortcuts. The installers go to dist/.
# Requirements: Rust, tauri-cli (cargo install tauri-cli --version "^2"), bun 1.4+
# and, for build:deb, Podman.
# The commands work with both sh and cmd.exe (make on Windows).

DEB_IMAGE := aid-deb-builder

.PHONY: help dev extension build\:ext\:chrome build\:ext\:firefox build\:win build\:deb ext-one

help:
	@echo make dev        - runs the app in development mode
	@echo make extension  - checks, tests and builds the extension into dist/extension
	@echo make build:ext:chrome  - builds only the Chrome/Chromium extension into dist/extension/chromium
	@echo make build:ext:firefox - builds only the Firefox extension into dist/extension/firefox
	@echo make build:win  - builds the NSIS installer into dist/
	@echo make build:deb  - builds the .deb into dist/ inside a Podman container

dev:
	cd app && cargo tauri dev

extension:
	cd extension && bun install --frozen-lockfile && bun run check && bun run test && bun run build
	bun -e "const fs=require('fs');fs.rmSync('dist/extension',{recursive:true,force:true});fs.cpSync('extension/dist','dist/extension',{recursive:true})"

# A single browser: checks, tests and builds into dist/extension/<target>.
build\:ext\:chrome:
	$(MAKE) ext-one TARGET=chromium

build\:ext\:firefox:
	$(MAKE) ext-one TARGET=firefox

ext-one:
	cd extension && bun install --frozen-lockfile && bun run check && bun run test && bun build.ts $(TARGET)
	bun -e "const fs=require('fs');const d='dist/extension/$(TARGET)';fs.rmSync(d,{recursive:true,force:true});fs.cpSync('extension/dist/$(TARGET)',d,{recursive:true})"

build\:win:
	pwsh -NoProfile -File scripts/bundle.ps1 --bundles nsis

# In Git Bash/MSYS, paths like /target become C:/Program Files/Git/target: turn the conversion off.
build\:deb: export MSYS_NO_PATHCONV := 1
build\:deb: export MSYS2_ARG_CONV_EXCL := *

# The target folder lives in its own volume so it does not mix with the Windows target/.
build\:deb:
	podman build -t $(DEB_IMAGE) -f scripts/container/deb.Containerfile scripts/container
	podman run --rm -v "$(CURDIR):/src" -v aid-deb-target:/target -v aid-deb-cargo:/usr/local/cargo/registry -e CARGO_TARGET_DIR=/target $(DEB_IMAGE) sh scripts/bundle.sh --bundles deb
