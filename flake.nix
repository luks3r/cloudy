{
  description = "cloudy — personal backup and archive";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "aarch64-darwin"
        "x86_64-darwin"
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAll = f: nixpkgs.lib.genAttrs systems (s: f nixpkgs.legacyPackages.${s});
    in
    {
      packages = forAll (pkgs: {
        default = pkgs.rustPlatform.buildRustPackage {
          pname = "cloudy";
          version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;
          # Only Rust inputs: doc edits don't trigger rebuilds.
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./clippy.toml
              ./crates
              ./examples
            ];
          };
          cargoLock.lockFile = ./Cargo.lock;
          nativeBuildInputs = [ pkgs.makeWrapper ];
          # Adapter tests drive real rclone and restic against `:local:` remotes.
          nativeCheckInputs = [
            pkgs.rclone
            pkgs.restic
          ];
          # restic needs a writable cache dir.
          preCheck = "export HOME=$TMPDIR";
          postInstall = ''
            wrapProgram $out/bin/cloudy --prefix PATH : ${
              pkgs.lib.makeBinPath [
                pkgs.restic
                pkgs.rclone
                pkgs.fzf # backup restore
              ]
            }
          '';
          meta.mainProgram = "cloudy";
        };
      });

      # `nix flake check`: the build (with its tests) plus clippy with the
      # workspace lints, which hold the core's no-IO rule (ADR-0010).
      checks = forAll (
        pkgs:
        let
          cloudy = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
        in
        {
          default = cloudy;
          clippy = cloudy.overrideAttrs (old: {
            pname = "cloudy-clippy";
            nativeBuildInputs = old.nativeBuildInputs ++ [ pkgs.clippy ];
            buildPhase = "cargo clippy --workspace --all-targets --offline -- -D warnings";
            doCheck = false;
            installPhase = "touch $out";
            postInstall = "";
          });
        }
      );

      homeModules.default = import ./nix/module.nix { inherit self; };
      homeManagerModules = self.homeModules;

      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            rustc
            clippy
            rustfmt
            rust-analyzer
            restic
            rclone
          ];
        };
      });

      formatter = forAll (pkgs: pkgs.nixfmt-rfc-style);
    };
}
