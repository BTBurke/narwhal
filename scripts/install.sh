#!/usr/bin/env bash
# Install the newest Narwhal alpha from GitHub releases:
#
#   curl -fsSL https://mail.narwhal.at/install.sh | bash
#
# Linux x86_64: unpacks the tarball and runs its install.sh (into ~/.local).
# macOS arm64: copies Narwhal.app from the .dmg into /Applications (or
# ~/Applications). Every download is checked against the release's SHA256SUMS.
#
#   NARWHAL_RELEASE=v0.1.0-alpha.1   a given release instead of the newest
#   ... | bash -s -- --uninstall     remove the app (your mail and sign-in stay)
#
# Served by the alpha server (scripts/deploy-alpha.sh, docs/deploying.md).

# Everything runs from main, on the last line: a download cut short runs nothing.
set -euo pipefail

repo=BTBurke/narwhal
api=${NARWHAL_RELEASES_API:-https://api.github.com/repos/$repo/releases}

say() { printf 'narwhal: %s\n' "$*" >&2; }
die() { say "$*"; exit 1; }

platform() {
    case "$(uname -s)/$(uname -m)" in
        Linux/x86_64) echo linux-x86_64.tar.gz ;;
        Darwin/arm64) echo macos-arm64.dmg ;;
        Darwin/x86_64) die "the alpha is built for Apple Silicon only" ;;
        *) die "no alpha build for $(uname -s) $(uname -m); see https://github.com/$repo/releases" ;;
    esac
}

sha256() {
    if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1
    else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

uninstall() {
    case "$(uname -s)" in
        Linux)
            local data=${XDG_DATA_HOME:-$HOME/.local/share}
            rm -f "$HOME/.local/bin/narwhal" "$data/applications/at.narwhal.Narwhal.desktop" \
                "$data/icons/hicolor/256x256/apps/at.narwhal.Narwhal.png"
            ;;
        Darwin)
            rm -rf /Applications/Narwhal.app "$HOME/Applications/Narwhal.app"
            ;;
    esac
    say "removed. Your mail store and sign-in are still there; signing out in the app deletes them."
}

main() {
    if [ "${1:-}" = --uninstall ]; then uninstall; return; fi
    command -v curl >/dev/null || die "needs curl"
    local suffix
    suffix=$(platform)

    # The newest release, prereleases included (releases/latest skips them).
    local url="$api?per_page=1"
    if [ -n "${NARWHAL_RELEASE:-}" ]; then url=$api/tags/$NARWHAL_RELEASE; fi
    local json
    json=$(curl -fsSL -H 'Accept: application/vnd.github+json' "$url") \
        || die "could not ask GitHub for the release"
    local tag asset sums
    tag=$(printf '%s' "$json" | grep -o '"tag_name": *"[^"]*"' | head -1 | sed 's/.*"\([^"]*\)"$/\1/')
    asset=$(printf '%s' "$json" | grep -o '"browser_download_url": *"[^"]*"' | sed 's/.*"\([^"]*\)"$/\1/' | grep -- "-$suffix\$" | head -1 || true)
    sums=$(printf '%s' "$json" | grep -o '"browser_download_url": *"[^"]*/SHA256SUMS"' | sed 's/.*"\([^"]*\)"$/\1/' | head -1 || true)
    [ -n "$tag" ] && [ -n "$asset" ] && [ -n "$sums" ] \
        || die "the release has no $suffix build; see https://github.com/$repo/releases"

    local file
    # Global, not local: the EXIT trap runs after main has returned.
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    file=${asset##*/}
    say "downloading Narwhal $tag ($file)"
    curl -fL --progress-bar -o "$tmp/$file" "$asset"
    curl -fsSL -o "$tmp/SHA256SUMS" "$sums"
    local want got
    want=$(awk -v f="$file" '$2 == f || $2 == "*" f { print $1 }' "$tmp/SHA256SUMS")
    got=$(sha256 "$tmp/$file")
    [ -n "$want" ] && [ "$want" = "$got" ] || die "checksum mismatch for $file: not installing"

    case "$suffix" in
        *.tar.gz)
            tar -xzf "$tmp/$file" -C "$tmp"
            local dir
            dir=$(find "$tmp" -mindepth 1 -maxdepth 1 -type d -name 'narwhal-*' | head -1)
            [ -n "$dir" ] || die "the tarball has no narwhal folder"
            "$dir/install.sh"
            ;;
        *.dmg)
            local mount=$tmp/mount dest=/Applications
            [ -w "$dest" ] || { dest=$HOME/Applications; mkdir -p "$dest"; }
            hdiutil attach -nobrowse -readonly -quiet -mountpoint "$mount" "$tmp/$file"
            rm -rf "$dest/Narwhal.app"
            ditto "$mount/Narwhal.app" "$dest/Narwhal.app"
            hdiutil detach -quiet "$mount"
            # A curl download carries no quarantine flag, so Gatekeeper doesn't
            # stop the first launch; clear any left from an earlier .dmg install.
            xattr -dr com.apple.quarantine "$dest/Narwhal.app" 2>/dev/null || true
            say "installed $dest/Narwhal.app"
            ;;
    esac
    say "Narwhal $tag is installed. Run it again to update."
}

main "$@"
