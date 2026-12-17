#!/usr/bin/env bash
# Install Narwhal for this user into ~/.local (no root). `./install.sh
# --uninstall` removes it again; your mail store and sign-in stay.
# `--menu-only` writes only the icon and menu entry: the app's updater runs it
# after replacing the binary itself.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
bin=$HOME/.local/bin
apps=${XDG_DATA_HOME:-$HOME/.local/share}/applications
icons=${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/256x256/apps

if [ "${1:-}" = --uninstall ]; then
    rm -f "$bin/narwhal" "$apps/at.narwhal.Narwhal.desktop" "$icons/at.narwhal.Narwhal.png"
    echo "Narwhal removed."
    exit 0
fi

say() { printf 'narwhal: %s\n' "$*" >&2; }

# The commands to install this distribution's packages, or nothing.
packages() { # DEBIAN FEDORA ARCH
    # shellcheck source=/dev/null
    case " $(. /etc/os-release 2>/dev/null && echo "${ID:-} ${ID_LIKE:-}") " in
        *" debian "* | *" ubuntu "*) echo "sudo apt install $1" ;;
        *" fedora "* | *" rhel "*) echo "sudo dnf install $2" ;;
        *" arch "*) echo "sudo pacman -S $3" ;;
    esac
}

# Stop if the binary can't start here, and say what it lacks.
check_starts() {
    # The glibc of the release build (.github/workflows/release.yml).
    local need=2.35 have missing hint
    have=$(getconf GNU_LIBC_VERSION 2>/dev/null | cut -d' ' -f2) || true
    if [ -z "$have" ]; then
        say "this system doesn't use glibc (Alpine, for one, uses musl), and this build needs it. Not installing."
        exit 1
    fi
    if [ "$(printf '%s\n' "$need" "$have" | sort -V | head -1)" != "$need" ]; then
        say "this system has glibc $have, and Narwhal needs $need or newer. Not installing."
        say "glibc comes with the system: Ubuntu 22.04, Debian 12 and Fedora 36, or later, have a new enough one."
        exit 1
    fi
    "$here/narwhal" --version >/dev/null 2>&1 && return
    say "Narwhal can't start on this system. Not installing."
    missing=$(ldd "$here/narwhal" 2>/dev/null | awk '/not found/ { print $1 }' | sort -u | paste -sd' ') || true
    if [ -n "$missing" ]; then
        say "missing libraries: $missing"
        hint=$(packages "libxcb1 libxkbcommon0 libxkbcommon-x11-0" "libxcb libxkbcommon libxkbcommon-x11" "libxcb libxkbcommon libxkbcommon-x11")
        [ -z "$hint" ] || say "try: $hint"
    else
        "$here/narwhal" --version >&2 || true
    fi
    exit 1
}

# Warn when there is no Vulkan driver: Narwhal installs, but can't open its
# window until there is one.
check_vulkan() {
    local dirs dir found='' hint
    IFS=: read -ra dirs <<< "${XDG_DATA_HOME:-$HOME/.local/share}:${XDG_DATA_DIRS:-/usr/local/share}:/usr/share:/etc"
    for dir in "${dirs[@]}"; do
        if compgen -G "$dir/vulkan/icd.d/*.json" >/dev/null; then found=1; fi
    done
    if [ -n "$found" ] && PATH=$PATH:/usr/sbin:/sbin ldconfig -p 2>/dev/null | grep -F libvulkan.so.1 >/dev/null; then
        return
    fi
    say "no Vulkan driver found. Narwhal needs one to open its window."
    hint=$(packages "libvulkan1 mesa-vulkan-drivers" "vulkan-loader mesa-vulkan-drivers" "vulkan-icd-loader vulkan-radeon   (or vulkan-intel)")
    [ -z "$hint" ] || say "for AMD and Intel graphics: $hint"
    say "for NVIDIA, install the NVIDIA driver. More: https://narwhal.at/docs/install/#if-narwhal-doesnt-start-on-linux"
}

[ "${1:-}" = --menu-only ] || check_starts
[ "${1:-}" = --menu-only ] || install -Dm 0755 "$here/narwhal" "$bin/narwhal"
install -Dm 0644 "$here/at.narwhal.Narwhal.png" "$icons/at.narwhal.Narwhal.png"
# The menu entry runs the installed binary by its full path, so it works
# even where ~/.local/bin isn't on the launcher's PATH.
mkdir -p "$apps"
sed "s|^Exec=narwhal|Exec=$bin/narwhal|" "$here/at.narwhal.Narwhal.desktop" > "$apps/at.narwhal.Narwhal.desktop"
command -v update-desktop-database >/dev/null && update-desktop-database "$apps" 2>/dev/null || true
echo "Narwhal installed: $bin/narwhal, and in your app menu."
[ "${1:-}" = --menu-only ] || check_vulkan
