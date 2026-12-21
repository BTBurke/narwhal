#!/usr/bin/env bash
# Take back step 2 of a release before it is published: delete the draft
# GitHub release and the vVERSION tag on GitHub, tangled and here, so the
# version can be checked and tagged again on a new commit.
#
#   scripts/release-untag.sh VERSION      (`just release-untag VERSION`, under `secrets exec`)
#
# Refused once the version is published (on narwhal.at), and for a GitHub
# release that isn't a draft: those are spent and are never redone.
set -euo pipefail

version=${1:?usage: release-untag.sh VERSION (e.g. 0.1.0-alpha.2, no v)}
cd "$(dirname "$0")/.."
# shellcheck source=scripts/lib/github.sh
source scripts/lib/github.sh
[[ "$version" =~ $version_pattern ]] \
    || { echo "release-untag: $version is not like 0.1.0-alpha.2 (no v)" >&2; exit 2; }
tag=v$version

version_published "$version" \
    && { echo "release-untag: $tag is published; a published version is never redone, pick a new one" >&2; exit 1; }
gh_login

if draft=$(gh release view "$tag" -R "$gh_repo" --json isDraft --jq .isDraft 2>/dev/null); then
    [ "$draft" = true ] \
        || { echo "release-untag: GitHub's $tag release isn't a draft; leaving it" >&2; exit 1; }
    gh release delete "$tag" -R "$gh_repo" --yes
    echo "release-untag: deleted the draft release"
fi
if gh api "repos/$gh_repo/git/ref/tags/$tag" >/dev/null 2>&1; then
    gh api -X DELETE "repos/$gh_repo/git/refs/tags/$tag"
    echo "release-untag: deleted $tag on GitHub"
fi
if git ls-remote --exit-code --tags origin "refs/tags/$tag" >/dev/null 2>&1; then
    git push --quiet origin ":refs/tags/$tag"
    echo "release-untag: deleted $tag on tangled"
else
    echo "release-untag: $tag isn't on tangled (or tangled can't be reached: check with git ls-remote --tags origin)" >&2
fi
if git rev-parse -q --verify "refs/tags/$tag" >/dev/null; then
    git tag -d "$tag" >/dev/null
    echo "release-untag: deleted the local $tag"
fi
