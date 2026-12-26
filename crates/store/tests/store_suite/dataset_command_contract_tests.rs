use kernel_core::models::{AssetDescriptor, AssetRecord};
use kernel_core::ops::ActorRef;
use kernel_store::dataset::{
    build_dataset_upsert_op, compile_dataset_command, BlobHash, CheckedVerification,
    DatasetCommand, DatasetDescribePatch, DatasetKind, DatasetLifecycleChange, DatasetView,
    NewDatasetPublication, ObservedConflictAck, PublicationId, PublicationLocationTransition,
    VersionLabel, WritePrecondition,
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
    assert!(WritePrecondition::CreateOnly.check(None).is_ok());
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
    assert!(WritePrecondition::CreateOnly.check(Some(&live)).is_err());
    assert!(WritePrecondition::MatchRevision(live.revision.clone())
        .check(Some(&live))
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
