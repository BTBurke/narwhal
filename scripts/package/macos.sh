#!/usr/bin/env bash
# Package a macOS release build as Narwhal.app in a .dmg, not notarized and
# signed without an Apple identity. Used by .github/workflows/release.yml.
#   scripts/package/macos.sh BINARY NAME OUT_DIR
#
# NARWHAL_MACOS_IDENTITY (a certificate's SHA-1 in the keychain search list)
# signs with our self-signed certificate: every build then has the same
# designated requirement, so the Keychain keeps trusting updates with the
# sign-in it stored. Unset, the app is signed ad hoc (each build is a
# stranger to the Keychain, which asks again).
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

# Either way Gatekeeper blocks a downloaded .dmg's first launch
# (README-macos.txt); the curl installer avoids that.
codesign --force --sign "${NARWHAL_MACOS_IDENTITY:--}" --timestamp=none "$app"
codesign --verify --strict "$app"
# The requirement the Keychain matches updates against: with the certificate
# it names the certificate, not this build's hash.
codesign --display --requirements - "$app" 2>&1 | sed -n 's/^designated => /designated requirement: /p'

cp "$here/README-macos.txt" "$stage/dmg/README.txt"
cp "$root/LICENSE" "$stage/dmg/LICENSE.txt"
ln -s /Applications "$stage/dmg/Applications"
mkdir -p "$out"
dmg=$out/narwhal-$name-macos-arm64.dmg
hdiutil create -volname Narwhal -srcfolder "$stage/dmg" -ov -format UDZO "$dmg"
echo "$dmg"
