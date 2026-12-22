{
  description = "pixtuoid — a cozy pixel office where your AI coding agents come to life";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
  };

  outputs =
    {
      self,
      nixpkgs,
      crane,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});

      mkOutputs =
        pkgs:
        let
          inherit (pkgs) lib stdenv;
          craneLib = crane.mkLib pkgs;
          manifest = lib.importTOML ./Cargo.toml;
          version = manifest.workspace.package.version;

          # crane's cargo source filter keeps only Rust and Cargo files, dropping
          # compile-time assets under crates/: pixtuoid-scene's sprites/ (read by
          # build.rs) and fonts/, and pixtuoid's plugin templates.
          src = lib.fileset.toSource {
            root = ./.;
            fileset = lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./crates
            ];
          };

          # winit and wgpu reach these through dlopen, so the linker records no
          # dependency on them and the RUNPATH must name them explicitly.
          graphicsLibs = [
            pkgs.wayland
            pkgs.libxkbcommon
            pkgs.libglvnd
            pkgs.vulkan-loader
            pkgs.libx11
            pkgs.libxcursor
            pkgs.libxi
            pkgs.libxrandr
            pkgs.libxinerama
          ];
          runtimeLibs = [ pkgs.alsa-lib ] ++ graphicsLibs;

          # Only the two native binaries are built, so the wasm/web workspace
          # members stay out of both the dependency cache and the package build.
          cargoBuildExtraArgs = "-p pixtuoid -p pixtuoid-hook";

          # rustc comes from nixpkgs (1.99.1) rather than rust-toolchain.toml's
          # 1.100.1, which nixpkgs and rust-overlay don't carry yet; the
          # workspace builds under it.
          commonArgs = {
            pname = "pixtuoid";
            inherit version src;
            inherit cargoBuildExtraArgs;
            cargoCheckExtraArgs = cargoBuildExtraArgs;

            nativeBuildInputs = [
              pkgs.pkg-config
            ]
            ++ lib.optionals stdenv.hostPlatform.isLinux [ pkgs.patchelf ];

            buildInputs = lib.optionals stdenv.hostPlatform.isLinux runtimeLibs;

            # The suite needs the repo's recorded fixtures, a pty and host CLIs.
            doCheck = false;
          };

          cargoArtifacts = craneLib.buildDepsOnly commonArgs;

          pixtuoid = craneLib.buildPackage (
            commonArgs
            // {
              inherit cargoArtifacts;

              postFixup = lib.optionalString stdenv.hostPlatform.isLinux ''
                patchelf --add-rpath "${lib.makeLibraryPath runtimeLibs}:${pkgs.addDriverRunpath.driverLink}/lib" $out/bin/pixtuoid
              '';

              meta = {
                description = manifest.workspace.package.description;
                homepage = manifest.workspace.package.homepage;
                license = with lib.licenses; [
                  mit
                  ofl
                ];
                mainProgram = "pixtuoid";
                platforms = lib.platforms.linux ++ lib.platforms.darwin;
              };
            }
          );

          devShell = pkgs.mkShell {
            packages = [
              pkgs.rustc
              pkgs.cargo
              pkgs.rustfmt
              pkgs.clippy
              pkgs.rust-analyzer
              pkgs.pkg-config
              pkgs.just
              pkgs.cargo-nextest
              pkgs.python3
              pkgs.nodejs_26
              pkgs.shellcheck
              pkgs.shfmt
              pkgs.ruff
              pkgs.uv
            ];

            buildInputs = lib.optionals stdenv.hostPlatform.isLinux runtimeLibs;

            # `cargo run`'s binary carries no RUNPATH for the dlopen'd libs.
            env = lib.optionalAttrs stdenv.hostPlatform.isLinux {
              LD_LIBRARY_PATH = lib.makeLibraryPath (runtimeLibs ++ [ pkgs.addDriverRunpath.driverLink ]);
            };
          };
        in
        {
          packages = {
            inherit pixtuoid;
            default = pixtuoid;
          };

          apps.default = {
            type = "app";
            program = "${pixtuoid}/bin/pixtuoid";
            meta.description = "Run pixtuoid";
          };

          devShells.default = devShell;

          formatter = pkgs.nixfmt;
        };
    in
    {
      packages = forAllSystems (pkgs: (mkOutputs pkgs).packages);
      apps = forAllSystems (pkgs: (mkOutputs pkgs).apps);
      devShells = forAllSystems (pkgs: (mkOutputs pkgs).devShells);
      formatter = forAllSystems (pkgs: (mkOutputs pkgs).formatter);
    };
}
