{
  description = "Terminal-native DAG workspace for parallel ACP AI coding agents";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
  };

  outputs = { self, nixpkgs }:
    let
      cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);
      supportedSystems = [ "x86_64-linux" "aarch64-linux" "x86_64-darwin" "aarch64-darwin" ];
      forAllSystems = nixpkgs.lib.genAttrs supportedSystems;
      pkgsFor = system: nixpkgs.legacyPackages.${system};
    in
    {
      packages = forAllSystems (system:
        let
          pkgs = pkgsFor system;
          grein = pkgs.rustPlatform.buildRustPackage {
            pname = "grein";
            version = cargoToml.workspace.package.version;
            src = pkgs.lib.fileset.toSource {
              root = ./.;
              fileset = pkgs.lib.fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                ./LICENSE
                ./crates
                ./flake.nix
                ./SPECIFICATION.md
                ./dist-workspace.toml
                ./.github/build-setup.yml
                ./.github/workflows/ci.yml
                ./.github/workflows/release.yml
                ./.github/workflows/demo.yml
              ];
            };
            cargoLock = {
              lockFile = ./Cargo.lock;
            };
            nativeBuildInputs = [ pkgs.pkg-config ];
            buildInputs = [ pkgs.sqlite ];
            nativeCheckInputs = [ pkgs.python3 pkgs.git ];
            doCheck = true;
            meta = {
              description = cargoToml.workspace.package.description;
              homepage = cargoToml.workspace.package.homepage;
              license = pkgs.lib.licenses.mit;
              mainProgram = "grein";
            };
          };
        in
        {
          default = grein;
          grein = grein;
        }
      );

      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = "${self.packages.${system}.default}/bin/grein";
          meta = {
            description = cargoToml.workspace.package.description;
          };
        };
      });

      checks = forAllSystems (system: {
        default = self.packages.${system}.default;
      });

      devShells = forAllSystems (system:
        let
          pkgs = pkgsFor system;
        in
        {
          default = pkgs.mkShell {
            nativeBuildInputs = [
              pkgs.rustc
              pkgs.cargo
              pkgs.rustfmt
              pkgs.clippy
              pkgs.pkg-config
              pkgs.sqlite
            ];
          };
        }
      );
    };
}
