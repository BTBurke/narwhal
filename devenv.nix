{ pkgs, lib, config, ... }:

# devkit (imported in devenv.yaml) already provides bug, secrets,
# local-code-review, and jujutsu, so don't repeat those here.
let
  # Libraries gpui loads at runtime on Linux (wgpu/Vulkan renderer, Wayland
  # and X11 windowing, keyboard handling, fonts).
  linuxRuntimeLibs = with pkgs; [
    vulkan-loader
    wayland
    libxkbcommon
    libx11
    libxcursor
    libxrandr
    libxi
    libxcb
    fontconfig
    freetype
  ];

  # Screen-reader testing on Linux (the pre-release a11y gate, `just a11y-*`).
  # gpui reports its tree through AccessKit to AT-SPI on the session's a11y bus.
  a11yTools = with pkgs; [
    at-spi2-core # libatspi, its typelib, and the a11y bus if the desktop lacks one
    (python3.withPackages (ps: [ ps.pygobject3 ])) # scripts/a11y-tree.py
    orca # the screen reader itself, for the manual listening pass
    # Orca's own speech-dispatcher is the library only, with no daemon to
    # spawn; `just orca` starts this one before Orca. Lean: eSpeak (without
    # the MBROLA voices) through PulseAudio, which PipeWire provides. The
    # stock package brings 1.4 GiB (PipeWire, GStreamer, ffmpeg, MBROLA) and
    # had a laptop building for half an hour; this compiles espeak-ng and
    # speech-dispatcher (a minute or two) and downloads the rest.
    (speechd.override {
      espeak = espeak-ng.override { mbrolaSupport = false; };
      withFlite = false;
      withPico = false;
      withLibao = false;
      withOss = false;
      withAlsa = false;
      withPipewire = false;
      withSystemd = false;
    })
    accerciser # GUI inspector for the AT-SPI tree
    xdotool # `just a11y-check` opens the palette under X11
  ];
in
{
  languages.rust = {
    enable = true;
    channel = "stable";
    components = [ "rustc" "cargo" "clippy" "rustfmt" "rust-analyzer" "rust-src" ];
    # The deployed server is a static musl binary (scripts/deploy-alpha.sh):
    # it runs on any Linux host, not only one with Nix's glibc.
    targets = [ "x86_64-unknown-linux-musl" ];
  };

  packages = with pkgs; [
    just
    pkg-config
    openssl
    zstd
    # `just tunnel`: the sign-in server's stable public hostname for OAuth.
    cloudflared
  ] ++ lib.optionals stdenv.isLinux [
    # `just deploy-alpha`: zig is the C compiler and linker for the musl
    # build (ring and the bundled SQLite have C parts).
    cargo-zigbuild
    zig
  ] ++ lib.optionals stdenv.isLinux (linuxRuntimeLibs ++ [
    alsa-lib
    clang
    mold
    # Vulkan drivers built against Nix's glibc. A Nix-built binary can't load
    # the distro's Mesa drivers (they live in /usr/lib, which Nix's loader
    # doesn't search); the Vulkan loader finds these through XDG_DATA_DIRS.
    mesa
  ] ++ a11yTools);

  # Dev ports come from the workspace's slot, so a second jj workspace
  # (devkit `workspace add`) runs its own server without colliding.
  devkit.workspace.slots.enable = true;

  # OpenCode subagents for small, well-specified tasks (devkit `delegate`).
  # The check is `just test`. A fresh task workspace builds gpui from scratch
  # (~20 min), so rounds get longer than the default 20m. cargo's registry
  # isn't one of delegate's shared caches: bind ~/.cargo so crates aren't
  # downloaded again per task.
  devkit.delegate = {
    enable = true;
    timeout = "60m";
    sandbox.extraArgs =
      let cargoHome = "${builtins.getEnv "HOME"}/.cargo";
      in lib.optionals (builtins.getEnv "HOME" != "") [ "--bind" cargoHome cargoHome ];
  };

  env = {
    # The sign-in server (crates/server, `just server`).
    MAIL_SERVER_PORT = toString (config.devkit.workspace.port 8787);
    # Recorded data from real accounts: gitignored, so only the main checkout
    # has it. Workspaces (../narwhal-NAME, delegate tasks) read it from there.
    MAIL_TESTDATA = "${dirOf config.devenv.root}/narwhal/testdata";
  } // lib.optionalAttrs pkgs.stdenv.isLinux {
    LD_LIBRARY_PATH = lib.makeLibraryPath linuxRuntimeLibs;
    # Lets scripts/a11y-tree.py load Atspi through GObject introspection.
    GI_TYPELIB_PATH = lib.makeSearchPath "lib/girepository-1.0" [
      pkgs.at-spi2-core
      pkgs.glib
      pkgs.gobject-introspection
    ];
  };
}
