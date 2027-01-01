//! Live daemon runtime adapter satisfying `kernel_app::dataset::DatasetRuntimePort` (`Wave 2D`).
//! Captures a single `(Config, CredentialsFile)` generation at construction so preparation,
//! encryption policy, and remote upload never drift mid-operation (`P1-01`).

use super::materialize::{
    read_materialized_artifact_bytes_with_snapshot, DatasetReadSnapshot,
};
use crate::analytical::{
    catalog_table_name_for_asset_scoped, collect_catalog_sql_tables_scoped,
    persist_crystallized_storage, resolve_complete_sources_for_sql, stage_materialized_parquet,
    CrystallizedUploadInput, SqlSourceError,
};
use crate::data_plane::{resolve_table_upload_data_plane, TableUploadDataPlane};
use crate::state::AppState;
use crate::view_handlers::{
    build_data_put_view_hint, check_active_head_views_for_dataset,
    pre_commit_data_put_batch_gate_err, InMemoryDatasetCandidate,
};
use kernel_app::common::{CallerReadCap, ControlPlaneError};
use kernel_app::dataset::{
    AppFuture, CrystallizedUploadOutcome, DatasetError, DatasetRuntimePort, StagedTempFile,
    StructuredUploadPlan, UploadedLocation, ViewGateCandidate, ViewGateOutcome,
};
use kernel_core::config::{Config, CredentialsFile};
use kernel_core::models::{new_ulid, strip_structured_data_scheme, AssetRecord};
use kernel_data::AnalyticalTableSource;
use kernel_sync::crypto::encrypt_segment;
use serde_json::Value;
use std::collections::HashSet;

async fn reuse_live_remote_if_unchanged(
    dp: &TableUploadDataPlane,
    plan: &StructuredUploadPlan<'_>,
) -> Option<UploadedLocation> {
    if plan.changed {
        return None;
    }
    let existing = plan.existing?;
    if existing.remote_prefix.is_empty() || existing.mount_name != dp.mount_name() {
        return None;
    }
    let prev_enc = existing
        .provenance
        .get("encrypted")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || existing.remote_prefix.ends_with(".enc");
    if prev_enc != plan.want_encrypt {
        return None;
    }
    let expected_prefix = format!(
        "{}artifacts/{}/{}/{}/{}-",
        dp.key_prefix(),
        plan.parsed.namespace,
        plan.parsed.owner_slug,
        plan.parsed.name,
        plan.version
    );
    let expected_src = dp.format_source_url(&existing.remote_prefix);
    if !existing.remote_prefix.starts_with(&expected_prefix)
        || existing.source_url != expected_src
        || !dp.exists(&existing.remote_prefix).await
    {
        return None;
    }
    Some(UploadedLocation {
        source_url: expected_src,
        mount_name: existing.mount_name.clone(),
        remote_prefix: existing.remote_prefix.clone(),
        encrypted: prev_enc,
    })
}

async fn upload_structured_bytes(
    state: &AppState,
    live_cfg: &Config,
    live_creds: &CredentialsFile,
    pinned_sync_key: &std::result::Result<[u8; 32], String>,
    plan: StructuredUploadPlan<'_>,
) -> Result<UploadedLocation, DatasetError> {
    let Some(dp) = resolve_table_upload_data_plane(live_cfg, live_creds) else {
        return Ok(UploadedLocation {
            source_url: String::new(),
            mount_name: "managed_local".into(),
            remote_prefix: String::new(),
            encrypted: plan.want_encrypt,
        });
    };
    if let Some(reused) = reuse_live_remote_if_unchanged(&dp, &plan).await {
        return Ok(reused);
    }
    let attempt_id = new_ulid().to_ascii_lowercase();
    let rel_art_key = format!(
        "artifacts/{}/{}/{}/{}-{}-{}.{}{}",
        plan.parsed.namespace,
        plan.parsed.owner_slug,
        plan.parsed.name,
        plan.version,
        &plan.blake3_hash[..16],
        attempt_id,
        plan.ext,
        if plan.want_encrypt { ".enc" } else { "" }
    );
    let remote_key = format!("{}{}", dp.key_prefix(), rel_art_key);
    let wire_bytes = if plan.want_encrypt {
        let key = pinned_sync_key.as_ref().map_err(|_| {
            DatasetError::BadRequest(format!(
                "encrypted {} data put requires ~/{}/sync.key or {}",
                kernel_core::branding::CLI_BIN,
                kernel_core::branding::DEFAULT_HOME_DIR_NAME,
                kernel_core::branding::ENV_SYNC_KEY
            ))
        })?;
        encrypt_segment(key, &remote_key, plan.plain_bytes).expect("encrypt artifact")
    } else {
        plan.plain_bytes.to_vec()
    };
    dp.write(&remote_key, wire_bytes.clone())
        .await
        .map_err(|e| DatasetError::BadGateway(format!("Data Plane upload failed: {}", e)))?;
    let _ = state.store.record_data_plane_upload(
        &dp.upload_marker(
            "data_artifact",
            &format!("{}:{}", plan.parsed.base_uri, remote_key),
        ),
        &remote_key,
        plan.kind,
        plan.blake3_hash,
        wire_bytes.len() as i64,
        plan.want_encrypt,
    );
    Ok(UploadedLocation {
        source_url: dp.format_source_url(&remote_key),
        mount_name: dp.mount_name().to_string(),
        remote_prefix: remote_key,
        encrypted: plan.want_encrypt,
    })
}

fn build_promoted_remote_key(
    dp: &TableUploadDataPlane,
    asset: &AssetRecord,
    target_kind: &str,
    next_ver: &str,
    blake3_hash: &str,
    want_enc: bool,
) -> String {
    let attempt_id = new_ulid().to_ascii_lowercase();
    let ext = if target_kind == "structured_json" {
        "json"
    } else {
        "parquet"
    };
    let enc_sfx = if want_enc { ".enc" } else { "" };
    if let Some(slug) = asset.uri.strip_prefix("dataset://crystallized/") {
        format!(
            "{}crystallized/{}/{}-{}-{}.parquet{}",
            dp.key_prefix(),
            slug,
            next_ver,
            &blake3_hash[..16],
            attempt_id,
            enc_sfx
        )
    } else {
        let rel_base = strip_structured_data_scheme(&asset.uri).unwrap_or(&asset.uri);
        format!(
            "{}artifacts/{}/{}-{}-{}.{}{}",
            dp.key_prefix(),
            rel_base,
            next_ver,
            &blake3_hash[..16],
            attempt_id,
            ext,
            enc_sfx
        )
    }
}

async fn upload_promoted_bytes(
    rt: &DaemonDatasetRuntime<'_>,
    asset: &AssetRecord,
    target_kind: &str,
    next_ver: &str,
    plain_bytes: &[u8],
    branch_encrypted: bool,
) -> Result<UploadedLocation, DatasetError> {
    let blake3_hash = blake3::hash(plain_bytes).to_hex().to_string();
    let want_enc = branch_encrypted || rt.snap.cfg.data_plane.encrypt_tables;
    let Some(dp) = resolve_table_upload_data_plane(&rt.snap.cfg, &rt.snap.creds) else {
        return Ok(UploadedLocation {
            source_url: String::new(),
            mount_name: "managed_local".into(),
            remote_prefix: String::new(),
            encrypted: want_enc,
        });
    };
    let remote_key =
        build_promoted_remote_key(&dp, asset, target_kind, next_ver, &blake3_hash, want_enc);
    let wire = if want_enc {
        let key = rt.snap.sync_key.as_ref().map_err(|_| {
            DatasetError::BadRequest("encrypted conflict resolution requires sync.key".into())
        })?;
        encrypt_segment(key, &remote_key, plain_bytes).expect("encrypt promoted branch")
    } else {
        plain_bytes.to_vec()
    };
    dp.write(&remote_key, wire.clone())
        .await
        .map_err(|e| DatasetError::BadGateway(format!("Data Plane upload failed: {}", e)))?;
    let _ = rt.state.store.record_data_plane_upload(
        &dp.upload_marker("data_artifact", &format!("{}:{}", asset.uri, remote_key)),
        &remote_key,
        target_kind,
        &blake3_hash,
        wire.len() as i64,
        want_enc,
    );
    Ok(UploadedLocation {
        source_url: dp.format_source_url(&remote_key),
        mount_name: dp.mount_name().to_string(),
        remote_prefix: remote_key,
        encrypted: want_enc,
    })
}

/// Live daemon collaborator satisfying [`DatasetRuntimePort`] bound to ONE atomic
/// `(config, creds, sync_key)` generation and an explicit monotonic [`CallerReadCap`].
pub(crate) struct DaemonDatasetRuntime<'a> {
    state: &'a AppState,
    snap: DatasetReadSnapshot,
    snap_lock_err: Option<String>,
    read_cap: CallerReadCap,
}

impl<'a> DaemonDatasetRuntime<'a> {
    pub(crate) fn with_read_cap(state: &'a AppState, read_cap: CallerReadCap) -> Self {
        match DatasetReadSnapshot::capture(&state.store) {
            Ok(snap) => Self {
                state,
                snap,
                snap_lock_err: None,
                read_cap,
            },
            Err(err) => {
                let err_msg = err.to_string();
                let (cfg, creds) = state.store.live_config_and_credentials();
                Self {
                    state,
                    snap: DatasetReadSnapshot {
                        cfg,
                        creds,
                        sync_key: Err(err_msg.clone()),
                    },
                    snap_lock_err: Some(err_msg),
                    read_cap,
                }
            }
        }
    }
}

impl DatasetRuntimePort for DaemonDatasetRuntime<'_> {
    fn live_config(&self) -> Config {
        self.snap.cfg.clone()
    }

    fn caller_read_cap(&self) -> Option<&CallerReadCap> {
        Some(&self.read_cap)
    }

    fn read_publication_bytes<'a>(
        &'a self,
        asset: &'a AssetRecord,
        selector: Option<&'a str>,
    ) -> AppFuture<'a, Result<Vec<u8>, DatasetError>> {
        Box::pin(async move {
            if let Some(ref err) = self.snap_lock_err {
                return Err(DatasetError::Internal(err.clone()));
            }
            read_materialized_artifact_bytes_with_snapshot(self.state, asset, selector, &self.snap)
                .await
        })
    }

    fn can_upload_data_plane(&self) -> bool {
        resolve_table_upload_data_plane(&self.snap.cfg, &self.snap.creds).is_some()
    }

    fn upload_structured_publication<'a>(
        &'a self,
        plan: StructuredUploadPlan<'a>,
    ) -> AppFuture<'a, Result<UploadedLocation, DatasetError>> {
        Box::pin(async move {
            if let Some(ref err) = self.snap_lock_err {
                return Err(DatasetError::Internal(err.clone()));
            }
            upload_structured_bytes(
                self.state,
                &self.snap.cfg,
                &self.snap.creds,
                &self.snap.sync_key,
                plan,
            )
            .await
        })
    }

    fn upload_promoted_publication<'a>(
        &'a self,
        asset: &'a AssetRecord,
        target_kind: &'a str,
        next_ver: &'a str,
        plain_bytes: &'a [u8],
        branch_encrypted: bool,
    ) -> AppFuture<'a, Result<UploadedLocation, DatasetError>> {
        Box::pin(async move {
            if let Some(ref err) = self.snap_lock_err {
                return Err(DatasetError::Internal(err.clone()));
            }
            upload_promoted_bytes(self, asset, target_kind, next_ver, plain_bytes, branch_encrypted)
                .await
        })
    }

    fn upload_crystallized_publication<'a>(
        &'a self,
        uri: &'a str,
        slug: &'a str,
        version: &'a str,
        blake3_hash: &'a str,
        parquet_bytes: &'a [u8],
        local_blob_sha256: &'a str,
    ) -> AppFuture<'a, Result<CrystallizedUploadOutcome, DatasetError>> {
        Box::pin(async move {
            if let Some(ref err) = self.snap_lock_err {
                return Err(DatasetError::Internal(err.clone()));
            }
            persist_crystallized_storage(
                self.state,
                &self.snap.cfg,
                &self.snap.creds,
                &self.snap.sync_key,
                CrystallizedUploadInput {
                    uri,
                    slug,
                    current_version: version,
                    blake3_hash,
                    parquet_bytes,
                    local_blob_sha256,
                },
            )
            .await
        })
    }

    fn stage_temp_parquet(
        &self,
        filename: &str,
        bytes: &[u8],
    ) -> Result<StagedTempFile, DatasetError> {
        stage_materialized_parquet(self.state, filename, bytes)
            .map_err(|e| DatasetError::Internal(e.to_string()))
    }

    fn resolve_complete_sql_sources<'a>(
        &'a self,
        sql: &'a str,
        explicit_assets: &'a [String],
        max_cloud_files: Option<usize>,
    ) -> AppFuture<'a, Result<Vec<AnalyticalTableSource>, DatasetError>> {
        self.resolve_complete_sql_sources_scoped(sql, explicit_assets, max_cloud_files, None)
    }

    fn resolve_complete_sql_sources_scoped<'a>(
        &'a self,
        sql: &'a str,
        explicit_assets: &'a [String],
        max_cloud_files: Option<usize>,
        scope_override: Option<&'a kernel_core::scope::ScopeFilter>,
    ) -> AppFuture<'a, Result<Vec<AnalyticalTableSource>, DatasetError>> {
        Box::pin(async move {
            let eff_cap = match scope_override {
                Some(over) => self
                    .read_cap
                    .require_subset(&self.state.store, over)
                    .map_err(|e| match e {
                        ControlPlaneError::Forbidden(msg) => DatasetError::Forbidden(msg),
                        other => DatasetError::Internal(other.to_string()),
                    })?,
                None => self.read_cap.clone(),
            };
            resolve_complete_sources_for_sql(
                self.state,
                sql,
                explicit_assets,
                max_cloud_files,
                eff_cap.filter(),
            )
            .await
            .map_err(|e| match e {
                SqlSourceError::BadRequest(err) => DatasetError::BadRequest(err.to_string()),
                SqlSourceError::Internal(err) => DatasetError::Internal(err.to_string()),
            })
        })
    }

    fn run_view_pre_commit_gate<'a>(
        &'a self,
        candidates: &'a [ViewGateCandidate<'a>],
    ) -> AppFuture<'a, Result<ViewGateOutcome, DatasetError>> {
        Box::pin(async move {
            let mapped: Vec<InMemoryDatasetCandidate<'_>> = candidates
                .iter()
                .map(|c| InMemoryDatasetCandidate {
                    base_uri: c.base_uri,
                    scope_id: c.scope_id,
                    existing_asset: c.existing_asset,
                    plain_bytes: c.plain_bytes,
                    next_version: c.next_version,
                    blake3: c.blake3,
                    schema_json: c.schema_json,
                })
                .collect();
            let out = pre_commit_data_put_batch_gate_err(self.state, &mapped).await?;
            Ok(ViewGateOutcome {
                linked_views: out.linked_views,
                per_dataset_linked_views: out.per_dataset_linked_views,
                local_status_updates: out.local_status_updates,
                read_set_rev_checks: out.read_set_rev_checks,
            })
        })
    }

    fn collect_catalog_sql_tables(&self) -> HashSet<String> {
        collect_catalog_sql_tables_scoped(&self.state.store, self.read_cap.filter())
    }

    fn catalog_table_name_for_asset(&self, asset_id: &str) -> Option<String> {
        catalog_table_name_for_asset_scoped(&self.state.store, asset_id, self.read_cap.filter())
    }

    fn check_active_head_views_for_dataset(
        &self,
        uri: &str,
    ) -> Result<(bool, kernel_store::RevisionCheck), DatasetError> {
        check_active_head_views_for_dataset(&self.state.store, uri)
    }

    fn format_put_view_hint(
        &self,
        base_uri: &str,
        kind: &str,
        role: Option<&str>,
        versions_len: usize,
        row_count: usize,
        col_count: usize,
        linked_views: &[Value],
    ) -> Option<String> {
        build_data_put_view_hint(
            base_uri,
            kind,
            role,
            versions_len,
            row_count,
            col_count,
            linked_views,
        )
    }
}
