use super::codec::{decode_dataset_content_state, finalize_authored_asset_payload};
use super::projection::{encode_publication_entry, project_content_state, RowMetaSlice};
use super::resolve::{
    conflict_branch_ack_token, extract_asset_conflict_branches, extract_head_publication_id,
    extract_head_publication_id_for_asset, next_version_label_from_asset,
    publication_count_from_asset_op, resolve_requested_conflict_ack_tokens, DatasetView,
    ResolveError,
};
use super::types::{
    AssetContentState, BlobHash, DatasetKind, PublicationId, Selector, VersionLabel,
};
use crate::apply::{
    canonicalize_incoming_asset_row, enforce_asset_tombstone_in_tx, filter_asset_row_by_tombstone,
    merge_asset_rows_canonical, EntityTombstone, OwnedAssetRow,
};
use kernel_core::models::{AssetDescriptor, AssetRecord};
use kernel_core::ops::OpPayload;
use serde_json::{json, Value};

fn sample_owned(id: &str, hlc: &str, op: &str, prov: Value) -> OwnedAssetRow {
    OwnedAssetRow {
        id: id.into(),
        scope_id: "personal".into(),
        raw_scope_id: "personal".into(),
        uri: "data://ws/demo-lab/unit_cov".into(),
        title: "unit_cov".into(),
        description: String::new(),
        kind: "structured_dataset".into(),
        storage_mode: "managed".into(),
        source_url: "fs:///fallback".into(),
        mount_name: "m_fallback".into(),
        remote_prefix: "artifacts/ws/demo-lab/unit_cov/v1-key.parquet".into(),
        local_blob_sha256: "a".repeat(64),
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: 128,
        object_count: 1,
        etag: "aaaaaaaaaaaaaaaa".into(),
        schema_json: r#"{"cols":["id"]}"#.into(),
        descriptor_json: "{}".into(),
        current_version: "v1".into(),
        tags_json: "[]".into(),
        derived_from_json: "[]".into(),
        provenance_json: serde_json::to_string(&prov).unwrap(),
        verification_status: "verified".into(),
        revision: "rev_0".into(),
        version_rank: 1,
        hlc_sort: hlc.into(),
        winner_op_id: op.into(),
        created_at: "2026-02-10T10:00:00Z".into(),
        updated_at: "2026-02-10T10:00:00Z".into(),
        deleted: 0,
    }
}

fn sample_asset_record(kind: &str, prov: Value) -> AssetRecord {
    AssetRecord {
        id: "ast_rec".into(),
        scope_id: "personal".into(),
        uri: "data://ws/demo-lab/view_unit".into(),
        title: "view_unit".into(),
        description: String::new(),
        kind: kind.into(),
        storage_mode: "managed".into(),
        source_url: String::new(),
        mount_name: "managed_local".into(),
        remote_prefix: String::new(),
        local_blob_sha256: "a".repeat(64),
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: 128,
        object_count: 1,
        etag: "aaaaaaaaaaaaaaaa".into(),
        schema: json!({"cols": ["id"]}),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: prov,
        verification_status: "verified".into(),
        revision: "rev_0".into(),
        created_at: "2026-02-10T10:00:00Z".into(),
        updated_at: "2026-02-10T10:00:00Z".into(),
    }
}

#[test]
fn unit_strict_newtypes_display_ordering_and_codec_roundtrip() {
    assert_eq!(PublicationId::new("  "), None);
    assert_eq!(PublicationId::new("legacy:v1:abc"), None);
    let pid = PublicationId::new(" pub_1 ").unwrap();
    assert_eq!(pid.to_string(), "pub_1");

    assert_eq!(VersionLabel::new(""), None);
    let v2 = VersionLabel::new("v2").unwrap();
    assert_eq!(v2.to_string(), "v2");
    assert_eq!(v2.numeric_version(), 2);

    assert_eq!(BlobHash::new(" "), None);
    let short_h = BlobHash::new("abcd").unwrap();
    assert_eq!(short_h.etag_prefix(), None);
    let full_h = BlobHash::new("1".repeat(64)).unwrap();
    assert_eq!(full_h.etag_prefix(), Some("1111111111111111"));
    assert_eq!(full_h.to_string(), "1".repeat(64));

    let r_a = PublicationId::new("pub_alpha").unwrap();
    let r_b = PublicationId::new("pub_beta").unwrap();
    assert!(r_a < r_b);

    assert_eq!(DatasetKind::parse("raw_blob"), None);
    assert_eq!(DatasetKind::StructuredJson.to_string(), "structured_json");
    assert_eq!(DatasetKind::StructuredJson.default_mime_type(), "application/json");
    assert_eq!(
        DatasetKind::Crystallized.default_mime_type(),
        "application/vnd.apache.parquet"
    );
    assert_eq!(Selector::Head.to_string(), "head");
    assert_eq!(Selector::Version(v2.clone()).to_string(), "version:v2");
    assert_eq!(Selector::Publication(pid.clone()).to_string(), "publication:pub_1");

    // Unknown extension fields roundtrip losslessly across strict decode -> encode
    let wire = json!({
        "versions": [{
            "publication_id": "pub_ext",
            "version": "v1",
            "kind": "structured_dataset",
            "blake3": "a".repeat(64),
            "local_blob_sha256": "a".repeat(64),
            "hlc_sort": "0001700000010000-00000000-ra",
            "op_id": "op_1",
            "replica_id": "ra",
            "created_at": "2026-02-10T10:00:00Z",
            "note": "keep note",
            "object_key": "artifacts/demo/v1.parquet",
            "location_hlc_sort": "0001700000010000-00000000-ra",
            "custom_ext_key": {"nested": [1, 2, 3]}
        }]
    });
    let st = decode_dataset_content_state(&wire, "structured_dataset", "managed").unwrap();
    let AssetContentState::Published(set) = st else {
        panic!("expected published");
    };
    assert!(!set.is_empty());
    assert_eq!(set.len(), 1);
    let f = set.get(&PublicationId::new("pub_ext").unwrap()).unwrap();
    assert_eq!(f.note(), Some("keep note"));
    assert_eq!(f.origin().replica_id(), "ra");
    assert_eq!(f.location().object_key(), "artifacts/demo/v1.parquet");
    let encoded = encode_publication_entry(f);
    assert_eq!(encoded["custom_ext_key"], json!({"nested": [1, 2, 3]}));
    assert_eq!(encoded["object_key"], json!("artifacts/demo/v1.parquet"));
    assert!(!encoded.contains_key("remote_key"));
    assert!(AssetContentState::Published(set.clone()).is_versioned());
    assert!(!AssetContentState::Other.is_versioned());
}

#[test]
fn unit_strict_codec_rejects_legacy_and_unclocked_payloads() {
    let h = "a".repeat(64);
    // 1. Non-object or missing versions rejected on managed datasets
    assert!(decode_dataset_content_state(&json!(null), "structured_dataset", "managed").is_err());
    assert!(decode_dataset_content_state(&json!({}), "structured_dataset", "managed").is_err());

    // 2. Legacy `remote_key` alias explicitly rejected (never leaks into `extra`)
    let with_remote_key = json!({
        "versions": [{
            "publication_id": "pub_1",
            "version": "v1",
            "kind": "structured_dataset",
            "blake3": h,
            "hlc_sort": "0001700000010000-00000000-ra",
            "remote_key": "artifacts/legacy/v1.parquet"
        }]
    });
    assert!(decode_dataset_content_state(&with_remote_key, "structured_dataset", "managed").is_err());

    // 3. Missing publication_id or legacy: prefix rejected
    let missing_pid = json!({
        "versions": [{
            "version": "v1",
            "kind": "structured_dataset",
            "blake3": h,
            "hlc_sort": "0001700000010000-00000000-ra"
        }]
    });
    assert!(decode_dataset_content_state(&missing_pid, "structured_dataset", "managed").is_err());
    let legacy_pid = json!({
        "versions": [{
            "publication_id": "legacy:v1:abcd",
            "version": "v1",
            "kind": "structured_dataset",
            "blake3": h,
            "hlc_sort": "0001700000010000-00000000-ra"
        }]
    });
    assert!(decode_dataset_content_state(&legacy_pid, "structured_dataset", "managed").is_err());

    // 4. Missing hlc_sort / kind / location_hlc_sort / verification_hlc_sort rejected
    let no_hlc = json!({
        "versions": [{
            "publication_id": "pub_1",
            "version": "v1",
            "kind": "structured_dataset",
            "blake3": h
        }]
    });
    assert!(decode_dataset_content_state(&no_hlc, "structured_dataset", "managed").is_err());
    let no_loc_hlc = json!({
        "versions": [{
            "publication_id": "pub_1",
            "version": "v1",
            "kind": "structured_dataset",
            "blake3": h,
            "hlc_sort": "0001700000010000-00000000-ra",
            "object_key": "artifacts/demo/v1.parquet"
        }]
    });
    assert!(decode_dataset_content_state(&no_loc_hlc, "structured_dataset", "managed").is_err());
    let no_ver_hlc = json!({
        "versions": [{
            "publication_id": "pub_1",
            "version": "v1",
            "kind": "structured_dataset",
            "blake3": h,
            "hlc_sort": "0001700000010000-00000000-ra",
            "verification_status": "verified"
        }]
    });
    assert!(decode_dataset_content_state(&no_ver_hlc, "structured_dataset", "managed").is_err());

    // 5. resolved_conflict_ids without watermarks rejected; watermark-only accepted
    let no_wm = json!({
        "resolved_conflict_ids": ["pub_c1"],
        "versions": [{
            "publication_id": "pub_1",
            "version": "v1",
            "kind": "structured_dataset",
            "blake3": h,
            "hlc_sort": "0001700000010000-00000000-ra"
        }]
    });
    assert!(decode_dataset_content_state(&no_wm, "structured_dataset", "managed").is_err());

    let wm_only = json!({
        "resolved_conflict_watermarks": {
            "pub_c1": "0001700000020000-00000000-rb|op_ack"
        },
        "versions": [{
            "publication_id": "pub_1",
            "version": "v1",
            "kind": "structured_dataset",
            "blake3": h,
            "hlc_sort": "0001700000010000-00000000-ra"
        }]
    });
    let st = decode_dataset_content_state(&wm_only, "structured_dataset", "managed").unwrap();
    let AssetContentState::Published(set) = st else {
        panic!("expected published");
    };
    assert!(set.resolved_acks().contains(&PublicationId::new("pub_c1").unwrap()));

    // 6. Malformed JSON in OwnedAssetRow propagates error cleanly (no silent Value::Null)
    let mut bad_row = sample_owned("ast_bad", "0001700000010000-00000000-ra", "op_1", json!({}));
    bad_row.provenance_json = "{not valid json".into();
    assert!(canonicalize_incoming_asset_row(&mut bad_row).is_err());

    // 7. Reject invalid watermark keys, empty watermark HLCs, invalid parent/resolved/kind/empty hlc_sort
    let bad_cases = [
        json!({
            "resolved_conflict_watermarks": { "legacy:x": "0001700000020000-00000000-rb|op_1" },
            "versions": []
        }),
        json!({
            "resolved_conflict_watermarks": { "pub_c1": "|op_1" },
            "versions": []
        }),
        json!({
            "resolved_conflict_ids": ["legacy:c1"],
            "versions": []
        }),
        json!({
            "versions": [{
                "publication_id": "pub_1", "parent_publication_id": "legacy:p",
                "kind": "structured_dataset", "hlc_sort": "0001700000010000-00000000-ra"
            }]
        }),
        json!({
            "versions": [{
                "publication_id": "pub_1", "resolved_publication_ids": ["legacy:r"],
                "kind": "structured_dataset", "hlc_sort": "0001700000010000-00000000-ra"
            }]
        }),
        json!({
            "versions": [{
                "publication_id": "pub_1", "kind": "unknown_kind",
                "hlc_sort": "0001700000010000-00000000-ra"
            }]
        }),
        json!({
            "versions": [{
                "publication_id": "pub_1", "kind": "structured_dataset", "hlc_sort": "   "
            }]
        }),
    ];
    for bad in &bad_cases {
        assert!(decode_dataset_content_state(bad, "structured_dataset", "managed").is_err());
    }

    // 8. Producer finalizer edge & error branches (non-AssetUpsert, external, invalid shapes, ensure_watermarks_map)
    let mut del_op = OpPayload::AssetDelete {
        id: "ast_x".into(),
        timestamp: "2026-02-10T10:00:00Z".into(),
    };
    finalize_authored_asset_payload(&mut del_op, "0001700000010000-00000000-ra", "op_d", "ra").unwrap();
    let mk_fin_op = |storage_mode: &str, prov: Value| OpPayload::AssetUpsert {
        id: "ast_e".into(),
        uri: "data://ws/demo-lab/e".into(),
        title: "e".into(),
        description: String::new(),
        kind: "structured_dataset".into(),
        storage_mode: storage_mode.into(),
        source_url: String::new(),
        mount_name: String::new(),
        remote_prefix: String::new(),
        local_blob_sha256: h.clone(),
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: 16,
        object_count: 1,
        etag: "aaaaaaaaaaaaaaaa".into(),
        schema: json!({}),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: prov,
        verification_status: "verified".into(),
        timestamp: "2026-02-10T10:00:00Z".into(),
    };
    let mut ext_op = mk_fin_op("external", json!({}));
    finalize_authored_asset_payload(&mut ext_op, "0001700000010000-00000000-ra", "op_e", "ra").unwrap();
    for bad_prov in [
        json!(123),
        json!({}),
        json!({ "versions": [42] }),
        json!({ "versions": [{ "publication_id": "pub_1", "remote_key": "k" }] }),
        json!({ "versions": [{ "publication_id": "legacy:x" }] }),
        json!({
            "resolved_conflict_ids": ["pub_a"],
            "resolved_conflict_watermarks": 123,
            "versions": [{ "publication_id": "pub_1", "blake3": h }]
        }),
    ] {
        let mut op = mk_fin_op("managed", bad_prov);
        assert!(
            finalize_authored_asset_payload(&mut op, "0001700000010000-00000000-ra", "op_bad", "ra")
                .is_err()
        );
    }
    // Missing kind & missing resolved_conflict_watermarks map are auto-populated by finalizer
    let mut auto_op = mk_fin_op(
        "managed",
        json!({
            "resolved_conflict_ids": ["pub_ack_auto"],
            "versions": [{ "publication_id": "pub_auto", "version": "v1", "blake3": h }]
        }),
    );
    finalize_authored_asset_payload(&mut auto_op, "0001700000010000-00000000-ra", "op_auto", "ra")
        .unwrap();
    let OpPayload::AssetUpsert { provenance: auto_prov, .. } = auto_op else {
        panic!("expected AssetUpsert");
    };
    assert_eq!(auto_prov["versions"][0]["kind"], json!("structured_dataset"));
    assert_eq!(
        auto_prov["resolved_conflict_watermarks"]["pub_ack_auto"],
        json!("0001700000010000-00000000-ra|op_auto")
    );
}

#[test]
fn unit_producer_finalizer_stamps_only_newly_authored_fields() {
    let h1 = "a".repeat(64);
    let h2 = "b".repeat(64);
    let mut payload = OpPayload::AssetUpsert {
        id: "ast_fin".into(),
        uri: "data://ws/demo-lab/fin".into(),
        title: "fin".into(),
        description: String::new(),
        kind: "structured_dataset".into(),
        storage_mode: "managed".into(),
        source_url: "s3://b/v2.parquet".into(),
        mount_name: "dp".into(),
        remote_prefix: "artifacts/v2.parquet".into(),
        local_blob_sha256: h2.clone(),
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: 128,
        object_count: 1,
        etag: h2[..16].to_string(),
        schema: json!({"cols": ["k"]}),
        descriptor: AssetDescriptor::default(),
        current_version: "v2".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({
            "sql_table": "ws_demo_fin",
            "resolved_conflict_ids": ["pub_old_ack", "pub_new_ack"],
            "resolved_conflict_watermarks": {
                "pub_old_ack": "0001700000005000-00000000-ra|op_old"
            },
            "versions": [
                {
                    "publication_id": "pub_v1",
                    "version": "v1",
                    "kind": "structured_dataset",
                    "blake3": h1,
                    "hlc_sort": "0001700000001000-00000000-ra",
                    "op_id": "op_v1",
                    "replica_id": "ra",
                    "object_key": "artifacts/v1.parquet",
                    "location_hlc_sort": "0001700000002000-00000000-ra"
                },
                {
                    "publication_id": "pub_v2",
                    "version": "v2",
                    "kind": "structured_dataset",
                    "blake3": h2,
                    "object_key": "artifacts/v2.parquet",
                    "verification_status": "verified",
                    "assertions": {"min_rows": 1},
                    "resolved_publication_ids": ["pub_branch"]
                }
            ]
        }),
        verification_status: "verified".into(),
        timestamp: "2026-02-10T10:00:00Z".into(),
    };
    assert_eq!(publication_count_from_asset_op(&payload), 2);
    finalize_authored_asset_payload(
        &mut payload,
        "0001700000090000-00000000-rb",
        "op_v2",
        "rb",
    )
    .unwrap();
    let OpPayload::AssetUpsert { provenance, .. } = payload else {
        panic!("expected AssetUpsert");
    };
    // Historical entry untouched
    assert_eq!(provenance["versions"][0]["hlc_sort"], json!("0001700000001000-00000000-ra"));
    assert_eq!(
        provenance["versions"][0]["location_hlc_sort"],
        json!("0001700000002000-00000000-ra")
    );
    // New entry stamped cleanly
    assert_eq!(provenance["versions"][1]["hlc_sort"], json!("0001700000090000-00000000-rb"));
    assert_eq!(provenance["versions"][1]["op_id"], json!("op_v2"));
    assert_eq!(provenance["versions"][1]["replica_id"], json!("rb"));
    assert_eq!(
        provenance["versions"][1]["location_hlc_sort"],
        json!("0001700000090000-00000000-rb")
    );
    assert_eq!(
        provenance["versions"][1]["verification_hlc_sort"],
        json!("0001700000090000-00000000-rb")
    );
    assert_eq!(provenance["versions"][1]["source_url"], json!("s3://b/v2.parquet"));
    assert_eq!(provenance["versions"][1]["mount_name"], json!("dp"));
    assert_eq!(provenance["versions"][1]["catalog_sql_table"], json!("ws_demo_fin"));
    // Old watermark preserved; new watermarks stamped
    assert_eq!(
        provenance["resolved_conflict_watermarks"]["pub_old_ack"],
        json!("0001700000005000-00000000-ra|op_old")
    );
    assert_eq!(
        provenance["resolved_conflict_watermarks"]["pub_new_ack"],
        json!("0001700000090000-00000000-rb|op_v2")
    );
    assert_eq!(
        provenance["resolved_conflict_watermarks"]["pub_branch"],
        json!("0001700000090000-00000000-rb|op_v2")
    );
}

#[test]
fn unit_dataset_view_typed_resolution_and_errors() {
    // 1. Non-versioned external asset -> NotVersionedDataset
    let mut ext = sample_asset_record("raw_blob", json!({}));
    ext.storage_mode = "external".into();
    let v_ext = DatasetView::try_from_asset(&ext).unwrap();
    assert!(!v_ext.state().is_versioned());
    assert!(v_ext.head().is_none());
    assert!(v_ext.conflict_branches().is_empty());
    assert!(v_ext.all_publications().is_empty());
    assert_eq!(v_ext.publication_count(), 0);
    assert!(v_ext.encoded_publications().is_empty());
    assert!(v_ext.encoded_conflict_branches().is_empty());
    assert!(v_ext.encoded_head_entry().is_none());
    let err_nv = v_ext.resolve(&Selector::Head).err().unwrap();
    assert!(matches!(err_nv, ResolveError::NotVersionedDataset { .. }));
    assert!(err_nv.to_string().contains("not a versioned managed dataset"));

    // 2. Explicitly empty managed dataset -> EmptyDataset
    let empty_rec = sample_asset_record("structured_dataset", json!({"versions": []}));
    let v_empty = DatasetView::from_asset(&empty_rec);
    let err_empty = v_empty.resolve(&Selector::Head).err().unwrap();
    assert!(matches!(err_empty, ResolveError::EmptyDataset { .. }));
    assert!(err_empty.to_string().contains("no surviving publications"));

    // 3. Mixed Parquet Head + JSON conflict branch sharing v2
    let h_pq = "1".repeat(64);
    let h_js = "2".repeat(64);
    let mix = sample_asset_record(
        "structured_dataset",
        json!({
            "head_publication_id": "pub_pq",
            "versions": [
                {
                    "publication_id": "pub_js",
                    "version": "v2",
                    "kind": "structured_json",
                    "mime_type": "application/json",
                    "blake3": h_js,
                    "local_blob_sha256": h_js,
                    "hlc_sort": "0001700000010000-00000000-ra",
                    "op_id": "op_1"
                },
                {
                    "publication_id": "pub_pq",
                    "version": "v2",
                    "kind": "structured_dataset",
                    "mime_type": "application/vnd.apache.parquet",
                    "blake3": h_pq,
                    "local_blob_sha256": h_pq,
                    "object_key": "artifacts/mix/v2.parquet.enc",
                    "source_url": "fs:///artifacts/mix/v2.parquet.enc",
                    "mount_name": "m_dp",
                    "location_hlc_sort": "0001700000020000-00000000-rb",
                    "hlc_sort": "0001700000020000-00000000-rb",
                    "op_id": "op_2",
                    "verification_status": "verified",
                    "verification_hlc_sort": "0001700000020000-00000000-rb",
                    "assertions": {"min_rows": 1},
                    "sql": "SELECT 1",
                    "recipe_uri": "recipe://demo/r1"
                }
            ]
        }),
    );
    let view = DatasetView::try_from_asset(&mix).unwrap();
    let head = view.head().unwrap();
    assert_eq!(head.uri(), mix.uri);
    assert_eq!(head.publication_id().as_str(), "pub_pq");
    assert_eq!(head.version().map(VersionLabel::as_str), Some("v2"));
    assert_eq!(head.facts().parent(), None);
    assert!(head.facts().resolved_acks().is_empty());
    assert_eq!(head.kind(), DatasetKind::StructuredParquet);
    assert_eq!(head.mime_type(), "application/vnd.apache.parquet");
    assert_eq!(head.content_hash().unwrap().as_str(), h_pq);
    assert_eq!(head.effective_blob_sha256(), Some(h_pq.as_str()));
    assert_eq!(head.object_key(), Some("artifacts/mix/v2.parquet.enc"));
    assert_eq!(head.source_url(), Some("fs:///artifacts/mix/v2.parquet.enc"));
    assert_eq!(head.mount_name(), Some("m_dp"));
    assert!(head.encrypted());
    assert!(head.is_head());
    assert_eq!(head.verification_status(), Some("verified"));
    assert!(head.assertions().is_some());
    assert_eq!(head.sql(), Some("SELECT 1"));
    assert_eq!(head.recipe_uri(), Some("recipe://demo/r1"));
    assert_eq!(view.conflict_branches().len(), 1);
    assert_eq!(view.all_publications().len(), 2);
    assert_eq!(view.publication_count(), 2);
    assert_eq!(view.encoded_publications().len(), 2);
    assert_eq!(view.encoded_conflict_branches().len(), 1);
    assert!(view.encoded_head_entry().is_some());

    // Head-preferred version tag resolves to pub_pq, explicit publication_id resolves to pub_js
    assert_eq!(view.resolve_tag(None).unwrap().publication_id().as_str(), "pub_pq");
    assert_eq!(view.resolve_tag(Some("latest")).unwrap().publication_id().as_str(), "pub_pq");
    assert_eq!(view.resolve_tag(Some("v2")).unwrap().publication_id().as_str(), "pub_pq");
    assert_eq!(view.resolve_tag(Some("pub_js")).unwrap().publication_id().as_str(), "pub_js");

    // Format-gated resolution rejects mismatches cleanly
    let pq = view.resolve_parquet(&Selector::Head).unwrap();
    assert_eq!(pq.publication().publication_id().as_str(), "pub_pq");
    let js_sel = Selector::Publication(PublicationId::new("pub_js").unwrap());
    let js = view.resolve_json(&js_sel).unwrap();
    assert_eq!(js.publication().publication_id().as_str(), "pub_js");
    let err_fmt = view.resolve_parquet(&js_sel).err().unwrap();
    assert!(matches!(err_fmt, ResolveError::FormatMismatch { .. }));
    assert!(err_fmt.to_string().contains("expected parquet"));
    let err_js = view.resolve_json(&Selector::Head).err().unwrap();
    assert!(matches!(err_js, ResolveError::FormatMismatch { .. }));

    // Missing selector -> PublicationNotFound
    let err_nf = view
        .resolve(&Selector::Version(VersionLabel::new("v99").unwrap()))
        .err()
        .unwrap();
    assert!(matches!(err_nf, ResolveError::PublicationNotFound { .. }));
    assert!(err_nf.to_string().contains("not found"));
    assert!(view
        .resolve(&Selector::Publication(PublicationId::new("pub_missing").unwrap()))
        .is_err());

    // Head with empty hash + empty mime falls back to row local_blob_sha256 & default mime
    let mut empty_b3_rec = sample_asset_record(
        "structured_dataset",
        json!({
            "versions": [{
                "publication_id": "pub_eb",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "",
                "hlc_sort": "0001700000010000-00000000-ra"
            }]
        }),
    );
    let v_eb = DatasetView::from_asset(&empty_b3_rec);
    assert_eq!(v_eb.head().unwrap().mime_type(), "application/vnd.apache.parquet");
    assert_eq!(
        v_eb.head().unwrap().effective_blob_sha256(),
        Some(empty_b3_rec.local_blob_sha256.as_str())
    );
    empty_b3_rec.local_blob_sha256.clear();
    let v_nob = DatasetView::from_asset(&empty_b3_rec);
    assert_eq!(v_nob.head().unwrap().effective_blob_sha256(), None);
    assert_eq!(extract_head_publication_id_for_asset(&mix).as_deref(), Some("pub_pq"));
    assert_eq!(v_nob.resolve_tag(Some("head")).unwrap().publication_id().as_str(), "pub_eb");
}

#[test]
fn unit_provenance_merge_and_version_bounds() {
    let mut win_row = sample_owned(
        "ast_1",
        "0000170000002000-00000000-rb",
        "op_2",
        json!({
            "head_publication_id": "pub_old_w",
            "versions": [{
                "publication_id": "pub_old_w",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "a".repeat(64),
                "local_blob_sha256": "a".repeat(64),
                "hlc_sort": "0000170000001000-00000000-ra",
                "op_id": "op_w1"
            }]
        }),
    );
    win_row.schema_json = r#"{"cols":["from_win"]}"#.into();
    let mut ver_row = sample_owned(
        "ast_1",
        "0000170000001000-00000000-ra",
        "op_1",
        json!({
            "head_publication_id": "pub_head",
            "versions": [{
                "publication_id": "pub_head",
                "version": "v2",
                "kind": "structured_dataset",
                "blake3": "c".repeat(64),
                "local_blob_sha256": "c".repeat(64),
                "object_key": "artifacts/ws/demo-lab/unit_cov/v2-lose.parquet",
                "source_url": "fs:///from_lose",
                "mount_name": "m_lose",
                "schema": {"cols":["from_lose"]},
                "location_hlc_sort": "0000170000009000-00000000-rz",
                "hlc_sort": "0000170000009000-00000000-rz",
                "op_id": "op_z",
                "resolved_publication_ids": ["pub_old_w"]
            }]
        }),
    );
    ver_row.remote_prefix = "artifacts/ws/demo-lab/unit_cov/v2-lose.parquet".into();
    ver_row.source_url = "fs:///from_lose".into();
    ver_row.mount_name = "m_lose".into();
    ver_row.schema_json = r#"{"cols":["from_lose"]}"#.into();

    let merged = merge_asset_rows_canonical(&win_row, &ver_row).unwrap();
    assert_eq!(merged.source_url, "fs:///from_lose");
    assert_eq!(merged.mount_name, "m_lose");
    assert_eq!(merged.schema_json, r#"{"cols":["from_lose"]}"#);
    assert!(extract_asset_conflict_branches(
        &serde_json::from_str::<Value>(&merged.provenance_json).unwrap()
    )
    .is_empty());

    let all_res_a = sample_owned(
        "ast_2",
        "0000170000001000-00000000-ra",
        "op_a",
        json!({
            "resolved_conflict_ids": ["pub_a", "pub_b"],
            "resolved_conflict_watermarks": {
                "pub_a": "0000170000001000-00000000-ra|op_a",
                "pub_b": "0000170000001000-00000000-ra|op_a"
            },
            "versions": [{
                "publication_id": "pub_a",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "a".repeat(64),
                "hlc_sort": "0000170000001000-00000000-ra",
                "op_id": "op_a"
            }]
        }),
    );
    let all_res_b = sample_owned(
        "ast_2",
        "0000170000002000-00000000-rb",
        "op_b",
        json!({
            "resolved_conflict_ids": ["pub_a", "pub_b"],
            "resolved_conflict_watermarks": {
                "pub_a": "0000170000002000-00000000-rb|op_b",
                "pub_b": "0000170000002000-00000000-rb|op_b"
            },
            "versions": [{
                "publication_id": "pub_b",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "b".repeat(64),
                "hlc_sort": "0000170000002000-00000000-rb",
                "op_id": "op_b"
            }]
        }),
    );
    let merged_all_res = merge_asset_rows_canonical(&all_res_a, &all_res_b).unwrap();
    let p_all_res: Value = serde_json::from_str(&merged_all_res.provenance_json).unwrap();
    assert_eq!(p_all_res["head_publication_id"], json!("pub_b"));

    // Checked u32 version counter overflow + non-changed fallback
    let mut ast = sample_asset_record("structured_dataset", json!({"versions": []}));
    ast.current_version = String::new();
    assert_eq!(next_version_label_from_asset(None, true).unwrap(), "v1");
    assert_eq!(next_version_label_from_asset(Some(&ast), false).unwrap(), "v1");
    ast.current_version = format!("v{}", u32::MAX);
    assert!(next_version_label_from_asset(Some(&ast), true).is_err());
    assert_eq!(extract_head_publication_id_for_asset(&ast), None);
    ast.storage_mode = "external".into();
    assert_eq!(extract_head_publication_id_for_asset(&ast), None);
}

#[test]
fn unit_asset_row_tombstone_filter_and_join_edges() {
    let mk_tomb = |hlc: &str, op: &str, ts: &str| EntityTombstone {
        entity_kind: "asset".into(),
        entity_id: "ast_tf".into(),
        natural_key: "data://ws/demo-lab/unit_cov".into(),
        hlc_sort: hlc.into(),
        source_op_id: op.into(),
        terminal_status: "deleted".into(),
        pruned_through_hlc: hlc.into(),
        payload_json: String::new(),
        updated_at: ts.into(),
    };

    // Empty tombstone HLC and non-versioned asset both return Ok(false)
    let mut row = sample_owned("ast_tf", "0000170000005000-00000000-ra", "op_5", json!({"versions": []}));
    assert!(!filter_asset_row_by_tombstone(&mut row, &mk_tomb("", "op_0", "")).unwrap());
    row.storage_mode = "external".into();
    row.kind = "raw_blob".into();
    row.provenance_json = "{}".into();
    assert!(!filter_asset_row_by_tombstone(
        &mut row,
        &mk_tomb("0000170000002000-00000000-ra", "op_2", "2026-02-10T11:00:00Z")
    )
    .unwrap());

    // Surviving multi-branch row retains post-delete conflicts + surviving resolved IDs
    let mut multi = sample_owned(
        "ast_tf",
        "0000170000005000-00000000-rc",
        "op_5",
        json!({
            "head_publication_id": "pub_c",
            "resolved_conflict_ids": ["pub_old", "pub_post_ack"],
            "resolved_conflict_watermarks": {
                "pub_old": "0000170000001000-00000000-ra|op_1",
                "pub_post_ack": "0000170000005000-00000000-rc|op_5"
            },
            "versions": [
                {
                    "publication_id": "pub_old",
                    "version": "v1",
                    "kind": "structured_dataset",
                    "blake3": "1".repeat(64),
                    "local_blob_sha256": "1".repeat(64),
                    "hlc_sort": "0000170000001000-00000000-ra",
                    "op_id": "op_1"
                },
                {
                    "publication_id": "pub_b",
                    "version": "v1",
                    "kind": "structured_dataset",
                    "blake3": "2".repeat(64),
                    "local_blob_sha256": "2".repeat(64),
                    "hlc_sort": "0000170000003000-00000000-rb",
                    "op_id": "op_3"
                },
                {
                    "publication_id": "pub_c",
                    "version": "v1",
                    "kind": "structured_dataset",
                    "blake3": "3".repeat(64),
                    "local_blob_sha256": "3".repeat(64),
                    "hlc_sort": "0000170000005000-00000000-rc",
                    "op_id": "op_5"
                }
            ]
        }),
    );
    let tomb = mk_tomb("0000170000002000-00000000-ra", "op_2", "2026-02-10T11:00:00Z");
    assert!(filter_asset_row_by_tombstone(&mut multi, &tomb).unwrap());
    let mp: Value = serde_json::from_str(&multi.provenance_json).unwrap();
    assert_eq!(mp["versions"].as_array().unwrap().len(), 2);
    assert_eq!(mp["conflict_branches"].as_array().unwrap().len(), 1);
    assert_eq!(mp["resolved_conflict_ids"], json!(["pub_post_ack"]));

    // Pruning ALL publications clears head_publication_id and conflict_branches cleanly
    let tomb_all = mk_tomb("0000170000009000-00000000-rz", "op_9", "2026-02-10T12:00:00Z");
    assert!(filter_asset_row_by_tombstone(&mut multi, &tomb_all).unwrap());
    let mp_all: Value = serde_json::from_str(&multi.provenance_json).unwrap();
    assert!(mp_all["versions"].as_array().unwrap().is_empty());
    assert!(mp_all.get("head_publication_id").is_none());
    assert!(mp_all.get("conflict_branches").is_none());

    // Mixed JSON/Parquet merge inherits catalog_sql_table from winning Parquet head
    let mut js_win = sample_owned(
        "ast_mix",
        "0000170000003000-00000000-rb",
        "op_js",
        json!({
            "sql_table": Value::Null,
            "head_publication_id": "pub_js",
            "versions": [{
                "publication_id": "pub_js",
                "version": "v1",
                "kind": "structured_json",
                "mime_type": "application/json",
                "blake3": "a".repeat(64),
                "local_blob_sha256": "a".repeat(64),
                "hlc_sort": "0000170000001000-00000000-ra",
                "op_id": "op_js"
            }]
        }),
    );
    js_win.kind = "structured_json".into();
    let pq_lose = sample_owned(
        "ast_mix",
        "0000170000002000-00000000-ra",
        "op_pq",
        json!({
            "sql_table": "ws_demo_mix",
            "head_publication_id": "pub_pq",
            "versions": [{
                "publication_id": "pub_pq",
                "version": "v1",
                "kind": "structured_dataset",
                "mime_type": "application/vnd.apache.parquet",
                "blake3": "b".repeat(64),
                "local_blob_sha256": "b".repeat(64),
                "catalog_sql_table": "ws_demo_mix",
                "hlc_sort": "0000170000004000-00000000-rc",
                "op_id": "op_pq"
            }]
        }),
    );
    let mix_m = merge_asset_rows_canonical(&js_win, &pq_lose).unwrap();
    assert_eq!(mix_m.kind, "structured_dataset");
    let mix_p: Value = serde_json::from_str(&mix_m.provenance_json).unwrap();
    assert_eq!(mix_p["sql_table"], json!("ws_demo_mix"));

    // enforce_asset_tombstone_in_tx on SQLite transaction
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    crate::schema::configure_and_init(&conn).unwrap();
    let tx = conn.transaction().unwrap();
    tx.execute(
        "INSERT INTO assets(
            id, scope_id, raw_scope_id, uri, title, description, kind, storage_mode, source_url,
            mount_name, remote_prefix, local_blob_sha256, mime_type, byte_size, object_count,
            etag, schema_json, descriptor_json, current_version, tags_json, derived_from_json,
            provenance_json, verification_status, revision, version_rank, hlc_sort, winner_op_id,
            created_at, updated_at, deleted
         ) VALUES (
            'ast_tf', 'personal', 'personal', 'data://ws/demo-lab/unit_cov', 'u', '', 'structured_dataset',
            'managed', '', 'managed_local', '', '', 'application/vnd.apache.parquet', 10, 1, 'e', '{}', '{}',
            'v1', '[]', '[]', ?1, 'verified', 'r', 1, '0000170000005000-00000000-rc', 'op_5',
            '2026-02-10T10:00:00Z', '2026-02-10T10:00:00Z', 0
         )",
        [&multi.provenance_json],
    )
    .unwrap();
    enforce_asset_tombstone_in_tx(&tx, &tomb).unwrap();
    enforce_asset_tombstone_in_tx(&tx, &tomb_all).unwrap();
    tx.commit().unwrap();

    // Crystallized canonical head projection + empty-b3 + parquet empty prune
    let mut cryst = sample_owned(
        "ast_lc",
        "0001700000010000-00000000-ra",
        "op_lc1",
        json!({
            "versions": [{
                "publication_id": "pub_lc_1",
                "version": "v1",
                "kind": "parquet_dataset",
                "blake3": "",
                "local_blob_sha256": "",
                "hlc_sort": "0001700000010000-00000000-ra",
                "op_id": "op_lc1",
                "verification_status": "verified",
                "verification_hlc_sort": "0001700000010000-00000000-ra",
                "assertions": {"min_rows": 2},
                "sql": "SELECT 1",
                "recipe_uri": "recipe://demo/r"
            }]
        }),
    );
    cryst.uri = "dataset://crystallized/unit_cov".into();
    cryst.kind = "parquet_dataset".into();
    cryst.local_blob_sha256 = String::new();
    cryst.remote_prefix = String::new();
    cryst.source_url = String::new();
    cryst.mount_name = "managed_local".into();
    canonicalize_incoming_asset_row(&mut cryst).unwrap();
    let lcp: Value = serde_json::from_str(&cryst.provenance_json).unwrap();
    assert_eq!(lcp["versions"][0]["verification_status"], json!("verified"));
    assert_eq!(lcp["versions"][0]["sql"], json!("SELECT 1"));
    assert_eq!(lcp["versions"][0]["recipe_uri"], json!("recipe://demo/r"));
    assert!(lcp.get("latest_blake3").is_none());

    let tomb_pq = mk_tomb("0001700000090000-00000000-rz", "op_tz", "2026-02-10T12:00:00Z");
    assert!(filter_asset_row_by_tombstone(&mut cryst, &tomb_pq).unwrap());
    assert_eq!(cryst.verification_status, "unverified");

    // conflict_branch_ack_token + resolve_requested_conflict_ack_tokens + empty versions:[] canonicalization
    assert_eq!(conflict_branch_ack_token(&json!("not_obj")), None);
    assert_eq!(conflict_branch_ack_token(&json!({"publication_id": "  "})), None);
    assert_eq!(
        conflict_branch_ack_token(&json!({"publication_id": "pub_1"})).as_deref(),
        Some("pub_1")
    );
    assert!(resolve_requested_conflict_ack_tokens("data://u", &json!({}), &["all".into()]).is_err());
    let cb_prov = json!({
        "conflict_branches": [
            {"publication_id": "pub_1", "blake3": "f".repeat(64)},
            {"publication_id": "pub_2", "blake3": "1".repeat(64)}
        ]
    });
    assert!(resolve_requested_conflict_ack_tokens("data://u", &cb_prov, &["bogus".into()]).is_err());
    assert!(resolve_requested_conflict_ack_tokens(
        "data://u",
        &cb_prov,
        &["  ".into(), "pub_1".into()]
    )
    .is_err());
    let ok_acks = resolve_requested_conflict_ack_tokens(
        "data://u",
        &cb_prov,
        &["pub_1".into(), "pub_2".into()],
    )
    .unwrap();
    assert_eq!(ok_acks, vec!["pub_1".to_string(), "pub_2".to_string()]);

    // Empty versions:[] canonicalization normalizes structured_json -> structured_dataset
    let mut empty_js = sample_owned(
        "ast_ej",
        "0001700000040000-00000000-ra",
        "op_ej",
        json!({"versions": [], "sql_table": null}),
    );
    empty_js.kind = "structured_json".into();
    empty_js.mime_type = "application/json".into();
    let norm_empty = merge_asset_rows_canonical(&empty_js, &empty_js).unwrap();
    assert_eq!(norm_empty.kind, "structured_dataset");
    assert_eq!(norm_empty.mime_type, "");
    assert_eq!(norm_empty.schema_json, "{}");
    assert_eq!(norm_empty.byte_size, 0);
    let nep: Value = serde_json::from_str(&norm_empty.provenance_json).unwrap();
    assert!(nep.get("sql_table").is_none());

    // Direct AssetContentState::Empty + Other join & prune_through edge cases
    let s_other = decode_dataset_content_state(&json!({}), "raw_blob", "external").unwrap();
    assert_eq!(s_other, AssetContentState::Other);
    assert_eq!(s_other.prune_through("999", "op"), (AssetContentState::Other, false));
    let meta = RowMetaSlice {
        uri: "data://ws/demo-lab/other",
        verification_status: "verified",
        provenance_json: "{}",
    };
    assert!(project_content_state(&s_other, &meta).unwrap().is_none());

    // Direct AssetContentState::Empty join & prune_through + PublicationFacts::join extra/verification edges
    let mut r1 = std::collections::BTreeSet::new();
    r1.insert(PublicationId::new("pub_r1").unwrap());
    let mut r2 = std::collections::BTreeSet::new();
    r2.insert(PublicationId::new("pub_r2").unwrap());
    let e1 = AssetContentState::Empty {
        resolved_acks: r1,
        ack_watermarks: std::collections::BTreeMap::new(),
    };
    let e2 = AssetContentState::Empty {
        resolved_acks: r2,
        ack_watermarks: std::collections::BTreeMap::new(),
    };
    let e_joined = e1.join(&e2);
    assert_eq!(e_joined.prune_through("999", "op"), (e_joined.clone(), false));
    assert_eq!(AssetContentState::Other.join(&e1), e1);
    assert_eq!(e1.join(&AssetContentState::Other), e1);
    let pub_state = decode_dataset_content_state(
        &json!({
            "versions": [{
                "publication_id": "pub_p",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "a".repeat(64),
                "hlc_sort": "0001700000010000-00000000-ra"
            }]
        }),
        "structured_dataset",
        "managed",
    )
    .unwrap();
    let ep_joined = e1.join(&pub_state);
    assert!(matches!(ep_joined, AssetContentState::Published(_)));

    let ext_a = sample_owned(
        "ast_extj",
        "0001700000010000-00000000-ra",
        "op_ea",
        json!({
            "versions": [{
                "publication_id": "pub_extj",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "a".repeat(64),
                "hlc_sort": "0001700000010000-00000000-ra",
                "op_id": "op_ea",
                "extra_empty": "",
                "extra_keep": "from_a"
            }]
        }),
    );
    let ext_b = sample_owned(
        "ast_extj",
        "0001700000020000-00000000-rb",
        "op_eb",
        json!({
            "versions": [{
                "publication_id": "pub_extj",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "a".repeat(64),
                "hlc_sort": "0001700000020000-00000000-rb",
                "op_id": "op_eb",
                "extra_empty": "filled_from_b",
                "extra_only_b": 42,
                "assertions": {"min_rows": 1},
                "verification_hlc_sort": "0001700000020000-00000000-rb"
            }]
        }),
    );
    let ext_m = merge_asset_rows_canonical(&ext_a, &ext_b).unwrap();
    let ext_m_rev = merge_asset_rows_canonical(&ext_b, &ext_a).unwrap();
    assert_eq!(ext_m.provenance_json, ext_m_rev.provenance_json);
    assert_eq!(ext_m.revision, ext_m_rev.revision);
    let ext_mp: Value = serde_json::from_str(&ext_m.provenance_json).unwrap();
    // Differing causal epochs (T2 > T1) are epoch-isolated: higher epoch T2 wins atomically
    // with zero cross-epoch leakage so prune_through stays an exact homomorphism.
    assert_eq!(ext_mp["versions"][0]["hlc_sort"], json!("0001700000020000-00000000-rb"));
    assert_eq!(ext_mp["versions"][0]["extra_empty"], json!("filled_from_b"));
    assert_eq!(ext_mp["versions"][0]["extra_only_b"], json!(42));
    assert!(ext_mp["versions"][0].get("extra_keep").is_none());
    assert_eq!(ext_mp["versions"][0]["assertions"], json!({"min_rows": 1}));

    // Same creation epoch merges opaque extension fields and verification evidence commutatively.
    let same_b = sample_owned(
        "ast_extj",
        "0001700000020000-00000000-rb",
        "op_eb",
        json!({
            "versions": [{
                "publication_id": "pub_extj",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": "a".repeat(64),
                "hlc_sort": "0001700000010000-00000000-ra",
                "op_id": "op_ea",
                "extra_only_b": 42,
                "assertions": {"min_rows": 1},
                "verification_hlc_sort": "0001700000020000-00000000-rb"
            }]
        }),
    );
    let same_m = merge_asset_rows_canonical(&ext_a, &same_b).unwrap();
    let same_m_rev = merge_asset_rows_canonical(&same_b, &ext_a).unwrap();
    assert_eq!(same_m.provenance_json, same_m_rev.provenance_json);
    let same_mp: Value = serde_json::from_str(&same_m.provenance_json).unwrap();
    assert_eq!(same_mp["versions"][0]["extra_empty"], json!(""));
    assert_eq!(same_mp["versions"][0]["extra_only_b"], json!(42));
    assert_eq!(same_mp["versions"][0]["extra_keep"], json!("from_a"));
    assert_eq!(same_mp["versions"][0]["assertions"], json!({"min_rows": 1}));
}

#[test]
fn ack_watermarks_codec_merge_preserve_and_projection_contract() {
    use super::command::{build_dataset_upsert_op, DatasetCommand, ObservedConflictAck};
    use super::types::merge_ack_watermarks;

    let r_old = PublicationId::new("pub_old_ack").unwrap();
    let r_new = PublicationId::new("pub_new_ack").unwrap();
    let mut dst = std::collections::BTreeMap::new();
    dst.insert(r_old.clone(), ("0001700000010000-00000000-ra".into(), "op_1".into()));
    let mut src = std::collections::BTreeMap::new();
    src.insert(r_old.clone(), ("0001700000020000-00000000-rb".into(), "op_2".into()));
    src.insert(r_new.clone(), ("".into(), "op_empty".into()));
    merge_ack_watermarks(&mut dst, &src);
    assert_eq!(dst.get(&r_old).map(|(h, _)| h.as_str()), Some("0001700000020000-00000000-rb"));
    assert!(!dst.contains_key(&r_new));

    let h = "b".repeat(64);
    let raw_prov = json!({
        "head_publication_id": "pub_w1",
        "resolved_conflict_ids": ["pub_old_ack"],
        "resolved_conflict_watermarks": {
            "pub_old_ack": "0001700000010000-00000000-ra|op_old"
        },
        "versions": [{
            "publication_id": "pub_w1", "version": "v1", "kind": "structured_dataset",
            "blake3": h, "local_blob_sha256": h, "byte_size": 16,
            "hlc_sort": "0001700000050000-00000000-rc", "op_id": "op_5"
        }]
    });
    let state = decode_dataset_content_state(&raw_prov, "structured_dataset", "managed").unwrap();
    let AssetContentState::Published(set) = &state else {
        panic!("expected published");
    };
    assert_eq!(
        set.ack_watermarks().get(&r_old).map(|(h, o)| (h.as_str(), o.as_str())),
        Some(("0001700000010000-00000000-ra", "op_old"))
    );

    let mut existing = sample_asset_record(
        "structured_dataset",
        json!({
            "versions": [],
            "resolved_conflict_ids": ["pub_old_ack", "pub_reack"],
            "resolved_conflict_watermarks": {
                "pub_old_ack": "0001700000010000-00000000-ra|op_old",
                "pub_reack": "0001700000010000-00000000-ra|op_old"
            }
        }),
    );
    let op_ack = build_dataset_upsert_op(
        Some(&existing),
        DatasetCommand::Acknowledge(ObservedConflictAck {
            ack_tokens: vec![PublicationId::new("pub_reack").unwrap()],
            note: None,
        }),
        "2026-01-02T00:00:00Z",
    )
    .unwrap();
    let OpPayload::AssetUpsert { provenance: ack_p, .. } = op_ack else {
        panic!("expected AssetUpsert");
    };
    assert_eq!(
        ack_p["resolved_conflict_watermarks"]["pub_old_ack"],
        json!("0001700000010000-00000000-ra|op_old")
    );
    assert!(ack_p["resolved_conflict_watermarks"].get("pub_reack").is_none());

    let mut wm_empty = std::collections::BTreeMap::new();
    wm_empty.insert(r_old.clone(), ("0001700000010000-00000000-ra".into(), "op_1".into()));
    wm_empty.insert(r_new.clone(), ("0001700000030000-00000000-rc".into(), "op_3".into()));
    let empty_wm_state = AssetContentState::Empty {
        resolved_acks: [r_old.clone(), r_new.clone()].into_iter().collect(),
        ack_watermarks: wm_empty,
    };
    let (pruned_empty, changed_empty) =
        empty_wm_state.prune_through("0001700000020000-00000000-rb", "op_2");
    assert!(changed_empty);
    let AssetContentState::Empty { resolved_acks: rem_empty, .. } = pruned_empty else {
        panic!("expected empty state");
    };
    assert!(!rem_empty.contains(&r_old));
    assert!(rem_empty.contains(&r_new));

    existing.provenance = json!({"versions": [], "resolved_conflict_ids": ["pub_only"]});
    let empty_only = AssetContentState::Empty {
        resolved_acks: std::iter::once(PublicationId::new("pub_only").unwrap()).collect(),
        ack_watermarks: std::collections::BTreeMap::new(),
    };
    let meta = RowMetaSlice {
        uri: "data://ws/demo-lab/empty_only",
        verification_status: "verified",
        provenance_json: r#"{"resolved_conflict_watermarks":{"stale":"1|o"}}"#,
    };
    let proj = project_content_state(&empty_only, &meta).unwrap().unwrap();
    let proj_v: Value = serde_json::from_str(&proj.provenance_json).unwrap();
    // Stale watermarks are removed while infinity-ack `pub_only` is explicitly encoded as `"*"`
    // so `decode(project(state)) == state` holds without re-hydrating finite row HLCs.
    assert_eq!(
        proj_v.get("resolved_conflict_watermarks"),
        Some(&json!({"pub_only": "*"}))
    );
    let empty_no_acks = AssetContentState::Empty {
        resolved_acks: std::collections::BTreeSet::new(),
        ack_watermarks: std::collections::BTreeMap::new(),
    };
    let proj_none = project_content_state(&empty_no_acks, &meta).unwrap().unwrap();
    let proj_none_v: Value = serde_json::from_str(&proj_none.provenance_json).unwrap();
    assert!(proj_none_v.get("resolved_conflict_watermarks").is_none());
}

#[test]
fn next_version_label_and_head_extraction_edge_cases() {
    assert_eq!(next_version_label_from_asset(None, true).unwrap(), "v1");
    let mut ast = sample_asset_record(
        "structured_dataset",
        json!({
            "versions": [
                {
                    "publication_id": "pub_v2",
                    "version": "v2",
                    "kind": "structured_dataset",
                    "blake3": "a".repeat(64),
                    "hlc_sort": "0001700000010000-00000000-ra"
                },
                {
                    "publication_id": "pub_v5",
                    "version": "v5",
                    "kind": "structured_dataset",
                    "blake3": "b".repeat(64),
                    "hlc_sort": "0001700000020000-00000000-ra"
                }
            ]
        }),
    );
    ast.current_version = String::new();
    assert_eq!(next_version_label_from_asset(Some(&ast), false).unwrap(), "v1");
    ast.current_version = "v3".into();
    assert_eq!(next_version_label_from_asset(Some(&ast), false).unwrap(), "v3");
    assert_eq!(next_version_label_from_asset(Some(&ast), true).unwrap(), "v6");
    ast.current_version = format!("v{}", u32::MAX);
    assert!(next_version_label_from_asset(Some(&ast), true).is_err());

    assert_eq!(
        extract_head_publication_id(&ast.provenance).as_deref(),
        Some("pub_v5")
    );
    let legacy_only = json!({
        "versions": [{ "version": "v2", "local_blob_sha256": "c".repeat(64) }]
    });
    assert_eq!(extract_head_publication_id(&legacy_only), None);
    assert_eq!(extract_head_publication_id(&json!({})), None);
}

#[test]
fn p1_02_deletion_epoch_prune_is_exact_homomorphism_across_independent_promotions() {
    let h_c = "1".repeat(64);
    let h_p = "2".repeat(64);
    let h_q = "3".repeat(64);
    let t_hlc = "0001700000020000-00000000-rt";
    let t_op = "op_del";

    let prov_p = json!({
        "head_publication_id": "pub_p",
        "versions": [
            {
                "publication_id": "pub_c",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": h_c,
                "hlc_sort": "0001700000010000-00000000-rc",
                "op_id": "op_c"
            },
            {
                "publication_id": "pub_p",
                "version": "v2",
                "kind": "structured_dataset",
                "blake3": h_p,
                "resolved_publication_ids": ["pub_c"],
                "hlc_sort": "0001700000030000-00000000-rp",
                "op_id": "op_p"
            }
        ]
    });
    let prov_q = json!({
        "head_publication_id": "pub_q",
        "versions": [
            {
                "publication_id": "pub_c",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": h_c,
                "hlc_sort": "0001700000010000-00000000-rc",
                "op_id": "op_c"
            },
            {
                "publication_id": "pub_q",
                "version": "v2",
                "kind": "structured_dataset",
                "blake3": h_q,
                "resolved_publication_ids": ["pub_c"],
                "hlc_sort": "0001700000040000-00000000-rq",
                "op_id": "op_q"
            }
        ]
    });

    let sp = decode_dataset_content_state(&prov_p, "structured_dataset", "managed").unwrap();
    let sq = decode_dataset_content_state(&prov_q, "structured_dataset", "managed").unwrap();

    let (join_then_prune, _) = sp.join(&sq).prune_through(t_hlc, t_op);
    let (p_pruned, _) = sp.prune_through(t_hlc, t_op);
    let (q_pruned, _) = sq.prune_through(t_hlc, t_op);
    let prune_then_join = p_pruned.join(&q_pruned);

    assert_eq!(join_then_prune, prune_then_join);
    let AssetContentState::Published(set) = &join_then_prune else {
        panic!("expected published state");
    };
    assert_eq!(
        set.ack_watermarks().get(&PublicationId::new("pub_c").unwrap()),
        Some(&("0001700000040000-00000000-rq".to_string(), "op_q".to_string()))
    );
}

#[test]
fn s3_01_prune_through_preserves_surviving_standalone_ack_homomorphism() {
    let h_c = "4".repeat(64);
    let h_r = "5".repeat(64);
    let t_hlc = "0001700000020000-00000000-rt";
    let t_op = "op_del";

    // State A: published `pub_c` at T1 <= T2 (will be pruned by T2)
    let prov_a = json!({
        "head_publication_id": "pub_c",
        "versions": [
            {
                "publication_id": "pub_c",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": h_c,
                "hlc_sort": "0001700000010000-00000000-ra",
                "op_id": "op_c"
            }
        ]
    });
    // State B: standalone conflict acknowledgement for `pub_c` at T3 > T2 (survives T2!)
    let prov_b = json!({
        "versions": [],
        "resolved_conflict_ids": ["pub_c"],
        "resolved_conflict_watermarks": {
            "pub_c": "0001700000030000-00000000-rb|op_ack"
        }
    });
    // State C: unrelated post-delete publication `pub_r` at T4 > T2
    let prov_c = json!({
        "head_publication_id": "pub_r",
        "versions": [
            {
                "publication_id": "pub_r",
                "version": "v2",
                "kind": "structured_dataset",
                "blake3": h_r,
                "hlc_sort": "0001700000040000-00000000-rc",
                "op_id": "op_r"
            }
        ]
    });

    let sa = decode_dataset_content_state(&prov_a, "structured_dataset", "managed").unwrap();
    let sb = decode_dataset_content_state(&prov_b, "structured_dataset", "managed").unwrap();
    let sc = decode_dataset_content_state(&prov_c, "structured_dataset", "managed").unwrap();

    // 1. Two-state homomorphism: prune(A join B, T2) == prune(A, T2) join prune(B, T2)
    let (ab_pruned, _) = sa.join(&sb).prune_through(t_hlc, t_op);
    let (a_pruned, _) = sa.prune_through(t_hlc, t_op);
    let (b_pruned, _) = sb.prune_through(t_hlc, t_op);
    let pruned_ab = a_pruned.join(&b_pruned);
    assert_eq!(ab_pruned, pruned_ab);
    let AssetContentState::Empty {
        resolved_acks,
        ack_watermarks,
    } = &ab_pruned
    else {
        panic!("expected Empty state retaining post-delete standalone ack");
    };
    let pub_c = PublicationId::new("pub_c").unwrap();
    assert!(resolved_acks.contains(&pub_c));
    assert_eq!(
        ack_watermarks.get(&pub_c),
        Some(&("0001700000030000-00000000-rb".to_string(), "op_ack".to_string()))
    );

    // 2. All 3! = 6 permutations across A, B, C converge identically whether pruned before or after join
    let states = [&sa, &sb, &sc];
    let perms = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let (expected, _) = sa.join(&sb).join(&sc).prune_through(t_hlc, t_op);
    for p in perms {
        let joined = states[p[0]].join(states[p[1]]).join(states[p[2]]);
        let (j_then_p, _) = joined.prune_through(t_hlc, t_op);
        let p_then_j = states[p[0]]
            .prune_through(t_hlc, t_op)
            .0
            .join(&states[p[1]].prune_through(t_hlc, t_op).0)
            .join(&states[p[2]].prune_through(t_hlc, t_op).0);
        assert_eq!(j_then_p, expected);
        assert_eq!(p_then_j, expected);
    }

    // 3. Unwatermarked legacy standalone ack survives pruning identically whether all entries
    //    are pruned (Empty) or later post-delete entries survive (Published).
    let legacy_id = PublicationId::new("pub_legacy").unwrap();
    let legacy_ack = AssetContentState::Empty {
        resolved_acks: std::collections::BTreeSet::from([legacy_id.clone()]),
        ack_watermarks: std::collections::BTreeMap::new(),
    };
    let (ab_legacy_jtp, _) = sa.join(&legacy_ack).prune_through(t_hlc, t_op);
    let ab_legacy_ptj = sa
        .prune_through(t_hlc, t_op)
        .0
        .join(&legacy_ack.prune_through(t_hlc, t_op).0);
    assert_eq!(ab_legacy_jtp, ab_legacy_ptj);
    match &ab_legacy_jtp {
        AssetContentState::Empty { resolved_acks, .. } => assert!(resolved_acks.contains(&legacy_id)),
        other => panic!("expected Empty preserving unwatermarked legacy ack, got {other:?}"),
    }

    let (abc_legacy_jtp, _) = sa.join(&legacy_ack).join(&sc).prune_through(t_hlc, t_op);
    let abc_legacy_ptj = sa
        .prune_through(t_hlc, t_op)
        .0
        .join(&legacy_ack.prune_through(t_hlc, t_op).0)
        .join(&sc.prune_through(t_hlc, t_op).0);
    assert_eq!(abc_legacy_jtp, abc_legacy_ptj);
    match &abc_legacy_jtp {
        AssetContentState::Published(set) => assert!(set.resolved_acks.contains(&legacy_id)),
        other => panic!("expected Published preserving unwatermarked legacy ack, got {other:?}"),
    }
}
