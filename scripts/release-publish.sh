#!/usr/bin/env bash
# Step 3 of a release (docs/deploying.md): the manual gate. Sign the drafted
# release and publish it on narwhal.at. This spends the version.
#
#   scripts/release-publish.sh VERSION [--no-latest]   (`just release-publish VERSION`, under `secrets exec`)
#
# Downloads the draft GitHub release that `just release-tag` made, checks
# SHA256SUMS, shows what will ship and asks you to type the version. Then it
# signs (scripts/sign-release.sh, key from the vault), uploads to R2 as
# download/vVERSION/ (packages first, release.json last), moves download/LATEST
# (unless --no-latest), and checks what narwhal.at now serves against the
# public key the app has. Refused if the version is already in R2: a published
# version is never redone.
#
#   NARWHAL_SITE_URL   where to check the result (default https://narwhal.at)
set -euo pipefail

version=${1:?usage: release-publish.sh VERSION [--no-latest]}
latest=1
[ "${2:-}" = --no-latest ] && latest=0
cd "$(dirname "$0")/.."
# shellcheck source=scripts/lib/github.sh
source scripts/lib/github.sh
# shellcheck source=scripts/lib/cloudflare.sh
source scripts/lib/cloudflare.sh
[[ "$version" =~ $version_pattern ]] \
    || { echo "release-publish: $version is not like 0.1.0-alpha.2 (no v)" >&2; exit 2; }
tag=v$version
site=${NARWHAL_SITE_URL:-https://narwhal.at}
[ -t 0 ] || { echo "release-publish: needs a terminal: you confirm the release by typing its version" >&2; exit 2; }

gh_login
cf_login
r2_has "download/$tag/release.json" \
    && { echo "release-publish: $tag is already published; pick a new version" >&2; exit 1; }
[ "$(gh release view "$tag" -R "$gh_repo" --json isDraft --jq .isDraft 2>/dev/null)" = true ] \
    || { echo "release-publish: no draft release $tag on GitHub; run just release-tag $version" >&2; exit 1; }

work=$(umask 077 && mktemp -d)
trap 'rm -rf "$work"' EXIT
dir=$work/$tag
mkdir "$dir"
gh release download "$tag" -R "$gh_repo" -D "$dir" --pattern 'narwhal-*' --pattern SHA256SUMS
(cd "$dir" && sha256sum --quiet -c SHA256SUMS) \
    || { echo "release-publish: the draft's files don't match its SHA256SUMS" >&2; exit 1; }
# The tag on GitHub: lightweight (jj) names the commit, annotated names a tag object.
read -r kind commit < <(gh api "repos/$gh_repo/git/ref/tags/$tag" --jq '.object.type + " " + .object.sha')
[ "$kind" = tag ] && commit=$(gh api "repos/$gh_repo/git/tags/$commit" --jq .object.sha)
[[ "$commit" =~ ^[0-9a-f]{40}$ ]] \
    || { echo "release-publish: could not find the commit $tag names on GitHub" >&2; exit 1; }
# sign-release.sh reads releases/minimum, releases/changelogs and the public
# key from this checkout: they
# must be the tagged commit's.
git cat-file -e "$commit^{commit}" 2>/dev/null || jj git fetch --remote origin >/dev/null 2>&1 || true
git diff --quiet "$commit" -- releases/minimum releases/changelogs crates/update/release.pub.pem \
    || { echo "release-publish: this checkout's releases/minimum, releases/changelogs or release.pub.pem differ from $tag's commit (${commit:0:12}); check out main as tagged" >&2; exit 1; }

echo
echo "Publishing $tag from ${commit:0:12} to $site/download/$tag/"
(cd "$dir" && for f in narwhal-*; do stat -c '%n %s' "$f"; done) | awk '{ printf "  %-48s %6.1f MB\n", $1, $2 / 1e6 }'
echo "  changelog: $(grep "^$version " releases/changelogs | cut -d' ' -f2- || true)"
echo "  minimum:   $(cat releases/minimum)"
[ $latest = 1 ] && echo "  LATEST moves to $tag: installed apps will offer it" \
    || echo "  LATEST stays where it is (--no-latest)"
echo
read -r -p "Type $version to publish it (anything else stops): " answer
[ "$answer" = "$version" ] || { echo "release-publish: stopped; nothing published"; exit 1; }

scripts/sign-release.sh "$tag" "$dir"
verify_release "$dir"
for f in $(release_files "$dir"); do
    r2_put "download/$tag/$f" "$dir/$f"
    echo "release-publish: uploaded $f"
done
if [ $latest = 1 ]; then
    printf '%s\n' "$tag" > "$work/LATEST"
    r2_put download/LATEST "$work/LATEST"
    echo "release-publish: LATEST is $tag"
fi

# What narwhal.at serves now, checked like the app and install.sh check it.
check=$work/check
mkdir "$check"
for f in release.json release.json.sig SHA256SUMS SHA256SUMS.sig; do
    curl -fsS --max-time 30 -o "$check/$f" "$site/download/$tag/$f"
done
for f in release.json SHA256SUMS; do
    openssl dgst -sha256 -verify crates/update/release.pub.pem -signature "$check/$f.sig" "$check/$f" >/dev/null \
        || { echo "release-publish: $site serves a $f that doesn't verify" >&2; exit 1; }
done
if [ $latest = 1 ]; then
    served=$(curl -fsS --max-time 30 "$site/download/LATEST" | tr -d '[:space:]')
    [ "$served" = "$tag" ] \
        || echo "release-publish: note: $site/download/LATEST still says $served (cached up to 5 minutes)" >&2
fi
echo "release-publish: $tag is published at $site/download/$tag/"
