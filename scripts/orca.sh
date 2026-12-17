#!/usr/bin/env bash
# Start Orca for the listening pass (`just orca`, from the devenv shell).
#
# nixpkgs' Orca carries speech-dispatcher's library only: when no daemon is
# running it tries to spawn one from a path with no binary, and says
# nothing. So start the full speech-dispatcher (with eSpeak) first, pointed
# at its own config and modules (it looks in /etc otherwise). Already
# running is fine.
set -uo pipefail
sd=$(dirname "$(dirname "$(command -v speech-dispatcher)")")
speech-dispatcher --spawn \
    --config-dir "$sd/etc/speech-dispatcher" \
    --module-dir "$sd/libexec/speech-dispatcher-modules" 2>/dev/null \
    || echo "speech-dispatcher: already running (or see spd-say -O)"
exec orca --replace "$@"
