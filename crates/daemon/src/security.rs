use crate::state::{AllowedHostsPolicy, AppState};
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use kernel_core::config::{extract_authority_host, extract_authority_host_port};
use serde_json::json;

#[derive(Clone, Copy, Debug)]
pub struct VerifiedBrowserUiRequest;

/// Marker inserted by `tcp_security_middleware` when a request was authenticated via a valid
/// HttpOnly auth cookie (instance-scoped or legacy `wb_auth`), enabling sliding cookie renewal.
#[derive(Clone, Copy, Debug)]
pub struct CookieAuthenticatedRequest;

/// Constant-time secret token comparison via fixed-length BLAKE3 digest equality
/// (eliminates early-exit timing and length-leak side channels).
pub(crate) fn constant_time_str_eq(a: &str, b: &str) -> bool {
    blake3::hash(a.as_bytes()) == blake3::hash(b.as_bytes())
}

/// Security boundary enforced on localhost TCP HTTP listeners:
/// 1. Strict `Host` allowlist (`127.0.0.1` / `localhost` / `[::1]` + `config.toml` `allowed_hosts`
///    + machine-local `run/remote.state.json`) -> blocks DNS Rebinding.
/// 2. Strict `Origin` allowlist (port-bound on loopback; HTTPS-only for L7 dynamic hosts;
///    required on cookie-authenticated state-mutating requests) -> blocks cross-site & cross-port CSRF.
/// 3. Bearer token or HttpOnly auth cookie (constant-time verified) -> blocks unauthorized callers.
pub async fn tcp_security_middleware(
    State(state): State<AppState>,
    mut req: Request<Body>,
    next: Next,
) -> Response {
    let path = req.uri().path();
    let policy = state.registry.allowed_hosts_policy();
    if !host_allowed(&req, &policy) {
        return forbidden("invalid Host header (DNS rebinding guard)");
    }

    // Allow health check and static UI shell GETs without prior cookie.
    if path == "/healthz" {
        return next.run(req).await;
    }
    if req.method() == axum::http::Method::GET
        && !path.starts_with("/api/")
        && path != "/auth/exchange"
    {
        return next.run(req).await;
    }

    let mut allowed_browser_origin = false;
    if let Some(origin_hdr) = req.headers().get(header::ORIGIN) {
        let Ok(origin) = origin_hdr.to_str() else {
            return forbidden("invalid Origin header (CSRF guard)");
        };
        if !origin_allowed(origin, &policy, state.http_port) {
            return forbidden("invalid Origin header (CSRF guard)");
        }
        allowed_browser_origin = true;
    }

    // Allow token / pairing-code exchange after Host + Origin CSRF validation.
    if path == "/auth/exchange" {
        return next.run(req).await;
    }

    let cookie_name = state.auth_cookie_name();
    let cookie_authed =
        headers_have_valid_auth_cookie(req.headers(), &state.auth_token, &cookie_name);
    let bearer_authed = has_valid_bearer(&req, &state.auth_token);
    if !cookie_authed && !bearer_authed {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({ "error": "unauthorized: missing or invalid bearer token" })),
        )
            .into_response();
    }
    let is_safe_method = matches!(
        *req.method(),
        axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS
    );
    if cookie_authed && !bearer_authed && !is_safe_method && !allowed_browser_origin {
        return forbidden("missing Origin header on cookie-authenticated mutation (CSRF guard)");
    }
    if cookie_authed {
        req.extensions_mut().insert(CookieAuthenticatedRequest);
    }
    if allowed_browser_origin && cookie_authed {
        req.extensions_mut().insert(VerifiedBrowserUiRequest);
    }

    next.run(req).await
}

pub(crate) fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn host_allowed(req: &Request<Body>, policy: &AllowedHostsPolicy) -> bool {
    let Some(host_hdr) = req.headers().get(header::HOST) else {
        return false;
    };
    let Ok(raw_host) = host_hdr.to_str() else {
        return false;
    };
    let Some(host) = extract_authority_host(raw_host) else {
        return false;
    };
    is_loopback_host(&host) || policy.allows_host(&host)
}

pub(crate) fn origin_allowed(
    origin: &str,
    policy: &AllowedHostsPolicy,
    expected_http_port: u16,
) -> bool {
    let (is_https, authority) = if let Some(rest) = origin.strip_prefix("http://") {
        (false, rest)
    } else if let Some(rest) = origin.strip_prefix("https://") {
        (true, rest)
    } else {
        return false;
    };
    let Some((host, port_opt)) = extract_authority_host_port(authority) else {
        return false;
    };
    if !is_https && is_loopback_host(&host) {
        return expected_http_port == 0 || port_opt.unwrap_or(80) == expected_http_port;
    }
    policy.allows_origin(is_https, &host)
}

fn has_valid_bearer(req: &Request<Body>, expected: &str) -> bool {
    if let Some(auth) = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(tok) = auth.strip_prefix("Bearer ") {
            if constant_time_str_eq(tok.trim(), expected) {
                return true;
            }
        }
    }
    false
}

pub(crate) fn headers_have_valid_auth_cookie(
    headers: &axum::http::HeaderMap,
    expected: &str,
    instance_cookie_name: &str,
) -> bool {
    for cookie_hdr in headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
    {
        for part in cookie_hdr.split(';') {
            if let Some((raw_name, raw_val)) = part.split_once('=') {
                let name = raw_name.trim();
                if (name == instance_cookie_name
                    || name == kernel_core::protocol::AUTH_COOKIE_NAME)
                    && constant_time_str_eq(raw_val.trim(), expected)
                {
                    return true;
                }
            }
        }
    }
    false
}

fn forbidden(msg: &str) -> Response {
    (StatusCode::FORBIDDEN, axum::Json(json!({ "error": msg }))).into_response()
}
