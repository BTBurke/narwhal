# Narwhal: notes for coding agents

A keyboard-driven Atmosphere email client in Rust (gpui), plus its sign-in server. Design docs:
`docs/signing-in.md` (OAuth, spaces, the server), `docs/comail.md` (comail's mailbox records),
`docs/local-store.md` (mail on the device: SQLite, sync, body downloads), `docs/deploying.md` (the
alpha server and release builds). Read the one for the area you're changing, and update it when the
design changes.

| Crate | What |
|---|---|
| `crates/narwhal` | the app (gpui) |
| `crates/server` (`narwhal-server`) | the sign-in server (axum, SQLite) |
| `crates/comail` | comail's mailbox records: keys, validation, reduction, snapshots, sync cursor |
| `crates/spaces` | atproto spaces client: credentials, signed reads |
| `crates/mailbody` | message bodies (MIME, HTML, Markdown), read and composed |
| `crates/update` | the app's updater: signed release files, download, replacing the installed app |
| `crates/fixtures` | synthetic mailboxes and `.eml` import |

`site/` is the user docs, narwhal.at/docs (Astro + Starlight; `just docs`, `just docs-dev`). Its command
and key tables come from `crates/narwhal/src/commands.rs` and `config.toml` at build time; the prose is
by hand, so update it when what it describes changes.

## Building and testing

Everything runs inside the devenv shell (`just` recipes enter it when needed).

- `just test`, `just lint` (clippy with `-D warnings`, and a format check), `just fmt`.
- **Build exactly what `just test` builds: `cargo test --workspace`, no `-p`, no target filters
  (`--test`, `--lib`, `--bin`).** Cargo resolves dependency features from the packages and targets
  it builds (dev-dependencies count only for the test targets selected), so `-p PKG` or
  `--test NAME` gives tokio, reqwest, hyper, rustls and more other features, and they rebuild from
  scratch: 15+ minutes instead of the prebuilt cache. Narrow what *runs*, not what builds:
  - `CARGO_TARGET_DIR=target/check cargo test --workspace -- FILTER` (test names containing FILTER)
  - `just test`, and `just lint` for clippy (its own build, cached after the first run)
- Tests, checks and clippy use `target/check` (as `just test` does); `just dev`/`just build` use
  `target/debug`. Mixing them rebuilds gpui's build scripts and gpui itself.
- A build of our crates can take several minutes. Run it in the foreground with a long tool
  timeout instead of backgrounding it and polling.
- Give network and websocket tests a timeout, so a hang fails the test instead of the run.

## Recorded data from real accounts

`testdata/` is gitignored and holds real mail from a test account. **Never commit it, copy it into
tracked files, or print its contents into logs or reports.** Tests reach it through
`$MAIL_TESTDATA` (set by `devenv.nix` to the main checkout's `testdata/`, so jj workspaces can read
it) and must skip silently when it's absent. See `crates/comail/tests/recorded.rs`.

## Version control and parallel work

The repo is jj (Jujutsu), and devkit (`devenv.yaml`) provides jj, the `bug` issue tracker,
`workspace` and `delegate`.

- Make extra checkouts with `workspace add NAME`, never `jj workspace add` or `git worktree`.
- Start delegate tasks with `just delegate-start SLUG < spec.md`. It seeds the task with this
  checkout's `target/check`, so the task rebuilds only our crates.
- No Claude attribution lines in commit messages (devkit's jj refuses them).

## Secrets and logs

The server logs method, path, status and time only: never query strings, headers, bodies, tokens
or keys. Keep it that way in new routes, and keep tokens and keys out of `Debug` output and error
messages.
