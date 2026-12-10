# Security policy

## Supported versions

Only the latest release receives security fixes.

## Reporting a vulnerability

Do not open a public issue. Use **Security > Report a vulnerability** (private advisory) in
this repository. You will get a first answer within 7 days; the fix is disclosed in a
coordinated way after it ships.

Please include the AIDM version, the operating system, the steps to reproduce and, if the
browser extension is involved, the browser and its version. Remove cookies, tokens and private
URLs from logs before sending them.

## Threat model (summary)

- Everything that comes from the network is untrusted: URLs, headers, file names, HLS and DASH
  manifests, and server responses. `206` responses and `Content-Range` are validated before a
  segment is used.
- Messages from the browser extension, through Native Messaging and the local IPC channel,
  are untrusted input and validated by the app (sizes, relative subfolders only, no `..`).
- Downloads never overwrite an existing user file.
- Credentials and custom headers are not forwarded to another origin on redirects. A forced
  protocol mode (HTTP/1.1, HTTP/2, HTTP/3) never switches version silently.
- Cookies, passwords and tokens never go to logs; error messages do not expose URLs. Saved
  passwords live in the operating system keychain.
- The app's window uses a strict Content Security Policy (`default-src 'self'`).
- `unsafe` code is forbidden in the Rust workspace.
- Dependencies are checked by `cargo audit` and `cargo deny` in CI.
- The bundled ffmpeg, yt-dlp and Deno are downloaded at build time and checked against the
  SHA-256 published by each upstream release (see `THIRD_PARTY_NOTICES.md`).
- AIDM does not bypass DRM.

## Out of scope

- Vulnerabilities in ffmpeg, yt-dlp or Deno themselves: report them upstream. Tell us if a
  bundled version needs an update.
- Problems that need an attacker who already controls the user's account or machine.
