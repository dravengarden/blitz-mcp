{
  description = "Blitz MCP development shell and runtime packages";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      # workerd is not packaged in nixpkgs; pin Cloudflare's release binary.
      workerd = pkgs: pkgs.stdenv.mkDerivation rec {
        pname = "workerd";
        version = "1.20261129.1";
        src = pkgs.fetchurl {
          url = "https://registry.npmjs.org/@cloudflare/workerd-linux-64/-/workerd-linux-64-${version}.tgz";
          hash = "sha256-5HSiPR40BaaEW4LnXtNAtMwSmJRv4sE313jzeYsfa0E=";
        };
        nativeBuildInputs = [ pkgs.autoPatchelfHook ];
        buildInputs = [ pkgs.stdenv.cc.cc.lib ];
        sourceRoot = "package";
        installPhase = "install -Dm755 bin/workerd $out/bin/workerd";
      };
      blitzSupervisor = pkgs: pkgs.pkgsStatic.rustPlatform.buildRustPackage {
        pname = "blitz-supervisor";
        version = "0.1.0";
        src = pkgs.lib.fileset.toSource {
          root = ./.;
          fileset = pkgs.lib.fileset.unions [ ./Cargo.toml ./Cargo.lock ./crates ];
        };
        cargoLock.lockFile = ./Cargo.lock;
        cargoBuildFlags = [ "-p" "blitz-sandbox" "--bin" "blitz-supervisor" ];
        doCheck = false;
      };
    in {
      packages = nixpkgs.lib.genAttrs [ "x86_64-linux" ] (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          w = workerd pkgs;
          sup = blitzSupervisor pkgs;
        in {
          workerd = w;
          benchmark-chromium = pkgs.chromium;
          blitz-supervisor = sup;
          blitz-runtime = pkgs.symlinkJoin {
            name = "blitz-runtime";
            paths = [ sup w pkgs.esbuild pkgs.bubblewrap ];
          };
        });
      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          packages = [ pkgs.cargo pkgs.rustc pkgs.clippy pkgs.rustfmt pkgs.python3 ]
            ++ pkgs.lib.optionals (pkgs.stdenv.hostPlatform.system == "x86_64-linux")
              [ (workerd pkgs) pkgs.bubblewrap pkgs.esbuild ];
        };
      });
    };
}
