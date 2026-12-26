use axum::http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::sync::Arc;
use crate::support::call_json;

#[tokio::test]
async fn workstream_master_child_dag_readiness_inheritance_and_replayability_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);
    let hdrs: &[(&str, &str)] = &[
        ("X-Kernel-Scope", "project:acme/dag"),
        ("X-Session-Id", "ses_master_dag"),
    ];

    // 0. Empty store summary check (exercises empty-rows fast path)
    assert!(store
        .list_workstream_summaries(None, &kernel_core::scope::ScopeFilter::All)
        .unwrap()
        .is_empty());

    // 1. Create Master Workstream with redline caution and a high-level CAS Todo
    let (st, master_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "dag-master",
            "title": "Long-Horizon DAG Master",
            "goal": "Orchestrate diamond DAG W1/W2 -> W3 -> W4",
            "add_cautions": ["Never edit shared storage interfaces directly"]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let master_id = master_res["workstream"]["id"].as_str().unwrap().to_string();
    // Single root workstream with no children yet (exercises by_parent.is_empty() fast path)
    let root_only = store
        .list_workstream_summaries(None, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    assert_eq!(root_only.len(), 1);
    assert_eq!(root_only[0].child_workstreams_count, 0);

    let (st, pt_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Master CAS Node W1",
            "workstream_id": master_id,
            "status": "in_progress"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let pt_w1_id = pt_res["todo"]["id"].as_str().unwrap().to_string();

    // 2. Plan 4 child workstreams forming diamond DAG: (W1, W2) -> W3 -> W4
    //    `status: "planned"` MUST inherit Master's scope and MUST NOT hijack Master's session binding!
    let (st, w1_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "dag-w1",
            "title": "DAG W1",
            "status": "planned",
            "parent_workstream": "dag-master",
            "parent_todo_id": pt_w1_id,
            "decisions": ["Adopted zero-copy buffer"]
        })),
        &[("X-Session-Id", "ses_master_dag")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w1_res["workstream"]["scope_id"], "project:acme/dag");
    assert_eq!(w1_res["workstream"]["parent_workstream_id"], master_id);
    assert_eq!(w1_res["workstream"]["parent_todo_id"], pt_w1_id);
    // Master session MUST still be bound to dag-master!
    let (st, master_status) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(master_status["bound_workstream"]["slug"], "dag-master");

    let (st, w2_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "dag-w2",
            "title": "DAG W2",
            "status": "planned",
            "parent_workstream": "dag-master"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let w2_id = w2_res["workstream"]["id"].as_str().unwrap().to_string();

    let (st, w3_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "dag-w3",
            "title": "DAG W3 Diamond Merge",
            "status": "planned",
            "parent_workstream": "dag-master",
            "depends_on": ["dag-w1", "dag-w1", "dag-w2", ""]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let w3_id = w3_res["workstream"]["id"].as_str().unwrap().to_string();
    assert_eq!(w3_res["workstream"]["depends_on"].as_array().unwrap().len(), 2);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "dag-w4",
            "title": "DAG W4 Final",
            "status": "planned",
            "parent_workstream": "dag-master",
            "depends_on": ["dag-w3", "dag-w1"]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 3. Guardrails: max depth 1, no self-parent, no self-dep, missing refs, cycle rejection, missing parent_todo
    for bad_body in [
        json!({ "action": "update", "slug": "dag-master", "parent_workstream": "dag-master" }),
        json!({ "action": "create", "slug": "bad-p", "parent_workstream": "does-not-exist" }),
        json!({ "action": "create", "slug": "bad-depth", "parent_workstream": "dag-w1" }),
        json!({ "action": "update", "slug": "dag-master", "parent_workstream": "dag-w4" }),
        json!({ "action": "update", "slug": "dag-w1", "depends_on": ["dag-w1"] }),
        json!({ "action": "update", "slug": "dag-w1", "depends_on": ["ghost-dep"] }),
        json!({ "action": "update", "slug": "dag-w1", "depends_on": ["dag-w4"] }),
        json!({ "action": "update", "slug": "dag-w1", "parent_todo_id": "tod_missing" }),
    ] {
        let (st, _) = call_json(&app, Method::POST, "/api/v1/workstreams/manage", Some(bad_body), hdrs).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    // Also reject attaching a standalone stream as parent of a Master that already has children
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "other-root", "title": "Other Root" })),
        &[("X-Kernel-Scope", "project:acme/dag"), ("X-Session-Id", "ses_other")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-master", "parent_workstream": "other-root" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 4. Inspect DAG endpoint + action="dag" + missing 404/400
    let (st, _) = call_json(&app, Method::GET, "/api/v1/workstreams/no-such-ws/dag", None, hdrs).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "dag" })),
        &[("X-Session-Id", "ses_unbound_dag")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "dag", "slug": "no-such-ws" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, dag_http) = call_json(&app, Method::GET, "/api/v1/workstreams/dag-master/dag", None, hdrs).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dag_http["dag"]["waves"], json!([["dag-w1", "dag-w2"], ["dag-w3"], ["dag-w4"]]));
    assert_eq!(dag_http["dag"]["ready_to_launch"], json!(["dag-w1", "dag-w2"]));
    assert_eq!(dag_http["dag"]["counts"], json!({ "total": 4, "done": 0, "running": 0, "ready": 2, "waiting": 2 }));

    let (st, dag_act) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "dag", "slug": "dag-master" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dag_act["dag"]["edges"].as_array().unwrap().len(), 4);

    // Exercise write_ws_dag_provenance non-object normalization cleanly
    let mut non_obj = serde_json::Value::Null;
    kernel_core::models::write_ws_dag_provenance(&mut non_obj, Some("ws_p"), Some("tod_p"), &["ws_d".into()]);
    assert_eq!(kernel_core::models::extract_ws_parent_id(&non_obj).as_deref(), Some("ws_p"));

    // 4b. Unbound SessionStart & mid-session file-edit nudge in repo with Master + ready planned sub-streams
    let (st, ss_unbound) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses_wt_new",
            "cwd": "",
            "scope_id": "project:acme/dag"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ss_unbound_ctx = ss_unbound["inject_context"].as_str().unwrap();
    assert!(ss_unbound_ctx.contains("ready sub-streams: `dag-w1`, `dag-w2`"));
    assert!(ss_unbound_ctx.contains("--parent <master>"));

    let (st, post_wt) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "post_tool_use",
            "session_id": "ses_wt_new",
            "cwd": "/tmp/acme-wt",
            "scope_id": "project:acme/dag",
            "touched_target": "/tmp/acme-wt/src/lib.rs",
            "touch_kind": "mutation",
            "is_read_only": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let post_wt_ctx = post_wt["inject_context"].as_str().unwrap();
    assert!(post_wt_ctx.contains("ready planned sub-streams: `dag-w1`, `dag-w2`"));

    // Bound Master SessionStart while W1/W2 are ready -> surfaces `ready to launch`
    let (st, ss_master_ready) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses_master_dag",
            "cwd": "",
            "scope_id": "project:acme/dag"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ss_master_ready["inject_context"]
        .as_str()
        .unwrap()
        .contains("ready to launch: `dag-w1`, `dag-w2`"));

    // 5. Activate W1, check live inherited cautions on W3 (`status` + `detail` + `SessionStart` hook)
    store
        .upsert_session("ses_child_w1", "claude", "", "", "project:acme/dag")
        .unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-w1", "status": "active" })),
        &[("X-Kernel-Scope", "project:acme/dag"), ("X-Session-Id", "ses_child_w1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Add a live redline on Master -> immediately inherited by W3 without copying!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-master", "add_cautions": ["Live mid-flight caution"] })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, w3_detail) = call_json(&app, Method::GET, "/api/v1/workstreams/dag-w3", None, hdrs).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w3_detail["parent_workstream"]["slug"], "dag-master");
    let inh = w3_detail["inherited_cautions"].as_array().unwrap();
    assert_eq!(inh.len(), 2);
    assert!(inh.iter().any(|c| c.as_str() == Some("Live mid-flight caution")));
    assert_eq!(w3_detail["upstream_dependencies"].as_array().unwrap().len(), 2);
    assert_eq!(w3_detail["downstream_dependents"][0]["slug"], "dag-w4");

    // SessionStart on child session bound to dag-w1 injects `[inherited:dag-master]` cautions!
    let (st, ss_child) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses_child_w1",
            "cwd": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ss_child["inject_context"]
        .as_str()
        .unwrap()
        .contains("[inherited:dag-master] Live mid-flight caution"));

    // 6. Enforce top-level status invariant (`planned` is child-only) and test `add_depends_on`,
    //    `remove_depends_on`, and detaching parent/parent_todo on scratch stream
    let (st, top_planned_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "dag-top-planned-rejected",
            "status": "planned"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(top_planned_err["error"]
        .as_str()
        .unwrap_or("")
        .contains("only supported on child workstreams"));

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "dag-scratch",
            "status": "planned",
            "parent_workstream": "dag-master",
            "parent_todo_id": pt_w1_id,
            "add_depends_on": ["dag-w1"]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // Explicitly detaching parent while requesting `planned` is rejected
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "dag-scratch",
            "parent_workstream": "",
            "status": "planned"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Detaching parent from a `planned` child auto-promotes it to `active` without hijacking Master's session
    let (st, scratch_upd) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "dag-scratch",
            "remove_depends_on": ["dag-w1"],
            "parent_workstream": "",
            "parent_todo_id": ""
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(scratch_upd["workstream"]["parent_workstream_id"].is_null());
    assert!(scratch_upd["workstream"]["depends_on"].as_array().unwrap().is_empty());
    assert_eq!(scratch_upd["workstream"]["status"], "active");
    assert!(scratch_upd["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w.as_str().unwrap_or("").contains("automatically promoted status from 'planned' to 'active'")));
    assert_eq!(
        store.get_session("ses_master_dag").unwrap().unwrap().bound_workstream_id.as_deref(),
        Some(master_id.as_str()),
        "detaching/promoting a child from Master session must not hijack Master binding"
    );
    // Updating an existing top-level workstream back to `planned` is also rejected
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "dag-scratch",
            "status": "planned"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 7. Complete W1 -> atomically completes `pt_w1_id`; W3 still waiting on W2
    //    Activate W2 first so inspecting Master detail/get/status covers done + running + waiting DAG nodes
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-w2", "status": "active" })),
        &[("X-Kernel-Scope", "project:acme/dag"), ("X-Session-Id", "ses_child_w2")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, w1_done) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-w1", "status": "completed" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w1_done["synced_parent_todo"], pt_w1_id);
    assert_eq!(store.get_todo(&pt_w1_id).unwrap().unwrap().status, "done");
    assert!(w1_done["unblocked_workstreams"].as_array().unwrap().is_empty());
    assert_eq!(w1_done["parent_all_children_done"], false);
    assert!(w1_done["next_hint"].is_null());

    // Bound Master SessionStart when 0 sub-streams are ready (W1 done, W2 running, W3/W4 waiting)
    let (st, ss_master_busy) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses_master_dag",
            "cwd": "",
            "scope_id": "project:acme/dag"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ss_master_busy["inject_context"]
        .as_str()
        .unwrap()
        .contains("Sub-workstream DAG (1/4 done, 1 running, 2 waiting — inspect via `chaosfold ws dag`)"));

    let (st, master_detail) =
        call_json(&app, Method::GET, "/api/v1/workstreams/dag-master", None, hdrs).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(master_detail["sub_workstreams_dag"]["counts"]["done"], 1);
    assert_eq!(master_detail["sub_workstreams_dag"]["counts"]["running"], 1);
    assert_eq!(master_detail["sub_workstreams_dag"]["counts"]["waiting"], 2);
    let (st, w1_get) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "get", "slug": "dag-w1" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w1_get["downstream_dependents"].as_array().unwrap().len(), 2);
    let (st, w1_status_ro) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status", "slug": "dag-w1" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w1_status_ro["parent_workstream"]["slug"], "dag-master");

    // 8. Complete W2 -> unlocks W3!
    let (st, w2_done) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-w2", "status": "completed" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w2_done["unblocked_workstreams"], json!(["dag-w3"]));
    assert!(w2_done["next_hint"]
        .as_str()
        .unwrap()
        .contains("Newly unblocked child workstream(s): dag-w3"));
    let _ = (w2_id, w3_id);

    // Verify list_workstream_summaries rolls up child counts (done=2, ready=1, waiting=1) & bubbles child updated_at
    let summaries = store
        .list_workstream_summaries(None, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    let m_sum = summaries.iter().find(|s| s.slug == "dag-master").unwrap();
    assert_eq!(m_sum.child_workstreams_count, 4);
    assert_eq!(m_sum.done_children_count, 2);
    assert_eq!(m_sum.ready_children_count, 1);
    assert_eq!(m_sum.waiting_children_count, 1);

    // 9. Closing Master while W3 (active) & W4 (planned) remain emits warning without closing children!
    store
        .upsert_session("ses_child_w3", "claude", "", "", "project:acme/dag")
        .unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-w3", "status": "active" })),
        &[("X-Kernel-Scope", "project:acme/dag"), ("X-Session-Id", "ses_child_w3")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Child SessionStart on W3 injects upstream depends_on AND downstream unblocks roadmap line!
    let (st, ss_w3) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses_child_w3",
            "cwd": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ss_w3_ctx = ss_w3["inject_context"].as_str().unwrap();
    assert!(ss_w3_ctx.contains("Workstream roadmap: parent=`dag-master` | depends_on="));
    assert!(ss_w3_ctx.contains("unblocks=`dag-w4`"));

    let (st, master_close_warn) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-master", "status": "completed" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(master_close_warn["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w.as_str().unwrap_or("").contains("1 active and 1 planned child workstream(s)")));
    assert_eq!(
        store.get_workstream_by_id_or_slug("dag-w3").unwrap().unwrap().status,
        "active"
    );

    // 10. Complete W3 & W4 -> parent_all_children_done becomes true!
    let (st, w3_done) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-w3", "status": "completed" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w3_done["unblocked_workstreams"], json!(["dag-w4"]));

    let (st, w4_done) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-w4", "status": "completed" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w4_done["parent_all_children_done"], true);
    assert!(w4_done["next_hint"]
        .as_str()
        .unwrap()
        .contains("All child workstreams under the parent Master are now closed"));
    // Terminal child (no downstream dependents) SessionStart roadmap check
    let w4_ws = store.get_workstream_by_id_or_slug("dag-w4").unwrap().unwrap();
    let w4_lines = kernel_daemon::workstream_dag::format_session_start_dag_lines(&store, &w4_ws);
    assert_eq!(w4_lines.len(), 1);
    assert!(w4_lines[0].contains("parent=`dag-master`"));
    assert!(!w4_lines[0].contains("unblocks="));

    assert!(store.doctor_verify().unwrap().ok);
}
