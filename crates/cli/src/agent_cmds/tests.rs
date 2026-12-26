use super::compact::{prune_empty_json, truncate_chars};
use super::*;
use serde_json::{json, Value};
use std::io::Cursor;
use std::path::PathBuf;
use tempfile::tempdir;

#[test]
fn compact_cli_json_helpers_reduce_payload_and_prioritize_attention() {
    assert_eq!(truncate_chars("short", 10), "short");
    assert_eq!(truncate_chars("abcdef", 4), "abc…");
    assert_eq!(compact_navigate_value(Value::Null, None), Value::Null);
    assert_eq!(compact_locate_value(Value::Null), Value::Null);
    assert_eq!(compact_ws_status_value(Value::Null), Value::Null);

    let long_desc = "x".repeat(260);
    let nav_raw = json!({
        "trace_id": "tr_1",
        "mode": "init_set",
        "depth": 0,
        "folded_cold_count": 0,
        "missing_start_ids": [],
        "next_hint": "verbose hint",
        "nodes": [
            {
                "id": "n_other",
                "scope_id": "project:other-repo",
                "key": "other.root",
                "title": "Other Repo",
                "layer": "abstract",
                "status": "active",
                "is_init": true,
                "depth": 0,
                "activation_score": 0.99,
                "citation_days": 0,
                "last_touched_at": "2026-01-01T00:00:00Z",
                "freshness": {"use_posture": "normal", "profile": "conceptual", "guidance": "ok"},
                "description": long_desc,
                "pattern_key": "pk",
                "governing_routers": [{"key": "r"}],
                "load_next": ["other.a", "other.b", "other.c"],
                "reverse_load_next": [],
                "related": ["other.rel"],
                "linked_assets": [],
                "linked_skills": [],
                "aliases": []
            },
            {
                "id": "n_personal",
                "scope_id": "personal",
                "key": "personal.root",
                "title": "Personal",
                "layer": "abstract",
                "status": "active",
                "is_init": true,
                "depth": 0,
                "activation_score": 0.90,
                "citation_days": 2,
                "last_touched_at": "2026-01-01T00:00:00Z",
                "freshness": {"use_posture": "verify_first", "profile": "volatile", "guidance": "check config"},
                "description": long_desc,
                "load_next": ["p.1", "p.2", "p.3", "p.4", "p.5", "p.6", "p.7"],
                "aliases": []
            },
            {
                "id": "n_active",
                "scope_id": "project:demo-lab",
                "key": "demo.root",
                "title": "Demo Lab",
                "layer": "abstract",
                "status": "active",
                "is_init": true,
                "depth": 0,
                "activation_score": 0.85,
                "description": "Current project root",
                "load_next": ["demo.arch", "demo.ops"]
            },
            "ignored-non-object"
        ]
    });
    let compact_nav = compact_navigate_value(nav_raw, Some("project:demo-lab"));
    let nodes = compact_nav["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 3);
    // Attention ordering: Tier 0 (active project) -> Tier 1 (personal) -> Tier 2 (other project)
    assert_eq!(nodes[0]["key"], "demo.root");
    assert_eq!(nodes[0]["load_next"].as_array().unwrap().len(), 2);
    assert_eq!(nodes[1]["key"], "personal.root");
    assert_eq!(nodes[1]["load_next"].as_array().unwrap().len(), 6);
    assert_eq!(nodes[1]["children_count"], 7);
    assert_eq!(nodes[1]["freshness"]["use_posture"], "verify_first");
    assert_eq!(nodes[2]["key"], "other.root");
    assert!(nodes[2].get("load_next").is_none());
    assert_eq!(nodes[2]["children_count"], 3);
    assert!(nodes[2].get("freshness").is_none());
    assert!(nodes[2]["description"].as_str().unwrap().chars().count() <= 140);
    assert!(compact_nav.get("depth").is_none());
    assert!(compact_nav.get("folded_cold_count").is_none());

    // Expand mode preserves load_next and works when nodes is absent
    let nav_expand = compact_navigate_value(
        json!({
            "mode": "expand",
            "depth": 1,
            "nodes": [{
                "key": "other.root",
                "scope_id": "project:other-repo",
                "status": "deprecated",
                "load_next": ["other.a", "other.b"]
            }]
        }),
        Some("project:demo-lab"),
    );
    assert_eq!(nav_expand["depth"], 1);
    assert_eq!(nav_expand["nodes"][0]["status"], "deprecated");
    assert_eq!(
        nav_expand["nodes"][0]["load_next"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        compact_navigate_value(json!({"mode": "expand"}), None)["nodes"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // Compact locate
    let loc_raw = json!({
        "trace_id": "tr_loc",
        "hits": [
            {
                "id": "mem_1",
                "key": "demo.rule",
                "status": "active",
                "citation_days": 1,
                "last_touched_at": "2026-01-01T00:00:00Z",
                "freshness": {"use_posture": "normal"},
                "description": long_desc,
                "linked_assets": []
            },
            "ignored-non-object"
        ],
        "cross_entity_hits": [],
        "related_evidence": [],
        "diagnostics": {"parsed_terms": ["demo"], "fallback_used": false, "hint": ""}
    });
    let compact_loc = compact_locate_value(loc_raw);
    assert_eq!(compact_loc["hits"].as_array().unwrap().len(), 1);
    assert!(compact_loc["hits"][0].get("id").is_none());
    assert!(compact_loc["hits"][0].get("freshness").is_none());
    assert!(compact_loc.get("cross_entity_hits").is_none());
    assert!(compact_loc["diagnostics"].get("fallback_used").is_none());
    assert_eq!(
        compact_locate_value(json!({"trace_id": "t"}))["hits"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // Compact ws status deduplicates identical cwd_hint and strips empty boilerplate
    let ws_raw = json!({
        "active_scope": "project:demo-lab",
        "bound_workstream": {
            "id": "ws_1",
            "slug": "demo-ws",
            "title": "Demo",
            "status": "active",
            "canvas_layout": {},
            "provenance": {},
            "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z",
            "revision": "rev1",
            "repo_refs": ["/tmp/demo"],
            "blockers": [],
            "cautions": ["keep tests green"]
        },
        "cwd_hint": {
            "id": "ws_1",
            "slug": "demo-ws"
        },
        "open_todos": [{
            "id": "tod_1",
            "title": "Ship v0.1.4",
            "priority": 1,
            "status": "inbox",
            "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z",
            "revision": "r1",
            "source": "agent_extracted",
            "scope_id": "project:demo-lab",
            "workstream_id": "ws_1",
            "attachments": []
        }],
        "refs": [],
        "refs_total": 0,
        "drift_warnings": [],
        "parent_workstream": null,
        "sub_workstreams_dag": null
    });
    let compact_ws = compact_ws_status_value(ws_raw);
    assert!(compact_ws.get("cwd_hint").is_none());
    assert!(compact_ws.get("refs_total").is_none());
    assert!(compact_ws.get("drift_warnings").is_none());
    assert!(compact_ws["bound_workstream"].get("canvas_layout").is_none());
    assert_eq!(
        compact_ws["bound_workstream"]["cautions"][0],
        "keep tests green"
    );
    assert!(compact_ws["open_todos"][0].get("revision").is_none());
    assert_eq!(compact_ws["open_todos"][0]["title"], "Ship v0.1.4");

    // Cover remaining empty/negative branches across compact helpers
    assert!(prune_empty_json(json!({})).is_none());
    let edge_nav = compact_navigate_value(
        json!({
            "mode": "init_set",
            "depth": 0,
            "nodes": [
                {
                    "scope_id": "project:demo-lab",
                    "key": "demo.empty",
                    "freshness": {"use_posture": "verify_first"},
                    "load_next": []
                },
                {
                    "scope_id": "project:other-empty",
                    "key": "other.empty",
                    "load_next": []
                },
                {
                    "scope_id": "personal",
                    "key": "personal.minimal"
                }
            ]
        }),
        Some("project:demo-lab"),
    );
    assert_eq!(edge_nav["nodes"].as_array().unwrap().len(), 3);
    assert_eq!(
        edge_nav["nodes"][0]["freshness"]["use_posture"],
        "verify_first"
    );
    assert!(edge_nav["nodes"][1].get("children_count").is_none());

    let edge_loc = compact_locate_value(json!({
        "hits": [{"key": "demo.deprecated", "status": "deprecated"}],
        "diagnostics": {"fallback_used": true}
    }));
    assert_eq!(edge_loc["hits"][0]["status"], "deprecated");
    assert_eq!(edge_loc["diagnostics"]["fallback_used"], true);

    let edge_ws = compact_ws_status_value(json!({
        "bound_workstream": {"id": "ws_a", "slug": "a"},
        "cwd_hint": {"id": "ws_b", "slug": "b"},
        "open_todos": ["ignored-non-object"],
        "refs_total": 2
    }));
    assert_eq!(edge_ws["cwd_hint"]["id"], "ws_b");
    assert_eq!(edge_ws["refs_total"], 2);
    let no_todos_ws = compact_ws_status_value(json!({"active_scope": "personal"}));
    assert_eq!(no_todos_ws["active_scope"], "personal");
}

#[test]
fn text_and_json_stdin_helpers_cover_inline_file_stdin_and_errors() {
    let mut empty = Cursor::new("");
    assert_eq!(
        read_text_arg(Some("inline".into()), None, &mut empty).unwrap(),
        Some("inline".into())
    );
    assert_eq!(read_text_arg(None, None, &mut empty).unwrap(), None);

    let mut from_stdin = Cursor::new("from-stdin-body");
    assert_eq!(
        read_text_arg(None, Some(PathBuf::from("-")), &mut from_stdin).unwrap(),
        Some("from-stdin-body".into())
    );

    let dir = tempdir().unwrap();
    let file_path = dir.path().join("doc.md");
    std::fs::write(&file_path, "# From Disk").unwrap();
    assert_eq!(
        read_text_arg(None, Some(file_path), &mut empty).unwrap(),
        Some("# From Disk".into())
    );

    let unchanged = merge_json_reader(json!({"a": 1}), false, &mut empty).unwrap();
    assert_eq!(unchanged, json!({"a": 1}));

    let mut patch = Cursor::new(r#"{"b": 2, "a": 9}"#);
    let merged = merge_json_reader(json!({"a": 1}), true, &mut patch).unwrap();
    assert_eq!(merged, json!({"a": 9, "b": 2}));

    let mut non_obj = Cursor::new(r#"[1, 2]"#);
    assert!(merge_json_reader(json!({}), true, &mut non_obj).is_err());

    for (raw, expected) in [
        ("0", 0),
        ("p0", 0),
        ("P0", 0),
        ("urgent", 0),
        ("critical", 0),
        ("1", 1),
        ("p1", 1),
        ("high", 1),
        ("2", 2),
        ("p2", 2),
        ("normal", 2),
        ("medium", 2),
        ("med", 2),
        ("3", 3),
        ("p3", 3),
        ("low", 3),
    ] {
        assert_eq!(parse_todo_priority(raw).unwrap(), expected);
    }
    assert!(parse_todo_priority("p9").is_err());

    // Host session ID auto-detection priority & fallback
    fn empty_env(_: &str) -> Option<String> {
        None
    }
    assert_eq!(
        resolve_cli_session_id_with(Some(" explicit-sid "), &empty_env).as_deref(),
        Some("explicit-sid")
    );
    assert_eq!(
        resolve_cli_session_id_with(None, &|k| {
            (k == "ANTIGRAVITY_CONVERSATION_ID").then(|| "agy-conv-123".into())
        })
        .as_deref(),
        Some("agy-conv-123")
    );
    assert_eq!(
        resolve_cli_session_id_with(None, &|k| {
            (k == "ANTIGRAVITY_SOURCE_METADATA")
                .then(|| r#"{"tool":{"conversationId":"meta-conv-456"}}"#.into())
        })
        .as_deref(),
        Some("meta-conv-456")
    );
    assert_eq!(
        resolve_cli_session_id_with(None, &|k| {
            (k == "ANTIGRAVITY_SOURCE_METADATA")
                .then(|| r#"{"conversationId":"top-conv-789"}"#.into())
        })
        .as_deref(),
        Some("top-conv-789")
    );
    assert_eq!(
        resolve_cli_session_id_with(None, &|k| {
            (k == "ANTIGRAVITY_SOURCE_METADATA").then(|| r#"{"tool":{}}"#.into())
        }),
        None
    );
    assert_eq!(
        resolve_cli_session_id_with(None, &|k| {
            (k == "ANTIGRAVITY_SOURCE_METADATA").then(|| "not-json".into())
        }),
        None
    );
    assert_eq!(resolve_cli_session_id_with(Some("  "), &empty_env), None);
}
