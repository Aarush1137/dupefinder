{
  description = "Find duplicate files fast — keep one copy, trash the rest";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  outputs = { self, nixpkgs }: let
    systems = [ "x86_64-linux" "aarch64-linux" "x86_64-darwin" "aarch64-darwin" ];
    forAll = nixpkgs.lib.genAttrs systems;
  in {
    packages = forAll (system: let pkgs = nixpkgs.legacyPackages.${system}; in {
      default = pkgs.rustPlatform.buildRustPackage {
        pname = "dupefinder"; version = "0.4.0"; src = self;
        cargoLock.lockFile = ./Cargo.lock;
        # GUI (eframe/egui) system libraries on Linux.
        nativeBuildInputs = [ pkgs.pkg-config ];
        buildInputs = pkgs.lib.optionals pkgs.stdenv.isLinux [
          pkgs.wayland pkgs.libxkbcommon pkgs.libGL
          pkgs.xorg.libX11 pkgs.xorg.libXcursor pkgs.xorg.libXrandr pkgs.xorg.libXi
        ];
        meta = with pkgs.lib; { description = "Find duplicate files fast — keep one copy, trash the rest"; license = licenses.mit; mainProgram = "dupefinder"; };
      };
    });
  };
}
