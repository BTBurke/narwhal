# Deploying the alpha

Status: 2026-12-16, for the alpha with a few Comail developers (epic 768641d). Deliberately simple;
it moves to Nix and Colmena (with Litestream backups) later.

## The server

One small Hetzner VPS (CPX02, x86, Debian 13) at `mail.narwhal.at` (the server) and `narwhal.at`
(the installer and downloads). Cloudflare holds `mail.narwhal.at` as **DNS only**: its proxy
bot-challenges websocket upgrades and the PDS's fetches of the client metadata. `narwhal.at` is
**proxied**, so cached downloads don't cost the VPS anything (see "Cloudflare in front of
narwhal.at"). Caddy terminates TLS (automatic certificates) and proxies to the server on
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

`just deploy-docs` builds the docs site (`site/`, Astro and Starlight) and rsyncs it to
`narwhal.at/docs/` (`scripts/deploy-docs.sh`). Its command and key tables are read from
`crates/narwhal/src/commands.rs` and `crates/narwhal/config.toml` when it builds, so deploy it after a
release that changes either, not before: the site describes the released app. Caddy's route for it
comes from `just deploy-alpha`.

`--skip-build` reinstalls the last build. `NARWHAL_DEPLOY_HOST` (an IP before DNS exists),
`NARWHAL_DEPLOY_KEY` (default `~/.ssh/narwhal-alpha`), `NARWHAL_PUBLIC_URL` and `NARWHAL_WWW_HOST`
(default `narwhal.at`) override the defaults. The host key is pinned on first contact in `~/.ssh/known_hosts.narwhal-alpha`.

### First time

1. Make an ed25519 key for this host only and put the private half on the sprite at
   `~/.ssh/narwhal-alpha` (mode 600).
2. Create the VPS with that public key and Debian 13; point A and AAAA records for
   `mail.narwhal.at` and `narwhal.at` at it, DNS only for now.
3. `just deploy-alpha`. Caddy gets its certificates once DNS resolves; until then the last checks
   say the sites aren't answering.
4. Turn on Cloudflare's proxy for `narwhal.at` only, with the settings below.

### Cloudflare in front of narwhal.at

- **First deploy with `narwhal.at` DNS only**, so Caddy gets its certificate directly; then turn the
  proxy on.
- **SSL/TLS mode Full (strict).** Caddy's own Let's Encrypt certificate is what Cloudflare checks.
- **Leave "Always Use HTTPS" off** (Caddy redirects to HTTPS itself). Renewal answers Let's Encrypt
  over plain HTTP at `/.well-known/acme-challenge/`, through the proxy; Cloudflare's redirect would
  turn that into an HTTPS request to an origin whose certificate is expiring.
- **No challenges on `/install.sh` or `/download/*`**: Bot Fight Mode, Under Attack mode and managed
  challenges answer `curl` with a page it can't solve, and the installer fails. On the free plan Bot
  Fight Mode can't exempt paths, so leave it off.
- **A Cache Rule**: hostname `narwhal.at` and URI path starting with `/download/v` → eligible for
  cache, edge TTL from the origin's `Cache-Control`. By default Cloudflare caches only some file
  extensions (`SHA256SUMS` has none). Caddy marks `download/vX/*` immutable for a year (a synced
  release never changes); `LATEST`, `latest/`, the listing, `install.sh` and `robots.txt` get five
  minutes. The installer reads `LATEST`, then fetches only versioned paths, so repeat downloads
  (people or bots) are served from Cloudflare's cache. `robots.txt` keeps polite crawlers out of
  `/download/`.
- The VPS also answers `narwhal.at` on its own IP (it shares the IP with `mail.narwhal.at`), so a
  bot that skips DNS reaches it directly. Not worth guarding against in the alpha.

### Operating

- Logs: `journalctl -u narwhal-server` (method, path, status and time only; Caddy's access log is
  off because it would record query strings).
- State: `/var/lib/private/narwhal` (SQLite and the server secret; `DynamicUser`). **No backups**:
  losing it signs every tester out, and they sign in again.
- `MAIL_SERVER_PUBLIC_URL` names the OAuth client: changing the hostname signs everyone out too.
- The unit never sets `MAIL_SERVER_DEV`.

## The install service

The Worker `narwhal-clients` (`cloudflare/clients`, `docs/signing-in.md` "The install service") on
the route `*.narwhal.at/*`, with the D1 database `narwhal-clients`. It never sees the apex (the site
Worker's route is `narwhal.at/*`), and DNS-only records such as `mail.narwhal.at` bypass Workers.

`just clients-deploy` runs the tests, then under `secrets exec` (`scripts/clients-deploy.sh`): applies
new migrations in `cloudflare/clients/migrations` to the remote database, creates the reports
bucket `narwhal-reports` (R2) if it is missing, deploys (the live-update Durable Object class
`Notices` comes with the deploy, by the `migrations` in `wrangler.jsonc`; a deploy closes every open
socket, and the apps reconnect), sets the report DMs' app password
(`narwhal/app-password` in the vault, as the secret `NOTIFY_APP_PASSWORD`; `docs/reports.md`, "Being
told"), and checks for up to a minute that `clients.narwhal.at` and an unregistered install host answer as the Worker does and
that `narwhal.at/install.sh` is still the site's. It registers nothing.

### First time

1. The API token (`narwhal/cloudflare-api-token`) needs **D1 Edit** on the account, besides what the
   site uses (Workers Scripts Edit, Workers Routes Edit on `narwhal.at`, R2 Edit).
2. DNS in `narwhal.at`: a proxied **wildcard** `*` record (`AAAA 100::`: the Worker answers, there is
   no origin) and a proxied `clients` record (the same), so registration doesn't depend on the
   wildcard. Explicit records still win over the wildcard.
3. **No challenges for these hosts**: PDSes fetch the metadata from datacenters. Bot Fight Mode off
   (as for the site), no managed-challenge rules on `*.narwhal.at`.
4. `just clients-deploy`. The first run creates the database and writes its id into
   `cloudflare/clients/wrangler.jsonc`: commit that.
5. `just clients-logs` after a request with a query string (say `/oauth/callback?code=x`): the stored
   line's `$workers.event.request.url` must end at the path. Done 2026-12-21.

### Operating

- Logs: the Worker's own lines (`source`: method, path, status, ms, ray), kept seven days, so a
  report older than that can't be matched with them. `ray` is the `cf-ray` id Cloudflare gives the
  request; the app logs the same id for each request it makes to the service, and its install's
  hostname, so a report finds its lines (the browser's `/oauth/start` and `/oauth/callback` by
  hostname and time). Cloudflare
  attaches the request URL to each (`$workers.event.request.url`, so the install's hostname), and
  `redact_query_string` in `wrangler.jsonc` drops its query string: never turn that off.
  `just clients-logs [HOURS]` prints what is stored, every field (the token needs Workers
  Observability Read). Don't `wrangler tail` it:
  tail shows each request's full URL, with sign-in codes in its query string.
- Durable Objects: `just clients-usage [HOURS]` prints the Notices objects' requests, websocket
  messages, active time and CPU by hour (GraphQL Analytics; the token needs Account Analytics Read).
  Keepalive pings are answered without waking an object and count nowhere. Active time shows
  hibernation: an idle hour with the app open should add a few seconds at most, not 3600.
- State: D1, one row per install (hostname, public key, machine name, OS, when). No backups yet;
  losing it ends every install's sessions within ten minutes, and each install must register and sign
  in again.
- Registration is rate-limited per client IP (10 a minute per Cloudflare location, `ratelimits`).
- Removing an install by hand (abuse, a lost device): clear its key, keep the row so the hostname
  isn't reused:
  `wrangler d1 execute narwhal-clients --remote --command "UPDATE installs SET kid = NULL, jwk = NULL, removed_at = unixepoch() WHERE hostname = '…'"`.

## The app

Release builds compile in `NARWHAL_VERSION` and sign in through the install service at
`narwhal.at` with no environment (`crates/narwhal/src/build_info.rs`); `NARWHAL_INSTALLS` overrides
the domain, and empty means synthetic mail. Debug builds run on synthetic mail unless it is set.

The repository lives on tangled; **nothing for testers points at GitHub**. GitHub is only a build
farm: Actions in a public mirror, `github.com/BTBurke/narwhal` (issues off).

**Releases run only on a machine with the YubiKey** (the desktop or the laptop), never the sprite,
inside the devenv shell. Every step that needs a credential runs under `secrets exec`, so one PIN and
touch covers it; the GitHub token is `narwhal/github-token` in the vault (`scripts/lib/github.sh`).
Start with `jj git fetch`, so the steps see tangled's latest `main`. A version is only spent when it is
published; checking and tagging can be redone.

- `just mirror` pushes tangled's `main` (`main@origin`, never a local main ahead of it) to the
  mirror over HTTPS. It only moves GitHub's `main` forward.
- **1. `just release-check 0.1.0-alpha.2`** mirrors, then runs `.github/workflows/release.yml` by
  hand with that version: Linux, macOS and Windows build in parallel as the run's artifacts, already
  named and versioned as the release, in a run named `0.1.0-alpha.2 @ <commit>`. It follows the run
  to the end. Run it again after any change; the same version on a new commit is fine. All three must
  build: most alpha testers are on macOS. GitHub's Apple Silicon runners are sometimes out of
  capacity, and the macOS job then fails without starting ("not acquired by Runner");
  `.github/workflows/retry-stranded.yml` re-runs jobs that never got a runner (never a real build
  failure), up to 8 rounds, and `release-check` keeps following through those attempts.
- **2. `just release-tag 0.1.0-alpha.2`** refuses unless step 1 succeeded for tangled's current
  `main`, then tags that commit `v0.1.0-alpha.2` on tangled and GitHub. The tag's run builds nothing:
  it copies step 1's packages into a **draft** GitHub release with `SHA256SUMS`, so what ships is
  exactly what was checked. Drafts aren't public. `just release-untag 0.1.0-alpha.2` deletes the draft
  and the tag (refused once the version is published), to fix something and tag again.
- **3. `just release-publish 0.1.0-alpha.2`** is the manual gate, and the only step that spends the
  version. It downloads the draft, checks `SHA256SUMS` and that this checkout's `releases/` and
  public key are the tagged commit's, shows what will ship and asks you to type the version. Then it
  signs (`scripts/sign-release.sh`, key from the vault), uploads to the R2 bucket `narwhal-releases`
  as `download/v0.1.0-alpha.2/` (packages first, `release.json` last), moves `download/LATEST`
  (`--no-latest` leaves it) and checks what narwhal.at serves against the app's public key. Refused
  for a version already in R2. The GitHub release stays a draft: testers only ever download from
  narwhal.at.
- Before step 2, put the release's changelog page in `releases/changelogs`, if it has one, and check
  `releases/minimum` (`releases/README.md`).

| Platform | Package | Built on | Notes |
|---|---|---|---|
| Linux x86_64 | `.tar.gz`: binary, icon, desktop entry, `install.sh` into `~/.local` | `ubuntu-22.04` | glibc 2.35+; system Vulkan, Wayland/X11, fontconfig, xkbcommon. No AppImage (needs FUSE2) |
| macOS arm64 | `.dmg` with `Narwhal.app`, signed with our self-signed certificate, not notarized | `macos-latest` | Gatekeeper: Open Anyway once (not with the curl installer) |
| Windows x86_64 | `.zip` with `narwhal.exe` (static CRT) | `windows-latest` | SmartScreen: More info → Run anyway. Never tested before the alpha |

Testers install and update with `curl -fsSL https://narwhal.at/install.sh | bash`
(`scripts/install.sh`). It reads `download/LATEST` for the newest tag, then that release's
`SHA256SUMS` (which doubles as the index) and its signature, fetches the file for its platform and checks it, then on Linux runs the tarball's `install.sh` and on macOS
copies `Narwhal.app` into `/Applications`. A curl download
carries no quarantine flag, so Gatekeeper doesn't stop the first launch. `NARWHAL_RELEASE=vX`
picks a release; `bash -s -- --uninstall` removes the app. Windows testers download the zip from
`narwhal.at/download/latest/`.

The packaging is in `scripts/package/` (each package carries a README for testers). The app icon is
rendered from `brand/narwhal-app-icon.svg` at build time.

### macOS signing

Every macOS build is signed with one self-signed code-signing certificate, `Narwhal Alpha
(self-signed)` (SHA-1 `D0EFD8180A3187B174B3B1ECB55926D479AF9907`, valid to 2036). Apple doesn't
know it, so it does nothing for Gatekeeper; what it buys is a stable designated requirement. The
Keychain lets the app that stored an item read it back when the reader meets that requirement:
ad hoc, the requirement is the build's hash and every update is a stranger that has to ask; with the
certificate, updates match and the sign-in keeps working without a prompt. The build log prints the
requirement.

- The certificate, its key and the PKCS#12 password live on the sprite in
  `~/.config/narwhal-signing/` (mode 700), never in the repository. The key matters: anything signed
  with it can read the sign-ins Narwhal stored in testers' keychains.
- GitHub has it as two repository secrets: `MACOS_SIGNING_P12` (`macos-signing.p12.b64`) and
  `MACOS_SIGNING_P12_PASSWORD` (`p12-password`). The workflow imports it into a temporary keychain
  and signs by fingerprint; without the secrets it signs ad hoc.
- A new certificate (lost, leaked, or expired in 2036) changes the requirement: every tester's
  Keychain asks once more after that update. Change the fingerprint in the workflow with it.

### Updates

A release build offers newer versions and installs them itself (9e81b87). `crates/update` does the
work, with no gpui; `crates/narwhal/src/updates.rs` decides when to ask and restarts the app.

**What is signed.** `scripts/sign-release.sh` adds three files to a release's folder: `release.json`
(version, minimum version, an optional changelog link, and each platform's file, size and SHA-256), `release.json.sig`
and `SHA256SUMS.sig`. The app reads the first two, `install.sh` the last. The key is ECDSA P-256, so
that the stock `openssl` can check it in the installer.

- The private key lives on the sprite in `~/.config/narwhal-signing/release.key.pem`, never in the
  repository or on GitHub. **Back it up:** without it no installed app accepts another update. The
  public half is `crates/update/release.pub.pem`, built into the app and copied into `install.sh` (a
  test compares them).
- It protects against a changed web server, CDN or download. It doesn't protect against a bad build:
  the sprite signs what GitHub built. And `install.sh` comes from the same server as the files, so
  a server someone else controls can still fool a first install.
- The files are in the release's own folder, whose paths never change, so a cache can't pair a file
  with another one's signature. `LATEST` itself isn't signed: pointing it at an older release hides
  an update but can't downgrade anyone. Moving it back is how to withdraw a release.

**In the app.** It checks at launch and every 6 hours; "Check for updates…" checks now. A newer
version gets one dialog per run, once nothing else has the user (no dialog, menu, palette, search or
half-typed handle), with Later focused. It links to the release's changelog, which opens in the
browser; what changed is never in the dialog itself. After Later, a button in the status bar stays. An update is:

1. download into `.narwhal-update-*` beside the installed app, with the size and SHA-256 checked;
2. unpack with the system's own tools, and run the new binary with `--version`: one that can't start
   here (an older glibc, say) is refused;
3. swap, then restart. An unsent message stops the restart, as it stops quitting. If the dialog was
   put off meanwhile, the swap waits for "Restart to update" or for Narwhal to quit.

| Platform | The swap |
|---|---|
| Linux | rename over the running binary; in `~/.local/bin`, `install.sh --menu-only` refreshes the icon and menu entry |
| macOS | `renamex_np(RENAME_SWAP)` exchanges the two `.app` folders |
| Windows | the running `.exe` is renamed to `narwhal.old.exe`, deleted at the next launch |

A copy that can't replace itself (a folder it can't write to, the Nix store, a mounted `.dmg`) gets
the install command instead. The app never runs `curl | bash` itself: that has the same permissions
and would skip the app's own check.

**Too old.** Below the release's `minimum` the app stops syncing and says why; mail on the device
still opens and changes stay queued. The last `release.json` is kept in `<data dir>/narwhal/update/`
and checked again at launch, so this holds offline too.

**Not tested yet:** macOS, where App Management may refuse an app that has no Team ID, and Windows.
Both are only type-checked.

To try an update without publishing, build two versions with `NARWHAL_VERSION` set and serve a signed
folder; `NARWHAL_DOWNLOADS` points the app and `install.sh` at it. Use versions below 0.1.0: anything
signed with the real key is a real release to the app.

### The Nix flake

`flake.nix` and `nix/package.nix` build the app from source for x86_64 Linux (fa70529):
`nix run git+https://tangled.org/rtw.run/narwhal`. Only for installing it; development stays in devenv.

- **It follows `main`**, not the releases: whatever is pushed is what Nix users get next. There is no
  binary cache, so they compile it (13 minutes on the sprite). The version names the commit, so every new
  commit compiles again, even one that only changes the docs.
- **No updater.** `NARWHAL_VERSION` is `nix-COMMIT`, which isn't a release version, so the app never offers
  its own update. It also never sees a release's `minimum`: an old Nix build isn't told it is too old.
- **Libraries** gpui opens at run time are in the binary's rpath. `LD_LIBRARY_PATH` would reach the
  browser Narwhal starts. The list is the same as `linuxRuntimeLibs` in `devenv.nix`: change both.
- **Vulkan drivers** come from `/run/opengl-driver` on NixOS. Elsewhere the wrapper adds Nix's Mesa, since
  a Nix program can't rely on loading the system's drivers. That covers AMD and Intel, not NVIDIA's own driver.
- Crates come from `Cargo.lock`, so there is no hash to update with it. The Rust compiler comes from
  rust-overlay, as in devenv, because gpui needs a newer one than nixpkgs has. `flake.lock` and
  `devenv.lock` are separate: when a dependency needs a newer Rust, also run
  `nix flake update rust-overlay`, and build before pushing.
- Only tracked files are in the build, and only those `nix/package.nix` lists: a file the app embeds from
  outside `crates/` has to be added there.

`nix build` checks it. CI doesn't.
