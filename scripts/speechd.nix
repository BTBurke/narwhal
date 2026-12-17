# A lean speech-dispatcher for `just orca`, built only when the system has
# none (scripts/orca.sh). Orca's own carries the library only, with no
# daemon. The stock package brings 1.4 GiB (PipeWire, GStreamer, ffmpeg,
# 650 MB of MBROLA voices); this is eSpeak without MBROLA, through
# PulseAudio (which PipeWire provides).
{ pkgs }:
pkgs.speechd.override {
  espeak = pkgs.espeak-ng.override { mbrolaSupport = false; };
  withFlite = false;
  withPico = false;
  withLibao = false;
  withOss = false;
  withAlsa = false;
  withPipewire = false;
  withSystemd = false;
}
