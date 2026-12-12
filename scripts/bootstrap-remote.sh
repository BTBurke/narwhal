#!/usr/bin/env bash
# Set up a fresh Linux machine (a fly.io sprite) for narwhal development:
# Nix, devenv, a global jj (to clone with), and an SSH key and config for
# pushing to tangled. Safe to run again: every step skips what's already done.
#
#   bash bootstrap-remote.sh
#
# Run it as the user who will develop (e.g. sprite), not root: it uses sudo
# for the steps that need root. Run with sudo anyway and it hands itself back
# to the invoking user, so the SSH key, SSH config, jj config and Nix profile
# end up in that user's home, not root's.
#
# Then add the printed public key to tangled (Settings → Keys), and clone:
#   jj git clone "$REPO_URL" narwhal && cd narwhal && devenv shell
#
# The defaults come from the main checkout's .git/config (remote "origin").
# Override them with the environment:
#   REPO_URL      the repo's SSH URL
#   TANGLED_USER  SSH user in that URL (default: the part before '@')
#   TANGLED_HOST  SSH host in that URL (default: between '@' and ':')
#   SSH_KEY       private key path (default: ~/.ssh/tangled_ed25519)
#   JJ_NAME, JJ_EMAIL  jj's user.name / user.email (default: BT, bt@rtw.run)
set -euo pipefail

# Under sudo: run again as the user who invoked it, keeping the overrides.
if [ "$(id -u)" = 0 ] && [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != root ]; then
  echo "==> Run with sudo: continuing as $SUDO_USER (it uses sudo itself where root is needed)"
  keep=()
  for var in REPO_URL TANGLED_USER TANGLED_HOST SSH_KEY JJ_NAME JJ_EMAIL; do
    if [ -n "${!var:-}" ]; then keep+=("$var=${!var}"); fi
  done
  exec sudo -u "$SUDO_USER" -H env "${keep[@]}" bash "$0" "$@"
fi

REPO_URL=${REPO_URL:-rtw.run@tangled.org:did:plc:oxr4i6vvjtx5qa7gqfdzr2i3}
url_user=${REPO_URL%%@*}
url_host=${REPO_URL#*@}
url_host=${url_host%%:*}
TANGLED_USER=${TANGLED_USER:-$url_user}
TANGLED_HOST=${TANGLED_HOST:-$url_host}
SSH_KEY=${SSH_KEY:-$HOME/.ssh/tangled_ed25519}
JJ_NAME=${JJ_NAME:-BT}
JJ_EMAIL=${JJ_EMAIL:-bt@rtw.run}

say() { printf '\n==> %s\n' "$*"; }
have() { command -v "$1" >/dev/null 2>&1; }

if [ "$(id -u)" = 0 ]; then
  SUDO=()
elif have sudo; then
  SUDO=(sudo)
else
  echo "error: run as root or install sudo: installing Nix needs root" >&2
  exit 1
fi

for tool in curl ssh-keygen; do
  have "$tool" || { echo "error: $tool is missing; install it with the system package manager first" >&2; exit 1; }
done

# Put Nix on PATH in this shell (after an install, or when the login shell
# hasn't sourced it yet).
load_nix() {
  local f
  for f in /nix/var/nix/profiles/default/etc/profile.d/nix-daemon.sh \
           "$HOME/.nix-profile/etc/profile.d/nix.sh"; do
    # shellcheck disable=SC1090
    if [ -e "$f" ]; then . "$f"; return 0; fi
  done
  return 0
}

# ── Nix ──────────────────────────────────────────────────────────────────
load_nix
if have nix; then
  say "Nix already installed: $(nix --version)"
else
  say "Installing Nix (Determinate Systems installer: flakes on, uninstall with /nix/nix-installer uninstall)"
  if [ -d /run/systemd/system ]; then
    curl -fsSL https://install.determinate.systems/nix | sh -s -- install --no-confirm
  else
    # No systemd (common in sandboxed VMs): no daemon unit; the installer
    # sets the store up for direct use instead.
    curl -fsSL https://install.determinate.systems/nix | sh -s -- install linux --init none --no-confirm
  fi
  load_nix
  have nix || { echo "error: nix isn't on PATH after the install; open a new login shell and run this again" >&2; exit 1; }
fi

# devenv's binary cache (devenv.cachix.org) is only used when this user is a
# trusted Nix user; otherwise devenv builds its tools from source.
conf=/etc/nix/nix.custom.conf
[ -e /etc/nix/nix.custom.conf ] || conf=/etc/nix/nix.conf
me=$(id -un)
if [ ! -d /etc/nix ]; then
  say "No /etc/nix (a single-user Nix?): skipping trusted-users; devenv may build its tools from source"
elif ! grep -Eq "^[[:space:]]*(extra-)?trusted-users[[:space:]]*=.*(^|[[:space:]])$me([[:space:]]|$)" "$conf" 2>/dev/null; then
  say "Making $me a trusted Nix user (in $conf), so devenv can use its binary cache"
  printf 'extra-trusted-users = %s\n' "$me" | "${SUDO[@]}" tee -a "$conf" >/dev/null
  if [ -d /run/systemd/system ] && systemctl list-unit-files nix-daemon.service >/dev/null 2>&1; then
    "${SUDO[@]}" systemctl restart nix-daemon.service
  fi
fi

# `nix profile add` is the current name; older Nix only knows `install`.
profile_add() {
  nix profile add "$@" 2>/dev/null || nix profile install "$@"
}

# ── devenv, jj, git ──────────────────────────────────────────────────────
# jj fetches and pushes through the git binary, so it needs git too. Inside
# the project, devkit's devenv shell provides its own pinned jj.
for pkg in devenv jujutsu git; do
  bin=$pkg
  [ "$pkg" = jujutsu ] && bin=jj
  if have "$bin"; then
    say "$bin already installed: $("$bin" --version 2>/dev/null | head -n1)"
  else
    say "Installing $pkg"
    profile_add "nixpkgs#$pkg"
  fi
done

say "Setting jj's user: $JJ_NAME <$JJ_EMAIL>"
jj config set --user user.name "$JJ_NAME"
jj config set --user user.email "$JJ_EMAIL"

# ── SSH key and config for tangled ───────────────────────────────────────
mkdir -p "$HOME/.ssh"
chmod 700 "$HOME/.ssh"
if [ -e "$SSH_KEY" ]; then
  say "SSH key already exists: $SSH_KEY"
else
  say "Creating SSH key $SSH_KEY (no passphrase: this machine pushes unattended)"
  ssh-keygen -t ed25519 -N "" -C "$me@$(hostname)-tangled" -f "$SSH_KEY" >/dev/null
fi

ssh_config=$HOME/.ssh/config
marker="# narwhal bootstrap: $TANGLED_HOST"
touch "$ssh_config"
chmod 600 "$ssh_config"
if grep -qxF "$marker" "$ssh_config"; then
  say "SSH config for $TANGLED_HOST already present in $ssh_config"
else
  say "Adding $TANGLED_HOST to $ssh_config"
  # accept-new: trust the host key on first connection, refuse a changed one.
  {
    printf '\n%s\n' "$marker"
    printf 'Host %s\n' "$TANGLED_HOST"
    printf '  User %s\n' "$TANGLED_USER"
    printf '  IdentityFile %s\n' "$SSH_KEY"
    printf '  IdentitiesOnly yes\n'
    printf '  StrictHostKeyChecking accept-new\n'
  } >>"$ssh_config"
fi

# ── Next steps ───────────────────────────────────────────────────────────
say "Done. Add this public key to tangled (Settings → Keys):"
cat "$SSH_KEY.pub"
cat <<EOF

Then:
  ssh -T $TANGLED_USER@$TANGLED_HOST     # checks the key; records the host key
  jj git clone $REPO_URL narwhal
  cd narwhal && devenv shell

The repo's testdata/ (real mail) isn't in git: copy it over separately if
tests that use it should run here.
Open a new login shell (or source the Nix profile) so nix, devenv and jj are
on PATH in your other terminals.
EOF
