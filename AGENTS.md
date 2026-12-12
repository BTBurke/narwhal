# Narwhal: notes for coding agents

A keyboard-driven Atmosphere email client in Rust (gpui), plus its sign-in server. Design docs:
`docs/signing-in.md` (OAuth, spaces, the server), `docs/comail.md` (comail's mailbox records).

| Crate | What |
|---|---|
| `crates/narwhal` | the app (gpui) |
| `crates/server` (`narwhal-server`) | the sign-in server (axum, SQLite) |
| `crates/comail` | comail's mailbox records: keys, validation, reduction, snapshots, sync cursor |
| `crates/spaces` | atproto spaces client: credentials, signed reads |
| `crates/mailbody` | message bodies (MIME, HTML, Markdown) |
| `crates/fixtures` | synthetic mailboxes and `.eml` import |

## Building and testing

Everything runs inside the devenv shell (`just` recipes enter it when needed).

- `just test`, `just lint` (clippy with `-D warnings`, and a format check), `just fmt`.
- **Never pass `-p` to cargo.** One package resolves different dependency features than the
  workspace does, so reqwest, hyper, tokio and more rebuild from scratch and the prebuilt cache
  goes unused. Always use `--workspace` and narrow with target filters:
  - `CARGO_TARGET_DIR=target/check cargo test --workspace --test NAME`
  - `CARGO_TARGET_DIR=target/check cargo test --workspace --lib -- FILTER`
  - `CARGO_TARGET_DIR=target/check cargo clippy --workspace --all-targets -- -D warnings`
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
