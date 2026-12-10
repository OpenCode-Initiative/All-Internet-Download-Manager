# All Internet Download Manager (AIDM)

[Português (Brasil)](README.pt-BR.md)

A free, open source download manager written in Rust, for Windows, Linux and macOS. It speeds
up downloads with multiple connections and dynamic segmentation, resumes after failures without
corrupting files, and connects to Chrome, Edge, Brave and Firefox through its own browser
extension.

> **Project status: early, pre-release.** No release has been published yet. See
> [What has been tested](#what-has-been-tested) before relying on it.

## Features

- **Fast, safe downloads:** up to 32 connections per file with dynamic segmentation; HTTP/1.1,
  HTTP/2 and HTTP/3 (automatic or forced); reliable resume (`206` and `Content-Range` are
  validated before a segment is used); optional SHA-256 check; never overwrites an existing
  file.
- **Queues and scheduling:** queues with schedules, speed limits (global, per queue, per
  download), data quotas, per-server rules, categories by file type, history and groups of
  downloads made together.
- **Desktop app (`aidm`, Tauri 2):** list or grid view with previews, details panel with
  per-segment progress, tray menu with the 10 most recent downloads, notifications, clipboard
  link detection, start with the system, and export/import of settings (without passwords).
- **Browser extension (Manifest V3):** captures browser downloads, detects media on the page,
  adds a "Download this video" button over players, "Download all" for the links of a tab and an
  image gallery ("Images on this page") with size and type filters.
- **Streaming media:** HLS and DASH without DRM, with subtitles, live recording and resume.
  AES-128 HLS (where the key is delivered by the stream itself) is supported.
- **Videos from web pages:** YouTube and other sites through [yt-dlp](https://github.com/yt-dlp/yt-dlp),
  with quality selection, Video or Audio mode, playlists and the final format (MP4, MKV, M4A,
  MP3, Opus). Spotify links are matched to YouTube videos using only public metadata; Spotify
  audio is never downloaded.
- **Proxy and certificates:** system proxy, direct connection or manual HTTP, HTTPS and SOCKS5
  proxy, extra root certificates and a configurable User-Agent.
- **Command line (`aidm-cli`):** the download engine without the GUI.
- **Privacy:** no telemetry and no account. Passwords are stored in the operating system
  keychain; cookies, passwords and tokens never go to logs.
- **Languages:** the app and the extension are in English and Brazilian Portuguese. The app
  follows the system language or the one chosen in Settings, General; the extension follows the
  browser language.

AIDM does not bypass DRM. Protected content (Netflix, Spotify audio, Deezer, Apple Music, Tidal
and similar) is refused.

## What has been tested

Honest status as of December 2026:

| Area | Status |
|---|---|
| Windows | NSIS installer built, installed, used (add, pause, resume, remove, tray, second instance) and uninstalled. |
| Linux | `.deb` built on Debian 12, installed and opened on Ubuntu; Rust tests pass except a few flaky media integration tests. Full end-to-end use and the AppImage are not tested. |
| macOS | Never built or tested. The release `.dmg` comes from CI and is unsigned. |
| Browser extension | Unit tests pass and it was loaded in Edge. Chrome, Firefox and the full browser-to-file flow are not fully tested. |
| Media merging | Tested with a fake ffmpeg; the real ffmpeg path is not covered by CI. |
| yt-dlp pages | Tested by hand on Windows (single video, playlists, Spotify links). |

## Install

Download the files from the [Releases](https://github.com/OpenCode-Initiative/All-Internet-Download-Manager/releases)
page and check them against `SHA256SUMS.txt`. The installers are not code-signed yet.

### Windows

Run `AIDM-<version>-windows-x86_64-setup.exe`. It installs for the current user (no
administrator rights needed) and registers the browser bridge for that user; uninstalling
removes it. SmartScreen may warn because the installer is unsigned: choose "More info" and
"Run anyway".

### Linux

**Debian, Ubuntu and derivatives (`.deb`):**

```sh
sudo apt install ./AIDM-<version>-linux-amd64.deb
```

The package registers the browser bridge for all users (Chrome, Edge, Brave, Chromium and
Firefox installed from `.deb` packages). Browsers installed as Snap or Flatpak, like the default
Firefox on Ubuntu, do not read the system folders: in them, run `aidm-native-host install` once
per user. The package installs `ffmpeg`, `yt-dlp` and `deno` in `/usr/bin` and conflicts with
distribution packages that use the same names.

**AppImage:** make it executable (`chmod +x AIDM-<version>-linux-x86_64.AppImage`) and run it.
Not tested yet.

### macOS

Open `AIDM-<version>-macos-arm64.dmg` (Apple Silicon) or `...-macos-x86_64.dmg` (Intel) and drag
the app to Applications. The app is unsigned: the first time, right-click it and choose "Open".
ffmpeg is not bundled on macOS; install it with `brew install ffmpeg`. To connect the browser,
run `aidm-native-host install` (it is inside the app bundle, next to the `aidm` executable).
Not tested yet.

### Browser extension

The extension is not in the browser stores yet. Download `AIDM-<version>-extension-chromium.zip`
or `AIDM-<version>-extension-firefox.zip` from the release and unzip it.

- **Chrome, Edge, Brave and other Chromium browsers (123 or newer):** open
  `chrome://extensions` (or `edge://extensions`), enable "Developer mode", click "Load
  unpacked" and select the unzipped folder. Keep the folder: the browser loads it from there.
- **Firefox (140 or newer):** open `about:debugging#/runtime/this-firefox`, click "Load
  Temporary Add-on" and select `manifest.json` inside the unzipped folder. Firefox removes
  temporary add-ons when it closes, until the extension is published and signed.

The extension talks to the app through Native Messaging (host `com.aidm.host`). The installers
register it; you can check the registration with `aidm-native-host status` (add `--system` on
Linux for the `.deb` registration).

## Usage

- **App:** `aidm` opens the main window; `aidm --hidden` starts in the tray. A second launch
  just shows the first window. Closing or minimizing hides the app in the tray (configurable in
  Settings, General).
- **Add:** paste one or more links in "Add". A relative folder (like `Movies/2026`) goes inside
  the default folder or the category folder; `..` is refused.
- **Groups:** downloads made together (image gallery, "Download all", a playlist or several
  links) appear as a collapsed group with a combined progress bar and "Retry failed".
- **Videos:** "Download this video" over the player (or "See qualities" in the popup) opens a
  panel right in the browser with Video or Audio, quality, final format and an optional
  subfolder, and sends the choice to the app without opening its window. In the extension
  options, "Download directly" skips the panel and sends the best quality with the app's
  default final format. "Open in the app" stays as a secondary link to the "Add" dialog.

- **Temporary files:** while downloading, partial data stays in a hidden `.aidm-<code>` folder
  and the file only shows up in the destination when complete. Settings, General, chooses where
  that folder lives: next to the destination (default) or in a fixed folder. A fixed folder on
  another disk means a copy at the end ("Moving…"); downloads already started keep their folder.

A screen-by-screen reference is in the Portuguese README:
[Referência detalhada](README.pt-BR.md#referência-detalhada).

### Command line

```sh
aidm-cli https://example.com/file.zip
aidm-cli https://example.com/file.zip -d downloads -o name.zip -c 8 -l 2M
aidm-cli https://example.com/file.zip --protocol http3
```

| Option | Effect |
|---|---|
| `-d`, `--dir` | Destination folder |
| `-o`, `--name` | File name |
| `-c`, `--connections` | Connections, 1 to 32 (default 8) |
| `-p`, `--protocol` | `auto`, `http1`, `http2` or `http3` |
| `-l`, `--limit` | Speed limit per second, like `500K` or `2M` |
| `--proxy` | HTTP, HTTPS or SOCKS5 proxy |
| `-H`, `--header` | Extra header, can be repeated |
| `-u`, `--user` | User name. The password comes from `AIDM_PASSWORD` or is asked in the terminal |
| `--sha256` | Check the file at the end |
| `--ca-cert` | Extra root certificates, in PEM |
| `--retries` | Attempts in a row without progress (default 5) |
| `--restart` | Ignore saved progress |
| `--temp-dir` | Folder for partial data until the end (default: next to the destination) |

To resume, run the same command in the same folder (and with the same `--temp-dir`, if used).
This works if the server accepts `Range` and the file did not change. The `.aidmpart` and
`.aidmpart.json` files hold the progress: do not delete them. With `--temp-dir` they live in a
hidden `.aidm-<code>` folder inside it, and the destination only gets the finished file. The CLI does not handle queues, HLS or DASH yet.

## Build from source

Requirements:

- Rust stable (1.89 or newer).
- On Linux, the Tauri system libraries. On Debian or Ubuntu:
  `sudo apt install build-essential pkg-config libssl-dev libdbus-1-dev libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev`
  (or `bash ci/linux-deps.sh`).
- For the extension: [bun](https://bun.sh) 1.4 or newer (the project does not use Node.js or npm).
- For installers: `cargo install tauri-cli --version "^2" --locked`.

```sh
cargo build --release          # aidm, aidm-cli and aidm-native-host in target/release
make dev                       # runs the app in development mode
make extension                 # checks, tests and builds the extension into dist/extension
```

If you set `RUSTFLAGS`, include `--cfg reqwest_unstable` in it (needed for HTTP/3;
`.cargo/config.toml` sets it otherwise).

Installers (output in `dist/`):

- Windows: `pwsh scripts/bundle.ps1 --bundles nsis` (or `make build:win`).
- Linux: `sh scripts/bundle.sh --bundles deb,appimage`, or `make build:deb` to build the `.deb`
  inside a Debian 12 container with Podman.
- macOS: `sh scripts/bundle.sh --bundles dmg`.

The scripts build `aidm-native-host` and download yt-dlp, ffmpeg (LGPL build) and Deno with
`scripts/fetch-tools.*`, checking each file against its published SHA-256.

## Project layout

| Folder | Content |
|---|---|
| `crates/core` | Download engine: segmentation, resume, HTTP/1.1, HTTP/2 and HTTP/3 |
| `crates/cli` | `aidm-cli` |
| `crates/storage` | SQLite, queues, scheduler, quotas, rules, history and the password vault |
| `crates/media` | HLS, DASH, ffmpeg, yt-dlp and Spotify matching |
| `crates/ipc` | Local channel between the browser bridge and the app |
| `crates/native-host` | `aidm-native-host`, the Native Messaging bridge and its registration |
| `app/` | The Tauri 2 desktop app (`aidm`), UI in plain JavaScript |
| `extension/` | The MV3 browser extension in TypeScript, for Chromium and Firefox |

More: [ARCHITECTURE.md](ARCHITECTURE.md) (how the pieces fit together and the technical
decisions), [AGENTS.md](AGENTS.md) (rules for contributors and AI agents) and
[GOVERNANCE.md](GOVERNANCE.md).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Pull requests go to `main` with
[Conventional Commits](https://www.conventionalcommits.org); CI runs on every pull request and
each merge publishes a release automatically. Security issues: see [SECURITY.md](SECURITY.md).

## Trademarks

YouTube, Spotify and other names of sites and services mentioned here are trademarks of their
owners. AIDM is an independent project, not affiliated with or endorsed by any of them.

## License

AIDM is licensed under the [Apache License 2.0](LICENSE). The installers also include ffmpeg
(LGPL), yt-dlp (Unlicense) and Deno (MIT), which keep their own licenses: see
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
