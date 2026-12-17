#!/usr/bin/env bash
# Start Orca for the listening pass (`just orca`, from the devenv shell).
#
# nixpkgs' Orca carries speech-dispatcher's library only: with no daemon
# running it tries to spawn one from a package with no binary, and stays
# silent. So run a speech-dispatcher ourselves, on a socket of its own that
# SPEECHD_ADDRESS hands to Orca: the system's if it has one, else a lean
# build (scripts/speechd.nix, from the dev shell's nixpkgs), made the first
# time and kept by Nix after that. It isn't in the dev shell itself, so
# nobody else builds it.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
dir="${XDG_RUNTIME_DIR:-/tmp}/narwhal-speechd"
sock="$dir/speechd.sock"
pid="$dir/speechd.pid"
mkdir -p "$dir"
export SPEECHD_ADDRESS="unix_socket:$sock"

# The system's speech-dispatcher reads its own config; a Nix-built one has
# to be pointed at the config and modules in its package (it looks in /etc).
if command -v speech-dispatcher >/dev/null; then
    speechd=(speech-dispatcher)
else
    rev=$(python3 -c 'import json, sys; l = json.load(open(sys.argv[1])); n = l["nodes"]; print(n[n["root"]["inputs"]["nixpkgs"]]["locked"]["rev"])' "$root/devenv.lock")
    echo "No speech-dispatcher on this system: building a lean one (first time only)…"
    sd=$(nix build --no-link --print-out-paths --impure --expr "
        import $root/scripts/speechd.nix {
          pkgs = (builtins.getFlake \"github:cachix/devenv-nixpkgs/$rev\").legacyPackages.\${builtins.currentSystem};
        }")
    speechd=("$sd/bin/speech-dispatcher"
        --config-dir "$sd/etc/speech-dispatcher"
        --module-dir "$sd/libexec/speech-dispatcher-modules")
fi

if [ -S "$sock" ] && [ -f "$pid" ] && kill -0 "$(cat "$pid")" 2>/dev/null; then
    echo "speech-dispatcher: running (pid $(cat "$pid"))"
else
    rm -f "$sock" "$pid"
    "${speechd[@]}" --run-daemon \
        --socket-path "$sock" \
        --pid-file "$pid" \
        --log-dir "$dir"
    for _ in $(seq 50); do
        [ -S "$sock" ] && break
        sleep 0.1
    done
    if [ ! -S "$sock" ]; then
        echo "speech-dispatcher didn't start; its log, $dir/speech-dispatcher.log:" >&2
        tail -n 20 "$dir/speech-dispatcher.log" >&2 || true
        exit 1
    fi
    echo "speech-dispatcher: started (pid $(cat "$pid"), socket $sock)"
fi

# Speech alone, without Orca: `SPEECHD_ADDRESS=unix_socket:$sock spd-say hello`
# (spd-say is in the system's speech-dispatcher, or the built one's bin/).
exec orca --replace "$@"
