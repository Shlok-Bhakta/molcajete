{
  description = "molcajete: a TV console home screen driven by game controllers";

  # Prebuilt by CI on every push to main (see .github/workflows/build.yml).
  nixConfig = {
    extra-substituters = [ "https://shlok-bhakta.github.io/molcajete" ];
    extra-trusted-public-keys = [ "molcajete.cache-1:1yyQtkRb/7f3TQ2hummCEyAftpUseAOz55xvBeHbzIo=" ];
  };

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    # GPUI tracks a specific Rust release, so the toolchain is pinned here
    # instead of following whatever nixpkgs ships.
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
      system = "x86_64-linux";
      pkgs = import nixpkgs {
        inherit system;
        overlays = [ rust-overlay.overlays.default ];
      };
      rust = pkgs.rust-bin.stable."1.100.0".default;
      rustPlatform = pkgs.makeRustPlatform {
        cargo = rust;
        rustc = rust;
      };

      buildTools = with pkgs; [
        pkg-config
        cmake
        perl
        protobuf
      ];
      # Linked at build time.
      libraries = with pkgs; [
        alsa-lib
        fontconfig
        freetype
        libxkbcommon
        openssl
        udev
        wayland
        zlib
      ];
      # Opened at run time by the Wayland and Vulkan loaders.
      runtimeLibraries = with pkgs; [
        libxkbcommon
        vulkan-loader
        wayland
      ];
    in
    {
      packages.${system}.default = rustPlatform.buildRustPackage {
        pname = "molcajete";
        version = "0.1.0";
        src = self;
        # One hash covers every dependency, including GPUI, which comes from
        # Zed's git repository. Only the pinned commit is fetched.
        cargoHash = "sha256-83DGskirCx0/XJaujYNyF/2s71I5kQ/uYT1Bg0aTiz0=";
        nativeBuildInputs = buildTools ++ [
          rustPlatform.bindgenHook
          pkgs.makeWrapper
        ];
        buildInputs = libraries;
        postFixup = ''
          wrapProgram $out/bin/molcajete \
            --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath runtimeLibraries}
        '';
        meta = {
          description = "A TV console home screen driven by game controllers";
          homepage = "https://github.com/Shlok-Bhakta/molcajete";
          license = pkgs.lib.licenses.mit;
          mainProgram = "molcajete";
        };
      };

      devShells.${system}.default = pkgs.mkShell {
        packages = buildTools ++ [ rust ];
        buildInputs = libraries;
        LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath (libraries ++ runtimeLibraries);
        LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
      };
    };
}
