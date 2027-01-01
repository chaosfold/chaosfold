use kernel_app::dataset::*;
use kernel_core::config::Config;
use kernel_core::models::{new_ulid, AssetRecord};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_data::{AnalyticalFormat, AnalyticalTableSource};
use kernel_store::dataset::{
    build_dataset_upsert_op, BlobHash, DatasetCommand, DatasetKind, NewDatasetPublication,
    PublicationId, VersionLabel, WritePrecondition,
};
use kernel_store::{RevisionCheck, RevisionConflictError, RevisionTarget, Store};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use tempfile::TempDir;

struct MockRuntime<'a> {
    store: &'a Store,
    store_home: PathBuf,
    can_upload: bool,
    upload_encrypted: bool,
    flip_store_encrypt_on_upload: bool,
    delete_asset_on_sql_resolve: Option<String>,
    has_active_views: bool,
    sql_sources: Mutex<Vec<AnalyticalTableSource>>,
    read_blobs: Mutex<BTreeMap<String, Vec<u8>>>,
    view_gate_rev_checks: Mutex<Vec<RevisionCheck>>,
    on_view_gate_mutate_sibling_uri: Option<String>,
}

impl<'a> MockRuntime<'a> {
    fn new(store: &'a Store, home: PathBuf) -> Self {
        Self {
            store,
            store_home: home,
            can_upload: false,
            upload_encrypted: false,
            flip_store_encrypt_on_upload: false,
            delete_asset_on_sql_resolve: None,
            has_active_views: false,
            sql_sources: Mutex::new(Vec::new()),
            read_blobs: Mutex::new(BTreeMap::new()),
            view_gate_rev_checks: Mutex::new(Vec::new()),
            on_view_gate_mutate_sibling_uri: None,
        }
    }
}

impl DatasetRuntimePort for MockRuntime<'_> {
    fn read_publication_bytes<'a>(
        &'a self,
        asset: &'a AssetRecord,
        selector: Option<&'a str>,
    ) -> AppFuture<'a, Result<Vec<u8>, DatasetError>> {
        Box::pin(async move {
            let key = selector
                .map(|s| format!("{}@{}", asset.uri, s))
                .unwrap_or_else(|| asset.uri.clone());
            if let Some(bytes) = self.read_blobs.lock().unwrap().get(&key).cloned() {
                return Ok(bytes);
            }
            if !asset.local_blob_sha256.is_empty() {
                let p = self.store.managed_blob_path(&asset.local_blob_sha256);
                if let Ok(b) = std::fs::read(&p) {
                    return Ok(b);
                }
            }
            Err(DatasetError::BadRequest(format!("missing mock blob for {}", key)))
        })
    }

    fn live_config(&self) -> Config {
        self.store.live_config()
    }

    fn can_upload_data_plane(&self) -> bool {
        self.can_upload
    }

    fn upload_structured_publication<'a>(
        &'a self,
        _plan: StructuredUploadPlan<'a>,
    ) -> AppFuture<'a, Result<UploadedLocation, DatasetError>> {
        Box::pin(async move {
            if self.flip_store_encrypt_on_upload {
                let _ = std::fs::write(
                    self.store_home.join("config.toml"),
                    "[data_plane]\nencrypt_tables = true\n",
                );
            }
            Ok(UploadedLocation {
                source_url: if self.can_upload {
                    "fs:///remote/mock.parquet".into()
                } else {
                    String::new()
                },
                mount_name: "managed_local".into(),
                remote_prefix: if self.can_upload {
                    "artifacts/mock.parquet".into()
                } else {
                    String::new()
                },
                encrypted: self.upload_encrypted,
            })
        })
    }

    fn upload_promoted_publication<'a>(
        &'a self,
        _asset: &'a AssetRecord,
        _target_kind: &'a str,
        _next_ver: &'a str,
        _plain_bytes: &'a [u8],
        _branch_encrypted: bool,
    ) -> AppFuture<'a, Result<UploadedLocation, DatasetError>> {
        Box::pin(async move {
            if self.flip_store_encrypt_on_upload {
                let _ = std::fs::write(
                    self.store_home.join("config.toml"),
                    "[data_plane]\nencrypt_tables = true\n",
                );
            }
            Ok(UploadedLocation {
                source_url: if self.can_upload {
                    "fs:///remote/promoted.parquet".into()
                } else {
                    String::new()
                },
                mount_name: "managed_local".into(),
                remote_prefix: if self.can_upload {
                    "artifacts/promoted.parquet".into()
                } else {
                    String::new()
                },
                encrypted: self.upload_encrypted,
            })
        })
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
        let loc = self
            .store_home
            .join("blobs")
            .join(local_blob_sha256)
            .to_string_lossy()
            .to_string();
        Box::pin(async move {
            Ok(CrystallizedUploadOutcome {
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: String::new(),
                storage_location: loc,
                want_encrypt: false,
            })
        })
    }

    fn stage_temp_parquet(
        &self,
        filename: &str,
        bytes: &[u8],
    ) -> Result<StagedTempFile, DatasetError> {
        let dir = self.store_home.join("staged_test");
        std::fs::create_dir_all(&dir).map_err(|e| DatasetError::Internal(e.to_string()))?;
        let p = dir.join(filename);
        std::fs::write(&p, bytes).map_err(|e| DatasetError::Internal(e.to_string()))?;
        Ok(StagedTempFile::new(p))
    }

    fn resolve_complete_sql_sources<'a>(
        &'a self,
        _sql: &'a str,
        _explicit_assets: &'a [String],
        _max_cloud_files: Option<usize>,
    ) -> AppFuture<'a, Result<Vec<AnalyticalTableSource>, DatasetError>> {
        if let Some(ref del_id) = self.delete_asset_on_sql_resolve {
            let _ = self.store.commit_ops(
                test_actor("concurrent_deleter"),
                Some("project:example.com/demo-lab"),
                vec![OpPayload::AssetDelete {
                    id: del_id.clone(),
                    timestamp: "2026-01-02T00:00:00Z".into(),
                }],
            );
        }
        let list = self.sql_sources.lock().unwrap().clone();
        Box::pin(async move { Ok(list) })
    }

    fn run_view_pre_commit_gate<'a>(
        &'a self,
        _candidates: &'a [ViewGateCandidate<'a>],
    ) -> AppFuture<'a, Result<ViewGateOutcome, DatasetError>> {
        let checks = self.view_gate_rev_checks.lock().unwrap().clone();
        if let Some(ref sib_uri) = self.on_view_gate_mutate_sibling_uri {
            if let Some(sib) = self.store.get_asset_by_uri(sib_uri).ok().flatten() {
                let op = build_dataset_upsert_op(
                    Some(&sib),
                    DatasetCommand::Describe(kernel_store::dataset::DatasetDescribePatch {
                        title: Some("Mutated Concurrently".into()),
                        description: None,
                        descriptor: None,
                        tags: None,
                        derived_from: None,
                    }),
                    "2026-02-12T12:30:00Z",
                )
                .unwrap();
                let _ = self.store.commit_ops(
                    test_actor("concurrent_sibling_writer"),
                    Some(&sib.scope_id),
                    vec![op],
                );
            }
        }
        Box::pin(async move {
            Ok(ViewGateOutcome {
                read_set_rev_checks: checks,
                ..ViewGateOutcome::default()
            })
        })
    }

    fn collect_catalog_sql_tables(&self) -> HashSet<String> {
        HashSet::new()
    }

    fn catalog_table_name_for_asset(&self, _asset_id: &str) -> Option<String> {
        None
    }

    fn check_active_head_views_for_dataset(
        &self,
        _uri: &str,
    ) -> Result<(bool, RevisionCheck), DatasetError> {
        let views = self
            .store
            .list_views(&kernel_core::scope::ScopeFilter::All, false)
            .map_err(DatasetError::internal)?;
        let pairs: Vec<(&str, &str)> = views
            .iter()
            .map(|v| (v.id.as_str(), v.revision.as_str()))
            .collect();
        Ok((
            self.has_active_views,
            RevisionCheck {
                target: RevisionTarget::ActiveViewsSet,
                expected_revision: kernel_store::compute_active_views_set_token(&pairs),
            },
        ))
    }

    fn format_put_view_hint(
        &self,
        base_uri: &str,
        kind: &str,
        _role: Option<&str>,
        _versions_len: usize,
        _row_count: usize,
        _col_count: usize,
        linked_views: &[Value],
    ) -> Option<String> {
        (kind == "structured_dataset" && linked_views.is_empty())
            .then(|| format!("mock view hint for {}", base_uri))
    }
}

fn open_test_store() -> (TempDir, Store) {
    let tmp = TempDir::new().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    (tmp, store)
}

fn test_actor(client: &str) -> ActorRef {
    ActorRef {
        kind: "agent".into(),
        client: client.into(),
        session_id: None,
    }
}

fn seed_workstream(store: &Store, slug: &str) -> String {
    let ws_id = format!("ws_{}", new_ulid());
    store
        .commit_ops(
            test_actor("test"),
            Some("project:example.com/demo-lab"),
            vec![OpPayload::WorkstreamUpsert {
                id: ws_id.clone(),
                slug: slug.into(),
                title: "Demo Lab".into(),
                goal: "Test dataset vertical slice".into(),
                status: "active".into(),
                current_state: String::new(),
                cautions: vec![],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: json!({}),
                repo_refs: vec![],
                canvas_layout: json!({}),
                timestamp: "2026-01-01T00:00:00Z".into(),
            }],
        )
        .unwrap();
    ws_id
}

async fn seed_conflicting_dataset(store: &Store, uri: &str, kind: DatasetKind) -> (String, String, Vec<u8>) {
    let b1 = b"{\"service\":\"api\",\"p99_ms\":42}".to_vec();
    let b2 = b"{\"service\":\"api\",\"p99_ms\":99}".to_vec();
    let m1 = kernel_data::ingest_tabular_bytes_to_parquet(&b1, Some("jsonl"), 1000, 5000)
        .await
        .unwrap();
    let m2 = kernel_data::ingest_tabular_bytes_to_parquet(&b2, Some("jsonl"), 1000, 5000)
        .await
        .unwrap();
    let s1 = store.write_managed_blob(&m1.parquet_bytes).unwrap();
    let s2 = store.write_managed_blob(&m2.parquet_bytes).unwrap();
    let pub_a = format!("pub_01aaaa{}", &m1.blake3_hash[..8]);
    let pub_b = format!("pub_01bbbb{}", &m2.blake3_hash[..8]);
    let aid = format!("ast_{}", new_ulid());
    let op_a = build_dataset_upsert_op(
        None,
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: aid.clone(),
            uri: uri.into(),
            title: "Service Metrics".into(),
            description: "Metrics".into(),
            publication_id: PublicationId::new(&pub_a).unwrap(),
            parent_publication_id: None,
            resolved_acks: vec![],
            version: VersionLabel::new("v1").unwrap(),
            kind,
            mime_type: "application/vnd.apache.parquet".into(),
            local_blob_sha256: s1,
            blake3: BlobHash::new(&m1.blake3_hash).unwrap(),
            byte_size: m1.parquet_bytes.len() as i64,
            remote_prefix: String::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            encrypted: false,
            schema: m1.schema_json,
            descriptor: Default::default(),
            tags: vec!["structured_data".into()],
            derived_from: vec![],
            row_count: 1,
            columns: m1.columns,
            note: "branch a".into(),
            sql_table: Some("service_metrics".into()),
            workstream_meta: None,
            pk_columns: Some(vec!["service".into()]),
            role: None,
            content_changed: true,
            crystallized: None,
        })),
        "2026-01-01T00:00:00Z",
    )
    .unwrap();
    let op_b = build_dataset_upsert_op(
        None,
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: aid,
            uri: uri.into(),
            title: "Service Metrics".into(),
            description: "Metrics".into(),
            publication_id: PublicationId::new(&pub_b).unwrap(),
            parent_publication_id: None,
            resolved_acks: vec![],
            version: VersionLabel::new("v1").unwrap(),
            kind,
            mime_type: "application/vnd.apache.parquet".into(),
            local_blob_sha256: s2,
            blake3: BlobHash::new(&m2.blake3_hash).unwrap(),
            byte_size: m2.parquet_bytes.len() as i64,
            remote_prefix: String::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            encrypted: false,
            schema: m2.schema_json,
            descriptor: Default::default(),
            tags: vec!["structured_data".into()],
            derived_from: vec![],
            row_count: 1,
            columns: m2.columns,
            note: "branch b".into(),
            sql_table: Some("service_metrics".into()),
            workstream_meta: None,
            pk_columns: Some(vec!["service".into()]),
            role: None,
            content_changed: true,
            crystallized: None,
        })),
        "2026-01-01T00:00:05Z",
    )
    .unwrap();
    store
        .commit_ops(test_actor("dev-a"), Some("project:example.com/demo-lab"), vec![op_a])
        .unwrap();
    store
        .commit_ops(test_actor("dev-b"), Some("project:example.com/demo-lab"), vec![op_b])
        .unwrap();
    (pub_a, pub_b, m1.parquet_bytes)
}

#[tokio::test]
async fn dataset_uri_summary_and_conflict_hint_contract() {
    let (_tmp, store) = open_test_store();
    let p_ws = parse_data_uri("@ws/service_metrics@v2", Some("demo-lab")).unwrap();
    assert_eq!(p_ws.base_uri, "data://ws/demo-lab/service_metrics");
    assert_eq!(p_ws.version.as_deref(), Some("v2"));
    assert_eq!(p_ws.virtual_path, "Workstreams/demo-lab");

    let p_long = parse_data_uri(
        "data://ws/very-long-workstream-slug-name-for-team-alpha/very_long_service_metrics_table_name",
        None,
    )
    .unwrap();
    assert!(p_long.default_sql_table.len() <= 56);

    let p_shared = parse_data_uri("@shared/team-alpha/metrics@pub_01xyz", None).unwrap();
    assert_eq!(p_shared.base_uri, "data://shared/team-alpha/metrics");
    assert_eq!(p_shared.version.as_deref(), Some("pub_01xyz"));

    let p_cryst = parse_data_uri("dataset://crystallized/service_metrics@pub_cryst_1", None).unwrap();
    assert_eq!(p_cryst.namespace, "crystallized");
    assert_eq!(p_cryst.version.as_deref(), Some("pub_cryst_1"));
    assert!(parse_data_uri("dataset://crystallized/service_metrics@legacy:abc", None).is_err());

    let p_bare = parse_data_uri("service_metrics", Some("demo-lab")).unwrap();
    assert_eq!(p_bare.base_uri, "data://ws/demo-lab/service_metrics");

    assert!(parse_data_uri("", Some("demo-lab")).is_err());
    assert!(parse_data_uri("@ws/service_metrics", None).is_err());
    assert!(parse_data_uri("data://ws/demo-lab/bad..seg", None).is_err());
    assert!(parse_data_uri("data://shared//metrics", None).is_err());
    assert!(parse_data_uri("https://example.com/x", None).is_err());

    assert_eq!(data_shorthand_from_uri("data://ws/demo-lab/metrics"), "@ws/metrics");
    assert_eq!(data_shorthand_from_uri("data://shared/ops/metrics"), "@shared/ops/metrics");

    let mut used = HashSet::new();
    assert_eq!(unique_table_name("service_metrics", &mut used), "service_metrics");
    assert_eq!(unique_table_name("service_metrics", &mut used), "service_metrics_2");

    assert_eq!(publication_availability(&store, &json!({})), "missing");
    assert_eq!(
        publication_availability(&store, &json!({ "object_key": "artifacts/x.parquet" })),
        "remote"
    );
    let sha = store.write_managed_blob(b"hello").unwrap();
    let b3 = blake3::hash(b"hello").to_hex().to_string();
    assert_eq!(
        publication_availability(&store, &json!({ "local_blob_sha256": sha, "blake3": b3 })),
        "local"
    );
    assert_eq!(
        publication_availability(
            &store,
            &json!({ "local_blob_sha256": sha, "blake3": "0".repeat(64) })
        ),
        "missing"
    );

    let ws_hint = build_put_batch_unlinked_hint(&["data://ws/demo-lab/metrics".into()]);
    assert!(ws_hint.contains("@ws/metrics") && ws_hint.contains("--mount ws"));
    let shared_hint = build_put_batch_unlinked_hint(&["data://shared/ops/metrics".into()]);
    assert!(shared_hint.contains("@shared/ops/metrics") && shared_hint.contains("--mount nav"));

    // Structured & crystallized conflict CLI recovery hints come from ONE formatter
    let (pub_a, _pub_b, _) = seed_conflicting_dataset(
        &store,
        "data://ws/demo-lab/metrics",
        DatasetKind::StructuredParquet,
    )
    .await;
    let ast = store.get_asset_by_uri("data://ws/demo-lab/metrics").unwrap().unwrap();
    let summary = format_artifact_summary(&ast);
    assert_eq!(summary["has_conflicts"], true);
    let rc = RevisionConflictError {
        target: ast.uri.clone(),
        expected: "rev_old".into(),
        actual: ast.revision.clone(),
    };
    let conflict = DatasetConflict::from_revision_conflict(&store, &rc);
    assert_eq!(conflict.code, DatasetConflictCode::DatasetConflict);
    let wire = conflict.to_wire_json();
    let hint = wire["recovery_hint"].as_str().unwrap();
    assert!(hint.contains("chaosfold data diff"));
    assert!(hint.contains("chaosfold data resolve data://ws/demo-lab/metrics"));
    assert!(hint.contains("chaosfold data put data://ws/demo-lab/metrics --file <merged>"));
    assert_eq!(wire["expected_revision"], "rev_old");
    assert_eq!(wire["actual_revision"], ast.revision);
    assert_eq!(wire["conflict_branches"][0]["availability"], "local");
    let (dl, dr) = resolve_default_diff_pair(&ast, None).unwrap();
    assert_eq!(dl, pub_a);
    assert_ne!(dl, dr);

    let cryst_recovery = DatasetRecoveryOptions {
        uri: "dataset://crystallized/service_metrics".into(),
        current_revision: "rev_123".into(),
        head_selector: "pub_head".into(),
        first_conflict_selector: Some("pub_alt".into()),
        crystallized_slug: Some("service_metrics".into()),
        supports_parquet_diff: true,
    };
    let cryst_hint = cryst_recovery.format_cli_hint();
    assert!(cryst_hint.contains("chaosfold data diff"));
    assert!(cryst_hint.contains("chaosfold query materialize '<SQL>' --slug service_metrics"));

    // Wave 2E (P2-02): structured_json conflicts MUST omit unsupported `chaosfold data diff`
    let json_recovery = DatasetRecoveryOptions {
        uri: "data://ws/demo-lab/settings".into(),
        current_revision: "rev_js".into(),
        head_selector: "pub_js_head".into(),
        first_conflict_selector: Some("pub_js_alt".into()),
        crystallized_slug: None,
        supports_parquet_diff: false,
    };
    let json_hint = json_recovery.format_cli_hint();
    assert!(!json_hint.contains("chaosfold data diff"), "json hint must omit data diff: {json_hint}");
    assert!(json_hint.contains("chaosfold data head data://ws/demo-lab/settings@pub_js_head"));
    assert!(json_hint.contains("chaosfold data resolve data://ws/demo-lab/settings"));

    let plain_conflict = DatasetConflict::from_store(
        &store,
        "data://ws/demo-lab/missing",
        None,
        DatasetConflictCode::RevisionConflict,
        "stale rev".into(),
        Some("r1".into()),
        Some("r2".into()),
    );
    assert!(plain_conflict.format_recovery_hint().contains("chaosfold data stat"));
    assert!(!format!("{:?}", plain_conflict).is_empty());
    assert!(!format!("{:?}", p_ws).is_empty());
    let err_int = DatasetError::internal("io err");
    assert!(matches!(err_int, DatasetError::Internal(_)));
    assert!(!format!("{:?}", err_int).is_empty());
    let err_commit_rc = DatasetError::from_commit_error(
        &store,
        RevisionConflictError {
            target: "data://ws/demo-lab/metrics".into(),
            expected: "r1".into(),
            actual: "r2".into(),
        }
        .into(),
        None,
    );
    assert!(matches!(err_commit_rc, DatasetError::Conflict(_)));
    assert!(matches!(
        DatasetError::from_commit_error(&store, anyhow::anyhow!("boom"), Some("ctx")),
        DatasetError::Internal(m) if m.contains("ctx: boom")
    ));
    assert!(matches!(
        DatasetError::from_commit_error(&store, anyhow::anyhow!("boom"), None),
        DatasetError::Internal(m) if m == "boom"
    ));
}

#[test]
fn guard_and_ledger_helpers_cover_redact_block_and_pk_merge() {
    let (_tmp, store) = open_test_store();
    let secret = format!("ghp_{}", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8");

    // Default block mode returns DatasetError::SecretDetected
    let err = guard_text(&store, &format!("token={}", secret)).unwrap_err();
    assert!(matches!(err, DatasetError::SecretDetected(_)));

    // Mask mode mutates strings, Option, Vec, and nested JSON values
    let tmp_redact = TempDir::new().unwrap();
    std::fs::write(tmp_redact.path().join("config.toml"), "redact_mode = \"mask\"\n").unwrap();
    let store_redact = Store::open(tmp_redact.path()).unwrap();

    let mut s = format!("token={}", secret);
    guard_mut(&store_redact, &mut s).unwrap();
    assert!(!s.contains(&secret));

    let mut opt = Some(format!("token={}", secret));
    guard_opt_mut(&store_redact, &mut opt).unwrap();
    assert!(!opt.unwrap().contains(&secret));

    let mut vec_vals = vec![format!("token={}", secret)];
    guard_vec_mut(&store_redact, &mut vec_vals).unwrap();
    assert!(!vec_vals[0].contains(&secret));

    let mut jv = json!({ "nested": [format!("token={}", secret)], "num": 1 });
    guard_json_value(&store_redact, &mut jv).unwrap();
    assert!(!jv["nested"][0].as_str().unwrap().contains(&secret));

    // Ledger parsing & PK merge
    let rt = tokio::runtime::Runtime::new().unwrap();
    let csv_rows = rt
        .block_on(parse_rows_for_ledger(b"service,p99_ms\napi,42\nworker,85\n", Some("csv")))
        .unwrap();
    assert_eq!(csv_rows.len(), 2);
    let tsv_rows = rt
        .block_on(parse_rows_for_ledger(b"service\tp99_ms\napi\t40\n", Some("tsv")))
        .unwrap();
    assert_eq!(tsv_rows.len(), 1);
    let json_rows = rt
        .block_on(parse_rows_for_ledger(
            br#"[{"service":"api","p99_ms":38,"region":"us"}]"#,
            Some("json"),
        ))
        .unwrap();
    let (merged_bytes, added_cols) =
        merge_rows_by_pk(csv_rows, json_rows, &["service".into()]).unwrap();
    assert_eq!(added_cols, vec!["region".to_string()]);
    let merged_txt = String::from_utf8(merged_bytes).unwrap();
    assert!(merged_txt.contains("\"p99_ms\":38"));
    assert!(merged_txt.contains("\"worker\""));

    // Duplicate PK in incoming batch uses last-write-wins; missing PK errors
    let dup = vec![
        serde_json::from_value(json!({"service":"api","p99_ms":1})).unwrap(),
        serde_json::from_value(json!({"service":"api","p99_ms":2})).unwrap(),
    ];
    let (dup_bytes, _) = merge_rows_by_pk(vec![], dup, &["service".into()]).unwrap();
    let dup_txt = String::from_utf8(dup_bytes).unwrap();
    assert!(dup_txt.contains("\"p99_ms\":2") && !dup_txt.contains("\"p99_ms\":1"));
    let missing = vec![serde_json::from_value(json!({"p99_ms":1})).unwrap()];
    assert!(merge_rows_by_pk(vec![], missing, &["service".into()]).is_err());
}

#[tokio::test]
async fn headless_put_batch_and_resolve_use_cases() {
    let (tmp, store) = open_test_store();
    seed_workstream(&store, "demo-lab");
    let runtime = MockRuntime::new(&store, tmp.path().to_path_buf());
    let actor = test_actor("team-alpha");

    // 1. Single put_dataset v1 + unchanged re-put + PK ledger merge v2
    let item_v1 = PutDatasetItem {
        target: Some("@ws/service_metrics".into()),
        content: Some("service,p99_ms\napi,42\nworker,85\n".into()),
        format: Some("csv".into()),
        pk: vec!["service".into()],
        role: Some("deliverable".into()),
        ..Default::default()
    };
    let out1 = put_dataset(&store, &runtime, actor.clone(), &item_v1, Some("demo-lab"), None)
        .await
        .unwrap();
    assert_eq!(out1.item["version"], "v1");
    assert_eq!(out1.item["changed"], true);
    assert_eq!(out1.unlinked_datasets, vec!["data://ws/demo-lab/service_metrics"]);
    let rev1 = out1.item["revision"].as_str().unwrap().to_string();

    let item_same = PutDatasetItem {
        expected_revision: Some(rev1.clone()),
        ..item_v1.clone()
    };
    let out_same = put_dataset(&store, &runtime, actor.clone(), &item_same, Some("demo-lab"), None)
        .await
        .unwrap();
    assert_eq!(out_same.item["changed"], false);
    assert_eq!(out_same.item["version"], "v1");

    let item_v2 = PutDatasetItem {
        target: Some("@ws/service_metrics".into()),
        content: Some("service,p99_ms,region\napi,35,us\n".into()),
        format: Some("csv".into()),
        pk: vec!["service".into()],
        expected_revision: Some(out_same.item["revision"].as_str().unwrap().to_string()),
        ..Default::default()
    };
    let out2 = put_dataset(&store, &runtime, actor.clone(), &item_v2, Some("demo-lab"), None)
        .await
        .unwrap();
    assert_eq!(out2.item["version"], "v2");
    assert_eq!(out2.item["added_columns"], json!(["region"]));

    // Default diff pair on linear v1->v2 uses parent publication
    let (_, ast_v2) = resolve_target_dataset(&store, Some("@ws/service_metrics"), Some("demo-lab"), "diff").unwrap();
    let (l_sel, r_sel) = resolve_default_diff_pair(&ast_v2, None).unwrap();
    assert_ne!(l_sel, r_sel);

    // 2. Stale expected_revision & CreateOnly conflict
    let stale_item = PutDatasetItem {
        expected_revision: Some("rev_stale".into()),
        ..item_v2.clone()
    };
    assert!(matches!(
        put_dataset(&store, &runtime, actor.clone(), &stale_item, Some("demo-lab"), None).await,
        Err(DatasetError::Conflict(_))
    ));
    let create_only = PutDatasetItem {
        expected_revision: Some(String::new()),
        ..item_v2.clone()
    };
    assert!(matches!(
        put_dataset(&store, &runtime, actor.clone(), &create_only, Some("demo-lab"), None).await,
        Err(DatasetError::Conflict(_))
    ));

    // 3. Batch put (structured_dataset + structured_json) + validation errors
    let batch_items = vec![
        PutDatasetItem {
            target: Some("@ws/batch_tbl".into()),
            content: Some("k,v\na,1\n".into()),
            format: Some("csv".into()),
            ..Default::default()
        },
        PutDatasetItem {
            target: Some("@ws/batch_cfg".into()),
            content: Some("{\"threshold\":100}".into()),
            format: Some("json-doc".into()),
            ..Default::default()
        },
    ];
    let batch_out = put_dataset_batch(
        &store,
        &runtime,
        actor.clone(),
        PutBatchRequest {
            items: &batch_items,
            explicit_outer_ws: None,
            default_bound_slug: Some("demo-lab"),
            default_scope: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(batch_out.items.len(), 2);
    assert_eq!(batch_out.items[1]["kind"], "structured_json");

    // Empty batch & duplicate target batch rejected
    assert!(matches!(
        put_dataset_batch(
            &store,
            &runtime,
            actor.clone(),
            PutBatchRequest {
                items: &[],
                explicit_outer_ws: None,
                default_bound_slug: Some("demo-lab"),
                default_scope: None,
            }
        )
        .await,
        Err(DatasetError::BadRequest(_))
    ));
    let dup_items = vec![batch_items[0].clone(), batch_items[0].clone()];
    assert!(matches!(
        put_dataset_batch(
            &store,
            &runtime,
            actor.clone(),
            PutBatchRequest {
                items: &dup_items,
                explicit_outer_ws: None,
                default_bound_slug: Some("demo-lab"),
                default_scope: None,
            }
        )
        .await,
        Err(DatasetError::BadRequest(_))
    ));

    // 4. Conflict resolution: `--keep head` AND `--keep <conflict_pub_id>` promotion
    let (pub_a, _pub_b, bytes_a) = seed_conflicting_dataset(
        &store,
        "data://ws/demo-lab/forked_a",
        DatasetKind::StructuredParquet,
    )
    .await;
    let forked_a = store.get_asset_by_uri("data://ws/demo-lab/forked_a").unwrap().unwrap();
    let res_head = resolve_dataset(
        &store,
        &runtime,
        actor.clone(),
        ResolveDatasetInput {
            target: Some("data://ws/demo-lab/forked_a".into()),
            bound_slug: Some("demo-lab".into()),
            precondition: WritePrecondition::MatchRevision(forked_a.revision.clone()),
            keep: Some("head".into()),
            note: Some("keep latest".into()),
            resolve_conflicts: vec![],
        },
    )
    .await
    .unwrap();
    assert_eq!(res_head.resolved_conflict_ids, vec![pub_a.clone()]);

    let (pub_c, _pub_d, _) = seed_conflicting_dataset(
        &store,
        "data://ws/demo-lab/forked_b",
        DatasetKind::StructuredParquet,
    )
    .await;
    let forked_b = store.get_asset_by_uri("data://ws/demo-lab/forked_b").unwrap().unwrap();
    runtime
        .read_blobs
        .lock()
        .unwrap()
        .insert(format!("data://ws/demo-lab/forked_b@{}", pub_c), bytes_a);
    let res_promote = resolve_dataset(
        &store,
        &runtime,
        actor.clone(),
        ResolveDatasetInput {
            target: Some("data://ws/demo-lab/forked_b".into()),
            bound_slug: Some("demo-lab".into()),
            precondition: WritePrecondition::MatchRevision(forked_b.revision.clone()),
            keep: Some(pub_c.clone()),
            note: None,
            resolve_conflicts: vec!["all".into()],
        },
    )
    .await
    .unwrap();
    assert_eq!(res_promote.version, "v2");
    assert_eq!(res_promote.kept_publication_id, pub_c);
}

#[tokio::test]
async fn headless_materialize_and_verify_use_cases() {
    let (tmp, store) = open_test_store();
    let runtime = MockRuntime::new(&store, tmp.path().to_path_buf());
    let actor = test_actor("team-alpha");
    let scope = "project:example.com/demo-lab";

    // Stage a local CSV source table for SQL materialization & verification
    let csv_path = tmp.path().join("metrics.csv");
    std::fs::write(&csv_path, "service,p99_ms\napi,42\nworker,85\n").unwrap();
    runtime.sql_sources.lock().unwrap().push(AnalyticalTableSource {
        table_name: "raw_metrics".into(),
        asset_id: None,
        asset_uri: None,
        title: "raw_metrics".into(),
        format: AnalyticalFormat::Csv,
        location: csv_path.to_string_lossy().to_string(),
        source_kind: "local_fs".into(),
        publication_id: None,
        content_hash: None,
        narrowed_subpath: false,
    });

    // Seed a linked recipe so materialize updates it atomically
    store
        .commit_ops(
            actor.clone(),
            Some(scope),
            vec![OpPayload::RecipeUpsert {
                id: format!("rcp_{}", new_ulid()),
                uri: "recipe://demo-lab/metrics".into(),
                title: "Metrics Recipe".into(),
                description: "Aggregate p99".into(),
                tier: "sql_view".into(),
                version: 1,
                body: "SELECT service, p99_ms FROM raw_metrics".into(),
                input_assets: vec![],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "draft".into(),
                timestamp: "2026-01-01T00:00:00Z".into(),
            }],
        )
        .unwrap();

    fn mk_mat_input(
        slug: &str,
        title: Option<&str>,
        recipe_uri: Option<&str>,
        assertions: Value,
        precondition: WritePrecondition,
    ) -> MaterializeQueryInput {
        MaterializeQueryInput {
            sql: "SELECT service, p99_ms FROM raw_metrics".into(),
            slug: Some(slug.into()),
            title: title.map(ToString::to_string),
            description: None,
            virtual_path: None,
            recipe_uri: recipe_uri.map(ToString::to_string),
            derived_from: vec![],
            tags: vec![],
            assets: vec![],
            assertions,
            max_rows: None,
            max_cloud_files: None,
            precondition,
            resolve_conflicts: vec![],
        }
    }

    // 1. Passing materialize_query -> verified
    let mat_ok = materialize_query(
        &store,
        &runtime,
        actor.clone(),
        scope,
        &mk_mat_input(
            "service_metrics",
            Some("Service Metrics"),
            Some("recipe://demo-lab/metrics"),
            json!([{ "type": "min_rows", "value": 2 }]),
            WritePrecondition::CreateOnly,
        ),
    )
    .await
    .unwrap();
    assert!(mat_ok.ok);
    assert_eq!(mat_ok.verification_status, "verified");
    assert!(mat_ok.failure_alert.is_none());
    assert_eq!(mat_ok.version, "v1");

    // 2. Failing assertion on v2 produces AssertionFailureAlert
    let mat_fail = materialize_query(
        &store,
        &runtime,
        actor.clone(),
        scope,
        &mk_mat_input(
            "service_metrics",
            None,
            None,
            json!([{ "type": "min_rows", "value": 99 }]),
            WritePrecondition::MatchRevision(mat_ok.revision.clone()),
        ),
    )
    .await
    .unwrap();
    assert!(!mat_fail.ok);
    assert_eq!(mat_fail.verification_status, "failed");
    assert!(mat_fail.failure_alert.is_some());

    // 2b. S6_01: materialize_query enforces SecretGuard pre-execution before writing local blobs or uploading.
    let mut secret_req = mk_mat_input(
        "secret_leaker",
        Some("Secret Leak Check"),
        None,
        json!([]),
        WritePrecondition::CreateOnly,
    );
    secret_req.sql =
        "SELECT 'sk-proj-1234567890abcdefghijklmnopqrstuvwxyz123456' AS tok FROM raw_metrics"
            .into();
    let sec_err = materialize_query(&store, &runtime, actor.clone(), scope, &secret_req)
        .await
        .unwrap_err();
    assert!(
        matches!(sec_err, DatasetError::SecretDetected(_)),
        "expected SecretDetected before SQL execution/upload, got {sec_err:?}"
    );
    assert!(store
        .get_asset_by_uri("dataset://crystallized/secret_leaker")
        .unwrap()
        .is_none());

    // 3. Stale precondition on materialize_query yields structured DatasetConflict
    let err = materialize_query(
        &store,
        &runtime,
        actor.clone(),
        scope,
        &mk_mat_input(
            "service_metrics",
            None,
            None,
            json!([]),
            WritePrecondition::MatchRevision("rev_wrong".into()),
        ),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, DatasetError::Conflict(_)));

    // P1-01: materialize_query shares certifying SQL policy — a sql_scalar_assert querying input
    // table `raw_metrics` instead of `crystallized_output` MUST fail closed!
    let cross_tbl_err = materialize_query(
        &store,
        &runtime,
        actor.clone(),
        scope,
        &mk_mat_input(
            "service_metrics",
            None,
            None,
            json!([{
                "type": "sql_scalar_assert",
                "sql": "SELECT COUNT(*) FROM raw_metrics",
                "op": ">=",
                "value": 1
            }]),
            WritePrecondition::MatchRevision(mat_fail.revision.clone()),
        ),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(cross_tbl_err, DatasetError::BadRequest(ref m) if m.contains("crystallized_output")),
        "P1-01: materialize must reject cross-table certifying sql_scalar_assert, got: {cross_tbl_err:?}"
    );

    // 4. verify_publication on target_table (bound to evaluated publication), SQL, and persisted asset_id
    let ast_v2 = store.get_asset(&mat_fail.asset_id).unwrap().unwrap();
    let v2_view = kernel_store::dataset::DatasetView::from_asset(&ast_v2);
    let v2_head = v2_view.head().unwrap();
    runtime.sql_sources.lock().unwrap().push(AnalyticalTableSource {
        table_name: "service_metrics".into(),
        asset_id: Some(mat_fail.asset_id.clone()),
        asset_uri: Some(ast_v2.uri.clone()),
        title: "Service Metrics".into(),
        format: AnalyticalFormat::Csv,
        location: csv_path.to_string_lossy().to_string(),
        source_kind: "managed_blob".into(),
        publication_id: Some(v2_head.publication_id().as_str().to_string()),
        content_hash: v2_head.content_hash().map(|h| h.as_str().to_string()),
        narrowed_subpath: false,
    });
    let ver_tbl = verify_publication(
        &store,
        &runtime,
        actor.clone(),
        scope,
        &VerifyPublicationInput {
            target_table: Some("service_metrics".into()),
            sql: None,
            asset_id: Some(mat_fail.asset_id.clone()),
            recipe_uri: None,
            assets: vec![],
            assertions: json!([{ "type": "min_rows", "value": 1 }]),
            max_cloud_files: None,
            precondition: WritePrecondition::Implicit,
        },
    )
    .await
    .unwrap();
    assert!(ver_tbl.ok);
    assert_eq!(ver_tbl.target_table, "service_metrics");
    assert_eq!(ver_tbl.verification_status, "verified");

    // P1-01: Unbound/mismatched target_table or ad-hoc SQL MUST NOT certify another asset_id!
    let mismatch_err = verify_publication(
        &store,
        &runtime,
        actor.clone(),
        scope,
        &VerifyPublicationInput {
            target_table: Some("raw_metrics".into()),
            sql: None,
            asset_id: Some(mat_fail.asset_id.clone()),
            recipe_uri: None,
            assets: vec![],
            assertions: json!([{ "type": "min_rows", "value": 1 }]),
            max_cloud_files: None,
            precondition: WritePrecondition::Implicit,
        },
    )
    .await
    .err()
    .expect("mismatched target_table must fail");
    assert!(matches!(mismatch_err, DatasetError::BadRequest(_)), "{mismatch_err:?}");

    let sql_asset_err = verify_publication(
        &store,
        &runtime,
        actor.clone(),
        scope,
        &VerifyPublicationInput {
            target_table: None,
            sql: Some("SELECT 1 AS ok".into()),
            asset_id: Some(mat_fail.asset_id.clone()),
            recipe_uri: None,
            assets: vec![],
            assertions: json!([{ "type": "min_rows", "value": 1 }]),
            max_cloud_files: None,
            precondition: WritePrecondition::Implicit,
        },
    )
    .await
    .err()
    .expect("ad-hoc sql with asset_id must fail");
    assert!(matches!(sql_asset_err, DatasetError::BadRequest(_)), "{sql_asset_err:?}");

    // sql_scalar_assert resolves referenced SQL tables via append_rule_sql_sources
    let ver_scalar = verify_publication(
        &store,
        &runtime,
        actor.clone(),
        scope,
        &VerifyPublicationInput {
            target_table: None,
            sql: Some("SELECT 1 AS ok".into()),
            asset_id: None,
            recipe_uri: None,
            assets: vec![],
            assertions: json!([{
                "type": "sql_scalar_assert",
                "sql": "SELECT COUNT(*) FROM raw_metrics",
                "op": "==",
                "value": 2
            }]),
            max_cloud_files: None,
            precondition: WritePrecondition::Implicit,
        },
    )
    .await
    .unwrap();
    assert!(ver_scalar.ok);

    let ver_sql_fail = verify_publication(
        &store,
        &runtime,
        actor.clone(),
        scope,
        &VerifyPublicationInput {
            target_table: None,
            sql: Some("SELECT service, p99_ms FROM raw_metrics".into()),
            asset_id: None,
            recipe_uri: Some("recipe://demo-lab/metrics".into()),
            assets: vec![],
            assertions: json!([{ "type": "min_rows", "value": 50 }]),
            max_cloud_files: None,
            precondition: WritePrecondition::Implicit,
        },
    )
    .await
    .unwrap();
    assert!(!ver_sql_fail.ok);
    assert_eq!(
        ver_sql_fail.failure_alert.as_ref().map(|a| a.entity_ref.as_str()),
        Some("recipe://demo-lab/metrics")
    );

    // Missing both target_table and sql rejected
    assert!(matches!(
        verify_publication(
            &store,
            &runtime,
            actor,
            scope,
            &VerifyPublicationInput {
                target_table: None,
                sql: None,
                asset_id: None,
                recipe_uri: None,
                assets: vec![],
                assertions: json!([]),
                max_cloud_files: None,
                precondition: WritePrecondition::Implicit,
            }
        )
        .await,
        Err(DatasetError::BadRequest(_))
    ));
}

#[tokio::test]
async fn wave2e_regressions_encryption_snapshot_verify_scope_materialize_recipe_and_conflict_codes() {
    let (tmp, store) = open_test_store();
    let _ws_id = seed_workstream(&store, "demo-lab");
    let scope = "project:example.com/demo-lab";
    let actor = test_actor("wave2e");

    // 1. P1-01: Flipping `encrypt_tables = true` on disk mid-upload MUST NOT mislabel
    //    an unencrypted upload (`UploadedLocation.encrypted = false`) as `encrypted = true`!
    let mut rt_enc = MockRuntime::new(&store, tmp.path().to_path_buf());
    rt_enc.can_upload = true;
    rt_enc.upload_encrypted = false;
    rt_enc.flip_store_encrypt_on_upload = true;
    let put_enc = put_dataset(
        &store,
        &rt_enc,
        actor.clone(),
        &PutDatasetItem {
            target: Some("@ws/enc_race".into()),
            content: Some("[{\"service\":\"api\",\"p99_ms\":12}]".into()),
            format: Some("json".into()),
            title: Some("Enc Race".into()),
            ..Default::default()
        },
        Some("demo-lab"),
        None,
    )
    .await
    .unwrap();
    let enc_uri = put_enc.item["uri"].as_str().unwrap();
    assert!(
        store.live_config().data_plane.encrypt_tables,
        "test must genuinely flip live data_plane.encrypt_tables on disk during upload"
    );
    let ast_enc = store.get_asset_by_uri(enc_uri).unwrap().unwrap();
    assert_eq!(ast_enc.provenance["encrypted"], json!(false));
    assert_eq!(ast_enc.provenance["versions"][0]["encrypted"], json!(false));

    // 2. P2-01 + P2-02: JSON conflict returns `DatasetConflict`, omits `data diff`, and
    //    materialize unresolved fork does NOT fabricate `expected_revision: ""`.
    let json_uri = "data://ws/demo-lab/json_fork";
    let h1 = blake3::hash(b"{\"a\":1}").to_hex().to_string();
    let h2 = blake3::hash(b"{\"a\":2}").to_hex().to_string();
    let b1 = store.write_managed_blob(b"{\"a\":1}").unwrap();
    let b2 = store.write_managed_blob(b"{\"a\":2}").unwrap();
    let ast_js_id = format!("ast_{}", new_ulid());
    let mk_js = |pid: &str, h: &str, blob: &str| {
        build_dataset_upsert_op(
            None,
            DatasetCommand::Publish(Box::new(NewDatasetPublication {
                id: ast_js_id.clone(),
                uri: json_uri.into(),
                title: "JSON Fork".into(),
                description: "JSON Fork".into(),
                publication_id: PublicationId::new(pid).unwrap(),
                parent_publication_id: None,
                resolved_acks: vec![],
                version: VersionLabel::new("v1").unwrap(),
                kind: DatasetKind::StructuredJson,
                mime_type: "application/json".into(),
                local_blob_sha256: blob.into(),
                blake3: BlobHash::new(h).unwrap(),
                byte_size: 7,
                remote_prefix: String::new(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                encrypted: false,
                schema: json!({}),
                descriptor: Default::default(),
                tags: vec![],
                derived_from: vec![],
                row_count: 1,
                columns: vec![],
                note: String::new(),
                sql_table: None,
                workstream_meta: None,
                pk_columns: None,
                role: None,
                content_changed: true,
                crystallized: None,
            })),
            "2026-01-01T00:00:00Z",
        )
        .unwrap()
    };
    store.commit_ops(actor.clone(), Some(scope), vec![mk_js("pub_js1", &h1, &b1)]).unwrap();
    store.commit_ops(actor.clone(), Some(scope), vec![mk_js("pub_js2", &h2, &b2)]).unwrap();
    let js_ast = store.get_asset_by_uri(json_uri).unwrap().unwrap();
    let js_conflict = DatasetConflict::from_store(
        &store,
        json_uri,
        Some(&js_ast),
        DatasetConflictCode::for_asset(Some(&js_ast)),
        "fork".into(),
        None,
        None,
    );
    assert_eq!(js_conflict.code, DatasetConflictCode::DatasetConflict);
    let js_wire = js_conflict.to_wire_json();
    assert!(!js_wire["recovery_hint"].as_str().unwrap().contains("chaosfold data diff"));
    assert!(js_wire.get("expected_revision").is_none());

    // 3. P1-08: `materialize_query` blocks `view_v1` / `view://` recipe targets, preserves
    //    existing recipe provenance keys, and verifies recipe CAS revision!
    let view_id = format!("rcp_{}", new_ulid());
    let rcp_id = format!("rcp_{}", new_ulid());
    store
        .commit_ops(
            actor.clone(),
            Some(scope),
            vec![
                OpPayload::RecipeUpsert {
                    id: view_id.clone(),
                    uri: "view://demo-lab/dashboard".into(),
                    title: "Dashboard View".into(),
                    description: "Dynamic view".into(),
                    tier: "view_v1".into(),
                    version: 1,
                    body: "<html></html>".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({ "owner": "team-alpha" }),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-01T00:00:00Z".into(),
                },
                OpPayload::RecipeUpsert {
                    id: rcp_id.clone(),
                    uri: "recipe://demo-lab/preserved".into(),
                    title: "Preserved Recipe".into(),
                    description: "Analytical recipe".into(),
                    tier: "sql_v1".into(),
                    version: 1,
                    body: "SELECT * FROM raw_metrics".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({ "author_note": "keep-me", "custom_tag": 42 }),
                    verification_status: "unverified".into(),
                    timestamp: "2026-01-01T00:00:00Z".into(),
                },
            ],
        )
        .unwrap();

    let raw_pq = kernel_data::ingest_tabular_bytes_to_parquet(
        b"service,p99_ms\napi,15\n",
        Some("csv"),
        100,
        5000,
    )
    .await
    .unwrap();
    let pq_path = tmp.path().join("wave2e_raw.parquet");
    std::fs::write(&pq_path, &raw_pq.parquet_bytes).unwrap();
    let rt = MockRuntime::new(&store, tmp.path().to_path_buf());
    rt.sql_sources.lock().unwrap().push(AnalyticalTableSource {
        table_name: "raw_metrics".into(),
        asset_id: None,
        asset_uri: None,
        title: "raw".into(),
        format: AnalyticalFormat::Parquet,
        location: pq_path.to_string_lossy().to_string(),
        source_kind: "local_fs".into(),
        publication_id: None,
        content_hash: None,
        narrowed_subpath: false,
    });

    // Reject view:// URI and view_v1 recipe ID fail-fast
    for bad_rcp in ["view://demo-lab/dashboard", view_id.as_str()] {
        let err = materialize_query(
            &store,
            &rt,
            actor.clone(),
            scope,
            &MaterializeQueryInput {
                sql: "SELECT service, p99_ms FROM raw_metrics".into(),
                slug: Some("w2e_mat".into()),
                title: None,
                description: None,
                virtual_path: None,
                recipe_uri: Some(bad_rcp.into()),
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
        assert!(matches!(err, DatasetError::BadRequest(m) if m.contains("dynamic view")));
    }

    // Valid recipe preserves existing provenance keys (`author_note`, `custom_tag`) AND advances recipe revision for CAS!
    let before_rcp = store.get_recipe_by_id_or_uri(&rcp_id).unwrap().unwrap();
    let mat_ok = materialize_query(
        &store,
        &rt,
        actor.clone(),
        scope,
        &MaterializeQueryInput {
            sql: "SELECT service, p99_ms FROM raw_metrics".into(),
            slug: Some("w2e_mat".into()),
            title: None,
            description: None,
            virtual_path: None,
            recipe_uri: Some("recipe://demo-lab/preserved".into()),
            derived_from: vec![],
            tags: vec![],
            assets: vec![],
            assertions: json!([{ "type": "min_rows", "value": 1 }]),
            max_rows: None,
            max_cloud_files: None,
            precondition: WritePrecondition::Implicit,
            resolve_conflicts: vec![],
        },
    )
    .await
    .unwrap();
    let updated_rcp = store.get_recipe_by_id_or_uri(&rcp_id).unwrap().unwrap();
    assert_ne!(
        updated_rcp.revision, before_rcp.revision,
        "recipe revision must change when output/assertions/provenance/status change so CAS prevents concurrent overwrites"
    );
    assert_eq!(updated_rcp.provenance["author_note"], json!("keep-me"));
    assert_eq!(updated_rcp.provenance["custom_tag"], json!(42));
    assert_eq!(updated_rcp.provenance["last_run_status"], json!("verified"));

    // 4. P1-07: `verify_publication` enforces precondition, preserves `ast.scope_id`, and
    //    returns `NotFound` if the pre-eval asset is concurrently deleted during evaluation!
    let wrong_rev = verify_publication(
        &store,
        &rt,
        actor.clone(),
        "personal",
        &VerifyPublicationInput {
            target_table: Some("raw_metrics".into()),
            sql: None,
            asset_id: Some(mat_ok.asset_id.clone()),
            recipe_uri: None,
            assets: vec![],
            assertions: json!([{ "type": "min_rows", "value": 1 }]),
            max_cloud_files: None,
            precondition: WritePrecondition::MatchRevision("rev_stale".into()),
        },
    )
    .await
    .err()
    .expect("stale revision must fail");
    assert!(matches!(wrong_rev, DatasetError::Conflict(_)));

    let mat_ast = store.get_asset(&mat_ok.asset_id).unwrap().unwrap();
    let mat_view = kernel_store::dataset::DatasetView::from_asset(&mat_ast);
    let mat_head = mat_view.head().unwrap();
    rt.sql_sources.lock().unwrap().push(AnalyticalTableSource {
        table_name: "wave2e_metrics".into(),
        asset_id: Some(mat_ok.asset_id.clone()),
        asset_uri: Some(mat_ast.uri.clone()),
        title: "wave2e_metrics".into(),
        format: AnalyticalFormat::Parquet,
        location: pq_path.to_string_lossy().to_string(),
        source_kind: "managed_blob".into(),
        publication_id: Some(mat_head.publication_id().as_str().to_string()),
        content_hash: mat_head.content_hash().map(|h| h.as_str().to_string()),
        narrowed_subpath: false,
    });

    let matching_ver = verify_publication(
        &store,
        &rt,
        actor.clone(),
        "personal", // DIFFERENT request scope — asset MUST stay in original `scope`!
        &VerifyPublicationInput {
            target_table: Some("wave2e_metrics".into()),
            sql: None,
            asset_id: Some(mat_ok.asset_id.clone()),
            recipe_uri: None,
            assets: vec![],
            assertions: json!([{ "type": "min_rows", "value": 1 }]),
            max_cloud_files: None,
            precondition: WritePrecondition::MatchRevision(mat_ok.revision.clone()),
        },
    )
    .await
    .unwrap();
    assert!(matching_ver.ok);
    let after_ver_ast = store.get_asset(&mat_ok.asset_id).unwrap().unwrap();
    assert_eq!(after_ver_ast.scope_id, scope, "verify must not move asset across scopes");

    let mut rt_del = MockRuntime::new(&store, tmp.path().to_path_buf());
    rt_del.sql_sources.lock().unwrap().push(AnalyticalTableSource {
        table_name: "wave2e_metrics".into(),
        asset_id: Some(mat_ok.asset_id.clone()),
        asset_uri: Some(mat_ast.uri.clone()),
        title: "wave2e_metrics".into(),
        format: AnalyticalFormat::Parquet,
        location: pq_path.to_string_lossy().to_string(),
        source_kind: "managed_blob".into(),
        publication_id: Some(mat_head.publication_id().as_str().to_string()),
        content_hash: mat_head.content_hash().map(|h| h.as_str().to_string()),
        narrowed_subpath: false,
    });
    rt_del.delete_asset_on_sql_resolve = Some(mat_ok.asset_id.clone());
    let vanish_err = verify_publication(
        &store,
        &rt_del,
        actor,
        scope,
        &VerifyPublicationInput {
            target_table: Some("wave2e_metrics".into()),
            sql: None,
            asset_id: Some(mat_ok.asset_id.clone()),
            recipe_uri: None,
            assets: vec![],
            assertions: json!([{ "type": "min_rows", "value": 1 }]),
            max_cloud_files: None,
            precondition: WritePrecondition::Implicit,
        },
    )
    .await
    .err()
    .expect("concurrently deleted asset must fail");
    assert!(matches!(vanish_err, DatasetError::NotFound(_)), "got {vanish_err:?}");
}

#[tokio::test]
async fn pk_decimal_precision_and_stale_pk_hygiene_across_replace_sql_and_promote() {
    let tmp = TempDir::new().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let rt = MockRuntime::new(&store, tmp.path().to_path_buf());
    let actor = ActorRef::default();
    let scope = "project:demo-lab";

    // 1. P1-5: Seed Parquet with DECIMAL(20,0) and DECIMAL(30,6) columns
    let mut dec_cols = BTreeMap::new();
    dec_cols.insert(
        "batch_id".into(),
        kernel_data::PreservedDecimalType::Decimal128 {
            precision: 20,
            scale: 0,
        },
    );
    dec_cols.insert(
        "amount".into(),
        kernel_data::PreservedDecimalType::Decimal128 {
            precision: 30,
            scale: 6,
        },
    );
    let v1_pq = kernel_data::ingest_jsonl_bytes_preserving_decimals(
        concat!(
            "{\"service\":\"api\",\"batch_id\":\"9007199254740992\",\"amount\":\"12345678901234567890.123456\",\"p99_ms\":20}\n",
            "{\"service\":\"worker\",\"batch_id\":\"99999999999999999999\",\"amount\":\"9223372036854775809.000000\",\"p99_ms\":30}\n"
        )
        .as_bytes(),
        &dec_cols,
        100,
        5_000,
    )
    .await
    .unwrap();
    let v2_pq = kernel_data::ingest_jsonl_bytes_preserving_decimals(
        concat!(
            "{\"service\":\"api\",\"batch_id\":\"9007199254740993\",\"amount\":\"12345678901234567890.123456\",\"p99_ms\":20}\n",
            "{\"service\":\"worker\",\"batch_id\":\"99999999999999999999\",\"amount\":\"9223372036854775809.000000\",\"p99_ms\":30}\n"
        )
        .as_bytes(),
        &dec_cols,
        100,
        5_000,
    )
    .await
    .unwrap();

    let v1_path = tmp.path().join("dec_v1.parquet");
    let v2_path = tmp.path().join("dec_v2.parquet");
    std::fs::write(&v1_path, &v1_pq.parquet_bytes).unwrap();
    std::fs::write(&v2_path, &v2_pq.parquet_bytes).unwrap();

    let put_v1 = put_dataset(
        &store,
        &rt,
        actor.clone(),
        &PutDatasetItem {
            target: Some("data://shared/demo-lab/batch_metrics".into()),
            path: Some(v1_path.to_string_lossy().to_string()),
            pk: vec!["service".into()],
            ..Default::default()
        },
        None,
        Some(scope),
    )
    .await
    .unwrap();
    assert_eq!(put_v1.item["pk_columns"], json!(["service"]));

    let _put_v2 = put_dataset(
        &store,
        &rt,
        actor.clone(),
        &PutDatasetItem {
            target: Some("data://shared/demo-lab/batch_metrics".into()),
            path: Some(v2_path.to_string_lossy().to_string()),
            pk: vec!["service".into()],
            ..Default::default()
        },
        None,
        Some(scope),
    )
    .await
    .unwrap();

    // Update ONLY p99_ms via --pk service; untouched DECIMAL(20,0) & DECIMAL(30,6) must remain exact!
    let _put_v3 = put_dataset(
        &store,
        &rt,
        actor.clone(),
        &PutDatasetItem {
            target: Some("data://shared/demo-lab/batch_metrics".into()),
            content: Some("{\"service\":\"api\",\"p99_ms\":22}\n".into()),
            format: Some("jsonl".into()),
            pk: vec!["service".into()],
            ..Default::default()
        },
        None,
        Some(scope),
    )
    .await
    .unwrap();

    let ast_v3 = store
        .get_asset_by_uri("data://shared/demo-lab/batch_metrics")
        .unwrap()
        .unwrap();
    let v3_bytes = std::fs::read(store.managed_blob_path(&ast_v3.local_blob_sha256)).unwrap();
    let v3_decs = kernel_data::extract_parquet_decimal_types(&v3_bytes).unwrap();
    assert_eq!(v3_decs, dec_cols, "DECIMAL(20,0) & DECIMAL(30,6) schema must survive --pk merge");
    let (_, v3_rows) = kernel_data::decode_parquet_rows(&v3_bytes, 100).unwrap();
    let api_row = v3_rows.iter().find(|r| r["service"] == "api").unwrap();
    assert_eq!(api_row["batch_id"], json!("9007199254740993"));
    assert_eq!(api_row["amount"], json!("12345678901234567890.123456"));
    assert_eq!(api_row["p99_ms"], json!(22));
    let worker_row = v3_rows.iter().find(|r| r["service"] == "worker").unwrap();
    assert_eq!(worker_row["batch_id"], json!("99999999999999999999"));

    // 2. P2-1: Full replace without --pk clears stale pk_columns on duplicate, null, dropped col, and SQL replace
    let valid_replace = put_dataset(
        &store,
        &rt,
        actor.clone(),
        &PutDatasetItem {
            target: Some("data://shared/demo-lab/batch_metrics".into()),
            content: Some("service,p99_ms\napi,25\nworker,35\n".into()),
            format: Some("csv".into()),
            ..Default::default()
        },
        None,
        Some(scope),
    )
    .await
    .unwrap();
    assert_eq!(valid_replace.item["pk_columns"], json!(["service"]));

    // Duplicate PK in raw replace clears pk_columns
    let dup_replace = put_dataset(
        &store,
        &rt,
        actor.clone(),
        &PutDatasetItem {
            target: Some("data://shared/demo-lab/batch_metrics".into()),
            content: Some("service,p99_ms\napi,25\napi,30\n".into()),
            format: Some("csv".into()),
            ..Default::default()
        },
        None,
        Some(scope),
    )
    .await
    .unwrap();
    assert_eq!(dup_replace.item["pk_columns"], json!([]));

    // Re-seed PK, then null PK cell clears pk_columns
    let _reseed_1 = put_dataset(
        &store,
        &rt,
        actor.clone(),
        &PutDatasetItem {
            target: Some("data://shared/demo-lab/pk_drop".into()),
            content: Some("{\"service\":\"api\",\"p99_ms\":10}\n".into()),
            format: Some("jsonl".into()),
            pk: vec!["service".into()],
            ..Default::default()
        },
        None,
        Some(scope),
    )
    .await
    .unwrap();
    let null_replace = put_dataset(
        &store,
        &rt,
        actor.clone(),
        &PutDatasetItem {
            target: Some("data://shared/demo-lab/pk_drop".into()),
            content: Some("{\"service\":null,\"p99_ms\":10}\n".into()),
            format: Some("jsonl".into()),
            ..Default::default()
        },
        None,
        Some(scope),
    )
    .await
    .unwrap();
    assert_eq!(null_replace.item["pk_columns"], json!([]));

    // Re-seed PK, then raw replace dropping PK column clears pk_columns
    let _reseed_2 = put_dataset(
        &store,
        &rt,
        actor.clone(),
        &PutDatasetItem {
            target: Some("data://shared/demo-lab/pk_drop".into()),
            content: Some("{\"service\":\"api\",\"p99_ms\":10}\n".into()),
            format: Some("jsonl".into()),
            pk: vec!["service".into()],
            ..Default::default()
        },
        None,
        Some(scope),
    )
    .await
    .unwrap();
    let col_drop = put_dataset(
        &store,
        &rt,
        actor.clone(),
        &PutDatasetItem {
            target: Some("data://shared/demo-lab/pk_drop".into()),
            content: Some("{\"region\":\"us\",\"p99_ms\":10}\n".into()),
            format: Some("jsonl".into()),
            ..Default::default()
        },
        None,
        Some(scope),
    )
    .await
    .unwrap();
    assert_eq!(col_drop.item["pk_columns"], json!([]));

    // Re-seed PK, then SQL replace dropping PK column clears pk_columns
    let _reseed_3 = put_dataset(
        &store,
        &rt,
        actor.clone(),
        &PutDatasetItem {
            target: Some("data://shared/demo-lab/pk_sql".into()),
            content: Some("{\"service\":\"api\",\"p99_ms\":10}\n".into()),
            format: Some("jsonl".into()),
            pk: vec!["service".into()],
            ..Default::default()
        },
        None,
        Some(scope),
    )
    .await
    .unwrap();
    let sql_src_pq = kernel_data::ingest_tabular_bytes_to_parquet(
        b"region,p99_ms\nus,10\neu,20\n",
        Some("csv"),
        100,
        5_000,
    )
    .await
    .unwrap();
    let sql_src_path = tmp.path().join("sql_src.parquet");
    std::fs::write(&sql_src_path, &sql_src_pq.parquet_bytes).unwrap();
    rt.sql_sources.lock().unwrap().push(AnalyticalTableSource {
        table_name: "src_regions".into(),
        asset_id: None,
        asset_uri: None,
        title: "src".into(),
        format: AnalyticalFormat::Parquet,
        location: sql_src_path.to_string_lossy().to_string(),
        source_kind: "local_fs".into(),
        publication_id: None,
        content_hash: None,
        narrowed_subpath: false,
    });
    let sql_replace = put_dataset(
        &store,
        &rt,
        actor.clone(),
        &PutDatasetItem {
            target: Some("data://shared/demo-lab/pk_sql".into()),
            sql: Some("SELECT region, p99_ms FROM src_regions".into()),
            ..Default::default()
        },
        None,
        Some(scope),
    )
    .await
    .unwrap();
    assert_eq!(sql_replace.item["pk_columns"], json!([]));

    // 3. P2-1: Conflict-branch promote clears stale pk_columns when promoted branch drops PK column
    let tmp_peer = TempDir::new().unwrap();
    let store_peer = Store::open(tmp_peer.path()).unwrap();
    let uri_conf = "data://shared/demo-lab/pk_conflict";
    let pq_head = kernel_data::ingest_tabular_bytes_to_parquet(
        b"service,p99_ms\napi,11\n",
        Some("csv"),
        100,
        5_000,
    )
    .await
    .unwrap();
    let pq_branch = kernel_data::ingest_tabular_bytes_to_parquet(
        b"region,p99_ms\nus,12\neu,14\n",
        Some("csv"),
        100,
        5_000,
    )
    .await
    .unwrap();
    let op_head = build_dataset_upsert_op(
        None,
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: format!("ast_{}", new_ulid()),
            uri: uri_conf.into(),
            title: "pk_conflict".into(),
            description: String::new(),
            publication_id: PublicationId::new("pub_head_pk").unwrap(),
            parent_publication_id: None,
            resolved_acks: vec![],
            version: VersionLabel::new("v1").unwrap(),
            kind: DatasetKind::StructuredParquet,
            mime_type: "application/vnd.apache.parquet".into(),
            local_blob_sha256: store.write_managed_blob(&pq_head.parquet_bytes).unwrap(),
            blake3: BlobHash::new(&pq_head.blake3_hash).unwrap(),
            byte_size: pq_head.parquet_bytes.len() as i64,
            remote_prefix: String::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            encrypted: false,
            schema: pq_head.schema_json,
            descriptor: kernel_core::models::AssetDescriptor::default(),
            tags: vec![],
            derived_from: vec![],
            row_count: 1,
            columns: vec!["service".into(), "p99_ms".into()],
            note: "head with pk".into(),
            sql_table: Some("pk_conflict".into()),
            workstream_meta: None,
            pk_columns: Some(vec!["service".into()]),
            role: None,
            content_changed: true,
            crystallized: None,
        })),
        "2026-02-12T10:00:00Z",
    )
    .unwrap();
    let op_branch = build_dataset_upsert_op(
        None,
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: format!("ast_{}", new_ulid()),
            uri: uri_conf.into(),
            title: "pk_conflict".into(),
            description: String::new(),
            publication_id: PublicationId::new("pub_branch_nopk").unwrap(),
            parent_publication_id: None,
            resolved_acks: vec![],
            version: VersionLabel::new("v1").unwrap(),
            kind: DatasetKind::StructuredParquet,
            mime_type: "application/vnd.apache.parquet".into(),
            local_blob_sha256: store_peer.write_managed_blob(&pq_branch.parquet_bytes).unwrap(),
            blake3: BlobHash::new(&pq_branch.blake3_hash).unwrap(),
            byte_size: pq_branch.parquet_bytes.len() as i64,
            remote_prefix: String::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            encrypted: false,
            schema: pq_branch.schema_json,
            descriptor: kernel_core::models::AssetDescriptor::default(),
            tags: vec![],
            derived_from: vec![],
            row_count: 2,
            columns: vec!["region".into(), "p99_ms".into()],
            note: "branch without service col".into(),
            sql_table: Some("pk_conflict".into()),
            workstream_meta: None,
            pk_columns: Some(vec![]),
            role: None,
            content_changed: true,
            crystallized: None,
        })),
        "2026-02-12T09:59:00Z",
    )
    .unwrap();
    store_peer
        .commit_ops(actor.clone(), Some(scope), vec![op_branch])
        .unwrap();
    let peer_seg = store_peer.seal_wal().unwrap().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    store
        .commit_ops(actor.clone(), Some(scope), vec![op_head])
        .unwrap();
    store.ingest_remote_segments(&[peer_seg]).unwrap();
    let conf_ast = store.get_asset_by_uri(uri_conf).unwrap().unwrap();
    assert_eq!(conf_ast.provenance["pk_columns"], json!(["service"]));
    rt.read_blobs.lock().unwrap().insert(
        format!("{}@pub_branch_nopk", uri_conf),
        pq_branch.parquet_bytes.clone(),
    );
    let _resolved = resolve_dataset(
        &store,
        &rt,
        actor,
        ResolveDatasetInput {
            target: Some(uri_conf.into()),
            bound_slug: None,
            precondition: WritePrecondition::MatchRevision(conf_ast.revision.clone()),
            keep: Some("pub_branch_nopk".into()),
            note: Some("promote branch dropping service".into()),
            resolve_conflicts: vec!["pub_branch_nopk".into()],
        },
    )
    .await
    .unwrap();
    let after_prom = store.get_asset_by_uri(uri_conf).unwrap().unwrap();
    assert_eq!(
        after_prom.provenance["pk_columns"],
        json!([]),
        "promoting a conflict branch without the old PK column must clear stale pk_columns"
    );
}

#[tokio::test]
async fn p2_01_verify_publication_returns_not_found_for_missing_explicit_asset_id() {
    let (tmp, store) = open_test_store();
    let rt = MockRuntime::new(&store, tmp.path().to_path_buf());
    let pq = kernel_data::ingest_tabular_bytes_to_parquet(
        b"service,p99_ms\nalpha,10\n",
        Some("csv"),
        100,
        5_000,
    )
    .await
    .unwrap();
    let blob_path = tmp.path().join("adhoc.parquet");
    std::fs::write(&blob_path, &pq.parquet_bytes).unwrap();
    rt.sql_sources.lock().unwrap().push(AnalyticalTableSource {
        table_name: "service_metrics".into(),
        asset_id: None,
        asset_uri: None,
        title: "service_metrics".into(),
        format: AnalyticalFormat::Parquet,
        location: blob_path.to_string_lossy().to_string(),
        source_kind: "local_fs".into(),
        publication_id: None,
        content_hash: None,
        narrowed_subpath: false,
    });

    let err = verify_publication(
        &store,
        &rt,
        test_actor("tester"),
        "project:example.com/demo-lab",
        &VerifyPublicationInput {
            target_table: Some("service_metrics".into()),
            sql: None,
            asset_id: Some("ast_does_not_exist".into()),
            recipe_uri: None,
            assets: vec![],
            assertions: json!([{ "type": "min_rows", "value": 1 }]),
            max_cloud_files: None,
            precondition: WritePrecondition::Implicit,
        },
    )
    .await
    .err()
    .expect("missing explicit asset_id must fail");
    match err {
        DatasetError::NotFound(msg) => {
            assert!(
                msg.contains("ast_does_not_exist"),
                "expected missing asset_id in 404 message, got: {msg}"
            );
        }
        other => panic!("expected DatasetError::NotFound for missing explicit asset_id, got: {other:?}"),
    }
}

#[tokio::test]
async fn p1_04_put_dataset_rejects_commit_when_view_gate_read_set_sibling_mutates_concurrently() {
    let (tmp, store) = open_test_store();
    let ws_slug = "demo-lab";
    let _ws_id = seed_workstream(&store, ws_slug);
    let mut rt = MockRuntime::new(&store, tmp.path().to_path_buf());

    // 1. Seed sibling dataset B cleanly via put_dataset.
    let sib_item = PutDatasetItem {
        target: Some("@ws/sibling_b".into()),
        title: Some("Sibling B".into()),
        content: Some("service,p99_ms\nalpha,10\n".into()),
        format: Some("csv".into()),
        pk: vec!["service".into()],
        note: Some("v1".into()),
        ..Default::default()
    };
    let _sib_out = put_dataset(&store, &rt, test_actor("seed"), &sib_item, Some(ws_slug), None)
        .await
        .unwrap();
    let sib_asset = store
        .get_asset_by_uri("data://ws/demo-lab/sibling_b")
        .unwrap()
        .unwrap();

    // 2. Configure MockRuntime so view gate records sibling B's pre-mutation revision AND simulates
    //    a concurrent writer mutating sibling B right before dataset A commits -> MUST return 409!
    rt.view_gate_rev_checks.lock().unwrap().push(RevisionCheck {
        target: RevisionTarget::Asset(sib_asset.id.clone()),
        expected_revision: sib_asset.revision.clone(),
    });
    rt.on_view_gate_mutate_sibling_uri = Some(sib_asset.uri.clone());

    let item_a = PutDatasetItem {
        target: Some("@ws/dataset_a".into()),
        title: Some("Dataset A".into()),
        content: Some("service,p99_ms\nalpha,15\n".into()),
        format: Some("csv".into()),
        pk: vec!["service".into()],
        note: Some("v1".into()),
        ..Default::default()
    };
    let err = put_dataset(&store, &rt, test_actor("writer_a"), &item_a, Some(ws_slug), None)
        .await
        .err()
        .expect("stale sibling revision must fail commit");
    assert!(
        matches!(err, DatasetError::Conflict(_)),
        "stale view-gate sibling revision must abort commit with DatasetError::Conflict, got: {err:?}"
    );
    assert!(
        store.get_asset_by_uri("data://ws/demo-lab/dataset_a").unwrap().is_none(),
        "aborted dataset A must NOT be committed when sibling B mutated during gate window"
    );
}
