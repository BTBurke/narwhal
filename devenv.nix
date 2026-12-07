{ pkgs, lib, ... }:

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
in
{
  languages.rust = {
    enable = true;
    channel = "stable";
    components = [ "rustc" "cargo" "clippy" "rustfmt" "rust-analyzer" "rust-src" ];
  };

  packages = with pkgs; [
    just
    pkg-config
    openssl
    zstd
  ] ++ lib.optionals stdenv.isLinux (linuxRuntimeLibs ++ [
    alsa-lib
    clang
    mold
    # Vulkan drivers built against Nix's glibc. A Nix-built binary can't load
    # the distro's Mesa drivers (they live in /usr/lib, which Nix's loader
    # doesn't search); the Vulkan loader finds these through XDG_DATA_DIRS.
    mesa
  ]);

  env = lib.optionalAttrs pkgs.stdenv.isLinux {
    LD_LIBRARY_PATH = lib.makeLibraryPath linuxRuntimeLibs;
  };
}
