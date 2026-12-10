# Architecture

How AIDM is put together and the technical decisions behind it. For rules on how to work in
this repository, see [AGENTS.md](AGENTS.md) and [CONTRIBUTING.md](CONTRIBUTING.md).

## Components

```text
crates/
  core/         download engine: segmentation, resume, HTTP/1.1, HTTP/2, HTTP/3
  storage/      SQLite, queues, scheduler, quotas, rules, history, password vault
  cli/          aidm-cli
  ipc/          local channel between the browser bridge and the app
  native-host/  aidm-native-host, the Native Messaging bridge and its registration
  media/        HLS, DASH, ffmpeg, yt-dlp and Spotify track matching
app/            Tauri 2 desktop app (aidm), installers
extension/      MV3 browser extension in TypeScript (Chromium and Firefox)
```

| Area | Choice |
|---|---|
| Async and HTTP | `tokio`, `reqwest`, `rustls` |
| Persistence | `rusqlite` |
| CLI | `clap` |
| Errors and logs | `thiserror`, `tracing` |
| User interface | Tauri 2, UI in plain JavaScript (no npm, no build step) |
| Media | `m3u8-rs`, `dash-mpd-core`, external `ffmpeg` and `yt-dlp` |
| Extension | TypeScript built with bun |

Browser flow: extension, Native Messaging (`com.aidm.host`), `aidm-native-host`, `aidm-ipc`,
`aidm`. The host starts `aidm --hidden` when it is installed next to it. A `Ping` never opens
the app.

## Decisions

1. **One partial file per download** (`.aidmpart`), written by offset and renamed at the end,
   so there is no assembly step. Media segments are separate files joined by `ffmpeg`.
2. **SQLite** for downloads, queues and settings: transactions and portability.
3. **No kernel driver:** browser integration goes through a WebExtension and Native Messaging.
4. **HTTP/1.1, HTTP/2 and HTTP/3 are all supported.** The engine does not depend on a specific
   version (see the protocol strategy below).
5. **Progress is recorded only after the data is on disk,** so a resume never goes past what
   was written.
6. **Secrets live in the system keychain,** and cookies never reach the logs.
7. **Cross-platform from the start:** Windows, Linux and macOS. OS-specific code (offset
   writes, folders, keychain, tray, host registration) is isolated with `cfg`.
8. **Staging folder:** while downloading, partial data lives in a hidden per-download folder
   `.aidm-<16 hex>` (next to the destination or in a fixed temporary folder chosen in the
   settings). The file only appears at the destination when it is complete; moving across
   volumes copies, syncs and checks free space, and never overwrites.

## Protocol strategy

Compatibility matters as much as speed: some servers refuse or throttle one version and work
well with another.

| Version | Transport | Advantage | Caveat |
|---|---|---|---|
| HTTP/1.1 | One TCP connection per concurrent segment | Independent connections, good against per-connection limits | More handshakes and sockets |
| HTTP/2 | Many streams on one TCP connection | Fewer handshakes, good for many small files and HLS/DASH | Packet loss affects all streams; per-connection limits are shared |
| HTTP/3 | Many streams on one QUIC (UDP) connection | Loss on one stream does not block the others | UDP may be blocked; proxy support is limited |

Modes: `auto` (default), `http1`, `http2` and `http3`, set globally, per server in the queues,
and per download in the CLI. A forced mode never switches version silently: if it fails, it
shows the error.

In `auto`:

1. Segmented downloads prefer HTTP/1.1 and fall back to HTTP/2 on protocol incompatibility.
2. Single connections, small files and media segments negotiate HTTP/2 or HTTP/1.1 by ALPN.
3. HTTP/3 is used when announced by `Alt-Svc` for the same origin on port 443. If QUIC fails,
   the download goes back to TCP without losing progress.

`reqwest` covers the three versions and is isolated in `crates/core/src/transport.rs`. Its
HTTP/3 support is still unstable and requires `--cfg reqwest_unstable`, set in
`.cargo/config.toml`.

## Engine safeguards

- `Range` support is probed with a real `GET` (`bytes=0-0`) and requires `206` with a correct
  `Content-Range`. `HEAD` is not trusted.
- A `200` instead of `206` means a single connection from the start.
- Resume uses `If-Range` with a strong ETag, or ETag plus `Last-Modified`. Without validators
  the download restarts, because the server cannot prove the file did not change.
- `Accept-Encoding: identity`, so offsets match the file.
- Temporary failures such as `429` and `503` are retried with backoff, honoring `Retry-After`.
- Expiring links can be replaced by a new URL without losing progress.
- File names from servers are sanitized (paths, Windows reserved names, duplicates).
- Credentials and custom headers are never forwarded to another origin on redirects.
- Segments go straight to the address the probe was redirected to, with the same headers the
  redirect would carry. Repeating the redirect for every connection hits the original URL once
  per segment, which some servers refuse. If that address is refused (`401`, `403`, `404` or
  `410`, such as an expired token), the segment asks the original URL again and every segment
  continues with the new address.
- URLs, headers, file names and extension messages are untrusted input; errors do not expose
  URLs.
- The IPC answers `Ok` only after the download is saved, because the browser then discards
  its own copy.

## Media

- HLS and DASH are planned from the manifest, downloaded segment by segment into a work folder
  (`<staging>/aidm-media-<id>`) and muxed with `ffmpeg`.
- Video pages (YouTube and others) go through an external `yt-dlp` (`yt-dlp -J` to inspect,
  then a download job). The format selector is validated and the URL always goes after `--`.
  When yt-dlp is stopped by a bot challenge and suggests `--extractor-args "<name>:impersonate"`,
  the inspection or download runs once more with it (only an extractor name is taken from the
  message). Impersonation needs yt-dlp's optional `curl_cffi`; without it the retry fails too
  and its error is shown.
- Spotify links use only Spotify metadata and look for the tracks on YouTube; Spotify audio is
  never downloaded.
- DRM is never bypassed: protected content is refused.
