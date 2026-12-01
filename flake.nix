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
    # Builds the dependencies as their own derivation, so CI only recompiles
    # GPUI and the other crates when Cargo.lock changes.
    crane.url = "github:ipetkov/crane";
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
      crane,
    }:
    let
      system = "x86_64-linux";
      pkgs = import nixpkgs {
        inherit system;
        overlays = [ rust-overlay.overlays.default ];
      };
      rust = pkgs.rust-bin.stable."1.100.0".default;
      craneLib = (crane.mkLib pkgs).overrideToolchain (_: rust);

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

      # Only what the compiler reads, so editing the README or CI does not
      # rebuild the package.
      src = pkgs.lib.fileset.toSource {
        root = ./.;
        fileset = pkgs.lib.fileset.unions [
          ./Cargo.toml
          ./Cargo.lock
          ./src
          ./assets
        ];
      };

      # Crates taken from git need a hash per repository; update these only when
      # GPUI's pinned commit changes. Crates from crates.io are checked against
      # Cargo.lock, so adding one needs no change here.
      cargoVendorDir = craneLib.vendorCargoDeps {
        inherit src;
        outputHashes = {
          "git+https://github.com/zed-industries/zed?rev=9fa23a0cf0d173f29afc19998b029855ba298326#9fa23a0cf0d173f29afc19998b029855ba298326" =
            "sha256-TzA5R3M/BPkcUOeT3abf2xH1qqIgzVgA+iK8ScDcnII="; # GPUI
          "git+https://github.com/gfx-rs/wgpu?rev=cddb2f5d80dc0009b2ef6767635140cacf90a007#cddb2f5d80dc0009b2ef6767635140cacf90a007" =
            "sha256-OqPeK1cr3OSZgIl+F3GMuXWz31PxFoOO0u4INN9GmgM=";
          "git+https://github.com/zed-industries/oo7?rev=731c1215edb6905876c6137ab300428c7b8d7c13#731c1215edb6905876c6137ab300428c7b8d7c13" =
            "sha256-QXblWsnq+graWOSW0iA8pUzpwizDLi/kOSWDdSQVZ/0=";
          "git+https://github.com/zed-industries/font-kit?rev=94b0f28166665e8fd2f53ff6d268a14955c82269#94b0f28166665e8fd2f53ff6d268a14955c82269" =
            "sha256-KXygi0olNQi5yM8eaJVykNDtbPMDjT+cWPBF8UrtXR4=";
        };
      };

      commonArgs = {
        inherit src cargoVendorDir;
        pname = "molcajete";
        version = "0.1.0";
        strictDeps = true;
        # Source paths of dependencies end up in panic messages. Rewriting them
        # while compiling keeps the vendored sources out of the package's
        # closure without crane's slow scan of the finished binary.
        CARGO_BUILD_RUSTFLAGS = "--remap-path-prefix=${cargoVendorDir}=/vendor";
        nativeBuildInputs = buildTools ++ [ pkgs.rustPlatform.bindgenHook ];
        buildInputs = libraries;
      };

      # Every dependency, compiled for the build, the tests (which run in the
      # package's check phase) and clippy (`cargo check` output). Its inputs
      # are only Cargo.toml and Cargo.lock, so it stays cached between commits.
      cargoArtifacts = craneLib.buildDepsOnly commonArgs;
    in
    {
      packages.${system} = {
        default = craneLib.buildPackage (
          commonArgs
          // {
            inherit cargoArtifacts;
            doNotRemoveReferencesToVendorDir = true;
            nativeBuildInputs = commonArgs.nativeBuildInputs ++ [ pkgs.makeWrapper ];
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
          }
        );
        deps = cargoArtifacts;
      };

      # Clippy on every target; any warning fails it (CI builds this).
      checks.${system}.clippy = craneLib.cargoClippy (
        commonArgs
        // {
          inherit cargoArtifacts;
          cargoClippyExtraArgs = "--all-targets -- --deny warnings";
        }
      );

      devShells.${system}.default = pkgs.mkShell {
        # What the scripts in scripts/ drive their hidden session with (they
        # take labwc from the system: it brings a desktop's worth with it).
        packages = buildTools ++ [ rust pkgs.grim pkgs.wtype pkgs.wlr-randr ];
        buildInputs = libraries;
        LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath (libraries ++ runtimeLibraries);
        LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
      };
    };
}
