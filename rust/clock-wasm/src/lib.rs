use chrono::{DateTime, NaiveTime, Timelike, Utc};
use chrono_tz::Tz;
use cookie::Cookie;
use percent_encoding::percent_decode_str;
use serde::Serialize;
use uri_encode::encode_uri_component;
use wasm_bindgen::prelude::*;

// Route ids consumed by Worker host code; keep these stable across boundary.
const ROUTE_NOT_FOUND: u32 = 0;
const ROUTE_HOME: u32 = 1;
const ROUTE_CLOCK_STREAM: u32 = 2;
const ROUTE_STATIC_ASSET: u32 = 3;
const ROUTE_THEME: u32 = 4;

// Input and cookie policy constraints.
const TIME_ZONE_MAX_LEN: usize = 100;
const COOKIE_MAX_AGE_SECONDS: u32 = 30 * 24 * 60 * 60;
const TIMEZONE_COOKIE_NAME: &str = "clock_tz";
const THEME_COOKIE_NAME: &str = "clock_theme";
const THEME_LIGHT: &str = "light";
const THEME_DARK: &str = "dark";

// Embedded HTML template source used for home page rendering.
const HOME_TEMPLATE: &str = include_str!("../../../templates/index.html");

// Stable fallback JSON literal returned when serialization fails.
const HTTP_PLAN_ERROR_JSON: &str = r#"{"route":0,"status":500,"body":"serialization error","content_type":"text/plain; charset=utf-8","location":null,"set_cookies":[],"session_time_zone":null,"once":false}"#;

// Fully resolved request context computed once and reused by route planners.
struct RequestContextValues {
    session_time_zone: Option<String>,
    supplied_time_zone: Option<String>,
    session_theme: String,
    requested_theme: Option<String>,
    should_set_time_zone_cookie: bool,
    should_set_theme_cookie: bool,
    once: bool,
    hx: bool,
}

// Generic HTTP-like render payload shared by home/sse/not-found helpers.
#[derive(Serialize)]
struct RenderResponse {
    status: u16,
    body: String,
}

// Host-executable response plan produced by Rust and interpreted in Worker JS.
#[derive(Serialize)]
struct HttpResponsePlan {
    route: u32,
    status: u16,
    body: String,
    content_type: Option<String>,
    location: Option<String>,
    set_cookies: Vec<String>,
    session_time_zone: Option<String>,
    once: bool,
}

// Validate hour/minute/second boundaries and return canonical display text.
fn format_clock_string(hour: u32, minute: u32, second: u32) -> Result<String, &'static str> {
    let clock_time = NaiveTime::from_hms_opt(hour, minute, second).ok_or("value out of range")?;
    Ok(clock_time.format("%H.%M.%S").to_string())
}

// Parse a user-provided timezone candidate with safety constraints
// (trimmed, non-empty, bounded length, valid IANA identifier).
fn parse_time_zone_candidate(time_zone_value: &str) -> Option<Tz> {
    let trimmed = time_zone_value.trim();
    if trimmed.is_empty() || trimmed.len() > TIME_ZONE_MAX_LEN {
        return None;
    }

    trimmed.parse::<Tz>().ok()
}

// Convert accepted timezone input into canonical chrono-tz string form.
fn normalize_time_zone_value(time_zone_value: &str) -> Option<String> {
    parse_time_zone_candidate(time_zone_value).map(|time_zone| time_zone.to_string())
}

// Runtime parser with UTC fallback so invalid client input never aborts
// rendering/planning.
fn parse_time_zone(time_zone_value: &str) -> Tz {
    parse_time_zone_candidate(time_zone_value).unwrap_or(chrono_tz::UTC)
}

// Convert UNIX seconds into timezone-adjusted clock text used by both
// HTML and SSE rendering paths.
fn clock_text_at_unix_seconds(
    unix_seconds: u64,
    time_zone_value: &str,
) -> Result<String, &'static str> {
    let unix_seconds_i64 = i64::try_from(unix_seconds).map_err(|_| "value out of range")?;
    let utc_time =
        DateTime::<Utc>::from_timestamp(unix_seconds_i64, 0).ok_or("value out of range")?;
    let time_zone = parse_time_zone(time_zone_value);
    let local_time = utc_time.with_timezone(&time_zone);
    format_clock_string(local_time.hour(), local_time.minute(), local_time.second())
}

// Build the `<time>` element consistently so page HTML and SSE payloads share
// one source of markup truth.
fn render_clock_element(clock_text: &str) -> String {
    let datetime = clock_text.replace('.', ":");
    format!("<time id=\"clock-time\" datetime=\"{datetime}\">{clock_text}</time>")
}

// Theme normalization policy: only `dark` is preserved; everything else maps
// to `light` to keep server state finite and predictable.
fn normalize_theme_value(theme_value: &str) -> &'static str {
    if theme_value.eq_ignore_ascii_case(THEME_DARK) {
        THEME_DARK
    } else {
        THEME_LIGHT
    }
}

// Compute next theme state for the toggle control.
fn next_theme_value(theme_value: &str) -> &'static str {
    if theme_value == THEME_DARK {
        THEME_LIGHT
    } else {
        THEME_DARK
    }
}

// Compute accessible toggle label that matches the next theme target.
fn next_theme_label(theme_value: &str) -> &'static str {
    if theme_value == THEME_DARK {
        "Switch to light mode"
    } else {
        "Switch to dark mode"
    }
}

// Build the SSE endpoint URL so cookie-less sessions preserve the resolved timezone.
fn sse_connect_url_for_time_zone(session_time_zone: Option<&str>) -> String {
    match session_time_zone {
        Some(time_zone) => format!("/clock-stream?tz={}", encode_uri_component(time_zone)),
        None => "/clock-stream".to_string(),
    }
}

// Assemble home HTML from the embedded template and trusted normalized values.
fn render_home_html_text(
    clock_text: &str,
    theme_value: &str,
    session_time_zone: Option<&str>,
) -> String {
    let clock_element = render_clock_element(clock_text);
    let normalized_theme = normalize_theme_value(theme_value);
    let sse_connect_url = sse_connect_url_for_time_zone(session_time_zone);

    HOME_TEMPLATE
        .replace("{{theme}}", normalized_theme)
        .replace("{{theme_toggle_target}}", next_theme_value(normalized_theme))
        .replace("{{theme_toggle_label}}", next_theme_label(normalized_theme))
        .replace("{{sse_connect_url}}", &sse_connect_url)
        .replace("{{{clock_element}}}", &clock_element)
}

// Render an SSE frame payload for the `clock` event channel.
fn render_clock_sse_event_text(clock_text: &str) -> String {
    format!("event: clock\ndata: {}\n\n", render_clock_element(clock_text))
}

// Production home renderer that starts from UNIX seconds and timezone.
fn render_home_html_at_unix_seconds_response(
    unix_seconds: u64,
    session_time_zone: Option<&str>,
    theme_value: &str,
) -> RenderResponse {
    match clock_text_at_unix_seconds(unix_seconds, session_time_zone.unwrap_or("UTC")) {
        Ok(clock_text) => RenderResponse {
            status: 200,
            body: render_home_html_text(&clock_text, theme_value, session_time_zone),
        },
        Err(_) => RenderResponse {
            status: 500,
            body: "Clock formatter unavailable. Check Rust/WASM build output.".to_string(),
        },
    }
}

// Production SSE renderer that starts from UNIX seconds and timezone.
fn render_clock_sse_event_at_unix_seconds_response(
    unix_seconds: u64,
    time_zone_value: &str,
) -> RenderResponse {
    match clock_text_at_unix_seconds(unix_seconds, time_zone_value) {
        Ok(clock_text) => RenderResponse {
            status: 200,
            body: render_clock_sse_event_text(&clock_text),
        },
        Err(_) => RenderResponse {
            status: 500,
            body: "event: error\ndata: clock formatter unavailable\n\n".to_string(),
        },
    }
}

// Pure route classifier shared by planner and tests.
fn route_from(method: &[u8], path: &[u8]) -> u32 {
    match (method, path) {
        (b"GET" | b"HEAD", b"/") => ROUTE_HOME,
        (b"GET", b"/clock-stream") => ROUTE_CLOCK_STREAM,
        (b"POST", b"/theme") => ROUTE_THEME,
        (b"GET" | b"HEAD", static_path) if static_path.starts_with(b"/static/") => {
            ROUTE_STATIC_ASSET
        }
        _ => ROUTE_NOT_FOUND,
    }
}

// Parse relevant query params (`tz`, `theme`, `once`) with last-value-wins
// semantics; unrecognized keys are skipped without allocating or decoding.
fn parse_query_param_values(query: &str) -> (Option<String>, Option<String>, Option<String>) {
    let mut time_zone = None;
    let mut theme = None;
    let mut once = None;

    for entry in query.split('&') {
        if entry.is_empty() {
            continue;
        }

        let (key, raw_value) = match entry.split_once('=') {
            Some((raw_key, raw_value)) => (raw_key, raw_value),
            None => (entry, ""),
        };

        match key {
            "tz" => time_zone = decode_percent_component(raw_value),
            "theme" => theme = decode_percent_component(raw_value),
            "once" => once = decode_percent_component(raw_value),
            _ => {}
        }
    }

    (time_zone, theme, once)
}

// Reject malformed `%` sequences before decoding so bad inputs become
// deterministic `None` instead of partially decoded garbage.
fn has_invalid_percent_encoding(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut index = 0;

    while index < bytes.len() {
        if bytes[index] != b'%' {
            index += 1;
            continue;
        }

        if index + 2 >= bytes.len()
            || !bytes[index + 1].is_ascii_hexdigit()
            || !bytes[index + 2].is_ascii_hexdigit()
        {
            return true;
        }

        index += 3;
    }

    false
}

// Decode percent-encoded query/cookie component into UTF-8 text while keeping
// literal `+` unchanged (single pass).
fn decode_percent_component(value: &str) -> Option<String> {
    if has_invalid_percent_encoding(value) {
        return None;
    }

    percent_decode_str(value)
        .decode_utf8()
        .ok()
        .map(|decoded| decoded.into_owned())
}

// Extract `clock_tz` and `clock_theme` cookie values from the Cookie header.
// Invalid cookie fragments are ignored instead of failing the whole parse.
fn parse_cookie_values(cookie_header: &str) -> (Option<String>, Option<String>) {
    let mut time_zone = None;
    let mut theme = None;

    for parsed_cookie in Cookie::split_parse(cookie_header) {
        let cookie = match parsed_cookie {
            Ok(cookie) => cookie,
            Err(_) => continue,
        };

        match cookie.name() {
            TIMEZONE_COOKIE_NAME => {
                time_zone = decode_percent_component(cookie.value());
            }
            THEME_COOKIE_NAME => {
                theme = decode_percent_component(cookie.value());
            }
            _ => {}
        }
    }

    (time_zone, theme)
}

// Resolve request context used by all route planners: timezone precedence,
// theme precedence, cookie write decisions, once/hx flags.
fn resolve_request_context_values(
    query: &str,
    cookie: &str,
    header_time_zone: Option<&str>,
    hx_request: Option<&str>,
) -> RequestContextValues {
    let (query_time_zone, query_theme, query_once) = parse_query_param_values(query);
    let (cookie_time_zone, cookie_theme) = parse_cookie_values(cookie);

    let normalized_query_time_zone = query_time_zone.as_deref().and_then(normalize_time_zone_value);
    let normalized_header_time_zone = header_time_zone.and_then(normalize_time_zone_value);
    let normalized_cookie_time_zone = cookie_time_zone
        .as_deref()
        .and_then(normalize_time_zone_value);

    let supplied_time_zone = normalized_query_time_zone.or(normalized_header_time_zone);
    let session_time_zone = supplied_time_zone
        .clone()
        .or(normalized_cookie_time_zone.clone());

    let should_set_time_zone_cookie = match (
        supplied_time_zone.as_deref(),
        normalized_cookie_time_zone.as_deref(),
    ) {
        (Some(supplied), Some(cookie_value)) => supplied != cookie_value,
        (Some(_), None) => true,
        _ => false,
    };

    let requested_theme = query_theme.as_deref().map(normalize_theme_value);
    let normalized_cookie_theme = cookie_theme.as_deref().map(normalize_theme_value);
    let session_theme = requested_theme
        .or(normalized_cookie_theme)
        .unwrap_or(THEME_LIGHT)
        .to_string();

    let should_set_theme_cookie = match (requested_theme, normalized_cookie_theme) {
        (Some(requested), Some(cookie_value)) => requested != cookie_value,
        (Some(_), None) => true,
        _ => false,
    };

    RequestContextValues {
        session_time_zone,
        supplied_time_zone,
        session_theme,
        requested_theme: requested_theme.map(str::to_string),
        should_set_time_zone_cookie,
        should_set_theme_cookie,
        once: query_once.as_deref() == Some("1"),
        hx: hx_request == Some("true"),
    }
}

// Build one Set-Cookie directive with project policy attributes.
fn format_cookie(name: &str, value: &str) -> String {
    format!(
        "{}={}; Path=/; Max-Age={}; SameSite=Lax",
        name,
        encode_uri_component(value),
        COOKIE_MAX_AGE_SECONDS
    )
}

// Final cookie emission gate so each route can include only the directives it
// owns while avoiding redundant writes.
fn finalize_cookie_directives(
    context: &RequestContextValues,
    include_time_zone_cookie: bool,
    include_theme_cookie: bool,
) -> Vec<String> {
    let mut cookies = Vec::new();

    if include_time_zone_cookie && context.should_set_time_zone_cookie {
        if let Some(time_zone) = context.supplied_time_zone.as_deref() {
            cookies.push(format_cookie(TIMEZONE_COOKIE_NAME, time_zone));
        }
    }

    if include_theme_cookie && context.should_set_theme_cookie {
        if let Some(theme) = context.requested_theme.as_deref() {
            cookies.push(format_cookie(THEME_COOKIE_NAME, theme));
        }
    }

    cookies
}

// Construct the neutral zero-value plan used as baseline for route overrides.
// `status=0` is intentional sentinel for host-handled routes.
fn empty_route_plan(route: u32) -> HttpResponsePlan {
    HttpResponsePlan {
        route,
        status: 0,
        body: String::new(),
        content_type: None,
        location: None,
        set_cookies: Vec::new(),
        session_time_zone: None,
        once: false,
    }
}

// Core planner: converts an HTTP-like request into a deterministic response plan
// that JS host code can execute (HTML/SSE/redirect/static/not-found).
fn build_http_response_plan(
    method: &str,
    path: &str,
    query: &str,
    cookie: &str,
    header_time_zone: Option<&str>,
    hx_request: Option<&str>,
    unix_seconds: u64,
) -> HttpResponsePlan {
    let route = route_from(method.as_bytes(), path.as_bytes());
    let context = resolve_request_context_values(query, cookie, header_time_zone, hx_request);

    match route {
        ROUTE_STATIC_ASSET => empty_route_plan(route),
        ROUTE_CLOCK_STREAM => HttpResponsePlan {
            route,
            session_time_zone: context.session_time_zone.clone(),
            once: context.once,
            set_cookies: finalize_cookie_directives(&context, true, false),
            ..empty_route_plan(route)
        },
        ROUTE_HOME => {
            let rendered = render_home_html_at_unix_seconds_response(
                unix_seconds,
                context.session_time_zone.as_deref(),
                context.session_theme.as_str(),
            );
            HttpResponsePlan {
                route,
                status: rendered.status,
                body: if method == "HEAD" {
                    String::new()
                } else {
                    rendered.body
                },
                content_type: Some("text/html; charset=utf-8".to_string()),
                set_cookies: finalize_cookie_directives(&context, true, false),
                ..empty_route_plan(route)
            }
        }
        ROUTE_THEME => {
            if context.hx {
                let rendered = render_home_html_at_unix_seconds_response(
                    unix_seconds,
                    context.session_time_zone.as_deref(),
                    context.session_theme.as_str(),
                );

                HttpResponsePlan {
                    route,
                    status: rendered.status,
                    body: rendered.body,
                    content_type: Some("text/html; charset=utf-8".to_string()),
                    set_cookies: finalize_cookie_directives(&context, true, true),
                    ..empty_route_plan(route)
                }
            } else {
                HttpResponsePlan {
                    route,
                    status: 303,
                    location: Some("/".to_string()),
                    set_cookies: finalize_cookie_directives(&context, false, true),
                    ..empty_route_plan(route)
                }
            }
        }
        _ => HttpResponsePlan {
            route,
            status: 404,
            body: "Not Found".to_string(),
            content_type: Some("text/plain; charset=utf-8".to_string()),
            ..empty_route_plan(route)
        },
    }
}

// Serialize render payloads to JSON with deterministic fallback payload.
fn render_response_json(response: RenderResponse) -> String {
    serde_json::to_string(&response)
        .unwrap_or_else(|_| "{\"status\":500,\"body\":\"serialization error\"}".to_string())
}

// Export one SSE event payload as JSON; JS host owns stream cadence/lifecycle.
#[wasm_bindgen]
pub fn typed_render_sse(unix_seconds: u64, time_zone: Option<String>) -> String {
    let response = render_clock_sse_event_at_unix_seconds_response(
        unix_seconds,
        time_zone.as_deref().unwrap_or("UTC"),
    );

    render_response_json(response)
}

// Primary exported planner used by Worker: returns route/status/body/headers
// plan as JSON for host-side execution.
#[wasm_bindgen]
pub fn typed_handle_http(
    method: &str,
    path: &str,
    query: Option<String>,
    cookie: Option<String>,
    header_time_zone: Option<String>,
    hx_request: Option<String>,
    unix_seconds: u64,
) -> String {
    let plan = build_http_response_plan(
        method,
        path,
        query.as_deref().unwrap_or_default(),
        cookie.as_deref().unwrap_or_default(),
        header_time_zone.as_deref(),
        hx_request.as_deref(),
        unix_seconds,
    );

    serde_json::to_string(&plan).unwrap_or_else(|_| HTTP_PLAN_ERROR_JSON.to_string())
}

// Contract-focused tests for routing, rendering, parsing, and planner behavior.
#[cfg(test)]
mod tests {
    use super::{
        build_http_response_plan, decode_percent_component, format_clock_string,
        normalize_time_zone_value, parse_query_param_values,
        render_clock_sse_event_at_unix_seconds_response, render_home_html_at_unix_seconds_response,
        resolve_request_context_values, route_from, ROUTE_CLOCK_STREAM, ROUTE_HOME,
        ROUTE_NOT_FOUND, ROUTE_STATIC_ASSET, ROUTE_THEME, THEME_LIGHT,
    };

    #[test]
    fn formats_single_digits_and_boundaries() {
        assert_eq!(format_clock_string(9, 5, 7), Ok("09.05.07".to_string()));
        assert_eq!(format_clock_string(0, 0, 0), Ok("00.00.00".to_string()));
        assert_eq!(format_clock_string(23, 59, 59), Ok("23.59.59".to_string()));
        assert!(format_clock_string(24, 0, 0).is_err());
        assert!(format_clock_string(12, 60, 0).is_err());
        assert!(format_clock_string(12, 59, 60).is_err());
    }

    #[test]
    fn rust_router_matches_supported_and_rejects_unknown_routes() {
        assert_eq!(route_from(b"GET", b"/"), ROUTE_HOME);
        assert_eq!(route_from(b"HEAD", b"/"), ROUTE_HOME);
        assert_eq!(route_from(b"GET", b"/clock-stream"), ROUTE_CLOCK_STREAM);
        assert_eq!(route_from(b"POST", b"/theme"), ROUTE_THEME);
        assert_eq!(route_from(b"GET", b"/static/styles.css"), ROUTE_STATIC_ASSET);
        assert_eq!(route_from(b"HEAD", b"/static/styles.css"), ROUTE_STATIC_ASSET);

        assert_eq!(route_from(b"POST", b"/"), ROUTE_NOT_FOUND);
        assert_eq!(route_from(b"GET", b"/missing"), ROUTE_NOT_FOUND);
        assert_eq!(route_from(b"GET", b"/theme"), ROUTE_NOT_FOUND);
    }

    #[test]
    fn rust_renders_home_html_with_theme_timezone_and_github_footer() {
        let light = render_home_html_at_unix_seconds_response(0, None, THEME_LIGHT);
        assert_eq!(light.status, 200);
        assert!(light
            .body
            .contains("<time id=\"clock-time\" datetime=\"00:00:00\">00.00.00</time>"));
        assert!(light.body.contains("data-theme=\"light\""));
        assert!(light.body.contains("hx-post=\"/theme?theme=dark\""));
        assert!(light.body.contains("Switch to dark mode"));
        assert!(light.body.contains("sse-connect=\"/clock-stream\""));
        assert!(light.body.contains("class=\"github-link\""));
        assert!(light.body.contains("Source on GitHub"));
        assert!(!light.body.contains("Powered by"));

        let dark_tokyo =
            render_home_html_at_unix_seconds_response(0, Some("Asia/Tokyo"), "dark");
        assert_eq!(dark_tokyo.status, 200);
        assert!(dark_tokyo
            .body
            .contains("<time id=\"clock-time\" datetime=\"09:00:00\">09.00.00</time>"));
        assert!(dark_tokyo.body.contains("data-theme=\"dark\""));
        assert!(dark_tokyo.body.contains("hx-post=\"/theme?theme=light\""));
        assert!(dark_tokyo.body.contains("Switch to light mode"));
        assert!(dark_tokyo
            .body
            .contains("sse-connect=\"/clock-stream?tz=Asia%2fTokyo\""));
    }

    #[test]
    fn rust_normalizes_invalid_theme_and_time_zone() {
        let response = render_home_html_at_unix_seconds_response(0, Some("Mars/Olympus"), "sepia");
        assert_eq!(response.status, 200);
        assert!(response.body.contains("data-theme=\"light\""));
        assert!(response
            .body
            .contains("<time id=\"clock-time\" datetime=\"00:00:00\">00.00.00</time>"));

        assert_eq!(
            normalize_time_zone_value("  Asia/Tokyo  "),
            Some("Asia/Tokyo".to_string())
        );
        assert_eq!(normalize_time_zone_value("Mars/Olympus"), None);
        let overlong = format!("Asia/{}", "x".repeat(101));
        assert_eq!(normalize_time_zone_value(&overlong), None);
    }

    #[test]
    fn rust_parses_query_cookies_and_percent_encoding() {
        let (tz, theme, once) =
            parse_query_param_values("ignored=%GG&tz=Asia+Tokyo&theme=da+rk&once=+1");
        assert_eq!(tz, Some("Asia+Tokyo".to_string()));
        assert_eq!(theme, Some("da+rk".to_string()));
        assert_eq!(once, Some("+1".to_string()));

        assert_eq!(decode_percent_component("%FF"), None);

        let decoded = resolve_request_context_values(
            "tz=Asia%2FTokyo&theme=da%72k&once=%31",
            "",
            None,
            Some("true"),
        );
        assert_eq!(decoded.session_time_zone, Some("Asia/Tokyo".to_string()));
        assert_eq!(decoded.session_theme, "dark");
        assert!(decoded.once);
        assert!(decoded.hx);

        let invalid = resolve_request_context_values(
            "tz=Asia%2F&theme=%E0%A4%A&once=%GG",
            "clock_tz=Asia%2F; clock_theme=%E0%A4%A",
            None,
            Some("TRUE"),
        );
        assert_eq!(invalid.session_time_zone, None);
        assert_eq!(invalid.session_theme, "light");
        assert!(!invalid.once);
        assert!(!invalid.hx);
    }

    #[test]
    fn rust_renders_sse_event_for_unix_seconds_and_time_zone() {
        let response = render_clock_sse_event_at_unix_seconds_response(0, "Asia/Tokyo");
        assert_eq!(response.status, 200);
        assert!(response.body.starts_with("event: clock"));
        assert!(response
            .body
            .contains("<time id=\"clock-time\" datetime=\"09:00:00\">09.00.00</time>"));
    }

    #[test]
    fn rust_plans_routes_and_cookies_correctly() {
        let head_home = build_http_response_plan("HEAD", "/", "", "", None, None, 0);
        assert_eq!(head_home.route, ROUTE_HOME);
        assert_eq!(head_home.status, 200);
        assert_eq!(head_home.body, "");
        assert_eq!(
            head_home.content_type.as_deref(),
            Some("text/html; charset=utf-8")
        );

        let not_found =
            build_http_response_plan("GET", "/missing", "tz=Asia%2FTokyo", "", None, None, 0);
        assert_eq!(not_found.route, ROUTE_NOT_FOUND);
        assert_eq!(not_found.status, 404);
        assert_eq!(not_found.body, "Not Found");
        assert!(not_found.set_cookies.is_empty());

        let htmx_theme = build_http_response_plan(
            "POST",
            "/theme",
            "theme=dark&tz=Asia%2FTokyo",
            "",
            None,
            Some("true"),
            0,
        );
        assert_eq!(htmx_theme.status, 200);
        assert_eq!(htmx_theme.set_cookies.len(), 2);

        let redirect_theme = build_http_response_plan(
            "POST",
            "/theme",
            "theme=dark&tz=Asia%2FTokyo",
            "",
            None,
            None,
            0,
        );
        assert_eq!(redirect_theme.status, 303);
        assert_eq!(redirect_theme.location.as_deref(), Some("/"));
        assert_eq!(
            redirect_theme.set_cookies,
            vec!["clock_theme=dark; Path=/; Max-Age=2592000; SameSite=Lax".to_string()]
        );
    }
}
