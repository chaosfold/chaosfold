//! Permanent regression tests for Commit 3: `kernel-app::recipe`, `kernel-app::eval`,
//! unified `view://`/`view_v1` target protection, and strict pre-validation CAS (`lifecycle` & `materialize`).

use kernel_app::common::ControlPlaneError;
use kernel_app::dataset::{
    materialize_query, AppFuture, CrystallizedUploadOutcome, DatasetError, DatasetRuntimePort,
    MaterializeQueryInput, StagedTempFile, StructuredUploadPlan, UploadedLocation,
    ViewGateCandidate, ViewGateOutcome,
};
use kernel_app::eval::{record_or_update_eval_case, EvalUpsertMode, RecordOrUpdateEvalInput};
use kernel_app::recipe::{
    classify_views, commit_view_lifecycle, commit_view_put, effective_view_category,
    save_sql_recipe, SaveSqlRecipeInput, ViewClassifyMode, ViewLifecycleAction,
    ViewLifecycleInput, ViewPutCommitInput,
};
use kernel_core::config::Config;
use kernel_core::models::AssetRecord;
use kernel_core::ops::ActorRef;
use kernel_core::view::{validate_view_spec_str, ViewMount, ViewSpec};
use kernel_data::{AnalyticalFormat, AnalyticalTableSource};
use kernel_store::dataset::WritePrecondition;
use kernel_store::Store;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tempfile::TempDir;

fn test_actor() -> ActorRef {
    ActorRef {
        kind: "agent".into(),
        client: "test".into(),
        session_id: Some("sess_recipe_eval".into()),
    }
}

fn minimal_view_spec(title: &str) -> (ViewSpec, String) {
    let raw = json!({
        "schema_v": 1,
        "title": title,
        "description": "Service latency overview",
        "mount": "nav",
        "inputs": { "metrics": "data://metrics/service_metrics" },
        "queries": {
            "summary": {
                "sql": "SELECT service, p99_ms FROM metrics ORDER BY service",
                "assertions": []
            }
        },
        "blocks": [
            {
                "id": "tbl_summary",
                "type": "data_table",
                "title": "Service Metrics",
                "query": "summary",
                "row_key": "service",
                "columns": [
                    { "key": "service", "label": "Service" },
                    { "key": "p99_ms", "label": "P99 ms" }
                ]
            }
        ]
    });
    let raw_str = serde_json::to_string_pretty(&raw).unwrap();
    let (spec, _) = validate_view_spec_str(&raw_str, ViewMount::Nav).unwrap();
    let canonical = serde_json::to_string_pretty(&spec).unwrap();
    (spec, canonical)
}

fn seed_view(store: &Store, uri: &str, title: &str) -> kernel_core::models::RecipeRecord {
    let (spec, body) = minimal_view_spec(title);
    commit_view_put(
        store,
        test_actor(),
        ViewPutCommitInput {
            existing: None,
            resetting_inactive: false,
            expected_revision: None,
            uri: uri.into(),
            title: title.into(),
            description: "Demo view".into(),
            spec,
            next_ver: 1,
            canonical_body: body,
            input_uris: vec!["data://metrics/service_metrics".into()],
            input_rev_checks: Vec::new(),
            linked_ws_id: None,
            linked_ws_slug: None,
            target_scope: "personal".into(),
        },
    )
    .unwrap()
    .saved
}

#[test]
fn save_sql_recipe_blocks_view_uri_tier_and_existing_view_by_id() {
    let tmp = TempDir::new().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let view = seed_view(&store, "view://shared/ops/service_latency", "Service Latency");

    // 1. Direct view:// URI rejected
    let err_uri = save_sql_recipe(
        &store,
        test_actor(),
        "personal",
        None,
        SaveSqlRecipeInput {
            uri: "view://shared/ops/service_latency".into(),
            title: Some("Overwrite".into()),
            description: None,
            tier: Some("sql_view".into()),
            body: "SELECT 1".into(),
            input_assets: vec![],
            output_asset: String::new(),
            assertions: json!([]),
        },
    )
    .unwrap_err();
    assert!(matches!(err_uri, ControlPlaneError::BadRequest(_)));

    // 2. Existing view_v1 addressed by canonical ID (`rcp_...`) rejected!
    let err_id = save_sql_recipe(
        &store,
        test_actor(),
        "personal",
        None,
        SaveSqlRecipeInput {
            uri: view.id.clone(),
            title: Some("Overwrite By ID".into()),
            description: None,
            tier: Some("sql_view".into()),
            body: "SELECT 1".into(),
            input_assets: vec![],
            output_asset: String::new(),
            assertions: json!([]),
        },
    )
    .unwrap_err();
    assert!(matches!(err_id, ControlPlaneError::BadRequest(_)));

    // 3. Forged tier == "view_v1" under a non-view URI rejected!
    let err_tier = save_sql_recipe(
        &store,
        test_actor(),
        "personal",
        None,
        SaveSqlRecipeInput {
            uri: "recipe://ops/forged_view".into(),
            title: Some("Forged".into()),
            description: None,
            tier: Some("view_v1".into()),
            body: "SELECT 1".into(),
            input_assets: vec![],
            output_asset: String::new(),
            assertions: json!([]),
        },
    )
    .unwrap_err();
    assert!(matches!(err_tier, ControlPlaneError::BadRequest(_)));

    // 4. Legitimate SQL recipe saves, increments version, enforces CAS, and rejects stale rev
    let created = save_sql_recipe(
        &store,
        test_actor(),
        "personal",
        None,
        SaveSqlRecipeInput {
            uri: "recipe://ops/service_p99".into(),
            title: Some("Service P99".into()),
            description: Some("Latency SQL".into()),
            tier: None,
            body: "SELECT service, p99_ms FROM service_metrics".into(),
            input_assets: vec!["data://metrics/service_metrics".into()],
            output_asset: String::new(),
            assertions: json!([]),
        },
    )
    .unwrap();
    assert!(created.ok && created.changed && created.version == 1);
    let rev1 = store
        .get_recipe_by_id_or_uri("recipe://ops/service_p99")
        .unwrap()
        .unwrap()
        .revision;

    let stale_err = save_sql_recipe(
        &store,
        test_actor(),
        "personal",
        Some("wrong_revision_token"),
        SaveSqlRecipeInput {
            uri: "recipe://ops/service_p99".into(),
            title: Some("Stale".into()),
            description: None,
            tier: None,
            body: "SELECT 2".into(),
            input_assets: vec![],
            output_asset: String::new(),
            assertions: json!([]),
        },
    )
    .unwrap_err();
    assert!(matches!(stale_err, ControlPlaneError::RevisionConflict { .. }));

    let updated = save_sql_recipe(
        &store,
        test_actor(),
        "personal",
        Some(&rev1),
        SaveSqlRecipeInput {
            uri: created.id.clone(),
            title: Some("Service P99 v2".into()),
            description: None,
            tier: None,
            body: "SELECT service, p99_ms FROM service_metrics LIMIT 10".into(),
            input_assets: vec![],
            output_asset: String::new(),
            assertions: json!([]),
        },
    )
    .unwrap();
    assert_eq!(updated.id, created.id);
    assert_eq!(updated.uri, "recipe://ops/service_p99");
    assert_eq!(updated.version, 2);
}

#[test]
fn p1_05_view_lifecycle_rejects_concurrent_input_asset_mutation_409() {
    let tmp = TempDir::new().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let seed_asset = |ver: &str, ts: &str| {
        store
            .commit_ops(
                test_actor(),
                Some("personal"),
                vec![kernel_core::ops::OpPayload::AssetUpsert {
                    id: "ast_p105_metrics".into(),
                    uri: "data://metrics/service_metrics".into(),
                    title: format!("Service Metrics {ver}"),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: String::new(),
                    remote_prefix: String::new(),
                    local_blob_sha256: format!("hash_{ver}"),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 128,
                    object_count: 1,
                    etag: ver.into(),
                    schema: json!({}),
                    descriptor: kernel_core::models::AssetDescriptor::default(),
                    current_version: ver.into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "head_publication_id": format!("pub_{ver}"),
                        "versions": [{
                            "publication_id": format!("pub_{ver}"),
                            "version": ver,
                            "blake3": format!("hash_{ver}"),
                            "local_blob_sha256": format!("hash_{ver}"),
                            "byte_size": 128,
                            "row_count": 2,
                            "created_at": ts
                        }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: ts.into(),
                }],
            )
            .unwrap();
    };
    seed_asset("v1", "2026-02-12T10:00:00Z");
    let asset_v1 = store.get_asset("ast_p105_metrics").unwrap().unwrap();
    let view = seed_view(&store, "view://shared/ops/p105_lifecycle", "P105 View");

    // Concurrent dataset update between view validation and lifecycle commit!
    seed_asset("v2", "2026-02-12T10:01:00Z");
    let asset_v2 = store.get_asset("ast_p105_metrics").unwrap().unwrap();
    assert_ne!(asset_v1.revision, asset_v2.revision);

    let stale_checks = vec![kernel_store::RevisionCheck {
        target: kernel_store::RevisionTarget::Asset("ast_p105_metrics".into()),
        expected_revision: asset_v1.revision,
    }];
    for action in [
        ViewLifecycleAction::Disable,
        ViewLifecycleAction::Deprecate,
        ViewLifecycleAction::Enable,
    ] {
        let err = commit_view_lifecycle(
            &store,
            test_actor(),
            &view,
            ViewLifecycleInput {
                action,
                reason: Some("test".into()),
                replaced_by: None,
                expected_revision: None,
                input_rev_checks: stale_checks.clone(),
            },
        )
        .expect_err("stale input_rev_checks MUST reject view lifecycle commit with 409");
        assert!(matches!(err, ControlPlaneError::RevisionConflict { .. }));
    }

    // With fresh input_rev_checks, lifecycle commit succeeds cleanly
    let ok = commit_view_lifecycle(
        &store,
        test_actor(),
        &view,
        ViewLifecycleInput {
            action: ViewLifecycleAction::Disable,
            reason: Some("verified green".into()),
            replaced_by: None,
            expected_revision: None,
            input_rev_checks: vec![kernel_store::RevisionCheck {
                target: kernel_store::RevisionTarget::Asset("ast_p105_metrics".into()),
                expected_revision: asset_v2.revision,
            }],
        },
    )
    .unwrap();
    assert_eq!(ok.verification_status, "disabled");
}

#[test]
fn view_lifecycle_binds_strictly_to_validated_revision_and_rejects_concurrent_edit() {
    let tmp = TempDir::new().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let validated_v1 = seed_view(&store, "view://shared/ops/latency_panel", "Latency v1");

    // Simulate concurrent edit occurring AFTER `execute_saved_view` validated v1
    let (spec2, body2) = minimal_view_spec("Latency v2 (edited concurrently)");
    let v2 = commit_view_put(
        &store,
        test_actor(),
        ViewPutCommitInput {
            existing: Some(validated_v1.clone()),
            resetting_inactive: false,
            expected_revision: None,
            uri: validated_v1.uri.clone(),
            title: "Latency v2".into(),
            description: "Edited".into(),
            spec: spec2,
            next_ver: 2,
            canonical_body: body2,
            input_uris: vec!["data://metrics/service_metrics".into()],
            input_rev_checks: Vec::new(),
            linked_ws_id: None,
            linked_ws_slug: None,
            target_scope: "personal".into(),
        },
    )
    .unwrap()
    .saved;
    assert_ne!(validated_v1.revision, v2.revision);

    // Deprecating with stale `validated_v1` MUST return RevisionConflict (409) instead of
    // silently binding post-hoc to `v2.revision` and deprecating the unvalidated v2!
    let err = commit_view_lifecycle(
        &store,
        test_actor(),
        &validated_v1,
        ViewLifecycleInput {
            action: ViewLifecycleAction::Deprecate,
            reason: Some("superseded".into()),
            replaced_by: Some("view://shared/ops/new_panel".into()),
            expected_revision: None,
            input_rev_checks: vec![],
        },
    )
    .unwrap_err();
    assert!(
        matches!(err, ControlPlaneError::RevisionConflict { .. }),
        "expected RevisionConflict on concurrent edit during lifecycle validation, got: {err:?}"
    );
    let live = store
        .get_recipe_by_id_or_uri(&validated_v1.uri)
        .unwrap()
        .unwrap();
    assert_eq!(live.verification_status, "verified");
    assert_eq!(live.version, 2);

    // Committing against the actual validated `v2` succeeds and creates archive snapshot
    let ok = commit_view_lifecycle(
        &store,
        test_actor(),
        &v2,
        ViewLifecycleInput {
            action: ViewLifecycleAction::Deprecate,
            reason: Some("migrated".into()),
            replaced_by: None,
            expected_revision: None,
            input_rev_checks: vec![],
        },
    )
    .unwrap();
    assert!(ok.changed);
    assert_eq!(ok.verification_status, "deprecated");
    assert!(ok.archived_snapshot_uri.is_some());

    // Re-enabling works against latest revision
    let latest = store
        .get_recipe_by_id_or_uri(&validated_v1.uri)
        .unwrap()
        .unwrap();
    let enabled = commit_view_lifecycle(
        &store,
        test_actor(),
        &latest,
        ViewLifecycleInput {
            action: ViewLifecycleAction::Enable,
            reason: None,
            replaced_by: None,
            expected_revision: None,
            input_rev_checks: vec![],
        },
    )
    .unwrap();
    assert!(enabled.changed);
    assert_eq!(enabled.verification_status, "verified");

    // P1-04 (v2 pure causal HLC-first Recipe merge): Even if an existing view carries a far-future
    // wall-clock timestamp (clock skew), a subsequent causal lifecycle write MUST succeed cleanly
    // (`changed == true`, `verification_status == "disabled"`) instead of being stuck behind wall-clock skew!
    let (spec_future, body_future) = minimal_view_spec("Future Skewed View");
    let _ = store
        .commit_ops(
            test_actor(),
            Some("personal"),
            vec![kernel_core::ops::OpPayload::RecipeUpsert {
                id: "rcp_future_skew".into(),
                uri: "view://shared/ops/future_skew".into(),
                title: "Future Skewed View".into(),
                description: "Skew test".into(),
                tier: "view_v1".into(),
                version: 1,
                body: body_future,
                input_assets: vec!["data://metrics/service_metrics".into()],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({ "mount": "nav" }),
                verification_status: "verified".into(),
                timestamp: "2099-01-01T00:00:00Z".into(),
            }],
        )
        .unwrap();
    let _ = spec_future;
    let skewed = store
        .get_recipe_by_id_or_uri("view://shared/ops/future_skew")
        .unwrap()
        .unwrap();
    let res = commit_view_lifecycle(
        &store,
        test_actor(),
        &skewed,
        ViewLifecycleInput {
            action: ViewLifecycleAction::Disable,
            reason: Some("skew test".into()),
            replaced_by: None,
            expected_revision: None,
            input_rev_checks: vec![],
        },
    )
    .unwrap();
    assert!(
        res.changed,
        "P1-04 causal HLC-first lifecycle write must succeed despite skewed future wall-clock timestamp"
    );
    assert_eq!(
        res.verification_status, "disabled",
        "persisted verification_status must reflect the causally newer disable transition"
    );
}

#[test]
fn view_classify_handles_single_batch_rename_and_category_fallback() {
    let tmp = TempDir::new().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let v = seed_view(&store, "view://shared/perf_ops/p99_trend", "P99 Trend");
    assert_eq!(effective_view_category(&v), (None, "Perf Ops".into()));

    let single = classify_views(
        &store,
        test_actor(),
        &ViewClassifyMode::Single {
            target: Some(v.uri.clone()),
            category: Some("Reliability/Latency".into()),
            workstream: None,
        },
        None,
        &kernel_core::scope::ScopeFilter::All,
    )
    .unwrap();
    assert_eq!(single.items.len(), 1);
    assert_eq!(
        single.items[0].category.as_deref(),
        Some("Reliability/Latency")
    );

    let renamed = classify_views(
        &store,
        test_actor(),
        &ViewClassifyMode::RenameCategory {
            from: "Reliability".into(),
            to: "Platform".into(),
        },
        None,
        &kernel_core::scope::ScopeFilter::All,
    )
    .unwrap();
    assert_eq!(renamed.items.len(), 1);
    assert_eq!(
        renamed.items[0].category.as_deref(),
        Some("Platform/Latency")
    );

    let batched = classify_views(
        &store,
        test_actor(),
        &ViewClassifyMode::BatchItems(vec![(v.id.clone(), "Observability".into())]),
        None,
        &kernel_core::scope::ScopeFilter::All,
    )
    .unwrap();
    assert_eq!(batched.items[0].category.as_deref(), Some("Observability"));
}

struct MutatingRecipeRuntime {
    store: Arc<Store>,
    temp_dir: PathBuf,
    input_parquet: PathBuf,
    recipe_to_mutate: Option<String>,
    resolved_called: Arc<AtomicBool>,
}

impl DatasetRuntimePort for MutatingRecipeRuntime {
    fn live_config(&self) -> Config {
        Config::default()
    }

    fn read_publication_bytes<'a>(
        &'a self,
        _asset: &'a AssetRecord,
        _selector: Option<&'a str>,
    ) -> AppFuture<'a, Result<Vec<u8>, DatasetError>> {
        Box::pin(async { Err(DatasetError::Internal("unused in materialize test".into())) })
    }

    fn can_upload_data_plane(&self) -> bool {
        false
    }

    fn upload_structured_publication<'a>(
        &'a self,
        _plan: StructuredUploadPlan<'a>,
    ) -> AppFuture<'a, Result<UploadedLocation, DatasetError>> {
        Box::pin(async { Err(DatasetError::Internal("unused in materialize test".into())) })
    }

    fn upload_promoted_publication<'a>(
        &'a self,
        _asset: &'a AssetRecord,
        _target_kind: &'a str,
        _next_ver: &'a str,
        _plain_bytes: &'a [u8],
        _branch_encrypted: bool,
    ) -> AppFuture<'a, Result<UploadedLocation, DatasetError>> {
        Box::pin(async { Err(DatasetError::Internal("unused in materialize test".into())) })
    }

    fn resolve_complete_sql_sources<'a>(
        &'a self,
        _sql: &'a str,
        _assets: &'a [String],
        _max_cloud_files: Option<usize>,
    ) -> AppFuture<'a, Result<Vec<AnalyticalTableSource>, DatasetError>> {
        Box::pin(async move {
            self.resolved_called.store(true, Ordering::SeqCst);
            if let Some(ref r_uri) = self.recipe_to_mutate {
                save_sql_recipe(
                    &self.store,
                    test_actor(),
                    "personal",
                    None,
                    SaveSqlRecipeInput {
                        uri: r_uri.clone(),
                        title: Some("Concurrently Edited Recipe".into()),
                        description: None,
                        tier: None,
                        body: "SELECT service, p99_ms FROM service_metrics WHERE p99_ms > 0".into(),
                        input_assets: vec![],
                        output_asset: String::new(),
                        assertions: json!([]),
                    },
                )
                .unwrap();
            }
            Ok(vec![AnalyticalTableSource {
                table_name: "service_metrics".into(),
                asset_id: None,
                asset_uri: Some("data://metrics/service_metrics".into()),
                title: "service_metrics".into(),
                format: AnalyticalFormat::Parquet,
                location: self.input_parquet.to_string_lossy().to_string(),
                source_kind: "local_fs".into(),
                publication_id: None,
                content_hash: None,
                narrowed_subpath: false,
            }])
        })
    }

    fn run_view_pre_commit_gate<'a>(
        &'a self,
        _candidates: &'a [ViewGateCandidate<'a>],
    ) -> AppFuture<'a, Result<ViewGateOutcome, DatasetError>> {
        Box::pin(async { Ok(ViewGateOutcome::default()) })
    }

    fn stage_temp_parquet(
        &self,
        filename: &str,
        bytes: &[u8],
    ) -> Result<StagedTempFile, DatasetError> {
        let p = self.temp_dir.join(filename);
        std::fs::write(&p, bytes).map_err(DatasetError::internal)?;
        Ok(StagedTempFile::new(p))
    }

    fn catalog_table_name_for_asset(&self, _asset_id: &str) -> Option<String> {
        None
    }

    fn collect_catalog_sql_tables(&self) -> std::collections::HashSet<String> {
        Default::default()
    }

    fn check_active_head_views_for_dataset(
        &self,
        _uri: &str,
    ) -> Result<(bool, kernel_store::RevisionCheck), DatasetError> {
        Ok((
            false,
            kernel_store::RevisionCheck {
                target: kernel_store::RevisionTarget::ActiveViewsSet,
                expected_revision: kernel_store::compute_active_views_set_token(&[]),
            },
        ))
    }

    fn format_put_view_hint(
        &self,
        _base_uri: &str,
        _kind: &str,
        _role: Option<&str>,
        _versions_len: usize,
        _row_count: usize,
        _col_count: usize,
        _linked_views: &[Value],
    ) -> Option<String> {
        None
    }

    fn upload_crystallized_publication<'a>(
        &'a self,
        _uri: &'a str,
        _slug: &'a str,
        _version: &'a str,
        _blake3_hash: &'a str,
        _parquet_bytes: &'a [u8],
        local_blob_sha256: &'a str,
    ) -> AppFuture<'a, Result<CrystallizedUploadOutcome, DatasetError>> {
        let storage_location = format!("managed_blob:{}", local_blob_sha256);
        Box::pin(async move {
            Ok(CrystallizedUploadOutcome {
                remote_prefix: String::new(),
                source_url: String::new(),
                mount_name: String::new(),
                want_encrypt: false,
                storage_location,
            })
        })
    }
}

#[tokio::test]
async fn materialize_rejects_view_by_id_before_sql_and_detects_concurrent_recipe_edit_409() {
    let tmp = TempDir::new().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());

    // Build a real tiny Parquet file via kernel-data
    let csv = b"service,p99_ms\napi,20\nworker,45\n";
    let ingested = kernel_data::ingest_tabular_bytes_to_parquet(csv, Some("csv"), 1000, 10_000)
        .await
        .unwrap();
    let input_parquet = tmp.path().join("service_metrics.parquet");
    std::fs::write(&input_parquet, &ingested.parquet_bytes).unwrap();

    // 1. Seed a view_v1 and verify materialize fails fast BEFORE SQL resolution when given view ID
    let view = seed_view(&store, "view://shared/ops/no_materialize", "View Target");
    let called = Arc::new(AtomicBool::new(false));
    let rt_view = MutatingRecipeRuntime {
        store: store.clone(),
        temp_dir: tmp.path().to_path_buf(),
        input_parquet: input_parquet.clone(),
        recipe_to_mutate: None,
        resolved_called: called.clone(),
    };
    let err_view = materialize_query(
        &store,
        &rt_view,
        test_actor(),
        "personal",
        &MaterializeQueryInput {
            sql: "SELECT service, p99_ms FROM service_metrics".into(),
            slug: Some("mat_view_guard".into()),
            title: None,
            description: None,
            virtual_path: None,
            recipe_uri: Some(view.id.clone()),
            derived_from: vec![],
            tags: vec![],
            assets: vec![],
            assertions: json!([]),
            max_rows: None,
            max_cloud_files: None,
            precondition: WritePrecondition::Implicit,
            resolve_conflicts: vec![],
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err_view, DatasetError::BadRequest(_)));
    assert!(
        !called.load(Ordering::SeqCst),
        "view recipe target must fail fast BEFORE running analytical SQL"
    );

    // 2. Seed a normal SQL recipe, mutate it mid-flight during SQL resolution -> MUST fail 409!
    save_sql_recipe(
        &store,
        test_actor(),
        "personal",
        None,
        SaveSqlRecipeInput {
            uri: "recipe://ops/mat_linked".into(),
            title: Some("Linked SQL v1".into()),
            description: None,
            tier: None,
            body: "SELECT service, p99_ms FROM service_metrics".into(),
            input_assets: vec![],
            output_asset: String::new(),
            assertions: json!([]),
        },
    )
    .unwrap();
    let rt_race = MutatingRecipeRuntime {
        store: store.clone(),
        temp_dir: tmp.path().to_path_buf(),
        input_parquet,
        recipe_to_mutate: Some("recipe://ops/mat_linked".into()),
        resolved_called: Arc::new(AtomicBool::new(false)),
    };
    let err_race = materialize_query(
        &store,
        &rt_race,
        test_actor(),
        "personal",
        &MaterializeQueryInput {
            sql: "SELECT service, p99_ms FROM service_metrics".into(),
            slug: Some("mat_race_output".into()),
            title: None,
            description: None,
            virtual_path: None,
            recipe_uri: Some("recipe://ops/mat_linked".into()),
            derived_from: vec![],
            tags: vec![],
            assets: vec![],
            assertions: json!([]),
            max_rows: None,
            max_cloud_files: None,
            precondition: WritePrecondition::Implicit,
            resolve_conflicts: vec![],
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err_race, DatasetError::Conflict(_)),
        "expected 409 Conflict when linked recipe changed during SQL execution, got: {err_race:?}"
    );
    let rcp_after = store
        .get_recipe_by_id_or_uri("recipe://ops/mat_linked")
        .unwrap()
        .unwrap();
    assert_eq!(rcp_after.title, "Concurrently Edited Recipe");
    assert_eq!(rcp_after.output_asset, "");
}

#[test]
fn eval_record_update_history_retire_claims_secret_guard_and_outcome_receipt() {
    let tmp = TempDir::new().unwrap();
    let mut cfg = Config::default();
    cfg.redact_mode = kernel_core::config::RedactMode::Block;
    cfg.save(tmp.path()).unwrap();
    let store = Store::open(tmp.path()).unwrap();

    // 1. Update on missing case returns NotFound; empty case_id / question returns BadRequest
    let missing = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Update,
            case_id: "eval.missing".into(),
            question: Some("Q?".into()),
            description: None,
            answer: Some("A".into()),
            required_facts: None,
            forbidden_facts: None,
            source_memory_ids: vec![],
            clear_source_memory_ids: false,
            tags: vec![],
            clear_tags: false,
            status: None,
            retire_status: None,
            retire_claims: vec![],
            diagnostics: None,
            scope: None,
            expected_revision: None,
        },
    )
    .unwrap_err();
    assert!(matches!(missing, ControlPlaneError::NotFound(_)));

    let empty_q = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Record,
            case_id: "eval.empty-q".into(),
            question: Some("   ".into()),
            description: None,
            answer: Some("A".into()),
            required_facts: None,
            forbidden_facts: None,
            source_memory_ids: vec![],
            clear_source_memory_ids: false,
            tags: vec![],
            clear_tags: false,
            status: None,
            retire_status: None,
            retire_claims: vec![],
            diagnostics: None,
            scope: None,
            expected_revision: None,
        },
    )
    .unwrap_err();
    assert!(matches!(empty_q, ControlPlaneError::BadRequest(_)));

    // 2. SecretGuard blocks secrets in description (as well as question/answer)
    let leaked = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Record,
            case_id: "eval.secret".into(),
            question: Some("How to auth?".into()),
            description: Some("token ghp_0123456789abcdef0123456789abcdef0123".into()),
            answer: Some("Use env".into()),
            required_facts: None,
            forbidden_facts: None,
            source_memory_ids: vec![],
            clear_source_memory_ids: false,
            tags: vec![],
            clear_tags: false,
            status: None,
            retire_status: None,
            retire_claims: vec![],
            diagnostics: None,
            scope: None,
            expected_revision: None,
        },
    )
    .unwrap_err();
    assert!(matches!(leaked, ControlPlaneError::SecretDetected(_)));

    // 3. Record v1 -> Update v2 archives prior answer and promotes retire_claims into forbidden_facts
    let v1 = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Record,
            case_id: "eval.latency-budget".into(),
            question: Some("What is the p99 budget for demo-lab?".into()),
            description: Some("Latency SLA".into()),
            answer: Some("p99 must stay under 50ms".into()),
            required_facts: Some(vec!["50ms".into()]),
            forbidden_facts: Some(vec![]),
            source_memory_ids: vec!["personal.root".into()],
            clear_source_memory_ids: false,
            tags: vec!["slo".into()],
            clear_tags: false,
            status: None,
            retire_status: None,
            retire_claims: vec![],
            diagnostics: None,
            scope: None,
            expected_revision: None,
        },
    )
    .unwrap();
    assert_eq!(v1.case_id, "eval.latency-budget");
    assert_eq!(v1.answer_history.as_array().unwrap().len(), 0);

    let v2 = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Update,
            case_id: "eval.latency-budget".into(),
            question: None,
            description: None,
            answer: Some("p99 must stay under 25ms".into()),
            required_facts: Some(vec!["25ms".into()]),
            forbidden_facts: None,
            source_memory_ids: vec![],
            clear_source_memory_ids: false,
            tags: vec![],
            clear_tags: false,
            status: None,
            retire_status: Some("outdated".into()),
            retire_claims: vec!["50ms".into()],
            diagnostics: None,
            scope: None,
            expected_revision: None,
        },
    )
    .unwrap();
    assert_eq!(v2.id, v1.id);
    assert_eq!(v2.question, "What is the p99 budget for demo-lab?");
    let hist = v2.answer_history.as_array().unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0]["answer_id"], v1.active_answer_id);
    assert_eq!(hist[0]["status"], "outdated");
    assert_eq!(v2.current_answer["forbidden_facts"], json!(["50ms"]));

    // 4. P2-07: Metadata-only update (status only, omitting facts & answer) MUST preserve
    // required_facts, forbidden_facts, active_answer_id, and answer_history!
    let v3_meta = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Update,
            case_id: "eval.latency-budget".into(),
            question: None,
            description: None,
            answer: None,
            required_facts: None,
            forbidden_facts: None,
            source_memory_ids: vec![],
            clear_source_memory_ids: false,
            tags: vec![],
            clear_tags: false,
            status: Some("archived".into()),
            retire_status: None,
            retire_claims: vec![],
            diagnostics: None,
            scope: None,
            expected_revision: None,
        },
    )
    .unwrap();
    assert_eq!(v3_meta.status, "archived");
    assert_eq!(v3_meta.active_answer_id, v2.active_answer_id);
    assert_eq!(v3_meta.answer_history.as_array().unwrap().len(), 1);
    assert_eq!(v3_meta.current_answer["required_facts"], json!(["25ms"]));
    assert_eq!(v3_meta.current_answer["forbidden_facts"], json!(["50ms"]));

    // Explicit `Some(vec![])` intentionally clears required_facts while keeping omitted forbidden_facts
    let v4_clear = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Update,
            case_id: "eval.latency-budget".into(),
            question: None,
            description: None,
            answer: None,
            required_facts: Some(vec![]),
            forbidden_facts: None,
            source_memory_ids: vec![],
            clear_source_memory_ids: false,
            tags: vec![],
            clear_tags: false,
            status: Some("active".into()),
            retire_status: None,
            retire_claims: vec![],
            diagnostics: None,
            scope: None,
            expected_revision: None,
        },
    )
    .unwrap();
    assert_eq!(v4_clear.current_answer["required_facts"], json!([]));
    assert_eq!(v4_clear.current_answer["forbidden_facts"], json!(["50ms"]));
    assert_eq!(v4_clear.answer_history.as_array().unwrap().len(), 2);
}

#[test]
fn p1_05_commit_view_put_rejects_concurrent_input_asset_change() {
    let tmp = TempDir::new().unwrap();
    let store = Store::open(tmp.path()).unwrap();

    // Seed input dataset asset v1 via canonical dataset command builder
    let op_v1 = kernel_store::dataset::build_dataset_upsert_op(
        None,
        kernel_store::dataset::DatasetCommand::Publish(Box::new(
            kernel_store::dataset::NewDatasetPublication {
                id: "ast_metrics_cas".into(),
                uri: "data://shared/demo-lab/service_metrics".into(),
                title: "Service Metrics v1".into(),
                description: "Initial".into(),
                publication_id: kernel_store::dataset::PublicationId::new("pub_cas_v1").unwrap(),
                parent_publication_id: None,
                resolved_acks: vec![],
                version: kernel_store::dataset::VersionLabel::new("v1").unwrap(),
                kind: kernel_store::dataset::DatasetKind::StructuredParquet,
                mime_type: "application/vnd.apache.parquet".into(),
                local_blob_sha256: "sha_v1".into(),
                blake3: kernel_store::dataset::BlobHash::new("1111111111111111").unwrap(),
                byte_size: 128,
                remote_prefix: String::new(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                encrypted: false,
                schema: json!({"columns": ["service", "p99_ms"]}),
                descriptor: kernel_core::models::AssetDescriptor::default(),
                tags: vec![],
                derived_from: vec![],
                row_count: 1,
                columns: vec!["service".into(), "p99_ms".into()],
                note: "v1".into(),
                sql_table: Some("service_metrics".into()),
                workstream_meta: None,
                pk_columns: Some(vec!["service".into()]),
                role: None,
                content_changed: true,
                crystallized: None,
            },
        )),
        "2026-02-12T10:00:00Z",
    )
    .unwrap();
    store
        .commit_ops(test_actor(), Some("personal"), vec![op_v1])
        .unwrap();
    let asset_v1 = store.get_asset("ast_metrics_cas").unwrap().unwrap();

    // Concurrently advance input dataset to v2 between view evaluation and commit
    let op_v2 = kernel_store::dataset::build_dataset_upsert_op(
        Some(&asset_v1),
        kernel_store::dataset::DatasetCommand::Describe(
            kernel_store::dataset::DatasetDescribePatch {
                title: Some("Service Metrics v2".into()),
                description: Some("Updated".into()),
                descriptor: None,
                tags: None,
                derived_from: None,
            },
        ),
        "2026-02-12T10:01:00Z",
    )
    .unwrap();
    store
        .commit_ops(test_actor(), Some("personal"), vec![op_v2])
        .unwrap();
    let asset_v2 = store.get_asset("ast_metrics_cas").unwrap().unwrap();
    assert_ne!(asset_v1.revision, asset_v2.revision);

    // Committing view evaluated against stale asset_v1 MUST reject with RevisionConflict!
    let (spec, body) = minimal_view_spec("Metrics CAS Guard");
    let stale_err = commit_view_put(
        &store,
        test_actor(),
        ViewPutCommitInput {
            existing: None,
            resetting_inactive: false,
            expected_revision: None,
            uri: "view://shared/demo-lab/metrics-cas".into(),
            title: "Metrics CAS Guard".into(),
            description: String::new(),
            spec: spec.clone(),
            next_ver: 1,
            canonical_body: body.clone(),
            input_uris: vec![asset_v1.uri.clone()],
            input_rev_checks: vec![kernel_store::RevisionCheck {
                target: kernel_store::RevisionTarget::Asset(asset_v1.id.clone()),
                expected_revision: asset_v1.revision.clone(),
            }],
            linked_ws_id: None,
            linked_ws_slug: None,
            target_scope: "personal".into(),
        },
    )
    .unwrap_err();
    assert!(
        matches!(stale_err, ControlPlaneError::RevisionConflict { .. }),
        "stale input Asset CAS on view put must return RevisionConflict, got: {stale_err:?}"
    );
    assert!(
        store
            .get_recipe_by_id_or_uri("view://shared/demo-lab/metrics-cas")
            .unwrap()
            .is_none(),
        "rejected view put must not persist recipe"
    );

    // Retrying with current asset_v2 revision succeeds cleanly
    let saved = commit_view_put(
        &store,
        test_actor(),
        ViewPutCommitInput {
            existing: None,
            resetting_inactive: false,
            expected_revision: None,
            uri: "view://shared/demo-lab/metrics-cas".into(),
            title: "Metrics CAS Guard".into(),
            description: String::new(),
            spec,
            next_ver: 1,
            canonical_body: body,
            input_uris: vec![asset_v2.uri.clone()],
            input_rev_checks: vec![kernel_store::RevisionCheck {
                target: kernel_store::RevisionTarget::Asset(asset_v2.id.clone()),
                expected_revision: asset_v2.revision,
            }],
            linked_ws_id: None,
            linked_ws_slug: None,
            target_scope: "personal".into(),
        },
    )
    .unwrap();
    assert!(saved.changed);
}

#[test]
fn p2_01_eval_update_by_internal_id_preserves_natural_case_id_and_runs() {
    let tmp = TempDir::new().unwrap();
    let store = Store::open(tmp.path()).unwrap();

    let created = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Record,
            case_id: "eval.service-latency".into(),
            question: Some("What is p99 budget?".into()),
            description: Some("Original desc".into()),
            answer: Some("Under 30ms".into()),
            required_facts: Some(vec!["30ms".into()]),
            forbidden_facts: None,
            source_memory_ids: vec![],
            clear_source_memory_ids: false,
            tags: vec!["perf".into()],
            clear_tags: false,
            status: Some("active".into()),
            retire_status: None,
            retire_claims: vec![],
            diagnostics: None,
            scope: None,
            expected_revision: None,
        },
    )
    .unwrap();
    assert_eq!(created.case_id, "eval.service-latency");
    assert!(created.id.starts_with("evc_"));
    store
        .record_eval_run(
            "eval.service-latency",
            "personal",
            "pass",
            "trc_1",
            &json!({"ok": true}),
        )
        .unwrap();

    // Update using the internal row ID (`evc_*`): natural `case_id` MUST remain `"eval.service-latency"`!
    let updated = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Update,
            case_id: created.id.clone(),
            question: None,
            description: Some("Updated via internal ID".into()),
            answer: None,
            required_facts: None,
            forbidden_facts: None,
            source_memory_ids: vec![],
            clear_source_memory_ids: false,
            tags: vec![],
            clear_tags: false,
            status: None,
            retire_status: None,
            retire_claims: vec![],
            diagnostics: None,
            scope: None,
            expected_revision: None,
        },
    )
    .unwrap();
    assert_eq!(updated.id, created.id);
    assert_eq!(
        updated.case_id, "eval.service-latency",
        "P2-01: updating Eval by internal ID must NOT overwrite natural case_id"
    );
    assert_eq!(updated.description, "Updated via internal ID");
    assert!(store.get_eval_case("eval.service-latency").unwrap().is_some());
    let runs = store
        .latest_eval_runs_for_cases(&["eval.service-latency".into()])
        .unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["verdict"], "pass");
}

#[test]
fn p1_05_recipe_and_view_commits_return_authoritative_transactional_receipts_without_drift() {
    let dir = tempfile::tempdir().unwrap();
    let store = std::sync::Arc::new(Store::open(dir.path()).unwrap());

    // 1. Sequential SQL Recipe commits on the same URI MUST each return their OWN exact
    //    transactional revision directly from `CommitOutcome::recipe_records`.
    let saved_a = save_sql_recipe(
        &store,
        test_actor(),
        "personal",
        None,
        SaveSqlRecipeInput {
            uri: "recipe://local/p1-05-receipt".into(),
            title: Some("Receipt V1".into()),
            description: Some("First commit".into()),
            tier: Some("sql".into()),
            body: "SELECT 1 AS v".into(),
            input_assets: vec![],
            output_asset: String::new(),
            assertions: json!([]),
        },
    )
    .unwrap();
    assert!(saved_a.changed);
    assert!(!saved_a.revision.is_empty());

    let saved_b = save_sql_recipe(
        &store,
        test_actor(),
        "personal",
        Some(&saved_a.revision),
        SaveSqlRecipeInput {
            uri: "recipe://local/p1-05-receipt".into(),
            title: Some("Receipt V2".into()),
            description: Some("Second commit".into()),
            tier: Some("sql".into()),
            body: "SELECT 2 AS v".into(),
            input_assets: vec![],
            output_asset: String::new(),
            assertions: json!([]),
        },
    )
    .unwrap();
    assert!(saved_b.changed);
    assert_ne!(saved_a.revision, saved_b.revision);
    assert_eq!(
        saved_b.revision,
        store
            .get_recipe_by_id_or_uri(&saved_b.id)
            .unwrap()
            .unwrap()
            .revision
    );

    // 2. Direct transactional CommitOutcome carries full RecipeRecord keyed by BOTH id and uri!
    let outcome = store
        .commit_ops_with_outcome(
            test_actor(),
            Some("personal"),
            vec![kernel_core::ops::OpPayload::RecipeUpsert {
                id: "rcp_tx_receipt_1".into(),
                uri: "recipe://local/p1-05-direct".into(),
                title: "Direct Receipt".into(),
                description: "tx".into(),
                tier: "sql".into(),
                version: 1,
                body: "SELECT 42".into(),
                input_assets: vec![],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-15T00:00:00Z".into(),
            }],
        )
        .unwrap();
    let rec_by_id = outcome
        .recipe_records
        .get("rcp_tx_receipt_1")
        .expect("recipe_records must contain canonical id");
    let rec_by_uri = outcome
        .recipe_records
        .get("recipe://local/p1-05-direct")
        .expect("recipe_records must contain canonical uri");
    assert_eq!(rec_by_id.revision, rec_by_uri.revision);
    assert!(!rec_by_id.revision.is_empty());
}

#[test]
fn w4_1_sql_recipe_preserves_scope_eval_create_only_cas_and_view_archive_revision_cas() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // 1. S7_12: Updating an existing project-scoped SQL recipe from another scope preserves scope_id!
    let r1 = save_sql_recipe(
        &store,
        test_actor(),
        "project:demo-lab",
        Some(""),
        SaveSqlRecipeInput {
            uri: "recipe://local/scoped-sql".into(),
            title: Some("Scoped SQL".into()),
            description: None,
            tier: Some("sql_view".into()),
            body: "SELECT 1 AS a".into(),
            input_assets: vec![],
            output_asset: String::new(),
            assertions: json!([]),
        },
    )
    .unwrap();
    assert_eq!(
        store.get_recipe_by_id_or_uri(&r1.uri).unwrap().unwrap().scope_id,
        "project:demo-lab"
    );
    let r2 = save_sql_recipe(
        &store,
        test_actor(),
        "personal",
        Some(&r1.revision),
        SaveSqlRecipeInput {
            uri: "recipe://local/scoped-sql".into(),
            title: Some("Scoped SQL v2".into()),
            description: None,
            tier: Some("sql_view".into()),
            body: "SELECT 2 AS a".into(),
            input_assets: vec![],
            output_asset: String::new(),
            assertions: json!([]),
        },
    )
    .unwrap();
    assert!(r2.changed);
    assert_eq!(
        store.get_recipe_by_id_or_uri(&r1.uri).unwrap().unwrap().scope_id,
        "project:demo-lab",
        "S7_12: saving existing SQL recipe from another Workbench scope must preserve original scope_id"
    );

    // 2. S7_12: Eval `expected_revision: Some("")` enforces create-only precondition (409 on dup)!
    let ev1 = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Record,
            case_id: "eval.create-only-w4".into(),
            question: Some("Original question?".into()),
            description: None,
            answer: Some("Original answer".into()),
            required_facts: None,
            forbidden_facts: None,
            source_memory_ids: vec![],
            clear_source_memory_ids: false,
            tags: vec![],
            clear_tags: false,
            status: None,
            retire_status: None,
            retire_claims: vec![],
            diagnostics: None,
            scope: None,
            expected_revision: Some(String::new()),
        },
    )
    .unwrap();
    assert_eq!(ev1.question, "Original question?");
    let dup_err = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Record,
            case_id: "eval.create-only-w4".into(),
            question: Some("Accidental overwrite?".into()),
            description: None,
            answer: Some("Overwrite".into()),
            required_facts: None,
            forbidden_facts: None,
            source_memory_ids: vec![],
            clear_source_memory_ids: false,
            tags: vec![],
            clear_tags: false,
            status: None,
            retire_status: None,
            retire_claims: vec![],
            diagnostics: None,
            scope: None,
            expected_revision: Some(String::new()),
        },
    )
    .unwrap_err();
    assert!(
        matches!(dup_err, ControlPlaneError::RevisionConflict { .. }),
        "S7_12: create-only eval record must return 409 RevisionConflict on duplicate case_id, got: {dup_err:?}"
    );
    assert_eq!(
        store.get_eval_case("eval.create-only-w4").unwrap().unwrap().question,
        "Original question?"
    );

    // 3. SEAM_01: Explicit stale `expected_revision` on `ArchiveBroken` fails closed with 409!
    let view = seed_view(&store, "view://shared/ops/w4_broken", "Broken View");
    let stale_archive = commit_view_lifecycle(
        &store,
        test_actor(),
        &view,
        ViewLifecycleInput {
            action: ViewLifecycleAction::ArchiveBroken,
            reason: Some("broken in UI".into()),
            replaced_by: None,
            expected_revision: Some("stale_rev_999".into()),
            input_rev_checks: vec![],
        },
    )
    .unwrap_err();
    assert!(
        matches!(stale_archive, ControlPlaneError::RevisionConflict { .. }),
        "SEAM_01: archive_broken with stale expected_revision must fail closed with 409"
    );
    let exact_archive = commit_view_lifecycle(
        &store,
        test_actor(),
        &view,
        ViewLifecycleInput {
            action: ViewLifecycleAction::ArchiveBroken,
            reason: Some("broken in UI".into()),
            replaced_by: None,
            expected_revision: Some(view.revision.clone()),
            input_rev_checks: vec![],
        },
    )
    .unwrap();
    assert_eq!(exact_archive.verification_status, "archived");

    // 4. CAS hardening: explicit expected_revision matching a NEWER DB revision
    // while passing an older validated_view snapshot MUST still fail closed with RevisionConflict!
    let view_v1 = seed_view(&store, "view://shared/ops/w4_mismatch", "V1");
    let (spec_v2, body_v2) = minimal_view_spec("V2");
    let view_v2 = commit_view_put(
        &store,
        test_actor(),
        ViewPutCommitInput {
            existing: Some(view_v1.clone()),
            resetting_inactive: false,
            expected_revision: None,
            uri: view_v1.uri.clone(),
            title: "V2".into(),
            description: "Demo view v2".into(),
            spec: spec_v2,
            next_ver: 2,
            canonical_body: body_v2,
            input_uris: vec!["data://metrics/service_metrics".into()],
            input_rev_checks: Vec::new(),
            linked_ws_id: None,
            linked_ws_slug: None,
            target_scope: "personal".into(),
        },
    )
    .unwrap()
    .saved;
    assert_ne!(view_v1.revision, view_v2.revision);
    let mismatched = commit_view_lifecycle(
        &store,
        test_actor(),
        &view_v1,
        ViewLifecycleInput {
            action: ViewLifecycleAction::ArchiveBroken,
            reason: Some("mismatched rev".into()),
            replaced_by: None,
            expected_revision: Some(view_v2.revision.clone()),
            input_rev_checks: vec![],
        },
    )
    .unwrap_err();
    assert!(
        matches!(mismatched, ControlPlaneError::RevisionConflict { .. }),
        "expected RevisionConflict when explicit expected_revision != validated_view.revision, got: {mismatched:?}"
    );
    assert_eq!(
        store
            .get_recipe_by_id_or_uri("view://shared/ops/w4_mismatch")
            .unwrap()
            .unwrap()
            .verification_status,
        "verified"
    );

    // 5. `commit_view_put` MUST also reject an explicit expected_revision that differs from the
    // validated `existing` snapshot revision (even if it matches the newer DB revision), and MUST
    // honor create-only `Some("")`!
    let (spec_v3, body_v3) = minimal_view_spec("V3");
    let put_mismatch = commit_view_put(
        &store,
        test_actor(),
        ViewPutCommitInput {
            existing: Some(view_v1.clone()),
            resetting_inactive: false,
            expected_revision: Some(view_v2.revision.clone()),
            uri: view_v1.uri.clone(),
            title: "V3".into(),
            description: "Stale snapshot with newer rev".into(),
            spec: spec_v3.clone(),
            next_ver: 2,
            canonical_body: body_v3.clone(),
            input_uris: vec!["data://metrics/service_metrics".into()],
            input_rev_checks: Vec::new(),
            linked_ws_id: None,
            linked_ws_slug: None,
            target_scope: "personal".into(),
        },
    )
    .unwrap_err();
    assert!(
        matches!(put_mismatch, ControlPlaneError::RevisionConflict { .. }),
        "commit_view_put must reject explicit rev != existing snapshot rev: {put_mismatch:?}"
    );
    let create_only_dup = commit_view_put(
        &store,
        test_actor(),
        ViewPutCommitInput {
            existing: Some(view_v2),
            resetting_inactive: false,
            expected_revision: Some(String::new()),
            uri: view_v1.uri.clone(),
            title: "V3".into(),
            description: "Create-only duplicate".into(),
            spec: spec_v3,
            next_ver: 3,
            canonical_body: body_v3,
            input_uris: vec!["data://metrics/service_metrics".into()],
            input_rev_checks: Vec::new(),
            linked_ws_id: None,
            linked_ws_slug: None,
            target_scope: "personal".into(),
        },
    )
    .unwrap_err();
    assert!(
        matches!(create_only_dup, ControlPlaneError::RevisionConflict { .. }),
        "create-only Some(\"\") must reject existing view with RevisionConflict: {create_only_dup:?}"
    );
}

#[test]
fn wave_c_eval_update_explicit_clear_flags_and_legacy_empty_preservation() {
    let tmp = TempDir::new().unwrap();
    let store = Store::open(tmp.path()).unwrap();

    let created = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Record,
            case_id: "eval.wave-c-clear".into(),
            question: Some("What is demo-lab p99_ms?".into()),
            description: None,
            answer: Some("Under 40ms".into()),
            required_facts: Some(vec!["40ms".into()]),
            forbidden_facts: None,
            source_memory_ids: vec!["mem.alpha".into(), "mem.beta".into()],
            clear_source_memory_ids: false,
            tags: vec!["slo".into(), "p99".into()],
            clear_tags: false,
            status: Some("active".into()),
            retire_status: None,
            retire_claims: vec![],
            diagnostics: None,
            scope: None,
            expected_revision: None,
        },
    )
    .unwrap();
    assert_eq!(created.tags, vec!["slo", "p99"]);
    assert_eq!(
        created.evidence["source_memory_ids"],
        json!(["mem.alpha", "mem.beta"])
    );

    // 1. Legacy empty vectors with clear_* = false MUST preserve existing tags and evidence
    let preserved = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Update,
            case_id: "eval.wave-c-clear".into(),
            question: None,
            description: Some("metadata touch".into()),
            answer: None,
            required_facts: None,
            forbidden_facts: None,
            source_memory_ids: vec![],
            clear_source_memory_ids: false,
            tags: vec![],
            clear_tags: false,
            status: None,
            retire_status: None,
            retire_claims: vec![],
            diagnostics: None,
            scope: None,
            expected_revision: None,
        },
    )
    .unwrap();
    assert_eq!(preserved.tags, vec!["slo", "p99"]);
    assert_eq!(
        preserved.evidence["source_memory_ids"],
        json!(["mem.alpha", "mem.beta"])
    );

    // 2. Contradictory clear_* + non-empty values MUST fail closed with BadRequest
    let bad_tags = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Update,
            case_id: "eval.wave-c-clear".into(),
            question: None,
            description: None,
            answer: None,
            required_facts: None,
            forbidden_facts: None,
            source_memory_ids: vec![],
            clear_source_memory_ids: false,
            tags: vec!["contradiction".into()],
            clear_tags: true,
            status: None,
            retire_status: None,
            retire_claims: vec![],
            diagnostics: None,
            scope: None,
            expected_revision: None,
        },
    )
    .unwrap_err();
    assert!(matches!(bad_tags, ControlPlaneError::BadRequest(_)));

    let bad_src = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Update,
            case_id: "eval.wave-c-clear".into(),
            question: None,
            description: None,
            answer: None,
            required_facts: None,
            forbidden_facts: None,
            source_memory_ids: vec!["mem.gamma".into()],
            clear_source_memory_ids: true,
            tags: vec![],
            clear_tags: false,
            status: None,
            retire_status: None,
            retire_claims: vec![],
            diagnostics: None,
            scope: None,
            expected_revision: None,
        },
    )
    .unwrap_err();
    assert!(matches!(bad_src, ControlPlaneError::BadRequest(_)));

    // 3. Explicit clear_tags clears tags while preserving source_memory_ids
    let cleared_tags = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Update,
            case_id: "eval.wave-c-clear".into(),
            question: None,
            description: None,
            answer: None,
            required_facts: None,
            forbidden_facts: None,
            source_memory_ids: vec![],
            clear_source_memory_ids: false,
            tags: vec![],
            clear_tags: true,
            status: None,
            retire_status: None,
            retire_claims: vec![],
            diagnostics: None,
            scope: None,
            expected_revision: None,
        },
    )
    .unwrap();
    assert!(cleared_tags.tags.is_empty());
    assert_eq!(
        cleared_tags.evidence["source_memory_ids"],
        json!(["mem.alpha", "mem.beta"])
    );

    // 4. Explicit clear_source_memory_ids clears source_memory_ids to []
    let cleared_src = record_or_update_eval_case(
        &store,
        test_actor(),
        "personal",
        RecordOrUpdateEvalInput {
            mode: EvalUpsertMode::Update,
            case_id: "eval.wave-c-clear".into(),
            question: None,
            description: None,
            answer: None,
            required_facts: None,
            forbidden_facts: None,
            source_memory_ids: vec![],
            clear_source_memory_ids: true,
            tags: vec![],
            clear_tags: false,
            status: None,
            retire_status: None,
            retire_claims: vec![],
            diagnostics: None,
            scope: None,
            expected_revision: None,
        },
    )
    .unwrap();
    assert_eq!(cleared_src.evidence["source_memory_ids"], json!([]));
}
