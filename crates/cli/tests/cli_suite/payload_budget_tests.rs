use kernel_cli::agent_cmds::{
    compact_locate_value, compact_navigate_value, compact_ws_status_value,
};
use serde_json::json;

#[test]
fn l1_cli_compact_json_enforces_byte_budgets_and_preserves_required_semantics() {
    // 1. 16-root, 185-child multi-project + multilingual + escaped-quotes navigate payload
    let mut nodes = Vec::new();
    let scopes: Vec<String> = std::iter::once("personal".to_string())
        .chain((1..=15).map(|i| format!("project:demo-svc-{:02}", i)))
        .collect();
    for (idx, sc) in scopes.iter().enumerate() {
        let child_cnt = if idx < 9 { 12 } else { 11 };
        let children: Vec<String> = (0..child_cnt)
            .map(|c| format!("root{:02}.topic_{:02}", idx, c))
            .collect();
        let freshness = if idx == 0 {
            json!({
                "use_posture": "verify_first",
                "profile": "volatile",
                "guidance": "verify service_metrics config \"v2\""
            })
        } else {
            json!({
                "use_posture": "normal",
                "profile": "conceptual",
                "guidance": "conceptual memories do not expire by age alone; use normally"
            })
        };
        nodes.push(json!({
            "id": format!("mem_root_{:02}", idx),
            "scope_id": sc,
            "key": format!("root{:02}.index", idx),
            "title": format!("Router {:02} 検索索引", idx),
            "layer": "abstract",
            "status": "active",
            "is_init": true,
            "depth": 0,
            "activation_score": 1.0 - (idx as f64) * 0.01,
            "citation_days": 1,
            "last_touched_at": "2026-01-15T00:00:00Z",
            "freshness": freshness,
            "description": format!(
                "Operational \"quoted\" architecture guide for {} covering service_metrics p99_ms budgets and rollout playbooks.",
                sc
            ),
            "pattern_key": "",
            "governing_routers": [],
            "load_next": children,
            "reverse_load_next": [],
            "related": [],
            "linked_assets": [],
            "linked_skills": [],
            "aliases": []
        }));
    }
    let nav_full = json!({
        "trace_id": "trc_budget_nav",
        "mode": "init_set",
        "depth": 0,
        "folded_cold_count": 0,
        "missing_start_ids": [],
        "next_hint": "verbose hint",
        "nodes": nodes
    });

    let full_bytes = serde_json::to_string_pretty(&nav_full).unwrap().len();
    let nav_compact = compact_navigate_value(nav_full, Some("project:demo-svc-05"));
    let compact_bytes = serde_json::to_string(&nav_compact).unwrap().len();

    assert!(
        compact_bytes <= 6_500,
        "compact 16-root navigate exceeded 6.5 KB budget: {} bytes (full: {})",
        compact_bytes,
        full_bytes
    );
    assert!(
        compact_bytes * 100 < full_bytes * 40,
        "compact navigate should save >60% vs full ({} vs {})",
        compact_bytes,
        full_bytes
    );
    // Content invariants: all 16 roots visible, Tier 0 -> Tier 1 -> Tier 2 order, non-normal freshness preserved
    let out_nodes = nav_compact["nodes"].as_array().unwrap();
    assert_eq!(out_nodes.len(), 16);
    assert_eq!(out_nodes[0]["scope_id"], "project:demo-svc-05");
    assert_eq!(out_nodes[0]["load_next"].as_array().unwrap().len(), 6);
    assert_eq!(out_nodes[0]["children_count"], 12);
    assert_eq!(out_nodes[1]["scope_id"], "personal");
    assert_eq!(out_nodes[1]["freshness"]["use_posture"], "verify_first");
    assert!(out_nodes[2].get("load_next").is_none());
    assert_eq!(out_nodes[2]["children_count"], 12);

    // 2. Bound ws status byte budget + content invariants
    let ws_full = json!({
        "active_scope": "project:demo-lab",
        "bound_workstream": {
            "id": "ws_demo",
            "slug": "demo-rollout",
            "title": "Demo Rollout",
            "status": "active",
            "goal": "Keep service_metrics p99_ms below 250ms",
            "cautions": ["Verify index usage before deploy"],
            "decisions": ["Keep SQLITE_SCHEMA_VERSION stable for additive indexes"],
            "blockers": [],
            "open_questions": [],
            "next_steps": [],
            "touched_files": [],
            "canvas_layout": {},
            "provenance": {},
            "repo_refs": ["/tmp/demo-lab"],
            "created_at": "2026-01-15T00:00:00Z",
            "updated_at": "2026-01-15T00:00:00Z",
            "revision": "rev_1"
        },
        "cwd_hint": {
            "id": "ws_demo",
            "slug": "demo-rollout",
            "title": "Demo Rollout",
            "status": "active",
            "goal": "Keep service_metrics p99_ms below 250ms",
            "cautions": ["Verify index usage before deploy"],
            "decisions": ["Keep SQLITE_SCHEMA_VERSION stable for additive indexes"]
        },
        "open_todos": (1..=4).map(|i| json!({
            "id": format!("tod_{}", i),
            "title": format!("Milestone {}", i),
            "priority": 1,
            "status": "inbox",
            "created_at": "2026-01-15T00:00:00Z",
            "updated_at": "2026-01-15T00:00:00Z",
            "revision": "r1",
            "source": "agent_extracted",
            "scope_id": "project:demo-lab",
            "workstream_id": "ws_demo",
            "attachments": []
        })).collect::<Vec<_>>(),
        "refs": [],
        "refs_total": 0,
        "drift_warnings": [],
        "pending_corrections": [],
        "active_views": [],
        "nav_views": []
    });
    let ws_full_bytes = serde_json::to_string_pretty(&ws_full).unwrap().len();
    let ws_compact = compact_ws_status_value(ws_full);
    let ws_compact_bytes = serde_json::to_string(&ws_compact).unwrap().len();
    assert!(
        ws_compact_bytes <= 900 && ws_compact_bytes * 2 < ws_full_bytes,
        "compact ws status exceeded budget: {} vs {} full",
        ws_compact_bytes,
        ws_full_bytes
    );
    assert!(ws_compact.get("cwd_hint").is_none());
    assert_eq!(ws_compact["bound_workstream"]["cautions"][0], "Verify index usage before deploy");
    assert_eq!(ws_compact["open_todos"].as_array().unwrap().len(), 4);

    // 3. Locate compact payload preserves hits, diagnostics, and cross-entity evidence
    let loc_full = json!({
        "trace_id": "trc_budget_loc",
        "hits": [{
            "id": "mem_1",
            "key": "demo-lab.slo",
            "title": "SLO",
            "status": "active",
            "score": 12.5,
            "citation_days": 2,
            "last_touched_at": "2026-01-15T00:00:00Z",
            "match_reasons": ["BM25 match"],
            "freshness": {"use_posture": "normal", "profile": "conceptual", "guidance": "ok"},
            "description": "Keep p99_ms below 250ms",
            "linked_assets": [],
            "linked_skills": []
        }],
        "related_evidence": [{"entity_type": "workstream", "id": "ws_demo", "title": "Demo"}],
        "diagnostics": {"parsed_terms": ["p99_ms"], "term_doc_freq": {"p99_ms": 1}, "fallback_used": false, "hint": ""}
    });
    let loc_compact = compact_locate_value(loc_full);
    assert_eq!(loc_compact["hits"][0]["key"], "demo-lab.slo");
    assert_eq!(loc_compact["hits"][0]["match_reasons"][0], "BM25 match");
    assert_eq!(loc_compact["related_evidence"].as_array().unwrap().len(), 1);
    assert_eq!(loc_compact["diagnostics"]["parsed_terms"][0], "p99_ms");
}
