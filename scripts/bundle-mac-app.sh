#!/usr/bin/env bash
# Build the Mac app bundle, with the command line tool inside it.
#
#   scripts/bundle-mac-app.sh [output-directory]
#
# CODESIGN_IDENTITY signs with a Developer ID; without it the bundle is ad hoc
# signed and runs only on the Mac that built it. NAVIGATOR_CLI embeds an
# existing CLI binary instead of building one.
set -euo pipefail

cd "$(dirname "$0")/.."
out="${1:-target/mac-app}"
app="$out/Navigator.app"
target="${CARGO_TARGET_DIR:-target}"
version="$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)"
identity="${CODESIGN_IDENTITY:--}"

cargo build --locked --release -p desktop
cli="${NAVIGATOR_CLI:-}"
if [[ -z "$cli" ]]; then
  cargo build --locked --release -p cli
  cli="$target/release/navigator"
fi

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/bin"
cp "$target/release/navigator-desktop" "$app/Contents/MacOS/Navigator"
cp "$cli" "$app/Contents/Resources/bin/navigator"
cp LICENSE LICENSE-MIT LICENSE-APACHE-2 NOTICE THIRD-PARTY-NOTICES.txt "$app/Contents/Resources/"
# Reuse the public Navigator artwork for Finder and the Dock.
icon_dir="$(mktemp -d)"
trap 'rm -rf "$icon_dir"' EXIT
iconset="$icon_dir/Navigator.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
  retina=$((size * 2))
  sips -z "$size" "$size" server/public/logo.png --out "$iconset/icon_${size}x${size}.png" >/dev/null
  sips -z "$retina" "$retina" server/public/logo.png --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/Navigator.icns"

sed "s/@VERSION@/$version/g" desktop/Info.plist > "$app/Contents/Info.plist"
plutil -lint -s "$app/Contents/Info.plist"

sign=(codesign --force --sign "$identity")
if [[ "$identity" != "-" ]]; then
  sign+=(--options runtime --timestamp)
fi
"${sign[@]}" "$app/Contents/Resources/bin/navigator"
"${sign[@]}" "$app"
codesign --verify --strict --deep "$app"
echo "$app"
