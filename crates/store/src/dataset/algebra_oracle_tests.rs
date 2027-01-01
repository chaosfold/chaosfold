use super::codec::{decode_dataset_content_state, finalize_authored_asset_payload};
use super::command::{
    build_dataset_upsert_op, DatasetCommand, NewDatasetPublication, ObservedBranchPromotion,
};
use super::projection::{project_content_state, RowMetaSlice};
use super::types::{
    AssetContentState, BlobHash, CrystallizedLineage, DatasetKind, PublicationFacts,
    PublicationId, PublicationOrigin, PublicationSet, PublicationVerification, RankedLocation,
    VersionLabel,
};
use crate::apply::{
    canonicalize_incoming_asset_row, filter_asset_row_by_tombstone, merge_asset_rows_canonical,
    EntityTombstone, OwnedAssetRow,
};
use kernel_core::models::{AssetDescriptor, AssetRecord};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

fn make_pub_fact(
    pid: &str,
    hlc: &str,
    op_id: Option<&str>,
    note: Option<&str>,
    byte_size: Option<i64>,
    loc: (&str, &str, &str),
    ack: Option<&str>,
    extra: BTreeMap<String, Value>,
) -> PublicationFacts {
    let mut resolved_acks = BTreeSet::new();
    if let Some(a) = ack {
        resolved_acks.insert(PublicationId::new(a).unwrap());
    }
    PublicationFacts {
        id: PublicationId::new(pid).unwrap(),
        parent: None,
        resolved_acks,
        version: Some(VersionLabel::new("v1").unwrap()),
        kind: Some(DatasetKind::StructuredParquet),
        mime_type: Some("application/vnd.apache.parquet".into()),
        blake3: Some("a".repeat(64)),
        local_blob_sha256: Some("a".repeat(64)),
        byte_size,
        row_count: Some(json!(10)),
        columns: Some(json!(["k"])),
        schema: None,
        catalog_sql_table: None,
        note: note.map(ToString::to_string),
        origin: PublicationOrigin {
            hlc_sort: (!hlc.is_empty()).then(|| hlc.to_string()),
            op_id: op_id.map(ToString::to_string),
            replica_id: Some("rep_a".into()),
            created_at: Some("2026-01-01T00:00:00Z".into()),
        },
        location: RankedLocation {
            object_key: (!loc.0.is_empty()).then(|| loc.0.to_string()),
            source_url: (!loc.1.is_empty()).then(|| loc.1.to_string()),
            mount_name: (!loc.2.is_empty()).then(|| loc.2.to_string()),
            encrypted: false,
            location_hlc_sort: (!loc.0.is_empty()).then(|| hlc.to_string()),
        },
        verification: PublicationVerification {
            status: Some("verified".into()),
            hlc_sort: (!hlc.is_empty()).then(|| hlc.to_string()),
            assertions: None,
        },
        lineage: CrystallizedLineage {
            sql: None,
            recipe_uri: None,
        },
        extra,
    }
}

fn make_owned_row(hlc: &str, op_id: &str, byte_size: i64, prov: Value) -> OwnedAssetRow {
    let mut row = OwnedAssetRow {
        id: "ast_oracle".into(),
        scope_id: "project:demo-lab".into(),
        raw_scope_id: "project:demo-lab".into(),
        uri: "data://ws/demo-lab/service_metrics".into(),
        title: "Service Metrics".into(),
        description: "Demo dataset".into(),
        kind: "structured_dataset".into(),
        storage_mode: "managed".into(),
        source_url: String::new(),
        mount_name: "managed_local".into(),
        remote_prefix: String::new(),
        local_blob_sha256: String::new(),
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size,
        object_count: 1,
        etag: String::new(),
        schema_json: "{}".into(),
        descriptor_json: "{}".into(),
        current_version: "v1".into(),
        tags_json: "[]".into(),
        derived_from_json: "[]".into(),
        provenance_json: serde_json::to_string(&prov).unwrap(),
        verification_status: "verified".into(),
        revision: String::new(),
        version_rank: 1,
        hlc_sort: hlc.into(),
        winner_op_id: op_id.into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
        deleted: 0,
    };
    canonicalize_incoming_asset_row(&mut row).unwrap();
    row
}

#[test]
fn exhaustive_reduced_domain_publication_facts_join_and_prune_homomorphism_oracle() {
    let t1 = "0001700000010000-00000000-ra";
    let t2 = "0001700000020000-00000000-rb";
    let t3 = "0001700000030000-00000000-rc";

    // Explicit finite reduced domain covering:
    // - 3 epochs including missing op_id vs non-empty op_id (mutable-origin counterexample)
    // - equal-epoch coupled location pairs ((a, z) vs (z, a)) -> never fabricates (a, a)
    // - opaque extra map with Null, empty string, and distinct values
    let domain: Vec<PublicationFacts> = vec![
        make_pub_fact("pub_1", t1, None, Some("note_a"), Some(10), ("", "src_a", "mnt_z"), None, BTreeMap::from([("k".into(), Value::Null)])),
        make_pub_fact("pub_1", t1, None, Some("note_b"), Some(20), ("", "src_z", "mnt_a"), Some("pub_ack"), BTreeMap::from([("k".into(), json!(""))])),
        make_pub_fact("pub_1", t1, Some("op_a"), None, None, ("obj_1", "src_1", "mnt_1"), None, BTreeMap::new()),
        make_pub_fact("pub_1", t1, Some("op_c"), Some("note_c"), Some(30), ("", "", ""), None, BTreeMap::from([("x".into(), json!(1))])),
        make_pub_fact("pub_1", t2, Some("op_b"), Some("note_b2"), Some(40), ("obj_2", "src_2", "mnt_2"), Some("pub_ack"), BTreeMap::new()),
        make_pub_fact("pub_1", t3, Some("op_d"), Some("note_d"), None, ("", "src_d", "mnt_d"), None, BTreeMap::from([("y".into(), json!({"b":1,"a":2}))])),
        make_pub_fact("pub_1", t3, Some("op_d"), Some("note_e"), Some(50), ("", "src_e", "mnt_e"), Some("pub_ack2"), BTreeMap::from([("y".into(), json!({"a":2,"b":1}))])),
    ]
    .into_iter()
    .map(|f| f.normalized())
    .collect();

    // Verify coupled location winner never fabricates hybrid (src_a, mnt_a).
    let loc_joined = domain[0].join(&domain[1]);
    assert!(
        (loc_joined.location().source_url() == "src_a" && loc_joined.location().mount_name() == "mnt_z")
            || (loc_joined.location().source_url() == "src_z" && loc_joined.location().mount_name() == "mnt_a"),
        "coupled location join fabricated hybrid pair: {:?}",
        loc_joined.location()
    );

    let mut pairs_checked = 0usize;
    let mut triples_checked = 0usize;
    for a in &domain {
        assert_eq!(a.join(a), *a, "idempotency failed");
        for b in &domain {
            assert_eq!(a.join(b), b.join(a), "commutativity failed");
            pairs_checked += 1;
            for c in &domain {
                assert_eq!(
                    a.join(b).join(c),
                    a.join(&b.join(c)),
                    "associativity failed"
                );
                triples_checked += 1;
            }
        }
    }
    assert_eq!(pairs_checked, domain.len() * domain.len());
    assert_eq!(triples_checked, domain.len() * domain.len() * domain.len());

    // Build AssetContentState domain covering all 3 variants:
    // - `Other` (external/raw_blob non-versioned assets)
    // - `Published` (including repeated PublicationId straddling tomb=t2 & nested resolved_acks)
    // - `Empty` (unwatermarked infinity ack vs finite watermarked acks straddling tomb=t2)
    let pid_ack = PublicationId::new("pub_x").unwrap();
    let nested_pub_t3 = make_pub_fact(
        "pub_2",
        t3,
        Some("op_nest"),
        Some("nested_ack"),
        Some(60),
        ("obj_nest", "src_nest", "mnt_nest"),
        Some("pub_x"),
        BTreeMap::new(),
    );
    let states: Vec<AssetContentState> = vec![
        AssetContentState::Other,
        PublicationSet::from_entries(vec![domain[0].clone()], BTreeMap::new()),
        PublicationSet::from_entries(vec![domain[4].clone()], BTreeMap::new()),
        PublicationSet::from_entries(vec![domain[5].clone()], BTreeMap::new()),
        PublicationSet::from_entries(vec![domain[6].clone()], BTreeMap::new()),
        PublicationSet::from_entries(
            vec![domain[0].clone(), nested_pub_t3],
            BTreeMap::from([(pid_ack.clone(), (t1.into(), "op_1".into()))]),
        ),
        AssetContentState::Empty {
            resolved_acks: BTreeSet::from([pid_ack.clone()]),
            ack_watermarks: BTreeMap::new(),
        },
        AssetContentState::Empty {
            resolved_acks: BTreeSet::from([pid_ack.clone()]),
            ack_watermarks: BTreeMap::from([(pid_ack.clone(), (t1.into(), "op_1".into()))]),
        },
        AssetContentState::Empty {
            resolved_acks: BTreeSet::from([pid_ack.clone()]),
            ack_watermarks: BTreeMap::from([(pid_ack, (t3.into(), "op_3".into()))]),
        },
    ];

    let mut state_triples_checked = 0usize;
    for sa in &states {
        assert_eq!(sa.join(sa), *sa, "AssetContentState idempotency failed");
        for sb in &states {
            assert_eq!(
                sa.join(sb),
                sb.join(sa),
                "AssetContentState commutativity failed"
            );
            for sc in &states {
                assert_eq!(
                    sa.join(sb).join(sc),
                    sa.join(&sb.join(sc)),
                    "AssetContentState 3-way associativity failed"
                );
                state_triples_checked += 1;
            }
        }
    }
    assert_eq!(
        state_triples_checked,
        states.len() * states.len() * states.len()
    );

    let mut prune_pairs = 0usize;
    for tomb_hlc in [t1, t2, t3] {
        for sa in &states {
            for sb in &states {
                let (j_then_p, _) = sa.join(sb).prune_through(tomb_hlc, "op_z");
                let p_then_j = sa
                    .prune_through(tomb_hlc, "op_z")
                    .0
                    .join(&sb.prune_through(tomb_hlc, "op_z").0);
                assert_eq!(
                    j_then_p, p_then_j,
                    "prune homomorphism violated at tomb={tomb_hlc}"
                );
                prune_pairs += 1;
            }
        }
    }
    assert_eq!(prune_pairs, 3 * states.len() * states.len());

    // Projection -> strict hydration closure: decode(project(state)) == state for EVERY oracle
    // member using the projected `(kind, storage_mode)` directly (no hardcoded string literals).
    let base_meta = RowMetaSlice {
        uri: "data://ws/demo-lab/service_metrics",
        verification_status: "verified",
        provenance_json: "{}",
    };
    for (idx, st) in states.iter().enumerate() {
        match st {
            AssetContentState::Other => {
                assert!(
                    project_content_state(st, &base_meta)
                        .expect("project Other")
                        .is_none(),
                    "AssetContentState::Other must not emit a managed HeadProjection"
                );
                assert_eq!(
                    decode_dataset_content_state(&json!({}), "file_ref", "reference").unwrap(),
                    AssetContentState::Other
                );
                assert_eq!(
                    decode_dataset_content_state(&json!({}), "raw_blob", "managed").unwrap(),
                    AssetContentState::Other
                );
            }
            AssetContentState::Empty { .. } | AssetContentState::Published(_) => {
                let proj = project_content_state(st, &base_meta)
                    .expect("project oracle state")
                    .expect("managed state projects");
                assert_eq!(
                    proj.columns.storage_mode, "managed",
                    "HeadProjection must explicitly own storage_mode='managed'"
                );
                let prov_val: Value = serde_json::from_str(&proj.provenance_json).unwrap();
                let roundtrip = decode_dataset_content_state(
                    &prov_val,
                    &proj.columns.kind,
                    &proj.columns.storage_mode,
                )
                .unwrap();
                assert_eq!(
                    roundtrip, *st,
                    "decode(project(state)) closure failed for oracle state[{idx}]"
                );
            }
        }
    }

    // Duplicate trimmed watermark keys merge by causal max instead of silent overwrite.
    let decoded = decode_dataset_content_state(
        &json!({
            "versions": [],
            "resolved_conflict_ids": ["pub_dup"],
            "resolved_conflict_watermarks": {
                " pub_dup": format!("{t3}|op_hi"),
                "pub_dup ": format!("{t1}|op_lo")
            }
        }),
        "structured_dataset",
        "managed",
    )
    .unwrap();
    let AssetContentState::Empty { ack_watermarks, .. } = decoded else {
        panic!("expected Empty state");
    };
    assert_eq!(
        ack_watermarks.get(&PublicationId::new("pub_dup").unwrap()),
        Some(&(t3.to_string(), "op_hi".to_string()))
    );
}

#[test]
fn full_persisted_asset_row_pipeline_associativity_and_three_row_byte_size_counterexample() {
    let t1 = "0001700000010000-00000000-ra";
    let t3 = "0001700000030000-00000000-rb";
    let t4 = "0001700000040000-00000000-rc";
    let t5 = "0001700000050000-00000000-rd";

    // Exact 3-row counterexample: A(meta T5, p@T1, size=10), B(meta T3, q@T3, size=20),
    // C(meta T4, r@T4, size missing). Both groupings MUST yield identical byte_size AND revision!
    let row_a = make_owned_row(
        t5,
        "op_a",
        10,
        json!({
            "versions": [{
                "publication_id": "pub_p",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "1".repeat(64),
                "byte_size": 10,
                "hlc_sort": t1,
                "op_id": "op_p"
            }]
        }),
    );
    let row_b = make_owned_row(
        t3,
        "op_b",
        20,
        json!({
            "versions": [{
                "publication_id": "pub_q",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "2".repeat(64),
                "byte_size": 20,
                "hlc_sort": t3,
                "op_id": "op_q"
            }]
        }),
    );
    let row_c = make_owned_row(
        t4,
        "op_c",
        30,
        json!({
            "versions": [{
                "publication_id": "pub_r",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "3".repeat(64),
                "hlc_sort": t4,
                "op_id": "op_r"
            }]
        }),
    );

    let ab_c = merge_asset_rows_canonical(&merge_asset_rows_canonical(&row_a, &row_b).unwrap(), &row_c).unwrap();
    let a_bc = merge_asset_rows_canonical(&row_a, &merge_asset_rows_canonical(&row_b, &row_c).unwrap()).unwrap();
    // Single-row legacy ingress hydrates pub_r's missing byte_size from row_c.byte_size (30),
    // and both groupings MUST remain 100% associative with identical byte_size & revision.
    assert_eq!(ab_c.byte_size, 30);
    assert_eq!(a_bc.byte_size, 30);
    assert_eq!(ab_c.provenance_json, a_bc.provenance_json);
    assert_eq!(ab_c.revision, a_bc.revision);

    // When row_c itself has byte_size=0 (truly missing), row_a/row_b sizes must NEVER leak onto pub_r.
    let row_c_zero = make_owned_row(
        t4,
        "op_c",
        0,
        json!({
            "versions": [{
                "publication_id": "pub_r",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "3".repeat(64),
                "hlc_sort": t4,
                "op_id": "op_r"
            }]
        }),
    );
    let ab_c0 = merge_asset_rows_canonical(&merge_asset_rows_canonical(&row_a, &row_b).unwrap(), &row_c_zero).unwrap();
    let a_bc0 = merge_asset_rows_canonical(&row_a, &merge_asset_rows_canonical(&row_b, &row_c_zero).unwrap()).unwrap();
    assert_eq!(ab_c0.byte_size, 0);
    assert_eq!(a_bc0.byte_size, 0);
    assert_eq!(ab_c0.provenance_json, a_bc0.provenance_json);
    assert_eq!(ab_c0.revision, a_bc0.revision);

    // Verify all 3! = 6 permutations AND an INDEPENDENT persisted-row tombstone prune oracle
    // (prune-before-join == join-before-prune, surviving publication is strictly `pub_r` only).
    let rows = [&row_a, &row_b, &row_c];
    let perms = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let tomb = EntityTombstone {
        entity_kind: "asset".into(),
        entity_id: "ast_oracle".into(),
        natural_key: "data://ws/demo-lab/service_metrics".into(),
        hlc_sort: t3.into(),
        source_op_id: "op_tomb".into(),
        pruned_through_hlc: String::new(),
        terminal_status: "deleted".into(),
        payload_json: "{}".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
    };
    let assert_pruned_oracle = |row: &OwnedAssetRow, label: &str| {
        let pv: Value = serde_json::from_str(&row.provenance_json).unwrap();
        let pids: Vec<&str> = pv["versions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["publication_id"].as_str())
            .collect();
        assert_eq!(pids, vec!["pub_r"], "{label}: only pub_r (> tomb t3) may survive");
        assert_eq!(pv["head_publication_id"], "pub_r", "{label}: head must be pub_r");
        assert_eq!(row.local_blob_sha256, "3".repeat(64), "{label}: head blob sha mismatch");
        assert_eq!(row.byte_size, 30, "{label}: pub_r hydrated byte_size from row_c");
    };

    let mut reference_pruned_rev: Option<String> = None;
    for p in perms {
        let m = merge_asset_rows_canonical(
            &merge_asset_rows_canonical(rows[p[0]], rows[p[1]]).unwrap(),
            rows[p[2]],
        )
        .unwrap();
        assert_eq!(m.revision, ab_c.revision);
        assert_eq!(m.provenance_json, ab_c.provenance_json);

        // Join-then-prune
        let mut join_then_prune = m.clone();
        assert!(filter_asset_row_by_tombstone(&mut join_then_prune, &tomb).unwrap());
        assert_pruned_oracle(&join_then_prune, "join_then_prune");

        // Prune-then-join
        let mut r0 = rows[p[0]].clone();
        let mut r1 = rows[p[1]].clone();
        let mut r2 = rows[p[2]].clone();
        let _ = filter_asset_row_by_tombstone(&mut r0, &tomb).unwrap();
        let _ = filter_asset_row_by_tombstone(&mut r1, &tomb).unwrap();
        let _ = filter_asset_row_by_tombstone(&mut r2, &tomb).unwrap();
        let prune_then_join = merge_asset_rows_canonical(
            &merge_asset_rows_canonical(&r0, &r1).unwrap(),
            &r2,
        )
        .unwrap();
        assert_pruned_oracle(&prune_then_join, "prune_then_join");
        assert_eq!(prune_then_join.revision, join_then_prune.revision);
        assert_eq!(prune_then_join.provenance_json, join_then_prune.provenance_json);
        if let Some(ref exp_rev) = reference_pruned_rev {
            assert_eq!(&join_then_prune.revision, exp_rev);
        } else {
            reference_pruned_rev = Some(join_then_prune.revision.clone());
        }
    }

    // Lifecycle-status orthogonality & 3-row associativity (`disabled` never leaks into publication verification).
    let mut row_dis = make_owned_row(
        t1,
        "op_d1",
        10,
        json!({
            "versions": [{
                "publication_id": "pub_s",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "4".repeat(64),
                "hlc_sort": t1,
                "op_id": "op_d1",
                "verification_status": "disabled",
                "verification_hlc_sort": t5
            }]
        }),
    );
    row_dis.verification_status = "disabled".into();
    let row_ver = make_owned_row(
        t3,
        "op_v1",
        10,
        json!({
            "versions": [{
                "publication_id": "pub_s",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "4".repeat(64),
                "hlc_sort": t1,
                "op_id": "op_d1",
                "verification_status": "verified",
                "verification_hlc_sort": t3
            }]
        }),
    );
    let mut row_meta_hi = row_dis.clone();
    row_meta_hi.hlc_sort = t5.into();
    row_meta_hi.winner_op_id = "op_hi".into();
    row_meta_hi.verification_status = "active".into();
    let left_assoc = merge_asset_rows_canonical(
        &merge_asset_rows_canonical(&row_dis, &row_ver).unwrap(),
        &row_meta_hi,
    )
    .unwrap();
    let right_assoc = merge_asset_rows_canonical(
        &row_dis,
        &merge_asset_rows_canonical(&row_ver, &row_meta_hi).unwrap(),
    )
    .unwrap();
    assert_eq!(left_assoc.verification_status, "verified");
    assert_eq!(right_assoc.verification_status, "verified");
    assert_eq!(left_assoc.revision, right_assoc.revision);
}

#[test]
fn store_command_boundary_rejects_reusing_existing_publication_id_for_changed_content() {
    let existing = AssetRecord {
        id: "ast_imm".into(),
        scope_id: "project:demo-lab".into(),
        uri: "data://ws/demo-lab/metrics".into(),
        title: "Metrics".into(),
        description: String::new(),
        kind: "structured_dataset".into(),
        storage_mode: "managed".into(),
        source_url: String::new(),
        mount_name: "managed_local".into(),
        remote_prefix: String::new(),
        local_blob_sha256: "a".repeat(64),
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: 128,
        object_count: 1,
        etag: "a".repeat(16),
        schema: json!({}),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: Vec::new(),
        derived_from: Vec::new(),
        provenance: json!({
            "versions": [{
                "publication_id": "pub_fixed_id",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "a".repeat(64),
                "hlc_sort": "0001700000010000-00000000-ra",
                "op_id": "op_1"
            }]
        }),
        verification_status: "verified".into(),
        revision: "rev_1".into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
    };

    let err = build_dataset_upsert_op(
        Some(&existing),
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: existing.id.clone(),
            uri: existing.uri.clone(),
            title: existing.title.clone(),
            description: String::new(),
            kind: DatasetKind::StructuredParquet,
            mime_type: "application/vnd.apache.parquet".into(),
            version: VersionLabel::new("v2").unwrap(),
            publication_id: PublicationId::new("pub_fixed_id").unwrap(),
            parent_publication_id: None,
            resolved_acks: Vec::new(),
            blake3: BlobHash::new("b".repeat(64)).unwrap(),
            local_blob_sha256: "b".repeat(64),
            byte_size: 256,
            row_count: 5,
            columns: vec!["x".into()],
            schema: json!({}),
            descriptor: AssetDescriptor::default(),
            tags: Vec::new(),
            derived_from: Vec::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            remote_prefix: String::new(),
            encrypted: false,
            sql_table: None,
            note: String::new(),
            pk_columns: None,
            role: Some("data".into()),
            workstream_meta: None,
            crystallized: None,
            content_changed: true,
        })),
        "2026-01-02T00:00:00Z",
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("reusing existing publication_id"),
        "unexpected error: {err}"
    );

    // Unchanged publish MUST refer to an existing publication_id with matching blake3.
    let err_unchanged = build_dataset_upsert_op(
        Some(&existing),
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: existing.id.clone(),
            uri: existing.uri.clone(),
            title: existing.title.clone(),
            description: String::new(),
            kind: DatasetKind::StructuredParquet,
            mime_type: "application/vnd.apache.parquet".into(),
            version: VersionLabel::new("v1").unwrap(),
            publication_id: PublicationId::new("pub_fixed_id").unwrap(),
            parent_publication_id: None,
            resolved_acks: Vec::new(),
            blake3: BlobHash::new("c".repeat(64)).unwrap(),
            local_blob_sha256: "c".repeat(64),
            byte_size: 128,
            row_count: 5,
            columns: vec!["x".into()],
            schema: json!({}),
            descriptor: AssetDescriptor::default(),
            tags: Vec::new(),
            derived_from: Vec::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            remote_prefix: String::new(),
            encrypted: false,
            sql_table: None,
            note: String::new(),
            pk_columns: None,
            role: Some("data".into()),
            workstream_meta: None,
            crystallized: None,
            content_changed: false,
        })),
        "2026-01-02T00:00:00Z",
    )
    .unwrap_err();
    assert!(
        err_unchanged.to_string().contains("mismatched content blake3"),
        "unexpected unchanged error: {err_unchanged}"
    );

    // Promote boundary MUST reject reusing an existing publication_id.
    let err_promote = build_dataset_upsert_op(
        Some(&existing),
        DatasetCommand::Promote(ObservedBranchPromotion {
            new_publication_id: PublicationId::new("pub_fixed_id").unwrap(),
            parent_publication_id: None,
            resolved_acks: Vec::new(),
            next_version: VersionLabel::new("v2").unwrap(),
            kind: DatasetKind::StructuredParquet,
            mime_type: "application/vnd.apache.parquet".into(),
            local_blob_sha256: "a".repeat(64),
            blake3: BlobHash::new("a".repeat(64)).unwrap(),
            byte_size: 128,
            remote_prefix: String::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            encrypted: false,
            row_count: 5,
            columns: Vec::new(),
            schema: json!({}),
            sql_table: None,
            pk_columns: None,
            note: String::new(),
        }),
        "2026-01-02T00:00:00Z",
    )
    .unwrap_err();
    assert!(
        err_promote
            .to_string()
            .contains("reusing existing publication_id"),
        "unexpected promote error: {err_promote}"
    );

    // Finalizer MUST reject duplicate publication_ids in a single authored AssetUpsert payload.
    let mut dup_op = kernel_core::ops::OpPayload::AssetUpsert {
        id: existing.id.clone(),
        uri: existing.uri.clone(),
        title: existing.title.clone(),
        description: String::new(),
        kind: "structured_dataset".into(),
        storage_mode: "managed".into(),
        source_url: String::new(),
        mount_name: "managed_local".into(),
        remote_prefix: String::new(),
        local_blob_sha256: "a".repeat(64),
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: 128,
        object_count: 1,
        etag: "a".repeat(16),
        schema: json!({}),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: Vec::new(),
        derived_from: Vec::new(),
        provenance: json!({
            "versions": [
                { "publication_id": "pub_dup", "version": "v1", "kind": "structured_dataset", "blake3": "a".repeat(64) },
                { "publication_id": "pub_dup", "version": "v2", "kind": "structured_dataset", "blake3": "b".repeat(64) }
            ]
        }),
        verification_status: "verified".into(),
        timestamp: "2026-01-02T00:00:00Z".into(),
    };
    let fin_err = finalize_authored_asset_payload(
        &mut dup_op,
        "0001700000020000-00000000-ra",
        "op_dup",
        "rep_a",
    )
    .unwrap_err();
    assert!(
        fin_err.to_string().contains("duplicate publication_id"),
        "unexpected finalize error: {fin_err}"
    );

    // Unchanged publish with matching blake3 updates location cleanly and preserves `.enc` flag.
    let mut existing_enc = existing.clone();
    existing_enc.provenance = json!({
        "versions": [{
            "publication_id": "pub_fixed_id",
            "version": "v1",
            "blake3": "a".repeat(64),
            "object_key": "tables/ast_1/pub_fixed_id.parquet.enc",
            "location_hlc_sort": "0001700000010000-00000000-ra",
            "hlc_sort": "0001700000010000-00000000-ra"
        }]
    });
    let op_same_loc = build_dataset_upsert_op(
        Some(&existing_enc),
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: existing_enc.id.clone(),
            uri: existing_enc.uri.clone(),
            title: existing_enc.title.clone(),
            description: String::new(),
            kind: DatasetKind::StructuredParquet,
            mime_type: "application/vnd.apache.parquet".into(),
            version: VersionLabel::new("v1").unwrap(),
            publication_id: PublicationId::new("pub_fixed_id").unwrap(),
            parent_publication_id: None,
            resolved_acks: Vec::new(),
            blake3: BlobHash::new("a".repeat(64)).unwrap(),
            local_blob_sha256: "a".repeat(64),
            byte_size: 128,
            row_count: 5,
            columns: vec!["x".into()],
            schema: json!({}),
            descriptor: AssetDescriptor::default(),
            tags: Vec::new(),
            derived_from: Vec::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            remote_prefix: String::new(),
            encrypted: false,
            sql_table: None,
            note: String::new(),
            pk_columns: None,
            role: Some("data".into()),
            workstream_meta: None,
            crystallized: None,
            content_changed: false,
        })),
        "2026-01-02T00:00:00Z",
    )
    .unwrap();
    let kernel_core::ops::OpPayload::AssetUpsert { provenance: p_enc, .. } = op_same_loc else {
        panic!("expected AssetUpsert");
    };
    assert_eq!(p_enc["versions"][0]["kind"], "structured_dataset");
    assert_eq!(p_enc["versions"][0]["mime_type"], "application/vnd.apache.parquet");

    let op_new_loc = build_dataset_upsert_op(
        Some(&existing_enc),
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: existing_enc.id.clone(),
            uri: existing_enc.uri.clone(),
            title: existing_enc.title.clone(),
            description: String::new(),
            kind: DatasetKind::StructuredParquet,
            mime_type: "application/vnd.apache.parquet".into(),
            version: VersionLabel::new("v1").unwrap(),
            publication_id: PublicationId::new("pub_fixed_id").unwrap(),
            parent_publication_id: None,
            resolved_acks: Vec::new(),
            blake3: BlobHash::new("a".repeat(64)).unwrap(),
            local_blob_sha256: "a".repeat(64),
            byte_size: 128,
            row_count: 5,
            columns: vec!["x".into()],
            schema: json!({}),
            descriptor: AssetDescriptor::default(),
            tags: Vec::new(),
            derived_from: Vec::new(),
            source_url: "s3://demo-bucket/new.parquet".into(),
            mount_name: "s3_primary".into(),
            remote_prefix: "tables/ast_1/new.parquet".into(),
            encrypted: false,
            sql_table: None,
            note: String::new(),
            pk_columns: None,
            role: Some("data".into()),
            workstream_meta: None,
            crystallized: None,
            content_changed: false,
        })),
        "2026-01-02T00:00:00Z",
    )
    .unwrap();
    let kernel_core::ops::OpPayload::AssetUpsert { provenance: p_loc, .. } = op_new_loc else {
        panic!("expected AssetUpsert");
    };
    assert_eq!(p_loc["versions"][0]["object_key"], "tables/ast_1/new.parquet");
    assert!(p_loc["versions"][0].get("location_hlc_sort").is_none());

    // Unchanged publish with unknown publication_id MUST fail closed.
    let err_unknown_unchanged = build_dataset_upsert_op(
        Some(&existing),
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: existing.id.clone(),
            uri: existing.uri.clone(),
            title: existing.title.clone(),
            description: String::new(),
            kind: DatasetKind::StructuredParquet,
            mime_type: "application/vnd.apache.parquet".into(),
            version: VersionLabel::new("v1").unwrap(),
            publication_id: PublicationId::new("pub_does_not_exist").unwrap(),
            parent_publication_id: None,
            resolved_acks: Vec::new(),
            blake3: BlobHash::new("a".repeat(64)).unwrap(),
            local_blob_sha256: "a".repeat(64),
            byte_size: 128,
            row_count: 5,
            columns: vec!["x".into()],
            schema: json!({}),
            descriptor: AssetDescriptor::default(),
            tags: Vec::new(),
            derived_from: Vec::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            remote_prefix: String::new(),
            encrypted: false,
            sql_table: None,
            note: String::new(),
            pk_columns: None,
            role: Some("data".into()),
            workstream_meta: None,
            crystallized: None,
            content_changed: false,
        })),
        "2026-01-02T00:00:00Z",
    )
    .unwrap_err();
    assert!(err_unknown_unchanged.to_string().contains("pub_does_not_exist"));
}

#[test]
fn dataset_codec_rejects_malformed_wire_identities_clocks_and_watermarks() {
    // Non-managed assets decode as Other regardless of provenance shape.
    assert_eq!(
        decode_dataset_content_state(&json!({}), "file_ref", "reference").unwrap(),
        AssetContentState::Other
    );
    // Reject legacy remote_key alias.
    assert!(decode_dataset_content_state(
        &json!({
            "versions": [{
                "publication_id": "pub_1",
                "kind": "structured_dataset",
                "hlc_sort": "0001700000010000-00000000-ra",
                "remote_key": "legacy/key.parquet"
            }]
        }),
        "structured_dataset",
        "managed",
    )
    .is_err());
    // Reject empty/invalid publication_id and invalid HLC clock format.
    assert!(decode_dataset_content_state(
        &json!({
            "versions": [{
                "publication_id": "   ",
                "kind": "structured_dataset",
                "hlc_sort": "0001700000010000-00000000-ra"
            }]
        }),
        "structured_dataset",
        "managed",
    )
    .is_err());
    assert!(decode_dataset_content_state(
        &json!({
            "versions": [{
                "publication_id": "pub_1",
                "kind": "structured_dataset",
                "hlc_sort": "   "
            }]
        }),
        "structured_dataset",
        "managed",
    )
    .is_err());
    // Reject invalid parent_publication_id, resolved_publication_id, dataset kind,
    // object_key without location_hlc_sort, and verification_status without verification_hlc_sort.
    for bad_entry in [
        json!({
            "publication_id": "pub_1",
            "parent_publication_id": "legacy:old",
            "kind": "structured_dataset",
            "hlc_sort": "0001700000010000-00000000-ra"
        }),
        json!({
            "publication_id": "pub_1",
            "resolved_publication_ids": ["legacy:ack"],
            "kind": "structured_dataset",
            "hlc_sort": "0001700000010000-00000000-ra"
        }),
        json!({
            "publication_id": "pub_1",
            "kind": "unknown_kind",
            "hlc_sort": "0001700000010000-00000000-ra"
        }),
        json!({
            "publication_id": "pub_1",
            "kind": "structured_dataset",
            "hlc_sort": "0001700000010000-00000000-ra",
            "object_key": "tables/a/b.parquet"
        }),
        json!({
            "publication_id": "pub_1",
            "kind": "structured_dataset",
            "hlc_sort": "0001700000010000-00000000-ra",
            "verification_status": "verified"
        }),
    ] {
        assert!(
            decode_dataset_content_state(
                &json!({ "versions": [bad_entry] }),
                "structured_dataset",
                "managed",
            )
            .is_err(),
            "malformed wire entry must be rejected: {bad_entry}"
        );
    }
    // Reject empty HLC watermark and invalid watermark publication_id.
    assert!(decode_dataset_content_state(
        &json!({
            "versions": [],
            "resolved_conflict_ids": ["pub_1"],
            "resolved_conflict_watermarks": { "pub_1": "|op_1" }
        }),
        "structured_dataset",
        "managed",
    )
    .is_err());
    assert!(decode_dataset_content_state(
        &json!({
            "versions": [],
            "resolved_conflict_watermarks": { "   ": "0001700000010000-00000000-ra|op_1" }
        }),
        "structured_dataset",
        "managed",
    )
    .is_err());
    // Infinity `*` dominates finite watermark for same trimmed publication_id regardless of order.
    let inf_win = decode_dataset_content_state(
        &json!({
            "versions": [],
            "resolved_conflict_ids": ["pub_inf"],
            "resolved_conflict_watermarks": {
                " pub_inf": "*",
                "pub_inf ": "0001700000010000-00000000-ra|op_1"
            }
        }),
        "structured_dataset",
        "managed",
    )
    .unwrap();
    let AssetContentState::Empty {
        resolved_acks,
        ack_watermarks,
    } = inf_win
    else {
        panic!("expected Empty");
    };
    assert!(resolved_acks.contains(&PublicationId::new("pub_inf").unwrap()));
    assert!(!ack_watermarks.contains_key(&PublicationId::new("pub_inf").unwrap()));
}

#[test]
fn mixed_managed_other_and_reference_rows_stay_associative_and_order_invariant() {
    let t1 = "0001700000010000-00000000-ra";
    let t2 = "0001700000020000-00000000-rb";
    let t3 = "0001700000030000-00000000-rc";

    let row_ds_a = make_owned_row(
        t1,
        "op_a",
        111,
        json!({
            "versions": [{
                "publication_id": "pub_a",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "1".repeat(64),
                "byte_size": 111,
                "hlc_sort": t1,
                "op_id": "op_a"
            }]
        }),
    );
    let mut row_raw_blob = OwnedAssetRow {
        kind: "raw_blob".into(),
        storage_mode: "managed".into(),
        mime_type: "application/octet-stream".into(),
        local_blob_sha256: "2".repeat(64),
        byte_size: 222,
        provenance_json: "{}".into(),
        hlc_sort: t3.into(),
        winner_op_id: "op_b".into(),
        ..row_ds_a.clone()
    };
    row_raw_blob.recompute_revision();
    canonicalize_incoming_asset_row(&mut row_raw_blob).unwrap();

    let mut row_reference = OwnedAssetRow {
        kind: "file_ref".into(),
        storage_mode: "reference".into(),
        source_url: "file:///example/report.csv".into(),
        mount_name: "local_fs".into(),
        byte_size: 333,
        provenance_json: "{}".into(),
        hlc_sort: t3.into(),
        winner_op_id: "op_ref".into(),
        ..row_ds_a.clone()
    };
    row_reference.recompute_revision();
    canonicalize_incoming_asset_row(&mut row_reference).unwrap();

    let row_empty = make_owned_row(
        t2,
        "op_empty",
        0,
        json!({
            "versions": [],
            "resolved_conflict_ids": ["pub_old"],
            "resolved_conflict_watermarks": {
                "pub_old": format!("{t2}|op_empty")
            }
        }),
    );

    let row_ds_c = make_owned_row(
        t2,
        "op_c",
        444,
        json!({
            "versions": [{
                "publication_id": "pub_c",
                "version": "v2",
                "kind": "structured_dataset",
                "blake3": "3".repeat(64),
                "byte_size": 444,
                "hlc_sort": t2,
                "op_id": "op_c"
            }]
        }),
    );

    // Note on frozen Snapshot v4 content-family boundary:
    // Within a single entity lifecycle (without cross-family deletion `P(T1) + D(T2) + R(T3)`),
    // joining any combination of `ManagedPublished`, `ManagedEmpty`, and `Other` (`raw_blob` /
    // `reference`) is strictly commutative and associative across ALL 30 persisted `OwnedAssetRow`
    // columns because `HeadProjection` exhaustively owns `storage_mode` and every Head column.
    let perms = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    for (label, triple, expected_byte_size) in [
        ("managed_raw_blob", [&row_ds_a, &row_raw_blob, &row_ds_c], 444),
        ("external_reference", [&row_ds_a, &row_reference, &row_ds_c], 444),
        ("published_reference_empty", [&row_ds_a, &row_reference, &row_empty], 111),
        ("empty_reference_raw_blob", [&row_empty, &row_reference, &row_raw_blob], 0),
    ] {
        let left_ref = merge_asset_rows_canonical(
            &merge_asset_rows_canonical(triple[0], triple[1]).unwrap(),
            triple[2],
        )
        .unwrap();
        let right_ref = merge_asset_rows_canonical(
            triple[0],
            &merge_asset_rows_canonical(triple[1], triple[2]).unwrap(),
        )
        .unwrap();
        assert_eq!(left_ref.storage_mode, "managed", "{label}: managed content projection sets managed mode");
        assert_eq!(left_ref.kind, "structured_dataset", "{label}: dataset head wins content");
        assert_eq!(left_ref.byte_size, expected_byte_size, "{label}: projected byte_size exact");
        assert_eq!(
            left_ref, right_ref,
            "{label}: full 30-column OwnedAssetRow associativity parity"
        );
        for p in perms {
            let m = merge_asset_rows_canonical(
                &merge_asset_rows_canonical(triple[p[0]], triple[p[1]]).unwrap(),
                triple[p[2]],
            )
            .unwrap();
            assert_eq!(
                m, left_ref,
                "{label}: perm {p:?} full 30-column OwnedAssetRow parity"
            );
        }
    }

    // Two pure `Other` (reference) rows still merge via LWW without projecting dataset metadata.
    let mut row_ref_older = row_reference.clone();
    row_ref_older.hlc_sort = t1.into();
    row_ref_older.winner_op_id = "op_ref_old".into();
    row_ref_older.title = "Older Ref".into();
    row_ref_older.recompute_revision();
    let merged_refs = merge_asset_rows_canonical(&row_ref_older, &row_reference).unwrap();
    assert_eq!(merged_refs.storage_mode, "reference");
    assert_eq!(merged_refs.kind, "file_ref");

    // Duplicate `head_publication_id` entries in a legacy array must NOT pick an array-order-dependent target.
    let dup_order_ab = make_owned_row(
        t2,
        "op_dup",
        999,
        json!({
            "head_publication_id": "pub_dup",
            "versions": [
                {
                    "publication_id": "pub_dup",
                    "version": "v1",
                    "kind": "structured_dataset",
                    "blake3": "a".repeat(64),
                    "hlc_sort": t1,
                    "op_id": "op_1"
                },
                {
                    "publication_id": "pub_dup",
                    "version": "v1",
                    "kind": "structured_dataset",
                    "blake3": "a".repeat(64),
                    "hlc_sort": t2,
                    "op_id": "op_2"
                }
            ]
        }),
    );
    let dup_order_ba = make_owned_row(
        t2,
        "op_dup",
        999,
        json!({
            "head_publication_id": "pub_dup",
            "versions": [
                {
                    "publication_id": "pub_dup",
                    "version": "v1",
                    "kind": "structured_dataset",
                    "blake3": "a".repeat(64),
                    "hlc_sort": t2,
                    "op_id": "op_2"
                },
                {
                    "publication_id": "pub_dup",
                    "version": "v1",
                    "kind": "structured_dataset",
                    "blake3": "a".repeat(64),
                    "hlc_sort": t1,
                    "op_id": "op_1"
                }
            ]
        }),
    );
    assert_eq!(dup_order_ab.byte_size, dup_order_ba.byte_size);
    assert_eq!(dup_order_ab.provenance_json, dup_order_ba.provenance_json);
    assert_eq!(dup_order_ab.revision, dup_order_ba.revision);

    // Unchanged publish against legacy publication carrying only `local_blob_sha256` (no `blake3`)
    // rejects mismatched hash and accepts matching hash.
    let existing_sha_only = AssetRecord {
        id: "ast_sha_only".into(),
        scope_id: "project:demo-lab".into(),
        uri: "data://ws/demo-lab/legacy_sha".into(),
        title: "Legacy SHA".into(),
        description: String::new(),
        kind: "structured_dataset".into(),
        storage_mode: "managed".into(),
        source_url: String::new(),
        mount_name: "managed_local".into(),
        remote_prefix: String::new(),
        local_blob_sha256: "d".repeat(64),
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: 128,
        object_count: 1,
        etag: "d".repeat(16),
        schema: json!({}),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: Vec::new(),
        derived_from: Vec::new(),
        provenance: json!({
            "versions": [{
                "publication_id": "pub_sha_only",
                "version": "v1",
                "kind": "structured_dataset",
                "local_blob_sha256": "d".repeat(64),
                "hlc_sort": t1,
                "op_id": "op_1"
            }]
        }),
        verification_status: "verified".into(),
        revision: "rev_1".into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
    };
    let sha_mismatch = build_dataset_upsert_op(
        Some(&existing_sha_only),
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: existing_sha_only.id.clone(),
            uri: existing_sha_only.uri.clone(),
            title: existing_sha_only.title.clone(),
            description: String::new(),
            kind: DatasetKind::StructuredParquet,
            mime_type: "application/vnd.apache.parquet".into(),
            version: VersionLabel::new("v1").unwrap(),
            publication_id: PublicationId::new("pub_sha_only").unwrap(),
            parent_publication_id: None,
            resolved_acks: Vec::new(),
            blake3: BlobHash::new("e".repeat(64)).unwrap(),
            local_blob_sha256: "e".repeat(64),
            byte_size: 128,
            row_count: 1,
            columns: vec!["x".into()],
            schema: json!({}),
            descriptor: AssetDescriptor::default(),
            tags: Vec::new(),
            derived_from: Vec::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            remote_prefix: String::new(),
            encrypted: false,
            sql_table: None,
            note: String::new(),
            pk_columns: None,
            role: Some("data".into()),
            workstream_meta: None,
            crystallized: None,
            content_changed: false,
        })),
        "2026-01-02T00:00:00Z",
    );
    assert!(sha_mismatch.is_err(), "mismatched local_blob_sha256 must fail closed");

    let sha_match = build_dataset_upsert_op(
        Some(&existing_sha_only),
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: existing_sha_only.id.clone(),
            uri: existing_sha_only.uri.clone(),
            title: existing_sha_only.title.clone(),
            description: String::new(),
            kind: DatasetKind::StructuredParquet,
            mime_type: "application/vnd.apache.parquet".into(),
            version: VersionLabel::new("v1").unwrap(),
            publication_id: PublicationId::new("pub_sha_only").unwrap(),
            parent_publication_id: None,
            resolved_acks: Vec::new(),
            blake3: BlobHash::new("d".repeat(64)).unwrap(),
            local_blob_sha256: "d".repeat(64),
            byte_size: 128,
            row_count: 1,
            columns: vec!["x".into()],
            schema: json!({}),
            descriptor: AssetDescriptor::default(),
            tags: Vec::new(),
            derived_from: Vec::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            remote_prefix: String::new(),
            encrypted: false,
            sql_table: None,
            note: String::new(),
            pk_columns: None,
            role: Some("data".into()),
            workstream_meta: None,
            crystallized: None,
            content_changed: false,
        })),
        "2026-01-02T00:00:00Z",
    );
    assert!(sha_match.is_ok(), "matching local_blob_sha256 must succeed");
}

#[test]
fn nested_publication_acks_and_watermarks_preserve_prune_homomorphism_and_projection_closure() {
    let t1 = "0001700000010000-00000000-ra";
    let t2 = "0001700000020000-00000000-rb";
    let t3 = "0001700000030000-00000000-rc";
    let pid_branch = PublicationId::new("pub_branch").unwrap();

    // 1. Surviving entry `pub_new@T3` with nested `resolved_publication_ids: ["pub_branch"]`
    //    supplied alongside an older set-level watermark `T1`: `from_entries` MUST lift the
    //    watermark to `T3` so pruning at `T2` keeps both nested and set-level acks intact.
    let surviving_nested = PublicationSet::from_entries(
        vec![make_pub_fact(
            "pub_new",
            t3,
            Some("op_new"),
            None,
            Some(128),
            ("", "", ""),
            Some("pub_branch"),
            BTreeMap::new(),
        )],
        BTreeMap::from([(pid_branch.clone(), (t1.into(), "op_1".into()))]),
    );
    // 2. Pruned entry `pub_old@T1` with nested ack `pub_branch`.
    let pruned_nested = PublicationSet::from_entries(
        vec![make_pub_fact(
            "pub_old",
            t1,
            Some("op_old"),
            None,
            Some(64),
            ("", "", ""),
            Some("pub_branch"),
            BTreeMap::new(),
        )],
        BTreeMap::new(),
    );
    // 3. Empty set with newer finite watermark `T3` vs unwatermarked infinity `*`.
    let empty_wm_t3 = AssetContentState::Empty {
        resolved_acks: BTreeSet::from([pid_branch.clone()]),
        ack_watermarks: BTreeMap::from([(pid_branch.clone(), (t3.into(), "op_3".into()))]),
    };
    let empty_wm_inf = AssetContentState::Empty {
        resolved_acks: BTreeSet::from([pid_branch.clone()]),
        ack_watermarks: BTreeMap::new(),
    };

    let cases = [&surviving_nested, &pruned_nested, &empty_wm_t3, &empty_wm_inf];
    let base_meta = RowMetaSlice {
        uri: "data://ws/demo-lab/service_metrics",
        verification_status: "verified",
        provenance_json: "{}",
    };
    for &a in &cases {
        for &b in &cases {
            for tomb in [t1, t2, t3] {
                let (j_then_p, _) = a.join(b).prune_through(tomb, "op_z");
                let p_then_j = a
                    .prune_through(tomb, "op_z")
                    .0
                    .join(&b.prune_through(tomb, "op_z").0);
                assert_eq!(
                    j_then_p, p_then_j,
                    "nested publication ack vs set watermark prune homomorphism violated at {tomb}"
                );
                let proj = project_content_state(&j_then_p, &base_meta)
                    .unwrap()
                    .expect("managed state projects");
                let prov_val: Value = serde_json::from_str(&proj.provenance_json).unwrap();
                let roundtrip = decode_dataset_content_state(
                    &prov_val,
                    &proj.columns.kind,
                    &proj.columns.storage_mode,
                )
                .unwrap();
                assert_eq!(roundtrip, j_then_p);
            }
        }
    }

    // Explicit sanity checks:
    // - `pruned_nested` joined with `empty_wm_t3` and pruned at `t2` drops `pub_old@T1` but keeps `pub_branch@T3`.
    let (pruned_pair, changed) = pruned_nested.join(&empty_wm_t3).prune_through(t2, "op_z");
    assert!(changed);
    assert_eq!(pruned_pair, empty_wm_t3);

    // - `surviving_nested` pruned at `t2` is untouched because its nested ack watermark lifted to `T3`.
    let (kept_surviving, changed_surviving) = surviving_nested.prune_through(t2, "op_z");
    assert!(!changed_surviving);
    assert_eq!(kept_surviving, surviving_nested);

    // - `surviving_nested` joined with `empty_wm_inf` promotes `pub_branch` to infinity `*` and survives `t3`.
    let (inf_after_t3, _) = surviving_nested.join(&empty_wm_inf).prune_through(t3, "op_z");
    assert_eq!(inf_after_t3, empty_wm_inf);
}
