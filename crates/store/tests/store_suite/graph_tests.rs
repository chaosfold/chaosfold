use kernel_core::scope::ScopeFilter;
use kernel_store::graph::MemoryGraph;
use kernel_store::schema::configure_and_init;
use rusqlite::{params, Connection};

fn insert_mem(
    conn: &Connection,
    id: &str,
    key: &str,
    status: &str,
    is_init: i64,
    pattern_key: &str,
    deleted: i64,
) {
    conn.execute(
        "INSERT INTO memories(id, scope_id, key, name, title, layer, status, is_init,
            freshness_profile, description, body, pattern_key, component, kind, stage,
            actionability, recurrence_count, last_updated_at, last_confirmed_at,
            verification_status, provenance_json, body_base_op_id, revision, hlc_sort, deleted)
         VALUES (?1, 'personal', ?2, ?2, ?2, 'detailed', ?3, ?4, 'workflow', 'desc', 'body', ?5,
                 '', '', '', '', 1, '2026-01-01T00:00:00Z', NULL, 'verified', '{}', '', 'rev', '001', ?6)",
        params![id, key, status, is_init, pattern_key, deleted],
    )
    .unwrap();
}

fn insert_set(conn: &Connection, mem_id: &str, field: &str, value: &str, deleted: i64) {
    conn.execute(
        "INSERT INTO memory_set_items(memory_id, field, value, last_hlc, deleted)
         VALUES (?1, ?2, ?3, '001', ?4)",
        params![mem_id, field, value, deleted],
    )
    .unwrap();
}

fn insert_edge(conn: &Connection, src: &str, kind: &str, dst: &str, deleted: i64) {
    conn.execute(
        "INSERT INTO memory_edges(src_id, kind, dst_id, last_hlc, deleted)
         VALUES (?1, ?2, ?3, '001', ?4)",
        params![src, kind, dst, deleted],
    )
    .unwrap();
}

#[test]
fn graph_build_covers_all_edges_dedup_set_fields_orphans_and_resolve_key() {
    // Uninitialized DB errors on prepare
    let empty_conn = Connection::open_in_memory().unwrap();
    assert!(MemoryGraph::build_from_db(&empty_conn).is_err());

    let conn = Connection::open_in_memory().unwrap();
    configure_and_init(&conn).unwrap();

    insert_mem(&conn, "m_root", "root.node", "active", 1, "Pat.Root", 0);
    insert_mem(&conn, "m_child", "child.node", "active", 0, "", 0);
    insert_mem(&conn, "m_old", "old.node", "superseded", 1, "Pat.Old", 0);
    insert_mem(&conn, "m_del", "deleted.node", "active", 1, "Pat.Del", 1);

    // Set items: related_files, related_symbols, aliases, unknown field, deleted item, orphan memory_id
    insert_set(&conn, "m_root", "related_files", "src/Main.rs", 0);
    insert_set(&conn, "m_root", "related_symbols", "Store::open", 0);
    insert_set(&conn, "m_root", "aliases", "RootAlias", 0);
    insert_set(&conn, "m_root", "tags", "ignored-in-graph", 0);
    insert_set(&conn, "m_root", "aliases", "DeletedAlias", 1);
    insert_set(&conn, "m_nonexistent", "aliases", "OrphanAlias", 0);

    // Edges: all 7 EdgeKind variants + duplicate dedup (via id AND key rows) + unknown + orphan + dangling
    // LoadNext (both id->id and key->key duplicate, plus dangling target)
    insert_edge(&conn, "m_root", "load_next", "m_child", 0);
    insert_edge(&conn, "root.node", "load_next", "child.node", 0);
    insert_edge(&conn, "root.node", "load_next", "missing.dangling", 0);
    // Related (duplicate)
    insert_edge(&conn, "m_root", "related", "m_old", 0);
    insert_edge(&conn, "root.node", "related", "old.node", 0);
    // Supersedes (duplicate)
    insert_edge(&conn, "m_root", "supersedes", "m_old", 0);
    insert_edge(&conn, "root.node", "supersedes", "old.node", 0);
    // GovernsAsset (duplicate)
    insert_edge(&conn, "m_root", "governs_asset", "asset://Data/V1", 0);
    insert_edge(&conn, "root.node", "governs_asset", "asset://Data/V1", 0);
    // RoutesSkill (duplicate)
    insert_edge(&conn, "m_root", "routes_skill", "skill.deploy", 0);
    insert_edge(&conn, "root.node", "routes_skill", "skill.deploy", 0);
    // Abstracts + SubsumedBy (both push to `related`, second hits dedup!)
    insert_edge(&conn, "m_child", "abstracts", "m_root", 0);
    insert_edge(&conn, "child.node", "subsumed_by", "root.node", 0);
    // Unknown edge kind -> ignored
    insert_edge(&conn, "m_root", "unknown_kind", "m_child", 0);
    // Orphan src_id not in nodes_by_key -> ignored
    insert_edge(&conn, "ghost.node", "related", "root.node", 0);
    // Deleted edge -> ignored
    insert_edge(&conn, "m_child", "load_next", "m_old", 1);

    let graph = MemoryGraph::build_from_db(&conn).unwrap();

    // Only active is_init nodes in init_keys
    assert_eq!(graph.init_keys, vec!["root.node".to_string()]);
    assert!(!graph.nodes_by_key.contains_key("deleted.node"));

    // Secondary indices
    assert_eq!(
        graph.by_pattern_key.get("pat.root").unwrap(),
        &vec!["root.node".to_string()]
    );
    assert_eq!(
        graph.by_related_file.get("src/main.rs").unwrap(),
        &vec!["root.node".to_string()]
    );
    assert_eq!(
        graph.by_related_symbol.get("store::open").unwrap(),
        &vec!["root.node".to_string()]
    );
    assert_eq!(
        graph.by_asset_uri.get("asset://data/v1").unwrap(),
        &vec!["root.node".to_string()]
    );
    assert_eq!(
        graph.by_asset_uri.get("skill.deploy").unwrap(),
        &vec!["root.node".to_string()]
    );

    let root = graph.nodes_by_key.get("root.node").unwrap();
    assert_eq!(root.related_files, vec!["src/Main.rs".to_string()]);
    assert_eq!(root.related_symbols, vec!["Store::open".to_string()]);
    assert_eq!(root.aliases, vec!["RootAlias".to_string()]);
    assert_eq!(
        root.load_next,
        vec!["child.node".to_string(), "missing.dangling".to_string()]
    );
    assert_eq!(root.related, vec!["old.node".to_string()]);
    assert_eq!(root.supersedes, vec!["old.node".to_string()]);
    assert_eq!(root.linked_assets, vec!["asset://Data/V1".to_string()]);
    assert_eq!(root.linked_skills, vec!["skill.deploy".to_string()]);

    let child = graph.nodes_by_key.get("child.node").unwrap();
    assert_eq!(child.reverse_load_next, vec!["root.node".to_string()]);
    assert_eq!(child.related, vec!["root.node".to_string()]);

    // resolve_key by key, by id, and missing
    assert_eq!(graph.resolve_key("root.node"), Some("root.node"));
    assert_eq!(graph.resolve_key("m_root"), Some("root.node"));
    assert_eq!(graph.resolve_key("nonexistent"), None);

    // Error paths when memory_activation_stats, memory_edges, or memory_set_items tables are missing
    conn.execute_batch(
        "INSERT INTO memory_activation_stats(memory_key, citation_days, last_cited_day, cited_days_mask, fast_energy, slow_energy, ref_ts, last_touched_at)
         VALUES ('child.node', 3, '2026-01-20', 1, 1.2, 0.8, '2026-01-20T00:00:00Z', '2026-01-20T00:00:00Z');",
    )
    .unwrap();
    // Add a second path to child.node (`root.node -> mid.node -> child.node` + `root.node -> child.node`)
    // so min_depths_from_init exercises both first-visit and already-visited branches
    insert_mem(&conn, "m_mid", "mid.node", "active", 0, "", 0);
    insert_edge(&conn, "root.node", "load_next", "mid.node", 0);
    insert_edge(&conn, "mid.node", "load_next", "child.node", 0);
    let g_act = MemoryGraph::build_from_db(&conn).unwrap();
    assert_eq!(g_act.nodes_by_key["child.node"].citation_days, 3);
    assert!(g_act.nodes_by_key["child.node"].activation_score > 0.0);
    assert_eq!(
        g_act.min_depths_from_init(&kernel_core::scope::ScopeFilter::All)["child.node"],
        1
    );
    let now_ms = kernel_store::activation::parse_ts_ms("2026-01-20T12:00:00Z").unwrap();
    let hot = g_act.recent_hot_nodes(&kernel_core::scope::ScopeFilter::All, now_ms, 72.0, 4);
    assert_eq!(hot.len(), 1);
    assert_eq!(hot[0].key, "child.node");

    conn.execute_batch("DROP TABLE memory_activation_stats;")
        .unwrap();
    assert!(MemoryGraph::build_from_db(&conn).is_err());
    conn.execute_batch("DROP TABLE memory_edges;").unwrap();
    assert!(MemoryGraph::build_from_db(&conn).is_err());
    conn.execute_batch("DROP TABLE memory_set_items;").unwrap();
    assert!(MemoryGraph::build_from_db(&conn).is_err());
}

#[test]
fn graph_routers_supersedes_overload_and_working_redlines() {
    let conn = Connection::open_in_memory().unwrap();
    configure_and_init(&conn).unwrap();

    // Domain root (is_init=1, detailed -> still router via is_init), Topic router (layer='abstract'),
    // and chain of leaves + diamond parents + inactive superseder + dangling superseder
    insert_mem(&conn, "m_dom", "dom.root", "active", 1, "", 0);
    conn.execute(
        "INSERT INTO memories(id, scope_id, key, name, title, layer, status, is_init,
            freshness_profile, description, body, pattern_key, component, kind, stage,
            actionability, recurrence_count, last_updated_at, last_confirmed_at,
            verification_status, provenance_json, body_base_op_id, revision, hlc_sort, deleted)
         VALUES ('m_top', 'personal', 'dom.topic', 'dom.topic', 'Topic Router', 'abstract', 'active', 0,
                 'workflow', 'topic guardrail', 'body', '', '', '', '', '', 1, '2026-01-01T00:00:00Z', NULL, 'verified', '{}', '', 'rev', '001', 0)",
        [],
    )
    .unwrap();
    insert_mem(&conn, "m_mid_leaf", "dom.mid-leaf", "active", 0, "", 0);
    insert_mem(&conn, "m_deep_leaf", "dom.deep-leaf", "active", 0, "", 0);
    insert_mem(&conn, "m_sup_old", "dom.old-rule", "active", 0, "", 0);
    insert_mem(&conn, "m_inact", "dom.inactive", "archived", 0, "", 0);

    for (id, key, rec) in [
        ("m_r1", "rule.one", 4i64),
        ("m_r2", "rule.two", 3i64),
        ("m_r3", "rule.three", 1i64),
    ] {
        conn.execute(
            "INSERT INTO memories(id, scope_id, key, name, title, layer, status, is_init,
                freshness_profile, description, body, pattern_key, component, kind, stage,
                actionability, recurrence_count, last_updated_at, last_confirmed_at,
                verification_status, provenance_json, body_base_op_id, revision, hlc_sort, deleted)
             VALUES (?1, 'personal', ?2, ?2, ?2, 'detailed', 'active', 0,
                     'workflow', 'guardrail desc', 'body', '', '', '', '', '', ?3, '2026-01-01T00:00:00Z', NULL, 'verified', '{}', '', 'rev', '001', 0)",
            params![id, key, rec],
        )
        .unwrap();
    }

    // Seed working-redlines across project + personal + superseded + archived + out-of-scope
    for (id, scope, key, status) in [
        ("m_wrl_per", "personal", "personal.working-redlines", "active"),
        (
            "m_wrl_prj",
            "project:github.com/org/alpha",
            "alpha.working-redlines",
            "active",
        ),
        (
            "m_wrl_oth",
            "project:github.com/org/beta",
            "beta.working-redlines",
            "active",
        ),
        ("m_wrl_sup", "personal", "legacy.working-redlines", "active"),
        ("m_wrl_arc", "personal", "archived.working-redlines", "archived"),
    ] {
        conn.execute(
            "INSERT INTO memories(id, scope_id, key, name, title, layer, status, is_init,
                freshness_profile, description, body, pattern_key, component, kind, stage,
                actionability, recurrence_count, last_updated_at, last_confirmed_at,
                verification_status, provenance_json, body_base_op_id, revision, hlc_sort, deleted)
             VALUES (?1, ?2, ?3, ?3, ?3, 'detailed', ?4, 0,
                     'workflow', 'redlines', '- line 1', '', '', '', '', '', 1, '2026-01-01T00:00:00Z', NULL, 'verified', '{}', '', 'rev', '001', 0)",
            params![id, scope, key, status],
        )
        .unwrap();
    }

    // Diamond chain: dom.root -> dom.topic -> dom.mid-leaf -> dom.deep-leaf, plus dom.root -> dom.mid2-leaf -> dom.deep-leaf (2 governing routers + 2 overloaded routers!)
    insert_mem(&conn, "m_mid2", "dom.mid2-leaf", "active", 0, "", 0);
    insert_edge(&conn, "dom.root", "load_next", "dom.topic", 0);
    insert_edge(&conn, "dom.root", "load_next", "dom.mid2-leaf", 0);
    insert_edge(&conn, "dom.root", "load_next", "rule.one", 0);
    insert_edge(&conn, "dom.root", "load_next", "rule.two", 0);
    insert_edge(&conn, "dom.root", "load_next", "rule.three", 0);
    insert_edge(&conn, "dom.topic", "load_next", "dom.mid-leaf", 0);
    insert_edge(&conn, "dom.topic", "load_next", "dom.mid2-leaf", 0);
    insert_edge(&conn, "dom.mid-leaf", "load_next", "dom.deep-leaf", 0);
    insert_edge(&conn, "dom.mid2-leaf", "load_next", "dom.deep-leaf", 0);
    insert_edge(&conn, "dom.topic", "load_next", "rule.one", 0);
    insert_edge(&conn, "dom.topic", "load_next", "rule.two", 0);
    insert_edge(&conn, "dom.topic", "load_next", "rule.three", 0);

    // Supersedes: active rule.one supersedes dom.old-rule, legacy.working-redlines, AND dangling target; inactive node supersedes rule.two (ignored!)
    insert_edge(&conn, "rule.one", "supersedes", "dom.old-rule", 0);
    insert_edge(&conn, "rule.one", "supersedes", "legacy.working-redlines", 0);
    insert_edge(&conn, "rule.one", "supersedes", "dangling.target", 0);
    insert_edge(&conn, "dom.inactive", "supersedes", "rule.two", 0);

    // Seed a second init root + higher activation on detailed `rule.one` than abstract `dom.topic`
    // to verify `init_keys` sorts purely by activation while `load_next` prioritizes `abstract` routers first!
    insert_mem(&conn, "m_dom2", "other.root", "active", 1, "", 0);
    conn.execute_batch(
        "INSERT INTO memory_activation_stats(memory_key, citation_days, last_cited_day, cited_days_mask, fast_energy, slow_energy, ref_ts, last_touched_at)
         VALUES
            ('other.root', 2, '2026-01-20', 1, 2.0, 1.0, '2026-01-20T00:00:00Z', '2026-01-20T00:00:00Z'),
            ('rule.one', 5, '2026-01-20', 1, 4.0, 2.0, '2026-01-20T00:00:00Z', '2026-01-20T00:00:00Z');",
    )
    .unwrap();

    let g = MemoryGraph::build_from_db(&conn).unwrap();

    assert_eq!(
        g.init_keys,
        vec!["other.root".to_string(), "dom.root".to_string()]
    );
    assert_eq!(g.nodes_by_key["dom.root"].load_next[0], "dom.topic");
    assert_eq!(g.nodes_by_key["dom.root"].load_next[1], "rule.one");

    // superseded_by populated only from active superseder
    assert_eq!(g.nodes_by_key["dom.old-rule"].superseded_by, vec!["rule.one"]);
    assert!(g.nodes_by_key["rule.two"].superseded_by.is_empty());

    // nearest_router_keys & governing_routers
    assert!(g.nearest_router_keys("missing.key").is_empty());
    assert_eq!(g.nearest_router_keys("dom.topic"), vec!["dom.topic"]);
    assert_eq!(
        g.nearest_router_keys("dom.deep-leaf"),
        vec!["dom.root", "dom.topic"]
    );
    assert!(g.governing_routers("missing.key", &ScopeFilter::All).is_empty());
    let gov = g.governing_routers("dom.deep-leaf", &ScopeFilter::All);
    assert_eq!(gov.len(), 2);
    assert_eq!(gov[1].key, "dom.topic");
    assert_eq!(gov[1].description, "topic guardrail");

    // working_redline_keys: project-scoped first, personal second; excludes superseded, archived, and out-of-scope
    let layered = ScopeFilter::Layered {
        project: "project:github.com/org/alpha".into(),
    };
    assert_eq!(
        g.working_redline_keys(&layered),
        vec![
            "alpha.working-redlines".to_string(),
            "personal.working-redlines".to_string(),
        ]
    );

    // overloaded_routers
    let overloaded = g.overloaded_routers(&ScopeFilter::All, 3);
    assert_eq!(overloaded.len(), 2);
    assert_eq!(overloaded[0].router_key, "dom.topic");
    assert_eq!(overloaded[0].direct_leaf_count, 5);
    assert_eq!(overloaded[1].router_key, "dom.root");
    assert_eq!(overloaded[1].direct_leaf_count, 4);
}
