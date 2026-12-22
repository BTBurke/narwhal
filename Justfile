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

# Run the sign-in server on this workspace's dev port (MAIL_SERVER_PORT)
server *ARGS:
    {{in_shell}} cargo run -p narwhal-server -- {{ARGS}}

# Expose the server at its public hostname through a cloudflared named tunnel
# (set up once; see docs/signing-in.md "Development")
tunnel NAME:
    {{in_shell}} sh -c 'command -v cloudflared >/dev/null || { echo "cloudflared is not installed: run this inside the devenv shell"; exit 1; }; exec cloudflared tunnel run --url "http://127.0.0.1:$MAIL_SERVER_PORT" "{{NAME}}"'

# Build the server (static musl) and install it on the alpha VPS; docs/deploying.md
deploy-alpha *ARGS:
    {{in_shell}} scripts/deploy-alpha.sh {{ARGS}}

# Build the docs site (site/) into site/dist; narwhal.at/docs
docs:
    {{in_shell}} sh -c 'cd site && pnpm install --frozen-lockfile && ASTRO_TELEMETRY_DISABLED=1 pnpm build'

# Serve the docs site locally, reloading on edits
docs-dev *ARGS:
    {{in_shell}} sh -c 'cd site && pnpm install --frozen-lockfile && ASTRO_TELEMETRY_DISABLED=1 pnpm dev "$@"' -- {{ARGS}}

# Build the docs site and put it on the alpha VPS as narwhal.at/docs
deploy-docs: docs
    scripts/deploy-docs.sh

# Push main to the GitHub mirror (BTBurke/narwhal), where releases are built
mirror:
    {{in_shell}} secrets exec -- scripts/mirror.sh

# Release step 1: build tangled's main on GitHub as VERSION, no tag (docs/deploying.md)
release-check VERSION:
    {{in_shell}} secrets exec -- scripts/release-check.sh {{VERSION}}

# Release step 2: tag the checked commit; GitHub drafts a release from the check's packages
release-tag VERSION:
    {{in_shell}} secrets exec -- scripts/release-tag.sh {{VERSION}}

# Take back release-tag (draft and tag) before the version is published
release-untag VERSION:
    {{in_shell}} secrets exec -- scripts/release-untag.sh {{VERSION}}

# Release step 3, the manual gate: sign the draft and publish it on narwhal.at (spends the version)
release-publish VERSION *ARGS:
    {{in_shell}} secrets exec -- scripts/release-publish.sh {{VERSION}} {{ARGS}}

# Build the docs and assemble the site Worker's static files in target/site-www
site-build: docs
    scripts/site-build.sh

# Deploy the narwhal.at site Worker (cloudflare/site) and check what it serves
site-deploy: site-build
    {{in_shell}} secrets exec -- scripts/site-deploy.sh

# Serve the site Worker locally (local R2 in target/wrangler-state)
site-dev: site-build
    {{in_shell}} sh -c 'cd cloudflare/site && WRANGLER_SEND_METRICS=false wrangler dev --local --persist-to ../../target/wrangler-state'

# Test the install service Worker (cloudflare/clients) in workerd, with D1
clients-test:
    {{in_shell}} sh -c 'cd cloudflare/clients && pnpm install --frozen-lockfile && pnpm test'

# Show what Workers Logs stored for the install service in the last HOURS hours
clients-logs HOURS="1":
    {{in_shell}} secrets exec -- scripts/clients-logs.sh {{HOURS}}

# Durable Object usage by hour: requests, websocket messages, active time (hibernation).
clients-usage HOURS="24":
    {{in_shell}} secrets exec -- scripts/clients-usage.sh {{HOURS}}

# List the reports installs sent in the last DAYS days (docs/reports.md)
reports DAYS="14":
    {{in_shell}} secrets exec -- scripts/reports.sh list {{DAYS}}

# Download one report into reports/ and summarize it (ID or its start)
report ID:
    {{in_shell}} secrets exec -- scripts/reports.sh get {{ID}}

# Deploy the install service (cloudflare/clients) and check what it serves
clients-deploy: clients-test
    {{in_shell}} secrets exec -- scripts/clients-deploy.sh

# One-time: copy the releases the VPS serves into R2 (before the cut-over)
r2-import *TAGS:
    {{in_shell}} secrets exec -- scripts/r2-import.sh {{TAGS}}

# Copy a built release (vX) from the GitHub mirror to narwhal.at/download
sync-release TAG *ARGS:
    scripts/sync-release.sh {{TAG}} {{ARGS}}

# Build and run an optimised build (MAIL_LIST_TIMING=1 logs scroll timing),
# with the dev build's state, not the installed app's
release *ARGS:
    NARWHAL_HOME="${NARWHAL_HOME:-{{justfile_directory()}}/.dev-home}" {{in_shell}} cargo run --release -p narwhal -- {{ARGS}}

# Wipe this checkout's dev state (.dev-home): config, accounts, logs, secrets
dev-reset:
    rm -rf "{{justfile_directory()}}/.dev-home"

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
    {{in_shell}} scripts/orca.sh

# Browse the accessible tree in a GUI
accerciser:
    {{in_shell}} accerciser

# Print the reader view (Markdown) of .eml files; add --summary for stats only
[positional-arguments]
eml *ARGS:
    {{in_shell}} cargo run -q -p mailbody --example dump -- "$@"

# Runs on your machine, outside the dev shell: needs wl-paste (Wayland) or
# xclip (X11), and fly. Extra args go to `fly sprites file push`. Prints the
# path on the sprite, /home/sprite/screenshots/shot-<time>.png, to hand to an
# agent there.
# Push the clipboard's screenshot to the sprite and print its path there
[positional-arguments]
shot *ARGS:
    #!/usr/bin/env bash
    set -euo pipefail
    tmp=$(mktemp --suffix=.png)
    trap 'rm -f "$tmp"' EXIT
    if command -v wl-paste >/dev/null && [ -n "${WAYLAND_DISPLAY:-}" ]; then
        wl-paste --type image/png > "$tmp" 2>/dev/null || { echo "shot: no PNG image on the clipboard" >&2; exit 1; }
    elif command -v xclip >/dev/null && [ -n "${DISPLAY:-}" ]; then
        xclip -selection clipboard -target image/png -out > "$tmp" 2>/dev/null || { echo "shot: no PNG image on the clipboard" >&2; exit 1; }
    else
        echo "shot: needs wl-paste (wl-clipboard) on Wayland or xclip on X11" >&2; exit 1
    fi
    [ -s "$tmp" ] || { echo "shot: the clipboard image is empty" >&2; exit 1; }
    remote="/home/sprite/screenshots/shot-$(date +%Y%m%d-%H%M%S).png"
    fly sprites file push "$@" -p "$tmp" "$remote"
    echo "$remote"

# Runs on your machine, outside the dev shell: needs fly and jq. Starts the
# sprite and Claude in it, or reattaches to the Claude session already running
# there, so the sprite has only one. When the tunnel drops, it reattaches; when
# Claude exits (/exit), it stops the sprite. Ctrl+\ detaches, then Ctrl-C
# during the reattach countdown leaves Claude and the sprite running.
# Work in Claude on the sprite, reattaching when the tunnel drops
remote-dev SPRITE="narwhal":
    #!/usr/bin/env bash
    set -uo pipefail
    sprite="{{SPRITE}}"
    cmd="fish -lc claude"
    # Prints the oldest Claude session's ID, or nothing when none is running.
    # Fails (without printing) when the sprite can't be reached, which must not
    # be taken for "Claude has exited".
    claude_session() {
        local json
        json=$(fly sprites sessions list -s "$sprite" --json) || return 1
        jq -r --arg c "$cmd" 'map(select(.command == $c)) | sort_by(.created) | .[0].id // empty' <<<"$json"
    }
    fly sprites start "$sprite" >/dev/null || { echo "remote-dev: could not start $sprite" >&2; exit 1; }
    if id=$(claude_session) && [ -z "$id" ]; then
        fly sprites exec -s "$sprite" --tty --dir /home/sprite/narwhal -- $cmd
    fi
    while :; do
        sleep 1
        if ! id=$(claude_session); then
            echo "remote-dev: can't reach $sprite; retrying in 5s (Ctrl-C to give up)" >&2
            sleep 4
            continue
        fi
        [ -n "$id" ] || break
        echo "remote-dev: reattaching to $id in 3s (Ctrl-C to leave it running)" >&2
        sleep 3
        fly sprites sessions attach -s "$sprite" "$id"
    done
    echo "remote-dev: Claude has exited; stopping $sprite" >&2
    fly sprites stop "$sprite"
