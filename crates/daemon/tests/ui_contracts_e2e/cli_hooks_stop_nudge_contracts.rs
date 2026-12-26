use axum::http::{Method, StatusCode};
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use crate::support::call_json;

pub(crate) async fn run_cli_hooks_stop_nudge(
    app: &axum::Router,
    dir: &tempfile::TempDir,
    store: &Arc<Store>,
    _repo_a: &std::path::Path,
    repo_a_str: &str,
    repo_b_str: &str,
) {
    // 5. PostToolUse ToolTouchKind routing (None vs Exploration 1..4 silent vs 5th fires vs Mutation)
    // ToolTouchKind::None (e.g., chaosfold control-plane heredoc command) MUST NOT increment touched or exploration
    let (st, pt_none) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "ses_touch_kinds",
            "cwd": repo_a_str,
            "touched_target": "cmd:chaosfold ws update --json-stdin <<'EOF'\n{}\nEOF",
            "is_read_only": false,
            "touch_kind": "none"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pt_none["touched_count"], 0);

    // 4 Exploration events -> Stop stays completely silent
    for i in 0..4 {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "antigravity",
                "event": "post_tool_use",
                "session_id": "ses_touch_kinds",
                "cwd": repo_a_str,
                "touched_target": format!("cmd:python3 -c 'print({i})'"),
                "is_read_only": false,
                "touch_kind": "exploration"
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st, stop_exp4) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses_touch_kinds",
            "cwd": repo_a_str
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(stop_exp4["reminder"].is_null());

    // 5th Exploration event -> Stop emits exploration reminder & clears counter
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "ses_touch_kinds",
            "cwd": repo_a_str,
            "touched_target": "cmd:curl -s http://127.0.0.1:23653/healthz",
            "is_read_only": false,
            "touch_kind": "exploration"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // Default StopNudgeMode::EditsOnly keeps read-only exploration commands silent on Stop
    let (st, stop_exp5_silent) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses_touch_kinds",
            "cwd": repo_a_str
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        stop_exp5_silent["reminder"].is_null(),
        "default edits_only mode must not emit exploration Stop reminders"
    );

    // Enabling [hooks] stop_nudge = "all" activates exploration/diagnostic Stop nudges
    let mut strict_cfg = kernel_core::config::Config::load_or_default(dir.path());
    strict_cfg.hooks.stop_nudge = kernel_core::config::StopNudgeMode::All;
    strict_cfg.save(dir.path()).unwrap();

    let (st, stop_exp5) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses_touch_kinds",
            "cwd": repo_a_str
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(stop_exp5["reminder"]
        .as_str()
        .unwrap()
        .contains("Ran 5 exploration/diagnostic command(s)"));

    // StopNudgeMode::Off silences even file-mutation reminders while still tracking touches
    strict_cfg.hooks.stop_nudge = kernel_core::config::StopNudgeMode::Off;
    strict_cfg.save(dir.path()).unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "ses_off_mode",
            "cwd": repo_a_str,
            "touched_target": "src/off.rs",
            "is_read_only": false,
            "touch_kind": "mutation"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, stop_off) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses_off_mode",
            "cwd": repo_a_str
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(stop_off["reminder"].is_null());
    assert_eq!(stop_off["touched_count"], 1);

    // Restore EditsOnly briefly to confirm 3-turn casual discussion stays silent by default
    strict_cfg.hooks.stop_nudge = kernel_core::config::StopNudgeMode::EditsOnly;
    strict_cfg.save(dir.path()).unwrap();
    for _ in 1..=3 {
        let (st, stop_casual) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "codex",
                "event": "stop",
                "session_id": "ses_casual_default",
                "cwd": repo_b_str,
                "turn_chars": 1200
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(stop_casual["reminder"].is_null());
    }

    // Re-enable StopNudgeMode::All for the deep-discussion density & fallback checks below
    strict_cfg.hooks.stop_nudge = kernel_core::config::StopNudgeMode::All;
    strict_cfg.save(dir.path()).unwrap();

    // Mutation event + POST /api/v1/sessions/ack clears touched before Stop
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "ses_ack_test",
            "cwd": repo_b_str,
            "touched_target": "src/main.rs",
            "is_read_only": false,
            "touch_kind": "mutation"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, ack_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/ack",
        Some(json!({ "reason": "casual Q&A" })),
        &[("X-Kernel-Cwd", &repo_b_str)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ack_res["ok"], true);
    assert!(ack_res["acknowledged_sessions"].as_u64().unwrap() >= 1);

    // Empty body POST /api/v1/sessions/ack with explicit X-Session-Id also succeeds
    let (st, ack_empty) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/ack",
        None,
        &[("X-Session-Id", "ses_ack_test")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ack_empty["ok"], true);

    // 6. 0-tool discussion density trigger (3 turns & >=2500 chars) + 5-turn cooldown + turn_chars fallback
    let chat_file = dir.path().join("chat_density.jsonl");
    fs::write(&chat_file, "").unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "ses_chat_density",
            "cwd": repo_b_str,
            "transcript_path": chat_file.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let chunk_text = "x".repeat(950);
    for turn_idx in 1..=3 {
        let mut f = fs::OpenOptions::new().append(true).open(&chat_file).unwrap();
        use std::io::Write as _;
        writeln!(
            f,
            "{}",
            json!({"step_index": turn_idx, "type": "PLANNER_RESPONSE", "created_at": "2026-01-18T12:00:00Z", "content": chunk_text})
        )
        .unwrap();
        let (st, stop_v) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "antigravity",
                "event": "stop",
                "session_id": "ses_chat_density",
                "cwd": repo_b_str
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if turn_idx < 3 {
            assert!(stop_v["reminder"].is_null(), "turn {turn_idx} should stay silent");
        } else {
            assert!(stop_v["reminder"]
                .as_str()
                .unwrap()
                .contains("3 substantial discussion turns"));
        }
    }

    // Next 3 turns (chat_total = 4, 5, 6 < cooldown_until = 8) MUST stay silent even with >=3000 chars!
    for turn_idx in 4..=6 {
        let mut f = fs::OpenOptions::new().append(true).open(&chat_file).unwrap();
        use std::io::Write as _;
        writeln!(
            f,
            "{}",
            json!({"step_index": turn_idx, "type": "PLANNER_RESPONSE", "created_at": "2026-01-18T12:01:00Z", "content": "y".repeat(1200)})
        )
        .unwrap();
        let (st, stop_cd) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "antigravity",
                "event": "stop",
                "session_id": "ses_chat_density",
                "cwd": repo_b_str
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(stop_cd["reminder"].is_null(), "cooldown turn {turn_idx} must stay silent");
    }

    // Fallback when no transcript file exists: turn_chars drives the 0-tool discussion trigger
    for turn_idx in 1..=3 {
        let (st, stop_fb) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "codex",
                "event": "stop",
                "session_id": "ses_chat_fallback",
                "cwd": repo_b_str,
                "turn_chars": 1000
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if turn_idx == 3 {
            assert!(stop_fb["reminder"]
                .as_str()
                .unwrap()
                .contains("3 substantial discussion turns"));
        }
    }

    // 7. Memory related_files removal, scope-preserving reflection apply, and dream complete clearing touches
    let (st, m_rf) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/demo.promoted-rule",
        Some(json!({
            "add_related_files": [".archive/dead.md", "crates/daemon/src/handlers.rs"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(m_rf["memory"]["related_files"].as_array().unwrap().len(), 2);

    let (st, m_rf_clean) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/demo.promoted-rule",
        Some(json!({
            "remove_related_files": [".archive/dead.md"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        m_rf_clean["memory"]["related_files"],
        json!(["crates/daemon/src/handlers.rs"])
    );

    // Applying a reflection proposal to a project-scoped memory MUST preserve its project scope
    let (st, prp_created) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections",
        Some(json!({
            "kind": "add_alias",
            "title": "Add alias preserving project scope",
            "target_memory_key": "demo.promoted-rule",
            "payload": { "aliases": ["promoted-alias"] }
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let prp_id = prp_created["proposal"]["id"].as_str().unwrap().to_string();
    let (st, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/reflections/{}/apply", prp_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let after_apply = store.get_memory("demo.promoted-rule").unwrap().unwrap();
    assert_eq!(after_apply.scope_id, "project:repo_a");

    // dream_manage(complete) clears dirty touches for X-Kernel-Cwd sessions
    store.record_session_touch("ses_repo_a", "scratch.json").unwrap();
    let (st, prep) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "prepare", "executor": "antigravity" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let run_id = prep["run_id"].as_str().unwrap().to_string();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "complete", "run_id": run_id, "proposals": [], "notes": "done" })),
        &[("X-Kernel-Cwd", &repo_a_str)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(store.get_session("ses_repo_a").unwrap().unwrap().touched_files.is_empty());
}
