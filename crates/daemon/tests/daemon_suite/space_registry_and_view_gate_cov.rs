use axum::http::StatusCode;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::state::AppState;
use kernel_daemon::view_handlers::{pre_commit_data_put_batch_gate, InMemoryDatasetCandidate};
use kernel_store::{RevisionConflictError, RevisionTarget, Store};
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;

#[test]
fn p2_09_space_registry_retains_last_good_routing_config_on_toml_corruption() {
    let tmp = tempdir().unwrap();
    let home = tmp.path().join("home");
    let alpha_repo = tmp.path().join("alpha-repo");
    let beta_repo = tmp.path().join("beta-repo");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&alpha_repo).unwrap();
    fs::create_dir_all(&beta_repo).unwrap();

    fs::write(
        home.join("config.toml"),
        format!(
            "[spaces.team-alpha]\nlabel = \"Team Alpha\"\npaths = [\"{}\"]\n",
            alpha_repo.to_string_lossy().replace('\\', "\\\\")
        ),
    )
    .unwrap();
    let store = Arc::new(Store::open(&home).unwrap());
    let app = AppState::new(store, 23653).unwrap();

    // 1. Initial space routing works
    let resolved_alpha = app
        .registry
        .resolve(None, Some(&alpha_repo.to_string_lossy()))
        .unwrap();
    assert_eq!(resolved_alpha.space, "team-alpha");

    // 2. Hot-add a second space and observe it cleanly
    fs::write(
        home.join("config.toml"),
        format!(
            "[spaces.team-alpha]\nlabel = \"Team Alpha\"\npaths = [\"{}\"]\n\
             [spaces.demo-lab]\nlabel = \"Demo Lab\"\npaths = [\"{}\"]\n",
            alpha_repo.to_string_lossy().replace('\\', "\\\\"),
            beta_repo.to_string_lossy().replace('\\', "\\\\")
        ),
    )
    .unwrap();
    let resolved_beta = app
        .registry
        .resolve(None, Some(&beta_repo.to_string_lossy()))
        .unwrap();
    assert_eq!(resolved_beta.space, "demo-lab");

    // 3. Corrupt config.toml -> CWD routing MUST retain last valid routing config (never silently drop into default!)
    fs::write(home.join("config.toml"), "[spaces.demo-lab\nbroken = [").unwrap();
    let still_beta = app
        .registry
        .resolve(None, Some(&beta_repo.to_string_lossy()))
        .unwrap();
    assert_eq!(still_beta.space, "demo-lab");
    let still_alpha = app
        .registry
        .resolve(None, Some(&alpha_repo.to_string_lossy()))
        .unwrap();
    assert_eq!(still_alpha.space, "team-alpha");
    let listed = app.registry.list_spaces();
    assert!(listed.iter().any(|s| s.id == "demo-lab"));
}

#[tokio::test]
async fn p2_10_pre_commit_gate_blocks_corrupt_dependent_view_spec_without_blocking_unrelated_writes() {
    let tmp = tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let app = AppState::new(store.clone(), 23653).unwrap();

    // Seed a stored active view with corrupt YAML whose input_assets references `data://demo-lab/service_metrics`
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::RecipeUpsert {
                id: "rcp_corrupt_view".into(),
                uri: "view://nav/broken-metrics".into(),
                title: "Broken Metrics View".into(),
                description: "Corrupted spec".into(),
                tier: "view_v1".into(),
                version: 1,
                body: "schema_version: 1\nqueries: [invalid_list_instead_of_map".into(),
                input_assets: vec!["data://shared/demo-lab/service_metrics".into()],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-12T12:00:00Z".into(),
            }],
        )
        .unwrap();

    let empty_schema = json!({"columns": []});
    // 1. Updating the referenced dataset MUST be blocked (422) rather than silently passing green!
    let cand_dep = InMemoryDatasetCandidate {
        base_uri: "data://shared/demo-lab/service_metrics",
        existing_asset: None,
        plain_bytes: b"",
        next_version: "v1",
        blake3: "abc",
        schema_json: &empty_schema,
    };
    let err_resp = pre_commit_data_put_batch_gate(&app, &[cand_dep])
        .await
        .err()
        .expect("corrupt dependent view spec must block pre-commit gate");
    assert_eq!(err_resp.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // 2. Updating a completely unrelated dataset is NOT blocked by an unrelated corrupt view
    let cand_other = InMemoryDatasetCandidate {
        base_uri: "data://shared/demo-lab/unrelated_table",
        existing_asset: None,
        plain_bytes: b"",
        next_version: "v1",
        blake3: "def",
        schema_json: &empty_schema,
    };
    let ok_out = pre_commit_data_put_batch_gate(&app, &[cand_other])
        .await
        .expect("unrelated dataset must not be blocked by unrelated corrupt view");
    assert!(ok_out.linked_views.is_empty());
}

#[tokio::test]
async fn p2_04_pre_commit_gate_prefilters_unrelated_views_without_sibling_io_and_caches_shared_siblings() {
    let tmp = tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let app = AppState::new(store.clone(), 23653).unwrap();

    // Seed an active view referencing ONLY unrelated dataset `unrelated_y` + `unrelated_z`.
    let mk_view_spec = |title: &str, inputs: serde_json::Value, q_sql: &str| {
        serde_json::to_string(&json!({
            "schema_v": 1,
            "title": title,
            "mount": "nav",
            "inputs": inputs,
            "queries": { "main": { "sql": q_sql, "assertions": [] } },
            "blocks": [{ "id": "b1", "type": "assertion_banner", "query": "main" }]
        }))
        .unwrap()
    };
    let unrelated_spec = mk_view_spec(
        "Unrelated YZ",
        json!({ "y": "data://shared/demo-lab/unrelated_y", "z": "data://shared/demo-lab/unrelated_z" }),
        "SELECT COUNT(*) AS n FROM y",
    );
    // Seed TWO active views that BOTH depend on `target_x` AND share the SAME missing sibling `shared_sib`
    // (to verify per-gate sibling resolution cache hits on the second view!).
    let dep_spec_1 = mk_view_spec(
        "Dep 1",
        json!({ "x": "data://shared/demo-lab/target_x", "sib": "data://shared/demo-lab/shared_sib" }),
        "SELECT COUNT(*) AS n FROM x",
    );
    let dep_spec_2 = mk_view_spec(
        "Dep 2",
        json!({ "x": "data://shared/demo-lab/target_x", "sib": "data://shared/demo-lab/shared_sib" }),
        "SELECT COUNT(*) AS n FROM x",
    );
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![
                OpPayload::RecipeUpsert {
                    id: "rcp_unrel_v".into(),
                    uri: "view://nav/unrelated-yz".into(),
                    title: "Unrelated YZ".into(),
                    description: String::new(),
                    tier: "view_v1".into(),
                    version: 1,
                    body: unrelated_spec.into(),
                    input_assets: vec![
                        "data://shared/demo-lab/unrelated_y".into(),
                        "data://shared/demo-lab/unrelated_z".into(),
                    ],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-02-12T12:00:00Z".into(),
                },
                OpPayload::RecipeUpsert {
                    id: "rcp_dep_1".into(),
                    uri: "view://nav/dep-1".into(),
                    title: "Dep 1".into(),
                    description: String::new(),
                    tier: "view_v1".into(),
                    version: 1,
                    body: dep_spec_1.into(),
                    input_assets: vec![
                        "data://shared/demo-lab/target_x".into(),
                        "data://shared/demo-lab/shared_sib".into(),
                    ],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-02-12T12:00:01Z".into(),
                },
                OpPayload::RecipeUpsert {
                    id: "rcp_dep_2".into(),
                    uri: "view://nav/dep-2".into(),
                    title: "Dep 2".into(),
                    description: String::new(),
                    tier: "view_v1".into(),
                    version: 1,
                    body: dep_spec_2.into(),
                    input_assets: vec![
                        "data://shared/demo-lab/target_x".into(),
                        "data://shared/demo-lab/shared_sib".into(),
                    ],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-02-12T12:00:02Z".into(),
                },
            ],
        )
        .unwrap();

    let empty_schema = json!({"fields": []});
    // 1. Updating completely unrelated dataset `other_only` MUST skip ALL 3 views purely via URI
    //    intersection without issuing ANY sibling lookups or RevisionTarget::Asset checks!
    let cand_other = InMemoryDatasetCandidate {
        base_uri: "data://shared/demo-lab/other_only",
        existing_asset: None,
        plain_bytes: b"",
        next_version: "v1",
        blake3: "aaa",
        schema_json: &empty_schema,
    };
    let out_other = pre_commit_data_put_batch_gate(&app, &[cand_other])
        .await
        .unwrap();
    assert!(out_other.linked_views.is_empty());
    assert_eq!(
        out_other.read_set_rev_checks.len(),
        1,
        "P2-04: unrelated views must be pre-filtered before sibling resolution (only ActiveViewsSet check expected)"
    );

    // 2. Updating `target_x` skips `unrelated-yz` (no check for unrelated_y/z) and evaluates BOTH
    //    `dep-1` and `dep-2` (reusing cached sibling resolution for `shared_sib`).
    let cand_x = InMemoryDatasetCandidate {
        base_uri: "data://shared/demo-lab/target_x",
        existing_asset: None,
        plain_bytes: b"",
        next_version: "v1",
        blake3: "bbb",
        schema_json: &empty_schema,
    };
    let out_x = pre_commit_data_put_batch_gate(&app, &[cand_x]).await.unwrap();
    assert_eq!(out_x.linked_views.len(), 2);
    assert!(out_x
        .read_set_rev_checks
        .iter()
        .all(|c| !matches!(&c.target, kernel_store::RevisionTarget::Asset(u) if u.contains("unrelated_"))));
}

#[tokio::test]
async fn p1_04_pre_commit_view_gate_emits_active_views_and_sibling_read_set_cas_checks() {
    let tmp = tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let app = AppState::new(store.clone(), 23653).unwrap();

    // 1. Seed sibling dataset B (`data://shared/demo-lab/sib_b`) locally with real Parquet bytes.
    let pq_a = kernel_data::ingest_tabular_bytes_to_parquet(
        b"service,p99_ms\nalpha,10\n",
        Some("csv"),
        100,
        5_000,
    )
    .await
    .unwrap();
    let pq_b = kernel_data::ingest_tabular_bytes_to_parquet(
        b"service,budget_ms\nalpha,20\n",
        Some("csv"),
        100,
        5_000,
    )
    .await
    .unwrap();
    let blob_b = store.write_managed_blob(&pq_b.parquet_bytes).unwrap();
    let sib_op = kernel_store::dataset::build_dataset_upsert_op(
        None,
        kernel_store::dataset::DatasetCommand::Publish(Box::new(
            kernel_store::dataset::NewDatasetPublication {
                id: "ast_sib_b".into(),
                uri: "data://shared/demo-lab/sib_b".into(),
                title: "Sibling B".into(),
                description: String::new(),
                publication_id: kernel_store::dataset::PublicationId::new("pub_b1").unwrap(),
                parent_publication_id: None,
                resolved_acks: vec![],
                version: kernel_store::dataset::VersionLabel::new("v1").unwrap(),
                kind: kernel_store::dataset::DatasetKind::StructuredParquet,
                mime_type: "application/vnd.apache.parquet".into(),
                local_blob_sha256: blob_b,
                blake3: kernel_store::dataset::BlobHash::new(&pq_b.blake3_hash).unwrap(),
                byte_size: pq_b.parquet_bytes.len() as i64,
                remote_prefix: String::new(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                encrypted: false,
                schema: pq_b.schema_json.clone(),
                descriptor: kernel_core::models::AssetDescriptor::default(),
                tags: vec![],
                derived_from: vec![],
                row_count: 1,
                columns: vec!["service".into(), "budget_ms".into()],
                note: "v1".into(),
                sql_table: Some("sib_b".into()),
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
        .commit_ops(ActorRef::default(), Some("project:demo-lab"), vec![sib_op])
        .unwrap();
    let sib_b = store.get_asset("ast_sib_b").unwrap().unwrap();

    // 2. Seed active view joining candidate A (`data://shared/demo-lab/cand_a`) with sibling B.
    let view_spec = json!({
        "schema_v": 1,
        "mount": "nav",
        "title": "Cross-Table Latency Guard",
        "inputs": {
            "a": "data://shared/demo-lab/cand_a",
            "b": "data://shared/demo-lab/sib_b"
        },
        "queries": {
            "joined": {
                "sql": "SELECT a.service, a.p99_ms, b.budget_ms FROM a JOIN b ON a.service = b.service WHERE a.p99_ms <= b.budget_ms",
                "assertions": [
                    { "id": "matched_ok", "label": "Within budget", "severity": "error", "rule": { "type": "min_rows", "value": 1 } }
                ]
            }
        },
        "blocks": [{ "id": "b1", "type": "assertion_banner", "query": "joined" }]
    });
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::RecipeUpsert {
                id: "rcp_cross_guard".into(),
                uri: "view://nav/cross-latency-guard".into(),
                title: "Cross-Table Latency Guard".into(),
                description: String::new(),
                tier: "view_v1".into(),
                version: 1,
                body: view_spec.to_string(),
                input_assets: vec![
                    "data://shared/demo-lab/cand_a".into(),
                    "data://shared/demo-lab/sib_b".into(),
                ],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-12T10:01:00Z".into(),
            }],
        )
        .unwrap();

    // 3. Run pre-commit view gate for candidate A -> passes AND captures BOTH ActiveViewsSet + sibling B CAS!
    let cand_a = InMemoryDatasetCandidate {
        base_uri: "data://shared/demo-lab/cand_a",
        existing_asset: None,
        plain_bytes: &pq_a.parquet_bytes,
        next_version: "v1",
        blake3: &pq_a.blake3_hash,
        schema_json: &pq_a.schema_json,
    };
    let cand_slice = [cand_a];
    let gate_out = pre_commit_data_put_batch_gate(&app, &cand_slice)
        .await
        .expect("valid cross-table candidate must pass pre-commit gate");
    assert!(
        gate_out
            .read_set_rev_checks
            .iter()
            .any(|c| c.target == RevisionTarget::ActiveViewsSet),
        "gate outcome must emit RevisionTarget::ActiveViewsSet"
    );
    assert!(
        gate_out.read_set_rev_checks.iter().any(|c| {
            c.target == RevisionTarget::Asset(sib_b.id.clone())
                && c.expected_revision == sib_b.revision
        }),
        "gate outcome must emit RevisionTarget::Asset for evaluated sibling B"
    );

    // 4. Concurrently mutate sibling B -> committing with gate read-set CAS MUST fail with RevisionConflictError!
    let sib_patch = kernel_store::dataset::build_dataset_upsert_op(
        Some(&sib_b),
        kernel_store::dataset::DatasetCommand::Describe(
            kernel_store::dataset::DatasetDescribePatch {
                title: Some("Sibling B Updated".into()),
                description: None,
                descriptor: None,
                tags: None,
                derived_from: None,
            },
        ),
        "2026-02-12T10:02:00Z",
    )
    .unwrap();
    store
        .commit_ops(ActorRef::default(), Some("project:demo-lab"), vec![sib_patch.clone()])
        .unwrap();

    let dummy_op = sib_patch;
    let conflict_sib = store
        .commit_ops_checked_many(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![dummy_op.clone()],
            &gate_out.read_set_rev_checks,
        )
        .unwrap_err();
    assert!(
        conflict_sib.downcast_ref::<RevisionConflictError>().is_some(),
        "stale sibling B check must reject with RevisionConflictError, got: {conflict_sib}"
    );

    // 5. Re-run gate, then concurrently add a new active view -> ActiveViewsSet CAS MUST reject!
    let gate_out2 = pre_commit_data_put_batch_gate(&app, &cand_slice)
        .await
        .expect("gate re-run must pass");
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::RecipeUpsert {
                id: "rcp_second_view".into(),
                uri: "view://nav/second-guard".into(),
                title: "Second Guard".into(),
                description: String::new(),
                tier: "view_v1".into(),
                version: 1,
                body: view_spec.to_string(),
                input_assets: vec!["data://shared/demo-lab/cand_a".into()],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-12T10:03:00Z".into(),
            }],
        )
        .unwrap();
    let conflict_views = store
        .commit_ops_checked_many(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![dummy_op],
            &gate_out2.read_set_rev_checks,
        )
        .unwrap_err();
    assert!(
        conflict_views.downcast_ref::<RevisionConflictError>().is_some(),
        "concurrent new view must fail ActiveViewsSet CAS with RevisionConflictError, got: {conflict_views}"
    );
}

#[tokio::test]
async fn p2_02_view_put_snapshot_revision_and_fingerprint_match_immediate_rerun() {
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use tower::ServiceExt;

    let tmp = tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let app = AppState::new(store.clone(), 23653).unwrap();
    let router = kernel_daemon::router::build_router(app.clone(), false);

    // Seed structured Parquet dataset
    let pq = kernel_data::ingest_tabular_bytes_to_parquet(
        b"service,p99_ms\napi,22\nworker,18\n",
        Some("csv"),
        100,
        5_000,
    )
    .await
    .unwrap();
    let blob_sha = store.write_managed_blob(&pq.parquet_bytes).unwrap();
    let ds_op = kernel_store::dataset::build_dataset_upsert_op(
        None,
        kernel_store::dataset::DatasetCommand::Publish(Box::new(
            kernel_store::dataset::NewDatasetPublication {
                id: "ast_fp_metrics".into(),
                uri: "data://shared/demo-lab/fp_metrics".into(),
                title: "FP Metrics".into(),
                description: String::new(),
                publication_id: kernel_store::dataset::PublicationId::new("pub_fp1").unwrap(),
                parent_publication_id: None,
                resolved_acks: vec![],
                version: kernel_store::dataset::VersionLabel::new("v1").unwrap(),
                kind: kernel_store::dataset::DatasetKind::StructuredParquet,
                mime_type: "application/vnd.apache.parquet".into(),
                local_blob_sha256: blob_sha,
                blake3: kernel_store::dataset::BlobHash::new(&pq.blake3_hash).unwrap(),
                byte_size: pq.parquet_bytes.len() as i64,
                remote_prefix: String::new(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                encrypted: false,
                schema: pq.schema_json.clone(),
                descriptor: kernel_core::models::AssetDescriptor::default(),
                tags: vec![],
                derived_from: vec![],
                row_count: 2,
                columns: vec!["service".into(), "p99_ms".into()],
                note: "v1".into(),
                sql_table: Some("fp_metrics".into()),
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
        .commit_ops(ActorRef::default(), Some("personal"), vec![ds_op])
        .unwrap();

    let spec = json!({
        "schema_v": 1,
        "mount": "nav",
        "title": "FP Parity View",
        "inputs": { "m": "data://shared/demo-lab/fp_metrics" },
        "queries": {
            "summary": {
                "sql": "SELECT service, p99_ms FROM m ORDER BY service",
                "assertions": [
                    { "id": "non_empty", "label": "Has rows", "severity": "error", "rule": { "type": "min_rows", "value": 1 } }
                ]
            }
        },
        "blocks": [
            { "id": "b1", "type": "assertion_banner", "query": "summary" }
        ]
    });

    let put_req = Request::builder()
        .method("POST")
        .uri("/api/v1/views/manage")
        .header("content-type", "application/json")
        .header("x-chaosfold-token", &app.auth_token)
        .body(Body::from(
            json!({
                "action": "put",
                "target": "view://shared/demo-lab/fp-parity",
                "content": spec.to_string(),
            })
            .to_string(),
        ))
        .unwrap();
    let put_resp = router.clone().oneshot(put_req).await.unwrap();
    assert_eq!(put_resp.status(), StatusCode::OK);
    let put_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(put_resp.into_body(), 1024 * 1024).await.unwrap()).unwrap();

    let run_req = Request::builder()
        .method("GET")
        .uri("/api/v1/views/run?target=view://shared/demo-lab/fp-parity")
        .header("x-chaosfold-token", &app.auth_token)
        .body(Body::empty())
        .unwrap();
    let run_resp = router.oneshot(run_req).await.unwrap();
    assert_eq!(run_resp.status(), StatusCode::OK);
    let run_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(run_resp.into_body(), 1024 * 1024).await.unwrap()).unwrap();

    assert_eq!(
        put_json["snapshot"]["revision"],
        put_json["view"]["revision"],
        "view put snapshot revision must equal persisted view revision"
    );
    assert_eq!(
        put_json["snapshot"]["revision"],
        run_json["revision"],
        "view put snapshot revision must match immediate re-run"
    );
    assert_eq!(
        put_json["snapshot"]["fingerprint"],
        run_json["fingerprint"],
        "P2-02: view put snapshot fingerprint must match immediate re-run"
    );
    let persisted = store
        .get_recipe_by_id_or_uri("view://shared/demo-lab/fp-parity")
        .unwrap()
        .unwrap();
    assert_eq!(
        persisted.last_run_status,
        format!("passed#{}", run_json["fingerprint"].as_str().unwrap())
    );
}

#[tokio::test]
async fn p2_04_pre_commit_view_gate_scopes_assertion_baseline_by_query_name() {
    let tmp = tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let app = AppState::new(store.clone(), 23653).unwrap();

    // Baseline dataset: 1 row with p99_ms = 20 (passes q_ok's `minimum` min_rows=1,
    // ALREADY FAILS q_pre_failing's `minimum` min_rows=5!).
    let pq_v1 = kernel_data::ingest_tabular_bytes_to_parquet(
        b"service,p99_ms\napi,20\n",
        Some("csv"),
        100,
        5_000,
    )
    .await
    .unwrap();
    let blob_v1 = store.write_managed_blob(&pq_v1.parquet_bytes).unwrap();
    let ds_op = kernel_store::dataset::build_dataset_upsert_op(
        None,
        kernel_store::dataset::DatasetCommand::Publish(Box::new(
            kernel_store::dataset::NewDatasetPublication {
                id: "ast_scoped_assert".into(),
                uri: "data://shared/demo-lab/scoped_assert".into(),
                title: "Scoped Assert".into(),
                description: String::new(),
                publication_id: kernel_store::dataset::PublicationId::new("pub_sa1").unwrap(),
                parent_publication_id: None,
                resolved_acks: vec![],
                version: kernel_store::dataset::VersionLabel::new("v1").unwrap(),
                kind: kernel_store::dataset::DatasetKind::StructuredParquet,
                mime_type: "application/vnd.apache.parquet".into(),
                local_blob_sha256: blob_v1,
                blake3: kernel_store::dataset::BlobHash::new(&pq_v1.blake3_hash).unwrap(),
                byte_size: pq_v1.parquet_bytes.len() as i64,
                remote_prefix: String::new(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                encrypted: false,
                schema: pq_v1.schema_json.clone(),
                descriptor: kernel_core::models::AssetDescriptor::default(),
                tags: vec![],
                derived_from: vec![],
                row_count: 1,
                columns: vec!["service".into(), "p99_ms".into()],
                note: "v1".into(),
                sql_table: Some("scoped_assert".into()),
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
        .commit_ops(ActorRef::default(), Some("project:demo-lab"), vec![ds_op])
        .unwrap();
    let existing = store.get_asset("ast_scoped_assert").unwrap().unwrap();

    // Active view with TWO queries that share identical assertion id `"minimum"`:
    // - `q_ok` passes on baseline (`min_rows: 1`)
    // - `q_pre_failing` is ALREADY failing on baseline (`min_rows: 5`)
    let view_spec = json!({
        "schema_v": 1,
        "mount": "nav",
        "title": "Shared Assertion IDs",
        "inputs": { "m": "data://shared/demo-lab/scoped_assert" },
        "queries": {
            "q_ok": {
                "sql": "SELECT service, p99_ms FROM m WHERE p99_ms <= 50",
                "assertions": [
                    { "id": "minimum", "label": "Healthy rows", "severity": "error", "rule": { "type": "min_rows", "value": 1 } }
                ]
            },
            "q_pre_failing": {
                "sql": "SELECT service, p99_ms FROM m",
                "assertions": [
                    { "id": "minimum", "label": "Five rows", "severity": "error", "rule": { "type": "min_rows", "value": 5 } }
                ]
            }
        },
        "blocks": [{ "id": "b1", "type": "assertion_banner", "query": "q_ok" }]
    });
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::RecipeUpsert {
                id: "rcp_scoped_ids".into(),
                uri: "view://nav/scoped-assertion-ids".into(),
                title: "Shared Assertion IDs".into(),
                description: String::new(),
                tier: "view_v1".into(),
                version: 1,
                body: view_spec.to_string(),
                input_assets: vec!["data://shared/demo-lab/scoped_assert".into()],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-12T10:01:00Z".into(),
            }],
        )
        .unwrap();

    // 1. Non-regressing update (still 1 row with p99_ms = 25): q_ok still passes, q_pre_failing was ALREADY failing.
    //    MUST NOT falsely block because `("q_ok", "minimum")` is distinct from `("q_pre_failing", "minimum")`!
    let pq_v2 = kernel_data::ingest_tabular_bytes_to_parquet(
        b"service,p99_ms\napi,25\n",
        Some("csv"),
        100,
        5_000,
    )
    .await
    .unwrap();
    let cand_ok = InMemoryDatasetCandidate {
        base_uri: "data://shared/demo-lab/scoped_assert",
        existing_asset: Some(&existing),
        plain_bytes: &pq_v2.parquet_bytes,
        next_version: "v2",
        blake3: &pq_v2.blake3_hash,
        schema_json: &pq_v2.schema_json,
    };
    let ok_out = pre_commit_data_put_batch_gate(&app, &[cand_ok]).await;
    assert!(
        ok_out.is_ok(),
        "P2-04: pre-existing failing assertion in q_pre_failing must NOT be conflated with passing q_ok assertion of same id"
    );

    // 2. Real regression (p99_ms = 99 makes q_ok's `minimum` flip Green -> Red): MUST STILL BLOCK!
    let pq_bad = kernel_data::ingest_tabular_bytes_to_parquet(
        b"service,p99_ms\napi,99\n",
        Some("csv"),
        100,
        5_000,
    )
    .await
    .unwrap();
    let cand_bad = InMemoryDatasetCandidate {
        base_uri: "data://shared/demo-lab/scoped_assert",
        existing_asset: Some(&existing),
        plain_bytes: &pq_bad.parquet_bytes,
        next_version: "v2",
        blake3: &pq_bad.blake3_hash,
        schema_json: &pq_bad.schema_json,
    };
    let bad_err = pre_commit_data_put_batch_gate(&app, &[cand_bad]).await;
    assert!(
        bad_err.is_err(),
        "genuine Green->Red regression on q_ok::minimum must still be rejected"
    );
}

#[tokio::test]
async fn p2_04_list_evals_returns_latest_run_even_when_outside_global_top_200() {
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use tower::ServiceExt;

    let tmp = tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let app = AppState::new(store.clone(), 23653).unwrap();
    let router = kernel_daemon::router::build_router(app.clone(), false);

    // Seed target case + an older failed eval run, then push 205 newer runs on distinct cases so
    // the target's run falls outside any global `LIMIT 200` window!
    let mut ops = vec![
        OpPayload::EvalCaseUpsert {
            id: "evc_old_fail".into(),
            case_id: "eval.older-target".into(),
            suite: "memory-behavior".into(),
            case_type: "behavior".into(),
            status: "active".into(),
            description: "Older failing case".into(),
            question: "Does older run survive top-200 cutoff?".into(),
            active_answer_id: "ans_1".into(),
            current_answer: json!({"answer": "Yes"}),
            answer_history: json!([]),
            evidence: json!({}),
            diagnostics: json!({}),
            tags: vec![],
            timestamp: "2026-01-01T00:00:00Z".into(),
        },
        OpPayload::EvalRunAppend {
            run_id: "run_old_target".into(),
            case_id: "eval.older-target".into(),
            verdict: "fail".into(),
            trace_id: "trc_old".into(),
            summary: json!({"reason": "missed_fact"}),
            ran_at: "2026-01-01T00:01:00Z".into(),
        },
    ];
    for i in 0..205 {
        ops.push(OpPayload::EvalRunAppend {
            run_id: format!("run_newer_{i:04}"),
            case_id: format!("eval.newer-{i:04}"),
            verdict: "pass".into(),
            trace_id: format!("trc_{i:04}"),
            summary: json!({}),
            ran_at: format!("2026-02-01T00:{:02}:{:02}Z", i / 60, i % 60),
        });
    }
    store
        .commit_ops(ActorRef::default(), Some("personal"), ops)
        .unwrap();

    // 1. GET /api/v1/evals?q=older-target MUST include `eval.older-target`'s failed run!
    let get_req = Request::builder()
        .method("GET")
        .uri("/api/v1/evals?q=older-target")
        .header("x-chaosfold-token", &app.auth_token)
        .body(Body::empty())
        .unwrap();
    let get_resp = router.clone().oneshot(get_req).await.unwrap();
    assert_eq!(get_resp.status(), StatusCode::OK);
    let get_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(get_resp.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let runs = get_json["latest_runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["case_id"], "eval.older-target");
    assert_eq!(runs[0]["verdict"], "fail");

    // 2. POST /api/v1/evals/manage action=list with query MUST also return it!
    let post_req = Request::builder()
        .method("POST")
        .uri("/api/v1/evals/manage")
        .header("content-type", "application/json")
        .header("x-chaosfold-token", &app.auth_token)
        .body(Body::from(
            json!({ "action": "list", "query": "older-target" }).to_string(),
        ))
        .unwrap();
    let post_resp = router.oneshot(post_req).await.unwrap();
    assert_eq!(post_resp.status(), StatusCode::OK);
    let post_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(post_resp.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let post_runs = post_json["latest_runs"].as_array().unwrap();
    assert_eq!(post_runs.len(), 1);
    assert_eq!(post_runs[0]["case_id"], "eval.older-target");
    assert_eq!(post_runs[0]["verdict"], "fail");
}
