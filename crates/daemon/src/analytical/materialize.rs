use super::assertions::record_assertion_failure_alert;
use super::{MaterializeReport, MaterializeRequest};
use crate::data_handlers::DaemonDatasetRuntime;
use crate::data_plane::resolve_table_upload_data_plane;
use crate::dataset_errors::dataset_error_to_anyhow;
use crate::state::AppState;
use anyhow::Result;
use kernel_app::dataset::{
    materialize_query_with_cap, CrystallizedUploadOutcome, DatasetError, MaterializeQueryInput,
    StagedTempFile,
};
use kernel_core::config::{Config, CredentialsFile};
use kernel_core::models::new_ulid;
use kernel_core::ops::ActorRef;
use kernel_store::dataset::WritePrecondition;
use kernel_sync::crypto::encrypt_segment;
use std::fs;

pub(crate) fn stage_materialized_parquet(
    state: &AppState,
    filename: &str,
    parquet_bytes: &[u8],
) -> Result<StagedTempFile> {
    let staged_dir = state.store.hydrated_cache_dir().join("materialized");
    fs::create_dir_all(&staged_dir)?;
    let stem = filename.strip_suffix(".parquet").unwrap_or(filename);
    let unique_name = format!("{}-{}.parquet", stem, new_ulid().to_ascii_lowercase());
    let staged_pq = staged_dir.join(unique_name);
    fs::write(&staged_pq, parquet_bytes)?;
    Ok(StagedTempFile::new(staged_pq))
}

pub(crate) struct CrystallizedUploadInput<'a> {
    pub uri: &'a str,
    pub slug: &'a str,
    pub current_version: &'a str,
    pub blake3_hash: &'a str,
    pub parquet_bytes: &'a [u8],
    pub local_blob_sha256: &'a str,
}

pub(crate) async fn persist_crystallized_storage(
    state: &AppState,
    live_cfg: &Config,
    live_creds: &CredentialsFile,
    pinned_sync_key: &std::result::Result<[u8; 32], String>,
    input: CrystallizedUploadInput<'_>,
) -> std::result::Result<CrystallizedUploadOutcome, DatasetError> {
    let want_encrypt = live_cfg.data_plane.encrypt_tables;
    let short_hash = &input.blake3_hash[..16];
    let Some(dp) = resolve_table_upload_data_plane(live_cfg, live_creds) else {
        let loc = state
            .store
            .managed_blob_path(input.local_blob_sha256)
            .to_string_lossy()
            .to_string();
        return Ok(CrystallizedUploadOutcome {
            source_url: String::new(),
            mount_name: "managed_local".into(),
            remote_prefix: String::new(),
            storage_location: loc,
            want_encrypt,
        });
    };

    let attempt_id = new_ulid().to_ascii_lowercase();
    let remote_key = format!(
        "{}crystallized/{}/{}-{}-{}.parquet{}",
        dp.key_prefix(),
        input.slug,
        input.current_version,
        short_hash,
        attempt_id,
        if want_encrypt { ".enc" } else { "" }
    );
    let wire_bytes = if want_encrypt {
        let key = pinned_sync_key
            .as_ref()
            .map_err(|e| DatasetError::BadRequest(e.clone()))?;
        encrypt_segment(key, &remote_key, input.parquet_bytes)
            .map_err(|e| DatasetError::Internal(e.to_string()))?
    } else {
        input.parquet_bytes.to_vec()
    };
    let wire_sz = wire_bytes.len() as i64;
    dp.write(&remote_key, wire_bytes)
        .await
        .map_err(|e| DatasetError::BadGateway(e.to_string()))?;
    state
        .store
        .record_data_plane_upload(
            &dp.upload_marker("crystallized", &format!("{}:{}", input.uri, remote_key)),
            &remote_key,
            "crystallized_parquet",
            input.blake3_hash,
            wire_sz,
            want_encrypt,
        )
        .map_err(|e| DatasetError::Internal(e.to_string()))?;
    let src_url = dp.format_source_url(&remote_key);
    Ok(CrystallizedUploadOutcome {
        source_url: src_url.clone(),
        mount_name: dp.mount_name().to_string(),
        remote_prefix: remote_key,
        storage_location: src_url,
        want_encrypt,
    })
}

pub(crate) async fn materialize_and_verify_app(
    state: &AppState,
    actor: ActorRef,
    scope_id: &str,
    read_cap: &kernel_app::common::CallerReadCap,
    req: &MaterializeRequest,
) -> std::result::Result<MaterializeReport, DatasetError> {
    let runtime = DaemonDatasetRuntime::with_read_cap(state, read_cap.clone());
    let input = MaterializeQueryInput {
        sql: req.sql.clone(),
        slug: req.slug.clone(),
        title: req.title.clone(),
        description: req.description.clone(),
        virtual_path: req.virtual_path.clone(),
        recipe_uri: req.recipe_uri.clone(),
        derived_from: req.derived_from.clone(),
        tags: req.tags.clone(),
        assets: req.assets.clone(),
        assertions: req.assertions.clone(),
        max_rows: req.max_rows,
        max_cloud_files: req.max_cloud_files,
        precondition: WritePrecondition::from_optional_revision(req.expected_revision.as_deref()),
        resolve_conflicts: req.resolve_conflicts.clone(),
    };
    let out =
        materialize_query_with_cap(&state.store, &runtime, actor.clone(), scope_id, read_cap, &input)
            .await?;
    state.emit("asset_materialized", &out.asset_id, None, None);
    if let Some(alert) = out.failure_alert {
        record_assertion_failure_alert(
            state,
            actor,
            scope_id,
            &alert.entity_ref,
            &alert.title,
            &out.assertions,
        );
    }
    Ok(MaterializeReport {
        ok: out.ok,
        asset_id: out.asset_id,
        asset_uri: out.asset_uri,
        version: out.version,
        revision: out.revision,
        publication_id: out.publication_id,
        storage_location: out.storage_location,
        row_count: out.row_count,
        byte_size: out.byte_size,
        blake3_hash: out.blake3_hash,
        columns: out.columns,
        verification_status: out.verification_status,
        assertions: out.assertions,
    })
}

/// Materialize a read-only analytical SQL query into an immutable ZSTD Parquet artifact,
/// run deterministic CPU assertions to gate `draft -> verified` promotion, upload to the
/// OpenDAL Data Plane (`crystallized/<slug>/v<N>-<blake3_16>.parquet`) when enabled
/// (or local managed blob otherwise), and register the crystallized Asset + lineage.
pub async fn materialize_and_verify(
    state: &AppState,
    actor: ActorRef,
    scope_id: &str,
    req: &MaterializeRequest,
) -> Result<MaterializeReport> {
    let facts = kernel_app::common::RequestFacts {
        header_scope: (!scope_id.trim().is_empty()).then(|| scope_id.to_string()),
        ..Default::default()
    };
    let cap = kernel_app::common::CallerScopeCap::derive(
        &state.store,
        &facts,
        kernel_app::common::ScopePreset::ScopedAction,
        None,
    )
    .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let eff_cap = cap
        .monotonic_mutation_read_cap(&state.store, true)
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    materialize_and_verify_app(state, actor, scope_id, &eff_cap, req)
        .await
        .map_err(dataset_error_to_anyhow)
}
