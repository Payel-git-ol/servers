{
  description = "servers SSH command-line helper";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";

  outputs =
    { nixpkgs, ... }:
    let
      inherit (nixpkgs.lib) genAttrs;
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
    in
    {
      packages = genAttrs systems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          inherit (pkgs.lib) fileset makeBinPath;
          manifest = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package;
          servers = pkgs.rustPlatform.buildRustPackage {
            pname = manifest.name;
            inherit (manifest) version;

            src = fileset.toSource {
              root = ./.;
              fileset = fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                ./install.sh
                ./src
                ./skills
                ./tests
              ];
            };
            cargoLock.lockFile = ./Cargo.lock;

            nativeBuildInputs = [ pkgs.makeWrapper ];
            nativeCheckInputs = [ pkgs.openssh ];

            postInstall = ''
              wrapProgram "$out/bin/servers" \
                --suffix PATH : ${makeBinPath [ pkgs.openssh ]}
            '';

            meta = {
              inherit (manifest) description;
              homepage = "https://github.com/Payel-git-ol/servers";
              mainProgram = "servers";
              platforms = systems;
            };
          };
        in
        {
          inherit servers;
          default = servers;
        }
      );
    };
}
