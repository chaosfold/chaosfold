//! Permanent regression suite for `kernel-app::knowledge` (`P1-1`, `P1-2`, `P1-3`, `P1-4`, `Tx-CAS`).

use kernel_app::common::{ControlPlaneError, RequestFacts};
use kernel_app::knowledge::*;
use kernel_core::models::{new_ulid, EdgeKind};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn test_facts(scope: Option<&str>) -> RequestFacts {
    RequestFacts {
        actor: ActorRef {
            kind: "agent".into(),
            client: "knowledge-test".into(),
            session_id: Some("ses-kn-test".into()),
        },
        header_scope: scope.map(ToString::to_string),
        header_cwd: None,
        header_session_id: Some("ses-kn-test".into()),
        if_match_revision: None,
    }
}

fn copy_and_ingest(
    src_home: &Path,
    dst_home: &Path,
    dst_store: &Store,
    segs: &[PathBuf],
) {
    let mut local_paths = Vec::with_capacity(segs.len());
    for seg in segs {
        let rel = seg
            .strip_prefix(src_home)
            .expect("segment inside source home");
        let dst = dst_home.join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::copy(seg, &dst).unwrap();
        local_paths.push(dst);
    }
    dst_store.ingest_remote_segments(&local_paths).unwrap();
}

#[test]
fn p1_1_three_replica_rebalance_preserves_conflicts_and_converges_out_of_order() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    let dir_c = TempDir::new().unwrap();
    let store_a = Store::open(dir_a.path()).unwrap();
    let store_b = Store::open(dir_b.path()).unwrap();
    let store_c = Store::open(dir_c.path()).unwrap();
    let facts = test_facts(Some("personal"));

    // Seed personal.root, a high-fanout detailed hub (`demo.hub` with 5 active children),
    // and a leaf-only `is_init` node (`demo.leaf-init`) so rebalance executes BOTH promote & demote!
    upsert_memory(
        &store_a,
        &facts,
        "personal.root",
        UpsertMemoryInput {
            title: Some("Personal Root".into()),
            body: Some("Root body".into()),
            scope_id: Some("personal".into()),
            ..Default::default()
        },
    )
    .unwrap();
    upsert_memory(
        &store_a,
        &facts,
        "demo.hub",
        UpsertMemoryInput {
            title: Some("Hub Node".into()),
            description: Some("Base hub desc".into()),
            body: Some("Base hub body".into()),
            layer: Some("detailed".into()),
            add_parents: vec!["personal.root".into()],
            scope_id: Some("personal".into()),
            ..Default::default()
        },
    )
    .unwrap();
    // Create 5 children linked directly under `demo.hub` (via raw EdgeAdd so `demo.hub` starts as detailed with fanout >= 5)
    for i in 0..5 {
        let child_key = format!("demo.child-{i}");
        upsert_memory(
            &store_a,
            &facts,
            &child_key,
            UpsertMemoryInput {
                title: Some(format!("Child {i}")),
                body: Some(format!("Child body {i}")),
                scope_id: Some("personal".into()),
                ..Default::default()
            },
        )
        .unwrap();
        store_a
            .commit_ops(
                facts.actor.clone(),
                Some("personal"),
                vec![OpPayload::EdgeAdd {
                    src_id: "demo.hub".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: child_key,
                }],
            )
            .unwrap();
    }
    // Seed a detailed is_init leaf (created directly with is_init=true + layer="detailed" via store op to test demote)
    store_a
        .commit_ops(
            facts.actor.clone(),
            Some("personal"),
            vec![OpPayload::MemoryUpsert {
                id: new_ulid(),
                key: "demo.leaf-init".into(),
                name: "demo-leaf-init".into(),
                title: "Leaf Init".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: true,
                freshness_profile: "conceptual".into(),
                description: "Base leaf desc".into(),
                body: "Base leaf body".into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                last_updated_at: "2026-02-14T10:00:00Z".into(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
        )
        .unwrap();

    let seg_seed = store_a.seal_wal().unwrap().unwrap();
    copy_and_ingest(dir_a.path(), dir_b.path(), &store_b, std::slice::from_ref(&seg_seed));
    copy_and_ingest(dir_a.path(), dir_c.path(), &store_c, std::slice::from_ref(&seg_seed));

    // Concurrent edits on A and B for BOTH `demo.hub` (via upsert_memory) and legacy detailed
    // `is_init` node `demo.leaf-init` (preserving `layer = "detailed", is_init = true` so
    // auto-demote genuinely executes and preserves conflicts).
    upsert_memory(
        &store_a,
        &facts,
        "demo.hub",
        UpsertMemoryInput {
            body: Some("Hub body from A".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let leaf_base_a = store_a.get_memory("demo.leaf-init").unwrap().unwrap();
    let leaf_causal_a = store_a.memory_base_op_id(&leaf_base_a.id, true).unwrap();
    store_a
        .commit_ops(
            facts.actor.clone(),
            Some("personal"),
            vec![OpPayload::MemoryUpsert {
                id: leaf_base_a.id.clone(),
                key: leaf_base_a.key.clone(),
                name: leaf_base_a.name.clone(),
                title: leaf_base_a.title.clone(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: true,
                freshness_profile: leaf_base_a.freshness_profile.clone(),
                description: leaf_base_a.description.clone(),
                body: "Leaf body from A".into(),
                base_op_id: leaf_causal_a,
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 2,
                last_updated_at: "2026-02-14T10:01:00Z".into(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
        )
        .unwrap();
    let seg_a_edit = store_a.seal_wal().unwrap().unwrap();

    std::thread::sleep(std::time::Duration::from_millis(5));
    upsert_memory(
        &store_b,
        &facts,
        "demo.hub",
        UpsertMemoryInput {
            body: Some("Hub body from B".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let leaf_base_b = store_b.get_memory("demo.leaf-init").unwrap().unwrap();
    let leaf_causal_b = store_b.memory_base_op_id(&leaf_base_b.id, true).unwrap();
    store_b
        .commit_ops(
            facts.actor.clone(),
            Some("personal"),
            vec![OpPayload::MemoryUpsert {
                id: leaf_base_b.id.clone(),
                key: leaf_base_b.key.clone(),
                name: leaf_base_b.name.clone(),
                title: leaf_base_b.title.clone(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: true,
                freshness_profile: leaf_base_b.freshness_profile.clone(),
                description: leaf_base_b.description.clone(),
                body: "Leaf body from B".into(),
                base_op_id: leaf_causal_b,
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 2,
                last_updated_at: "2026-02-14T10:02:00Z".into(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
        )
        .unwrap();
    let seg_b_edit = store_b.seal_wal().unwrap().unwrap();

    // A receives B's edits -> both nodes now have 1 unresolved conflict branch
    copy_and_ingest(dir_b.path(), dir_a.path(), &store_a, std::slice::from_ref(&seg_b_edit));
    assert_eq!(store_a.get_memory("demo.hub").unwrap().unwrap().conflict_branches.len(), 1);
    assert_eq!(store_a.get_memory("demo.leaf-init").unwrap().unwrap().conflict_branches.len(), 1);

    // Metadata-only tag addition keeps conflict branch intact
    upsert_memory(
        &store_a,
        &facts,
        "demo.hub",
        UpsertMemoryInput {
            add_tags: vec!["triage".into()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(store_a.get_memory("demo.hub").unwrap().unwrap().conflict_branches.len(), 1);

    // Real non-noop rebalance (auto-promote demo.hub + auto-demote demo.leaf-init)
    let rebal = rebalance_memories(
        &store_a,
        &facts,
        RebalanceMemoriesInput {
            dry_run: false,
            scope: Some("personal".into()),
            groups: vec![],
        },
    )
    .unwrap();
    match rebal {
        RebalanceMemoriesOutcome::Flatten {
            promoted_routers,
            demoted_inits,
            ..
        } => {
            assert!(promoted_routers.contains(&"demo.hub".to_string()));
            assert!(demoted_inits.contains(&"demo.leaf-init".to_string()));
        }
        other => panic!("expected Flatten, got {other:?}"),
    }
    let hub_a = store_a.get_memory("demo.hub").unwrap().unwrap();
    assert_eq!(hub_a.layer, "abstract");
    assert_eq!(
        hub_a.conflict_branches.len(),
        1,
        "auto-promote rebalance MUST preserve unresolved conflict branch"
    );
    let leaf_a = store_a.get_memory("demo.leaf-init").unwrap().unwrap();
    assert!(!leaf_a.is_init);
    assert_eq!(
        leaf_a.conflict_branches.len(),
        1,
        "auto-demote rebalance MUST preserve unresolved conflict branch"
    );

    // Manual group plan updating existing router with same description also preserves conflicts & is_init
    let manual = rebalance_memories(
        &store_a,
        &facts,
        RebalanceMemoriesInput {
            dry_run: false,
            scope: Some("personal".into()),
            groups: vec![RebalanceGroupInput {
                router_key: "demo.hub".into(),
                parent_root_key: "personal.root".into(),
                title: "Hub Renamed".into(),
                description: String::new(),
                member_keys: vec!["demo.child-0".into()],
                supersede_pairs: vec![],
            }],
        },
    )
    .unwrap();
    assert!(matches!(manual, RebalanceMemoriesOutcome::ApplyPlan { .. }));
    assert_eq!(
        store_a.get_memory("demo.hub").unwrap().unwrap().conflict_branches.len(),
        1,
        "manual plan metadata update MUST preserve unresolved conflict branch"
    );

    let seg_a_rebal = store_a.seal_wal().unwrap().unwrap();

    // Deliver segments to C in reverse/out-of-order: [seg_a_rebal, seg_b_edit, seg_a_edit]
    copy_and_ingest(dir_a.path(), dir_c.path(), &store_c, std::slice::from_ref(&seg_a_rebal));
    copy_and_ingest(dir_b.path(), dir_c.path(), &store_c, std::slice::from_ref(&seg_b_edit));
    copy_and_ingest(dir_a.path(), dir_c.path(), &store_c, std::slice::from_ref(&seg_a_edit));
    // And sync A's segments to B
    copy_and_ingest(dir_a.path(), dir_b.path(), &store_b, &[seg_a_edit, seg_a_rebal]);

    let diff_ac = store_a.diff_control_plane_with(&store_c, false).unwrap();
    assert!(diff_ac.is_empty(), "Replica A != Replica C after out-of-order rebalance: {diff_ac:#?}");
    let diff_bc = store_b.diff_control_plane_with(&store_c, false).unwrap();
    assert!(diff_bc.is_empty(), "Replica B != Replica C after out-of-order rebalance: {diff_bc:#?}");

    for (name, st) in [("A", &store_a), ("B", &store_b), ("C", &store_c)] {
        let doc = st.doctor_verify().unwrap();
        assert!(doc.ok, "doctor_verify failed on replica {name}: {:?}", doc.count_mismatches);
    }
}

#[test]
fn p1_2_cold_default_root_preserves_body_and_all_paths_prevent_self_edges() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let facts = test_facts(Some("personal"));

    // 1. Cold-start creation of `personal.root` directly preserves user body, promotes is_init, 0 self-edges
    let root_out = upsert_memory(
        &store,
        &facts,
        "personal.root",
        UpsertMemoryInput {
            title: Some("My Personal Root".into()),
            description: Some("User authored root".into()),
            body: Some("Critical personal body content.".into()),
            scope_id: Some("personal".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let root_mem = root_out.memory.expect("committed root");
    assert_eq!(root_mem.body, "Critical personal body content.");
    assert!(root_mem.is_init);
    assert_eq!(root_mem.layer, "abstract");
    assert!(
        !root_mem.edges.iter().any(|e| e.dst_id == "personal.root"),
        "cold default root must never have a self-edge: {:?}",
        root_mem.edges
    );

    // 2. Explicit self-edge via key AND via ULID is skipped cleanly
    let leaf_out = upsert_memory(
        &store,
        &facts,
        "personal.leaf-a",
        UpsertMemoryInput {
            title: Some("Leaf A".into()),
            body: Some("Leaf A body".into()),
            add_parents: vec!["personal.root".into()],
            add_load_next: vec!["personal.leaf-a".into()],
            add_edges: vec![EdgeInput {
                kind: "related".into(),
                dst: "personal.leaf-a".into(),
            }],
            ..Default::default()
        },
    )
    .unwrap();
    let leaf_id = leaf_out.id.clone();
    upsert_memory(
        &store,
        &facts,
        "personal.leaf-a",
        UpsertMemoryInput {
            add_related: vec![leaf_id],
            ..Default::default()
        },
    )
    .unwrap();
    let leaf_mem = store.get_memory("personal.leaf-a").unwrap().unwrap();
    assert!(
        !leaf_mem.edges.iter().any(|e| e.dst_id == "personal.leaf-a" || e.dst_id == leaf_mem.id),
        "explicit self-edges by key or ID must be prevented: {:?}",
        leaf_mem.edges
    );

    // 3. `R -> child` then updating `R` with `add_parents: ["child"]` creates ZERO self-edges!
    upsert_memory(
        &store,
        &facts,
        "personal.router-r",
        UpsertMemoryInput {
            title: Some("Router R".into()),
            layer: Some("abstract".into()),
            add_parents: vec!["personal.root".into()],
            ..Default::default()
        },
    )
    .unwrap();
    upsert_memory(
        &store,
        &facts,
        "personal.child-c",
        UpsertMemoryInput {
            title: Some("Child C".into()),
            add_parents: vec!["personal.router-r".into()],
            ..Default::default()
        },
    )
    .unwrap();
    upsert_memory(
        &store,
        &facts,
        "personal.router-r",
        UpsertMemoryInput {
            add_parents: vec!["personal.child-c".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let r_node = store.get_memory("personal.router-r").unwrap().unwrap();
    assert!(
        !r_node.edges.iter().any(|e| e.dst_id == "personal.router-r"),
        "rehome must never produce self-edge on R: {:?}",
        r_node.edges
    );

    // 4. Legacy self-edge cleanup via remove_edges still works
    store
        .commit_ops(
            facts.actor.clone(),
            Some("personal"),
            vec![OpPayload::EdgeAdd {
                src_id: "personal.leaf-a".into(),
                kind: EdgeKind::Related,
                dst_id: "personal.leaf-a".into(),
            }],
        )
        .unwrap();
    assert!(store
        .get_memory("personal.leaf-a")
        .unwrap()
        .unwrap()
        .edges
        .iter()
        .any(|e| e.dst_id == "personal.leaf-a"));
    upsert_memory(
        &store,
        &facts,
        "personal.leaf-a",
        UpsertMemoryInput {
            remove_edges: vec![EdgeInput {
                kind: "related".into(),
                dst: "personal.leaf-a".into(),
            }],
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!store
        .get_memory("personal.leaf-a")
        .unwrap()
        .unwrap()
        .edges
        .iter()
        .any(|e| e.dst_id == "personal.leaf-a"));
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn p1_3_update_by_id_and_alias_id_preserves_canonical_key_while_search_aliases_stay_search_only() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let facts = test_facts(Some("personal"));

    let created = upsert_memory(
        &store,
        &facts,
        "demo.canonical-key",
        UpsertMemoryInput {
            title: Some("Canonical Memory".into()),
            body: Some("Initial body".into()),
            add_aliases: vec!["search-only-nick".into()],
            add_tags: vec!["initial-tag".into()],
            add_related_files: vec!["src/lib.rs".into()],
            scope_id: Some("personal".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let real_ulid = created.id.clone();
    let created_mem = created.memory.as_ref().expect("created memory");
    assert!(created_mem.aliases.contains(&"search-only-nick".to_string()));
    assert!(created_mem.tags.contains(&"initial-tag".to_string()));
    assert!(created_mem.related_files.contains(&"src/lib.rs".to_string()));

    // Update by real ULID -> original key intact, no orphan ID-key row, parent load_next intact!
    let by_id = upsert_memory(
        &store,
        &facts,
        &real_ulid,
        UpsertMemoryInput {
            add_tags: vec!["updated-by-id".into()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(by_id.key, "demo.canonical-key");
    assert_eq!(by_id.id, real_ulid);
    let fetched = store.get_memory("demo.canonical-key").unwrap().unwrap();
    assert!(fetched.tags.contains(&"updated-by-id".to_string()));
    assert_eq!(
        store.list_memories(true).unwrap().iter().filter(|m| m.key == real_ulid).count(),
        0,
        "must not create orphan row keyed by ULID"
    );
    assert!(store.graph().nodes_by_key["personal.root"]
        .load_next
        .contains(&"demo.canonical-key".to_string()));

    // Conflicting path_key vs body key is rejected cleanly
    let conflict_err = upsert_memory(
        &store,
        &facts,
        "demo.canonical-key",
        UpsertMemoryInput {
            key: Some("demo.hijack-key".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(conflict_err, ControlPlaneError::BadRequest(_)));

    // Search alias is NEVER treated as update identity
    let alias_out = upsert_memory(
        &store,
        &facts,
        "search-only-nick",
        UpsertMemoryInput {
            title: Some("Separate Node".into()),
            body: Some("Different body".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(alias_out.key, "search-only-nick");
    assert_ne!(alias_out.id, real_ulid);
    assert_eq!(
        store.get_memory("demo.canonical-key").unwrap().unwrap().body,
        "Initial body"
    );

    // Historical `memory_id_aliases` converged ID resolves to canonical key & ID on update
    let dir_peer = TempDir::new().unwrap();
    let peer = Store::open(dir_peer.path()).unwrap();
    let id_a = "01AAAAAAAAAAAAAAAAAAAAAAAA".to_string();
    let id_b = "01ZZZZZZZZZZZZZZZZZZZZZZZZ".to_string();
    store
        .commit_ops(
            facts.actor.clone(),
            Some("personal"),
            vec![OpPayload::MemoryUpsert {
                id: id_a.clone(),
                key: "demo.converged".into(),
                name: "demo-converged".into(),
                title: "A".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: "d".into(),
                body: "b".into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                last_updated_at: "2026-02-14T10:00:00Z".into(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
        )
        .unwrap();
    peer.commit_ops(
        facts.actor.clone(),
        Some("personal"),
        vec![OpPayload::MemoryUpsert {
            id: id_b.clone(),
            key: "demo.converged".into(),
            name: "demo-converged".into(),
            title: "B".into(),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "d".into(),
            body: "b2".into(),
            base_op_id: String::new(),
            causality: None,
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: "2026-02-14T10:01:00Z".into(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        }],
    )
    .unwrap();
    let peer_seg = peer.seal_wal().unwrap().unwrap();
    copy_and_ingest(dir_peer.path(), dir.path(), &store, &[peer_seg]);

    // Update via losing alias ID `id_b` -> resolves to canonical `id_a` and preserves `demo.converged`!
    let alias_upd = upsert_memory(
        &store,
        &facts,
        &id_b,
        UpsertMemoryInput {
            add_tags: vec!["via-alias-id".into()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(alias_upd.key, "demo.converged");
    assert_eq!(alias_upd.id, id_a);
    assert!(store
        .get_memory(&id_b)
        .unwrap()
        .unwrap()
        .tags
        .contains(&"via-alias-id".to_string()));
}

#[test]
fn p1_4_multi_org_same_basename_roots_do_not_collide_and_handle_occupancy_and_scope_merge() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let scope_a = "project:github.com/org-a/app";
    let scope_b = "project:github.com/org-b/app";

    let out_a = upsert_memory(
        &store,
        &test_facts(Some(scope_a)),
        "org-a.leaf",
        UpsertMemoryInput {
            title: Some("Org A Leaf".into()),
            body: Some("Org A body".into()),
            scope_id: Some(scope_a.into()),
            ..Default::default()
        },
    )
    .unwrap();
    let out_b = upsert_memory(
        &store,
        &test_facts(Some(scope_b)),
        "org-b.leaf",
        UpsertMemoryInput {
            title: Some("Org B Leaf".into()),
            body: Some("Org B body".into()),
            scope_id: Some(scope_b.into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(out_a.graph_connectivity.reachable_from_init);
    assert!(out_b.graph_connectivity.reachable_from_init);
    let root_a = &out_a.graph_connectivity.parents[0];
    let root_b = &out_b.graph_connectivity.parents[0];
    assert_ne!(root_a, root_b, "same-basename repos under different orgs must get distinct roots");
    assert!(root_a.starts_with("app-") && root_a.ends_with(".root"));
    assert!(root_b.starts_with("app-") && root_b.ends_with(".root"));

    // Occupancy disambiguation: pre-occupy the deterministic root key for org-c/app with a personal non-init node
    let scope_c = "project:github.com/org-c/app";
    let (cand_c, _) = deterministic_root_key_for_scope(scope_c);
    upsert_memory(
        &store,
        &test_facts(Some("personal")),
        &cand_c,
        UpsertMemoryInput {
            title: Some("Unrelated Occupied Node".into()),
            body: Some("Keep untouched".into()),
            scope_id: Some("personal".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let out_c = upsert_memory(
        &store,
        &test_facts(Some(scope_c)),
        "org-c.leaf",
        UpsertMemoryInput {
            title: Some("Org C Leaf".into()),
            scope_id: Some(scope_c.into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(out_c.graph_connectivity.reachable_from_init);
    let root_c = &out_c.graph_connectivity.parents[0];
    assert!(root_c.ends_with("-2.root"), "expected -2.root disambiguation, got: {root_c}");
    assert_eq!(store.get_memory(&cand_c).unwrap().unwrap().body, "Keep untouched");

    // ScopeMerged leaving 2 active is_init roots in `scope_b` deterministically selects `scope_b`'s canonical root
    store
        .merge_scope(scope_a, scope_b, ActorRef::default())
        .unwrap();
    let g = store.graph();
    assert_eq!(
        find_existing_scope_root(&g, scope_b).as_deref(),
        Some(root_b.as_str())
    );
}

#[test]
fn tx_cas_reflection_guard_and_learning_and_daily_services_work_end_to_end() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let facts = test_facts(Some("personal"));

    // 1. Stale reflection proposal auto-resolves with pending CAS; rejected proposal stays rejected
    upsert_memory(
        &store,
        &facts,
        "demo.stale-target",
        UpsertMemoryInput {
            title: Some("Stale Target".into()),
            body: Some("Old".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let p_pending = format!("rfp_{}", new_ulid());
    let p_rejected = format!("rfp_{}", new_ulid());
    store
        .commit_ops(
            facts.actor.clone(),
            Some("personal"),
            vec![
                OpPayload::ReflectionProposalUpsert {
                    id: p_pending.clone(),
                    kind: "fix_stale".into(),
                    status: "pending".into(),
                    title: "Fix stale 1".into(),
                    rationale: "stale".into(),
                    target_memory_key: "demo.stale-target".into(),
                    payload: json!({}),
                    source_trace_ids: vec![],
                    source_learning_ids: vec![],
                    source_turn_refs: vec![],
                    dream_run_id: None,
                    timestamp: "2026-02-14T10:00:00Z".into(),
                },
                OpPayload::ReflectionProposalUpsert {
                    id: p_rejected.clone(),
                    kind: "fix_stale".into(),
                    status: "pending".into(),
                    title: "Fix stale 2".into(),
                    rationale: "stale".into(),
                    target_memory_key: "demo.stale-target".into(),
                    payload: json!({}),
                    source_trace_ids: vec![],
                    source_learning_ids: vec![],
                    source_turn_refs: vec![],
                    dream_run_id: None,
                    timestamp: "2026-02-14T10:00:01Z".into(),
                },
                OpPayload::ReflectionProposalResolve {
                    id: p_rejected.clone(),
                    status: "rejected".into(),
                    timestamp: "2026-02-14T10:00:02Z".into(),
                },
            ],
        )
        .unwrap();
    upsert_memory(
        &store,
        &facts,
        "demo.stale-target",
        UpsertMemoryInput {
            body: Some("Refreshed body".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        store.get_reflection_proposal(&p_pending).unwrap().unwrap().status,
        "applied"
    );
    assert_eq!(
        store.get_reflection_proposal(&p_rejected).unwrap().unwrap().status,
        "rejected"
    );

    // 2. Learning capture, conditional update (including 409 mismatch), and batch archive
    let cap = capture_learning(
        &store,
        &facts,
        CaptureLearningInput {
            summary: "Always preserve Decimal precision".into(),
            learning_type: "correction".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let bad_rev = update_learning_status(
        &store,
        &facts,
        &cap.id,
        UpdateLearningStatusInput {
            status: "curated".into(),
            promoted_memory_ids: vec![],
            expected_revision: Some("stale_token".into()),
        },
    )
    .unwrap_err();
    assert!(matches!(bad_rev, ControlPlaneError::RevisionConflict { .. }));
    let ok_upd = update_learning_status(
        &store,
        &facts,
        &cap.id,
        UpdateLearningStatusInput {
            status: "curated".into(),
            promoted_memory_ids: vec!["demo.stale-target".into()],
            expected_revision: None,
        },
    )
    .unwrap();
    assert_eq!(ok_upd.status, "curated");

    let dry = archive_learnings_batch(
        &store,
        &facts,
        ArchiveLearningsBatchInput {
            ids: vec![cap.id.clone()],
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(matches!(dry, ArchiveLearningsBatchOutcome::DryRun { matched, .. } if matched.len() == 1));
    let live = archive_learnings_batch(
        &store,
        &facts,
        ArchiveLearningsBatchInput {
            ids: vec![cap.id.clone()],
            dry_run: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(matches!(live, ArchiveLearningsBatchOutcome::Archived { archived_ids, .. } if archived_ids == vec![cap.id.clone()]));
    assert!(parse_archive_before_cutoff("30d", chrono::Utc::now()).is_ok());
    assert!(parse_archive_before_cutoff("bad-cutoff", chrono::Utc::now()).is_err());

    // 3. Daily note upsert + CAS conflict + range rejection
    let range_err = upsert_daily_note(&store, &facts, "2026-02-10..2026-02-14", Default::default())
        .unwrap_err();
    assert!(matches!(range_err, ControlPlaneError::BadRequest(_)));
    let dn1 = upsert_daily_note(
        &store,
        &facts,
        "2026-02-14",
        UpsertDailyNoteInput {
            headline: Some("Shipped Knowledge closure".into()),
            summary: Some("All P1s fixed".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let rev1 = dn1.note.as_ref().unwrap().revision.clone();
    let dn_conflict = upsert_daily_note(
        &store,
        &facts,
        "2026-02-14",
        UpsertDailyNoteInput {
            headline: Some("Stale".into()),
            expected_revision: Some("wrong_rev".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(dn_conflict, ControlPlaneError::RevisionConflict { .. }));
    let dn2 = upsert_daily_note(
        &store,
        &facts,
        "2026-02-14",
        UpsertDailyNoteInput {
            user_notes: Some("Verified".into()),
            expected_revision: Some(rev1),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(dn2.note.as_ref().unwrap().headline, "Shipped Knowledge closure");
    assert_eq!(dn2.note.as_ref().unwrap().user_notes, "Verified");

    // Cross-scope caller (`project:beta`) MUST NOT overwrite or reassign a `project:alpha`-owned
    // daily note (returns Forbidden), whereas an unscoped caller preserves original scope when
    // `scope_id` is omitted and receives BadRequest on explicit mismatched reassignment.
    let mut facts_alpha = facts.clone();
    facts_alpha.header_scope = Some("project:alpha".into());
    let mut facts_beta = facts.clone();
    facts_beta.header_scope = Some("project:beta".into());
    let dn_a = upsert_daily_note(
        &store,
        &facts_alpha,
        "2026-02-15",
        UpsertDailyNoteInput {
            headline: Some("Alpha Headline".into()),
            summary: Some("Alpha Summary".into()),
            user_notes: Some("Alpha Notes".into()),
            tags: Some(vec!["alpha".into()]),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(dn_a.note.as_ref().unwrap().scope_id, "project:alpha");
    let dn_b_explicit = upsert_daily_note(
        &store,
        &facts_beta,
        "2026-02-15",
        UpsertDailyNoteInput {
            headline: Some("Hijack Headline".into()),
            scope_id: Some("project:beta".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(dn_b_explicit, ControlPlaneError::Forbidden(_)));
    let dn_b_omitted = upsert_daily_note(
        &store,
        &facts_beta,
        "2026-02-15",
        UpsertDailyNoteInput {
            headline: Some("Hijack Omitted Scope".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(dn_b_omitted, ControlPlaneError::Forbidden(_)));
    let facts_unscoped = test_facts(None);
    let dn_unscoped_reject = upsert_daily_note(
        &store,
        &facts_unscoped,
        "2026-02-15",
        UpsertDailyNoteInput {
            headline: Some("Reassign Headline".into()),
            scope_id: Some("project:beta".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(dn_unscoped_reject, ControlPlaneError::BadRequest(_)));
    let dn_unscoped_partial = upsert_daily_note(
        &store,
        &facts_unscoped,
        "2026-02-15",
        UpsertDailyNoteInput {
            headline: Some("Updated Space-Global Headline".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let updated_note = dn_unscoped_partial.note.as_ref().unwrap();
    assert_eq!(updated_note.scope_id, "project:alpha");
    assert_eq!(updated_note.headline, "Updated Space-Global Headline");
    assert_eq!(updated_note.summary, "Alpha Summary");
    assert_eq!(updated_note.user_notes, "Alpha Notes");
    assert!(store.list_memories(true).unwrap().len() >= 1);
    assert!(store.search_learnings(&kernel_store::LearningSearchFilter { query: None, status: Some("archived"), learning_type: None, source_slug: None, limit: 10, offset: 0 }, &ScopeFilter::All).unwrap().1 >= 1);

    // 4. P2-04: Adding an edge by target ULID ID and removing it by the SAME ULID ID must remove the canonical edge
    let dst = upsert_memory(
        &store,
        &facts,
        "personal.edge-target",
        UpsertMemoryInput {
            title: Some("Edge Target".into()),
            body: Some("Target body".into()),
            add_parents: vec!["personal.root".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let src = upsert_memory(
        &store,
        &facts,
        "personal.edge-source",
        UpsertMemoryInput {
            title: Some("Edge Source".into()),
            body: Some("Source body".into()),
            add_parents: vec!["personal.root".into()],
            add_edges: vec![EdgeInput {
                kind: "related".into(),
                dst: dst.id.clone(),
            }],
            ..Default::default()
        },
    )
    .unwrap();
    let g_added = store.graph();
    assert!(
        g_added
            .nodes_by_key
            .get(&src.key)
            .is_some_and(|n| n.related.iter().any(|k| k == &dst.key)),
        "add_edges by ULID must land on canonical target key"
    );
    upsert_memory(
        &store,
        &facts,
        &src.key,
        UpsertMemoryInput {
            remove_edges: vec![EdgeInput {
                kind: "related".into(),
                dst: dst.id.clone(),
            }],
            ..Default::default()
        },
    )
    .unwrap();
    let g_removed = store.graph();
    assert!(
        !g_removed
            .nodes_by_key
            .get(&src.key)
            .is_some_and(|n| n.related.iter().any(|k| k == &dst.key)),
        "remove_edges by ULID must normalize and remove canonical edge"
    );
}

#[test]
fn w4_1_s7_01_promote_append_preserves_existing_memory_and_enforces_cas_and_learning_checks() {
    let tmp = TempDir::new().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let facts = RequestFacts::default();

    // Seed an existing rich memory and two learnings (one inbox, one archived).
    let existing = upsert_memory(
        &store,
        &facts,
        "personal.db-runbook",
        UpsertMemoryInput {
            title: Some("Original DB Runbook".into()),
            description: Some("Original critical description".into()),
            body: Some("# Runbook\nKeep original steps intact.".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let orig_rev = existing.revision.clone().unwrap();

    let lrn_ok = capture_learning(
        &store,
        &facts,
        CaptureLearningInput {
            summary: "Check WAL checkpoint busy row".into(),
            details: "Verify busy == 0 explicitly.".into(),
            why_reusable: "Prevents silent truncation skip.".into(),
            learning_type: "correction".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let lrn_arch = capture_learning(
        &store,
        &facts,
        CaptureLearningInput {
            summary: "Obsolete note".into(),
            details: "Archived".into(),
            why_reusable: "Old".into(),
            learning_type: "observation".into(),
            ..Default::default()
        },
    )
    .unwrap();
    update_learning_status(
        &store,
        &facts,
        &lrn_arch.id,
        UpdateLearningStatusInput {
            status: "archived".into(),
            ..Default::default()
        },
    )
    .unwrap();

    // 1. Omitting expected_revision on promote_append fails closed (400 BadRequest).
    let no_rev = upsert_memory(
        &store,
        &facts,
        "personal.db-runbook",
        UpsertMemoryInput {
            body: Some("New snippet".into()),
            promote_learning_ids: vec![lrn_ok.id.clone()],
            promote_append: true,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(no_rev, ControlPlaneError::BadRequest(_)));

    // 2. Missing or archived learning fails closed (404 / 409).
    let missing_lrn = upsert_memory(
        &store,
        &facts,
        "personal.db-runbook",
        UpsertMemoryInput {
            body: Some("New snippet".into()),
            promote_learning_ids: vec!["lrn_does_not_exist".into()],
            promote_append: true,
            expected_revision: Some(orig_rev.clone()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(missing_lrn, ControlPlaneError::NotFound(_)));

    let archived_lrn = upsert_memory(
        &store,
        &facts,
        "personal.db-runbook",
        UpsertMemoryInput {
            body: Some("New snippet".into()),
            promote_learning_ids: vec![lrn_arch.id.clone()],
            promote_append: true,
            expected_revision: Some(orig_rev.clone()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(archived_lrn, ControlPlaneError::ConflictMessage(_)));

    // 3. Stale expected_revision (or create-only "" on existing key) returns 409 WITHOUT appending!
    let stale_err = upsert_memory(
        &store,
        &facts,
        "personal.db-runbook",
        UpsertMemoryInput {
            title: Some("Clobber Attempt".into()),
            description: Some("Clobber Desc".into()),
            body: Some("Should not append".into()),
            promote_learning_ids: vec![lrn_ok.id.clone()],
            promote_append: true,
            expected_revision: Some(String::new()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(stale_err, ControlPlaneError::RevisionConflict { .. }));
    let untouched = store.get_memory("personal.db-runbook").unwrap().unwrap();
    assert_eq!(untouched.body, "# Runbook\nKeep original steps intact.");

    // 4. Exact expected_revision preserves original title/description and appends dated update!
    let promoted = upsert_memory(
        &store,
        &facts,
        "personal.db-runbook",
        UpsertMemoryInput {
            title: Some("Should Be Preserved".into()),
            description: Some("Should Not Overwrite".into()),
            body: Some("## Summary\nCheck WAL checkpoint busy row".into()),
            promote_learning_ids: vec![lrn_ok.id.clone()],
            promote_append: true,
            expected_revision: Some(orig_rev),
            ..Default::default()
        },
    )
    .unwrap();
    let mem = promoted.memory.expect("committed memory");
    assert_eq!(mem.title, "Original DB Runbook");
    assert_eq!(mem.description, "Original critical description");
    assert!(mem.body.contains("Keep original steps intact."));
    assert!(mem.body.contains("### Promoted Update ("));
    assert!(mem.body.contains("Check WAL checkpoint busy row"));
    assert_eq!(
        store.get_learning(&lrn_ok.id).unwrap().unwrap().status,
        "promoted"
    );

    // 5. Create-only promote_append (`expected_revision: ""`) on brand-new key creates memory cleanly!
    let lrn_new = capture_learning(
        &store,
        &facts,
        CaptureLearningInput {
            summary: "New topic learning".into(),
            details: "Fresh guidance".into(),
            why_reusable: "Reusable".into(),
            learning_type: "pattern".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let created = upsert_memory(
        &store,
        &facts,
        "personal.fresh-promoted",
        UpsertMemoryInput {
            title: Some("Fresh Promoted Title".into()),
            description: Some("Fresh desc".into()),
            body: Some("## Summary\nNew topic learning".into()),
            promote_learning_ids: vec![lrn_new.id.clone()],
            promote_append: true,
            expected_revision: Some(String::new()),
            ..Default::default()
        },
    )
    .unwrap();
    let created_mem = created.memory.expect("created memory");
    assert_eq!(created_mem.title, "Fresh Promoted Title");
    assert_eq!(created_mem.description, "Fresh desc");
    assert_eq!(created_mem.body, "## Summary\nNew topic learning");

    // 6. Duplicate promote_append of same learning into SAME memory key -> 409;
    // promoting same learning to a DIFFERENT memory key still succeeds; leading Markdown indentation preserved!
    let mem_rev_after = store.get_memory("personal.db-runbook").unwrap().unwrap().revision;
    let dup_same_mem = upsert_memory(
        &store,
        &facts,
        "personal.db-runbook",
        UpsertMemoryInput {
            body: Some("Duplicate append attempt".into()),
            promote_learning_ids: vec![lrn_ok.id.clone()],
            promote_append: true,
            expected_revision: Some(mem_rev_after),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        matches!(dup_same_mem, ControlPlaneError::ConflictMessage(_)),
        "expected ConflictMessage on duplicate promote_append to same memory, got: {dup_same_mem:?}"
    );

    let indented = upsert_memory(
        &store,
        &facts,
        "personal.code-indent",
        UpsertMemoryInput {
            title: Some("Indented Code Guide".into()),
            body: Some("    fn main() {}\n    println!(\"ok\");\n".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let indent_rev = indented.memory.unwrap().revision;
    let promoted_other = upsert_memory(
        &store,
        &facts,
        "personal.code-indent",
        UpsertMemoryInput {
            body: Some("Extra check".into()),
            // Duplicate [id, id] must deduplicate cleanly into a single LearningUpdateStatus op
            promote_learning_ids: vec![lrn_ok.id.clone(), lrn_ok.id.clone()],
            promote_append: true,
            expected_revision: Some(indent_rev),
            ..Default::default()
        },
    )
    .unwrap();
    let indent_body = promoted_other.memory.unwrap().body;
    assert!(
        indent_body.starts_with("    fn main() {}"),
        "promote_append must preserve leading 4-space Markdown code-block indentation, got: {indent_body:?}"
    );
    assert!(indent_body.contains("Extra check"));

    // Query-filter keywords ("project", "layered", "all", "default", "*")
    // passed as `scope_id` MUST NOT persist as literal `memories.scope_id`.
    for kw in ["project", "layered", "all", "default", "*"] {
        let out = upsert_memory(
            &store,
            &facts,
            &format!("personal.scope-kw-{}", kw.replace('*', "star")),
            UpsertMemoryInput {
                title: Some("Keyword Guard".into()),
                body: Some("Body".into()),
                scope_id: Some(kw.into()),
                ..Default::default()
            },
        )
        .unwrap();
        let mem = out.memory.unwrap();
        assert_eq!(
            mem.scope_id, "personal",
            "scope filter keyword '{kw}' must not persist as literal scope_id"
        );
    }
}

#[test]
fn rebalance_rejects_router_equal_to_parent_by_key_id_dry_run_and_atomically() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let facts = test_facts(Some("personal"));

    let root = upsert_memory(
        &store,
        &facts,
        "personal.root",
        UpsertMemoryInput {
            title: Some("Personal Root".into()),
            layer: Some("abstract".into()),
            is_init: Some(true),
            body: Some("Root hub".into()),
            scope_id: Some("personal".into()),
            ..Default::default()
        },
    )
    .unwrap()
    .memory
    .unwrap();
    upsert_memory(
        &store,
        &facts,
        "personal.child-a",
        UpsertMemoryInput {
            title: Some("Child A".into()),
            body: Some("Child A body".into()),
            add_parents: vec!["personal.root".into()],
            scope_id: Some("personal".into()),
            ..Default::default()
        },
    )
    .unwrap();
    upsert_memory(
        &store,
        &facts,
        "personal.child-b",
        UpsertMemoryInput {
            title: Some("Child B".into()),
            body: Some("Child B body".into()),
            add_parents: vec!["personal.root".into()],
            scope_id: Some("personal".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // 1. Direct equal key rejected (both live and dry_run).
    for dry_run in [false, true] {
        let err = rebalance_memories(
            &store,
            &facts,
            RebalanceMemoriesInput {
                dry_run,
                scope: Some("personal".into()),
                groups: vec![RebalanceGroupInput {
                    router_key: "personal.root".into(),
                    parent_root_key: "personal.root".into(),
                    title: "Self Router".into(),
                    description: "Should fail".into(),
                    member_keys: vec!["personal.child-a".into()],
                    supersede_pairs: vec![],
                }],
            },
        )
        .unwrap_err();
        assert!(
            matches!(err, ControlPlaneError::BadRequest(ref m) if m.contains("router_key must differ from parent_root_key")),
            "expected BadRequest for router == parent (dry_run={dry_run}), got: {err:?}"
        );
    }

    // 2. ID-addressed router resolving to same canonical key as parent_root_key rejected.
    let err_id = rebalance_memories(
        &store,
        &facts,
        RebalanceMemoriesInput {
            dry_run: false,
            scope: Some("personal".into()),
            groups: vec![RebalanceGroupInput {
                router_key: root.id.clone(),
                parent_root_key: "personal.root".into(),
                title: "ID Alias Self Router".into(),
                description: "Should fail".into(),
                member_keys: vec!["personal.child-a".into()],
                supersede_pairs: vec![],
            }],
        },
    )
    .unwrap_err();
    assert!(
        matches!(err_id, ControlPlaneError::BadRequest(ref m) if m.contains("router_key must differ from parent_root_key")),
        "expected BadRequest for ID-addressed router == parent, got: {err_id:?}"
    );

    // 3. Atomic multi-group rejection leaves existing `load_next` edges completely intact.
    let err_batch = rebalance_memories(
        &store,
        &facts,
        RebalanceMemoriesInput {
            dry_run: false,
            scope: Some("personal".into()),
            groups: vec![
                RebalanceGroupInput {
                    router_key: "personal.valid-router".into(),
                    parent_root_key: "personal.root".into(),
                    title: "Valid Group".into(),
                    description: "First group".into(),
                    member_keys: vec!["personal.child-b".into()],
                    supersede_pairs: vec![],
                },
                RebalanceGroupInput {
                    router_key: "personal.root".into(),
                    parent_root_key: "personal.root".into(),
                    title: "Invalid Second Group".into(),
                    description: "Triggers atomic abort".into(),
                    member_keys: vec!["personal.child-a".into()],
                    supersede_pairs: vec![],
                },
            ],
        },
    )
    .unwrap_err();
    assert!(matches!(err_batch, ControlPlaneError::BadRequest(_)));
    assert!(store.get_memory("personal.valid-router").unwrap().is_none());
    let g = store.graph();
    assert!(g.nodes_by_key["personal.root"]
        .load_next
        .contains(&"personal.child-a".to_string()));
    assert!(g.nodes_by_key["personal.root"]
        .load_next
        .contains(&"personal.child-b".to_string()));
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn reflection_proposal_visibility_and_sanitization_strip_foreign_scope_refs() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let alpha_scope = "project:github.com/team-alpha/app";
    let beta_scope = "project:github.com/team-beta/app";
    let alpha_filter = ScopeFilter::Layered {
        project: alpha_scope.to_string(),
    };
    let actor = ActorRef::default();

    // Seed alpha + beta entities: memories, learnings, workstreams, and a transcript session with `#` in its id
    upsert_memory(
        &store,
        &test_facts(Some(alpha_scope)),
        "alpha.target",
        UpsertMemoryInput {
            title: Some("Alpha".into()),
            body: Some("Alpha body".into()),
            scope_id: Some(alpha_scope.into()),
            ..Default::default()
        },
    )
    .unwrap();
    upsert_memory(
        &store,
        &test_facts(Some(beta_scope)),
        "beta.secret",
        UpsertMemoryInput {
            title: Some("Beta".into()),
            body: Some("Beta body".into()),
            scope_id: Some(beta_scope.into()),
            ..Default::default()
        },
    )
    .unwrap();
    store
        .commit_ops(
            actor.clone(),
            Some(alpha_scope),
            vec![
                OpPayload::LearningCapture {
                    id: "lrn_alpha_1".into(),
                    external_dl_id: None,
                    timestamp: "2026-02-14T10:00:00Z".into(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: String::new(),
                    summary: "alpha learning".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws_alpha_1".into(),
                    slug: "alpha-ws".into(),
                    title: "Alpha WS".into(),
                    status: "active".into(),
                    goal: "goal".into(),
                    current_state: "active".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: "2026-02-14T10:00:00Z".into(),
                },
            ],
        )
        .unwrap();
    store
        .commit_ops(
            actor.clone(),
            Some(beta_scope),
            vec![
                OpPayload::LearningCapture {
                    id: "lrn_beta_1".into(),
                    external_dl_id: None,
                    timestamp: "2026-02-14T10:00:01Z".into(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: String::new(),
                    summary: "beta learning".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws_beta_1".into(),
                    slug: "beta-ws".into(),
                    title: "Beta WS".into(),
                    status: "active".into(),
                    goal: "goal".into(),
                    current_state: "active".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: "2026-02-14T10:00:01Z".into(),
                },
                OpPayload::TranscriptChunkRecorded {
                    chunk_id: "chk_beta_1".into(),
                    session_id: "ses#beta".into(),
                    host: "codex".into(),
                    workstream_id: Some("ws_beta_1".into()),
                    cwd: String::new(),
                    repo_root: String::new(),
                    blob_rel_path: "blobs/transcripts/chk_beta_1.zst".into(),
                    blake3_hash: "a".repeat(64),
                    start_turn_index: 1,
                    end_turn_index: 1,
                    turn_count: 1,
                    user_turn_count: 1,
                    signal_count: 1,
                    user_turn_bitmap: String::new(),
                    signal_turn_bitmap: String::new(),
                    first_ts: "2026-02-14T10:00:01Z".into(),
                    last_ts: "2026-02-14T10:00:02Z".into(),
                    timestamp: "2026-02-14T10:00:02Z".into(),
                },
            ],
        )
        .unwrap();

    // Turn ref parsing supports `#` in session_id with numeric turn suffix and blank input
    assert!(resolve_turn_ref_session(&store, "   ").unwrap().is_none());
    assert_eq!(
        resolve_turn_ref_session(&store, "ses#beta#1")
            .unwrap()
            .expect("session with # in id")
            .session_id,
        "ses#beta"
    );

    let mut prop = kernel_core::models::ReflectionProposal {
        id: "rfp_1".into(),
        scope_id: alpha_scope.into(),
        kind: "update_ws_cautions".into(),
        status: "pending".into(),
        title: "Caution".into(),
        rationale: "rationale".into(),
        target_memory_key: "ws:beta-ws".into(),
        payload: json!({
            "superseded_by": "beta.secret",
            "dst": "beta.secret",
            "target_scope": beta_scope,
            "learning_id": "lrn_beta_1",
            "dl_id": "lrn_beta_1",
            "workstream_slug": "beta-ws",
            "learning_ids": ["lrn_alpha_1", "lrn_beta_1"]
        }),
        source_trace_ids: vec!["trc_missing".into()],
        source_learning_ids: vec!["lrn_alpha_1".into(), "lrn_beta_1".into()],
        source_turn_refs: vec!["ses#beta#1".into()],
        dream_run_id: None,
        created_at: "2026-02-14T10:00:02Z".into(),
        resolved_at: None,
    };

    // ScopeFilter::All always passes and leaves proposal untouched
    assert!(is_reflection_proposal_visible(&store, &ScopeFilter::All, &prop));
    let mut untouched = prop.clone();
    sanitize_visible_reflection_proposal(&store, &ScopeFilter::All, &mut untouched);
    assert_eq!(untouched.source_learning_ids.len(), 2);

    // Alpha filter rejects proposal targeting beta workstream (both explicit slug & ws: fallback)
    assert!(!is_reflection_proposal_visible(&store, &alpha_filter, &prop));
    let mut ws_fallback = prop.clone();
    ws_fallback.payload = json!({});
    ws_fallback.source_learning_ids = vec!["lrn_alpha_1".into()];
    ws_fallback.source_turn_refs = vec![];
    assert!(!is_reflection_proposal_visible(&store, &alpha_filter, &ws_fallback));

    // archive_learning skips primary target memory check and still enforces learning provenance
    let mut archive_prop = prop.clone();
    archive_prop.kind = "archive_learning".into();
    archive_prop.target_memory_key = "beta.secret".into();
    archive_prop.source_turn_refs = vec![];
    assert!(!is_reflection_proposal_visible(&store, &alpha_filter, &archive_prop));
    archive_prop.source_learning_ids = vec!["lrn_alpha_1".into()];
    archive_prop.payload = json!({ "learning_id": "lrn_alpha_1" });
    assert!(is_reflection_proposal_visible(&store, &alpha_filter, &archive_prop));

    // Sanitization strips every foreign-scope field while keeping alpha refs intact
    sanitize_visible_reflection_proposal(&store, &alpha_filter, &mut prop);
    assert_eq!(prop.source_learning_ids, vec!["lrn_alpha_1".to_string()]);
    assert!(prop.source_turn_refs.is_empty());
    let obj = prop.payload.as_object().unwrap();
    assert!(!obj.contains_key("superseded_by"));
    assert!(!obj.contains_key("dst"));
    assert!(!obj.contains_key("target_scope"));
    assert!(!obj.contains_key("learning_id"));
    assert!(!obj.contains_key("dl_id"));
    assert!(!obj.contains_key("workstream_slug"));
    assert_eq!(obj["learning_ids"], json!(["lrn_alpha_1"]));
}
