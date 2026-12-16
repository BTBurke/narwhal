#!/usr/bin/env bash
# Package a Linux release build as a tarball: the binary, its icon, a desktop
# entry and an installer into ~/.local. Used by .github/workflows/release.yml.
#   scripts/package/linux.sh BINARY NAME OUT_DIR
set -euo pipefail
binary=$1 name=$2 out=$3
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dir=narwhal-$name-linux-x86_64
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

mkdir -p "$stage/$dir"
install -m 0755 "$binary" "$stage/$dir/narwhal"
rsvg-convert -w 256 -h 256 "$root/brand/narwhal-app-icon.svg" -o "$stage/$dir/at.narwhal.Narwhal.png"
install -m 0644 "$here/at.narwhal.Narwhal.desktop" "$stage/$dir/"
install -m 0755 "$here/install-linux.sh" "$stage/$dir/install.sh"
install -m 0644 "$here/README-linux.txt" "$stage/$dir/README.txt"
install -m 0644 "$root/LICENSE" "$stage/$dir/LICENSE"

mkdir -p "$out"
tar -C "$stage" -czf "$out/$dir.tar.gz" "$dir"
echo "$out/$dir.tar.gz"
