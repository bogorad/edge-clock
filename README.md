# Edge Clock

A server-rendered clock running on Cloudflare Workers at [clock.abc-p.com](https://clock.abc-p.com/). It displays user-local 24-hour time (`HH.MM.SS`) over HTMX and Server-Sent Events (SSE), with Rust compiled to WebAssembly (`wasm32-unknown-emscripten`) owning all routing, timezone/theme resolution, HTML rendering, and SSE frame generation.

## Stack

- **Core logic:** Rust compiled to WebAssembly (`wasm32-unknown-emscripten` via Emscripten `6.0.10` + `wasm-bindgen 0.2.129`)
- **Edge host:** Cloudflare Workers (`src/worker.mjs`) + static `ASSETS` (`public/`)
- **Frontend:** Server-rendered HTML (`templates/index.html`), CSS (`public/styles.css`), pinned local HTMX 1.9.12 + SSE extension, and a tiny timezone bootstrap script (`public/timezone-bootstrap.js`)
- **Toolchain:** Pinned Nix flake (`flake.nix`) supporting both `x86_64-linux` and `aarch64-linux` build hosts

## Architecture

### Rust/WASM (`rust/clock-wasm/src/lib.rs`)

Exports two `wasm-bindgen` functions:

- `typed_handle_http(...)`: Classifies the route, resolves timezone and theme precedence, builds cookie directives, renders HTML from the compile-time embedded `templates/index.html`, and returns a JSON response plan (`route`, `status`, `body`, `content_type`, `location`, `set_cookies`, `session_time_zone`, `once`).
- `typed_render_sse(unix_seconds, time_zone)`: Formats one `event: clock` SSE frame containing `<time id="clock-time" datetime="HH:MM:SS">HH.MM.SS</time>`.

### Cloudflare Worker Host (`src/worker.mjs`)

Stays host-only glue around the Rust planner:

- Invokes `typed_handle_http` and emits `Response` objects with `Cache-Control: no-store`, `Vary`, strict security headers (`Content-Security-Policy`, `X-Content-Type-Options`, `Referrer-Policy`, `X-Frame-Options`), and hardened `Set-Cookie` headers (`Secure` on HTTPS; `HttpOnly` on `clock_theme`, while keeping `clock_tz` readable by `timezone-bootstrap.js`).
- Serves `/static/*` (plus `/favicon.ico` and Cloudflare `ASSETS`' canonical `/vendor/*` redirects) through `env.ASSETS`. The HTML template lives in `templates/index.html`, outside `public/`, so raw template markup is never uploaded as a static asset.
- Manages the `/clock-stream` `ReadableStream` lifecycle, 1-second timer, abort/cancel cleanup, and SSE payload validation.

### Browser Runtime

- Receives fully rendered HTML and CSS (light/dark themes, monochrome inline GitHub SVG link in the footer).
- Runs `/static/timezone-bootstrap.js` (the only custom client-side JS, per `AGENTS.md`) to detect `Intl.DateTimeFormat().resolvedOptions().timeZone` on initial visits without overriding explicit `?tz=` query parameters.
- Opens an HTMX SSE stream to `/clock-stream` (or `/clock-stream?tz=<zone>` when a timezone is resolved, so cookie-less sessions stay in sync) and swaps `<time id="clock-time">`.
- Switches light/dark themes purely via HTMX `POST /theme?theme=light|dark` (`hx-preserve` keeps the SSE panel intact).

## Endpoints

| Method & Path | Behavior |
| --- | --- |
| `GET /`, `HEAD /` | Renders the clock page (`HEAD` omits body). Timezone precedence: `?tz=` query -> `x-timezone` header -> `clock_tz` cookie -> `UTC`. Theme from `clock_theme` cookie (default `light`). Sets `clock_tz` when a new valid timezone is supplied. |
| `GET /clock-stream` | Streams `text/event-stream` `event: clock` frames every second. Supports `?once=1` for a single frame then close. Same timezone precedence as `GET /`. |
| `POST /theme?theme=light\|dark` | Normalizes unknown values to `light` and persists `clock_theme` when changed. Returns `200` HTML for HTMX (`HX-Request: true`) or `303 Location: /` for standard form submissions. |
| `GET /static/*`, `HEAD /static/*` | Serves static assets from `public/` via `env.ASSETS` (stripping `/static`). |
| Everything else | Returns `404 Not Found` (`text/plain`) with no cookies emitted. |

## Prerequisites & Development

Enter the pinned Nix dev shell (works on both `x86_64-linux` and `aarch64-linux`):

```bash
nix develop --command bash
```

The shell provides Node.js 24, `pnpm`, `just`, `wrangler`, `sops`, `jq`, `shellcheck`, Rust 1.97.0 (`wasm32-unknown-emscripten`), Emscripten 6.0.10 (with matching LLVM 24 SDK), and `wasm-bindgen-cli 0.2.129`.

### Common Commands

```bash
pnpm run build:worker   # Compile rust/clock-wasm -> rust/clock-wasm/pkg/
pnpm test               # Run live local HTTP test suite against just dev 5656
just dev 5656           # Start local Wrangler dev server on port 5656
just test-live 5656     # Equivalent to pnpm test
just wrangler-deploy    # Build worker and deploy to Cloudflare Workers
```

## Testing

`pnpm test` runs `scripts/test-live.sh` against a live local Wrangler dev server on explicit port `5656`. It fails immediately if port `5656` is already in use, monitors server logs, exercises real HTTP endpoints (home HTML, `HEAD /`, theme HTMX/redirect flows, cookie rules, timezone precedence, security/cache headers, static assets, 404 behavior, and live SSE streaming), and stops only the server process group it started.

Rust unit tests (`just rust-test`) remain available as an opt-in check per `AGENTS.md`.

## Cloudflare Deployment & Rollback

Worker configuration lives in `wrangler.toml` (`route = clock.abc-p.com/*`, `assets.directory = "./public"`). Deployment credentials stay encrypted in `secrets.yaml` and are injected transiently via `scripts/with-cloudflare-env.sh` without writing plaintext secrets to disk.

Inside `nix develop`:

```bash
scripts/with-cloudflare-env.sh wrangler deployments list   # Record current version ID first
just wrangler-deploy                                       # Build and publish
scripts/with-cloudflare-env.sh wrangler deployments list   # Confirm 100% rollout
```

To roll back to a recorded prior version:

```bash
scripts/with-cloudflare-env.sh wrangler rollback <version-id> --message "Restore prior clock release"
```

## Project Layout

```text
.
|- templates/
|  `- index.html                    # HTML template embedded into Rust at compile time
|- public/
|  |- favicon.ico
|  |- styles.css
|  |- timezone-bootstrap.js
|  `- vendor/htmx.org@1.9.12/       # Pinned HTMX + SSE static assets
|- src/
|  `- worker.mjs                    # Cloudflare Worker host adapter + SSE transport
|- rust/clock-wasm/
|  |- Cargo.toml
|  |- src/lib.rs                    # Rust planner, renderer, and wasm-bindgen exports
|  |- src/main.rs                   # Emscripten binary entrypoint
|  `- tests/boundary_wasm.rs        # WASM boundary reference tests
|- scripts/
|  |- build-worker.sh               # Rust/Emscripten release build script
|  |- test-live.sh                  # Live local HTTP gate (port 5656)
|  `- with-cloudflare-env.sh        # Transient SOPS credential wrapper
|- docs/
|  |- activity/                     # Change and deployment notes
|  |- bindgen/                      # Emscripten/wasm-bindgen reference notes
|  `- knowledge/README.md           # Project ownership and recovery map
|- flake.nix
|- wrangler.toml
|- .justfile
|- package.json
`- LICENSE
```

## License

MIT — see [LICENSE](LICENSE).
