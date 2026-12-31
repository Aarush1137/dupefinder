{
  description = "Find duplicate files fast — report-only, never deletes";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  outputs = { self, nixpkgs }: let
    systems = [ "x86_64-linux" "aarch64-linux" "x86_64-darwin" "aarch64-darwin" ];
    forAll = nixpkgs.lib.genAttrs systems;
  in {
    packages = forAll (system: let pkgs = nixpkgs.legacyPackages.${system}; in {
      default = pkgs.rustPlatform.buildRustPackage {
        pname = "dupefinder"; version = "0.2.0"; src = self;
        cargoLock.lockFile = ./Cargo.lock;
        meta = with pkgs.lib; { description = "Find duplicate files fast — report-only, never deletes"; license = licenses.mit; mainProgram = "dupefinder"; };
      };
    });
  };
}
