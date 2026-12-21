#!/usr/bin/env bash
# Push what tangled has as main to the GitHub build mirror (github.com/BTBurke/narwhal),
# whose Actions build the releases (docs/deploying.md).
#
#   scripts/mirror.sh            (run under `secrets exec`; `just mirror` does)
#
# It mirrors main@origin, not the local main: GitHub must only ever build what is
# published on tangled. A local main ahead of origin is mirrored as far as
# tangled has it, with a warning; if tangled can't be reached, the last fetched
# main@origin is used, with a warning. It only moves GitHub's main forward; a
# main there that isn't an ancestor is refused rather than overwritten.
#
# The GitHub token comes from the vault (narwhal/github-token) and reaches git
# through a credential helper that reads it from the environment, so it is
# never on a command line, in a remote URL or in git's config.
set -euo pipefail
cd "$(dirname "$0")/.."

url=https://github.com/BTBurke/narwhal.git

jj git fetch --remote origin >/dev/null 2>&1 \
    || echo "mirror: warning: could not reach tangled; using the last fetched main@origin" >&2
target=$(jj log -r 'main@origin' --no-graph -T commit_id)
if [ -n "$(jj log -r "main@origin..main" --no-graph -T 'commit_id ++ "\n"')" ]; then
    echo "mirror: warning: local main is ahead of tangled; mirroring tangled's ${target:0:12} (push main to include the rest)" >&2
fi

GH_TOKEN=$(secrets decrypt narwhal/github-token)
export GH_TOKEN
# shellcheck disable=SC2016  # $1 and $GH_TOKEN are for git's helper shell, not here
helper='!f() { test "$1" = get || exit 0; echo username=x-access-token; echo "password=$GH_TOKEN"; }; f'
git_gh() { git -c credential.helper= -c "credential.helper=$helper" -c credential.useHttpPath=false "$@"; }

current=$(git_gh ls-remote "$url" refs/heads/main | cut -f1)
if [ "$current" = "$target" ]; then
    echo "mirror: GitHub's main is already ${target:0:12}"
    exit 0
fi
if [ -n "$current" ]; then
    if ! git cat-file -e "$current^{commit}" 2>/dev/null; then
        git_gh fetch --quiet "$url" refs/heads/main
    fi
    git merge-base --is-ancestor "$current" "$target" \
        || { echo "mirror: GitHub's main (${current:0:12}) is not an ancestor of tangled's; not overwriting" >&2; exit 1; }
fi
git_gh push --quiet "$url" "$target:refs/heads/main"
echo "mirror: GitHub's main ${current:0:12} -> ${target:0:12}"
