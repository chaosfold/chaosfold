use crate::locate::ts_in_window;
use crate::*;
use kernel_core::models::{new_ulid, now_utc_rfc3339, EdgeKind};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::Store;
use serde_json::json;
use tempfile::tempdir;

#[test]
fn locate_surfaces_asset_catalog_descriptors_across_aliases_and_entities() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let now = now_utc_rfc3339();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_metrics".into(),
                    uri: "dataset://telemetry/eu-1m-spans".into(),
                    title: "1-Min Telemetry Series Collection".into(),
                    description: "Minute-level telemetry series".into(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "external".into(),
                    source_url: "s3://telemetry/eu-1m/".into(),
                    mount_name: "s3:telemetry".into(),
                    remote_prefix: "eu-1m/".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 4096,
                    object_count: 5000,
                    etag: "e1".into(),
                    schema: json!({"cols": ["ts", "p99_ms"]}),
                    descriptor: kernel_core::models::AssetDescriptor {
                        granularity: "collection".into(),
                        catalog_status: "described".into(),
                        when_to_use: "Use for 1min rolling benchmark queries".into(),
                        not_for: "Do not use for raw archive replay".into(),
                        aliases: vec!["metrics-1m".into(), "span_norm".into()],
                        entities: vec!["SVC.1001".into()],
                        access_recipe: "query_sql on eu_spans".into(),
                        coverage: "2020..2026".into(),
                        virtual_path: "Telemetry/Span Data".into(),
                    },
                    current_version: "v1".into(),
                    tags: vec!["telemetry".into()],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_plain".into(),
                    uri: "file://local/edge-notes.md".into(),
                    title: "Edge Raw Notes".into(),
                    description: "Edge cache rollout raw notes".into(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: "file:///tmp/edge.md".into(),
                    mount_name: "local_fs".into(),
                    remote_prefix: "/tmp/edge.md".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/markdown".into(),
                    byte_size: 512,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec!["edge".into()],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now,
                },
            ],
        )
        .unwrap();

    let retriever = WhiteBoxRetriever::new(&store);
    // Explicit scopes=["assets"] finds described collection via alias/entity & plain artifact via description
    let res = retriever
        .locate(LocateRequest {
            query: Some("span_norm edge".into()),
            scopes: vec!["assets".into()],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(res.related_evidence.len(), 2);
    assert!(res
        .related_evidence
        .iter()
        .any(|h| h.entity_type == "asset" && h.id == "dataset://telemetry/eu-1m-spans"));
    assert!(res
        .related_evidence
        .iter()
        .any(|h| h.entity_type == "asset" && h.id == "file://local/edge-notes.md"));

    // Narrow query exercises non-matching asset skip path
    let res_narrow = retriever
        .locate(LocateRequest {
            query: Some("SVC.1001".into()),
            scopes: vec!["assets".into()],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(res_narrow.related_evidence.len(), 1);
    assert_eq!(res_narrow.related_evidence[0].id, "dataset://telemetry/eu-1m-spans");

    // Time-window filtering across memories & cross-entity hits
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::MemoryUpsert {
                    id: new_ulid(),
                    key: "daily.old-cache-rule".into(),
                    name: "old-cache-rule".into(),
                    title: "Old Cache Rule".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "workflow".into(),
                    description: "cache window rule".into(),
                    body: "cache window body".into(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                    base_op_id: String::new(),
                    causality: None,
                    last_updated_at: "2026-01-06T10:00:00Z".into(),
                    last_confirmed_at: None,
                },
                OpPayload::MemoryUpsert {
                    id: new_ulid(),
                    key: "daily.wed-cache-rule".into(),
                    name: "wed-cache-rule".into(),
                    title: "Wednesday Cache Rule".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "workflow".into(),
                    description: "cache window rule".into(),
                    body: "cache window body".into(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                    base_op_id: String::new(),
                    causality: None,
                    last_updated_at: "2026-01-14T10:00:00Z".into(),
                    last_confirmed_at: None,
                },
            ],
        )
        .unwrap();

    let win_res = retriever
        .locate(LocateRequest {
            query: Some("cache window".into()),
            scopes: vec!["all".into()],
            from_ts: Some("2026-01-14T00:00:00Z".into()),
            to_ts: Some("2026-01-15T00:00:00Z".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(win_res.hits.len(), 1);
    assert_eq!(win_res.hits[0].key, "daily.wed-cache-rule");
    // Exercise cross-entity `related_evidence.retain` window filter
    let cross_win = retriever
        .locate(LocateRequest {
            query: Some("span_norm".into()),
            scopes: vec!["assets".into()],
            from_ts: Some("2020-01-01T00:00:00Z".into()),
            to_ts: Some("2099-01-01T00:00:00Z".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(cross_win.related_evidence.len(), 1);
    assert!(!ts_in_window("", Some("2026-01-14T00:00:00Z"), None));
    assert!(ts_in_window("2026-01-14", Some("2026-01-14T00:00:00Z"), Some("2026-01-15T00:00:00Z")));
    assert!(ts_in_window("2026-01-14T12:00:00Z", Some("2026-01-14T00:00:00Z"), None));
    assert!(ts_in_window("2026-01-14T12:00:00Z", None, Some("2026-01-15T00:00:00Z")));
    assert!(!ts_in_window("2026-01-16T00:00:00Z", Some("2026-01-14T00:00:00Z"), Some("2026-01-15T00:00:00Z")));

    // Activation cold-tail navigate hint (>12 nodes with cold depth>0 children) & locate boost/tie-break
    let mut ops = vec![OpPayload::MemoryUpsert {
        id: new_ulid(),
        key: "act.router".into(),
        name: "router".into(),
        title: "Activation Router".into(),
        layer: "abstract".into(),
        status: "active".into(),
        is_init: true,
        freshness_profile: "conceptual".into(),
        description: "router".into(),
        body: "router".into(),
        pattern_key: String::new(),
        component: String::new(),
        kind: String::new(),
        stage: String::new(),
        actionability: String::new(),
        recurrence_count: 1,
        verification_status: "verified".into(),
        provenance: json!({}),
        base_op_id: String::new(),
        causality: None,
        last_updated_at: "2020-01-01T00:00:00Z".into(),
        last_confirmed_at: None,
    }];
    for idx in 0..13 {
        let ck = format!("act.child-{:02}", idx);
        let ts = if idx == 12 {
            now_utc_rfc3339()
        } else {
            "2020-01-01T00:00:00Z".to_string()
        };
        ops.push(OpPayload::MemoryUpsert {
            id: new_ulid(),
            key: ck.clone(),
            name: ck.clone(),
            title: format!("Activation Child {}", idx),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "identical activation keyword".into(),
            body: "identical activation keyword".into(),
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            verification_status: "verified".into(),
            provenance: json!({}),
            base_op_id: String::new(),
            causality: None,
            last_updated_at: ts,
            last_confirmed_at: None,
        });
        ops.push(OpPayload::EdgeAdd {
            src_id: "act.router".into(),
            kind: EdgeKind::LoadNext,
            dst_id: ck,
        });
    }
    store.commit_ops(ActorRef::default(), None, ops).unwrap();
    // Reset cold children's energy from EdgeAdd's current HLC pulse by applying an old stale pulse
    let mut stale_ops = Vec::new();
    for idx in 0..12 {
        stale_ops.push(OpPayload::RecallTraceUpsert {
            trace_id: format!("trc_cold_{}", idx),
            session_id: None,
            question: String::new(),
            step: Some(json!({"kind": "locate", "hits": [format!("act.child-{:02}", idx)]})),
            outcome: Some("stale".into()),
            notes: None,
            missing_target: None,
            timestamp: now_utc_rfc3339(),
        });
    }
    store.commit_ops(ActorRef::default(), None, stale_ops).unwrap();

    let nav_cold = retriever
        .navigate(NavigateRequest {
            start_ids: vec!["act.router".into()],
            depth: Some(1),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(nav_cold.nodes.len(), 14);
    assert_eq!(nav_cold.nodes[1].key, "act.child-12");
    assert!(nav_cold
        .next_hint
        .contains("cold low-activation child node(s) ranked at tail"));

    let loc_boost = retriever
        .locate(LocateRequest {
            query: Some("identical activation".into()),
            limit: Some(5),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(loc_boost.hits[0].key, "act.child-12");
    assert!(loc_boost.hits[0]
        .match_reasons
        .iter()
        .any(|r| r.starts_with("activation boost")));
    assert_eq!(loc_boost.hits[0].governing_routers[0].key, "act.router");

    // Add more children (> 20) + an archived child + a superseded child to verify
    // folded_cold_count, --all (include_all_children), and superseded_by locate warning.
    let mut fold_ops = Vec::new();
    for idx in 13..25 {
        let key = format!("act.child-{:02}", idx);
        fold_ops.push(OpPayload::MemoryUpsert {
            id: format!("id_act_{}", idx),
            key: key.clone(),
            name: key.clone(),
            title: key.clone(),
            layer: "detailed".into(),
            status: if idx == 24 { "archived".into() } else { "active".into() },
            is_init: false,
            freshness_profile: "workflow".into(),
            description: "identical activation keyword".into(),
            body: "identical activation keyword".into(),
            base_op_id: String::new(),
            causality: None,
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: now_utc_rfc3339(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        });
        fold_ops.push(OpPayload::EdgeAdd {
            src_id: "act.router".into(),
            kind: EdgeKind::LoadNext,
            dst_id: key,
        });
    }
    fold_ops.push(OpPayload::EdgeAdd {
        src_id: "act.child-12".into(),
        kind: EdgeKind::Supersedes,
        dst_id: "act.child-00".into(),
    });
    store.commit_ops(ActorRef::default(), None, fold_ops).unwrap();

    let nav_folded = retriever
        .navigate(NavigateRequest {
            start_ids: vec!["act.router".into()],
            depth: Some(1),
            include_all_children: false,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(nav_folded.nodes.len(), 21); // 1 router + 20 active children
    assert_eq!(nav_folded.folded_cold_count, 4); // 24 active children - 20 = 4 folded (idx 24 archived skipped)
    assert!(nav_folded.next_hint.contains("folded; pass `--all`"));

    let nav_all = retriever
        .navigate(NavigateRequest {
            start_ids: vec!["act.router".into()],
            depth: Some(1),
            include_all_children: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(nav_all.nodes.len(), 25); // 1 router + all 24 active children
    assert_eq!(nav_all.folded_cold_count, 0);

    // Cold `abstract` sub-routers sort ahead of hotter `detailed` leaves and are NEVER folded
    // even when a router has >20 abstract sub-routers + detailed leaves!
    let mut router_prio_ops = Vec::new();
    for r_idx in 0..21 {
        let r_key = format!("act.sub-router-{:02}", r_idx);
        router_prio_ops.push(OpPayload::MemoryUpsert {
            id: format!("id_sub_r_{}", r_idx),
            key: r_key.clone(),
            name: r_key.clone(),
            title: r_key.clone(),
            layer: "abstract".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "cold structural sub-router".into(),
            body: String::new(),
            base_op_id: String::new(),
            causality: None,
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: "2020-01-01T00:00:00Z".into(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        });
        router_prio_ops.push(OpPayload::EdgeAdd {
            src_id: "act.router".into(),
            kind: EdgeKind::LoadNext,
            dst_id: r_key,
        });
    }
    store
        .commit_ops(ActorRef::default(), None, router_prio_ops)
        .unwrap();
    let nav_routers_kept = retriever
        .navigate(NavigateRequest {
            start_ids: vec!["act.router".into()],
            depth: Some(1),
            include_all_children: false,
            ..Default::default()
        })
        .unwrap();
    // 1 root + all 21 abstract sub-routers expanded; all 24 detailed leaves folded!
    assert_eq!(nav_routers_kept.nodes.len(), 22);
    assert_eq!(nav_routers_kept.nodes[1].layer, "abstract");
    assert_eq!(nav_routers_kept.folded_cold_count, 24);

    let loc_sup = retriever
        .locate(LocateRequest {
            query: Some("identical activation".into()),
            limit: Some(30),
            ..Default::default()
        })
        .unwrap();
    let sup_hit = loc_sup.hits.iter().find(|h| h.key == "act.child-00").unwrap();
    assert_eq!(sup_hit.superseded_by, vec!["act.child-12"]);
    assert!(sup_hit.match_reasons[0].starts_with("WARNING: superseded by act.child-12"));
}
