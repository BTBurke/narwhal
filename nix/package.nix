{
  lib,
  rustPlatform,
  makeWrapper,
  pkg-config,
  librsvg,
  fontconfig,
  freetype,
  libx11,
  libxcb,
  libxcursor,
  libxi,
  libxkbcommon,
  libxrandr,
  mesa,
  vulkan-loader,
  wayland,
  # The commit, for the version the app reports.
  rev ? "unknown",
}:

let
  root = ../.;

  # What gpui opens by name at run time, as in devenv.nix.
  runtimeLibs = [
    fontconfig
    freetype
    libx11
    libxcb
    libxcursor
    libxi
    libxkbcommon
    libxrandr
    vulkan-loader
    wayland
  ];
in
rustPlatform.buildRustPackage {
  pname = "narwhal";
  version = "${(lib.importTOML (root + "/Cargo.toml")).workspace.package.version}-${rev}";

  # Only what the build reads. Not .cargo/config.toml: its clang and mold are for development.
  src = lib.fileset.toSource {
    inherit root;
    fileset = lib.fileset.unions [
      (root + "/Cargo.toml")
      (root + "/Cargo.lock")
      (root + "/LICENSE")
      (root + "/crates")
      (root + "/brand/narwhal-app-icon.svg")
      (root + "/scripts/package/at.narwhal.Narwhal.desktop")
    ];
  };

  cargoLock.lockFile = root + "/Cargo.lock";
  cargoBuildFlags = [ "-p" "narwhal" ];

  # `just test` runs the tests; here they would build the whole workspace again.
  doCheck = false;

  nativeBuildInputs = [
    librsvg
    makeWrapper
    pkg-config
  ];
  buildInputs = runtimeLibs;

  env = {
    NARWHAL_DEFAULT_SERVER = "https://mail.narwhal.at";
    # Deliberately not a release version: this copy is updated with Nix, so the
    # app must not offer its own updates (crates/narwhal/src/build_info.rs).
    NARWHAL_VERSION = "nix-${rev}";
  };

  # nixpkgs' Rust hook asks for the system's AWS-LC and SQLite. Compile the
  # crates' own copies, as the release builds do.
  preBuild = ''
    export AWS_LC_SYS_USE_SYSTEM=0 LIBSQLITE3_SYS_USE_PKG_CONFIG=0
  '';

  postInstall = ''
    install -Dm 0644 -t $out/share/applications scripts/package/at.narwhal.Narwhal.desktop
    mkdir -p $out/share/icons/hicolor/256x256/apps
    rsvg-convert -w 256 -h 256 brand/narwhal-app-icon.svg \
      -o $out/share/icons/hicolor/256x256/apps/at.narwhal.Narwhal.png
    install -Dm 0644 -t $out/share/licenses/narwhal LICENSE
  '';

  # In the binary rather than LD_LIBRARY_PATH, which the browser and other
  # programs Narwhal starts would inherit.
  #
  # NixOS has its Vulkan drivers in /run/opengl-driver. Elsewhere a Nix program
  # can't load the system's drivers (another glibc), so it gets Mesa's, which
  # cover AMD and Intel.
  postFixup = ''
    patchelf --add-rpath ${lib.makeLibraryPath runtimeLibs} $out/bin/narwhal
    wrapProgram $out/bin/narwhal --run '
      if [ ! -e /run/opengl-driver ]; then
        export XDG_DATA_DIRS="''${XDG_DATA_DIRS:-/usr/local/share:/usr/share}:${mesa}/share"
      fi'
  '';

  meta = {
    description = "Keyboard-driven email client for the Atmosphere";
    homepage = "https://narwhal.at";
    license = lib.licenses.gpl3Plus;
    mainProgram = "narwhal";
    platforms = lib.platforms.linux;
  };
}
