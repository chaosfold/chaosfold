use axum::http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::sync::Arc;
use crate::support::call_json;

#[tokio::test]
async fn todo_locate_exact_id_and_get_action_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);
    let hdrs: &[(&str, &str)] = &[];

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "checkout-api-perf",
            "title": "Checkout API Perf",
            "goal": "Speed up parallel profile lookups"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, created) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "checkout_api BatchFetch parallel read bottlenecks",
            "description": "Eliminate serial FetchProfile RPC across regions",
            "workstream_id": "checkout-api-perf",
            "priority": 1,
            "status": "open"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let todo_id = created["todo"]["id"].as_str().unwrap().to_string();
    assert!(todo_id.starts_with("tod_"));

    // 1. Exact ID lookup via POST /api/v1/todos/manage action=get (200 / 400 / 404)
    let (st, got) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "get", "id": todo_id })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(got["todo"]["id"], todo_id);
    assert_eq!(got["workstream_slug"], "checkout-api-perf");

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "get" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "get", "id": "tod_nonexistent_999" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 2. Global white-box locate finds exact `tod_*` ID under `all` and `todos` scopes
    let (st, loc_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": todo_id, "scopes": ["all"], "scope": "all" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let evs = loc_all["related_evidence"].as_array().unwrap();
    assert!(evs
        .iter()
        .any(|e| e["entity_type"] == "todo" && e["id"] == todo_id && e["workstream_slug"] == "checkout-api-perf"));

    let (st, loc_todos) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "checkout_api", "scopes": ["todos"], "scope": "all" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(loc_todos["related_evidence"].as_array().unwrap().len(), 1);
    assert_eq!(loc_todos["related_evidence"][0]["id"], todo_id);

    // 3. `list` with `status: "all"` returns open & done todos
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "update", "id": todo_id, "status": "done" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, all_list) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "list", "status": "all", "scope": "all" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(all_list["todos"].as_array().unwrap().len(), 1);
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn workstream_todo_lifecycle_cascade_scope_reopen_and_close_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);
    let hdrs: &[(&str, &str)] = &[];

    // 1. Create a workstream in project scope `project:acme/cascade`
    let (st, ws_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "cascade-stream",
            "title": "Cascade Stream",
            "goal": "Verify workstream-todo lifecycle cascades",
            "scope": "project:acme/cascade"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ws_id = ws_res["workstream"]["id"].as_str().unwrap().to_string();

    // 2. Create a linked todo WITHOUT explicit scope -> inherits workstream's scope_id!
    let (st, t1_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Inherited scope task",
            "workstream_id": "cascade-stream",
            "status": "open"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(t1_res["todo"]["scope_id"], "project:acme/cascade");
    assert_eq!(t1_res["reopened_workstream"], false);
    let t1_id = t1_res["todo"]["id"].as_str().unwrap().to_string();

    // 3. Create a 2nd linked todo with explicit scope override (`personal`) -> respected
    let (st, t2_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Explicit personal scope task",
            "workstream_id": ws_id,
            "scope": "personal",
            "status": "in_progress"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(t2_res["todo"]["scope_id"], "personal");

    // 4. Reject passing BOTH `complete_open_todos` and `cancel_open_todos`
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "cascade-stream",
            "status": "completed",
            "complete_open_todos": true,
            "cancel_open_todos": true
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 5. Close workstream WITHOUT cascade -> emits remaining open todo warning
    let (st, close_warn) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "cascade-stream",
            "status": "completed"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(close_warn["completed_todos_count"], 0);
    assert_eq!(close_warn["cancelled_todos_count"], 0);
    assert!(close_warn["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w.as_str().unwrap_or("").contains("2 open todo(s) remaining")));

    // 6. Creating a new open todo under a completed workstream auto-reopens the workstream!
    let (st, t3_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Follow-up task reopens stream",
            "workstream_id": "cascade-stream",
            "status": "open"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(t3_res["reopened_workstream"], true);
    assert_eq!(
        store.get_workstream_by_id_or_slug("cascade-stream").unwrap().unwrap().status,
        "active"
    );

    // 7. Close workstream WITH `complete_open_todos: true` -> atomically marks all 3 open todos done
    let (st, close_done) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "cascade-stream",
            "status": "completed",
            "complete_open_todos": true
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(close_done["completed_todos_count"], 3);
    assert_eq!(close_done["cancelled_todos_count"], 0);
    assert!(close_done["warnings"].as_array().unwrap().is_empty());
    assert_eq!(store.get_todo(&t1_id).unwrap().unwrap().status, "done");

    // 8. Updating a `done` todo back to `blocked` auto-reopens the closed workstream!
    let (st, reopen_todo) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "update",
            "id": t1_id,
            "status": "blocked",
            "blocker_reason": "Regression found"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(reopen_todo["reopened_workstream"], true);
    assert_eq!(
        store.get_workstream_by_id_or_slug("cascade-stream").unwrap().unwrap().status,
        "active"
    );

    // 9. Migrating workstream scope atomically cascades scope_id to ALL linked todos (open + done)
    let (st, mig_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "cascade-stream",
            "scope": "project:acme/migrated"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mig_res["migrated_todos_count"], 3);
    let migrated = store
        .list_todos(Some(&ws_id), None, 50, &kernel_core::scope::ScopeFilter::Exact { scope_id: "project:acme/migrated".into() })
        .unwrap();
    assert_eq!(migrated.len(), 3);

    // 10. Archiving with `cancel_open_todos: true` cancels ONLY the 1 open/blocked todo, preserving the 2 `done` todos
    let (st, arch_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "cascade-stream",
            "status": "archived",
            "cancel_open_todos": true
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(arch_res["cancelled_todos_count"], 1);
    assert_eq!(store.get_todo(&t1_id).unwrap().unwrap().status, "cancelled");

    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn entity_last_updated_timestamps_and_view_effective_freshness_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);
    let hdrs: &[(&str, &str)] = &[("X-Kernel-Scope", "project:acme/timestamps")];

    // 1. Workstream detail `updated_at` reflects latest child activity (todos / refs / timeline / views)
    let (st, ws_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ts-stream",
            "title": "Timestamp Stream"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ws_id = ws_res["workstream"]["id"].as_str().unwrap().to_string();
    let ws_initial_ts = ws_res["workstream"]["updated_at"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!ws_initial_ts.is_empty());

    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    let (st, todo_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Timestamped Todo",
            "workstream_id": ws_id
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let todo_ts = todo_res["todo"]["updated_at"].as_str().unwrap().to_string();
    assert!(todo_ts > ws_initial_ts);

    let (st, ws_detail) =
        call_json(&app, Method::GET, "/api/v1/workstreams/ts-stream", None, hdrs).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        ws_detail["workstream"]["updated_at"].as_str().unwrap() >= todo_ts.as_str(),
        "workstream detail updated_at must reflect latest child todo update"
    );

    // 2. Two views backed by two datasets: refreshing view_a's upstream dataset MUST advance
    //    view_a's effective updated_at in BOTH `view_manage ls` and `GET /api/v1/views/run`,
    //    and bubble view_a to the top of `ls` ahead of view_b.
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ts/alpha",
            "format": "csv",
            "content": "k,v\na,1\n"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ts/beta",
            "format": "csv",
            "content": "k,v\nb,2\n"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let make_spec = |title: &str, src: &str| {
        json!({
            "schema_v": 1,
            "title": title,
            "mount": "nav",
            "inputs": { "src": src },
            "blocks": [
                {
                    "id": "tbl",
                    "type": "data_table",
                    "query": "main",
                    "row_key": ["k"],
                    "columns": [
                        { "key": "k", "label": "Key" },
                        { "key": "v", "label": "Val" }
                    ]
                }
            ],
            "queries": {
                "main": { "sql": "SELECT k, v FROM src" }
            }
        })
    };

    let (st, va_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ts/view_a",
            "content": serde_json::to_string(&make_spec("View Alpha", "@shared/ts/alpha")).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "va_put={}", va_put);
    let va_initial_ts = va_put["snapshot"]["updated_at"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!va_initial_ts.is_empty());

    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    let (st, vb_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ts/view_b",
            "content": serde_json::to_string(&make_spec("View Beta", "@shared/ts/beta")).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "vb_put={}", vb_put);
    let vb_ts = vb_put["snapshot"]["updated_at"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(vb_ts > va_initial_ts);

    // Before updating alpha, view_b is newer than view_a
    let (st, ls_before) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "ls" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ls_before["items"][0]["uri"], "view://shared/ts/view_b");

    // Now update `@shared/ts/alpha` -> view_a effective updated_at advances and bubbles to index 0!
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    let (st, alpha_v2) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ts/alpha",
            "format": "csv",
            "content": "k,v\na,99\n"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let alpha_v2_ts = alpha_v2["updated_at"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| {
            store
                .get_asset("data://shared/ts/alpha")
                .unwrap()
                .unwrap()
                .updated_at
        });
    assert!(alpha_v2_ts > vb_ts);

    let (st, ls_after) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "ls" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ls_after["items"][0]["uri"], "view://shared/ts/view_a");
    assert_eq!(ls_after["items"][0]["updated_at"], alpha_v2_ts);

    let (st, run_va) = call_json(
        &app,
        Method::GET,
        "/api/v1/views/run?target=%40shared%2Fts%2Fview_a",
        None,
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(run_va["updated_at"], alpha_v2_ts);

    // 3. Assets and Skills also expose non-empty `updated_at`
    let (st, assets_res) = call_json(&app, Method::GET, "/api/v1/assets", None, hdrs).await;
    assert_eq!(st, StatusCode::OK);
    let assets_arr = assets_res["assets"].as_array().unwrap();
    assert!(!assets_arr.is_empty());
    assert!(assets_arr
        .iter()
        .all(|a| !a["updated_at"].as_str().unwrap_or("").is_empty()));

    let skill_dir = dir.path().join("ts-skill");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: ts-skill\ndescription: Skill timestamp check\n---\n\n# TS Skill\n",
    )
    .unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": skill_dir.to_string_lossy(),
            "title": "TS Skill"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, sk_inspect) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "inspect", "target": "ts-skill" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!sk_inspect["updated_at"].as_str().unwrap_or("").is_empty());

    assert!(store.doctor_verify().unwrap().ok);
}
