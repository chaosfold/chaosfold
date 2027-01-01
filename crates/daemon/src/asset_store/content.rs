use crate::analytical::{hydrate_cloud_asset_for_sql, infer_asset_format};
use crate::data_handlers::{
    is_managed_versioned_dataset, materialize_data_artifact_version_resolved,
};
use crate::external_assets::{
    guess_mime, read_asset_content_preview_with_cache, read_bounded_local_file,
    ContentPreviewOutcome, MAX_REMOTE_PREVIEW_BYTES,
};
use crate::handlers::err_resp;
use crate::state::AppState;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use kernel_core::models::AssetRecord;
use kernel_core::skill_bundle::has_inline_skill_content;
use kernel_data::{preview_parquet_bytes, AnalyticalFormat};
use serde_json::json;
use std::path::{Path, PathBuf};

fn resolve_mime_for_path(path: &Path, explicit_mime: &str) -> String {
    if !explicit_mime.is_empty() {
        return explicit_mime.to_string();
    }
    guess_mime(&path.to_string_lossy())
}

fn is_active_web_mime(mime: &str) -> bool {
    let base = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        base.as_str(),
        "text/html"
            | "application/xhtml+xml"
            | "image/svg+xml"
            | "text/xml"
            | "application/xml"
            | "text/javascript"
            | "application/javascript"
            | "application/ecmascript"
    )
}

fn json_preview_response(
    content_type: &str,
    cache_control: &'static str,
    body: Vec<u8>,
) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type.to_string()),
            (header::CACHE_CONTROL, cache_control.to_string()),
            (header::VARY, kernel_core::protocol::HEADER_SPACE.to_string()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
        ],
        body,
    )
        .into_response()
}

fn format_bytes_preview_response(
    bytes: Vec<u8>,
    mime_type: String,
    cache_control: &'static str,
    want_preview: bool,
) -> Response {
    if want_preview {
        if bytes.starts_with(b"PAR1") || mime_type.contains("parquet") {
            if let Ok(tbl) = preview_parquet_bytes(&bytes, 50) {
                return json_preview_response(
                    kernel_core::protocol::MIME_TABLE_PREVIEW,
                    cache_control,
                    serde_json::to_vec(&tbl).unwrap_or_default(),
                );
            }
        }
        if std::str::from_utf8(&bytes).is_err() || bytes.contains(&0) {
            let meta = json!({
                "preview_kind": "binary",
                "mime_type": mime_type,
                "byte_size": bytes.len(),
            });
            return json_preview_response(
                kernel_core::protocol::MIME_BINARY_PREVIEW,
                cache_control,
                serde_json::to_vec(&meta).unwrap_or_default(),
            );
        }
    }
    let mut resp = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, mime_type.clone()),
            (header::CACHE_CONTROL, cache_control.to_string()),
            (header::VARY, kernel_core::protocol::HEADER_SPACE.to_string()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox".to_string(),
            ),
        ],
        bytes,
    )
        .into_response();
    if is_active_web_mime(&mime_type) {
        resp.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            header::HeaderValue::from_static("attachment"),
        );
    }
    resp
}

fn read_staged_content_response(
    path: &Path,
    explicit_mime: &str,
    cache_control: &'static str,
    want_preview: bool,
) -> Response {
    match read_bounded_local_file(path, MAX_REMOTE_PREVIEW_BYTES) {
        Ok(bytes) => {
            let mime = resolve_mime_for_path(path, explicit_mime);
            format_bytes_preview_response(bytes, mime, cache_control, want_preview)
        }
        Err(e) => {
            let msg = e.to_string();
            let status = if msg.contains("inline preview limit") {
                StatusCode::PAYLOAD_TOO_LARGE
            } else if e
                .downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
            {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            err_resp(status, msg)
        }
    }
}

fn existing_managed_blob_path(state: &AppState, asset: &AssetRecord) -> Option<PathBuf> {
    if asset.storage_mode == "managed" && !asset.local_blob_sha256.is_empty() {
        let p = state.store.managed_blob_path(&asset.local_blob_sha256);
        p.is_file().then_some(p)
    } else {
        None
    }
}

/// Unified longitudinal content & preview resolver for `GET /api/v1/assets/{id}/content`.
/// Transparently bridges local managed blobs, `data://` Data Plane artifacts, portable inline
/// skill bundles, and L3-cached object-storage files.
pub async fn resolve_asset_content_response(
    state: &AppState,
    asset: &AssetRecord,
    subpath: Option<&str>,
    want_preview: bool,
) -> Response {
    if is_managed_versioned_dataset(asset) {
        let trimmed_sub = subpath.unwrap_or("").trim();
        let ver_opt = (!trimmed_sub.is_empty()).then_some(trimmed_sub);
        return match materialize_data_artifact_version_resolved(state, asset, ver_opt).await {
            Ok(mat) => {
                // S5_05: Only exact immutable `PublicationId` selectors may be cached as
                // `immutable`; mutable heads (`None`, `latest`, `head`) and mutable version
                // labels (`v1`) MUST return `private, no-store`.
                let cache_control = if mat.immutable_selector {
                    "private, max-age=31536000, immutable"
                } else {
                    "private, no-store"
                };
                read_staged_content_response(&mat.path, &mat.mime_type, cache_control, want_preview)
            }
            Err(e) => err_resp(StatusCode::NOT_FOUND, e.to_string()),
        };
    }

    let existing_managed = existing_managed_blob_path(state, asset);
    if existing_managed.is_none()
        && asset.source_url.starts_with("fs://")
        && !asset.remote_prefix.is_empty()
    {
        let fmt = infer_asset_format(asset).unwrap_or(AnalyticalFormat::Parquet);
        return match hydrate_cloud_asset_for_sql(state, asset, &fmt, None, 1).await {
            Ok(staged) => read_staged_content_response(
                &staged,
                &asset.mime_type,
                "private, no-store",
                want_preview,
            ),
            Err(e) => err_resp(StatusCode::NOT_FOUND, e.to_string()),
        };
    }

    if existing_managed.is_none()
        && asset.storage_mode == "managed"
        && asset.source_url.is_empty()
        && !has_inline_skill_content(&asset.schema)
    {
        return err_resp(
            StatusCode::NOT_FOUND,
            "local managed blob is not present on this device and no remote Data Plane URL is configured",
        );
    }

    let (live_cfg, live_creds) = state.store.live_config_and_credentials();
    match read_asset_content_preview_with_cache(
        &live_cfg,
        &live_creds,
        asset,
        subpath,
        existing_managed,
        Some((state.store.as_ref(), state.hydrated_cache.as_ref())),
    )
    .await
    {
        ContentPreviewOutcome::Bytes {
            bytes,
            mime_type,
            cache_control,
        } => format_bytes_preview_response(bytes, mime_type, cache_control, want_preview),
        ContentPreviewOutcome::Error {
            status_code,
            message,
        } => err_resp(
            StatusCode::from_u16(status_code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            message,
        ),
    }
}
