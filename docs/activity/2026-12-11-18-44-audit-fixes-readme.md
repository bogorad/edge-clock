# Adversarial review fixes and README rewrite

Branch: `dev`.

Applied all seven findings from the adversarial codebase review and rewrote
`README.md` to reflect the current runtime architecture:

- `scripts/with-cloudflare-env.sh`: removed `eval`, validated secret key names
  with `^[A-Za-z_][A-Za-z0-9_]*$`, and passed NUL-delimited string entries via
  `exec env`.
- `src/worker.mjs`: guarded SSE controller enqueue/close against double-close
  and cancel/abort races, removed the `abort` listener on cleanup, closed SSE
  streams on non-200 payloads, removed `connection: keep-alive`, added
  `Cache-Control: no-store`, `Vary`, and strict CSP/security headers, and
  narrowed the 404 `ASSETS` fallback to `GET`/`HEAD` on `/favicon.ico` and
  `/vendor/*`.
- `templates/index.html` & `public/timezone-bootstrap.js`: moved the HTML
  template out of `public/` so it is never uploaded to Cloudflare `ASSETS`,
  disabled HTMX inline indicator style injection for strict CSP, preserved
  explicit `?tz=` query overrides in `timezone-bootstrap.js`, matched Rust's
  last-wins cookie parsing, and forwarded the resolved timezone onto
  `sse-connect` for cookie-less sessions.
- `rust/clock-wasm/`: removed `handlebars`, `serde-wasm-bindgen`, `url`, dead
  `Cookie` builder mutations, redundant double query decoding, unused WASM
  exports, and 404 `Set-Cookie` emission; added explicit `HEAD /` handling.
- `README.md`, `docs/knowledge/README.md`, `scripts/test-live.sh`: updated
  documentation to match current behavior and expanded live local HTTP checks.

Verified locally on `aarch64-linux` (`cloud`) with `shellcheck`,
`pnpm run build:worker`, and `pnpm test` (`just test-live 5656`).

Cloudflare deployed version `24d4cea0-31cd-429b-97d0-c40eaddfaf5d` at 100% on
`clock.abc-p.com/*` (`2026-12-11T18:43:32.355Z`; gzip upload `220.11 KiB`,
startup `27 ms`). Prior rollback version:
`b6f22564-d05e-4ce4-ac3c-c22c5b6ec5d9`.
