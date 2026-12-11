{
  description = "Pinned Rust/Emscripten Cloudflare Worker toolchain";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs =
    { nixpkgs, rust-overlay, flake-utils, ... }:
    flake-utils.lib.eachSystem [ "x86_64-linux" "aarch64-linux" ] (
      system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ rust-overlay.overlays.default ];
        };
        rustToolchain = pkgs.rust-bin.stable."1.97.0".minimal.override {
          targets = [ "wasm32-unknown-emscripten" ];
        };
        emscriptenSdkSources = {
          x86_64-linux = {
            name = "emscripten-sdk-6.0.10.tar.xz";
            url = "https://storage.googleapis.com/webassembly/emscripten-releases-builds/linux/666337b525e673e769121856d175f6f52b8ead64/wasm-binaries.tar.xz";
            hash = "sha256-pR3Sgpvfcl0miXRyjgMlM7EG6gHLSCpiKI7BJienq74=";
          };
          aarch64-linux = {
            name = "emscripten-sdk-6.0.10-arm64.tar.xz";
            url = "https://storage.googleapis.com/webassembly/emscripten-releases-builds/linux/666337b525e673e769121856d175f6f52b8ead64/wasm-binaries-arm64.tar.xz";
            hash = "sha256-y8mWHdo40FROZCB4cznaR5IEigQlkFTR5M1OhcGYuvM=";
          };
        };
        # SDK 6.0.10 supplies LLVM 24; Nixpkgs LLVM 22 lacks its WASM builtins.
        emscriptenSdk = pkgs.stdenvNoCC.mkDerivation {
          pname = "emscripten-sdk-llvm";
          version = "24.0.0-sdk-6.0.10";
          src = pkgs.fetchurl emscriptenSdkSources.${system};
          nativeBuildInputs = [ pkgs.autoPatchelfHook ];
          buildInputs = [ pkgs.stdenv.cc.cc.lib pkgs.zlib pkgs.ncurses pkgs.libxml2 pkgs.libffi ];
          dontConfigure = true;
          dontBuild = true;
          meta.platforms = [ "x86_64-linux" "aarch64-linux" ];
          installPhase = ''
            runHook preInstall
            mkdir -p "$out"
            cp -a . "$out/"
            runHook postInstall
          '';
        };
        # 6.0.10 fixes wasm-bindgen dependencies for source-phase imports.
        emscripten = (pkgs.emscripten.override {
          nodejs = pkgs.nodejs_24;
          buildNpmPackage = pkgs.buildNpmPackage;
          python3 = pkgs.python3;
          jre = pkgs.jre;
          closurecompiler = pkgs.closurecompiler;
          llvmPackages = {
            clang-unwrapped = emscriptenSdk;
            lld = emscriptenSdk;
            llvm = emscriptenSdk;
          };
          binaryen = emscriptenSdk;
        }).overrideAttrs (old: {
          version = "6.0.10";
          src = pkgs.fetchurl {
            name = "emscripten-6.0.10.tar.gz";
            url = "https://codeload.github.com/emscripten-core/emscripten/tar.gz/refs/tags/6.0.10";
            hash = "sha256-GC9LiqK2ScQ02hmYhsY38ysBcln5eQdVTnwxOFz0AbY=";
          };
          # The Nixpkgs compatibility patch is only needed before LLVM 23.
          patches = builtins.filter
            (patch: !(pkgs.lib.hasSuffix "0002-libunwind-restore-Unwind_CallPersonality.patch" (toString patch)))
            old.patches;
        });
        wasm-bindgen-cli = pkgs.wasm-bindgen-cli_0_2_129;
      in
      {
        packages = { inherit emscripten wasm-bindgen-cli; };

        devShells.default = pkgs.mkShell {
          packages = with pkgs; [
            bash
            coreutils
            curl
            emscripten
            git
            iproute2
            jq
            nodejs_24 # Node.js
            pnpm # Package manager
            ripgrep
            rustToolchain
            shellcheck
            sops
            util-linux
            yq
            just # Task runner
            wasm-bindgen-cli # WASM bindgen CLI
            wrangler # Includes the runtime required by the Emscripten loader
          ];

          shell = "${pkgs.bash}/bin/bash";

          shellHook = ''
            export EM_CACHE="$PWD/.cache/emscripten"
            export npm_config_manage_package_manager_versions=false
            if [ ! -d node_modules ] && [ -f pnpm-lock.yaml ]; then
              pnpm install --frozen-lockfile
            fi
          '';
        };
      }
    );
}
