# `nix run git+https://tangled.org/rtw.run/narwhal`: the app, built from source
# (docs/deploying.md, "The Nix flake"). Development uses devenv instead.
{
  description = "Narwhal, a keyboard-driven Atmosphere email client";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    # gpui needs a newer Rust than nixpkgs has. devenv.yaml uses this too.
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
    }:
    let
      # The platforms this has been built and started on.
      systems = [ "x86_64-linux" ];
      eachSystem =
        make: nixpkgs.lib.genAttrs systems (system: make nixpkgs.legacyPackages.${system});
    in
    {
      packages = eachSystem (
        pkgs:
        let
          rust = (rust-overlay.lib.mkRustBin { } pkgs).stable.latest.minimal;
        in
        rec {
          narwhal = pkgs.callPackage ./nix/package.nix {
            rustPlatform = pkgs.makeRustPlatform {
              cargo = rust;
              rustc = rust;
            };
            rev = self.shortRev or self.dirtyShortRev or "unknown";
          };
          default = narwhal;
        }
      );

      overlays.default = _final: prev: {
        narwhal = self.packages.${prev.stdenv.hostPlatform.system}.default;
      };
    };
}
