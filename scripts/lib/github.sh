# shellcheck shell=bash
# Shared by the release scripts (mirror, release-check, release-tag,
# release-untag): the GitHub build mirror and the version rules.
# Source it from the repository root, inside `secrets exec`.

# shellcheck disable=SC2034  # used by the scripts that source this
{
gh_repo=BTBurke/narwhal
gh_url=https://github.com/$gh_repo.git
version_pattern='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$'
}

# The token for `gh` and for git over HTTPS, from the vault.
gh_login() {
    GH_TOKEN=$(secrets decrypt narwhal/github-token)
    export GH_TOKEN
}

# git with the token, given through a credential helper that reads it from the
# environment: never on a command line, in a remote URL or in git's config.
# shellcheck disable=SC2016  # $1 and $GH_TOKEN are for git's helper shell, not here
gh_helper='!f() { test "$1" = get || exit 0; echo username=x-access-token; echo "password=$GH_TOKEN"; }; f'
git_gh() { git -c credential.helper= -c "credential.helper=$gh_helper" -c credential.useHttpPath=false "$@"; }

# Whether VERSION has been published to narwhal.at (spent for good).
version_published() {
    curl -fsS -o /dev/null --max-time 20 "https://narwhal.at/download/v$1/release.json" 2>/dev/null
}

# Tangled's main, fetched if tangled answers.
tangled_main() {
    jj git fetch --remote origin >/dev/null 2>&1 \
        || echo "warning: could not reach tangled; using the last fetched main@origin" >&2
    jj log -r 'main@origin' --no-graph -T commit_id
}

# The successful release check for VERSION at COMMIT: its run id, or nothing.
checked_run() {
    gh run list -R "$gh_repo" --workflow release.yml --event workflow_dispatch --commit "$2" \
        --status success --limit 50 --json databaseId,displayTitle \
        --jq "map(select(.displayTitle == \"$1 @ $2\")) | .[0].databaseId // empty"
}
