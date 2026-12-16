#!/usr/bin/env bash
# Package a macOS release build as Narwhal.app in a .dmg, ad-hoc signed (no
# Apple identity, not notarized). Used by .github/workflows/release.yml.
#   scripts/package/macos.sh BINARY NAME OUT_DIR
set -euo pipefail
binary=$1 name=$2 out=$3
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
# CFBundleShortVersionString must be numbers and dots: 0.1.0-alpha.1 -> 0.1.0.
short=${name%%-*}
[[ "$short" =~ ^[0-9]+(\.[0-9]+)*$ ]] || short=0.0.0
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

app=$stage/dmg/Narwhal.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 0755 "$binary" "$app/Contents/MacOS/narwhal"
sed -e "s/@VERSION@/$name/g" -e "s/@SHORT_VERSION@/$short/g" "$here/Info.plist" > "$app/Contents/Info.plist"

iconset=$stage/Narwhal.iconset
mkdir -p "$iconset"
for size in 16 32 128 256 512; do
    rsvg-convert -w $size -h $size "$root/brand/narwhal-app-icon.svg" -o "$iconset/icon_${size}x${size}.png"
    rsvg-convert -w $((size * 2)) -h $((size * 2)) "$root/brand/narwhal-app-icon.svg" -o "$iconset/icon_${size}x${size}@2x.png"
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/Narwhal.icns"

# Ad-hoc: a valid signature (Apple Silicon runs nothing unsigned) that names
# no developer. Gatekeeper still blocks the first launch (README-macos.txt).
codesign --force --sign - --timestamp=none "$app"
codesign --verify --strict "$app"

cp "$here/README-macos.txt" "$stage/dmg/README.txt"
ln -s /Applications "$stage/dmg/Applications"
mkdir -p "$out"
dmg=$out/narwhal-$name-macos-arm64.dmg
hdiutil create -volname Narwhal -srcfolder "$stage/dmg" -ov -format UDZO "$dmg"
echo "$dmg"
