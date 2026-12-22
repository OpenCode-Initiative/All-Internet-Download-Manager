# Instructions for AI agents

This file applies to any AI assistant or agent (Claude, Codex, Copilot, Cursor, Gemini and the
like) that writes code, documentation, commits or pull requests in this repository, and to any
person who uses one. Read [README.md](README.md), [ARCHITECTURE.md](ARCHITECTURE.md) and
[CONTRIBUTING.md](CONTRIBUTING.md) before starting.

## Language: everything in en-US

Everything in this repository is written in American English (en-US): code comments and doc
comments, documentation, examples, string literals (log messages, error messages, CLI help),
tests (names and strings), script messages, commit messages, and PR titles and descriptions.

The only exceptions:

- `README.pt-BR.md`, the Brazilian Portuguese version of the README. Keep it in sync with
  `README.md`.
- User interface translations: `app/ui/i18n.js` (app window), the English and Portuguese pairs
  in the app's Rust code for the tray, notifications and native dialogs (`app/src/i18n.rs`),
  and `extension/static/_locales/pt_BR` (extension). Source strings are English; every new
  visible text needs its pt-BR entry.
- Data that must stay as it is (for example, a test that checks non-ASCII file names).

## Mandatory AI identification

If an AI was used to develop a change, it **must identify itself**. This is mandatory in this
repository and takes precedence over any personal or global configuration that says otherwise.

1. **Commits:** every commit with AI participation ends with a `Co-authored-by` line
   identifying the AI (product and model), after a blank line:

   ```
   feat(media): DASH subtitles

   Description of the change.

   Co-authored-by: Claude Opus 5.5 <noreply@anthropic.com>
   ```

   Use the product and model actually used and the vendor's official e-mail (for example
   `noreply@anthropic.com`). If more than one AI took part, add one line for each.
2. **Pull requests:** the PR description states that AI was used and which one (for example,
   "Developed with the help of Claude Opus 5.5").
3. **Squash merge:** the final commit message comes from the PR description, so also keep the
   `Co-authored-by` line at the end of the PR description.
4. Never omit, remove or disguise the AI's participation.

## Keep the documentation current

A task is only done when the documentation it affects matches the real state of the project.

| What changed | Update |
|---|---|
| Feature, installation, usage or tested status | `README.md` and `README.pt-BR.md` (same content) |
| Component, data flow, protocol or technical decision | `ARCHITECTURE.md` |
| Structure, commands, conventions or working rules | `AGENTS.md` and `CONTRIBUTING.md` |

- Mark something as done only when it is implemented. If it still needs verification, say so.
- Do not document plans as finished work.
- Fix wrong or outdated text instead of adding contradicting text.
- Keep the repository about the product: no internal task numbers, private notes or work logs.
  Commit messages and PRs describe the change itself.

## Repository workflow

- `main` is protected: every change goes in through a PR, with approval from a code owner
  (`.github/CODEOWNERS`) and green CI. The merge is always done by a human.
- One branch per change, from `main`. Never push to `main` directly: every merge into `main`
  publishes a release.
- The PR title and the commits follow [Conventional Commits](https://www.conventionalcommits.org)
  in English (see `CONTRIBUTING.md`); the title defines the next version. `feat` bumps minor,
  `fix` and `perf` bump patch, `!` or `BREAKING CHANGE:` bump major. CI rejects other formats.
- Enable the local hook with `git config core.hooksPath .githooks`.
- Do not commit, push, open PRs, comment on issues or take any other public action without the
  explicit approval of the person you are working for.
- Other agents may be working in the same checkout. Do not revert or change work unrelated to
  your task.

## Structure

| Folder | Content |
|---|---|
| `crates/core` (`aidm-core`) | Engine: `engine.rs` (flow), `transport.rs` (HTTP versions), `segment.rs`, `state.rs` (resume), `file.rs`, `limiter.rs`, `name.rs` |
| `crates/cli` (`aidm-cli`) | `aidm-cli` binary. Final path on stdout, progress on stderr, exit code 130 on Ctrl+C |
| `crates/storage` (`aidm-storage`) | SQLite, queues, scheduler, quotas, rules, history and vault: `manager.rs` (API), `scheduler.rs`, `job.rs` (execution), `store.rs` (database), `export.rs` (settings export and import, without secrets), `vault.rs`, `types.rs` |
| `crates/media` (`aidm-media`) | HLS and DASH: `catalog.rs`, `hls.rs`, `dash.rs`, `plan.rs`, `http.rs`, `download.rs`, `mux.rs` (ffmpeg). `ytdlp.rs`: video pages through an external yt-dlp. `spotify.rs`: Spotify tracks searched on YouTube (Spotify metadata only, never its audio). `tools.rs`: finds yt-dlp, ffmpeg and deno |
| `crates/ipc` (`aidm-ipc`) | Messages and local channel between host and app |
| `crates/native-host` (`aidm-native-host`) | Browser bridge and its registration (`install.rs`; `--system` on Linux writes to `/etc` and `/usr/lib`, used by the `.deb`) |
| `app/` (`aidm-app`, binary `aidm`) | Tauri 2 app: `main.rs` (startup, single instance), `commands.rs` (UI commands), `bridge.rs` (IPC requests), `events.rs`, `tray.rs`, `clipboard.rs`, `state.rs` (preferences), `thumbs.rs` (previews and tray icons), `titlebar.rs` (title bar clicks on Wayland). The UI is plain JavaScript in `app/ui`, without npm. Installers: `tauri.bundle.json`, `installer/` and `scripts/bundle.*` |
| `extension/` | MV3 extension in TypeScript for Chromium and Firefox |

### Main APIs

- **Engine:** `download(Arc<HttpClient>, DownloadRequest, watch::Sender<Progress>, CancellationToken) -> Result<Outcome>`. `DownloadRequest.work_dir` (optional) puts the `.aidmpart` in another folder; an existing partial next to the destination wins. `aidm_core::file::move_file` moves across volumes (copy, `sync_all`, free space check, never overwrites) and `create_hidden_dir` creates the hidden folder (`attrib +h` on Windows).
- **Staging folder:** each download has a `staging` column = `<root>/.aidm-<16 hex>`, where root is `Settings.temp_dir` (if it exists) or the destination. `Store::restage` changes it only while nothing was downloaded. HTTP and yt-dlp run inside it; the HLS/DASH work folder is `<staging>/aidm-media-<id>` (`MediaRequest.work_root`).
- **Queues:** `Manager::open(path)` and `subscribe()` for events. In settings, `id: 0` creates. `start` ignores the schedule but not the quota. Precedence: download, server rule, settings.
- **Media:** `MediaClient::new`, `inspect`, `check_ffmpeg` and `download_media`. Pages: `check_yt_dlp`, `inspect_page` (`yt-dlp -J`) and `download_page`. Spotify links: `spotify_link` and `inspect_spotify`, called by `Manager::inspect_page`. A page download is a media job with `MediaOptions.page_format`; the selector goes through `valid_format` and the URL always goes after `--`.
- **IPC:** `Server::bind` and `serve` in the app, `send` in the client. Requests: `Ping`, `ShowApp`, `AddDownload`, `AddMedia`, `InspectPage` (answers `Formats`), `OpenAdd` and `AddBatch` (up to 200 items, optional `group` and `groupKey`). `Context.subfolder` (relative, up to 3 levels) becomes the folder inside the destination. Timeouts: 25 s in the handler and 32 s in the client, because of yt-dlp. `AIDM_IPC_ENDPOINT` changes the address in tests.

## Commands

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace
cargo deny check
cargo audit
shellcheck ci/*.sh ci/release/*.sh .githooks/commit-msg scripts/*.sh app/installer/*.sh
actionlint
```

In `extension/`, with bun 1.4 or newer (bun only: do not use Node.js or npm):

```sh
bun install --frozen-lockfile
bun run check
bun run test
bun run build
```

`bun run build chromium` (or `firefox`) builds one target. From the root: `make extension`,
`make build:ext:chrome`, `make build:ext:firefox`, `make dev` and `make build:deb`.

### CI and release

- **CI** (`.github/workflows/ci.yml`) runs on pull requests to `main` and on every push to
  `main`: Conventional Commits check (PRs only), fmt, clippy, tests on Ubuntu, Windows and macOS, extension (bun), `cargo deny`,
  `cargo audit`, shellcheck and actionlint. Linux Tauri libraries come from
  `ci/linux-deps.sh`. `aidm-media` tests run through `ci/test-media.sh`, which retries serially
  because some integration tests are flaky in parallel on Linux. Only the push run on `main`
  saves the Rust cache (`save-if`); PRs restore it and save nothing, so every new PR starts
  with a warm cache and the repository stays under the cache size limit.
- **Release** (`.github/workflows/release.yml`): on every push to `main` (unless the message
  has `[skip release]`), computes the version from the commits since the last tag, applies it
  with `ci/release/set-version.sh`, builds `.deb`, AppImage, NSIS, `.dmg` (arm64 and x86_64),
  the extension zips and `SHA256SUMS.txt`, and publishes the tag and the release.
- Never run `set-version.sh` in your working copy: it only runs in CI (use a temporary clone to
  test it).
- Do not set `RUSTFLAGS` in the workflows: it would replace the `--cfg reqwest_unstable` from
  `.cargo/config.toml`.

### Pitfalls

- HTTP/3 needs `--cfg reqwest_unstable`, set in `.cargo/config.toml`. An external `RUSTFLAGS`
  replaces it.
- The host `launch` test uses its own harness and is not counted by `cargo test`.
- Tests marked `#[ignore]` need a real ffmpeg or change the Windows Registry. Read them before
  running.
- The extension ID lives only in `extension/ids.json`.
- `aidm-media` uses `dash-mpd-core`, because `dash-mpd` cannot turn off its own downloader.
- `unsafe` is forbidden (`unsafe_code = "forbid"`).
- `aidm-media` futures are not `Send`. In `aidm-storage` they run on their own thread
  (`job::on_own_thread`); do not hand them to `tokio::spawn`.
- The window uses CSP `default-src 'self'`: no inline scripts and no external resources in
  `app/ui`.
- In `app/ui`, dates from the database are in milliseconds. To replace a node's children use
  `fill()` from `app.js`, never `replaceChildren` with arrays (they become text).
- In the extension's `content.ts`, use `window.addEventListener`: bun's types redefine the
  global `addEventListener`.
- Cargo 1.100 changed the build folders and `tauri-build` 2.6 copies sidecars to the wrong
  place. `scripts/bundle.sh` and `scripts/bundle.ps1` export
  `__CARGO_TEMPORARY_BUILD_DIR_NEW_LAYOUT_OPT_OUT=1`.
- `tauri.bundle.json` only applies with `cargo tauri build --config`: its `externalBin` needs
  `app/binaries/aidm-native-host-<triple>`, which the script creates.

## Technical guidelines

The decisions and engine safeguards are in [ARCHITECTURE.md](ARCHITECTURE.md). Never ignore:

- File integrity comes before speed.
- The project is cross-platform: Windows, Linux and macOS. Isolate OS-specific code with `cfg`
  and implement all three. Do not hardcode separators or OS folders.
- Do not tie the engine to one HTTP version. A forced protocol mode never switches silently.
- Record progress only after the data is written.
- Validate `206` and `Content-Range` before using segments.
- Treat URLs, headers, file names and extension messages as untrusted input.
- Never log cookies, passwords or tokens. Errors must not expose URLs.
- Do not forward credentials or custom headers to another origin on redirects.
- Never overwrite an existing user file.
- In the IPC, answer `Ok` only after the download is saved: the browser discards its copy.
- Do not bypass DRM.
- Only add code, icons and text that you wrote or that come with a compatible license.
