#!/usr/bin/env bash
# Step 2 of a release (docs/deploying.md): tag the checked commit as vVERSION.
#
#   scripts/release-tag.sh VERSION      (`just release-tag VERSION`, under `secrets exec`)
#
# Refuses unless `just release-check VERSION` succeeded for tangled's current
# main (picked by commit, never by version alone), or if vVERSION is tagged or
# published. Tags that commit on tangled and GitHub; GitHub's tag run copies the
# check's packages into a draft release (nothing rebuilt, nothing public yet).
# `just release-untag VERSION` takes it back until it is published.
set -euo pipefail

version=${1:?usage: release-tag.sh VERSION (e.g. 0.1.0-alpha.2, no v)}
cd "$(dirname "$0")/.."
# shellcheck source=scripts/lib/github.sh
source scripts/lib/github.sh
[[ "$version" =~ $version_pattern ]] \
    || { echo "release-tag: $version is not like 0.1.0-alpha.2 (no v)" >&2; exit 2; }
tag=v$version

version_published "$version" \
    && { echo "release-tag: $tag is already published; pick a new version" >&2; exit 1; }
gh_login
gh api "repos/$gh_repo/git/ref/tags/$tag" >/dev/null 2>&1 \
    && { echo "release-tag: $tag is already tagged on GitHub (just release-untag $version to redo it)" >&2; exit 1; }

commit=$(tangled_main)
[ "$(gh api "repos/$gh_repo/git/ref/heads/main" --jq .object.sha)" = "$commit" ] \
    || { echo "release-tag: GitHub's main isn't tangled's ${commit:0:12}; run just release-check $version" >&2; exit 1; }
run=$(checked_run "$version" "$commit")
[ -n "$run" ] \
    || { echo "release-tag: no successful release check for $version @ ${commit:0:12}; run just release-check $version" >&2; exit 1; }
echo "release-tag: tagging ${commit:0:12} as $tag (check: https://github.com/$gh_repo/actions/runs/$run)"

# Tangled first: it is the source of truth, and a tag only GitHub has would be
# a release tangled doesn't know about.
# A jj tag (lightweight); in this colocated repo it is also git's refs/tags/$tag,
# which is what the GitHub push below sends.
here=$(jj log -r "tags(exact:$tag)" --no-graph -T commit_id 2>/dev/null || true)
if [ -n "$here" ]; then
    [ "$here" = "$commit" ] \
        || { echo "release-tag: a local $tag names another commit; delete it (jj tag delete $tag)" >&2; exit 1; }
else
    jj tag set "$tag" -r "$commit" >/dev/null
fi
jj git push --remote origin --tag "exact:$tag" >/dev/null 2>&1 \
    || { echo "release-tag: could not push $tag to tangled; nothing pushed to GitHub (the local tag stays)" >&2; exit 1; }
started=$(date -u +%Y-%m-%dT%H:%M:%SZ)
git_gh push --quiet "$gh_url" "refs/tags/$tag"

# Follow GitHub's tag run until the draft exists.
tag_run=""
for _ in $(seq 1 30); do
    tag_run=$(gh run list -R "$gh_repo" --workflow release.yml --event push --created ">=$started" \
                --json databaseId,displayTitle --jq "map(select(.displayTitle == \"$tag\")) | .[0].databaseId // empty")
    [ -n "$tag_run" ] && break
    sleep 5
done
[ -n "$tag_run" ] || { echo "release-tag: GitHub's tag run didn't appear; see https://github.com/$gh_repo/actions" >&2; exit 1; }
gh run watch "$tag_run" -R "$gh_repo" --interval 15 --exit-status >/dev/null \
    || { echo "release-tag: the tag run failed: https://github.com/$gh_repo/actions/runs/$tag_run" >&2; exit 1; }
gh release view "$tag" -R "$gh_repo" --json isDraft,assets \
    --jq '"release-tag: draft \(if .isDraft then "ready" else "NOT A DRAFT" end): \(.assets | map(.name) | join(", "))"'
echo "release-tag: look it over, then: just release-publish $version (or just release-untag $version)"
