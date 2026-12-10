# Third-party notices

All Internet Download Manager (AIDM) is licensed under the [Apache License 2.0](LICENSE).
The installers also ship separate programs, written by other people, that AIDM runs as
external processes. They are not linked into AIDM and keep their own licenses, listed below.

`scripts/fetch-tools.sh` (Linux and macOS) and `scripts/fetch-tools.ps1` (Windows) download
them from the upstream releases at build time and check each file against the SHA-256 that
the same release publishes.

## FFmpeg

- **What:** the `ffmpeg` program, used to join and convert audio and video, and to make
  thumbnails.
- **Shipped in:** the Windows installer and the Linux `.deb` and AppImage. The macOS build does
  not include it; AIDM looks for an `ffmpeg` already installed (for example with Homebrew).
- **Build:** the LGPL variant of the [BtbN FFmpeg builds](https://github.com/BtbN/FFmpeg-Builds)
  (`ffmpeg-master-latest-linux64-lgpl.tar.xz` and `ffmpeg-master-latest-win64-lgpl.zip`). It is
  built without the GPL-only and non-free components.
- **License:** [GNU Lesser General Public License, version 2.1 or later](https://www.gnu.org/licenses/old-licenses/lgpl-2.1.html).
  Some libraries inside the build have their own compatible licenses; the full list is in the
  `LICENSE.txt` file of the build archive.
- **Source code:** FFmpeg at <https://github.com/FFmpeg/FFmpeg> (the commit is in the build's
  version string, `ffmpeg -version`), and the build scripts at
  <https://github.com/BtbN/FFmpeg-Builds>. You may replace the bundled `ffmpeg` with any other
  build: AIDM only calls it as a separate program.
- FFmpeg is a trademark of Fabrice Bellard, originator of the FFmpeg project.

## yt-dlp

- **What:** the `yt-dlp` program, used to list and download videos from web pages.
- **Shipped in:** all installers.
- **Build:** the official release binaries from <https://github.com/yt-dlp/yt-dlp/releases>
  (`yt-dlp_linux`, `yt-dlp_macos`, `yt-dlp_win.zip`).
- **License:** [The Unlicense](https://github.com/yt-dlp/yt-dlp/blob/master/LICENSE) (public
  domain). The release binaries are packaged with PyInstaller and include Python and other
  libraries under their own licenses, listed by the yt-dlp project in
  [THIRD_PARTY_LICENSES.txt](https://github.com/yt-dlp/yt-dlp/blob/master/THIRD_PARTY_LICENSES.txt).
- **Source code:** <https://github.com/yt-dlp/yt-dlp>.

## Deno

- **What:** the `deno` JavaScript runtime, which yt-dlp uses for some sites (YouTube).
- **Shipped in:** all installers.
- **Build:** the official release binaries from <https://github.com/denoland/deno/releases>.
- **License:** [MIT](https://github.com/denoland/deno/blob/main/LICENSE.md). The binary embeds
  V8 and other components under their own permissive licenses.
- **Source code:** <https://github.com/denoland/deno>.

## Rust and JavaScript dependencies

AIDM is built with open source Rust crates and, in the browser extension, TypeScript type
packages used only at build time. Their licenses are checked in CI by
[cargo-deny](https://github.com/EmbarkStudios/cargo-deny) against the allow list in
[`deny.toml`](deny.toml) (permissive licenses such as MIT, Apache-2.0, BSD, ISC, Zlib and
Unicode-3.0, plus MPL-2.0 for a few HTML and CSS parsing crates). To list every crate and its
license, run `cargo deny list`.

## Trademarks

YouTube, Spotify and other names of sites and services mentioned in the documentation are
trademarks of their owners. AIDM is an independent project, not affiliated with or endorsed by
any of them.
