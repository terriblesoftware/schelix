{
  description = "schelix: SuperCollider for Helix (evaluation LSP + sclang-lsp)";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    # sclang-lsp needs a newer rustc than nixpkgs ships
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # 0.13.0 plus better completion matching, until jamiehodge/sclang-lsp#2
    # is merged: then back to "github:jamiehodge/sclang-lsp/<release>"
    sclang-lsp-src = {
      url = "github:terriblesoftware/sclang-lsp/completion-word-matching";
      flake = false;
    };
  };

  outputs = { self, nixpkgs, rust-overlay, sclang-lsp-src }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" "x86_64-darwin" "aarch64-darwin" ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f (import nixpkgs {
        inherit system;
        overlays = [ rust-overlay.overlays.default ];
      }));
      version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;
    in
    {
      packages = forAll (pkgs:
        let
          rustStable = pkgs.rust-bin.stable.latest.minimal;
          latestRustPlatform = pkgs.makeRustPlatform { cargo = rustStable; rustc = rustStable; };
        in
        rec {
          schelix = pkgs.rustPlatform.buildRustPackage {
            pname = "schelix";
            inherit version;
            src = pkgs.lib.cleanSource ./.;
            cargoLock.lockFile = ./Cargo.lock;
            meta = {
              description = "Evaluate SuperCollider code from Helix via a running sclang";
              license = pkgs.lib.licenses.gpl3Plus;
              mainProgram = "schelix";
            };
          };

          sclang-lsp = latestRustPlatform.buildRustPackage {
            pname = "sclang-lsp";
            version = "0.13.0-unstable";
            src = sclang-lsp-src;
            cargoLock.lockFile = "${sclang-lsp-src}/Cargo.lock";
            # finds the class library of the `sclang` on PATH (Nix store, Homebrew, /opt)
            patches = [ ./nix/patches/sclang-lsp-find-class-library-beside-sclang.patch ];
            cargoBuildFlags = [ "-p" "sclang-lsp" ];
            doCheck = false; # upstream's hermetic suite; run there
            meta = {
              description = "Language server for SuperCollider";
              homepage = "https://github.com/jamiehodge/sclang-lsp";
              license = pkgs.lib.licenses.gpl3Plus;
              mainProgram = "sclang-lsp";
            };
          };

          default = pkgs.symlinkJoin {
            name = "schelix-full";
            paths = [ schelix sclang-lsp ];
          };
        });

      # `nix flake check`: builds both and runs schelix's tests
      checks = forAll (pkgs: {
        inherit (self.packages.${pkgs.stdenv.hostPlatform.system}) schelix sclang-lsp;
      });

      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          packages = [
            (pkgs.rust-bin.stable.latest.default.override { extensions = [ "rust-src" "rust-analyzer" ]; })
            self.packages.${pkgs.stdenv.hostPlatform.system}.sclang-lsp
          ];
        };
      });
    };
}
