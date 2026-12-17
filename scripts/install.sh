#!/usr/bin/env bash
# Install the newest Narwhal alpha:
#
#   curl -fsSL https://narwhal.at/install.sh | bash
#
# Linux x86_64: unpacks the tarball and runs its install.sh (into ~/.local).
# macOS arm64: copies Narwhal.app from the .dmg into /Applications (or
# ~/Applications). Every download is checked against the release's SHA256SUMS,
# and that against our signature (the key is below).
#
#   NARWHAL_RELEASE=v0.1.0-alpha.1   a given release instead of the newest
#   ... | bash -s -- --uninstall     remove the app (your mail and sign-in stay)
#
# Builds come from https://narwhal.at/download/ (scripts/sync-release.sh puts
# them there; docs/deploying.md).

# Everything runs from main, on the last line: a download cut short runs nothing.
set -euo pipefail

downloads=${NARWHAL_DOWNLOADS:-https://narwhal.at/download}

# The public half of the release key (crates/update/release.pub.pem in the repository).
release_key='-----BEGIN PUBLIC KEY-----
MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEN4b8KCS5zS2Laf3mfccvSiY6OkUv
/PDe94QS/sVi4asEP1jedZiguiwGlZ9WBCo7NFdGRXiVUz5kVBK99ghOdg==
-----END PUBLIC KEY-----'

say() { printf 'narwhal: %s\n' "$*" >&2; }
die() { say "$*"; exit 1; }

platform() {
    case "$(uname -s)/$(uname -m)" in
        Linux/x86_64) echo linux-x86_64.tar.gz ;;
        Darwin/arm64) echo macos-arm64.dmg ;;
        Darwin/x86_64) die "the alpha is built for Apple Silicon only" ;;
        *) die "no alpha build for $(uname -s) $(uname -m); see $downloads/" ;;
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
    command -v openssl >/dev/null || die "needs openssl, to check the release's signature"
    local suffix release=${NARWHAL_RELEASE:-}
    suffix=$(platform)
    # The newest tag, so every download below is a versioned path that never
    # changes (and caches well); only LATEST itself is short-lived.
    if [ -z "$release" ]; then
        release=$(curl -fsSL "$downloads/LATEST") || die "could not reach $downloads/"
        release=$(printf '%s' "$release" | tr -d '[:space:]')
        [[ "$release" =~ ^v[0-9][0-9A-Za-z.+-]*$ ]] || die "$downloads/LATEST is not a release tag"
    fi
    # Global, not local: the EXIT trap runs after main has returned.
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT

    # SHA256SUMS names every file in the release, so it is also the index.
    curl -fsSL -o "$tmp/SHA256SUMS" "$downloads/$release/SHA256SUMS" \
        || die "no release $release at $downloads/"
    curl -fsSL -o "$tmp/SHA256SUMS.sig" "$downloads/$release/SHA256SUMS.sig" \
        || die "release $release is not signed: not installing"
    printf '%s\n' "$release_key" > "$tmp/release.pub.pem"
    openssl dgst -sha256 -verify "$tmp/release.pub.pem" -signature "$tmp/SHA256SUMS.sig" \
        "$tmp/SHA256SUMS" >/dev/null 2>&1 \
        || die "the signature of release $release is wrong: not installing"
    local want='' file=''
    read -r want file < <(grep -- "-$suffix\$" "$tmp/SHA256SUMS" | head -1) || true
    file=${file#\*}
    # The name carries the version, so a signed older release can't pass for this one.
    [ -n "$want" ] && [ "$file" = "narwhal-${release#v}-$suffix" ] || die "release $release has no $suffix build; see $downloads/"

    say "downloading $file ($release)"
    curl -fL --progress-bar -o "$tmp/$file" "$downloads/$release/$file"
    [ "$(sha256 "$tmp/$file")" = "$want" ] || die "checksum mismatch for $file: not installing"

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
    say "$file is installed. Run this again to update."
}

main "$@"
