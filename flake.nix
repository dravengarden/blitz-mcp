{
  description = "Blitz MCP v2 four-language development environment";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { nixpkgs, ... }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in {
      devShells = forAll (pkgs:
        let
          # TypeScript 7 is the native Go compiler (formerly typescript-go).
          # This nixpkgs revision installs it as tsc; preserve the tsgo entrypoint.
          tsgo = pkgs.writeShellScriptBin "tsgo" ''
            exec ${pkgs.typescript_7}/bin/tsc "$@"
          '';
          python = pkgs.python312.withPackages (ps: [
            ps.jsonschema
            ps.pyyaml
            ps.pytest
            ps.rfc3987
            ps.rfc3339-validator
            ps.uri-template
            ps.uritemplate
          ]);
        in {
          default = pkgs.mkShell {
            packages = with pkgs; [
              cargo rustc clippy rustfmt
              go golangci-lint
              nodejs_24 typescript_7 tsgo oxlint oxfmt
              python uv ruff basedpyright
              jq git
            ] ++ lib.optionals stdenv.hostPlatform.isLinux [ bubblewrap ];
            # Do not silently download a different toolchain.
            GOTOOLCHAIN = "local";
            UV_PYTHON_DOWNLOADS = "never";
          };
        });
    };
}
