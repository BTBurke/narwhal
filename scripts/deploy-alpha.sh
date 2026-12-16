#!/usr/bin/env bash
# Deploy the sign-in server to the alpha VPS: a Debian host reached as root
# over SSH, Caddy in front for TLS, the server as a systemd unit. Safe to run
# again: the first run sets the host up, every run installs the current build.
# Run it as `just deploy-alpha` (it needs the devenv shell for the build).
#
#   NARWHAL_DEPLOY_HOST  SSH target (default mail.narwhal.at)
#   NARWHAL_DEPLOY_KEY   SSH private key (default ~/.ssh/narwhal-alpha)
#   NARWHAL_PUBLIC_URL   the server's origin (default https://mail.narwhal.at);
#                        it names the OAuth client, so changing it signs
#                        everyone out
#   NARWHAL_WWW_HOST     the host serving install.sh and /download (default
#                        narwhal.at)
#   --skip-build         install the binary already in target/deploy
#
# There are no backups: the host's /var/lib/narwhal (SQLite and the server
# secret) is all the state, and losing it signs every alpha tester out.
set -euo pipefail

host=${NARWHAL_DEPLOY_HOST:-mail.narwhal.at}
key=${NARWHAL_DEPLOY_KEY:-$HOME/.ssh/narwhal-alpha}
public_url=${NARWHAL_PUBLIC_URL:-https://mail.narwhal.at}
site=${public_url#https://}
www=${NARWHAL_WWW_HOST:-narwhal.at}
target=x86_64-unknown-linux-musl
binary=target/deploy/$target/release/narwhal-server

build=1
for arg in "$@"; do
    case $arg in
        --skip-build) build=0 ;;
        *) echo "deploy-alpha: unknown argument $arg" >&2; exit 2 ;;
    esac
done

cd "$(dirname "$0")/.."
[ -f "$key" ] || { echo "deploy-alpha: no SSH key at $key (set NARWHAL_DEPLOY_KEY)" >&2; exit 1; }
# The host key is pinned on first contact (accept-new) in a file of our own.
known_hosts=$HOME/.ssh/known_hosts.narwhal-alpha
ssh_opts=(-i "$key" -o IdentitiesOnly=yes -o StrictHostKeyChecking=accept-new
          -o UserKnownHostsFile="$known_hosts" -o ConnectTimeout=15)
# shellcheck disable=SC2029 # the arguments are meant to expand here
remote() { ssh "${ssh_opts[@]}" "root@$host" "$@"; }

if [ "$build" = 1 ]; then
    # The build's name in /health and logs: the jj change it was built from.
    version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
    commit=$(jj log --no-graph -r @ -T 'commit_id.short(8)' 2>/dev/null || echo unknown)
    [ -n "$version" ] || version=0.1.0
    # Its own target dir and only the server: no gpui, and the `-p` feature
    # set can't disturb the test cache in target/check. zig compiles the C
    # parts (ring, SQLite) for musl, so the binary is fully static.
    echo "deploy-alpha: building narwhal-server $version+$commit"
    NARWHAL_VERSION="$version+$commit" CARGO_TARGET_DIR=target/deploy \
        cargo zigbuild --release --locked --target "$target" -p narwhal-server
fi
[ -x "$binary" ] || { echo "deploy-alpha: no build at $binary" >&2; exit 1; }
file "$binary" | grep -q 'statically linked' \
    || { echo "deploy-alpha: $binary is not static" >&2; exit 1; }

echo "deploy-alpha: setting up $host"
remote env SITE="$site" WWW="$www" PUBLIC_URL="$public_url" bash -s <<'SETUP'
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
need=()
for pkg in caddy ca-certificates curl rsync ufw unattended-upgrades; do
    dpkg -s "$pkg" >/dev/null 2>&1 || need+=("$pkg")
done
# Sign-in checks token times (issue 08f6d83): keep the clock synced.
command -v chronyd >/dev/null || dpkg -s systemd-timesyncd >/dev/null 2>&1 || need+=(systemd-timesyncd)
if [ ${#need[@]} -gt 0 ]; then
    apt-get update -q
    apt-get install -y -q "${need[@]}"
fi

# Key-only SSH; root may log in with a key (this script does).
cat > /etc/ssh/sshd_config.d/10-narwhal.conf <<'EOF'
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin prohibit-password
EOF
sshd -t && systemctl reload ssh

ufw allow 22/tcp >/dev/null
ufw allow 80/tcp >/dev/null
ufw allow 443/tcp >/dev/null
ufw --force enable >/dev/null

install -d -m 0755 /usr/local/lib/narwhal /usr/local/share/narwhal/www

cat > /etc/systemd/system/narwhal-server.service <<EOF
[Unit]
Description=Narwhal sign-in server
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/local/lib/narwhal/narwhal-server
Environment=MAIL_SERVER_BIND=127.0.0.1:8787
Environment=MAIL_SERVER_PUBLIC_URL=$PUBLIC_URL
Environment=MAIL_SERVER_DATA_DIR=/var/lib/narwhal
Environment=MAIL_SERVER_LOG=info
Environment=NO_COLOR=1
# Never MAIL_SERVER_DEV: its routes are unauthenticated.
# The server shuts down gracefully on SIGINT.
KillSignal=SIGINT
TimeoutStopSec=15
Restart=always
RestartSec=2
# One websocket per connected device.
LimitNOFILE=65536
DynamicUser=yes
StateDirectory=narwhal
StateDirectoryMode=0700
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
LockPersonality=yes
MemoryDenyWriteExecute=yes

[Install]
WantedBy=multi-user.target
EOF

cat > /etc/caddy/Caddyfile <<EOF
$SITE {
	reverse_proxy 127.0.0.1:8787
	# Caddy's access log would record query strings (OAuth codes): keep it off.
	log {
		output discard
	}
}

$WWW {
	# curl -fsSL https://$WWW/install.sh | bash  (scripts/install.sh)
	handle /install.sh {
		root * /usr/local/share/narwhal/www
		# Plain text, so a browser shows the script instead of downloading it.
		header Content-Type "text/plain; charset=utf-8"
		file_server
	}
	handle /download {
		redir https://github.com/BTBurke/narwhal/releases 302
	}
	# No site yet.
	handle {
		redir https://github.com/BTBurke/narwhal 302
	}
}
EOF
caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile >/dev/null
systemctl daemon-reload
systemctl enable --quiet narwhal-server caddy
systemctl reload-or-restart caddy
SETUP

echo "deploy-alpha: installing the binary"
rsync -az --checksum -e "ssh ${ssh_opts[*]}" "$binary" "root@$host:/usr/local/lib/narwhal/narwhal-server.new"
rsync -z --checksum --chmod=F0644 -e "ssh ${ssh_opts[*]}" scripts/install.sh "root@$host:/usr/local/share/narwhal/www/install.sh"
remote bash -s <<'INSTALL'
set -euo pipefail
cd /usr/local/lib/narwhal
chmod 0755 narwhal-server.new
mv -f narwhal-server.new narwhal-server
systemctl restart narwhal-server
for _ in $(seq 20); do
    curl -fsS http://127.0.0.1:8787/health >/dev/null 2>&1 && break
    sleep 0.5
done
curl -fsS http://127.0.0.1:8787/health; echo
INSTALL

echo "deploy-alpha: checking $public_url from here"
curl -fsS --max-time 20 "$public_url/health" && echo \
    || echo "deploy-alpha: $public_url is not answering yet (DNS, or Caddy still getting its certificate)" >&2
curl -fsS --max-time 20 -o /dev/null "https://$www/install.sh" && echo "deploy-alpha: https://$www/install.sh is served" \
    || echo "deploy-alpha: https://$www/install.sh is not answering yet (DNS, or Caddy still getting its certificate)" >&2
