use crate::handlers_cov::call_json;
use http::{Method, StatusCode};
use kernel_core::config::{GitSyncConfig, SyncConfig, SyncEncryptionMode};
use kernel_core::limits::{zstd_encode_bounded, MAX_RAW_SNAPSHOT_CHUNK_BYTES};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::protocol::{HEADER_CWD, HEADER_SCOPE, HEADER_SESSION_ID};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_search::{LocateRequest, Retriever, WhiteBoxRetriever};
use kernel_store::replay_guard::diff_control_plane_state;
use kernel_store::{SnapshotManifest, Store};
use kernel_sync::crypto::write_key_file;
use kernel_sync::SyncEngine;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use tempfile::tempdir;

const GIT_ISOLATION_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_PARAMETERS",
    "GIT_TEMPLATE_DIR",
];

fn clean_git_cmd(dir: &Path, iso_home: &Path) -> Command {
    let mut cmd = Command::new("git");
    for var in GIT_ISOLATION_VARS {
        cmd.env_remove(var);
    }
    cmd.env("HOME", iso_home)
        .env("XDG_CONFIG_HOME", iso_home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(dir);
    cmd
}

fn read_lf_bytes(path: &Path) -> Vec<u8> {
    fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("failed reading {}: {e}", path.display()))
        .replace("\r\n", "\n")
        .into_bytes()
}

async fn call_router(
    app: &axum::Router,
    tcp_token: Option<&str>,
    method: Method,
    uri: &str,
    body: Option<Value>,
    extra_headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut headers: Vec<(&str, String)> = Vec::new();
    if let Some(tok) = tcp_token {
        headers.push(("Host", "localhost:23653".to_string()));
        headers.push(("Origin", "http://localhost:23653".to_string()));
        headers.push(("Authorization", format!("Bearer {tok}")));
    }
    for (k, v) in extra_headers {
        headers.push((k, (*v).to_string()));
    }
    let borrowed: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
    call_json(app, method, uri, body, &borrowed).await
}

fn init_git_repo(dir: &Path, iso_home: &Path, origin_url: &str) {
    fs::create_dir_all(dir).unwrap();
    assert!(clean_git_cmd(dir, iso_home).args(["init", "-q"]).status().unwrap().success());
    assert!(clean_git_cmd(dir, iso_home)
        .args(["remote", "add", "origin", origin_url])
        .status()
        .unwrap()
        .success());
}

fn materialize_golden_v021_home(fixture_root: &Path, dst_home: &Path) {
    let replica: Value =
        serde_json::from_str(&fs::read_to_string(fixture_root.join("replica.json")).unwrap())
            .unwrap();
    let replica_id = replica["replica_id"].as_str().unwrap();

    let ops_dir = dst_home.join("store/ops");
    let rep_ops_dir = ops_dir.join(replica_id);
    let snap_manifests_dir = dst_home.join("store/snapshots/manifests");
    let snap_chunks_dir = dst_home.join("store/snapshots/chunks");
    fs::create_dir_all(&rep_ops_dir).unwrap();
    fs::create_dir_all(&snap_manifests_dir).unwrap();
    fs::create_dir_all(&snap_chunks_dir).unwrap();

    fs::write(dst_home.join("config.toml"), read_lf_bytes(&fixture_root.join("config.toml")))
        .unwrap();
    fs::write(dst_home.join("replica.json"), read_lf_bytes(&fixture_root.join("replica.json")))
        .unwrap();
    fs::write(ops_dir.join("current.wal"), read_lf_bytes(&fixture_root.join("tail_active.wal")))
        .unwrap();
    fs::write(
        ops_dir.join("seal.state.json"),
        read_lf_bytes(&fixture_root.join("seal.state.json")),
    )
    .unwrap();
    fs::write(
        dst_home.join("store/snapshots/latest.json"),
        read_lf_bytes(&fixture_root.join("latest.json")),
    )
    .unwrap();

    let tail_raw = read_lf_bytes(&fixture_root.join("tail_sealed_ops.jsonl"));
    let tail_zst =
        zstd_encode_bounded(&tail_raw, MAX_RAW_SNAPSHOT_CHUNK_BYTES, 3, "golden-tail").unwrap();
    let tail_hash16 = &blake3::hash(&tail_zst).to_hex().to_string()[..16];
    fs::write(
        rep_ops_dir.join(format!("000002-{tail_hash16}.seg.zst")),
        &tail_zst,
    )
    .unwrap();

    let mut snap_manifest: SnapshotManifest = serde_json::from_str(
        &fs::read_to_string(fixture_root.join("snapshot_manifest.json")).unwrap(),
    )
    .unwrap();
    for ch in &mut snap_manifest.chunks {
        let raw_name = match ch.kind.as_str() {
            "core" => "snapshot_core.jsonl",
            "refs" => "snapshot_refs.jsonl",
            other => panic!("unexpected golden snapshot chunk kind: {other}"),
        };
        let raw = read_lf_bytes(&fixture_root.join(raw_name));
        assert_eq!(raw.len() as u64, ch.raw_bytes, "frozen raw chunk size drift on {raw_name}");
        let zst =
            zstd_encode_bounded(&raw, MAX_RAW_SNAPSHOT_CHUNK_BYTES, 3, raw_name).unwrap();
        let hash = blake3::hash(&zst).to_hex().to_string();
        ch.blake3_hash = hash.clone();
        ch.compressed_bytes = zst.len() as u64;
        fs::write(snap_chunks_dir.join(format!("{hash}.chunk.zst")), &zst).unwrap();
    }
    fs::write(
        snap_manifests_dir.join(format!("{}.json", snap_manifest.snapshot_id)),
        serde_json::to_string_pretty(&snap_manifest).unwrap(),
    )
    .unwrap();
}

async fn assert_bad_if_match_matrix(
    app: &axum::Router,
    tcp_tok: Option<&str>,
    method: Method,
    uri: &str,
    base_body: &Value,
    valid_rev: &str,
    label: &str,
) {
    // 1. Malformed single or repeated If-Match headers MUST return 400 Bad Request
    let bad_header_cases: &[(&str, &[(&str, &str)])] = &[
        ("empty If-Match", &[("If-Match", "")]),
        ("wildcard If-Match", &[("If-Match", "*")]),
        ("comma list If-Match", &[("If-Match", "\"r1\", \"r2\"")]),
        ("unmatched quote If-Match", &[("If-Match", "\"unterminated")]),
        ("repeated If-Match", &[("If-Match", "\"r1\""), ("If-Match", "\"r2\"")]),
    ];
    for (case_name, hdrs) in bad_header_cases {
        let (st, resp) =
            call_router(app, tcp_tok, method.clone(), uri, Some(base_body.clone()), hdrs).await;
        assert_eq!(
            st, StatusCode::BAD_REQUEST,
            "[{label}] {uri} {case_name} must return 400, got {st}: {resp}"
        );
    }

    // 2. Conflicting If-Match header vs body expected_revision (including "" vs non-empty) -> 400
    for body_rev in ["different_rev", ""] {
        let mut body = base_body.clone();
        body["expected_revision"] = json!(body_rev);
        let hdr = format!("\"{valid_rev}\"");
        let (st, resp) = call_router(
            app,
            tcp_tok,
            method.clone(),
            uri,
            Some(body),
            &[("If-Match", hdr.as_str())],
        )
        .await;
        assert_eq!(
            st, StatusCode::BAD_REQUEST,
            "[{label}] {uri} conflicting If-Match vs expected_revision='{body_rev}' must return 400, got {st}: {resp}"
        );
    }

    // 3. Stale body expected_revision -> 409 revision_conflict with exact actual revision
    let mut stale_body = base_body.clone();
    stale_body["expected_revision"] = json!("rev_stale_mismatch");
    let (st, resp) =
        call_router(app, tcp_tok, method.clone(), uri, Some(stale_body), &[]).await;
    assert_eq!(
        st, StatusCode::CONFLICT,
        "[{label}] {uri} stale body expected_revision must return 409, got {st}: {resp}"
    );
    assert_eq!(resp["error"], "revision_conflict");
    assert_eq!(resp["actual"], valid_rev);

    // 4. Stale HEADER-ONLY bare & quoted If-Match (NO body expected_revision) -> 409 revision_conflict
    for (hdr_label, hdr_val) in [
        ("stale bare If-Match", "rev_stale_bare"),
        ("stale quoted If-Match", "\"rev_stale_quoted\""),
    ] {
        let (st, resp) = call_router(
            app,
            tcp_tok,
            method.clone(),
            uri,
            Some(base_body.clone()),
            &[("If-Match", hdr_val)],
        )
        .await;
        assert_eq!(
            st, StatusCode::CONFLICT,
            "[{label}] {uri} {hdr_label} must return 409, got {st}: {resp}"
        );
        assert_eq!(resp["error"], "revision_conflict");
        assert_eq!(resp["actual"], valid_rev);
    }
}

async fn run_post_refactor_contract_matrix(enforce_tcp_security: bool) {
    let dir = tempdir().unwrap();
    let iso_home = dir.path().join("iso_home");
    fs::create_dir_all(&iso_home).unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 23653).unwrap();
    let token = state.auth_token.clone();
    let tcp_tok = enforce_tcp_security.then_some(token.as_str());
    let app = build_router(state, enforce_tcp_security);
    let label = if enforce_tcp_security { "tcp" } else { "uds" };

    // A. Workstream WritePrecondition matrix: implicit create -> bad/stale header+body -> matching If-Match+body -> bare & quoted header-only
    let (st, ws_create) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "api-latency",
            "title": "API Latency",
            "goal": "Initial goal"
        })),
        &[(HEADER_SCOPE, "project:demo-lab")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] ws create: {ws_create}");
    let ws_rev1 = ws_create["workstream"]["revision"].as_str().unwrap().to_string();

    assert_bad_if_match_matrix(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/workstreams/manage",
        &json!({ "action": "update", "slug": "api-latency", "goal": "Mutated" }),
        &ws_rev1,
        label,
    )
    .await;
    assert_eq!(
        store.get_workstream_by_id_or_slug("api-latency").unwrap().unwrap().goal,
        "Initial goal"
    );

    // Matching quoted If-Match + body expected_revision MUST succeed
    let quoted_rev1 = format!("\"{ws_rev1}\"");
    let (st, ws_upd1) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "api-latency",
            "goal": "Goal v2",
            "expected_revision": ws_rev1
        })),
        &[("If-Match", quoted_rev1.as_str())],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] ws matching If-Match+body: {ws_upd1}");
    let ws_rev2 = ws_upd1["workstream"]["revision"].as_str().unwrap().to_string();
    assert_ne!(ws_rev1, ws_rev2);

    // Bare header-only If-Match (no body expected_revision) MUST succeed
    let (st, ws_upd2) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "api-latency", "goal": "Goal v3" })),
        &[("If-Match", ws_rev2.as_str())],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] ws bare header-only If-Match: {ws_upd2}");
    let ws_rev3 = ws_upd2["workstream"]["revision"].as_str().unwrap().to_string();
    assert_ne!(ws_rev2, ws_rev3);

    // Quoted header-only If-Match (no body expected_revision) MUST also succeed
    let quoted_rev3 = format!("\"{ws_rev3}\"");
    let (st, ws_upd3) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "api-latency", "goal": "Goal v4" })),
        &[("If-Match", quoted_rev3.as_str())],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] ws quoted header-only If-Match: {ws_upd3}");
    assert_eq!(
        store.get_workstream_by_id_or_slug("api-latency").unwrap().unwrap().goal,
        "Goal v4"
    );

    // B. Todo WritePrecondition matrix + unblock clearing blocker_reason
    let (st, td_create) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "workstream": "api-latency",
            "title": "Benchmark ledger",
            "status": "blocked",
            "blocker_reason": "Waiting on profile"
        })),
        &[(HEADER_SCOPE, "project:demo-lab")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] todo create: {td_create}");
    let td_id = td_create["todo"]["id"].as_str().unwrap().to_string();
    let td_rev1 = td_create["todo"]["revision"].as_str().unwrap().to_string();
    assert_eq!(td_create["todo"]["blocker_reason"], "Waiting on profile");

    assert_bad_if_match_matrix(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/todos/manage",
        &json!({ "action": "update", "id": td_id, "title": "Updated" }),
        &td_rev1,
        label,
    )
    .await;

    let (st, td_unblock) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "update",
            "id": td_id,
            "status": "doing",
            "expected_revision": td_rev1
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] todo unblock: {td_unblock}");
    assert_eq!(td_unblock["todo"]["blocker_reason"], "");
    let td_rev2 = td_unblock["todo"]["revision"].as_str().unwrap().to_string();
    assert_ne!(td_rev2, td_rev1);

    let (st, td_hdr_ok) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "update",
            "id": td_id,
            "title": "Benchmark ledger v2"
        })),
        &[("If-Match", &format!("\"{td_rev2}\""))],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] todo header-only quoted If-Match: {td_hdr_ok}");
    assert_eq!(td_hdr_ok["todo"]["title"], "Benchmark ledger v2");
    assert_ne!(td_hdr_ok["todo"]["revision"].as_str().unwrap(), td_rev2);

    // C. Memory & Daily Note CreateOnly "" -> duplicate CreateOnly "" (409) -> full If-Match matrix -> valid quoted If-Match (200)
    let (st, mem_c) = call_router(
        &app,
        tcp_tok,
        Method::PUT,
        "/api/v1/memories/demo.matrix-rule",
        Some(json!({
            "title": "Matrix Rule",
            "body": "Initial body",
            "scope_id": "project:demo-lab",
            "expected_revision": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] memory CreateOnly: {mem_c}");
    let mem_rev1 = mem_c["revision"].as_str().unwrap().to_string();
    let (st, mem_dup) = call_router(
        &app,
        tcp_tok,
        Method::PUT,
        "/api/v1/memories/demo.matrix-rule",
        Some(json!({
            "title": "Duplicate",
            "body": "Should fail CreateOnly",
            "scope_id": "project:demo-lab",
            "expected_revision": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "[{label}] memory duplicate CreateOnly: {mem_dup}");
    assert_eq!(mem_dup["error"], "revision_conflict");
    assert_eq!(mem_dup["actual"], mem_rev1);

    assert_bad_if_match_matrix(
        &app,
        tcp_tok,
        Method::PUT,
        "/api/v1/memories/demo.matrix-rule",
        &json!({ "title": "Matrix Rule Bad", "body": "Bad", "scope_id": "project:demo-lab" }),
        &mem_rev1,
        label,
    )
    .await;
    let quoted_mem1 = format!("\"{mem_rev1}\"");
    let (st, mem_ok) = call_router(
        &app,
        tcp_tok,
        Method::PUT,
        "/api/v1/memories/demo.matrix-rule",
        Some(json!({ "title": "Matrix Rule v2", "body": "Updated body", "scope_id": "project:demo-lab" })),
        &[("If-Match", quoted_mem1.as_str())],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] memory quoted header-only If-Match: {mem_ok}");

    let (st, day_c) = call_router(
        &app,
        tcp_tok,
        Method::PUT,
        "/api/v1/daily/2026-01-18",
        Some(json!({
            "headline": "Day 1",
            "summary": "Initial",
            "user_notes": "Clean",
            "tags": ["ops"],
            "expected_revision": ""
        })),
        &[(HEADER_SCOPE, "project:demo-lab")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] daily CreateOnly: {day_c}");
    let day_rev1 = day_c["note"]["revision"].as_str().unwrap().to_string();
    assert_bad_if_match_matrix(
        &app,
        tcp_tok,
        Method::PUT,
        "/api/v1/daily/2026-01-18",
        &json!({ "headline": "Day 1 v2", "summary": "s", "user_notes": "n", "tags": [] }),
        &day_rev1,
        label,
    )
    .await;
    let quoted_day1 = format!("\"{day_rev1}\"");
    let (st, day_ok) = call_router(
        &app,
        tcp_tok,
        Method::PUT,
        "/api/v1/daily/2026-01-18",
        Some(json!({ "headline": "Day 1 v2", "summary": "s2", "user_notes": "n2", "tags": ["ops"] })),
        &[("If-Match", quoted_day1.as_str())],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] daily quoted header-only If-Match: {day_ok}");

    // D. Query save_recipe CreateOnly "" + full If-Match matrix + valid quoted If-Match
    let (st, rcp_c) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "save_recipe",
            "uri": "recipe://local/matrix_slo",
            "title": "Matrix SLO",
            "tier": "sql_view",
            "body": "SELECT 1 AS p99_ms",
            "expected_revision": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] recipe CreateOnly: {rcp_c}");
    let rcp_rev1 = rcp_c["revision"].as_str().unwrap().to_string();
    assert_bad_if_match_matrix(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/query",
        &json!({
            "action": "save_recipe",
            "uri": "recipe://local/matrix_slo",
            "title": "Matrix SLO v2",
            "tier": "sql_view",
            "body": "SELECT 2 AS p99_ms"
        }),
        &rcp_rev1,
        label,
    )
    .await;
    let quoted_rcp1 = format!("\"{rcp_rev1}\"");
    let (st, rcp_ok) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "save_recipe",
            "uri": "recipe://local/matrix_slo",
            "title": "Matrix SLO v2",
            "tier": "sql_view",
            "body": "SELECT 2 AS p99_ms"
        })),
        &[("If-Match", quoted_rcp1.as_str())],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] recipe quoted header-only If-Match: {rcp_ok}");

    // E. Skill save expected_revision CAS check BEFORE filesystem/store side effects:
    //    host auto-scan exposure (.claude/skills/matrix-skill) + detach_host=true MUST remain intact and
    //    cache/skills/matrix-skill unmaterialized on stale CAS rejection, then succeed & detach on matching If-Match.
    let skill_dir = dir.path().join(".claude/skills/matrix-skill");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: matrix-skill\ndescription: Matrix CAS v1\n---\n\n# Matrix Skill\nUse bounded retries.\n",
    )
    .unwrap();
    let (st, sk_c) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": skill_dir.to_str().unwrap(),
            "detach_host": false,
            "expected_revision": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] skill CreateOnly: {sk_c}");
    let sk_uri = sk_c["uri"].as_str().unwrap().to_string();
    let sk_asset_v1 = store.get_asset(&sk_uri).unwrap().unwrap();
    let sk_rev1 = sk_asset_v1.revision.clone();
    let cache_skill_dir = dir.path().join("cache/skills/matrix-skill");
    assert!(skill_dir.exists(), "[{label}] host skill dir must remain before detach");
    assert!(!cache_skill_dir.exists(), "[{label}] cache skill dir must not exist before detach");

    // Mutate SKILL.md on disk before submitting stale revision with detach_host=true ->
    // CAS rejection MUST leave store, host exposure, and cache/skills untouched!
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: matrix-skill\ndescription: Matrix CAS v2\n---\n\n# Matrix Skill v2\nChanged body.\n",
    )
    .unwrap();
    assert_bad_if_match_matrix(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/skills/manage",
        &json!({
            "action": "save",
            "path": skill_dir.to_str().unwrap(),
            "detach_host": true
        }),
        &sk_rev1,
        label,
    )
    .await;
    let sk_asset_after = store.get_asset(&sk_uri).unwrap().unwrap();
    assert_eq!(sk_asset_after.revision, sk_rev1);
    assert_eq!(sk_asset_after.description, "Matrix CAS v1");
    assert!(
        skill_dir.join("SKILL.md").exists(),
        "[{label}] stale skill CAS rejection must NOT detach host exposure"
    );
    assert!(
        !cache_skill_dir.exists(),
        "[{label}] stale skill CAS rejection must NOT materialize cache/skills"
    );

    // Positive control: matching header-only quoted If-Match + detach_host=true succeeds, updates store,
    // materializes cache/skills/matrix-skill, and detaches the host auto-scan exposure!
    let (st, sk_ok) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": skill_dir.to_str().unwrap(),
            "detach_host": true
        })),
        &[("If-Match", &format!("\"{sk_rev1}\""))],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] skill header-only quoted If-Match: {sk_ok}");
    let sk_asset_v2 = store.get_asset(&sk_uri).unwrap().unwrap();
    assert_ne!(sk_asset_v2.revision, sk_rev1);
    assert_eq!(sk_asset_v2.description, "Matrix CAS v2");
    assert!(
        cache_skill_dir.join("SKILL.md").exists(),
        "[{label}] positive skill save with detach_host=true must materialize cache/skills"
    );
    assert!(
        !skill_dir.exists(),
        "[{label}] positive skill save with detach_host=true must detach host exposure"
    );

    // F. Scope precedence: CWD-only control resolves project:team-alpha via resolve_read_scope_with_cwd_fallback,
    //    then X-Kernel-Scope overrides X-Kernel-Cwd on BOTH data/manage (CWD-fallback) and evals/manage.
    let cwd_repo = dir.path().join("repo-alpha");
    init_git_repo(&cwd_repo, &iso_home, "https://git.example.com/team-alpha/service.git");
    let cwd_str = cwd_repo.to_str().unwrap();

    for (uri, scope_id) in [
        ("data://shared/ops/alpha_cwd", "project:git.example.com/team-alpha/service"),
        ("data://shared/ops/beta_override", "project:beta-scope"),
    ] {
        let (st, put_resp) = call_router(
            &app,
            tcp_tok,
            Method::POST,
            "/api/v1/data/manage",
            Some(json!({
                "action": "put",
                "target": uri,
                "format": "csv",
                "content": "service,p99_ms\napi,25.0\n",
                "scope": scope_id
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK, "[{label}] seed data asset {uri}: {put_resp}");
    }

    // 1. CWD-only control: X-Kernel-Cwd derives project:git.example.com/team-alpha/service
    let (st, ls_cwd_only) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "ls", "target": "data://shared/ops/" })),
        &[(HEADER_CWD, cwd_str)],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] data ls cwd-only control: {ls_cwd_only}");
    let cwd_uris: BTreeSet<String> = ls_cwd_only["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["uri"].as_str().map(String::from))
        .collect();
    assert!(
        cwd_uris.contains("data://shared/ops/alpha_cwd")
            && !cwd_uris.contains("data://shared/ops/beta_override"),
        "[{label}] CWD-only control must resolve team-alpha and exclude beta-scope: {cwd_uris:?}"
    );

    // 2. X-Kernel-Scope overrides X-Kernel-Cwd on CWD-fallback endpoint
    let (st, ls_override) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "ls", "target": "data://shared/ops/" })),
        &[(HEADER_SCOPE, "project:beta-scope"), (HEADER_CWD, cwd_str)],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] data ls scope override: {ls_override}");
    let override_uris: BTreeSet<String> = ls_override["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["uri"].as_str().map(String::from))
        .collect();
    assert!(
        override_uris.contains("data://shared/ops/beta_override")
            && !override_uris.contains("data://shared/ops/alpha_cwd"),
        "[{label}] X-Kernel-Scope must override X-Kernel-Cwd: {override_uris:?}"
    );

    // 3. evals/manage scope override + alias validation + independent clear flags
    let (st, ev_rec) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "record",
            "case_id": "demo.matrix-eval",
            "question": "Is p99_ms under 80ms?",
            "answer": "NOMINAL",
            "tags": ["slo", "latency"],
            "source_memory_ids": ["demo.matrix-rule"]
        })),
        &[(HEADER_SCOPE, "project:demo-lab"), (HEADER_CWD, cwd_str)],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] eval record override: {ev_rec}");
    assert_eq!(ev_rec["eval_case"]["scope_id"], "project:demo-lab");

    // Conflicting scope + scope_id aliases on evals/manage MUST return 400
    let (st, ev_bad_scope) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "list",
            "scope": "project:demo-lab",
            "scope_id": "project:team-alpha"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "[{label}] conflicting scope+scope_id: {ev_bad_scope}");

    let (st, ev_same_scope) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "list",
            "scope": "project:demo-lab",
            "scope_id": "project:demo-lab"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] matching scope aliases: {ev_same_scope}");
    assert_eq!(ev_same_scope["total"], 1);

    // Legacy [] preserves both; independent clear_tags & clear_source_memory_ids clear ONLY their own field
    let (st, ev_preserve) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "update",
            "case_id": "demo.matrix-eval",
            "tags": [],
            "source_memory_ids": []
        })),
        &[(HEADER_SCOPE, "project:demo-lab")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] eval legacy [] preserve: {ev_preserve}");
    assert_eq!(ev_preserve["eval_case"]["tags"], json!(["slo", "latency"]));
    assert_eq!(
        ev_preserve["eval_case"]["evidence"]["source_memory_ids"],
        json!(["demo.matrix-rule"])
    );

    let (st, ev_clear_tags) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "update",
            "case_id": "demo.matrix-eval",
            "clear_tags": true
        })),
        &[(HEADER_SCOPE, "project:demo-lab")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] eval clear_tags only: {ev_clear_tags}");
    assert_eq!(ev_clear_tags["eval_case"]["tags"], json!([]));
    assert_eq!(
        ev_clear_tags["eval_case"]["evidence"]["source_memory_ids"],
        json!(["demo.matrix-rule"]),
        "clear_tags must NOT wipe source_memory_ids"
    );

    let (st, ev_restore_tags) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "update",
            "case_id": "demo.matrix-eval",
            "tags": ["kept"]
        })),
        &[(HEADER_SCOPE, "project:demo-lab")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] eval restore tags: {ev_restore_tags}");
    assert_eq!(ev_restore_tags["eval_case"]["tags"], json!(["kept"]));
    assert_eq!(
        ev_restore_tags["eval_case"]["evidence"]["source_memory_ids"],
        json!(["demo.matrix-rule"])
    );

    let (st, ev_clear_mems) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "update",
            "case_id": "demo.matrix-eval",
            "clear_source_memory_ids": true
        })),
        &[(HEADER_SCOPE, "project:demo-lab")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] eval clear_source_memory_ids only: {ev_clear_mems}");
    assert_eq!(
        ev_clear_mems["eval_case"]["tags"],
        json!(["kept"]),
        "clear_source_memory_ids must NOT wipe existing tags"
    );
    assert_eq!(ev_clear_mems["eval_case"]["evidence"]["source_memory_ids"], json!([]));

    // G. merge_single_classify_item combinations across BOTH REST & /manage under constant scope + out-of-scope sentinel for tree
    let csv_file = dir.path().join("classify_matrix.csv");
    fs::write(&csv_file, "service,p99_ms\napi,25.0\n").unwrap();
    let other_csv = dir.path().join("other_scope.csv");
    fs::write(&other_csv, "service,p99_ms\nother,50.0\n").unwrap();

    let (st, reg) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": csv_file.to_str().unwrap(),
            "uri": "asset://demo-lab/classify_matrix",
            "title": "Classify Matrix",
            "virtual_path": "Ops/Raw"
        })),
        &[(HEADER_SCOPE, "project:demo-lab")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] register asset: {reg}");
    let ast_id = reg["asset_id"].as_str().unwrap().to_string();

    let (st, reg_other) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": other_csv.to_str().unwrap(),
            "uri": "asset://team-alpha/other_scope",
            "title": "Other Scope Sentinel",
            "virtual_path": "Ops/Other"
        })),
        &[(HEADER_SCOPE, "project:team-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] register out-of-scope sentinel: {reg_other}");

    let demo_hdrs = [(HEADER_SCOPE, "project:demo-lab")];
    for (endpoint, extra_action) in [
        ("/api/v1/assets/classify", None),
        ("/api/v1/assets/manage", Some("classify")),
    ] {
        let mut combine_body = json!({
            "items": [{ "asset_id": ast_id, "virtual_path": "Ops/A" }],
            "uri": "asset://demo-lab/classify_matrix",
            "virtual_path": "Ops/B"
        });
        if let Some(a) = extra_action {
            combine_body["action"] = json!(a);
        }
        let (st, r) = call_router(&app, tcp_tok, Method::POST, endpoint, Some(combine_body), &demo_hdrs).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "[{label}] {endpoint} items+singleton: {r}");

        let mut blank_id = json!({ "asset_id": "   ", "uri": "  ", "virtual_path": "Ops/B" });
        if let Some(a) = extra_action {
            blank_id["action"] = json!(a);
        }
        let (st, r) = call_router(&app, tcp_tok, Method::POST, endpoint, Some(blank_id), &demo_hdrs).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "[{label}] {endpoint} blank id/uri: {r}");

        let mut missing_vp = json!({ "uri": "asset://demo-lab/classify_matrix" });
        if let Some(a) = extra_action {
            missing_vp["action"] = json!(a);
        }
        let (st, r) = call_router(&app, tcp_tok, Method::POST, endpoint, Some(missing_vp), &demo_hdrs).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "[{label}] {endpoint} missing vp: {r}");

        let target_vp = if extra_action.is_some() { "Ops/ManageUri" } else { "Ops/RestUri" };
        let mut ok_uri = json!({ "uri": "asset://demo-lab/classify_matrix", "virtual_path": target_vp });
        if let Some(a) = extra_action {
            ok_uri["action"] = json!(a);
        }
        let (st, r) = call_router(&app, tcp_tok, Method::POST, endpoint, Some(ok_uri), &demo_hdrs).await;
        assert_eq!(st, StatusCode::OK, "[{label}] {endpoint} singleton uri ok: {r}");
        assert_eq!(r["updated_count"], 1);
        assert_eq!(
            store.get_asset(&ast_id).unwrap().unwrap().descriptor.virtual_path,
            target_vp
        );
    }

    // H. REST vs /manage parity for assets/tree: exact in-scope count==1 & excludes project:team-alpha sentinel
    let (st_rest, tree_rest) = call_router(
        &app,
        tcp_tok,
        Method::GET,
        "/api/v1/assets/tree?scope=project:demo-lab",
        None,
        &[],
    )
    .await;
    let (st_mgr, tree_mgr) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "tree", "scope_id": "project:demo-lab" })),
        &[],
    )
    .await;
    assert_eq!(st_rest, StatusCode::OK);
    assert_eq!(st_mgr, StatusCode::OK);
    assert_eq!(tree_rest["total_assets"], 1, "[{label}] rest tree must include only project:demo-lab: {tree_rest}");
    assert_eq!(tree_mgr["total_assets"], 1, "[{label}] manage tree must include only project:demo-lab: {tree_mgr}");
    assert_eq!(tree_rest["root"], tree_mgr["root"]);
    assert_eq!(tree_rest["folders"], tree_mgr["folders"]);
    let tree_json = tree_rest["root"].to_string();
    let folders_json = tree_rest["folders"].to_string();
    assert!(tree_json.contains("ManageUri"), "expected classified folder in tree: {tree_json}");
    assert!(!tree_json.contains("Other Scope Sentinel"), "out-of-scope sentinel leaked into tree: {tree_json}");
    assert!(!folders_json.contains("Other"), "out-of-scope folder leaked into folders: {folders_json}");

    // I. Scoped list_recipes isolation & archive-batch body expected_revision rejection
    for (uri, scope_id) in [
        ("recipe://local/alpha_sql", "project:team-alpha"),
        ("recipe://local/beta_sql", "project:beta-scope"),
    ] {
        let (st, saved) = call_router(
            &app,
            tcp_tok,
            Method::POST,
            "/api/v1/query",
            Some(json!({
                "action": "save_recipe",
                "uri": uri,
                "title": uri,
                "tier": "sql_view",
                "body": "SELECT 1 AS v"
            })),
            &[(HEADER_SCOPE, scope_id)],
        )
        .await;
        assert_eq!(st, StatusCode::OK, "[{label}] save scoped recipe {uri}: {saved}");
    }
    let (st, beta_recipes) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "list_recipes" })),
        &[(HEADER_SCOPE, "project:beta-scope")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] scoped list_recipes: {beta_recipes}");
    let beta_uris: BTreeSet<String> = beta_recipes["recipes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["uri"].as_str().map(String::from))
        .collect();
    assert!(
        beta_uris.contains("recipe://local/beta_sql") && !beta_uris.contains("recipe://local/alpha_sql"),
        "[{label}] scoped list_recipes leaked another project's recipe: {beta_uris:?}"
    );
    let (st, all_recipes) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "list_recipes", "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] all list_recipes: {all_recipes}");
    let all_uris: BTreeSet<String> = all_recipes["recipes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["uri"].as_str().map(String::from))
        .collect();
    assert!(
        all_uris.contains("recipe://local/beta_sql") && all_uris.contains("recipe://local/alpha_sql"),
        "[{label}] unscoped list_recipes missing expected recipes: {all_uris:?}"
    );

    let (st, cap_lrn) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({ "summary": "Avoid silent CAS bypass on batch archive", "learning_type": "correction" })),
        &[(HEADER_SCOPE, "project:demo-lab")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "[{label}] capture learning: {cap_lrn}");
    let lrn_id = cap_lrn["id"].as_str().unwrap().to_string();

    let (st, bad_batch_body) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/learnings/archive-batch",
        Some(json!({ "ids": [lrn_id], "expected_revision": "stale" })),
        &[],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::BAD_REQUEST,
        "[{label}] archive-batch must reject body expected_revision: {bad_batch_body}"
    );
    let (st, bad_batch_hdr) = call_router(
        &app,
        tcp_tok,
        Method::POST,
        "/api/v1/learnings/archive-batch",
        Some(json!({ "ids": [lrn_id] })),
        &[("If-Match", "\"stale\"")],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::BAD_REQUEST,
        "[{label}] archive-batch must reject If-Match header: {bad_batch_hdr}"
    );
    assert_eq!(
        store.get_learning(&lrn_id).unwrap().unwrap().status,
        "inbox",
        "[{label}] rejected archive-batch must leave learning in inbox"
    );
}

#[tokio::test]
async fn wave_d_post_refactor_differential_contract_matrix_tcp_and_uds() {
    run_post_refactor_contract_matrix(false).await;
    run_post_refactor_contract_matrix(true).await;
}

#[tokio::test]
async fn wave_d_db_error_500_propagation_for_classify_scope_and_view_read_actions() {
    // 1. resolve_classify_write_scope DB failure when session lookup hits broken sessions table -> 500
    {
        let dir = tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let state = AppState::new(store, 0).unwrap();
        let app = build_router(state, false);

        let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute_batch("DROP TABLE sessions;").unwrap();
        drop(conn);

        let (st, resp) = call_json(
            &app,
            Method::POST,
            "/api/v1/assets/classify",
            Some(json!({ "rename_folder": { "from": "Ops", "to": "Ops2" } })),
            &[(HEADER_SESSION_ID, "sess_broken_db")],
        )
        .await;
        assert_eq!(
            st,
            StatusCode::INTERNAL_SERVER_ERROR,
            "resolve_classify_write_scope DB error must return 500, got {st}: {resp}"
        );
    }

    // 2. view_handlers/read_actions DB failure on scaffold (DROP TABLE assets) -> 500
    {
        let dir = tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let state = AppState::new(store, 0).unwrap();
        let app = build_router(state, false);

        let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute_batch("DROP TABLE assets;").unwrap();
        drop(conn);

        let (st, resp) = call_json(
            &app,
            Method::POST,
            "/api/v1/views/manage",
            Some(json!({
                "action": "scaffold",
                "target": "data://shared/ops/service_metrics"
            })),
            &[],
        )
        .await;
        assert_eq!(
            st,
            StatusCode::INTERNAL_SERVER_ERROR,
            "view_handlers scaffold DB error must return 500, got {st}: {resp}"
        );
    }

    // 3. view_handlers/read_actions DB failure on list (DROP TABLE recipes) -> 500
    {
        let dir = tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let state = AppState::new(store, 0).unwrap();
        let app = build_router(state, false);

        let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute_batch("DROP TABLE recipes;").unwrap();
        drop(conn);

        let (st, resp) = call_json(
            &app,
            Method::POST,
            "/api/v1/views/manage",
            Some(json!({ "action": "list" })),
            &[],
        )
        .await;
        assert_eq!(
            st,
            StatusCode::INTERNAL_SERVER_ERROR,
            "view_handlers list DB error must return 500, got {st}: {resp}"
        );
    }
}

#[test]
fn wave_d_golden_v021_baseline_fts_locate_and_encrypted_sync_roundtrip() {
    let fixture_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/v021_golden_baseline");
    let tmp = tempdir().unwrap();
    let iso_home = tmp.path().join("iso_home");
    fs::create_dir_all(&iso_home).unwrap();

    // 1. Warm reopen vs cold rebuild FTS5 `WhiteBoxRetriever::locate` parity (including scopes=["memories"] gate!)
    let warm_dir = tmp.path().join("warm");
    let cold_dir = tmp.path().join("cold");
    materialize_golden_v021_home(&fixture_root, &warm_dir);
    materialize_golden_v021_home(&fixture_root, &cold_dir);
    drop(Store::open(&warm_dir).unwrap());

    let warm_store = Arc::new(Store::open(&warm_dir).unwrap());
    let cold_store = Arc::new(Store::open(&cold_dir).unwrap());

    let req_all = LocateRequest {
        query: Some("canary".into()),
        scopes: vec!["all".into()],
        ..Default::default()
    };
    let warm_all = WhiteBoxRetriever::new(&warm_store).locate(req_all.clone()).unwrap();
    let cold_all = WhiteBoxRetriever::new(&cold_store).locate(req_all).unwrap();
    assert_eq!(warm_all.hits.len(), 1);
    assert_eq!(cold_all.hits.len(), 1);
    assert_eq!(warm_all.hits[0].key, "demo-lab.cache-rollout");
    assert_eq!(warm_all.hits[0].key, cold_all.hits[0].key);
    let warm_ev_ids: Vec<&str> = warm_all.related_evidence.iter().map(|e| e.id.as_str()).collect();
    let cold_ev_ids: Vec<&str> = cold_all.related_evidence.iter().map(|e| e.id.as_str()).collect();
    assert!(!warm_ev_ids.is_empty(), "expected non-empty cross-entity hits for 'canary'");
    assert_eq!(warm_ev_ids, cold_ev_ids, "warm vs cold cross-entity locate parity");

    // Positive control: unrestricted "Benchmark" finds tod_golden_1 in related_evidence;
    // then `scopes: ["memories"]` MUST suppress cross-entity auto-leak!
    let bench_all = WhiteBoxRetriever::new(&warm_store)
        .locate(LocateRequest {
            query: Some("Benchmark".into()),
            scopes: vec!["all".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(
        bench_all.related_evidence.iter().any(|e| e.id == "tod_golden_1"),
        "positive control: unrestricted 'Benchmark' must match tod_golden_1"
    );
    let mem_only = WhiteBoxRetriever::new(&warm_store)
        .locate(LocateRequest {
            query: Some("Benchmark".into()),
            scopes: vec!["memories".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(mem_only.hits.is_empty());
    assert!(
        mem_only.related_evidence.is_empty(),
        "scopes=[\"memories\"] must not auto-leak cross-entity hits"
    );

    // 2. Encrypted multi-device Sync roundtrip: push frozen v0.2.1 Golden Baseline -> reject wrong key ->
    //    bootstrap empty replica with right key -> propagate distinct post-compaction tail op!
    let bare_repo = tmp.path().join("remote.git");
    fs::create_dir_all(&bare_repo).unwrap();
    assert!(clean_git_cmd(&bare_repo, &iso_home)
        .args(["init", "--bare", "-q"])
        .status()
        .unwrap()
        .success());

    let sync_key_path = tmp.path().join("shared.sync.key");
    let wrong_key_path = tmp.path().join("wrong.sync.key");
    write_key_file(&sync_key_path, &[0x42u8; 32], true).unwrap();
    write_key_file(&wrong_key_path, &[0x99u8; 32], true).unwrap();

    let mk_sync_cfg = |key_p: &Path| SyncConfig {
        enabled: true,
        backend: "git".into(),
        interval_secs: 60,
        encryption: SyncEncryptionMode::XChaCha20Poly1305,
        key_file: key_p.to_string_lossy().to_string().into(),
        git: GitSyncConfig {
            url: bare_repo.to_string_lossy().to_string(),
            branch: "main".into(),
            author_name: "Demo Lab".into(),
            author_email: "ops@example.com".into(),
            max_segment_mb: 10,
        },
        ..SyncConfig::default()
    };

    let sync_cfg = mk_sync_cfg(&sync_key_path);
    let src_engine = SyncEngine::new(warm_store.clone(), sync_cfg.clone());
    let compact_rep = src_engine.compact_once(false, false).unwrap();
    assert!(
        compact_rep.chunks_uploaded >= 1,
        "expected encrypted golden baseline snapshot upload: {compact_rep:?}"
    );

    // Wrong key MUST fail to pull encrypted golden baseline and leave replica unpopulated
    let bad_rep_dir = tmp.path().join("replica_wrong_key");
    let bad_rep_store = Arc::new(Store::open(&bad_rep_dir).unwrap());
    let bad_engine = SyncEngine::new(bad_rep_store.clone(), mk_sync_cfg(&wrong_key_path));
    assert!(
        bad_engine.sync_once(false).is_err(),
        "wrong XChaCha20-Poly1305 key must fail pulling encrypted golden baseline"
    );
    assert!(
        bad_rep_store.get_memory("demo-lab.cache-rollout").unwrap().is_none(),
        "wrong-key sync must not import protected memories"
    );
    assert!(
        bad_rep_store.get_workstream_by_id_or_slug("ws_golden_api").unwrap().is_none(),
        "wrong-key sync must not import protected workstreams"
    );

    // Correct key bootstraps snapshot cleanly into empty replica
    let replica_dir = tmp.path().join("replica_b");
    let replica_store = Arc::new(Store::open(&replica_dir).unwrap());
    let dst_engine = SyncEngine::new(replica_store.clone(), sync_cfg);
    let pull_rep = dst_engine.sync_once(false).unwrap();
    assert!(
        pull_rep.snapshot_bootstrapped,
        "expected empty replica to bootstrap encrypted golden snapshot: {pull_rep:?}"
    );
    assert!(replica_store.doctor_verify().unwrap().ok);

    // Commit a distinct post-compaction tail op on source -> push segment -> pull segment into replica
    warm_store
        .commit_ops(
            ActorRef {
                kind: "agent".into(),
                client: "wave-d".into(),
                session_id: None,
            },
            Some("project:demo-lab"),
            vec![OpPayload::TodoUpsert {
                id: "tod_golden_post_sync".into(),
                workstream_id: Some("ws_golden_api".into()),
                title: "Post-compaction synced tail todo".into(),
                description: "Verifies incremental encrypted tail propagation".into(),
                status: "next".into(),
                priority: 1,
                due_at: None,
                source: "user".into(),
                blocker_reason: String::new(),
                tags: vec!["sync".into()],
                attachments: vec![],
                timestamp: "2026-01-15T10:30:00Z".into(),
            }],
        )
        .unwrap();
    let tail_push = src_engine.sync_once(true).unwrap();
    assert!(tail_push.pushed_segments >= 1, "expected incremental tail push: {tail_push:?}");
    assert!(
        bad_engine.sync_once(false).is_err(),
        "wrong key must also fail after incremental encrypted tail push"
    );
    assert!(
        bad_rep_store.get_todo("tod_golden_post_sync").unwrap().is_none(),
        "wrong-key sync must not import post-compaction incremental tail todo"
    );
    let tail_pull = dst_engine.sync_once(false).unwrap();
    assert!(tail_pull.pulled_segments >= 1, "expected incremental tail pull: {tail_pull:?}");
    assert!(replica_store.get_todo("tod_golden_post_sync").unwrap().is_some());

    let src_conn = Connection::open(warm_dir.join("cache/index.db")).unwrap();
    let dst_conn = Connection::open(replica_dir.join("cache/index.db")).unwrap();
    let diffs = diff_control_plane_state(&src_conn, &dst_conn, false).unwrap();
    assert!(
        diffs.is_empty(),
        "replica pulled from encrypted golden baseline + tail diverged: {diffs:?}"
    );

    let rep_loc = WhiteBoxRetriever::new(&replica_store)
        .locate(LocateRequest {
            query: Some("canary".into()),
            scopes: vec!["all".into()],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rep_loc.hits.len(), 1);
    assert_eq!(rep_loc.hits[0].key, "demo-lab.cache-rollout");
}

#[tokio::test]
async fn stage_b_cross_scope_folder_rename_unified_materialize_conflict_and_scoped_transcripts() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("config.toml"), "scope_mode = \"unified\"\n").unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // 1. Folder rename under scope_mode="unified" with X-Kernel-Scope MUST stay exact to active scope
    for (name, uri, scope) in [
        ("alpha.csv", "asset://team-alpha/u_alpha", "project:team-alpha"),
        ("beta.csv", "asset://beta-scope/u_beta", "project:beta-scope"),
    ] {
        let f = dir.path().join(name);
        fs::write(&f, "k,v\n1,2\n").unwrap();
        let (st, r) = call_json(
            &app,
            Method::POST,
            "/api/v1/assets/register",
            Some(json!({
                "source_url": f.to_str().unwrap(),
                "uri": uri,
                "title": name,
                "virtual_path": "Ops"
            })),
            &[(HEADER_SCOPE, scope)],
        )
        .await;
        assert_eq!(st, StatusCode::OK, "register {uri}: {r}");
    }
    let (st, ren) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({ "rename_folder": { "from": "Ops", "to": "Done" } })),
        &[(HEADER_SCOPE, "project:beta-scope")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "unified rename_folder: {ren}");
    assert_eq!(ren["updated_count"], 1);
    assert_eq!(
        store.get_asset("asset://beta-scope/u_beta").unwrap().unwrap().descriptor.virtual_path,
        "Done"
    );
    assert_eq!(
        store.get_asset("asset://team-alpha/u_alpha").unwrap().unwrap().descriptor.virtual_path,
        "Ops",
        "unified folder rename must NOT modify another project's folder"
    );
    // Explicit "default" / "layered" scope_id keywords under unified mode must STILL stay exact to X-Kernel-Scope
    for kw in ["default", "layered"] {
        let (st, kw_ren) = call_json(
            &app,
            Method::POST,
            "/api/v1/assets/classify",
            Some(json!({ "rename_folder": { "from": "Ops", "to": "Leaked" }, "scope_id": kw })),
            &[(HEADER_SCOPE, "project:beta-scope")],
        )
        .await;
        assert_eq!(st, StatusCode::OK, "unified keyword {kw} rename: {kw_ren}");
        assert_eq!(kw_ren["updated_count"], 0);
        assert_eq!(
            store.get_asset("asset://team-alpha/u_alpha").unwrap().unwrap().descriptor.virtual_path,
            "Ops",
            "unified keyword {kw} must NOT rename another project's folder"
        );
    }

    // 2. SQL Studio materialize with colliding default URI across projects MUST return 409 Conflict
    let (st, mat_a) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "materialize", "sql": "SELECT 1 AS n" })),
        &[(HEADER_SCOPE, "project:team-alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "materialize alpha: {mat_a}");
    let (st, mat_b) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "materialize", "sql": "SELECT 2 AS n" })),
        &[(HEADER_SCOPE, "project:beta-scope")],
    )
    .await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "cross-project materialize URI collision must fail with 409 Conflict: {mat_b}"
    );
    assert_eq!(
        store
            .get_asset_by_uri("dataset://crystallized/crystallized_dataset")
            .unwrap()
            .unwrap()
            .scope_id,
        "project:team-alpha"
    );

    // 3. Conversations list & search MUST isolate scopes under default layered scope_mode
    let ldir = tempdir().unwrap();
    let lstore = Arc::new(Store::open(ldir.path()).unwrap());
    let lapp = build_router(AppState::new(lstore, 0).unwrap(), false);
    let mut ws_ids = Vec::new();
    for (slug, scope) in [
        ("alpha-conv", "project:team-alpha"),
        ("beta-conv", "project:team-beta"),
    ] {
        let (st, w) = call_json(
            &lapp,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "create", "slug": slug, "title": slug })),
            &[(HEADER_SCOPE, scope)],
        )
        .await;
        assert_eq!(st, StatusCode::OK, "create ws {slug}: {w}");
        ws_ids.push(w["workstream"]["id"].as_str().unwrap().to_string());
    }
    let tr_a = ldir.path().join("tr_alpha.jsonl");
    let tr_b = ldir.path().join("tr_beta.jsonl");
    fs::write(
        &tr_a,
        "{\"role\":\"user\",\"timestamp\":\"2026-01-15T10:00:00Z\",\"content\":\"alpha_canary_marker_x99\"}\n{\"role\":\"assistant\",\"timestamp\":\"2026-01-15T10:00:05Z\",\"content\":\"alpha reply\"}\n",
    )
    .unwrap();
    fs::write(
        &tr_b,
        "{\"role\":\"user\",\"timestamp\":\"2026-01-15T10:01:00Z\",\"content\":\"beta_canary_marker_y88\"}\n{\"role\":\"assistant\",\"timestamp\":\"2026-01-15T10:01:05Z\",\"content\":\"beta reply\"}\n",
    )
    .unwrap();
    for (sid, path, ws_id) in [
        ("ses_alpha_1", &tr_a, &ws_ids[0]),
        ("ses_beta_1", &tr_b, &ws_ids[1]),
    ] {
        let (st, ing) = call_json(
            &lapp,
            Method::POST,
            "/api/v1/transcripts/ingest",
            Some(json!({
                "path": path.to_str().unwrap(),
                "host": "generic",
                "session_id": sid,
                "workstream_id": ws_id,
                "cwd": "/work/demo",
                "repo_root": "/work/demo"
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK, "ingest {sid}: {ing}");
        assert!(ing["new_turns"].as_u64().unwrap_or(0) >= 2, "expected turns ingested for {sid}: {ing}");
    }
    let (st, list_b) = call_json(
        &lapp,
        Method::GET,
        "/api/v1/transcripts?scope=project:team-beta",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "scoped list_transcripts: {list_b}");
    assert_eq!(list_b["total"], 1);
    assert_eq!(list_b["sessions"][0]["session_id"], "ses_beta_1");

    let (st, search_b) = call_json(
        &lapp,
        Method::POST,
        "/api/v1/transcripts/search",
        Some(json!({ "query": "alpha_canary_marker_x99" })),
        &[(HEADER_SCOPE, "project:team-beta")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "scoped search_transcripts: {search_b}");
    assert!(
        search_b["hits"].as_array().unwrap().is_empty(),
        "scoped transcript search leaked alpha hit into beta scope: {search_b}"
    );
    let (st, search_b_own) = call_json(
        &lapp,
        Method::POST,
        "/api/v1/transcripts/search",
        Some(json!({ "query": "beta_canary_marker_y88" })),
        &[(HEADER_SCOPE, "project:team-beta")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "scoped search_transcripts own: {search_b_own}");
    assert_eq!(search_b_own["hits"].as_array().unwrap().len(), 1);
}
