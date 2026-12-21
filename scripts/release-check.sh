#!/usr/bin/env bash
# Step 1 of a release (docs/deploying.md): build tangled's main on GitHub as
# VERSION, without tagging or publishing anything.
#
#   scripts/release-check.sh VERSION      (`just release-check VERSION`, under `secrets exec`)
#
# Mirrors main to GitHub, starts the release workflow by hand with the version,
# and follows the run to the end. The packages stay as that run's artifacts,
# named "VERSION @ <commit>"; `just release-tag VERSION` later ships exactly
# them. Running it again for the same version (a new commit, a fix) is fine:
# nothing is spent until a version is published.
#
# When GitHub has no runner to spare, a job fails without starting and
# retry-stranded.yml re-runs it; this keeps following the run through those
# attempts and only stops on a real build failure, success, or MAX_WAIT.
#
#   RELEASE_MAX_WAIT   seconds to follow the run (default 5 h, retry-stranded's limit)
set -euo pipefail

version=${1:?usage: release-check.sh VERSION (e.g. 0.1.0-alpha.2, no v)}
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] \
    || { echo "release-check: $version is not like 0.1.0-alpha.2 (no v)" >&2; exit 2; }
cd "$(dirname "$0")/.."
repo=BTBurke/narwhal
max_wait=${RELEASE_MAX_WAIT:-18000}

# A published or tagged version is spent.
if curl -fsS -o /dev/null --max-time 20 "https://narwhal.at/download/v$version/release.json" 2>/dev/null; then
    echo "release-check: v$version is already published; pick a new version" >&2; exit 1
fi

GH_TOKEN=$(secrets decrypt narwhal/github-token)
export GH_TOKEN
if gh api "repos/$repo/git/ref/tags/v$version" >/dev/null 2>&1; then
    echo "release-check: v$version is already tagged on GitHub; untag it first (just release-untag $version)" >&2; exit 1
fi
grep -q "^$version " releases/changelogs \
    || echo "release-check: note: no changelog for $version in releases/changelogs" >&2

scripts/mirror.sh
commit=$(jj log -r 'main@origin' --no-graph -T commit_id)
[ "$(gh api "repos/$repo/git/ref/heads/main" --jq .object.sha)" = "$commit" ] \
    || { echo "release-check: GitHub's main isn't ${commit:0:12} after mirroring" >&2; exit 1; }

title="$version @ $commit"
started=$(date -u +%Y-%m-%dT%H:%M:%SZ)
gh workflow run release.yml -R "$repo" --ref main -f version="$version"

# The dispatch doesn't return the run; find it by its name (version and commit).
run=""
for _ in $(seq 1 30); do
    run=$(gh run list -R "$repo" --workflow release.yml --event workflow_dispatch --commit "$commit" \
            --created ">=$started" --json databaseId,displayTitle \
            --jq "map(select(.displayTitle == \"$title\")) | .[0].databaseId // empty")
    [ -n "$run" ] && break
    sleep 5
done
[ -n "$run" ] || { echo "release-check: the run didn't appear; see https://github.com/$repo/actions" >&2; exit 1; }
url=https://github.com/$repo/actions/runs/$run
echo "release-check: building $title"
echo "release-check: $url"

# Follow it: success, a real failure (a job that had a runner), or keep waiting
# while jobs that never started are re-run.
deadline=$(( $(date +%s) + max_wait ))
last=""
while :; do
    read -r status conclusion attempt < <(gh api "repos/$repo/actions/runs/$run" \
        --jq '"\(.status) \(.conclusion // "-") \(.run_attempt)"')
    jobs=$(gh api --paginate "repos/$repo/actions/runs/$run/attempts/$attempt/jobs" \
        --jq '.jobs[] | "\(.name)=\(.conclusion // .status)"' | sort | tr '\n' ' ')
    now="attempt $attempt: $status; $jobs"
    [ "$now" != "$last" ] && echo "release-check: $(date +%H:%M) $now" && last=$now
    if [ "$status" = completed ]; then
        if [ "$conclusion" = success ]; then
            echo "release-check: $version @ ${commit:0:12} built. Next: just release-tag $version"
            exit 0
        fi
        failed=$(gh api --paginate "repos/$repo/actions/runs/$run/attempts/$attempt/jobs" \
            --jq '[.jobs[] | select(.conclusion == "failure" and ((.runner_name // "") != "")) | .name] | join(", ")')
        if [ -n "$failed" ]; then
            echo "release-check: build failed ($failed): $url" >&2
            exit 1
        fi
        # Only jobs that never got a runner: retry-stranded.yml re-runs them.
    fi
    if [ "$(date +%s)" -ge "$deadline" ]; then
        echo "release-check: stopped following after $((max_wait / 60)) min; the run goes on: $url" >&2
        exit 1
    fi
    sleep 60
done
