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
        # Crates from crates.io are checked against Cargo.lock, so adding one
        # needs no change here. Crates taken from git need a hash per repository;
        # update these only when GPUI's pinned commit changes.
        cargoLock = {
          lockFile = ./Cargo.lock;
          outputHashes = {
            "collections-0.1.0" = "sha256-TzA5R3M/BPkcUOeT3abf2xH1qqIgzVgA+iK8ScDcnII="; # zed (GPUI)
            "naga-30.0.0" = "sha256-OqPeK1cr3OSZgIl+F3GMuXWz31PxFoOO0u4INN9GmgM="; # wgpu
            "oo7-0.6.0" = "sha256-QXblWsnq+graWOSW0iA8pUzpwizDLi/kOSWDdSQVZ/0=";
            "zed-font-kit-0.14.1-zed" = "sha256-KXygi0olNQi5yM8eaJVykNDtbPMDjT+cWPBF8UrtXR4=";
          };
        };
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
