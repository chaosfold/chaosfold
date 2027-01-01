//! Permanent regression tests for scope isolation, reflection/dream scope derivation, date bounds,
//! workstream asset/view summaries, `data ls` prefix normalization, and scoped SQL query parity.

use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use kernel_core::models::AssetDescriptor;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_daemon::dream::{complete_dream, DreamProposalInput};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

async fn call_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = if let Some(val) = body {
        builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&val).unwrap()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    let json_val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json_val)
}

#[tokio::test]
async fn reflection_apply_preserves_project_scope_and_existing_target_authority() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // Seed an existing project-scoped memory + 3 pending proposals:
    // 1. `prp_new_proj`: project-scoped `promote_learning` creating brand-new key -> must land in `project:demo-lab`!
    // 2. `prp_existing_wins`: `personal`-scoped `merge_memory` targeting existing `project:demo-lab` memory -> must stay `project:demo-lab`!
    // 3. `prp_kw_fallback`: invalid filter keyword scope (`all`) -> must fall back to `personal`!
    store
        .commit_scoped_ops(
            ActorRef::default(),
            vec![
                (
                    "project:demo-lab".into(),
                    OpPayload::MemoryUpsert {
                        id: "mem_a2a_existing".into(),
                        key: "demo.existing-rule".into(),
                        name: "demo-existing-rule".into(),
                        title: "Existing Rule".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "workflow".into(),
                        description: "Existing project memory".into(),
                        body: "Initial project guidance".into(),
                        base_op_id: String::new(),
                        causality: None,
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        recurrence_count: 1,
                        last_updated_at: "2026-02-20T10:00:00Z".into(),
                        last_confirmed_at: None,
                        verification_status: "verified".into(),
                        provenance: json!({}),
                    },
                ),
                (
                    "project:demo-lab".into(),
                    OpPayload::ReflectionProposalUpsert {
                        id: "prp_new_proj".into(),
                        kind: "promote_learning".into(),
                        status: "pending".into(),
                        title: "Promote Project Rule".into(),
                        rationale: "Captured in demo-lab".into(),
                        target_memory_key: "demo.promoted-rule".into(),
                        payload: json!({
                            "title": "Promoted Project Rule",
                            "description": "Project-specific invariant",
                            "body": "Always keep project-scoped memories inside project:demo-lab."
                        }),
                        source_trace_ids: vec![],
                        source_learning_ids: vec![],
                        source_turn_refs: vec![],
                        dream_run_id: None,
                        timestamp: "2026-02-20T10:01:00Z".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::ReflectionProposalUpsert {
                        id: "prp_existing_wins".into(),
                        kind: "merge_memory".into(),
                        status: "pending".into(),
                        title: "Merge into existing project memory".into(),
                        rationale: "Add detail".into(),
                        target_memory_key: "demo.existing-rule".into(),
                        payload: json!({
                            "body": "Updated project guidance"
                        }),
                        source_trace_ids: vec![],
                        source_learning_ids: vec![],
                        source_turn_refs: vec![],
                        dream_run_id: None,
                        timestamp: "2026-02-20T10:02:00Z".into(),
                    },
                ),
                (
                    "all".into(),
                    OpPayload::ReflectionProposalUpsert {
                        id: "prp_kw_fallback".into(),
                        kind: "promote_learning".into(),
                        status: "pending".into(),
                        title: "Keyword Fallback".into(),
                        rationale: "Guard against filter keyword".into(),
                        target_memory_key: "demo.kw-fallback".into(),
                        payload: json!({
                            "title": "Keyword Fallback",
                            "body": "Body"
                        }),
                        source_trace_ids: vec![],
                        source_learning_ids: vec![],
                        source_turn_refs: vec![],
                        dream_run_id: None,
                        timestamp: "2026-02-20T10:03:00Z".into(),
                    },
                ),
            ],
        )
        .unwrap();

    for pid in ["prp_new_proj", "prp_existing_wins", "prp_kw_fallback"] {
        let (st, resp) = call_json(
            &app,
            Method::POST,
            &format!("/api/v1/reflections/{pid}/apply"),
            None,
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK, "apply {pid} failed: {resp}");
    }

    assert_eq!(
        store.get_memory("demo.promoted-rule").unwrap().unwrap().scope_id,
        "project:demo-lab"
    );
    let merged = store.get_memory("demo.existing-rule").unwrap().unwrap();
    assert_eq!(merged.scope_id, "project:demo-lab");
    assert!(merged.body.contains("Updated project guidance"));
    assert_eq!(
        store.get_memory("demo.kw-fallback").unwrap().unwrap().scope_id,
        "personal"
    );
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn dream_complete_derives_proposal_scopes_fallibly_and_atomically() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();

    // Seed project workstream, project memory, learnings in alpha & beta, transcript session with `#`
    // in its session ID, and an active dream run.
    store
        .commit_scoped_ops(
            ActorRef::default(),
            vec![
                (
                    "project:demo-alpha".into(),
                    OpPayload::WorkstreamUpsert {
                        id: "ws_a2b_alpha".into(),
                        slug: "ws-alpha".into(),
                        title: "Alpha Stream".into(),
                        status: "active".into(),
                        goal: "Ship alpha".into(),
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
                        timestamp: "2026-02-20T10:00:00Z".into(),
                    },
                ),
                (
                    "project:demo-alpha".into(),
                    OpPayload::MemoryUpsert {
                        id: "mem_a2b_alpha".into(),
                        key: "alpha.existing".into(),
                        name: "alpha-existing".into(),
                        title: "Alpha Existing".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "conceptual".into(),
                        description: "Alpha desc".into(),
                        body: "Alpha body".into(),
                        base_op_id: String::new(),
                        causality: None,
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        recurrence_count: 1,
                        last_updated_at: "2026-02-20T10:00:00Z".into(),
                        last_confirmed_at: None,
                        verification_status: "verified".into(),
                        provenance: json!({}),
                    },
                ),
                (
                    "project:demo-alpha".into(),
                    OpPayload::LearningCapture {
                        id: "lrn_a2b_alpha".into(),
                        external_dl_id: None,
                        timestamp: "2026-02-20T10:00:00Z".into(),
                        source_workstream_id: Some("ws_a2b_alpha".into()),
                        source_slug: "ws-alpha".into(),
                        source_sections: String::new(),
                        learning_type: "correction".into(),
                        pattern_key: "alpha.pat".into(),
                        summary: "Alpha lesson".into(),
                        details: String::new(),
                        why_reusable: String::new(),
                        suggested_targets: vec![],
                        related_files: vec![],
                        see_also: String::new(),
                        status: "inbox".into(),
                        promoted_memory_ids: vec![],
                    },
                ),
                (
                    "project:demo-beta".into(),
                    OpPayload::LearningCapture {
                        id: "lrn_a2b_beta".into(),
                        external_dl_id: None,
                        timestamp: "2026-02-20T10:00:00Z".into(),
                        source_workstream_id: None,
                        source_slug: "ws-beta".into(),
                        source_sections: String::new(),
                        learning_type: "correction".into(),
                        pattern_key: "beta.pat".into(),
                        summary: "Beta lesson".into(),
                        details: String::new(),
                        why_reusable: String::new(),
                        suggested_targets: vec![],
                        related_files: vec![],
                        see_also: String::new(),
                        status: "inbox".into(),
                        promoted_memory_ids: vec![],
                    },
                ),
                (
                    "project:demo-alpha".into(),
                    OpPayload::TranscriptChunkRecorded {
                        chunk_id: "tchk_a2b_1".into(),
                        session_id: "ses#alpha#1".into(),
                        host: "claude".into(),
                        workstream_id: None,
                        cwd: "/demo-alpha".into(),
                        repo_root: "/demo-alpha".into(),
                        blob_rel_path: "blobs/transcripts/ses_alpha/000001.jsonl.zst".into(),
                        blake3_hash: "0000000000000000000000000000000000000000000000000000000000000001".into(),
                        start_turn_index: 0,
                        end_turn_index: 1,
                        turn_count: 2,
                        user_turn_count: 1,
                        signal_count: 1,
                        user_turn_bitmap: String::new(),
                        signal_turn_bitmap: String::new(),
                        first_ts: "2026-02-20T10:00:00Z".into(),
                        last_ts: "2026-02-20T10:01:00Z".into(),
                        timestamp: "2026-02-20T10:01:00Z".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::DreamRunUpsert {
                        run_id: "drm_a2b_active".into(),
                        mode: "host_cli".into(),
                        status: "running".into(),
                        executor: "exec-1".into(),
                        lease_expires_at: "2099-01-01T00:00:00Z".into(),
                        sessions_covered: vec![],
                        session_watermarks: BTreeMap::new(),
                        turns_scanned: 2,
                        proposals_created: 0,
                        notes: "active".into(),
                        started_at: "2026-02-20T10:00:00Z".into(),
                        completed_at: None,
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::DreamRunUpsert {
                        run_id: "drm_a2b_expired".into(),
                        mode: "host_cli".into(),
                        status: "running".into(),
                        executor: "exec-stale".into(),
                        lease_expires_at: "2020-01-01T00:00:00Z".into(),
                        sessions_covered: vec![],
                        session_watermarks: BTreeMap::new(),
                        turns_scanned: 0,
                        proposals_created: 0,
                        notes: "expired".into(),
                        started_at: "2020-01-01T00:00:00Z".into(),
                        completed_at: None,
                    },
                ),
            ],
        )
        .unwrap();

    // Stale lease MUST fail with zero persisted proposals.
    assert!(complete_dream(
        &state,
        ActorRef::default(),
        "drm_a2b_expired",
        vec![DreamProposalInput {
            kind: "promote_learning".into(),
            title: "Should Not Persist".into(),
            rationale: "Expired lease".into(),
            target_memory_key: "alpha.never-created".into(),
            payload: json!({ "body": "no" }),
            source_trace_ids: vec![],
            source_learning_ids: vec!["lrn_a2b_alpha".into()],
            source_turn_refs: vec![],
        }],
        None,
        "expired",
    )
    .is_err());
    assert!(store
        .list_reflection_proposals(None, 50, &ScopeFilter::All)
        .unwrap()
        .is_empty());

    // Valid active lease commits all 6 proposals atomically with exact per-proposal scopes.
    let res = complete_dream(
        &state,
        ActorRef::default(),
        "drm_a2b_active",
        vec![
            DreamProposalInput {
                kind: "update_ws_cautions".into(),
                title: "Add ws caution".into(),
                rationale: "Project ws".into(),
                target_memory_key: "ws:ws-alpha".into(),
                payload: json!({ "cautions": ["Watch p99_ms"] }),
                source_trace_ids: vec![],
                source_learning_ids: vec![],
                source_turn_refs: vec![],
            },
            DreamProposalInput {
                kind: "update_description".into(),
                title: "Refine existing alpha".into(),
                rationale: "Existing project memory".into(),
                target_memory_key: "alpha.existing".into(),
                payload: json!({ "description": "Refined alpha desc" }),
                source_trace_ids: vec![],
                source_learning_ids: vec![],
                source_turn_refs: vec![],
            },
            DreamProposalInput {
                kind: "promote_learning".into(),
                title: "Brand new from alpha learning".into(),
                rationale: "Unanimous alpha learning".into(),
                target_memory_key: "alpha.from-learning".into(),
                payload: json!({ "body": "Alpha learning body" }),
                source_trace_ids: vec![],
                source_learning_ids: vec!["lrn_a2b_alpha".into()],
                source_turn_refs: vec![],
            },
            DreamProposalInput {
                kind: "promote_learning".into(),
                title: "Brand new from hash session turn".into(),
                rationale: "Session with # in ID".into(),
                target_memory_key: "alpha.from-turn".into(),
                payload: json!({ "body": "From turn" }),
                source_trace_ids: vec![],
                source_learning_ids: vec![],
                source_turn_refs: vec!["ses#alpha#1#0".into(), "purged_session#9".into()],
            },
            DreamProposalInput {
                kind: "promote_learning".into(),
                title: "Mixed project synthesis".into(),
                rationale: "Cross-project fallback".into(),
                target_memory_key: "shared.mixed".into(),
                payload: json!({ "body": "Cross-project" }),
                source_trace_ids: vec![],
                source_learning_ids: vec!["lrn_a2b_alpha".into(), "lrn_a2b_beta".into()],
                source_turn_refs: vec![],
            },
            DreamProposalInput {
                kind: "archive_learning".into(),
                title: "Archive beta learning despite ws prefix annotation".into(),
                rationale: "archive_learning must derive scope from cited learnings, not ws: target".into(),
                target_memory_key: "ws:ws-alpha".into(),
                payload: json!({}),
                source_trace_ids: vec![],
                source_learning_ids: vec!["lrn_a2b_beta".into()],
                source_turn_refs: vec!["ses#alpha#1#garbage".into()],
            },
            DreamProposalInput {
                kind: "promote_learning".into(),
                title: "Brand new from raw hash session id".into(),
                rationale: "Raw session ID without #<turn> suffix".into(),
                target_memory_key: "alpha.from-raw-turn".into(),
                payload: json!({ "body": "From raw session" }),
                source_trace_ids: vec![],
                source_learning_ids: vec![],
                source_turn_refs: vec!["ses#alpha#1".into()],
            },
            DreamProposalInput {
                kind: "archive_learning".into(),
                title: "Archive stale inbox item".into(),
                rationale: "Alpha archive with shared title".into(),
                target_memory_key: String::new(),
                payload: json!({ "dl_id": "lrn_a2b_alpha" }),
                source_trace_ids: vec![],
                source_learning_ids: vec![],
                source_turn_refs: vec![],
            },
            DreamProposalInput {
                kind: "archive_learning".into(),
                title: "Archive stale inbox item".into(),
                rationale: "Beta archive with identical title must not collide with alpha dedup".into(),
                target_memory_key: String::new(),
                payload: json!({ "dl_id": "lrn_a2b_beta" }),
                source_trace_ids: vec![],
                source_learning_ids: vec![],
                source_turn_refs: vec![],
            },
        ],
        None,
        "scope test",
    )
    .unwrap();
    assert_eq!(res["proposals_created"], 9);

    let props = store
        .list_reflection_proposals(Some("pending"), 50, &ScopeFilter::All)
        .unwrap();
    let alpha_dl_archive_id = props
        .iter()
        .find(|p| p.kind == "archive_learning" && p.title == "Archive stale inbox item" && p.scope_id == "project:demo-alpha")
        .map(|p| p.id.clone())
        .expect("alpha dl_id-only archive proposal");
    let archive_scopes: Vec<String> = props
        .iter()
        .filter(|p| p.kind == "archive_learning" && p.title == "Archive stale inbox item")
        .map(|p| p.scope_id.clone())
        .collect();
    assert!(archive_scopes.contains(&"project:demo-alpha".to_string()));
    assert!(archive_scopes.contains(&"project:demo-beta".to_string()));
    let applied_dl = kernel_daemon::reflection::apply_reflection_proposal(
        &state,
        ActorRef::default(),
        &alpha_dl_archive_id,
    )
    .await
    .expect("dl_id-only archive_learning proposal must apply cleanly");
    assert_eq!(applied_dl.status, "applied");
    assert_eq!(
        store.get_learning("lrn_a2b_alpha").unwrap().unwrap().status,
        "archived"
    );
    let scope_by_kind_target: BTreeMap<(String, String), String> = props
        .into_iter()
        .map(|p| ((p.kind, p.target_memory_key), p.scope_id))
        .collect();
    assert_eq!(
        scope_by_kind_target[&("update_ws_cautions".into(), "ws:ws-alpha".into())],
        "project:demo-alpha"
    );
    assert_eq!(
        scope_by_kind_target[&("update_description".into(), "alpha.existing".into())],
        "project:demo-alpha"
    );
    assert_eq!(
        scope_by_kind_target[&("promote_learning".into(), "alpha.from-learning".into())],
        "project:demo-alpha"
    );
    assert_eq!(
        scope_by_kind_target[&("promote_learning".into(), "alpha.from-turn".into())],
        "project:demo-alpha"
    );
    assert_eq!(
        scope_by_kind_target[&("promote_learning".into(), "alpha.from-raw-turn".into())],
        "project:demo-alpha"
    );
    assert_eq!(
        scope_by_kind_target[&("promote_learning".into(), "shared.mixed".into())],
        "personal"
    );
    assert_eq!(
        scope_by_kind_target[&("archive_learning".into(), "ws:ws-alpha".into())],
        "project:demo-beta"
    );
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn exclude_skills_filters_before_sql_limit() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // Seed 1 older table asset followed by 3 newer skill assets; `exclude_skills=true&limit=2`
    // MUST still return the older table instead of dropping it behind the 3 newer skills!
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_older_tbl".into(),
                    uri: "data://shared/older_tbl".into(),
                    title: "Older Table".into(),
                    description: "table".into(),
                    kind: "table".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: String::new(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/octet-stream".into(),
                    byte_size: 12,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: kernel_core::models::AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-01T00:00:00Z".into(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_sk_1".into(),
                    uri: "skill://workspace/sk1".into(),
                    title: "Skill 1".into(),
                    description: "skill".into(),
                    kind: "skill".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: String::new(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/markdown".into(),
                    byte_size: 10,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: kernel_core::models::AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-02-01T00:00:00Z".into(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_sk_2".into(),
                    uri: "skill://workspace/sk2".into(),
                    title: "Skill 2".into(),
                    description: "skill".into(),
                    kind: "skill".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: String::new(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/markdown".into(),
                    byte_size: 10,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: kernel_core::models::AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-02-02T00:00:00Z".into(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_sk_3".into(),
                    uri: "skill://workspace/sk3".into(),
                    title: "Skill 3".into(),
                    description: "skill".into(),
                    kind: "skill".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: String::new(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/markdown".into(),
                    byte_size: 10,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: kernel_core::models::AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-02-03T00:00:00Z".into(),
                },
            ],
        )
        .unwrap();

    let (st, body) = call_json(
        &app,
        Method::GET,
        "/api/v1/assets?exclude_skills=true&limit=2",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "exclude_skills query: {body}");
    let assets = body["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 1, "expected older table returned despite 3 newer skills: {body}");
    assert_eq!(assets[0]["id"], "ast_older_tbl");

    // Asset tree MUST also apply exclude_skills in SQL before LIMIT.
    let (st_tree, tree_body) = call_json(
        &app,
        Method::GET,
        "/api/v1/assets/tree?exclude_skills=true",
        None,
        &[],
    )
    .await;
    assert_eq!(st_tree, StatusCode::OK, "exclude_skills tree query: {tree_body}");
    assert_eq!(tree_body["total_assets"], 1);
}

#[tokio::test]
async fn locate_extreme_date_returns_400_instead_of_panicking() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let app = build_router(AppState::new(store, 0).unwrap(), false);

    // Pre-assert both extreme NaiveDate boundaries parse cleanly through `resolve_date_spec`
    // so the HTTP requests below genuinely exercise `local_date_bounds_utc` error mapping.
    assert!(
        kernel_store::daily::resolve_date_spec("2000-01-01..+262142-12-31", 0, chrono::Utc::now())
            .is_ok()
    );
    assert!(
        kernel_store::daily::resolve_date_spec("-262143-01-01..today", 60, chrono::Utc::now())
            .is_ok()
    );

    let (st_to, body_to) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "test", "to": "+262142-12-31", "tz_offset": 0 })),
        &[],
    )
    .await;
    assert_eq!(st_to, StatusCode::BAD_REQUEST, "got: {body_to}");
    assert!(
        body_to["error"].as_str().unwrap_or("").contains("overflowed"),
        "expected local_date_bounds_utc overflow error, got: {body_to}"
    );

    let (st_from, body_from) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "test", "from": "-262143-01-01", "tz_offset": 60 })),
        &[],
    )
    .await;
    assert_eq!(st_from, StatusCode::BAD_REQUEST, "got: {body_from}");
    assert!(
        body_from["error"]
            .as_str()
            .unwrap_or("")
            .contains("out of representable UTC range"),
        "expected local_date_bounds_utc range error, got: {body_from}"
    );
}

#[tokio::test]
async fn workstream_asset_and_view_aggregators_enforce_scope_filter_before_limit() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    let mut ops: Vec<(String, OpPayload)> = vec![
        (
            "project:demo-alpha".into(),
            OpPayload::WorkstreamUpsert {
                id: "ws_a5".into(),
                slug: "ws-a5".into(),
                title: "Scoped Aggregator Stream".into(),
                status: "active".into(),
                goal: "Verify scope filtering".into(),
                current_state: String::new(),
                cautions: vec![],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: json!({
                    "linked_asset_uris": [
                        "data://ws/ws-a5/alpha_ds",
                        "data://ws/ws-a5/beta_ds"
                    ]
                }),
                repo_refs: vec!["/workspace/demo-alpha".into()],
                canvas_layout: json!({}),
                timestamp: "2026-02-20T10:00:00Z".into(),
            },
        ),
        (
            "project:demo-alpha".into(),
            OpPayload::AssetUpsert {
                id: "ast_a5_alpha".into(),
                uri: "data://ws/ws-a5/alpha_ds".into(),
                title: "Alpha DS".into(),
                description: "Visible alpha dataset".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: String::new(),
                remote_prefix: String::new(),
                local_blob_sha256: String::new(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 128,
                object_count: 1,
                etag: String::new(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec!["data://ws/ws-a5/beta_ds".into()],
                provenance: json!({
                    "workstream_id": "ws_a5",
                    "sql_table": "alpha_ds",
                    "versions": [{ "version": "v1", "publication_id": "pub_a5_alpha", "blake3": "1111111111111111111111111111111111111111111111111111111111111111", "row_count": 1, "byte_size": 128, "created_at": "2026-02-20T09:00:00Z" }]
                }),
                verification_status: "verified".into(),
                timestamp: "2026-02-20T09:00:00Z".into(),
            },
        ),
        (
            "project:demo-beta".into(),
            OpPayload::AssetUpsert {
                id: "ast_a5_beta".into(),
                uri: "data://ws/ws-a5/beta_ds".into(),
                title: "Beta DS".into(),
                description: "Foreign beta dataset".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: "file:///foreign/beta.parquet".into(),
                mount_name: String::new(),
                remote_prefix: String::new(),
                local_blob_sha256: String::new(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 128,
                object_count: 1,
                etag: String::new(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "workstream_id": "ws_a5",
                    "sql_table": "beta_ds",
                    "versions": [{ "version": "v1", "publication_id": "pub_a5_beta", "blake3": "2222222222222222222222222222222222222222222222222222222222222222", "row_count": 1, "byte_size": 128, "created_at": "2026-02-25T12:00:00Z" }]
                }),
                verification_status: "verified".into(),
                timestamp: "2026-02-25T12:00:00Z".into(),
            },
        ),
        (
            "project:demo-alpha".into(),
            OpPayload::AssetUpsert {
                id: "ast_a5_shared_in_alpha".into(),
                uri: "data://shared/common/ref_ds".into(),
                title: "Ref DS".into(),
                description: "Only referenced by invisible foreign view".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: String::new(),
                remote_prefix: String::new(),
                local_blob_sha256: String::new(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 128,
                object_count: 1,
                etag: String::new(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "versions": [{ "version": "v1", "publication_id": "pub_a5_ref", "blake3": "3333333333333333333333333333333333333333333333333333333333333333", "row_count": 1, "byte_size": 128, "created_at": "2026-02-20T10:06:00Z" }]
                }),
                verification_status: "verified".into(),
                timestamp: "2026-02-20T10:06:00Z".into(),
            },
        ),
        (
            "project:demo-alpha".into(),
            OpPayload::RecipeUpsert {
                id: "rcp_a5_alpha".into(),
                uri: "view://ws/ws-a5/alpha_v".into(),
                title: "Alpha View".into(),
                description: String::new(),
                tier: "view_v1".into(),
                version: 1,
                body: json!({ "version": 1, "title": "Alpha View", "blocks": [] }).to_string(),
                input_assets: vec![
                    "data://ws/ws-a5/alpha_ds".into(),
                    "data://ws/ws-a5/beta_ds".into(),
                ],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({ "workstream_id": "ws_a5" }),
                verification_status: "verified".into(),
                timestamp: "2026-02-20T10:07:00Z".into(),
            },
        ),
        (
            "project:demo-beta".into(),
            OpPayload::RecipeUpsert {
                id: "rcp_a5_beta".into(),
                uri: "view://ws/ws-a5/beta_v".into(),
                title: "Beta Foreign View".into(),
                description: String::new(),
                tier: "view_v1".into(),
                version: 1,
                body: json!({ "version": 1, "title": "Beta Foreign View", "blocks": [] }).to_string(),
                input_assets: vec!["data://shared/common/ref_ds".into()],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({ "workstream_id": "ws_a5" }),
                verification_status: "verified".into(),
                timestamp: "2026-02-20T10:08:00Z".into(),
            },
        ),
    ];

    // Seed 505 newer foreign assets in `project:demo-beta` to verify SQL scope filtering occurs
    // BEFORE `LIMIT 500` so foreign assets never displace `alpha_ds`!
    for i in 0..505 {
        ops.push((
            "project:demo-beta".into(),
            OpPayload::AssetUpsert {
                id: format!("ast_a5_flood_{i:03}"),
                uri: format!("data://shared/flood/f_{i:03}"),
                title: format!("Flood {i}"),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: String::new(),
                remote_prefix: String::new(),
                local_blob_sha256: String::new(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 16,
                object_count: 1,
                etag: String::new(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "versions": [{ "version": "v1", "publication_id": format!("pub_a5_flood_{i:03}"), "blake3": "4444444444444444444444444444444444444444444444444444444444444444", "row_count": 1, "byte_size": 16, "created_at": "2026-02-20T11:00:00Z" }]
                }),
                verification_status: "verified".into(),
                timestamp: format!("2026-02-20T11:{:02}:{:02}Z", i / 60, i % 60),
            },
        ));
    }
    store.commit_scoped_ops(ActorRef::default(), ops).unwrap();

    // 1. Exact project scope (`project:demo-alpha`) on `ws get`:
    //    only `alpha_ds` is visible; foreign `beta_ds` and foreign-view-only `ref_ds` are excluded!
    let (st, get_alpha) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "get", "slug": "ws-a5", "scope": "project:demo-alpha" })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ws get alpha failed: {get_alpha}");
    let art_uris: Vec<&str> = get_alpha["structured_artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["uri"].as_str())
        .collect();
    assert_eq!(art_uris, vec!["data://ws/ws-a5/alpha_ds"]);
    let linked_uris: Vec<&str> = get_alpha["linked_assets"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["asset"]["uri"].as_str())
        .collect();
    assert_eq!(linked_uris, vec!["data://ws/ws-a5/alpha_ds"]);

    // 2. Exact project scope on `ws status <slug>`:
    let (st, status_alpha) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status", "slug": "ws-a5", "scope": "project:demo-alpha" })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ws status alpha failed: {status_alpha}");
    let view_uris: Vec<&str> = status_alpha["active_views"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["uri"].as_str())
        .collect();
    assert_eq!(view_uris, vec!["view://ws/ws-a5/alpha_v"]);
    assert_eq!(
        status_alpha["workstream"]["linked_asset_uris"],
        json!(["data://ws/ws-a5/alpha_ds"]),
        "scoped ws status must redact foreign linked_asset_uris"
    );
    assert_eq!(
        status_alpha["workstream"]["provenance"]["linked_asset_uris"],
        json!(["data://ws/ws-a5/alpha_ds"]),
        "scoped ws status must redact foreign provenance.linked_asset_uris"
    );

    // 3a. Scoped caller (`X-Kernel-Scope: project:demo-alpha`) passing `scope: "all"` MUST NOT widen
    //     outside its caller capability (sees `alpha_v`, never leaks `beta_v`).
    let (st, status_scoped_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status", "slug": "ws-a5", "scope": "all" })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let scoped_all_view_uris: BTreeSet<&str> = status_scoped_all["active_views"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["uri"].as_str())
        .collect();
    assert!(scoped_all_view_uris.contains("view://ws/ws-a5/alpha_v"));
    assert!(
        !scoped_all_view_uris.contains("view://ws/ws-a5/beta_v"),
        "project-scoped caller with body scope='all' must not widen to foreign project views"
    );

    // 3b. Unscoped caller with `scope: "all"` sees both alpha and beta views.
    let (st, status_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status", "slug": "ws-a5", "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let all_view_uris: BTreeSet<&str> = status_all["active_views"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["uri"].as_str())
        .collect();
    assert!(all_view_uris.contains("view://ws/ws-a5/alpha_v"));
    assert!(all_view_uris.contains("view://ws/ws-a5/beta_v"));

    // 4. `SessionStart` hook scoped to `project:demo-alpha` injects `alpha_ds` and NEVER `beta_ds`.
    store
        .bind_session_workstream("ses_a5_hook", "ws_a5", Some("/workspace/demo-alpha"))
        .unwrap();
    let (st, hook_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses_a5_hook",
            "cwd": "/workspace/demo-alpha",
            "scope_id": "project:demo-alpha"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "session-start hook failed: {hook_resp}");
    let injected = hook_resp["inject_context"].as_str().unwrap_or("");
    assert!(injected.contains("alpha_ds"), "missing alpha_ds: {injected}");
    assert!(!injected.contains("beta_ds"), "leaked beta_ds: {injected}");

    // 5. Direct `GET /api/v1/workstreams/ws-a5` honors `?scope=` even without `X-Kernel-Scope`,
    //    filtering nested relationship metadata (`linked_asset_uris`, `derived_from`, `input_assets`,
    //    and derived `updated_at`), while preserving unscoped `All` for genuinely unscoped callers.
    let (st_det_alpha, det_alpha) = call_json(
        &app,
        Method::GET,
        "/api/v1/workstreams/ws-a5?scope=project%3Ademo-alpha",
        None,
        &[],
    )
    .await;
    assert_eq!(st_det_alpha, StatusCode::OK, "detail alpha failed: {det_alpha}");
    let det_art_uris: Vec<&str> = det_alpha["structured_artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["uri"].as_str())
        .collect();
    assert_eq!(det_art_uris, vec!["data://ws/ws-a5/alpha_ds"]);
    let det_linked_uris: Vec<&str> = det_alpha["linked_assets"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["asset"]["uri"].as_str())
        .collect();
    assert_eq!(det_linked_uris, vec!["data://ws/ws-a5/alpha_ds"]);
    assert_eq!(
        det_alpha["linked_assets"][0]["asset"]["derived_from"],
        json!([]),
        "scoped linked_assets must redact foreign derived_from URIs"
    );
    assert_eq!(
        det_alpha["workstream"]["linked_asset_uris"],
        json!(["data://ws/ws-a5/alpha_ds"]),
        "scoped workstream detail must redact foreign linked_asset_uris"
    );
    let det_view_uris: Vec<&str> = det_alpha["active_views"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["uri"].as_str())
        .collect();
    assert_eq!(det_view_uris, vec!["view://ws/ws-a5/alpha_v"]);
    assert_eq!(
        det_alpha["active_views"][0]["input_assets"],
        json!(["data://ws/ws-a5/alpha_ds"]),
        "scoped active_views summary must exclude foreign input_assets"
    );
    assert_eq!(
        det_alpha["active_views"][0]["updated_at"],
        "2026-02-20T10:07:00Z",
        "foreign beta_ds timestamp must not leak into scoped view updated_at"
    );
    assert_eq!(
        det_alpha["workstream"]["updated_at"],
        "2026-02-20T10:07:00Z",
        "foreign beta_ds timestamp must not leak into scoped workstream updated_at"
    );

    let (st_det_all, det_all) = call_json(
        &app,
        Method::GET,
        "/api/v1/workstreams/ws-a5",
        None,
        &[],
    )
    .await;
    assert_eq!(st_det_all, StatusCode::OK);
    let det_all_views: BTreeSet<&str> = det_all["active_views"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["uri"].as_str())
        .collect();
    assert!(det_all_views.contains("view://ws/ws-a5/alpha_v"));
    assert!(det_all_views.contains("view://ws/ws-a5/beta_v"));
    assert_eq!(
        det_all["workstream"]["linked_asset_uris"],
        json!(["data://ws/ws-a5/alpha_ds", "data://ws/ws-a5/beta_ds"]),
        "unscoped detail must retain underlying linked_asset_uris"
    );
}

#[tokio::test]
async fn data_ls_normalizes_shared_and_parsed_prefixes() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let app = build_router(AppState::new(store.clone(), 0).unwrap(), false);

    // Create & bind workstream `demo-ws`.
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "demo-ws", "title": "Demo WS", "goal": "Prefix normalization" })),
        &[("X-Session-Id", "ses_data_ls")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    for target in [
        "@shared/ops/alpha",
        "@shared/ops/beta",
        "@shared/ops_extra/gamma",
        "@shared/a_b/item",
        "@shared/axb/item",
        "@ws/metrics",
        "@ws/metrics_v2",
        "@ws/a_b",
        "@ws/axb",
    ] {
        let (st, resp) = call_json(
            &app,
            Method::POST,
            "/api/v1/data/manage",
            Some(json!({
                "action": "put",
                "target": target,
                "format": "csv",
                "content": "id,val\n1,10\n"
            })),
            &[("X-Session-Id", "ses_data_ls")],
        )
        .await;
        assert_eq!(st, StatusCode::OK, "put {target} failed: {resp}");
    }

    let ls_uris = |target: &'static str| {
        let app = app.clone();
        async move {
            let (st, resp) = call_json(
                &app,
                Method::POST,
                "/api/v1/data/manage",
                Some(json!({ "action": "ls", "target": target })),
                &[("X-Session-Id", "ses_data_ls")],
            )
            .await;
            let uris: BTreeSet<String> = resp["items"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v["uri"].as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default();
            (st, resp, uris)
        }
    };

    let all_shared_expected: BTreeSet<String> = [
        "data://shared/ops/alpha".to_string(),
        "data://shared/ops/beta".to_string(),
        "data://shared/ops_extra/gamma".to_string(),
        "data://shared/a_b/item".to_string(),
        "data://shared/axb/item".to_string(),
    ]
    .into_iter()
    .collect();
    for t in ["@shared", "@shared/", "@shared///"] {
        let (st, resp, uris) = ls_uris(t).await;
        assert_eq!(st, StatusCode::OK, "ls {t} failed: {resp}");
        assert_eq!(uris, all_shared_expected, "unexpected uris for {t}: {resp}");
    }

    let ops_shared_expected: BTreeSet<String> = [
        "data://shared/ops/alpha".to_string(),
        "data://shared/ops/beta".to_string(),
    ]
    .into_iter()
    .collect();
    for t in ["@shared/ops", "@shared/ops/"] {
        let (st, resp, uris) = ls_uris(t).await;
        assert_eq!(st, StatusCode::OK, "ls {t} failed: {resp}");
        assert_eq!(uris, ops_shared_expected, "unexpected uris for {t}: {resp}");
    }

    // Invalid `@sharedX` must NOT be treated as `@shared`.
    let (st_bad, _, _) = ls_uris("@sharedX").await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);

    // `@ws/metrics` and `data://ws/demo-ws/metrics` must return exact parity and EXCLUDE `metrics_v2`!
    let metrics_expected: BTreeSet<String> = ["data://ws/demo-ws/metrics".to_string()]
        .into_iter()
        .collect();
    for t in ["@ws/metrics", "data://ws/demo-ws/metrics", "data://ws/demo-ws/metrics///"] {
        let (st, resp, uris) = ls_uris(t).await;
        assert_eq!(st, StatusCode::OK, "ls {t} failed: {resp}");
        assert_eq!(uris, metrics_expected, "unexpected uris for {t}: {resp}");
    }

    // Underscore escaping with real descendants: `@shared/a_b` must NOT match `@shared/axb/item`,
    // and `@ws/a_b` must NOT match `@ws/axb`.
    let (st_su, _, uris_su) = ls_uris("@shared/a_b").await;
    assert_eq!(st_su, StatusCode::OK);
    assert_eq!(
        uris_su,
        BTreeSet::from(["data://shared/a_b/item".to_string()])
    );
    let (st_u, _, uris_u) = ls_uris("@ws/a_b").await;
    assert_eq!(st_u, StatusCode::OK);
    assert_eq!(
        uris_u,
        BTreeSet::from(["data://ws/demo-ws/a_b".to_string()])
    );

    // `@ws`, `@ws/`, and `@ws///` all normalize symmetrically to the bound workstream root.
    let all_ws_expected: BTreeSet<String> = [
        "data://ws/demo-ws/metrics".to_string(),
        "data://ws/demo-ws/metrics_v2".to_string(),
        "data://ws/demo-ws/a_b".to_string(),
        "data://ws/demo-ws/axb".to_string(),
    ]
    .into_iter()
    .collect();
    for t in ["@ws", "@ws/", "@ws///"] {
        let (st, resp, uris) = ls_uris(t).await;
        assert_eq!(st, StatusCode::OK, "ls {t} failed: {resp}");
        assert_eq!(uris, all_ws_expected, "unexpected uris for {t}: {resp}");
    }

    // Root `data://` preserves scheme double slash and lists all `data://` assets.
    let (st_root, resp_root, uris_root) = ls_uris("data://").await;
    assert_eq!(st_root, StatusCode::OK, "ls data:// failed: {resp_root}");
    assert_eq!(resp_root["prefix"], "data://");
    assert_eq!(uris_root.len(), 9);
}

#[tokio::test]
async fn sql_catalog_and_post_query_resolve_colliding_table_names_identically_by_scope() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let app = build_router(AppState::new(store, 0).unwrap(), false);

    // Put colliding `service_metrics` tables in `personal` (p99_ms=11) and `project:demo-alpha` (p99_ms=99).
    let (st, r1) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/personal/service_metrics",
            "scope": "personal",
            "format": "csv",
            "content": "svc,p99_ms\npersonal_svc,11\n"
        })),
        &[("X-Kernel-Scope", "personal")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "personal put failed: {r1}");

    let (st, r2) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/alpha/service_metrics",
            "scope": "project:demo-alpha",
            "format": "csv",
            "content": "svc,p99_ms\nalpha_svc,99\n"
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "alpha put failed: {r2}");

    let personal_table = r1["sql_table"].as_str().expect("personal sql_table").to_string();
    let alpha_table = r2["sql_table"].as_str().expect("alpha sql_table").to_string();

    // GET catalog & POST query_sql/materialize with explicit `scope: "project:demo-alpha"` (exact)
    // must BOTH expose `alpha_table` and exclude `personal_table` (matching exact Web UI scope filter).
    let (st_cat, cat) = call_json(
        &app,
        Method::GET,
        "/api/v1/query/catalog?scope=project%3Ademo-alpha",
        None,
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st_cat, StatusCode::OK, "catalog failed: {cat}");
    let alpha_uris: Vec<&str> = cat["catalog"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["asset_uri"].as_str())
        .collect();
    assert_eq!(alpha_uris, vec!["data://shared/alpha/service_metrics"]);

    let (st_sql, sql_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": format!("SELECT svc, p99_ms FROM {alpha_table}"),
            "scope": "project:demo-alpha"
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st_sql, StatusCode::OK, "sql alpha failed: {sql_res}");
    assert_eq!(sql_res["rows"][0]["svc"], "alpha_svc");
    assert_eq!(sql_res["rows"][0]["p99_ms"], 99);

    // Exact `scope: "project:demo-alpha"` MUST NOT resolve `personal_table` (parity with GET catalog).
    let (st_blocked, blocked) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": format!("SELECT svc, p99_ms FROM {personal_table}"),
            "scope": "project:demo-alpha"
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(
        st_blocked,
        StatusCode::BAD_REQUEST,
        "personal table must not resolve under exact project scope: {blocked}"
    );

    // Materialize with `scope: "project:demo-alpha"` also resolves `alpha_table` cleanly.
    let (st_mat, mat_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "sql": format!("SELECT svc, p99_ms FROM {alpha_table}"),
            "slug": "alpha_mat",
            "scope": "project:demo-alpha"
        })),
        &[("X-Kernel-Scope", "project:demo-alpha")],
    )
    .await;
    assert_eq!(st_mat, StatusCode::OK, "materialize alpha failed: {mat_res}");
    assert_eq!(mat_res["row_count"], 1);

    // Same query with `scope: "personal"` resolves `personal_table` (11).
    let (st_p, sql_p) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": format!("SELECT svc, p99_ms FROM {personal_table}"),
            "scope": "personal"
        })),
        &[("X-Kernel-Scope", "personal")],
    )
    .await;
    assert_eq!(st_p, StatusCode::OK, "sql personal failed: {sql_p}");
    assert_eq!(sql_p["rows"][0]["svc"], "personal_svc");
    assert_eq!(sql_p["rows"][0]["p99_ms"], 11);

    // Unscoped default ("All Scopes": no scope header and omitted body `scope`):
    // GET catalog, POST query_sql, POST materialize, and POST run_assertions ALL resolve `alpha_table` cleanly.
    let (st_cat_all, cat_all) = call_json(&app, Method::GET, "/api/v1/query/catalog", None, &[]).await;
    assert_eq!(st_cat_all, StatusCode::OK, "unscoped catalog failed: {cat_all}");
    let all_tables: BTreeSet<&str> = cat_all["catalog"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["table_name"].as_str())
        .collect();
    assert!(all_tables.contains(alpha_table.as_str()));
    assert!(all_tables.contains(personal_table.as_str()));

    let (st_sql_all, sql_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": format!("SELECT svc, p99_ms FROM {alpha_table}")
        })),
        &[],
    )
    .await;
    assert_eq!(st_sql_all, StatusCode::OK, "unscoped sql failed: {sql_all}");
    assert_eq!(sql_all["rows"][0]["svc"], "alpha_svc");

    let (st_mat_all, mat_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "sql": format!("SELECT svc, p99_ms FROM {alpha_table}"),
            "slug": "all_scopes_mat"
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat_all, StatusCode::OK, "unscoped materialize failed: {mat_all}");
    assert_eq!(mat_all["row_count"], 1);

    let (st_assert_all, assert_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "run_assertions",
            "target_table": alpha_table,
            "assertions": [{ "type": "min_rows", "value": 1 }]
        })),
        &[],
    )
    .await;
    assert_eq!(st_assert_all, StatusCode::OK, "unscoped run_assertions failed: {assert_all}");
    assert_eq!(assert_all["ok"], true);
}
