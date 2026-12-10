#!/usr/bin/env bash
# Release notes grouped by commit type. Usage: notes.sh VERSION [REV]
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"; cd "$ROOT"
source ci/release/conventional.sh
VER="$1"; REV="${2:-HEAD}"
LAST="$(git tag -l 'v[0-9]*.[0-9]*.[0-9]*' --merged "$REV" | grep -vx "v$VER" | sed 's/^v//' | sort -V | tail -1 || true)"
RANGE="$REV"; [ -n "$LAST" ] && RANGE="v$LAST..$REV"
declare -A SEC=([break]="" [feat]="" [fix]="" [perf]="" [other]="")
while IFS=$'\x1f' read -r -d $'\x1e' SHA H B; do
  SHA="${SHA#$'\n'}"; [ -n "$SHA" ] || continue
  line="- $H (${SHA:0:7})"$'\n'
  if [[ "$H" =~ $CC_RE ]]; then
    T="${BASH_REMATCH[1]}"
    if [ "$(cc_level "$H" "$B")" = major ]; then SEC[break]+="$line"; fi
    case "$T" in feat|fix|perf) SEC[$T]+="$line" ;; *) SEC[other]+="$line" ;; esac
  else
    SEC[other]+="$line"
  fi
done < <(git log --no-merges --format='%H%x1f%s%x1f%b%x1e' "$RANGE")
out() { [ -n "${SEC[$1]}" ] && printf '### %s\n\n%s\n' "$2" "${SEC[$1]}"; return 0; }
echo "## All Internet Download Manager $VER"; echo
cat <<D
### Downloads

| File | What it is |
|---|---|
| \`AIDM-$VER-windows-x86_64-setup.exe\` | Windows installer (NSIS, per user). Registers the browser bridge for the current user. |
| \`AIDM-$VER-linux-amd64.deb\` | Debian and Ubuntu package. Registers the browser bridge system-wide. |
| \`AIDM-$VER-linux-x86_64.AppImage\` | Portable Linux build. Run \`aidm-native-host install\` once to connect the browser. |
| \`AIDM-$VER-macos-<arch>.dmg\` | macOS disk image (\`arm64\` or \`x86_64\`), unsigned. |
| \`AIDM-$VER-extension-chromium.zip\` | Browser extension for Chrome, Edge, Brave and other Chromium browsers (load unpacked). |
| \`AIDM-$VER-extension-firefox.zip\` | Browser extension for Firefox (temporary add-on until it is published). |
| \`THIRD_PARTY_NOTICES.md\` | Licenses and sources of the bundled ffmpeg, yt-dlp and Deno. |

Check the files against \`SHA256SUMS.txt\`. The installers are not code-signed yet: Windows SmartScreen and macOS Gatekeeper will warn on first launch.

D
out break "Breaking changes"
out feat "Features"
out fix "Bug fixes"
out perf "Performance"
out other "Other changes"
[ -n "$LAST" ] && echo "Full diff: https://github.com/${GITHUB_REPOSITORY:-OpenCode-Initiative/All-Internet-Download-Manager}/compare/v$LAST...v$VER"
exit 0
