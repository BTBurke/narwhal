#!/usr/bin/env bash
# Copy a finished release from the GitHub build mirror to the alpha VPS, so
# testers download from https://narwhal.at/download/ and never from GitHub:
# download/vX/ gets the files; download/LATEST (the newest tag, read by the
# installer) and the download/latest link (for people browsing) move to it.
#
#   scripts/sync-release.sh vX [--no-latest]
#
# `just publish` runs it after pushing the tag: it waits (up to 3 hours) for
# the workflow to attach SHA256SUMS, fetches every file it names, checks them
# signs the release (scripts/sign-release.sh) and rsyncs it over. Run it again
# by hand if the wait was cut short: files already there are never replaced,
# since Cloudflare and installed apps count on a release not changing.
#
#   NARWHAL_RELEASE_SOURCE  where the release files are (default the GitHub
#                           mirror's release downloads)
#   NARWHAL_DOWNLOAD_DEST   rsync destination (default the VPS's download dir)
#   NARWHAL_DEPLOY_HOST, NARWHAL_DEPLOY_KEY   see scripts/lib/alpha-host.sh
set -euo pipefail

tag=${1:?usage: sync-release.sh vX [--no-latest]}
latest=1
[ "${2:-}" = --no-latest ] && latest=0
[[ "$tag" =~ ^v[0-9] ]] || { echo "sync-release: $tag is not a v* tag" >&2; exit 2; }

cd "$(dirname "$0")/.."
# shellcheck source=scripts/lib/alpha-host.sh
source scripts/lib/alpha-host.sh
source=${NARWHAL_RELEASE_SOURCE:-https://github.com/BTBurke/narwhal/releases/download}/$tag
dest=${NARWHAL_DOWNLOAD_DEST:-}
if [ -z "$dest" ]; then
    need_key
    dest="root@$host:/usr/local/share/narwhal/www/download/"
fi

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/$tag"

# Release downloads, not the API: no rate limit worth worrying about.
echo "sync-release: waiting for $tag's builds (SHA256SUMS)" >&2
for _ in $(seq 360); do
    curl -fsSL -o "$stage/$tag/SHA256SUMS" "$source/SHA256SUMS" 2>/dev/null && break
    sleep 30
done
[ -s "$stage/$tag/SHA256SUMS" ] || { echo "sync-release: no SHA256SUMS for $tag after 3 hours" >&2; exit 1; }

# The workflow uploads every file in one step; one may land a moment late.
while read -r _ file; do
    file=${file#\*}
    for try in 1 2 3 4 5 6; do
        curl -fsSL -o "$stage/$tag/$file" "$source/$file" && break
        [ "$try" = 6 ] && { echo "sync-release: could not fetch $file" >&2; exit 1; }
        sleep 10
    done
    echo "sync-release: fetched $file" >&2
done < "$stage/$tag/SHA256SUMS"
scripts/sign-release.sh "$tag" "$stage/$tag"

# The release first and whole, then the pointers to it. No --delete, so older
# releases stay.
rsync -rtz --ignore-existing --chmod=D0755,F0644 -e "ssh ${ssh_opts[*]}" "$stage/$tag" "$dest"
if [ "$latest" = 1 ]; then
    ln -s "$tag" "$stage/latest"
    echo "$tag" > "$stage/LATEST"
    # -l keeps `latest` a link.
    rsync -lz --chmod=F0644 -e "ssh ${ssh_opts[*]}" "$stage/latest" "$stage/LATEST" "$dest"
fi
echo "sync-release: $tag is at https://narwhal.at/download/$tag/$([ "$latest" = 1 ] && echo ' (and latest)')" >&2
