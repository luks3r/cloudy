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
          version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version;
          # Only Rust inputs: doc edits don't trigger rebuilds.
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./src
              ./examples
            ];
          };
          cargoLock.lockFile = ./Cargo.lock;
          nativeBuildInputs = [ pkgs.makeWrapper ];
          # store tests drive real rclone against `:local:` remotes.
          nativeCheckInputs = [ pkgs.rclone ];
          postInstall = ''
            wrapProgram $out/bin/cloudy --prefix PATH : ${
              pkgs.lib.makeBinPath [
                pkgs.restic
                pkgs.rclone
              ]
            }
          '';
          meta.mainProgram = "cloudy";
        };
      });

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
