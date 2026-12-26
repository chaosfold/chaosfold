use crate::state::AppState;
use axum::extract::State;
use axum::http::{header, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Response};
use std::path::{Path, PathBuf};

include!(concat!(env!("OUT_DIR"), "/embedded_ui.rs"));

/// Discover built web UI directory (`web-ui/dist`).
pub fn resolve_ui_dir(override_dir: Option<&Path>) -> Option<PathBuf> {
    let env_dir = std::env::var(kernel_core::branding::ENV_UI_DIR).ok();
    let exe_path = std::env::current_exe().ok();
    resolve_ui_dir_with(
        override_dir,
        env_dir.as_deref(),
        exe_path.as_deref(),
        Path::new("."),
    )
}

/// Pure helper for deterministic UI directory discovery.
pub fn resolve_ui_dir_with(
    override_dir: Option<&Path>,
    env_dir: Option<&str>,
    exe_path: Option<&Path>,
    cwd: &Path,
) -> Option<PathBuf> {
    if let Some(p) = override_dir {
        if p.join("index.html").is_file() {
            return Some(p.to_path_buf());
        }
    }
    if let Some(env_dir) = env_dir {
        let p = PathBuf::from(env_dir);
        if p.join("index.html").is_file() {
            return Some(p);
        }
    }
    if let Some(dir) = exe_path.and_then(Path::parent) {
        for rel in ["web-ui/dist", "../web-ui/dist", "../../web-ui/dist"] {
            let candidate = dir.join(rel);
            if candidate.join("index.html").is_file() {
                return Some(candidate);
            }
        }
    }
    let cwd_candidate = cwd.join("web-ui/dist");
    if cwd_candidate.join("index.html").is_file() {
        return Some(cwd_candidate);
    }
    None
}

pub async fn serve_ui(State(state): State<AppState>, uri: Uri) -> Response {
    let raw_path = uri.path().trim_start_matches('/');
    if raw_path == "api" || raw_path.starts_with("api/") {
        return (StatusCode::NOT_FOUND, "API route not found").into_response();
    }
    let rel_path = if raw_path.is_empty() {
        "index.html"
    } else {
        raw_path
    };

    let Some(root) = state.ui_dir.as_deref() else {
        return serve_embedded_ui(rel_path, EMBEDDED_UI_FILES);
    };

    let Ok(canonical_root) = std::fs::canonicalize(root) else {
        return (StatusCode::NOT_FOUND, "UI directory missing").into_response();
    };

    let candidate = canonical_root.join(rel_path);
    let target = match std::fs::canonicalize(&candidate) {
        Ok(p) if p.starts_with(&canonical_root) && p.is_file() => p,
        _ => {
            // If the path looks like an asset file with an extension, return 404;
            // otherwise serve index.html for SPA client-side routes.
            if rel_path.starts_with("assets/") || rel_path.contains('.') {
                return (StatusCode::NOT_FOUND, "Not found").into_response();
            }
            canonical_root.join("index.html")
        }
    };

    let is_hashed_asset = target
        .strip_prefix(&canonical_root)
        .ok()
        .and_then(|p| p.to_str())
        .map(|s| s.starts_with("assets/"))
        .unwrap_or(false);

    match tokio::fs::read(&target).await {
        Ok(bytes) => build_asset_response(&target, is_hashed_asset, bytes),
        Err(_) => (StatusCode::NOT_FOUND, "UI asset not found").into_response(),
    }
}

pub fn serve_embedded_ui(rel_path: &str, bundle: &[(&str, &[u8])]) -> Response {
    if bundle.is_empty() {
        return (
            StatusCode::OK,
            Html(format!(
                "<!doctype html><html><body style='font-family:system-ui;padding:2rem;max-width:640px;margin:auto'>\
                <h2>{} Web UI not built yet</h2>\
                <p>Build <code>web-ui/</code> with <code>npm install && npm run build</code> or pass <code>--ui-dir &lt;path&gt;</code>.</p>\
                </body></html>",
                kernel_core::branding::APP_NAME
            )),
        )
            .into_response();
    }

    if let Some((path, bytes)) = bundle.iter().find(|(p, _)| *p == rel_path) {
        let is_hashed = path.starts_with("assets/");
        return build_asset_response(Path::new(path), is_hashed, bytes.to_vec());
    }

    if rel_path.starts_with("assets/") || rel_path.contains('.') {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    }

    if let Some((_, bytes)) = bundle.iter().find(|(p, _)| *p == "index.html") {
        return build_asset_response(Path::new("index.html"), false, bytes.to_vec());
    }

    (StatusCode::NOT_FOUND, "UI asset not found").into_response()
}

fn build_asset_response(path: &Path, is_hashed_asset: bool, bytes: Vec<u8>) -> Response {
    let mime = mime_for_path(path);
    let cache_ctrl = if is_hashed_asset {
        "public, max-age=31536000, immutable"
    } else {
        "no-store, no-cache, must-revalidate"
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, cache_ctrl),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        bytes,
    )
        .into_response()
}

fn mime_for_path(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
