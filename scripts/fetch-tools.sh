#!/bin/sh
# Downloads yt-dlp, ffmpeg and deno to app/binaries, which the package places
# next to aidm. Each file is checked against the SHA-256 published with the same
# release. Files already present are not downloaded again; delete app/binaries
# to update them.
# Usage: scripts/fetch-tools.sh <triple>
set -eu
cd "$(dirname "$0")/.."
triple=$1
case $triple in
    x86_64-unknown-linux-gnu)
        ytdlp=yt-dlp_linux
        ffmpeg="ffmpeg-master-latest-linux64-lgpl.tar.xz"
        deno="deno-x86_64-unknown-linux-gnu.zip" ;;
    aarch64-apple-darwin | x86_64-apple-darwin)
        ytdlp=yt-dlp_macos
        ffmpeg=
        deno=deno-$triple.zip ;;
    *) echo "No tools for $triple" >&2; exit 1 ;;
esac

mkdir -p app/binaries
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# fetch <base> <asset> <checksums file>
fetch() {
    echo "Downloading $2..."
    curl -fsSL "$1/$2" -o "$work/$2"
    curl -fsSL "$1/$3" -o "$work/sums"
    expected=$(grep -F "$2" "$work/sums" | grep -oE '[0-9a-fA-F]{64}' | head -n 1 || true)
    [ -n "$expected" ] || expected=$(grep -oE '[0-9a-fA-F]{64}' "$work/sums" | head -n 1)
    actual=$(sha256sum "$work/$2" 2>/dev/null || shasum -a 256 "$work/$2")
    actual=${actual%% *}
    if [ "$(echo "$expected" | tr 'A-F' 'a-f')" != "$actual" ]; then
        echo "SHA-256 of $2 does not match" >&2
        exit 1
    fi
}

bins='"binaries/aidm-native-host"'

target=app/binaries/yt-dlp-$triple
if [ ! -f "$target" ]; then
    fetch https://github.com/yt-dlp/yt-dlp/releases/latest/download "$ytdlp" SHA2-256SUMS
    install -m 755 "$work/$ytdlp" "$target"
fi
bins="$bins, \"binaries/yt-dlp\""

if [ -n "$ffmpeg" ]; then
    target=app/binaries/ffmpeg-$triple
    if [ ! -f "$target" ]; then
        fetch https://github.com/BtbN/FFmpeg-Builds/releases/download/latest "$ffmpeg" checksums.sha256
        tar -xJf "$work/$ffmpeg" -C "$work"
        install -m 755 "$(find "$work" -type f -path '*/bin/ffmpeg' | head -n 1)" "$target"
    fi
    bins="$bins, \"binaries/ffmpeg\""
fi

target=app/binaries/deno-$triple
if [ ! -f "$target" ]; then
    fetch https://github.com/denoland/deno/releases/latest/download "$deno" "$deno.sha256sum"
    (cd "$work" && unzip -q -o "$deno" deno)
    install -m 755 "$work/deno" "$target"
fi
bins="$bins, \"binaries/deno\""

printf '{ "bundle": { "externalBin": [%s] } }\n' "$bins" > app/binaries/bundle-tools.json
