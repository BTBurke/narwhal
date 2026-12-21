#!/usr/bin/env bash
# One-time move of the releases the alpha VPS serves into the R2 bucket, before
# the site Worker takes over narwhal.at (issue 4698db8).
#
#   scripts/r2-import.sh [vX ...]     (`just r2-import`, under `secrets exec`)
#
# With no tags, imports the one LATEST names. Every file is checked against the
# release's SHA256SUMS and its signatures against the app's public key before
# it is uploaded; a version already in R2 is skipped. LATEST is written last,
# to what the VPS says.
#
#   NARWHAL_IMPORT_FROM   where the releases are now (default https://narwhal.at/download)
set -euo pipefail
cd "$(dirname "$0")/.."
# shellcheck source=scripts/lib/cloudflare.sh
source scripts/lib/cloudflare.sh

from=${NARWHAL_IMPORT_FROM:-https://narwhal.at/download}
latest=$(curl -fsS --max-time 20 "$from/LATEST" | tr -d '[:space:]')
[ $# -gt 0 ] && tags=("$@") || tags=("$latest")
cf_login

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
for tag in "${tags[@]}"; do
    if r2_has "download/$tag/release.json"; then
        echo "r2-import: $tag is already in R2; skipping"
        continue
    fi
    dir=$work/$tag
    mkdir -p "$dir"
    for f in SHA256SUMS SHA256SUMS.sig release.json release.json.sig; do
        curl -fsS --max-time 60 -o "$dir/$f" "$from/$tag/$f"
    done
    while read -r _ name; do
        name=${name#\*}
        curl -fsS --max-time 600 -o "$dir/$name" "$from/$tag/$name"
    done < "$dir/SHA256SUMS"
    verify_release "$dir" || { echo "r2-import: $tag doesn't verify; not imported" >&2; exit 1; }
    for f in $(release_files "$dir"); do
        r2_put "download/$tag/$f" "$dir/$f"
    done
    echo "r2-import: $tag imported ($(release_files "$dir" | wc -l) files)"
done
printf '%s\n' "$latest" > "$work/LATEST"
r2_put download/LATEST "$work/LATEST"
echo "r2-import: LATEST is $latest"
