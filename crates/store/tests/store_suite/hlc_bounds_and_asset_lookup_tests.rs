//! Regression suite: D4 HLC inbound validation, D3 explicit Asset ID/URI lookup,
//! and R14-P1-08 exact snapshot serialization byte budget.

use kernel_core::hlc::{Hlc, MAX_HLC_LOGICAL, MAX_HLC_PHYSICAL_MS};
use kernel_core::limits::MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES;
use kernel_core::models::AssetDescriptor;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::{OpLogManager, SnapshotManager, Store};
use serde_json::json;
use tempfile::tempdir;

#[test]
fn d4_rejects_out_of_domain_inbound_hlc_in_segments_wal_and_snapshots() {
    let dir = tempdir().unwrap();
    let _store = Store::open(dir.path()).unwrap();
    let bad_hlcs = [
        Hlc::new(-1, 0, "rep_neg"),
        Hlc::new(MAX_HLC_PHYSICAL_MS + 1, 0, "rep_hi"),
        Hlc::new(1_768_435_200_000, MAX_HLC_LOGICAL + 1, "rep_log"),
        Hlc::new(1_768_435_200_000, 0, ""),
        Hlc::new(1_768_435_200_000, 0, "rep\nctrl"),
    ];
    for (idx, hlc) in bad_hlcs.into_iter().enumerate() {
        let env = OpEnvelope {
            op_id: format!("op_bad_hlc_{}", idx),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc,
            replica_id: "rep_bad".into(),
            scope_id: "personal".into(),
            actor: ActorRef::default(),
            payload: OpPayload::TimelineAppend {
                id: format!("tml_bad_{}", idx),
                timestamp: "2026-01-15T00:00:00Z".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "bad".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            },
        };
        let mut mgr = OpLogManager::open(&dir.path().join("store"), format!("rep_bad_{}", idx))
            .unwrap();
        let segs = mgr.seal_envelopes_multi(&[env]).unwrap();
        let err = OpLogManager::read_segments(&segs).unwrap_err();
        assert!(
            err.to_string().contains("invalid HLC"),
            "expected invalid HLC error for case {idx}, got {err}"
        );
    }

    // Corrupt WAL line with invalid HLC fails closed on read_wal_only
    let wal_dir = tempdir().unwrap();
    let mut wal_mgr = OpLogManager::open(wal_dir.path(), "rep_wal".into()).unwrap();
    wal_mgr
        .append(&OpEnvelope {
            op_id: "op_bad_wal".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: Hlc::new(-5, 0, "rep_wal"),
            replica_id: "rep_wal".into(),
            scope_id: "personal".into(),
            actor: ActorRef::default(),
            payload: OpPayload::TimelineAppend {
                id: "tml_bad_wal".into(),
                timestamp: "2026-01-15T00:00:00Z".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "bad wal".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            },
        })
        .unwrap();
    assert!(OpLogManager::read_wal_only(wal_dir.path()).is_err());

    // Snapshot manifest with out-of-domain max_hlc fails closed on restore
    let snap_dir = tempdir().unwrap();
    let snap_store = Store::open(snap_dir.path()).unwrap();
    let (mut manifest, _) = snap_store.compact_local(30, true).unwrap();
    manifest.max_hlc = Some(Hlc::new(MAX_HLC_PHYSICAL_MS + 1, 0, "rep_bad_snap"));
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    kernel_store::schema::configure_and_init(&conn).unwrap();
    let tx = conn.transaction().unwrap();
    let snap_err =
        SnapshotManager::restore_snapshot_in_tx(&tx, snap_store.store_dir(), None, &manifest)
            .unwrap_err();
    assert!(snap_err.to_string().contains("invalid snapshot manifest max_hlc"));
}

#[test]
fn d3_get_asset_by_id_and_by_uri_are_strictly_distinct() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_exact_01".into(),
                uri: "data://shared/demo-lab/service_metrics".into(),
                title: "Service Metrics".into(),
                description: "Latency metrics".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: String::new(),
                local_blob_sha256: "abc123".into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 64,
                object_count: 1,
                etag: "abc123".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({"versions": []}),
                verification_status: "verified".into(),
                timestamp: "2026-01-15T00:00:00Z".into(),
            }],
        )
        .unwrap();

    assert!(store.get_asset_by_id("ast_exact_01").unwrap().is_some());
    assert!(store
        .get_asset_by_id("data://shared/demo-lab/service_metrics")
        .unwrap()
        .is_none());
    assert!(store
        .get_asset_by_uri("data://shared/demo-lab/service_metrics")
        .unwrap()
        .is_some());
    assert!(store.get_asset_by_uri("ast_exact_01").unwrap().is_none());
}

#[test]
fn r14_p1_08_commit_rejects_row_exceeding_exact_snapshot_chunk_budget_before_wal() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    // 6 MiB of raw control char '\x01' is << 64 MiB OpLog segment limit,
    // but escapes to ~36 MiB (\u0001) in JSONL SnapshotRecord (> 32 MiB snapshot chunk limit)!
    let escaped_details = "\x01".repeat(6 * 1024 * 1024);
    assert!(escaped_details.len() < MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES);
    let err = store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tml_snap_budget".into(),
                timestamp: "2026-01-15T00:00:00Z".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "Oversized escaped snapshot record".into(),
                details: escaped_details,
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            }],
        )
        .unwrap_err();
    assert!(
        err.to_string().contains("exceeds hard snapshot chunk limit"),
        "unexpected error: {err}"
    );
    assert_eq!(store.wal_op_count(), 0);
}

#[test]
fn wave1a1_audit_regressions_envelope_replica_snapshot_row_hlc_and_nul_budget() {
    // P0-01: Empty outer replica_id in OpEnvelope fails validation cleanly
    let bad_rep_env = OpEnvelope {
        op_id: "op_empty_outer_rep".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(1_768_435_200_000, 0, "valid_inner"),
        replica_id: String::new(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::TimelineAppend {
            id: "tml_bad_rep".into(),
            timestamp: "2026-01-15T00:00:00Z".into(),
            workstream_id: None,
            todo_id: None,
            kind: "note".into(),
            summary: "bad outer rep".into(),
            details: String::new(),
            files: vec![],
            commit_sha: String::new(),
            metadata: json!({}),
        },
    };
    let seg_dir = tempdir().unwrap();
    let mut mgr = OpLogManager::open(seg_dir.path(), "rep_test".into()).unwrap();
    let segs = mgr.seal_envelopes_multi(&[bad_rep_env]).unwrap();
    let raw_zst = std::fs::read(&segs[0]).unwrap();
    assert!(
        OpLogManager::decode_and_validate_compressed_segment(&raw_zst, "bad.seg.zst").is_err(),
        "empty outer replica_id MUST be rejected before pull installs segment"
    );

    // P1-04: Snapshot chunk row carrying malformed `last_hlc` fails restore cleanly
    let snap_dir = tempdir().unwrap();
    let snap_store = Store::open(snap_dir.path()).unwrap();
    let (mut manifest, _) = snap_store.compact_local(30, true).unwrap();
    let bad_edge_line = json!({
        "t": "memory_edge",
        "d": {
            "src_id": "a",
            "kind": "RelatedTo",
            "dst_id": "b",
            "deleted": 0,
            "last_hlc": "99999999999999999-00000000-rep_a"
        }
    })
    .to_string()
        + "\n";
    let bad_comp = zstd::encode_all(bad_edge_line.as_bytes(), 3).unwrap();
    let bad_h = blake3::hash(&bad_comp).to_hex().to_string();
    let ch_path = SnapshotManager::chunk_path(snap_store.store_dir(), &bad_h);
    std::fs::create_dir_all(ch_path.parent().unwrap()).unwrap();
    std::fs::write(&ch_path, &bad_comp).unwrap();
    manifest.chunks.push(kernel_store::snapshot::SnapshotChunkMeta {
        kind: "core".into(),
        bucket: None,
        seq: 99,
        blake3_hash: bad_h,
        raw_bytes: bad_edge_line.len() as u64,
        compressed_bytes: bad_comp.len() as u64,
        row_count: 1,
        remote_epoch: 0,
        origin_snapshot_id: String::new(),
    });
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    kernel_store::schema::configure_and_init(&conn).unwrap();
    let tx = conn.transaction().unwrap();
    let row_hlc_err =
        SnapshotManager::restore_snapshot_in_tx(&tx, snap_store.store_dir(), None, &manifest)
            .unwrap_err();
    assert!(
        row_hlc_err.to_string().contains("invalid snapshot memory_edge HLC"),
        "expected snapshot row HLC error, got: {row_hlc_err}"
    );
    drop(tx);

    // P1-06: Embedded NUL byte `\0` before 6 MiB of `\x01` MUST NOT bypass SQLite LENGTH fast gate!
    let nul_dir = tempdir().unwrap();
    let nul_store = Store::open(nul_dir.path()).unwrap();
    let nul_details = format!("\0{}", "\x01".repeat(6 * 1024 * 1024));
    let nul_err = nul_store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tml_nul_bypass".into(),
                timestamp: "2026-01-15T00:00:00Z".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "nul escape test".into(),
                details: nul_details,
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            }],
        )
        .unwrap_err();
    assert!(
        nul_err.to_string().contains("exceeds hard snapshot chunk limit"),
        "embedded NUL must not bypass snapshot budget: {nul_err}"
    );
    assert_eq!(nul_store.wal_op_count(), 0);
}
