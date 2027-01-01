use kernel_core::models::{AssetDescriptor, AssetRecord};
use kernel_core::ops::ActorRef;
use kernel_store::dataset::{
    build_dataset_upsert_op, check_asset_precondition, compile_dataset_command, BlobHash,
    CheckedVerification, DatasetCommand, DatasetDescribePatch, DatasetKind,
    DatasetLifecycleChange, DatasetView, NewDatasetPublication, ObservedBranchPromotion,
    ObservedConflictAck, PublicationId, PublicationLocationTransition, VersionLabel,
    WritePrecondition,
};
use kernel_store::Store;
use serde_json::{json, Value};

fn mk_rec(kind: &str, provenance: Value) -> AssetRecord {
    AssetRecord {
        id: "ast_w2c_int".into(),
        uri: "data://shared/demo-lab/w2c_int".into(),
        title: "Wave 2C Int".into(),
        description: "desc".into(),
        kind: kind.into(),
        storage_mode: "managed".into(),
        source_url: String::new(),
        mount_name: "managed_local".into(),
        remote_prefix: String::new(),
        local_blob_sha256: "a".repeat(64),
        mime_type: "application/vnd.apache.parquet".into(),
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
        revision: "rev_w2c_1".into(),
        created_at: "2026-02-10T10:00:00Z".into(),
        updated_at: "2026-02-10T10:00:00Z".into(),
    }
}

#[test]
fn wave2c_public_dataset_command_and_precondition_integration_contract() {
    let h1 = "a".repeat(64);
    let h2 = "b".repeat(64);
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();

    // 1. WritePrecondition end-to-end checks on missing & existing Store asset
    assert!(check_asset_precondition(&WritePrecondition::CreateOnly, None).is_ok());
    assert!(WritePrecondition::from_if_match_and_body(Some("rev_1"), Some("")).is_err());
    assert_eq!(
        WritePrecondition::from_if_match_and_body(Some("\"rev_1\""), Some("rev_1")).unwrap(),
        WritePrecondition::MatchRevision("rev_1".into())
    );

    // 2. Publish -> commit -> Describe -> SetLifecycle -> RecordVerification -> UpdateLocation
    let pub_op = build_dataset_upsert_op(
        None,
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: "ast_w2c_live".into(),
            uri: "data://shared/demo-lab/w2c_live".into(),
            title: "Live".into(),
            description: "initial".into(),
            publication_id: PublicationId::new("pub_w2c_1").unwrap(),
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
            schema: json!({"cols": ["k"]}),
            descriptor: AssetDescriptor::default(),
            tags: vec!["structured_data".into()],
            derived_from: vec![],
            row_count: 2,
            columns: vec!["k".into()],
            note: "v1".into(),
            sql_table: Some("w2c_live".into()),
            workstream_meta: None,
            pk_columns: Some(vec![]),
            role: Some("deliverable".into()),
            content_changed: true,
            crystallized: None,
        })),
        "2026-02-10T10:00:00Z",
    )
    .unwrap();
    store
        .commit_ops(ActorRef::default(), Some("personal"), vec![pub_op])
        .unwrap();
    let live = store
        .get_asset_by_uri("data://shared/demo-lab/w2c_live")
        .unwrap()
        .unwrap();
    assert!(check_asset_precondition(&WritePrecondition::CreateOnly, Some(&live)).is_err());
    assert!(check_asset_precondition(
        &WritePrecondition::MatchRevision(live.revision.clone()),
        Some(&live),
    )
    .is_ok());

    // Unchanged publish when remote_prefix & prev_key are both empty
    let idemp_op = build_dataset_upsert_op(
        Some(&live),
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: live.id.clone(),
            uri: live.uri.clone(),
            title: live.title.clone(),
            description: live.description.clone(),
            publication_id: PublicationId::new("pub_w2c_1").unwrap(),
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
            encrypted: true,
            schema: json!({}),
            descriptor: live.descriptor.clone(),
            tags: live.tags.clone(),
            derived_from: vec![],
            row_count: 2,
            columns: vec!["k".into()],
            note: String::new(),
            sql_table: Some("w2c_live".into()),
            workstream_meta: None,
            pk_columns: Some(vec![]),
            role: Some("deliverable".into()),
            content_changed: false,
            crystallized: None,
        })),
        "2026-02-10T10:01:00Z",
    )
    .unwrap();
    store
        .commit_ops(ActorRef::default(), Some("personal"), vec![idemp_op])
        .unwrap();

    // Error paths: missing existing asset, no-op location update, verification hash mismatch
    assert!(compile_dataset_command(
        None,
        DatasetCommand::Describe(DatasetDescribePatch {
            title: Some("x".into()),
            description: None,
            descriptor: None,
            tags: None,
            derived_from: None,
        }),
        "2026-02-10T10:02:00Z",
    )
    .is_err());

    let non_obj = mk_rec("structured_dataset", json!("bad"));
    assert!(build_dataset_upsert_op(
        Some(&non_obj),
        DatasetCommand::UpdateLocation(vec![]),
        "2026-02-10T10:02:00Z",
    )
    .is_err());

    let no_ver_obj = mk_rec("structured_dataset", json!({}));
    assert_eq!(
        compile_dataset_command(
            Some(&no_ver_obj),
            DatasetCommand::UpdateLocation(vec![PublicationLocationTransition {
                publication_id: None,
                version: VersionLabel::new("v1"),
                expected_blake3: BlobHash::new(&h1).unwrap(),
                planned_prev_key: String::new(),
                planned_prev_encrypted: false,
                next_remote_key: "k.parquet".into(),
                next_source_url: "s3://b/k.parquet".into(),
                next_mount_name: "dp".into(),
                next_encrypted: false,
            }]),
            "2026-02-10T10:02:00Z",
        )
        .unwrap()
        .skipped,
        1
    );

    assert!(compile_dataset_command(
        Some(&live),
        DatasetCommand::RecordVerification(CheckedVerification {
            target_publication_id: PublicationId::new("pub_w2c_1"),
            expected_content_hash: BlobHash::new(&h2),
            verification_status: "verified".into(),
            assertions: json!({"passed": true}),
        }),
        "2026-02-10T10:02:00Z",
    )
    .is_err());

    let missing_pub_err = compile_dataset_command(
        Some(&live),
        DatasetCommand::RecordVerification(CheckedVerification {
            target_publication_id: PublicationId::new("pub_w2c_missing"),
            expected_content_hash: BlobHash::new(&h1),
            verification_status: "verified".into(),
            assertions: json!({"passed": true}),
        }),
        "2026-02-10T10:02:00Z",
    )
    .err()
    .expect("missing publication must fail");
    assert!(missing_pub_err.to_string().contains("not found"));

    // Fallback version-tag RecordVerification when target_publication_id is None
    let ver_op = build_dataset_upsert_op(
        Some(&live),
        DatasetCommand::RecordVerification(CheckedVerification {
            target_publication_id: None,
            expected_content_hash: BlobHash::new(&h1),
            verification_status: "failed".into(),
            assertions: json!({"passed": false}),
        }),
        "2026-02-10T10:03:00Z",
    )
    .unwrap();
    store
        .commit_ops(ActorRef::default(), Some("personal"), vec![ver_op])
        .unwrap();
    let live_after = store
        .get_asset_by_uri("data://shared/demo-lab/w2c_live")
        .unwrap()
        .unwrap();
    assert_eq!(
        DatasetView::from_asset(&live_after)
            .head()
            .unwrap()
            .verification_status(),
        Some("failed")
    );

    // SetLifecycle & Acknowledge
    let lc_op = build_dataset_upsert_op(
        Some(&live_after),
        DatasetCommand::SetLifecycle(DatasetLifecycleChange {
            next_status: "deprecated".into(),
            reason: Some("old".into()),
            replaced_by: Some("data://shared/demo-lab/w2c_next".into()),
        }),
        "2026-02-10T10:04:00Z",
    )
    .unwrap();
    let ack_op = build_dataset_upsert_op(
        Some(&live_after),
        DatasetCommand::Acknowledge(ObservedConflictAck {
            ack_tokens: vec![PublicationId::new("pub_old_conflict").unwrap()],
            note: Some("acknowledged".into()),
        }),
        "2026-02-10T10:05:00Z",
    )
    .unwrap();
    store
        .commit_ops(ActorRef::default(), Some("personal"), vec![lc_op, ack_op])
        .unwrap();
}

#[test]
fn dataset_location_legacy_match_unchanged_encrypted_publish_and_promote_pk_contracts() {
    let h1 = "a".repeat(64);
    let h2 = "b".repeat(64);

    // 1. Legacy-shape asset (no head_publication_id, no latest_blake3/blake3_hash):
    //    UpdateLocation with publication_id=None matches via (version, local_blob_sha256)
    //    and updates head location; non-matching transitions return op=None with skipped count.
    let legacy_asset = mk_rec(
        "structured_dataset",
        json!({
            "versions": [
                "ignored-non-object",
                {
                    "version": "v1",
                    "local_blob_sha256": h1,
                    "object_key": "",
                    "encrypted": false
                }
            ]
        }),
    );
    let no_match = compile_dataset_command(
        Some(&legacy_asset),
        DatasetCommand::UpdateLocation(vec![PublicationLocationTransition {
            publication_id: None,
            version: VersionLabel::new("v9"),
            expected_blake3: BlobHash::new(&h1).unwrap(),
            planned_prev_key: String::new(),
            planned_prev_encrypted: false,
            next_remote_key: "dp/v9.parquet.enc".into(),
            next_source_url: "s3://demo/dp/v9.parquet.enc".into(),
            next_mount_name: "dp".into(),
            next_encrypted: true,
        }]),
        "2026-02-10T10:06:00Z",
    )
    .unwrap();
    assert!(no_match.op.is_none());
    assert_eq!(no_match.skipped, 1);

    let legacy_out = compile_dataset_command(
        Some(&legacy_asset),
        DatasetCommand::UpdateLocation(vec![PublicationLocationTransition {
            publication_id: None,
            version: VersionLabel::new("v1"),
            expected_blake3: BlobHash::new(&h1).unwrap(),
            planned_prev_key: String::new(),
            planned_prev_encrypted: false,
            next_remote_key: "dp/v1.parquet.enc".into(),
            next_source_url: "s3://demo/dp/v1.parquet.enc".into(),
            next_mount_name: "dp".into(),
            next_encrypted: true,
        }]),
        "2026-02-10T10:06:00Z",
    )
    .unwrap();
    assert_eq!(legacy_out.skipped, 0);
    let Some(kernel_core::ops::OpPayload::AssetUpsert {
        remote_prefix,
        provenance: updated_prov,
        ..
    }) = legacy_out.op
    else {
        panic!("expected AssetUpsert");
    };
    assert_eq!(remote_prefix, "dp/v1.parquet.enc");
    assert_eq!(updated_prov["encrypted"], json!(true));

    // 2. Unchanged-content Publish with empty remote_prefix preserves existing encrypted
    //    object_key on the matching publication and skips non-object / unrelated entries.
    let mut existing_enc = mk_rec(
        "structured_dataset",
        json!({
            "head_publication_id": "pub_enc_1",
            "latest_blake3": h1,
            "pk_columns": ["id"],
            "versions": [
                "stray-non-object",
                {
                    "publication_id": "pub_other",
                    "version": "v0",
                    "blake3": h2,
                    "object_key": "dp/v0.parquet"
                },
                {
                    "publication_id": "pub_enc_1",
                    "version": "v1",
                    "blake3": h1,
                    "object_key": "dp/v1.parquet.enc"
                }
            ]
        }),
    );
    existing_enc.remote_prefix = "dp/v1.parquet.enc".into();
    existing_enc.source_url = "s3://demo/dp/v1.parquet.enc".into();
    existing_enc.mount_name = "dp".into();

    let unchanged_op = build_dataset_upsert_op(
        Some(&existing_enc),
        DatasetCommand::Publish(Box::new(NewDatasetPublication {
            id: existing_enc.id.clone(),
            uri: existing_enc.uri.clone(),
            title: existing_enc.title.clone(),
            description: existing_enc.description.clone(),
            publication_id: PublicationId::new("pub_enc_1").unwrap(),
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
            schema: json!({"cols": ["id"]}),
            descriptor: existing_enc.descriptor.clone(),
            tags: existing_enc.tags.clone(),
            derived_from: vec![],
            row_count: 2,
            columns: vec!["id".into()],
            note: "republish metadata".into(),
            sql_table: None,
            workstream_meta: None,
            pk_columns: Some(vec!["id".into()]),
            role: Some("deliverable".into()),
            content_changed: false,
            crystallized: None,
        })),
        "2026-02-10T10:07:00Z",
    )
    .unwrap();
    let kernel_core::ops::OpPayload::AssetUpsert {
        remote_prefix: kept_key,
        provenance: kept_prov,
        ..
    } = unchanged_op
    else {
        panic!("expected AssetUpsert");
    };
    assert_eq!(kept_key, "dp/v1.parquet.enc");
    assert_eq!(kept_prov["encrypted"], json!(true));
    assert_eq!(kept_prov["sql_table"], Value::Null);
    let kept_versions = kept_prov["versions"].as_array().expect("versions array");
    assert_eq!(kept_versions[0], json!("stray-non-object"));
    assert_eq!(kept_versions[1]["publication_id"], json!("pub_other"));
    assert_eq!(kept_versions[1]["object_key"], json!("dp/v0.parquet"));
    assert_eq!(kept_versions[2]["publication_id"], json!("pub_enc_1"));
    assert_eq!(kept_versions[2]["object_key"], json!("dp/v1.parquet.enc"));
    assert_eq!(kept_versions[2]["local_blob_sha256"], json!(h1));

    // 3. Promote with valid pk_columns preserves them; invalid pk_columns clears existing key.
    let prom_keep_pk = build_dataset_upsert_op(
        Some(&existing_enc),
        DatasetCommand::Promote(ObservedBranchPromotion {
            new_publication_id: PublicationId::new("pub_prom_pk").unwrap(),
            parent_publication_id: PublicationId::new("pub_enc_1"),
            resolved_acks: vec![],
            next_version: VersionLabel::new("v2").unwrap(),
            kind: DatasetKind::StructuredParquet,
            mime_type: "application/vnd.apache.parquet".into(),
            local_blob_sha256: h2.clone(),
            blake3: BlobHash::new(&h2).unwrap(),
            byte_size: 256,
            remote_prefix: String::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            encrypted: false,
            row_count: 4,
            columns: vec!["id".into(), "p99_ms".into()],
            schema: json!({"cols": ["id", "p99_ms"]}),
            sql_table: Some("service_metrics".into()),
            pk_columns: Some(vec!["id".into()]),
            note: "promote with valid pk".into(),
        }),
        "2026-02-10T10:08:00Z",
    )
    .unwrap();
    let kernel_core::ops::OpPayload::AssetUpsert {
        provenance: prov_keep_pk,
        ..
    } = prom_keep_pk
    else {
        panic!("expected AssetUpsert");
    };
    assert_eq!(prov_keep_pk["pk_columns"], json!(["id"]));

    let prom_clear_pk = build_dataset_upsert_op(
        Some(&existing_enc),
        DatasetCommand::Promote(ObservedBranchPromotion {
            new_publication_id: PublicationId::new("pub_prom_nopk").unwrap(),
            parent_publication_id: PublicationId::new("pub_enc_1"),
            resolved_acks: vec![],
            next_version: VersionLabel::new("v3").unwrap(),
            kind: DatasetKind::StructuredParquet,
            mime_type: "application/vnd.apache.parquet".into(),
            local_blob_sha256: h2.clone(),
            blake3: BlobHash::new(&h2).unwrap(),
            byte_size: 256,
            remote_prefix: String::new(),
            source_url: String::new(),
            mount_name: "managed_local".into(),
            encrypted: false,
            row_count: 4,
            columns: vec!["p99_ms".into()],
            schema: json!({"cols": ["p99_ms"]}),
            sql_table: Some("service_metrics".into()),
            pk_columns: Some(vec!["missing_col".into()]),
            note: "promote drops invalid pk".into(),
        }),
        "2026-02-10T10:09:00Z",
    )
    .unwrap();
    let kernel_core::ops::OpPayload::AssetUpsert {
        provenance: prov_clear_pk,
        ..
    } = prom_clear_pk
    else {
        panic!("expected AssetUpsert");
    };
    assert_eq!(prov_clear_pk["pk_columns"], json!([]));
}
