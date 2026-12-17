#!/usr/bin/env bash
# Start Orca for the listening pass (`just orca`, from the devenv shell).
#
# nixpkgs' Orca carries speech-dispatcher's library only: with no daemon
# running it tries to spawn one from a package with no binary, and stays
# silent. So run the full speech-dispatcher (with eSpeak) ourselves, pointed
# at its own config and modules (it looks in /etc otherwise), on a socket of
# its own that SPEECHD_ADDRESS hands to Orca. Nothing is shared with a
# speech-dispatcher the desktop may run.
set -euo pipefail

sd=$(dirname "$(dirname "$(command -v speech-dispatcher)")")
dir="${XDG_RUNTIME_DIR:-/tmp}/narwhal-speechd"
sock="$dir/speechd.sock"
pid="$dir/speechd.pid"
mkdir -p "$dir"
export SPEECHD_ADDRESS="unix_socket:$sock"

if [ -S "$sock" ] && [ -f "$pid" ] && kill -0 "$(cat "$pid")" 2>/dev/null; then
    echo "speech-dispatcher: running (pid $(cat "$pid"))"
else
    rm -f "$sock" "$pid"
    speech-dispatcher --run-daemon \
        --socket-path "$sock" \
        --pid-file "$pid" \
        --log-dir "$dir" \
        --config-dir "$sd/etc/speech-dispatcher" \
        --module-dir "$sd/libexec/speech-dispatcher-modules"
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

# Speech alone, without Orca: `SPEECHD_ADDRESS=unix_socket:$sock spd-say hello`.
exec orca --replace "$@"
