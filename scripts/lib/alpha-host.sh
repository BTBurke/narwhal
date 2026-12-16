# SSH to the alpha VPS, for scripts/deploy-alpha.sh and scripts/sync-release.sh
# (sourced, not run).
#
#   NARWHAL_DEPLOY_HOST  SSH target (default mail.narwhal.at)
#   NARWHAL_DEPLOY_KEY   SSH private key (default ~/.ssh/narwhal-alpha)
# shellcheck shell=bash

host=${NARWHAL_DEPLOY_HOST:-mail.narwhal.at}
key=${NARWHAL_DEPLOY_KEY:-$HOME/.ssh/narwhal-alpha}
# The host key is pinned on first contact (accept-new) in a file of our own.
known_hosts=$HOME/.ssh/known_hosts.narwhal-alpha
ssh_opts=(-i "$key" -o IdentitiesOnly=yes -o StrictHostKeyChecking=accept-new
          -o UserKnownHostsFile="$known_hosts" -o ConnectTimeout=15)
# shellcheck disable=SC2029 # the arguments are meant to expand here
remote() { ssh "${ssh_opts[@]}" "root@$host" "$@"; }
need_key() {
    [ -f "$key" ] || { echo "no SSH key at $key (set NARWHAL_DEPLOY_KEY)" >&2; exit 1; }
}
