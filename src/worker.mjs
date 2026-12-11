// Emscripten initializes the supported source-phase module before these exports
// are used. Keep the Rust planner boundary and Worker HTTP transport unchanged.
import {
  typed_handle_http,
  typed_render_sse,
} from "../rust/clock-wasm/pkg/clock_wasm.js";

// Shared validator for nullable string plan fields coming from Rust JSON.
function isNullableString(value) {
  return value === null || typeof value === "string";
}

// Rust boundary functions currently return JSON strings.
// Parse errors intentionally collapse to `null` so callers fail closed via
// payload shape validation and return safe error responses/events.
function parseJson(text) {
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

// SSE renderer contract validator.
// Ensures malformed boundary payloads cannot be streamed as trusted data.
function isRenderPayload(value) {
  return (
    Boolean(value) &&
    typeof value === "object" &&
    !Array.isArray(value) &&
    Number.isInteger(value.status) &&
    value.status >= 100 &&
    value.status <= 599 &&
    typeof value.body === "string"
  );
}

// Rust uses status=0 as a sentinel for host-handled routes.
// Keep that sentinel only for stream/static branches; require real HTTP status
// codes for all other response plans.
function isValidPlanStatus(route, status) {
  if (!Number.isInteger(status)) {
    return false;
  }

  if (status === 0) {
    return route === ROUTE_CLOCK_STREAM || route === ROUTE_STATIC_ASSET;
  }

  return status >= 100 && status <= 599;
}

// Full planner payload validator.
// Why: Worker must treat wasm output as untrusted at runtime and reject any
// malformed shape before constructing platform responses.
function isHttpPlan(value) {
  return (
    Boolean(value) &&
    typeof value === "object" &&
    !Array.isArray(value) &&
    Number.isInteger(value.route) &&
    value.route >= 0 &&
    isValidPlanStatus(value.route, value.status) &&
    typeof value.body === "string" &&
    isNullableString(value.content_type) &&
    isNullableString(value.location) &&
    Array.isArray(value.set_cookies) &&
    value.set_cookies.every((cookie) => typeof cookie === "string") &&
    isNullableString(value.session_time_zone) &&
    typeof value.once === "boolean"
  );
}

// SSE emits Uint8Array chunks through ReadableStream controllers. Encoding
// happens in Worker JS because stream controllers are host runtime APIs.
const encoder = new TextEncoder();

// Route ids are planned in Rust. Worker keeps these constants only so the
// host can branch into runtime-only behavior (static assets and SSE transport).
const ROUTE_CLOCK_STREAM = 2;
const ROUTE_STATIC_ASSET = 3;
const THEME_COOKIE_NAME = "clock_theme";

function currentUnixSeconds() {
  return BigInt(Math.max(0, Math.floor(Date.now() / 1000)));
}

// Case-insensitive attribute presence check for Set-Cookie directives.
function hasCookieAttribute(cookieDirective, attributeName) {
  const attributePattern = new RegExp(`(?:^|;)\\s*${attributeName}(?:=|;|$)`, "i");
  return attributePattern.test(cookieDirective);
}

// Apply host-side cookie hardening without breaking app behavior.
// - Add Secure in HTTPS contexts.
// - Add HttpOnly only to theme cookie (timezone cookie must stay readable by
//   timezone bootstrap script).
function hardenSetCookieDirective(cookieDirective, { isSecureContext }) {
  if (typeof cookieDirective !== "string" || cookieDirective.length === 0) {
    return cookieDirective;
  }

  const separatorIndex = cookieDirective.indexOf("=");
  const cookieName = separatorIndex === -1 ? "" : cookieDirective.slice(0, separatorIndex).trim();
  let hardened = cookieDirective;

  if (isSecureContext && !hasCookieAttribute(hardened, "Secure")) {
    hardened = `${hardened}; Secure`;
  }

  if (
    cookieName === THEME_COOKIE_NAME &&
    !hasCookieAttribute(hardened, "HttpOnly")
  ) {
    hardened = `${hardened}; HttpOnly`;
  }

  return hardened;
}

// Emit all planner-provided cookies after host-side hardening.
function appendPlanCookies(headers, cookies, { isSecureContext }) {
  for (const cookie of cookies ?? []) {
    const hardenedCookie = hardenSetCookieDirective(cookie, { isSecureContext });
    headers.append("set-cookie", hardenedCookie);
  }
}

// Baseline HTTP security headers for Worker-generated responses.
const CONTENT_SECURITY_POLICY =
  "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

function applySecurityHeaders(headers) {
  headers.set("x-content-type-options", "nosniff");
  headers.set("referrer-policy", "no-referrer");
  headers.set("x-frame-options", "DENY");
  headers.set("content-security-policy", CONTENT_SECURITY_POLICY);
}

/**
 * Build a Worker Response from a Rust HTTP plan.
 *
 * Why this stays in JS:
 * - Rust decides status/body/headers/cookies, but only Worker can construct the
 *   actual Response object and append platform headers.
 */
function responseFromPlan(plan, { isSecureContext }) {
  const headers = new Headers();

  // Rust already selects content type when needed; Worker just applies it.
  if (plan.content_type) {
    headers.set("content-type", plan.content_type);
  }

  // Redirect target is also planned in Rust for non-HTMX theme flow.
  if (plan.location) {
    headers.set("location", plan.location);
  }

  headers.set("cache-control", "no-store");
  headers.set("vary", "Cookie, x-timezone, HX-Request");
  applySecurityHeaders(headers);

  // Keep clock_tz readable for timezone bootstrap while hardening theme cookie.
  appendPlanCookies(headers, plan.set_cookies, { isSecureContext });

  return new Response(plan.body || null, {
    status: plan.status,
    headers,
  });
}

/**
 * Host-managed SSE transport.
 *
 * Why this stays in JS:
 * - Stream lifecycle, timers, abort handling, and controller enqueue/close are
 *   Worker runtime concerns and cannot be performed directly in Rust/WASM.
 * - Rust still owns payload rendering via typed_render_sse.
 */
function createSseResponse({ once, signal, timeZone, setCookies, isSecureContext }) {
  let intervalId = null;
  let closed = false;
  let onAbort = null;

  const cleanup = () => {
    closed = true;
    if (intervalId !== null) {
      clearInterval(intervalId);
      intervalId = null;
    }
    if (signal && onAbort) {
      signal.removeEventListener("abort", onAbort);
      onAbort = null;
    }
  };

  const closeStream = (controller) => {
    cleanup();
    try {
      controller.close();
    } catch {
      // Ignore already-closed or cancelled stream controller errors.
    }
  };

  const stream = new ReadableStream({
    start(controller) {
      const writeEvent = () => {
        if (closed) {
          return;
        }

        // Use host time source for cadence; Rust converts to timezone and formats
        // the payload content.
        const unixSeconds = currentUnixSeconds();
        const rawRendered = typed_render_sse(unixSeconds, timeZone ?? "");
        const rendered = parseJson(rawRendered);
        const valid = isRenderPayload(rendered);
        const payload = valid
          ? rendered.body
          : "event: error\ndata: invalid sse payload\n\n";

        try {
          controller.enqueue(encoder.encode(payload));
        } catch {
          cleanup();
          return;
        }

        if (!valid || rendered.status !== 200) {
          closeStream(controller);
        }
      };

      // Request abort must terminate stream/timer from the host side.
      if (signal) {
        if (signal.aborted) {
          closeStream(controller);
          return;
        }

        onAbort = () => {
          closeStream(controller);
        };
        signal.addEventListener("abort", onAbort, { once: true });
      }

      // Emit immediately so clients get first event on connect.
      writeEvent();

      // once=1 behavior is planned in Rust; host enforces stream close.
      if (once || closed) {
        closeStream(controller);
        return;
      }

      // Keep live stream cadence at one event per second.
      intervalId = setInterval(writeEvent, 1000);
    },
    cancel() {
      // Client disconnect cleanup.
      cleanup();
    },
  });

  const headers = new Headers({
    "content-type": "text/event-stream; charset=utf-8",
    "cache-control": "no-cache, no-transform",
    vary: "Cookie, x-timezone",
    "x-content-type-options": "nosniff",
    "referrer-policy": "no-referrer",
  });

  // Rust provides cookie directives; host emits hardened cookies on handshake.
  appendPlanCookies(headers, setCookies, { isSecureContext });

  return new Response(stream, {
    status: 200,
    headers,
  });
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    const unixSeconds = currentUnixSeconds();
    const isSecureContext = url.protocol === "https:";

    // Single Rust planner call per request.
    // Rust resolves context, route, status/body, redirect location, content type,
    // cookie directives, session timezone, and once mode.
    const rawPlan = typed_handle_http(
      request.method,
      url.pathname,
      url.search.startsWith("?") ? url.search.slice(1) : url.search,
      request.headers.get("cookie"),
      request.headers.get("x-timezone"),
      request.headers.get("hx-request"),
      unixSeconds,
    );
    const plan = parseJson(rawPlan);

    if (!isHttpPlan(plan)) {
      return new Response("Invalid planner payload", {
        status: 500,
        headers: {
          "content-type": "text/plain; charset=utf-8",
        },
      });
    }

    // Static assets are host-bound (Cloudflare ASSETS binding). Rust can decide
    // the route but cannot execute env.ASSETS.fetch itself.
    if (plan.route === ROUTE_STATIC_ASSET && env.ASSETS) {
      const assetUrl = new URL(request.url);
      assetUrl.pathname = assetUrl.pathname.replace(/^\/static/, "");
      const assetRequest = new Request(assetUrl.toString(), request);
      return env.ASSETS.fetch(assetRequest);
    }

    // If static route exists but ASSETS binding is unavailable, host returns the
    // equivalent not-found result for static lookup.
    if (plan.route === ROUTE_STATIC_ASSET) {
      return new Response("Not Found", {
        status: 404,
        headers: {
          "content-type": "text/plain; charset=utf-8",
        },
      });
    }

    // SSE route remains host transport logic, with Rust payload generation.
    if (plan.route === ROUTE_CLOCK_STREAM) {
      return createSseResponse({
        once: plan.once,
        signal: request.signal,
        timeZone: plan.session_time_zone,
        setCookies: plan.set_cookies,
        isSecureContext,
      });
    }

    // Allow explicit root/canonical static asset paths (/favicon.ico and
    // Cloudflare ASSETS canonical /vendor/* redirects) on GET/HEAD only.
    if (
      plan.status === 404 &&
      env.ASSETS &&
      (request.method === "GET" || request.method === "HEAD") &&
      (url.pathname === "/favicon.ico" || url.pathname.startsWith("/vendor/"))
    ) {
      const assetResponse = await env.ASSETS.fetch(request);
      if (assetResponse.status !== 404) {
        return assetResponse;
      }
    }

    // All non-stream, non-static responses are emitted from Rust plan fields.
    return responseFromPlan(plan, { isSecureContext });
  },
};
