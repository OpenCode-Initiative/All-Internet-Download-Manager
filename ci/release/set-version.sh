#!/usr/bin/env bash
# Writes the release version everywhere a build reads it.
# Usage: set-version.sh VERSION
# Edits, in place:
#   Cargo.toml            [workspace.package] version (every crate inherits it)
#   Cargo.lock            the aidm-* entries (builds may use --locked)
#   app/tauri.conf.json   the installer version
#   extension/package.json  the extension version (extension/manifest.mjs reads it)
#   app/ui/app.js         the default User-Agent label shown in Settings
# Meant for CI runners; do not commit the result.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"; cd "$ROOT"
NEW="$1"
[[ "$NEW" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "invalid version: $NEW" >&2; exit 1; }
OLD="$(sed -n -E '/^\[workspace\.package\]/,/^version/s/^version = "([^"]+)".*/\1/p' Cargo.toml)"
[ -n "$OLD" ] || { echo "workspace version not found" >&2; exit 1; }
O="${OLD//./\\.}"

# replace FILE SED_EXPR: applies the expression and fails if nothing changed
replace() {
  local f="$1" expr="$2"
  sed -E "$expr" "$f" > "$f.new"
  if [ "$OLD" != "$NEW" ] && cmp -s "$f" "$f.new"; then
    rm -f "$f.new"; echo "version $OLD not found in $f" >&2; exit 1
  fi
  mv "$f.new" "$f"
}

# the only top-level "version = " line is the one in [workspace.package]
replace Cargo.toml "s/^version = \"$O\"/version = \"$NEW\"/"
replace app/tauri.conf.json "s/^  \"version\": \"$O\",/  \"version\": \"$NEW\",/"
replace extension/package.json "s/^  \"version\": \"$O\",/  \"version\": \"$NEW\",/"
replace app/ui/app.js "s#AIDM/$O\)#AIDM/$NEW)#"

# lock entries of the crates that follow the workspace version
awk -v old="version = \"$OLD\"" -v new="version = \"$NEW\"" '
  /^name = / { ours = ($0 ~ /^name = "aidm-/) }
  ours && index($0, old) == 1 { sub(old, new) }
  { print }' Cargo.lock > Cargo.lock.new
mv Cargo.lock.new Cargo.lock
echo "version $OLD -> $NEW"
