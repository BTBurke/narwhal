# Deploying the alpha

Status: 2026-12-16, for the alpha with a few Comail developers (epic 768641d). Deliberately simple;
it moves to Nix and Colmena (with Litestream backups) later.

## The server

One small Hetzner VPS (CPX02, x86, Debian 13) at `mail.narwhal.at`. Cloudflare holds the DNS
record as **DNS only**: its proxy bot-challenges websocket upgrades and the PDS's fetches of the
client metadata. Caddy terminates TLS (automatic certificates) and proxies to the server on
`127.0.0.1:8787`; the server runs as the systemd unit `narwhal-server`.

`just deploy-alpha` (`scripts/deploy-alpha.sh`) builds a static `x86_64-unknown-linux-musl` binary
in `target/deploy` (zig compiles the C parts), then as root over SSH:

- on every run, idempotently: installs `caddy`, `ufw` (22, 80, 443), `unattended-upgrades` and time
  sync; key-only SSH; writes the unit and the Caddyfile;
- rsyncs the binary next to the old one, swaps it in, restarts, and checks `/health` on the host
  and from outside.

`--skip-build` reinstalls the last build. `NARWHAL_DEPLOY_HOST` (an IP before DNS exists),
`NARWHAL_DEPLOY_KEY` (default `~/.ssh/narwhal-alpha`) and `NARWHAL_PUBLIC_URL` override the
defaults. The host key is pinned on first contact in `~/.ssh/known_hosts.narwhal-alpha`.

### First time

1. Make an ed25519 key for this host only and put the private half on the sprite at
   `~/.ssh/narwhal-alpha` (mode 600).
2. Create the VPS with that public key and Debian 13; point an A (and AAAA) record for
   `mail.narwhal.at` at it, DNS only.
3. `just deploy-alpha`. Caddy gets its certificate once DNS resolves; until then the last check
   says the site isn't answering.

### Operating

- Logs: `journalctl -u narwhal-server` (method, path, status and time only; Caddy's access log is
  off because it would record query strings).
- State: `/var/lib/private/narwhal` (SQLite and the server secret; `DynamicUser`). **No backups**:
  losing it signs every tester out, and they sign in again.
- `MAIL_SERVER_PUBLIC_URL` names the OAuth client: changing the hostname signs everyone out too.
- The unit never sets `MAIL_SERVER_DEV`.

## The app

Release builds compile in `NARWHAL_DEFAULT_SERVER=https://mail.narwhal.at` and
`NARWHAL_VERSION`, so a launched app signs in there with no environment
(`crates/narwhal/src/build_info.rs`); `MAIL_SERVER_URL` still overrides, and empty means synthetic
mail. Unsigned builds for Linux, macOS and Windows come from GitHub Actions on a GitHub mirror and
are published as GitHub releases (issue 5419435).
