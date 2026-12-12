# Entry point for the dev environment. Recipes run inside the devenv shell;
# from outside it (no direnv) they re-enter it with `devenv shell`.

in_shell := if env("DEVENV_ROOT", "") == "" { "devenv shell --" } else { "" }

# Tests, checks and clippy build crates under cargo's "test" profile. Sharing
# a target dir with `dev`/`release` makes them share build-script output
# (freetype-sys, fontconfig-sys), so every switch reruns those scripts and
# rebuilds gpui on top (~20 min here). They get their own dir instead.
check_dir := justfile_directory() / "target" / "check"

# List recipes
default:
    @just --list

# Build and run the app locally
dev *ARGS:
    {{in_shell}} cargo run -p narwhal -- {{ARGS}}

# Run the app with a comail account's mailbox loaded (dev only: password session)
comail HANDLE PASSWORD_FILE *ARGS:
    {{in_shell}} env MAIL_COMAIL_PASSWORD_FILE={{PASSWORD_FILE}} cargo run -p narwhal -- --comail {{HANDLE}} {{ARGS}}

# Run the sign-in server on this workspace's dev port (MAIL_SERVER_PORT)
server *ARGS:
    {{in_shell}} cargo run -p narwhal-server -- {{ARGS}}

# Expose the server at its public hostname through a cloudflared named tunnel
# (set up once; see docs/signing-in.md "Development")
tunnel NAME:
    {{in_shell}} sh -c 'command -v cloudflared >/dev/null || { echo "cloudflared is not installed: run this inside the devenv shell"; exit 1; }; exec cloudflared tunnel run --url "http://127.0.0.1:$MAIL_SERVER_PORT" "{{NAME}}"'

# Build and run an optimised build (MAIL_LIST_TIMING=1 logs scroll timing)
release *ARGS:
    {{in_shell}} cargo run --release -p narwhal -- {{ARGS}}

# Print the synthetic mailbox: folder tree, newest messages, one body
fixtures FOLDER="Inbox" SEED="24301":
    {{in_shell}} cargo run -q -p fixtures --example dump -- "{{FOLDER}}" {{SEED}}

# Build the workspace
build:
    {{in_shell}} cargo build --workspace

# Type-check without producing binaries
check:
    {{in_shell}} env CARGO_TARGET_DIR={{check_dir}} cargo check --workspace --all-targets

# Run the tests
test:
    {{in_shell}} env CARGO_TARGET_DIR={{check_dir}} cargo test --workspace

# Clippy (warnings are errors) and a formatting check
lint:
    {{in_shell}} env CARGO_TARGET_DIR={{check_dir}} cargo clippy --workspace --all-targets -- -D warnings
    {{in_shell}} cargo fmt --all --check

# Format the code
fmt:
    {{in_shell}} cargo fmt --all

# Remove build output
clean:
    {{in_shell}} cargo clean

# Sync the signed-in development account once, then print its record counts
[positional-arguments]
mail-sync *ARGS:
    {{in_shell}} env CARGO_TARGET_DIR={{check_dir}} cargo test --workspace --no-run --quiet
    {{check_dir}}/debug/mailsync sync "$@"

# Print the local store's record counts (never names, subjects or addresses)
[positional-arguments]
mail-counts *ARGS:
    {{in_shell}} env CARGO_TARGET_DIR={{check_dir}} cargo test --workspace --no-run --quiet
    {{check_dir}}/debug/mailsync counts "$@"

# Start a delegate task (spec on stdin) with a copy of this checkout's test build
# cache, so the task rebuilds only our crates, not gpui. Where the filesystem
# has reflinks (btrfs) the copy is instant and uses no disk until files
# diverge; elsewhere (a sprite) it's a plain copy, ~3.5 GB. Trial for a devkit option.
[positional-arguments]
delegate-start SLUG *ARGS:
    #!/usr/bin/env bash
    set -euo pipefail
    # Bring the cache up to date with this checkout first (seconds when warm).
    {{in_shell}} env CARGO_TARGET_DIR={{check_dir}} cargo test --workspace --no-run --quiet >&2
    # --no-preflight: start would run the check in the task's still-empty
    # target (a cold gpui build). The task's first round runs it warm instead.
    root=$({{in_shell}} delegate start "$@" --no-preflight | tail -n 1)
    mkdir -p "$root/target"
    cp -a --reflink=auto {{check_dir}} "$root/target/check"
    # The checkout gives every file a new mtime, so cargo would rebuild all our
    # crates. A file identical to ours gets our mtime: only crates whose files
    # really differ rebuild.
    here={{justfile_directory()}}
    cd "$root"
    jj file list --no-pager | while IFS= read -r f; do
        if [ -f "$here/$f" ] && cmp -s "$f" "$here/$f"; then touch -r "$here/$f" "$f"; fi
    done
    echo "$root"

# Run with themes read from crates/narwhal/themes, re-applied when a file changes
theme-dev *ARGS:
    MAIL_THEME_DIR={{justfile_directory()}}/crates/narwhal/themes {{in_shell}} cargo run -p narwhal -- {{ARGS}}

# Print what a running app exposes to screen readers (AT-SPI); --pid PID to pick one
a11y-dump *ARGS:
    {{in_shell}} python3 scripts/a11y-tree.py dump {{ARGS}}

# Pre-release gate: launch a release build, check roles/names per surface
a11y-check:
    {{in_shell}} cargo build --release -p narwhal
    {{in_shell}} python3 scripts/a11y-tree.py gate target/release/narwhal

# Screen-reader pass by ear: Orca (Insert+Space for its settings), quit with Insert+Q
orca:
    {{in_shell}} orca --replace

# Browse the accessible tree in a GUI
accerciser:
    {{in_shell}} accerciser

# Print the reader view (Markdown) of .eml files; add --summary for stats only
[positional-arguments]
eml *ARGS:
    {{in_shell}} cargo run -q -p mailbody --example dump -- "$@"
