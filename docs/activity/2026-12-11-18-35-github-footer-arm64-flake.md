# GitHub footer badge and ARM64/updated Nix flake

Branch: `dev`.

Replaced the footer's `"Powered by"` link in `public/index.html` and
`public/styles.css` with a split footer pairing the stack summary on the left
with a rounded pill linking to `https://github.com/bogorad/edge-clock`
containing a monochrome inline GitHub mark SVG (`fill="currentColor"`) and
`"Source on GitHub"`. Added no client-side JavaScript.

Generalized `flake.nix` and updated `flake.lock` so local development,
building, testing, and deployment work natively on both `x86_64-linux` and
`aarch64-linux`:

- Switched `flake-utils.lib.eachDefaultSystem` to
  `flake-utils.lib.eachSystem [ "x86_64-linux" "aarch64-linux" ]` with
  per-architecture Emscripten SDK 6.0.10 tarballs (`wasm-binaries.tar.xz` and
  `wasm-binaries-arm64.tar.xz`).
- Updated `nixpkgs` (`nixos-unstable`), `rust-overlay`, and `flake-utils` in
  `flake.lock`, removed the redundant `worker-toolchain` input, and switched to
  `pkgs.wasm-bindgen-cli_0_2_129` and `pkgs.wrangler`.
- Set `npm_config_manage_package_manager_versions=false` in the Nix devShell
  hook so Nix-provided `pnpm` does not download an unpatched upstream binary on
  NixOS.

Verified on `aarch64-linux` (`cloud`) via `pnpm run build:worker` and the live
local HTTP gate (`pnpm test` on port `5656`).

Cloudflare deployed the revision at `2026-12-11T18:34:50.050Z`. Provider
readback confirmed version `b6f22564-d05e-4ce4-ac3c-c22c5b6ec5d9` at 100% on
`clock.abc-p.com/*`. The prior version for rollback is
`34a6e3e3-6e93-4cde-9771-6bdba8edde31`.
