use axum::body::{Body, HttpBody};
use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use flate2::write::GzEncoder;
use flate2::Compression;
use std::io::Write;

pub const MIN_GZIP_BYTES: u64 = 1024;
pub const MAX_GZIP_BODY_BYTES: u64 = 32 * 1024 * 1024;
const GZIP_LEVEL: u32 = 4;

/// Negotiated HTTP gzip compression for the TCP browser/remote HTTP listener.
///
/// Safety invariants:
/// - Never mounted on the UDS CLI listener (`enforce_tcp_security == false`).
/// - Skips SSE (`/api/v1/events` and `text/event-stream`) and unbounded streams
///   (`size_hint().exact().is_none()`) so live events are never buffered.
/// - Skips auth token/pairing endpoints (`/auth/exchange`, `/api/v1/auth/pair`)
///   as BREACH defense-in-depth.
/// - Strict content-type allowlist skips pre-compressed media/binaries (PNG/WebP/WOFF2/Parquet).
pub async fn tcp_gzip_middleware(req: Request<Body>, next: Next) -> Response {
    let path = req.uri().path();
    let skip_path =
        path == "/api/v1/events" || path == "/auth/exchange" || path == "/api/v1/auth/pair";
    let is_head = req.method() == Method::HEAD;
    let accepts_gzip = client_accepts_gzip(req.headers());

    let resp = next.run(req).await;
    if skip_path || is_head {
        return resp;
    }
    compress_response_with_limits(resp, accepts_gzip, MIN_GZIP_BYTES, MAX_GZIP_BODY_BYTES).await
}

pub fn client_accepts_gzip(headers: &HeaderMap) -> bool {
    for value in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(raw) = value.to_str() else {
            continue;
        };
        for token in raw.split(',') {
            let mut parts = token.split(';');
            let encoding = parts.next().unwrap_or_default().trim();
            if !encoding.eq_ignore_ascii_case("gzip") {
                continue;
            }
            let mut rejected = false;
            for param in parts {
                let p = param.trim();
                if let Some(q_val) = p.strip_prefix("q=").or_else(|| p.strip_prefix("Q=")) {
                    if q_val.trim().parse::<f32>().ok().is_some_and(|q| q <= 0.0) {
                        rejected = true;
                    }
                }
            }
            if !rejected {
                return true;
            }
        }
    }
    false
}

pub fn is_compressible_content_type(headers: &HeaderMap) -> bool {
    let Some(raw) = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let essence = raw.split(';').next().unwrap_or_default().trim();
    essence.eq_ignore_ascii_case("application/json")
        || essence.eq_ignore_ascii_case("application/javascript")
        || essence.eq_ignore_ascii_case("text/javascript")
        || essence.eq_ignore_ascii_case("text/css")
        || essence.eq_ignore_ascii_case("text/html")
        || essence.eq_ignore_ascii_case("text/plain")
        || essence.eq_ignore_ascii_case("text/csv")
        || essence.eq_ignore_ascii_case("text/markdown")
        || essence.eq_ignore_ascii_case("image/svg+xml")
}

pub fn ensure_vary_accept_encoding(headers: &mut HeaderMap) {
    let already_varies = headers.get_all(header::VARY).iter().any(|v| {
        v.to_str().ok().is_some_and(|s| {
            s.split(',')
                .any(|item| item.trim().eq_ignore_ascii_case("accept-encoding"))
        })
    });
    if !already_varies {
        headers.append(header::VARY, HeaderValue::from_static("accept-encoding"));
    }
}

pub fn gzip_bytes(input: &[u8]) -> Vec<u8> {
    let mut encoder =
        GzEncoder::new(Vec::with_capacity(input.len() / 3), Compression::new(GZIP_LEVEL));
    encoder.write_all(input).expect("in-memory gzip write");
    encoder.finish().expect("in-memory gzip finish")
}

pub async fn compress_response_with_limits(
    mut resp: Response,
    accepts_gzip: bool,
    min_bytes: u64,
    max_bytes: u64,
) -> Response {
    if !resp.status().is_success() || resp.status() == StatusCode::NO_CONTENT {
        return resp;
    }
    if resp.headers().contains_key(header::CONTENT_ENCODING) {
        return resp;
    }
    if !is_compressible_content_type(resp.headers()) {
        return resp;
    }
    ensure_vary_accept_encoding(resp.headers_mut());
    if !accepts_gzip {
        return resp;
    }
    let Some(exact_len) = resp.body().size_hint().exact() else {
        return resp;
    };
    if exact_len < min_bytes || exact_len > max_bytes {
        return resp;
    }

    let (mut parts, body) = resp.into_parts();
    let Ok(raw) = axum::body::to_bytes(body, max_bytes as usize).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let compressed = gzip_bytes(&raw);
    if compressed.len() >= raw.len() {
        return Response::from_parts(parts, Body::from(raw));
    }
    parts
        .headers
        .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    parts
        .headers
        .insert(header::CONTENT_LENGTH, HeaderValue::from(compressed.len()));
    Response::from_parts(parts, Body::from(compressed))
}
