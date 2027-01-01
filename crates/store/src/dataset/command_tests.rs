use super::*;
use kernel_core::models::{AssetDescriptor, AssetRecord};
use kernel_core::ops::OpPayload;
use serde_json::{json, Value};

fn sample_asset(kind: &str, provenance: Value) -> AssetRecord {
    AssetRecord {
        id: "ast_cmd_1".into(),
        uri: "data://shared/demo-lab/cmd_test".into(),
        title: "Cmd Dataset".into(),
        description: "desc".into(),
        kind: kind.into(),
        storage_mode: "managed".into(),
        source_url: String::new(),
        mount_name: "managed_local".into(),
        remote_prefix: String::new(),
        local_blob_sha256: "a".repeat(64),
        mime_type: if kind == "structured_json" {
            "application/json".into()
        } else {
            "application/vnd.apache.parquet".into()
        },
        byte_size: 128,
        object_count: 1,
        etag: "a".repeat(16),
        schema: json!({"cols": ["k"]}),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: vec!["structured_data".into()],
        derived_from: vec![],
        provenance,
        verification_status: "verified".into(),
        scope_id: "personal".into(),
        revision: "rev_1".into(),
        created_at: "2026-02-10T10:00:00Z".into(),
        updated_at: "2026-02-10T10:00:00Z".into(),
    }
}

#[test]
fn write_precondition_covers_implicit_create_only_match_and_if_match_merges() {
    assert_eq!(WritePrecondition::from_optional_revision(None), WritePrecondition::Implicit);
    assert_eq!(WritePrecondition::from_optional_revision(Some("")), WritePrecondition::CreateOnly);
    assert_eq!(WritePrecondition::from_optional_revision(Some("  ")), WritePrecondition::CreateOnly);
    assert_eq!(
        WritePrecondition::from_optional_revision(Some(" rev_1 ")),
        WritePrecondition::MatchRevision("rev_1".into())
    );

    assert_eq!(WritePrecondition::parse_strict_if_match(None).unwrap(), None);
    assert_eq!(
        WritePrecondition::parse_strict_if_match(Some("\"rev_1\"")).unwrap().as_deref(),
        Some("rev_1")
    );
    assert!(WritePrecondition::parse_strict_if_match(Some("")).is_err());
    assert!(WritePrecondition::parse_strict_if_match(Some("*")).is_err());
    assert!(WritePrecondition::parse_strict_if_match(Some("r1,r2")).is_err());

    assert_eq!(WritePrecondition::from_if_match_and_body(None, None).unwrap(), WritePrecondition::Implicit);
    assert_eq!(
        WritePrecondition::from_if_match_and_body(Some("rev_1"), None).unwrap(),
        WritePrecondition::MatchRevision("rev_1".into())
    );
    assert_eq!(
        WritePrecondition::from_if_match_and_body(None, Some("")).unwrap(),
        WritePrecondition::CreateOnly
    );
    assert!(WritePrecondition::from_if_match_and_body(Some("rev_1"), Some("")).is_err());
    assert_eq!(
        WritePrecondition::from_if_match_and_body(None, Some("rev_1")).unwrap(),
        WritePrecondition::MatchRevision("rev_1".into())
    );
    assert_eq!(
        WritePrecondition::from_if_match_and_body(Some("\"rev_1\""), Some("rev_1")).unwrap(),
        WritePrecondition::MatchRevision("rev_1".into())
    );
    assert!(WritePrecondition::from_if_match_and_body(Some("rev_2"), Some("rev_1")).is_err());

    assert_eq!(WritePrecondition::Implicit.to_optional_revision(), None);
    assert_eq!(WritePrecondition::CreateOnly.to_optional_revision(), Some(String::new()));
    assert_eq!(
        WritePrecondition::MatchRevision("rev_1".into()).to_optional_revision(),
        Some("rev_1".into())
    );
    assert_eq!(WritePrecondition::Implicit.require_match_revision(), None);
    assert_eq!(WritePrecondition::CreateOnly.require_match_revision(), None);
    assert_eq!(
        WritePrecondition::MatchRevision("rev_1".into()).require_match_revision(),
        Some("rev_1")
    );

    let ast = sample_asset("structured_dataset", json!({}));
    assert!(check_asset_precondition(&WritePrecondition::Implicit, None).is_ok());
    assert!(check_asset_precondition(&WritePrecondition::Implicit, Some(&ast)).is_ok());
    assert!(check_asset_precondition(&WritePrecondition::CreateOnly, None).is_ok());
    let mm_create = check_asset_precondition(&WritePrecondition::CreateOnly, Some(&ast)).unwrap_err();
    assert_eq!(
        mm_create.clone(),
        PreconditionMismatch {
            expected: String::new(),
            actual: "rev_1".into(),
        }
    );
    assert!(format!("{mm_create:?}").contains("rev_1"));
    assert!(check_asset_precondition(&WritePrecondition::MatchRevision("rev_1".into()), Some(&ast)).is_ok());
    let mm_rev = check_asset_precondition(&WritePrecondition::MatchRevision("rev_2".into()), Some(&ast)).unwrap_err();
    assert_eq!(mm_rev.expected, "rev_2");
    assert_eq!(mm_rev.actual, "rev_1");
    assert!(check_asset_precondition(&WritePrecondition::MatchRevision("rev_1".into()), None).is_err());
    let cloned = WritePrecondition::CreateOnly.clone();
    assert!(format!("{cloned:?}").contains("CreateOnly"));
}

#[test]
fn dataset_command_describe_lifecycle_verification_and_acknowledge_contracts() {
    let h1 = "a".repeat(64);
    let mut ast = sample_asset(
        "structured_dataset",
        json!({
            "head_publication_id": "pub_1",
            "latest_blake3": h1,
            "conflict_branches": [{"publication_id": "pub_c1"}],
            "resolved_conflict_ids": ["pub_prev"],
            "resolved_conflict_watermarks": {
                "pub_prev": "0001700000005000-00000000-ra|op_prev"
            },
            "versions": [{
                "publication_id": "pub_1",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": h1,
                "local_blob_sha256": h1,
                "hlc_sort": "0001700000010000-00000000-ra",
                "verification_hlc_sort": "0001"
            }]
        }),
    );

    // Missing existing record rejected
    assert!(compile_dataset_command(
        None,
        DatasetCommand::Describe(DatasetDescribePatch {
            title: Some("t".into()),
            description: None,
            descriptor: None,
            tags: None,
            derived_from: None,
        }),
        "2026-02-10T10:00:00Z"
    )
    .is_err());

    // Describe preserves provenance/verification_status and normalizes descriptor
    let op_desc = build_dataset_upsert_op(
        Some(&ast),
        DatasetCommand::Describe(DatasetDescribePatch {
            title: Some("New Title".into()),
            description: Some("New Desc".into()),
            descriptor: None,
            tags: Some(vec!["tag_a".into()]),
            derived_from: Some(vec!["data://shared/demo-lab/up".into()]),
        }),
        "2026-02-10T10:01:00Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert {
        title,
        provenance,
        verification_status,
        ..
    } = op_desc
    else {
        panic!("expected AssetUpsert");
    };
    assert_eq!(title, "New Title");
    assert_eq!(provenance["head_publication_id"], json!("pub_1"));
    assert_eq!(verification_status, "verified");

    // SetLifecycle: disabled -> deprecated -> restored
    let op_dis = build_dataset_upsert_op(
        Some(&ast),
        DatasetCommand::SetLifecycle(DatasetLifecycleChange {
            next_status: "disabled".into(),
            reason: Some("maintenance".into()),
            replaced_by: None,
        }),
        "2026-02-10T10:02:00Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert { provenance: p_dis, .. } = op_dis else { panic!("up") };
    assert_eq!(p_dis["disabled_reason"], json!("maintenance"));
    ast.provenance = p_dis;

    let op_dis_clear = build_dataset_upsert_op(
        Some(&ast),
        DatasetCommand::SetLifecycle(DatasetLifecycleChange {
            next_status: "disabled".into(),
            reason: Some("  ".into()),
            replaced_by: None,
        }),
        "2026-02-10T10:02:30Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert { provenance: p_dis2, .. } = op_dis_clear else { panic!("up") };
    assert!(p_dis2.get("disabled_reason").is_none());

    let op_dep = build_dataset_upsert_op(
        Some(&ast),
        DatasetCommand::SetLifecycle(DatasetLifecycleChange {
            next_status: "deprecated".into(),
            reason: Some("superseded".into()),
            replaced_by: Some("data://shared/demo-lab/v2".into()),
        }),
        "2026-02-10T10:03:00Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert {
        provenance: p_dep,
        descriptor: d_dep,
        ..
    } = op_dep
    else {
        panic!("up");
    };
    assert!(p_dep.get("disabled_at").is_none());
    assert_eq!(p_dep["deprecation_reason"], json!("superseded"));
    assert_eq!(p_dep["replaced_by"], json!("data://shared/demo-lab/v2"));
    assert_eq!(d_dep.not_for, "Deprecated: superseded");
    ast.provenance = p_dep;
    ast.descriptor = d_dep;

    let op_dep_clear = build_dataset_upsert_op(
        Some(&ast),
        DatasetCommand::SetLifecycle(DatasetLifecycleChange {
            next_status: "deprecated".into(),
            reason: None,
            replaced_by: None,
        }),
        "2026-02-10T10:03:30Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert { provenance: p_dep2, .. } = op_dep_clear else { panic!("up") };
    assert!(p_dep2.get("deprecation_reason").is_none());
    assert!(p_dep2.get("replaced_by").is_none());

    let op_rest = build_dataset_upsert_op(
        Some(&ast),
        DatasetCommand::SetLifecycle(DatasetLifecycleChange {
            next_status: "verified".into(),
            reason: None,
            replaced_by: None,
        }),
        "2026-02-10T10:04:00Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert {
        provenance: p_rest,
        descriptor: d_rest,
        ..
    } = op_rest
    else {
        panic!("up");
    };
    assert!(p_rest.get("deprecated_at").is_none());
    assert!(d_rest.not_for.is_empty());

    // RecordVerification: hash mismatch rejected; matching pid & fallback version succeed
    assert!(compile_dataset_command(
        Some(&ast),
        DatasetCommand::RecordVerification(CheckedVerification {
            target_publication_id: PublicationId::new("pub_1"),
            expected_content_hash: BlobHash::new("f".repeat(64)),
            verification_status: "verified".into(),
            assertions: json!({"passed": true}),
        }),
        "2026-02-10T10:05:00Z",
    )
    .is_err());

    let op_ver = build_dataset_upsert_op(
        Some(&ast),
        DatasetCommand::RecordVerification(CheckedVerification {
            target_publication_id: PublicationId::new("pub_1"),
            expected_content_hash: BlobHash::new(&h1),
            verification_status: "failed".into(),
            assertions: json!({"passed": false}),
        }),
        "2026-02-10T10:05:00Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert {
        provenance: p_ver,
        verification_status: vs_ver,
        ..
    } = op_ver
    else {
        panic!("up");
    };
    assert_eq!(vs_ver, "failed");
    assert_eq!(p_ver["versions"][0]["verification_status"], json!("failed"));
    assert!(p_ver["versions"][0].get("verification_hlc_sort").is_none());

    // Fallback version match when target_publication_id is None
    let op_ver_fb = build_dataset_upsert_op(
        Some(&ast),
        DatasetCommand::RecordVerification(CheckedVerification {
            target_publication_id: None,
            expected_content_hash: None,
            verification_status: "verified".into(),
            assertions: json!({"passed": true}),
        }),
        "2026-02-10T10:05:30Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert { provenance: p_fb, .. } = op_ver_fb else { panic!("up") };
    assert_eq!(p_fb["versions"][0]["verification_status"], json!("verified"));

    // Acknowledge merges resolved_conflict_ids monotonically & clears conflict_branches
    let op_ack = build_dataset_upsert_op(
        Some(&ast),
        DatasetCommand::Acknowledge(ObservedConflictAck {
            ack_tokens: vec![PublicationId::new("pub_c1").unwrap()],
            note: Some("keep head".into()),
        }),
        "2026-02-10T10:06:00Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert { provenance: p_ack, .. } = op_ack else { panic!("up") };
    assert!(p_ack.get("conflict_branches").is_none());
    assert_eq!(p_ack["last_resolution_note"], json!("keep head"));
    assert_eq!(p_ack["resolved_conflict_ids"], json!(["pub_c1", "pub_prev"]));
}

#[test]
fn dataset_command_update_location_publish_and_promote_contracts() {
    let h1 = "a".repeat(64);
    let h2 = "b".repeat(64);

    // UpdateLocation: no versions -> skipped
    let no_vers = sample_asset("structured_dataset", json!("not_an_object"));
    let out_nv = compile_dataset_command(
        Some(&no_vers),
        DatasetCommand::UpdateLocation(vec![PublicationLocationTransition {
            publication_id: PublicationId::new("pub_1"),
            version: VersionLabel::new("v1"),
            expected_blake3: BlobHash::new(&h1).unwrap(),
            planned_prev_key: String::new(),
            planned_prev_encrypted: false,
            next_remote_key: "artifacts/k1.parquet".into(),
            next_source_url: "s3://b/artifacts/k1.parquet".into(),
            next_mount_name: "dp".into(),
            next_encrypted: false,
        }]),
        "2026-02-10T10:10:00Z",
    )
    .unwrap();
    assert!(out_nv.op.is_none());
    assert_eq!(out_nv.skipped, 1);

    let empty_obj = sample_asset("structured_dataset", json!({}));
    assert!(build_dataset_upsert_op(
        Some(&empty_obj),
        DatasetCommand::UpdateLocation(vec![]),
        "2026-02-10T10:10:00Z",
    )
    .is_err());

    // UpdateLocation: match head + skip downgrade/stale
    let ver_ast = sample_asset(
        "structured_dataset",
        json!({
            "head_publication_id": "pub_1",
            "latest_blake3": h1,
            "versions": [
                "not_obj",
                {
                    "publication_id": "pub_1",
                    "version": "v1",
                    "blake3": h1,
                    "object_key": "",
                    "encrypted": false,
                    "location_hlc_sort": "0001"
                },
                {
                    "publication_id": "pub_2",
                    "version": "v2",
                    "local_blob_sha256": h2,
                    "object_key": "old.parquet.enc",
                    "encrypted": true
                }
            ]
        }),
    );
    let out_loc = compile_dataset_command(
        Some(&ver_ast),
        DatasetCommand::UpdateLocation(vec![
            PublicationLocationTransition {
                publication_id: PublicationId::new("pub_1"),
                version: VersionLabel::new("v1"),
                expected_blake3: BlobHash::new(&h1).unwrap(),
                planned_prev_key: String::new(),
                planned_prev_encrypted: false,
                next_remote_key: "artifacts/v1.parquet.enc".into(),
                next_source_url: "s3://b/artifacts/v1.parquet.enc".into(),
                next_mount_name: "dp".into(),
                next_encrypted: true,
            },
            PublicationLocationTransition {
                publication_id: PublicationId::new("pub_2"),
                version: None,
                expected_blake3: BlobHash::new(&h2).unwrap(),
                planned_prev_key: "old.parquet.enc".into(),
                planned_prev_encrypted: true,
                next_remote_key: "artifacts/v2.parquet".into(),
                next_source_url: "s3://b/artifacts/v2.parquet".into(),
                next_mount_name: "dp".into(),
                next_encrypted: false, // downgrade MUST be skipped
            },
        ]),
        "2026-02-10T10:11:00Z",
    )
    .unwrap();
    assert_eq!(out_loc.skipped, 1);
    let OpPayload::AssetUpsert { remote_prefix, provenance, .. } = out_loc.op.unwrap() else {
        panic!("up");
    };
    assert_eq!(remote_prefix, "artifacts/v1.parquet.enc");
    assert_eq!(provenance["encrypted"], json!(true));

    // Publish: structured JSON + unchanged remote preservation + crystallized
    let op_js = build_dataset_upsert_op(
        None,
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: "ast_js".into(),
            uri: "data://shared/demo-lab/doc".into(),
            title: "Doc".into(),
            description: String::new(),
            publication_id: PublicationId::new("pub_js1").unwrap(),
            parent_publication_id: Some(PublicationId::new("pub_js0").unwrap()),
            resolved_acks: vec![PublicationId::new("pub_ack").unwrap()],
            version: VersionLabel::new("v1").unwrap(),
            kind: DatasetKind::StructuredJson,
            mime_type: "application/json".into(),
            local_blob_sha256: h1.clone(),
            blake3: BlobHash::new(&h1).unwrap(),
            byte_size: 32,
            remote_prefix: String::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            encrypted: false,
            schema: json!({"format": "json_doc"}),
            descriptor: AssetDescriptor::default(),
            tags: vec!["structured_data".into()],
            derived_from: vec![],
            row_count: 1,
            columns: vec!["k".into()],
            note: "init".into(),
            sql_table: Some("ignored_for_json".into()),
            workstream_meta: Some(("ws_1".into(), "demo-lab".into())),
            pk_columns: Some(vec![]),
            role: Some("state".into()),
            content_changed: true,
            crystallized: None,
        })),
        "2026-02-10T10:13:00Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert { provenance: p_js, .. } = op_js else { panic!("up") };
    assert_eq!(p_js["sql_table"], Value::Null);
    assert_eq!(p_js["versions"][0]["sql_table"], json!(""));

    // Unchanged publish preserves existing remote key when new upload is empty & updates when uploaded
    let mut ex_rem = sample_asset(
        "structured_dataset",
        json!({
            "versions": [{
                "publication_id": "pub_same",
                "version": "v1",
                "blake3": h1,
                "object_key": "artifacts/existing.parquet.enc",
                "source_url": "s3://b/artifacts/existing.parquet.enc",
                "mount_name": "dp",
                "encrypted": true
            }]
        }),
    );
    ex_rem.remote_prefix = "artifacts/existing.parquet.enc".into();
    ex_rem.source_url = "s3://b/artifacts/existing.parquet.enc".into();
    ex_rem.mount_name = "dp".into();
    let op_keep_rem = build_dataset_upsert_op(
        Some(&ex_rem),
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: ex_rem.id.clone(),
            uri: ex_rem.uri.clone(),
            title: ex_rem.title.clone(),
            description: String::new(),
            publication_id: PublicationId::new("pub_same").unwrap(),
            parent_publication_id: None,
            resolved_acks: vec![],
            version: VersionLabel::new("v1").unwrap(),
            kind: DatasetKind::StructuredParquet,
            mime_type: "application/vnd.apache.parquet".into(),
            local_blob_sha256: h1.clone(),
            blake3: BlobHash::new(&h1).unwrap(),
            byte_size: 128,
            remote_prefix: String::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            encrypted: false,
            schema: json!({}),
            descriptor: AssetDescriptor::default(),
            tags: vec![],
            derived_from: vec![],
            row_count: 2,
            columns: vec!["k".into()],
            note: String::new(),
            sql_table: Some("cmd_test".into()),
            workstream_meta: None,
            pk_columns: Some(vec![]),
            role: None,
            content_changed: false,
            crystallized: None,
        })),
        "2026-02-10T10:14:00Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert { remote_prefix: rp_keep, provenance: p_keep, .. } = op_keep_rem
    else {
        panic!("up");
    };
    assert_eq!(rp_keep, "artifacts/existing.parquet.enc");
    assert_eq!(p_keep["encrypted"], json!(true));

    // Unchanged publish with new remote upload updates object_key and clears location_hlc_sort
    let op_upd_rem = build_dataset_upsert_op(
        Some(&ex_rem),
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: ex_rem.id.clone(),
            uri: ex_rem.uri.clone(),
            title: ex_rem.title.clone(),
            description: String::new(),
            publication_id: PublicationId::new("pub_same").unwrap(),
            parent_publication_id: None,
            resolved_acks: vec![],
            version: VersionLabel::new("v1").unwrap(),
            kind: DatasetKind::StructuredParquet,
            mime_type: "application/vnd.apache.parquet".into(),
            local_blob_sha256: h1.clone(),
            blake3: BlobHash::new(&h1).unwrap(),
            byte_size: 128,
            remote_prefix: "artifacts/new.parquet.enc".into(),
            source_url: "s3://b/artifacts/new.parquet.enc".into(),
            mount_name: "dp".into(),
            encrypted: true,
            schema: json!({}),
            descriptor: AssetDescriptor::default(),
            tags: vec![],
            derived_from: vec![],
            row_count: 2,
            columns: vec!["k".into()],
            note: String::new(),
            sql_table: Some("cmd_test".into()),
            workstream_meta: None,
            pk_columns: Some(vec![]),
            role: None,
            content_changed: false,
            crystallized: None,
        })),
        "2026-02-10T10:14:30Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert { remote_prefix: rp_upd, .. } = op_upd_rem else { panic!("up") };
    assert_eq!(rp_upd, "artifacts/new.parquet.enc");

    // Crystallized publish + Promote crystallized enforces `unverified` and strips losing evidence
    let op_cryst = build_dataset_upsert_op(
        None,
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: "ast_cr".into(),
            uri: "dataset://crystallized/demo_cr".into(),
            title: "Demo Cr".into(),
            description: "cr".into(),
            publication_id: PublicationId::new("pub_cr1").unwrap(),
            parent_publication_id: None,
            resolved_acks: vec![],
            version: VersionLabel::new("v1").unwrap(),
            kind: DatasetKind::Crystallized,
            mime_type: "application/vnd.apache.parquet".into(),
            local_blob_sha256: h1.clone(),
            blake3: BlobHash::new(&h1).unwrap(),
            byte_size: 256,
            remote_prefix: String::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            encrypted: false,
            schema: json!({"cols": ["x"]}),
            descriptor: AssetDescriptor::default(),
            tags: vec!["crystallized".into()],
            derived_from: vec![],
            row_count: 5,
            columns: vec!["x".into()],
            note: String::new(),
            sql_table: Some("demo_cr".into()),
            workstream_meta: None,
            pk_columns: None,
            role: None,
            content_changed: true,
            crystallized: Some(CrystallizedPublishMeta {
                verification_status: "verified".into(),
                assertions: json!({"passed": true}),
                sql: "SELECT 1 AS x".into(),
                recipe_uri: Some("recipe://demo/cr".into()),
            }),
        })),
        "2026-02-10T10:15:00Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert { provenance: p_cr, .. } = op_cryst else { panic!("up") };
    assert_eq!(p_cr["recipe_uri"], json!("recipe://demo/cr"));

    let cr_ast = sample_asset("parquet_dataset", p_cr);
    let op_prom_cr = build_dataset_upsert_op(
        Some(&cr_ast),
        DatasetCommand::Promote(ObservedBranchPromotion {
            new_publication_id: PublicationId::new("pub_cr2").unwrap(),
            parent_publication_id: Some(PublicationId::new("pub_cr1").unwrap()),
            resolved_acks: vec![PublicationId::new("pub_cr_lose").unwrap()],
            next_version: VersionLabel::new("v2").unwrap(),
            kind: DatasetKind::Crystallized,
            mime_type: "application/vnd.apache.parquet".into(),
            local_blob_sha256: h2.clone(),
            blake3: BlobHash::new(&h2).unwrap(),
            byte_size: 256,
            remote_prefix: String::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            encrypted: false,
            row_count: 6,
            columns: vec!["x".into()],
            schema: json!({"cols": ["x"]}),
            sql_table: Some("demo_cr".into()),
            pk_columns: None,
            note: "promote branch".into(),
        }),
        "2026-02-10T10:16:00Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert {
        provenance: p_prom,
        verification_status: vs_prom,
        ..
    } = op_prom_cr
    else {
        panic!("up");
    };
    assert_eq!(vs_prom, "unverified");
    assert!(p_prom.get("assertions").is_none());
    assert!(p_prom.get("sql").is_none());
    assert!(p_prom.get("recipe_uri").is_none());

    // Promote kind flip (structured_dataset -> structured_json and back) adapts descriptor
    let op_flip_js = build_dataset_upsert_op(
        Some(&ex_rem),
        DatasetCommand::Promote(ObservedBranchPromotion {
            new_publication_id: PublicationId::new("pub_fjs").unwrap(),
            parent_publication_id: None,
            resolved_acks: vec![],
            next_version: VersionLabel::new("v2").unwrap(),
            kind: DatasetKind::StructuredJson,
            mime_type: "application/json".into(),
            local_blob_sha256: h2.clone(),
            blake3: BlobHash::new(&h2).unwrap(),
            byte_size: 64,
            remote_prefix: String::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            encrypted: false,
            row_count: 1,
            columns: vec!["k".into()],
            schema: json!({"format": "json_doc"}),
            sql_table: None,
            pk_columns: None,
            note: "flip to json".into(),
        }),
        "2026-02-10T10:17:00Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert { descriptor: d_fjs, provenance: p_fjs, .. } = op_flip_js else {
        panic!("up");
    };
    assert_eq!(d_fjs.granularity, "artifact");
    assert_eq!(p_fjs["sql_table"], Value::Null);

    let js_ast = sample_asset("structured_json", p_fjs);
    let op_flip_pq = build_dataset_upsert_op(
        Some(&js_ast),
        DatasetCommand::Promote(ObservedBranchPromotion {
            new_publication_id: PublicationId::new("pub_fpq").unwrap(),
            parent_publication_id: None,
            resolved_acks: vec![],
            next_version: VersionLabel::new("v3").unwrap(),
            kind: DatasetKind::StructuredParquet,
            mime_type: "application/vnd.apache.parquet".into(),
            local_blob_sha256: h1.clone(),
            blake3: BlobHash::new(&h1).unwrap(),
            byte_size: 128,
            remote_prefix: String::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            encrypted: false,
            row_count: 3,
            columns: vec!["k".into()],
            schema: json!({}),
            sql_table: Some("cmd_test".into()),
            pk_columns: None,
            note: "flip to parquet".into(),
        }),
        "2026-02-10T10:18:00Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert { descriptor: d_fpq, .. } = op_flip_pq else { panic!("up") };
    assert_eq!(d_fpq.granularity, "collection");
    assert!(d_fpq.access_recipe.contains("SELECT * FROM cmd_test"));
}

#[test]
fn publication_join_fallback_fills_empty_primary_fields_and_stays_commutative() {
    let h1 = "c".repeat(64);
    let prov_sparse = json!({
        "head_publication_id": "pub_fb",
        "versions": [{
            "publication_id": "pub_fb",
            "version": "v1",
            "kind": "structured_dataset",
            "mime_type": "   ",
            "blake3": h1,
            "row_count": null,
            "columns": null,
            "schema": null,
            "note": "   ",
            "custom_tag": "   ",
            "hlc_sort": "0001700000010000-00000000-ra",
            "op_id": "op_a"
        }]
    });
    let prov_rich = json!({
        "head_publication_id": "pub_fb",
        "versions": [{
            "publication_id": "pub_fb",
            "version": "v1",
            "kind": "structured_dataset",
            "mime_type": "application/vnd.apache.parquet",
            "blake3": h1,
            "row_count": 42,
            "columns": ["id", "p99_ms"],
            "schema": {"cols": ["id", "p99_ms"]},
            "note": "filled from secondary",
            "custom_tag": "team-alpha",
            "secondary_only": 7,
            "hlc_sort": "0001700000020000-00000000-rb",
            "op_id": "op_b"
        }]
    });
    let st_a =
        super::codec::decode_dataset_content_state(&prov_sparse, "structured_dataset", "managed")
            .unwrap();
    let st_b =
        super::codec::decode_dataset_content_state(&prov_rich, "structured_dataset", "managed")
            .unwrap();
    let ab = st_a.join(&st_b);
    let ba = st_b.join(&st_a);
    assert_eq!(ab, ba);
    let AssetContentState::Published(set) = ab else {
        panic!("expected published");
    };
    let pub_id = PublicationId::new("pub_fb").unwrap();
    let joined = set.get(&pub_id).expect("joined publication");
    assert_eq!(joined.mime_type(), "application/vnd.apache.parquet");
    assert_eq!(joined.note(), Some("filled from secondary"));
    assert_eq!(joined.row_count(), Some(&json!(42)));
    assert_eq!(joined.columns(), Some(&json!(["id", "p99_ms"])));
    assert_eq!(joined.schema(), Some(&json!({"cols": ["id", "p99_ms"]})));
    assert_eq!(joined.extra.get("custom_tag"), Some(&json!("team-alpha")));
    assert_eq!(joined.extra.get("secondary_only"), Some(&json!(7)));
}
