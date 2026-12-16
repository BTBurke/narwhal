# Deploying the alpha

Status: 2026-12-16, for the alpha with a few Comail developers (epic 768641d). Deliberately simple;
it moves to Nix and Colmena (with Litestream backups) later.

## The server

One small Hetzner VPS (CPX02, x86, Debian 13) at `mail.narwhal.at` (the server) and `narwhal.at`
(the installer). Cloudflare holds both DNS records as **DNS only**: its proxy bot-challenges websocket upgrades and the PDS's fetches of the
client metadata. Caddy terminates TLS (automatic certificates) and proxies to the server on
`127.0.0.1:8787`; the server runs as the systemd unit `narwhal-server`.

`just deploy-alpha` (`scripts/deploy-alpha.sh`) builds a static `x86_64-unknown-linux-musl` binary
in `target/deploy` (zig compiles the C parts), then as root over SSH:

- on every run, idempotently: installs `caddy`, `ufw` (22, 80, 443), `unattended-upgrades` and time
  sync; key-only SSH; writes the unit and the Caddyfile;
- rsyncs the binary next to the old one, swaps it in, restarts, and checks `/health` on the host
  and from outside;
- copies `scripts/install.sh` to the host. On `narwhal.at` Caddy serves it at `/install.sh` (as
  plain text, so a browser shows it), lists the release builds at `/download/`, and sends everything
  else to the canonical repository on tangled. `mail.narwhal.at` is only the server.

`--skip-build` reinstalls the last build. `NARWHAL_DEPLOY_HOST` (an IP before DNS exists),
`NARWHAL_DEPLOY_KEY` (default `~/.ssh/narwhal-alpha`), `NARWHAL_PUBLIC_URL` and `NARWHAL_WWW_HOST`
(default `narwhal.at`) override the defaults. The host key is pinned on first contact in `~/.ssh/known_hosts.narwhal-alpha`.

### First time

1. Make an ed25519 key for this host only and put the private half on the sprite at
   `~/.ssh/narwhal-alpha` (mode 600).
2. Create the VPS with that public key and Debian 13; point A and AAAA records for
   `mail.narwhal.at` and `narwhal.at` at it, DNS only.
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
mail.

The repository lives on tangled; **nothing for testers points at GitHub**. GitHub is only a build
farm: Actions in a public mirror, `github.com/BTBurke/narwhal` (issues off). The sprite pushes to
both remotes (`github` uses a deploy key for that one repo, SSH alias `github-narwhal`):

- `just mirror` pushes `main` to the mirror. devkit's jj also syncs the `bug` issues there as
  hidden `refs/bugs/*` (they are public on tangled anyway).
- `just publish 0.1.0-alpha.1` mirrors, tags `main` as `v0.1.0-alpha.1` on both remotes, and the tag
  runs `.github/workflows/release.yml`: Linux, macOS and Windows build in parallel and a GitHub
  prerelease gets the packages and `SHA256SUMS`. Linux and macOS must build; Windows may fail
  without holding the release up. Running the workflow by hand builds the packages as workflow
  artifacts only.
- `just publish` then runs `scripts/sync-release.sh vX`: it waits for the release's `SHA256SUMS`,
  fetches every file it names, checks them, and rsyncs them to the VPS as
  `narwhal.at/download/vX/`, moving `download/latest` to it. Older releases stay. If the wait is cut
  short, `just sync-release vX` finishes it.

| Platform | Package | Built on | Notes |
|---|---|---|---|
| Linux x86_64 | `.tar.gz`: binary, icon, desktop entry, `install.sh` into `~/.local` | `ubuntu-22.04` | glibc 2.35+; system Vulkan, Wayland/X11, fontconfig, xkbcommon. No AppImage (needs FUSE2) |
| macOS arm64 | `.dmg` with `Narwhal.app`, ad-hoc signed, not notarized | `macos-latest` | Gatekeeper: Open Anyway once; the Keychain asks again after each update |
| Windows x86_64 | `.zip` with `narwhal.exe` (static CRT) | `windows-latest` | SmartScreen: More info → Run anyway. Never tested before the alpha |

Testers install and update with `curl -fsSL https://narwhal.at/install.sh | bash`
(`scripts/install.sh`). It reads `download/latest/SHA256SUMS` (which doubles as the index), fetches
the file for its platform and checks it, then on Linux runs the tarball's `install.sh` and on macOS
copies `Narwhal.app` into `/Applications`. A curl download
carries no quarantine flag, so Gatekeeper doesn't stop the first launch. `NARWHAL_RELEASE=vX`
picks a release; `bash -s -- --uninstall` removes the app. Windows testers download the zip from
`narwhal.at/download/latest/`.

The packaging is in `scripts/package/` (each package carries a README for testers). The app icon is
rendered from `brand/narwhal-app-icon.svg` at build time.

Later: a stable self-signed macOS identity (so the Keychain stops asking after updates), a Nix
flake (fa70529), newest and minimum versions from the server (9e81b87).
