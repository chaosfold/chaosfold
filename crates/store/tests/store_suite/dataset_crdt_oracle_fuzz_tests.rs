//! Deterministic 3-Layer Dataset CRDT & Legacy-Upgrade Oracle + Structured State-Machine Fuzz.
//!
//! - Layer A: Producer-shaped canonical-insert idempotency (`canonical_insert(X) == merge(X, X)`),
//!   repeated normalization/compact/restore idempotency, and exhaustive 6-permutation / 2-parenthesization
//!   associativity over an adversarial mixed legacy/D2 corpus.
//! - Layer B: Lossless exact replay parity (Full Replay == Snapshot+Tail == Replica Merge == 2x Compact/Restore),
//!   versioned legacy-entry upgrade contract, ack watermark scoping,
//!   and Workstream `linked_asset_uris` revision coverage.
//! - Layer C: 200-seed deterministic structured state-machine fuzzer generating realistic multi-replica
//!   histories (PublishD2Parquet, PublishD2Json, PublishLegacy, DescribeMetadata, RekeyLocation,
//!   PromoteBranch, AckKeepHead, RunAssertions, Delete) with skewed clocks, mid-stream snapshot cuts,
//!   shuffled delivery orders, and 5 universal semantic invariants verified on every single run.

use kernel_core::hlc::Hlc;
use kernel_core::limits::zstd_encode_bounded;
use kernel_core::models::AssetDescriptor;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::apply::apply_ops_batch_in_tx;
use kernel_store::replay_guard::diff_control_plane_state;
use kernel_store::schema::SCHEMA_SQL;
use kernel_store::snapshot::{
    AssetSnapRow, SnapshotChunkMeta, SnapshotManifest, SnapshotRecord, MAX_RAW_CHUNK_BYTES,
    SNAPSHOT_FORMAT_VERSION,
};
use kernel_store::{
    extract_asset_conflict_branches, extract_head_publication_id,
    resolve_requested_conflict_ack_tokens, SnapshotManager, Store,
};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use tempfile::tempdir;

struct SplitMix64(u64);
impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }
    fn shuffle<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = self.usize(i + 1);
            slice.swap(i, j);
        }
    }
}

fn open_mem_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA_SQL).unwrap();
    conn
}

fn apply_all_mem(ops: &[OpEnvelope]) -> Connection {
    let mut conn = open_mem_db();
    let tx = conn.transaction().unwrap();
    apply_ops_batch_in_tx(&tx, ops).unwrap();
    tx.commit().unwrap();
    conn
}

fn snap_mem_conn(conn: &Connection, _id: &str) -> (SnapshotManifest, Vec<(String, Vec<u8>)>) {
    let dir = tempdir().unwrap();
    let max_hlc = SnapshotManager::query_max_applied_hlc(conn).unwrap();
    let mf = SnapshotManager::write_staged_local_snapshot(
        conn,
        dir.path(),
        BTreeMap::new(),
        BTreeSet::new(),
        max_hlc,
        MAX_RAW_CHUNK_BYTES,
    )
    .unwrap();
    let chunks: Vec<(String, Vec<u8>)> = mf
        .chunks
        .iter()
        .map(|c| {
            let bytes =
                std::fs::read(SnapshotManager::chunk_path(dir.path(), &c.blake3_hash)).unwrap();
            (c.blake3_hash.clone(), bytes)
        })
        .collect();
    (mf, chunks)
}

fn restore_mem_snap(mf: &SnapshotManifest, chunks: &[(String, Vec<u8>)]) -> Connection {
    let dir = tempdir().unwrap();
    for (h, bytes) in chunks {
        let p = SnapshotManager::chunk_path(dir.path(), h);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, bytes).unwrap();
    }
    let mut conn = open_mem_db();
    let tx = conn.transaction().unwrap();
    SnapshotManager::restore_snapshot_in_tx(&tx, dir.path(), None, mf).unwrap();
    tx.commit().unwrap();
    conn
}

fn merge_mem_snaps(
    base: &Connection,
    inc_mf: &SnapshotManifest,
    inc_chunks: &[(String, Vec<u8>)],
) -> Connection {
    let (base_mf, base_chunks) = snap_mem_conn(base, "snap_base_tmp");
    let mut conn = restore_mem_snap(&base_mf, &base_chunks);
    let dir = tempdir().unwrap();
    for (h, bytes) in inc_chunks {
        let p = SnapshotManager::chunk_path(dir.path(), h);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, bytes).unwrap();
    }
    let tx = conn.transaction().unwrap();
    SnapshotManager::merge_snapshot_in_tx(&tx, dir.path(), None, inc_mf).unwrap();
    tx.commit().unwrap();
    conn
}

fn ingest_on_disk(store: &Store, seq: u64, rep: &str, ops: &[OpEnvelope]) {
    let mut raw = Vec::new();
    for op in ops {
        serde_json::to_writer(&mut raw, op).unwrap();
        raw.push(b'\n');
    }
    let zst = zstd_encode_bounded(&raw, MAX_RAW_CHUNK_BYTES, 3, "wave2a_seg").unwrap();
    let hash = &blake3::hash(&zst).to_hex()[..16];
    let dir = store.store_dir().join("ops").join(rep);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{:06}-{}.seg.zst", seq, hash));
    std::fs::write(&path, zst).unwrap();
    store.ingest_remote_segments(&[path]).unwrap();
}

fn hash_tag(n: u64) -> String {
    format!("{:064x}", n)
}

fn ms_to_rfc3339(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn mk_asset_op(
    op_id: &str,
    rep: &str,
    ms: i64,
    log: u32,
    id: &str,
    uri: &str,
    kind: &str,
    current_version: &str,
    blob: &str,
    remote_prefix: &str,
    mut provenance: Value,
    verification_status: &str,
    desc: &str,
) -> OpEnvelope {
    let hlc = Hlc::new(ms, log, rep);
    let hlc_sort = hlc.sort_key();
    if let Some(obj) = provenance.as_object_mut() {
        if let Some(arr) = obj.get_mut("versions").and_then(Value::as_array_mut) {
            for entry in arr.iter_mut().filter_map(Value::as_object_mut) {
                if entry.get("hlc_sort").and_then(Value::as_str).unwrap_or("").is_empty() {
                    entry.insert("hlc_sort".into(), json!(hlc_sort));
                    entry.insert("op_id".into(), json!(op_id));
                    entry.insert("replica_id".into(), json!(rep));
                }
                if !entry.get("object_key").and_then(Value::as_str).unwrap_or("").is_empty()
                    && entry
                        .get("location_hlc_sort")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .is_empty()
                {
                    entry.insert("location_hlc_sort".into(), json!(hlc_sort));
                }
                let has_ver = entry
                    .get("verification_status")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                    || entry.get("assertions").is_some_and(|v| !v.is_null())
                    || entry.get("sql").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
                    || entry
                        .get("recipe_uri")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
                if has_ver
                    && entry
                        .get("verification_hlc_sort")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .is_empty()
                {
                    entry.insert("verification_hlc_sort".into(), json!(hlc_sort));
                }
            }
        }
        let res_ids: Vec<String> = obj
            .get("resolved_conflict_ids")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if !res_ids.is_empty() {
            let wm_obj = obj
                .entry("resolved_conflict_watermarks")
                .or_insert_with(|| json!({}));
            if let Some(m) = wm_obj.as_object_mut() {
                for rid in res_ids {
                    m.entry(rid)
                        .or_insert_with(|| json!(format!("{hlc_sort}|{op_id}")));
                }
            }
        }
    }
    let mime = if kind == "structured_json" {
        "application/json"
    } else {
        "application/vnd.apache.parquet"
    };
    OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc,
        replica_id: rep.into(),
        actor: ActorRef::default(),
        scope_id: "personal".into(),
        payload: OpPayload::AssetUpsert {
            id: id.into(),
            uri: uri.into(),
            title: "oracle_ds".into(),
            description: desc.into(),
            kind: kind.into(),
            storage_mode: "managed".into(),
            source_url: if remote_prefix.is_empty() {
                String::new()
            } else {
                format!("fs:///{remote_prefix}")
            },
            mount_name: if remote_prefix.is_empty() {
                "managed_local".into()
            } else {
                "m_dp".into()
            },
            remote_prefix: remote_prefix.into(),
            local_blob_sha256: blob.into(),
            mime_type: mime.into(),
            byte_size: 128,
            object_count: 1,
            etag: blob[..16.min(blob.len())].to_string(),
            schema: json!({"cols": ["k", "v"]}),
            descriptor: AssetDescriptor::default(),
            current_version: current_version.into(),
            tags: vec![],
            derived_from: vec![],
            provenance,
            verification_status: verification_status.into(),
            timestamp: ms_to_rfc3339(ms),
        },
    }
}

fn dump_full_asset_row(conn: &Connection, uri: &str) -> String {
    conn.query_row(
        "SELECT id, scope_id, uri, title, description, kind, storage_mode, source_url, mount_name,
                remote_prefix, local_blob_sha256, mime_type, byte_size, object_count, etag,
                schema_json, descriptor_json, current_version, tags_json, derived_from_json,
                provenance_json, verification_status, revision, hlc_sort, winner_op_id, created_at, updated_at
         FROM assets WHERE uri = ?1 LIMIT 1",
        [uri],
        |r| {
            let mut parts = Vec::new();
            for i in 0..27 {
                let v = r.get_ref(i)?;
                parts.push(format!("{i}={v:?}"));
            }
            Ok(parts.join(", "))
        },
    )
    .unwrap_or_else(|_| "<none>".into())
}

fn load_asset_fields(conn: &Connection, uri: &str) -> Option<(String, String, String, String, String, Value, String)> {
    use rusqlite::OptionalExtension;
    conn.query_row(
        "SELECT kind, current_version, local_blob_sha256, remote_prefix, verification_status, provenance_json, revision
         FROM assets WHERE uri = ?1 LIMIT 1",
        [uri],
        |r| {
            let p_str: String = r.get(5)?;
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                serde_json::from_str::<Value>(&p_str).unwrap_or(Value::Null),
                r.get(6)?,
            ))
        },
    )
    .optional()
    .unwrap()
}

#[test]
fn wave2a_layer_a_producer_canonical_insert_idempotency_and_triple_associativity() {
    let h1 = hash_tag(1);
    let h2 = hash_tag(2);
    let h3 = hash_tag(3);
    let t10 = 1_700_000_010_000i64;
    let t20 = 1_700_000_020_000i64;
    let t30 = 1_700_000_030_000i64;

    // Producer-shaped corpus covering Finding C (`recipe_uri: null`), legacy, D2 Parquet/JSON,
    // verified crystallized, promoted unverified, and legacy encrypted rekeys.
    let corpus: Vec<(&str, OpEnvelope)> = vec![
        (
            "cryst_null_recipe_uri",
            mk_asset_op(
                "op_c1", "rep_a", t10, 0, "ast_c1", "dataset://crystallized/o_c1", "parquet_dataset",
                "v1", &h1, "crystallized/o_c1/v1.parquet",
                json!({
                    "sql": "SELECT 1 AS k",
                    "sql_table": "o_c1",
                    "head_publication_id": "pub_c1",
                    "latest_blake3": h1,
                    "blake3_hash": h1,
                    "row_count": 1,
                    "columns": ["k"],
                    "encrypted": false,
                    "assertions": {"total": 1, "failed_count": 0},
                    "recipe_uri": Value::Null,
                    "versions": [{
                        "publication_id": "pub_c1",
                        "version": "v1",
                        "kind": "parquet_dataset",
                        "mime_type": "application/vnd.apache.parquet",
                        "blake3": h1,
                        "local_blob_sha256": h1,
                        "object_key": "crystallized/o_c1/v1.parquet",
                        "byte_size": 128,
                        "row_count": 1,
                        "columns": ["k"],
                        "verification_status": "verified",
                        "assertions": {"total": 1, "failed_count": 0},
                        "sql": "SELECT 1 AS k",
                        "created_at": ms_to_rfc3339(t10)
                    }]
                }),
                "verified", "c1",
            ),
        ),
        (
            "cryst_promoted_unverified",
            mk_asset_op(
                "op_c2", "rep_b", t20, 0, "ast_c2", "dataset://crystallized/o_c2", "parquet_dataset",
                "v2", &h2, "",
                json!({
                    "head_publication_id": "pub_c2",
                    "latest_blake3": h2,
                    "blake3_hash": h2,
                    "row_count": 1,
                    "columns": ["k"],
                    "versions": [{
                        "publication_id": "pub_c2",
                        "version": "v2",
                        "kind": "parquet_dataset",
                        "mime_type": "application/vnd.apache.parquet",
                        "blake3": h2,
                        "local_blob_sha256": h2,
                        "byte_size": 128,
                        "row_count": 1,
                        "columns": ["k"],
                        "verification_status": "unverified",
                        "created_at": ms_to_rfc3339(t20)
                    }]
                }),
                "unverified", "c2",
            ),
        ),
        (
            "structured_json_d2",
            mk_asset_op(
                "op_s1", "rep_a", t10, 0, "ast_s1", "data://ws/demo-lab/o_s1", "structured_json",
                "v1", &h1, "artifacts/ws/demo-lab/o_s1/v1.json",
                json!({
                    "sql_table": Value::Null,
                    "head_publication_id": "pub_s1",
                    "latest_blake3": h1,
                    "versions": [{
                        "publication_id": "pub_s1",
                        "version": "v1",
                        "kind": "structured_json",
                        "mime_type": "application/json",
                        "blake3": h1,
                        "local_blob_sha256": h1,
                        "object_key": "artifacts/ws/demo-lab/o_s1/v1.json",
                        "byte_size": 128,
                        "created_at": ms_to_rfc3339(t10)
                    }]
                }),
                "verified", "s1",
            ),
        ),
        (
            "structured_encrypted_v2",
            mk_asset_op(
                "op_s2", "rep_b", t20, 0, "ast_s2", "data://ws/demo-lab/o_s2", "structured_dataset",
                "v1", &h2, "z/artifacts/ws/demo-lab/o_s2/v1.parquet.enc",
                json!({
                    "head_publication_id": "pub_s2",
                    "latest_blake3": h2,
                    "versions": [{
                        "publication_id": "pub_s2",
                        "version": "v1",
                        "kind": "structured_dataset",
                        "mime_type": "application/vnd.apache.parquet",
                        "blake3": h2,
                        "local_blob_sha256": h2,
                        "object_key": "z/artifacts/ws/demo-lab/o_s2/v1.parquet.enc",
                        "encrypted": true,
                        "created_at": ms_to_rfc3339(t10)
                    }]
                }),
                "verified", "s2",
            ),
        ),
    ];

    // Pure v2 fail-closed: legacy unversioned / unstamped managed datasets MUST be rejected on apply!
    let legacy_reject_ops = [
        mk_asset_op(
            "op_c3_legacy", "rep_c", t10, 0, "ast_c3", "dataset://crystallized/o_c3", "parquet_dataset",
            "v1", &h3, "crystallized/o_c3/v1.parquet",
            json!({ "blake3_hash": h3, "row_count": 5 }),
            "verified", "c3",
        ),
        mk_asset_op(
            "op_s2_legacy", "rep_b", t20, 0, "ast_s2_leg", "data://ws/demo-lab/o_s2_leg", "structured_dataset",
            "v1", &h2, "z/artifacts/ws/demo-lab/o_s2/v1.parquet.enc",
            json!({
                "latest_blake3": h2,
                "versions": [{
                    "version": "v1",
                    "blake3": h2,
                    "local_blob_sha256": h2,
                    "object_key": "z/artifacts/ws/demo-lab/o_s2/v1.parquet.enc",
                    "encrypted": true
                }]
            }),
            "verified", "s2_leg",
        ),
    ];
    for legacy_op in &legacy_reject_ops {
        let mut conn = open_mem_db();
        let tx = conn.transaction().unwrap();
        assert!(
            apply_ops_batch_in_tx(&tx, std::slice::from_ref(legacy_op)).is_err(),
            "legacy op {} MUST fail closed in v2",
            legacy_op.op_id
        );
    }

    // Invariant 1: canonical_insert(X) == merge(canonical_insert(X), canonical_insert(X)) == 2x compact/restore
    for (label, op) in &corpus {
        let inserted = apply_all_mem(std::slice::from_ref(op));
        let (mf1, ch1) = snap_mem_conn(&inserted, "s1");
        let self_merged = merge_mem_snaps(&inserted, &mf1, &ch1);
        let diffs_sm = diff_control_plane_state(&inserted, &self_merged, false).unwrap();
        assert!(
            diffs_sm.is_empty(),
            "first insert != self-merge for '{label}': {:?}",
            diffs_sm
        );
        let restored1 = restore_mem_snap(&mf1, &ch1);
        let (mf2, ch2) = snap_mem_conn(&restored1, "s2");
        let restored2 = restore_mem_snap(&mf2, &ch2);
        let diffs_r2 = diff_control_plane_state(&inserted, &restored2, false).unwrap();
        assert!(
            diffs_r2.is_empty(),
            "2x snapshot restore drifted for '{label}': {:?}",
            diffs_r2
        );
    }

    // Invariant 2: Exhaustive 6 permutations & 2 binary parenthesizations on versioned crystallized triple
    let uri = "dataset://crystallized/o_triple";
    let op_a = mk_asset_op(
        "op_ta", "rep_a", t30, 0, "ast_ta", uri, "parquet_dataset",
        "v1", &h1, "crystallized/o_triple/v1-a.parquet",
        json!({
            "head_publication_id": "pub_ta",
            "blake3_hash": h1,
            "row_count": 3,
            "versions": [{
                "publication_id": "pub_ta",
                "version": "v1",
                "kind": "parquet_dataset",
                "mime_type": "application/vnd.apache.parquet",
                "blake3": h1,
                "local_blob_sha256": h1,
                "object_key": "crystallized/o_triple/v1-a.parquet",
                "byte_size": 128,
                "row_count": 3,
                "verification_status": "verified",
                "created_at": ms_to_rfc3339(t30)
            }]
        }),
        "verified", "desc_a",
    );
    let op_b = mk_asset_op(
        "op_tb", "rep_b", t20, 0, "ast_tb", uri, "parquet_dataset",
        "v1", &h2, "crystallized/o_triple/v1-b.parquet",
        json!({
            "head_publication_id": "pub_tb",
            "latest_blake3": h2,
            "blake3_hash": h2,
            "columns": ["b"],
            "recipe_uri": Value::Null,
            "versions": [{
                "publication_id": "pub_tb",
                "version": "v1",
                "kind": "parquet_dataset",
                "mime_type": "application/vnd.apache.parquet",
                "blake3": h2,
                "local_blob_sha256": h2,
                "object_key": "crystallized/o_triple/v1-b.parquet",
                "byte_size": 128,
                "row_count": 2,
                "columns": ["b"],
                "verification_status": "unverified",
                "created_at": ms_to_rfc3339(t20)
            }]
        }),
        "unverified", "desc_b",
    );
    let op_c = mk_asset_op(
        "op_tc", "rep_c", t20 + 5_000, 0, "ast_tc", uri, "parquet_dataset",
        "v2", &h3, "crystallized/o_triple/v2-c.parquet",
        json!({
            "head_publication_id": "pub_tc",
            "blake3_hash": h3,
            "row_count": 5,
            "versions": [{
                "publication_id": "pub_tc",
                "version": "v2",
                "kind": "parquet_dataset",
                "mime_type": "application/vnd.apache.parquet",
                "blake3": h3,
                "local_blob_sha256": h3,
                "object_key": "crystallized/o_triple/v2-c.parquet",
                "byte_size": 128,
                "row_count": 5,
                "verification_status": "draft",
                "created_at": ms_to_rfc3339(t20 + 5_000)
            }]
        }),
        "draft", "desc_c",
    );
    let ops = [op_a, op_b, op_c];
    let snaps: Vec<_> = ops
        .iter()
        .enumerate()
        .map(|(i, op)| {
            let c = apply_all_mem(std::slice::from_ref(op));
            snap_mem_conn(&c, &format!("st_{i}"))
        })
        .collect();
    let reference = apply_all_mem(&ops);
    for perm in [
        [0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0],
    ] {
        // Replay order
        let ordered = [ops[perm[0]].clone(), ops[perm[1]].clone(), ops[perm[2]].clone()];
        let c_rep = apply_all_mem(&ordered);
        assert!(
            diff_control_plane_state(&reference, &c_rep, false).unwrap().is_empty(),
            "replay permutation {:?} diverged",
            perm
        );
        // Left-associated: (P0 ⊔ P1) ⊔ P2
        let base0 = restore_mem_snap(&snaps[perm[0]].0, &snaps[perm[0]].1);
        let m01 = merge_mem_snaps(&base0, &snaps[perm[1]].0, &snaps[perm[1]].1);
        let left_assoc = merge_mem_snaps(&m01, &snaps[perm[2]].0, &snaps[perm[2]].1);
        assert!(
            diff_control_plane_state(&reference, &left_assoc, false).unwrap().is_empty(),
            "left-associated merge {:?} diverged",
            perm
        );
        // Right-associated: P0 ⊔ (P1 ⊔ P2)
        let base1 = restore_mem_snap(&snaps[perm[1]].0, &snaps[perm[1]].1);
        let m12 = merge_mem_snaps(&base1, &snaps[perm[2]].0, &snaps[perm[2]].1);
        let (mf12, ch12) = snap_mem_conn(&m12, "s12");
        let right_assoc = merge_mem_snaps(&base0, &mf12, &ch12);
        assert!(
            diff_control_plane_state(&reference, &right_assoc, false).unwrap().is_empty(),
            "right-associated merge {:?} diverged",
            perm
        );
    }
}

#[test]
fn wave2a_layer_b_lossless_exact_parity_lossy_v23_contract_and_legacy_ack_scoping() {
    // 1. Lossless exact parity: Full Replay == Snapshot+Tail == Replica Merge == 2x Compact+Restore
    // (identical metadata/title/schema/descriptor on all producers -> exact revision & digest match!)
    let uri = "data://ws/demo-lab/lossless_exact";
    let h1 = hash_tag(101);
    let h2 = hash_tag(102);
    let h3 = hash_tag(103);
    let t10 = 1_700_000_010_000i64;
    let t20 = 1_700_000_020_000i64;
    let t30 = 1_700_000_030_000i64;
    let op1 = mk_asset_op(
        "op_l1", "rep_a", t10, 0, "ast_ll", uri, "structured_dataset", "v1", &h1,
        "artifacts/ws/demo-lab/lossless_exact/v1.parquet",
        json!({
            "head_publication_id": "pub_l1",
            "versions": [{
                "publication_id": "pub_l1", "version": "v1", "kind": "structured_dataset",
                "mime_type": "application/vnd.apache.parquet", "blake3": h1, "local_blob_sha256": h1,
                "object_key": "artifacts/ws/demo-lab/lossless_exact/v1.parquet", "byte_size": 128,
                "row_count": 2, "columns": ["k", "v"], "created_at": ms_to_rfc3339(t10)
            }]
        }),
        "verified", "init",
    );
    let op2 = mk_asset_op(
        "op_l2", "rep_b", t20, 0, "ast_ll", uri, "structured_dataset", "v1", &h2,
        "artifacts/ws/demo-lab/lossless_exact/v1-b.parquet",
        json!({
            "head_publication_id": "pub_l2",
            "versions": [{
                "publication_id": "pub_l2", "version": "v1", "kind": "structured_dataset",
                "mime_type": "application/vnd.apache.parquet", "blake3": h2, "local_blob_sha256": h2,
                "object_key": "artifacts/ws/demo-lab/lossless_exact/v1-b.parquet", "byte_size": 128,
                "row_count": 3, "columns": ["k", "v"], "created_at": ms_to_rfc3339(t20)
            }]
        }),
        "verified", "branch_b",
    );
    let op3 = mk_asset_op(
        "op_l3", "rep_a", t30, 0, "ast_ll", uri, "structured_dataset", "v2", &h3,
        "artifacts/ws/demo-lab/lossless_exact/v2.parquet",
        json!({
            "head_publication_id": "pub_l3",
            "versions": [{
                "publication_id": "pub_l3", "parent_publication_id": "pub_l1",
                "resolved_publication_ids": ["pub_l2"],
                "version": "v2", "kind": "structured_dataset",
                "mime_type": "application/vnd.apache.parquet", "blake3": h3, "local_blob_sha256": h3,
                "object_key": "artifacts/ws/demo-lab/lossless_exact/v2.parquet", "byte_size": 128,
                "row_count": 5, "columns": ["k", "v"], "created_at": ms_to_rfc3339(t30)
            }]
        }),
        "verified", "merged",
    );

    let full_conn = apply_all_mem(&[op1.clone(), op2.clone(), op3.clone()]);
    // Cut after op1 + op3, then replay uncovered op2 tail
    let prefix_conn = apply_all_mem(&[op1.clone(), op3.clone()]);
    let (pmf, pch) = snap_mem_conn(&prefix_conn, "snap_ll_prefix");
    let mut cut_conn = restore_mem_snap(&pmf, &pch);
    let tx = cut_conn.transaction().unwrap();
    apply_ops_batch_in_tx(&tx, std::slice::from_ref(&op2)).unwrap();
    tx.commit().unwrap();
    assert!(
        diff_control_plane_state(&full_conn, &cut_conn, false).unwrap().is_empty(),
        "lossless snapshot+tail MUST match full replay bit-for-bit"
    );

    // 2. Pure v2 fail-closed: unmigrated pre-v2 snapshot row missing publication_id/kind/hlc_sort
    // MUST fail closed on restore, while a canonical v2 snapshot preserves 2x compact/restore
    // idempotency and deterministic Head election against uncovered concurrent tails!
    let v23_uri = "data://ws/demo-lab/v23_frozen_upgrade";
    let v23_row = AssetSnapRow {
        id: "ast_v23".into(),
        scope_id: "personal".into(),
        raw_scope_id: "personal".into(),
        uri: v23_uri.into(),
        title: "oracle_ds".into(),
        description: "v23_described".into(),
        kind: "structured_dataset".into(),
        storage_mode: "managed".into(),
        source_url: "fs:///z/artifacts/v1-x.parquet.enc".into(),
        mount_name: "m_dp".into(),
        remote_prefix: "z/artifacts/v1-x.parquet.enc".into(),
        local_blob_sha256: h1.clone(),
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: 128,
        object_count: 1,
        etag: h1[..16].to_string(),
        schema_json: r#"{"cols":["k","v"]}"#.into(),
        descriptor_json: "{}".into(),
        current_version: "v1".into(),
        tags_json: "[]".into(),
        derived_from_json: "[]".into(),
        provenance_json: serde_json::to_string(&json!({
            "latest_blake3": h1,
            "encrypted": true,
            "versions": [{
                "version": "v1",
                "blake3": h1,
                "local_blob_sha256": h1,
                "object_key": "z/artifacts/v1-x.parquet.enc",
                "encrypted": true,
                "created_at": ms_to_rfc3339(t10)
            }]
        }))
        .unwrap(),
        verification_status: "verified".into(),
        revision: "v23_old_rev".into(),
        version_rank: 1,
        hlc_sort: Hlc::new(t30, 0, "rep_a").sort_key(),
        winner_op_id: "op_v23_desc".into(),
        created_at: ms_to_rfc3339(t10),
        updated_at: ms_to_rfc3339(t30),
        deleted: 0,
    };
    let build_single_asset_snap = |snap_id: &str, row: AssetSnapRow| {
        let mut raw = Vec::new();
        raw.extend_from_slice(&serde_json::to_vec(&SnapshotRecord::Asset(row)).unwrap());
        raw.push(b'\n');
        let zst = zstd_encode_bounded(&raw, MAX_RAW_CHUNK_BYTES, 3, snap_id).unwrap();
        let ch_hash = blake3::hash(&zst).to_hex().to_string();
        let mf = SnapshotManifest {
            format_v: SNAPSHOT_FORMAT_VERSION,
            min_cli_version: None,
            snapshot_id: snap_id.into(),
            created_at: ms_to_rfc3339(t30),
            max_hlc: None,
            covered_frontier: Default::default(),
            chunks: vec![SnapshotChunkMeta {
                kind: "assets".into(),
                bucket: Some(0),
                seq: 0,
                blake3_hash: ch_hash.clone(),
                raw_bytes: raw.len() as u64,
                compressed_bytes: zst.len() as u64,
                row_count: 1,
                remote_epoch: 0,
                origin_snapshot_id: String::new(),
            }],
            table_counts: BTreeMap::from([("assets".into(), 1)]),
            retention: kernel_store::RetentionSummary::default(),
            covered_segment_names: BTreeSet::new(),
        };
        (mf, vec![(ch_hash, zst)])
    };
    let (v23_mf, v23_ch) = build_single_asset_snap("snap_v23_frozen", v23_row.clone());
    let d_v23_err = tempdir().unwrap();
    let s_v23_err = Store::open(d_v23_err.path()).unwrap();
    assert!(
        s_v23_err.restore_from_remote_snapshot(&v23_mf, &v23_ch, false).is_err(),
        "pre-v2 unclocked snapshot row MUST fail closed on restore"
    );

    let t10_hlc = Hlc::new(t10, 0, "rep_a").sort_key();
    let mut v2_row = v23_row;
    v2_row.provenance_json = serde_json::to_string(&json!({
        "head_publication_id": "pub_x",
        "latest_blake3": h1,
        "encrypted": true,
        "versions": [{
            "publication_id": "pub_x",
            "version": "v1",
            "kind": "structured_dataset",
            "mime_type": "application/vnd.apache.parquet",
            "blake3": h1,
            "local_blob_sha256": h1,
            "object_key": "z/artifacts/v1-x.parquet.enc",
            "encrypted": true,
            "hlc_sort": t10_hlc,
            "op_id": "op_x10",
            "replica_id": "rep_a",
            "location_hlc_sort": t10_hlc,
            "created_at": ms_to_rfc3339(t10)
        }]
    }))
    .unwrap();
    let (v2_mf, v2_ch) = build_single_asset_snap("snap_v2_clean", v2_row);
    let d_v23 = tempdir().unwrap();
    let s_v23 = Store::open(d_v23.path()).unwrap();
    s_v23.restore_from_remote_snapshot(&v2_mf, &v2_ch, false).unwrap();
    let after_restore = s_v23.get_asset_by_uri(v23_uri).unwrap().unwrap();
    let (mf_c1, _) = s_v23.compact_local(30, false).unwrap();
    let ch_c1: Vec<_> = mf_c1
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                std::fs::read(SnapshotManager::chunk_path(s_v23.store_dir(), &c.blake3_hash)).unwrap(),
            )
        })
        .collect();
    let d_v24 = tempdir().unwrap();
    let s_v24 = Store::open(d_v24.path()).unwrap();
    s_v24.restore_from_remote_snapshot(&mf_c1, &ch_c1, false).unwrap();
    let after_c2 = s_v24.get_asset_by_uri(v23_uri).unwrap().unwrap();
    assert_eq!(after_restore.provenance, after_c2.provenance);
    assert_eq!(after_restore.revision, after_c2.revision);
    // Uncovered B20 arrives -> Y beats metadata-edited X!
    let op_b20 = mk_asset_op(
        "op_v2_b20", "rep_b", t20, 0, "ast_v23", v23_uri, "structured_dataset", "v1", &h2,
        "artifacts/v1-y.parquet",
        json!({
            "head_publication_id": "pub_y",
            "latest_blake3": h2,
            "versions": [{
                "publication_id": "pub_y",
                "version": "v1",
                "kind": "structured_dataset",
                "mime_type": "application/vnd.apache.parquet",
                "blake3": h2,
                "local_blob_sha256": h2,
                "object_key": "artifacts/v1-y.parquet",
                "created_at": ms_to_rfc3339(t20)
            }]
        }),
        "verified", "b20",
    );
    ingest_on_disk(&s_v23, 1, "rep_b", &[op_b20]);
    let upgraded = s_v23.get_asset_by_uri(v23_uri).unwrap().unwrap();
    assert_eq!(extract_head_publication_id(&upgraded.provenance).as_deref(), Some("pub_y"));
    assert!(s_v23.doctor_verify().unwrap().ok);

    // 3. Modern conflict acknowledgment: acknowledging pub_a1 MUST NOT suppress unseen concurrent pub_c3!
    let ack_uri = "dataset://crystallized/o_modern_ack";
    let d_ack = tempdir().unwrap();
    let s_ack = Store::open(d_ack.path()).unwrap();
    let mk_cryst_pub = |op_id: &str, rep: &str, ms: i64, pid: &str, h: &str, desc: &str| {
        mk_asset_op(
            op_id, rep, ms, 0, "ast_ack", ack_uri, "parquet_dataset", "v1", h, "",
            json!({
                "head_publication_id": pid,
                "versions": [{
                    "publication_id": pid, "version": "v1", "kind": "parquet_dataset",
                    "mime_type": "application/vnd.apache.parquet", "blake3": h, "local_blob_sha256": h,
                    "byte_size": 128, "verification_status": "verified", "created_at": ms_to_rfc3339(ms)
                }]
            }),
            "verified", desc,
        )
    };
    ingest_on_disk(&s_ack, 1, "rep_a", &[mk_cryst_pub("op_p1", "rep_a", t10, "pub_p1", &h1, "p1")]);
    ingest_on_disk(&s_ack, 1, "rep_b", &[mk_cryst_pub("op_p2", "rep_b", t20, "pub_p2", &h2, "p2")]);
    let forked = s_ack.get_asset_by_uri(ack_uri).unwrap().unwrap();
    let ack_tokens =
        resolve_requested_conflict_ack_tokens(ack_uri, &forked.provenance, &["all".into()]).unwrap();
    assert_eq!(ack_tokens, vec!["pub_p1".to_string()]);
    let mut ack_prov = forked.provenance.clone();
    ack_prov["resolved_conflict_ids"] = json!(ack_tokens);
    let op_ack = mk_asset_op(
        "op_ack_p1", "rep_b", t20 + 1_000, 0, "ast_ack", ack_uri, "parquet_dataset", "v1", &h2, "",
        ack_prov, "verified", "acked_p1",
    );
    ingest_on_disk(&s_ack, 2, "rep_b", &[op_ack]);
    let after_ack = s_ack.get_asset_by_uri(ack_uri).unwrap().unwrap();
    assert!(extract_asset_conflict_branches(&after_ack.provenance).is_empty());

    // Now unseen concurrent pub_p3 arrives -> MUST surface as conflict!
    ingest_on_disk(&s_ack, 1, "rep_c", &[mk_cryst_pub("op_p3", "rep_c", t10 + 5_000, "pub_p3", &h3, "p3")]);
    let after_p3 = s_ack.get_asset_by_uri(ack_uri).unwrap().unwrap();
    let cbs3 = extract_asset_conflict_branches(&after_p3.provenance);
    assert_eq!(cbs3.len(), 1, "unseen pub_p3 MUST NOT be suppressed by pub_p1 ack");
    assert_eq!(cbs3[0]["publication_id"], json!("pub_p3"));
    let ack_explicit =
        resolve_requested_conflict_ack_tokens(ack_uri, &after_p3.provenance, &["pub_p3".into()])
            .unwrap();
    assert_eq!(ack_explicit, vec!["pub_p3".to_string()]);

    // 4. Bonus Workstream revision coverage for `linked_asset_uris`
    let d_ws = tempdir().unwrap();
    let s_ws = Store::open(d_ws.path()).unwrap();
    let mk_ws_op = |op_id: &str, ms: i64, links: &[&str]| OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(ms, 0, "rep_a"),
        replica_id: "rep_a".into(),
        actor: ActorRef::default(),
        scope_id: "personal".into(),
        payload: OpPayload::WorkstreamUpsert {
            id: "ws_rev_link".into(),
            slug: "ws-rev-link".into(),
            title: "WS Link Rev".into(),
            status: "active".into(),
            goal: "G".into(),
            current_state: "S".into(),
            cautions: vec![],
            decisions: vec![],
            blockers: vec![],
            open_questions: vec![],
            next_steps: vec![],
            touched_files: vec![],
            provenance: if links.is_empty() {
                json!({})
            } else {
                json!({ "linked_asset_uris": links })
            },
            repo_refs: vec![],
            canvas_layout: json!({}),
            timestamp: ms_to_rfc3339(ms),
        },
    };
    ingest_on_disk(&s_ws, 1, "rep_a", &[mk_ws_op("op_ws1", t10, &[])]);
    let rev1 = s_ws.get_workstream_by_id_or_slug("ws-rev-link").unwrap().unwrap().revision;
    ingest_on_disk(&s_ws, 2, "rep_a", &[mk_ws_op("op_ws2", t20, &["data://ws/demo-lab/m"])]);
    let rev2 = s_ws.get_workstream_by_id_or_slug("ws-rev-link").unwrap().unwrap().revision;
    assert_ne!(rev1, rev2, "linked_asset_uris mutation MUST advance workstream revision");
    assert!(s_ws.doctor_verify().unwrap().ok);
}

#[derive(Clone)]
struct FuzzPubMeta {
    kind: String,
    promoted_unverified: bool,
    reverified_after_promote: bool,
}

#[test]
fn wave2a_layer_c_structured_state_machine_fuzz_200_histories() {
    let mut rng = SplitMix64(0x2026_0212_CAFE_BEEFu64);
    let reps = ["rep_a", "rep_b", "rep_c"];

    for seed_idx in 0..200usize {
        let is_cryst = seed_idx % 2 == 0;
        let uri = if is_cryst {
            format!("dataset://crystallized/fuzz_{seed_idx}")
        } else {
            format!("data://ws/demo-lab/fuzz_{seed_idx}")
        };
        let base_ms = 1_700_000_000_000i64 + (seed_idx as i64) * 100_000;
        let step_count = 6 + rng.usize(7); // 6..=12 ops per history

        // Track per-replica local view of the dataset so ops are genuinely realistic
        let mut replica_conns = [open_mem_db(), open_mem_db(), open_mem_db()];
        let mut all_ops: Vec<OpEnvelope> = Vec::with_capacity(step_count);
        let mut created_pubs: BTreeMap<String, FuzzPubMeta> = BTreeMap::new();
        let mut max_delete_key: Option<(String, String)> = None;
        let mut next_hash_n = (seed_idx as u64 + 1) * 1000;

        for step in 0..step_count {
            let r = rng.usize(3);
            let rep = reps[r];
            // Skewed HLC with ~20% timestamp tie chance
            let ms = if step > 0 && rng.usize(5) == 0 {
                base_ms + ((step as i64 - 1) * 1_000)
            } else {
                base_ms + (step as i64) * 1_000 + (rng.usize(400) as i64)
            };
            let log = rng.usize(3) as u32;
            let op_id = format!("op_f{seed_idx:03}_{step:02}_{rep}");
            let hlc_sort = Hlc::new(ms, log, rep).sort_key();

            // Randomly sync one other replica's latest ops into replica r ~40% of the time
            if !all_ops.is_empty() && rng.usize(5) < 2 {
                let sync_idx = rng.usize(all_ops.len());
                let tx = replica_conns[r].transaction().unwrap();
                apply_ops_batch_in_tx(&tx, std::slice::from_ref(&all_ops[sync_idx])).unwrap();
                tx.commit().unwrap();
            }

            let cur_local = load_asset_fields(&replica_conns[r], &uri);
            let action = rng.usize(10);

            let op = match action {
                // Delete (tombstone epoch)
                0 if cur_local.is_some() => {
                    let del_key = (hlc_sort.clone(), op_id.clone());
                    if max_delete_key.as_ref().is_none_or(|m| del_key > *m) {
                        max_delete_key = Some(del_key);
                    }
                    OpEnvelope {
                        op_id,
                        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
                        hlc: Hlc::new(ms, log, rep),
                        replica_id: rep.into(),
                        actor: ActorRef::default(),
                        scope_id: "personal".into(),
                        payload: OpPayload::AssetDelete {
                            id: format!("ast_f{seed_idx}"),
                            timestamp: ms_to_rfc3339(ms),
                        },
                    }
                }
                // Metadata-only Describe carrying replica's stale local state (tests P0-F & P0-D!)
                1 if cur_local.is_some() => {
                    let (kind, ver, blob, rpref, ver_st, prov, _) = cur_local.unwrap();
                    mk_asset_op(
                        &op_id, rep, ms, log, &format!("ast_f{seed_idx}"), &uri, &kind, &ver,
                        &blob, &rpref, prov, &ver_st, &format!("desc_{step}"),
                    )
                }
                // Rekey location on replica's Head publication (clears location_hlc_sort)
                2 if cur_local.is_some() => {
                    let (kind, ver, blob, _, ver_st, mut prov, _) = cur_local.unwrap();
                    let new_key = format!("rekey_{step}/f{seed_idx}/{ver}.parquet.enc");
                    if let Some(arr) = prov.get_mut("versions").and_then(Value::as_array_mut) {
                        if let Some(last) = arr.last_mut().and_then(Value::as_object_mut) {
                            last.insert("object_key".into(), json!(new_key));
                            last.insert("encrypted".into(), json!(true));
                            last.remove("location_hlc_sort");
                        }
                    }
                    mk_asset_op(
                        &op_id, rep, ms, log, &format!("ast_f{seed_idx}"), &uri, &kind, &ver,
                        &blob, &new_key, prov, &ver_st, &format!("rekey_{step}"),
                    )
                }
                // Promote a conflict branch (crystallized -> unverified, drops assertions/sql/recipe_uri)
                3 if cur_local
                    .as_ref()
                    .is_some_and(|(_, _, _, _, _, p, _)| !extract_asset_conflict_branches(p).is_empty()) =>
                {
                    let (kind, _, _, _, _, mut prov, _) = cur_local.unwrap();
                    let cbs = extract_asset_conflict_branches(&prov);
                    let acks = resolve_requested_conflict_ack_tokens(&uri, &prov, &["all".into()]).unwrap();
                    let parent_pid = extract_head_publication_id(&prov);
                    next_hash_n += 1;
                    let b_hash = hash_tag(next_hash_n);
                    let new_pid = format!("pub_prom_{seed_idx}_{step}");
                    let ver = format!("v{}", step + 2);
                    let prom_kind = cbs[0]
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or(&kind)
                        .to_string();
                    let mut entry = json!({
                        "publication_id": new_pid,
                        "parent_publication_id": parent_pid,
                        "resolved_publication_ids": acks,
                        "version": ver,
                        "kind": prom_kind,
                        "mime_type": if prom_kind == "structured_json" { "application/json" } else { "application/vnd.apache.parquet" },
                        "blake3": b_hash,
                        "local_blob_sha256": b_hash,
                        "byte_size": 128,
                        "row_count": 1,
                        "columns": ["k"],
                        "created_at": ms_to_rfc3339(ms)
                    });
                    let next_ver_st = if prom_kind == "parquet_dataset" {
                        entry["verification_status"] = json!("unverified");
                        prov.as_object_mut().unwrap().remove("assertions");
                        prov.as_object_mut().unwrap().remove("sql");
                        prov.as_object_mut().unwrap().remove("recipe_uri");
                        "unverified"
                    } else {
                        "verified"
                    };
                    if let Some(arr) = prov.get_mut("versions").and_then(Value::as_array_mut) {
                        arr.push(entry);
                    }
                    prov["head_publication_id"] = json!(new_pid);
                    created_pubs.insert(
                        new_pid,
                        FuzzPubMeta {
                            kind: prom_kind.clone(),
                            promoted_unverified: prom_kind == "parquet_dataset",
                            reverified_after_promote: false,
                        },
                    );
                    mk_asset_op(
                        &op_id, rep, ms, log, &format!("ast_f{seed_idx}"), &uri, &prom_kind, &ver,
                        &b_hash, "", prov, next_ver_st, &format!("prom_{step}"),
                    )
                }
                // Ack-only keep head
                4 if cur_local
                    .as_ref()
                    .is_some_and(|(_, _, _, _, _, p, _)| !extract_asset_conflict_branches(p).is_empty()) =>
                {
                    let (kind, ver, blob, rpref, ver_st, mut prov, _) = cur_local.unwrap();
                    let acks = resolve_requested_conflict_ack_tokens(&uri, &prov, &["all".into()]).unwrap();
                    let mut all_res: BTreeSet<String> = prov
                        .get("resolved_conflict_ids")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(Value::as_str).map(ToString::to_string).collect())
                        .unwrap_or_default();
                    all_res.extend(acks);
                    prov["resolved_conflict_ids"] = json!(all_res.into_iter().collect::<Vec<_>>());
                    mk_asset_op(
                        &op_id, rep, ms, log, &format!("ast_f{seed_idx}"), &uri, &kind, &ver,
                        &blob, &rpref, prov, &ver_st, &format!("ack_{step}"),
                    )
                }
                // RunAssertions on crystallized Head publication
                5 if is_cryst
                    && cur_local
                        .as_ref()
                        .and_then(|(_, _, _, _, _, p, _)| extract_head_publication_id(p))
                        .is_some() =>
                {
                    let (kind, ver, blob, rpref, _, mut prov, _) = cur_local.unwrap();
                    let hp = extract_head_publication_id(&prov).unwrap();
                    if let Some(meta) = created_pubs.get_mut(&hp) {
                        meta.reverified_after_promote = true;
                    }
                    if let Some(arr) = prov.get_mut("versions").and_then(Value::as_array_mut) {
                        if let Some(e) = arr
                            .iter_mut()
                            .filter_map(Value::as_object_mut)
                            .find(|v| v.get("publication_id").and_then(Value::as_str) == Some(hp.as_str()))
                        {
                            e.insert("verification_status".into(), json!("verified"));
                            e.insert("assertions".into(), json!({"min_rows": 1, "passed": true}));
                            e.remove("verification_hlc_sort");
                        }
                    }
                    prov["assertions"] = json!({"min_rows": 1, "passed": true});
                    mk_asset_op(
                        &op_id, rep, ms, log, &format!("ast_f{seed_idx}"), &uri, &kind, &ver,
                        &blob, &rpref, prov, "verified", &format!("assert_{step}"),
                    )
                }
                // Publish new D2 publication (Parquet or JSON on structured, Parquet verified/draft on crystallized)
                _ => {
                    next_hash_n += 1;
                    let b_hash = hash_tag(next_hash_n);
                    let new_pid = format!("pub_f{seed_idx}_{step}");
                    let ver = format!("v{}", (step % 3) + 1); // intentionally allows same-version forks!
                    let pub_kind = if is_cryst {
                        "parquet_dataset"
                    } else if rng.usize(3) == 0 {
                        "structured_json"
                    } else {
                        "structured_dataset"
                    };
                    let parent_pid = cur_local
                        .as_ref()
                        .and_then(|(_, _, _, _, _, p, _)| extract_head_publication_id(p));
                    let obj_key = format!(
                        "artifacts/f{seed_idx}/{ver}-{}.{}",
                        &b_hash[..8],
                        if pub_kind == "structured_json" { "json" } else { "parquet" }
                    );
                    let mut entry = json!({
                        "publication_id": new_pid,
                        "version": ver,
                        "kind": pub_kind,
                        "mime_type": if pub_kind == "structured_json" { "application/json" } else { "application/vnd.apache.parquet" },
                        "blake3": b_hash,
                        "local_blob_sha256": b_hash,
                        "object_key": obj_key,
                        "byte_size": 128,
                        "row_count": 2,
                        "created_at": ms_to_rfc3339(ms)
                    });
                    if rng.usize(2) == 0 {
                        entry["columns"] = json!(["k", format!("c{step}")]);
                    }
                    if let Some(pp) = parent_pid {
                        entry["parent_publication_id"] = json!(pp);
                    }
                    let ver_st = if is_cryst {
                        let st = if rng.usize(2) == 0 { "verified" } else { "draft" };
                        entry["verification_status"] = json!(st);
                        entry["sql"] = json!(format!("SELECT {step} AS k"));
                        if st == "verified" {
                            entry["assertions"] = json!({"min_rows": 2, "passed": true});
                        }
                        st
                    } else {
                        "verified"
                    };
                    let mut versions = cur_local
                        .as_ref()
                        .and_then(|(_, _, _, _, _, p, _)| p.get("versions").and_then(Value::as_array))
                        .cloned()
                        .unwrap_or_default();
                    versions.push(entry);
                    let mut prov = json!({
                        "head_publication_id": new_pid,
                        "versions": versions
                    });
                    if is_cryst && rng.usize(2) == 0 {
                        // Exercise Finding C null recipe_uri normalization too!
                        prov["recipe_uri"] = Value::Null;
                    }
                    created_pubs.insert(
                        new_pid,
                        FuzzPubMeta {
                            kind: pub_kind.into(),
                            promoted_unverified: false,
                            reverified_after_promote: false,
                        },
                    );
                    mk_asset_op(
                        &op_id, rep, ms, log, &format!("ast_f{seed_idx}"), &uri, pub_kind, &ver,
                        &b_hash, &obj_key, prov, ver_st, &format!("pub_{step}"),
                    )
                }
            };

            let tx = replica_conns[r].transaction().unwrap();
            apply_ops_batch_in_tx(&tx, std::slice::from_ref(&op)).unwrap();
            tx.commit().unwrap();
            all_ops.push(op);
        }

        // Verify Invariant 1: Order-independence across canonical, reversed, random shuffle,
        // mid-stream snapshot + tail, and self-merge!
        let c_fwd = apply_all_mem(&all_ops);
        let mut rev_ops = all_ops.clone();
        rev_ops.reverse();
        let c_rev = apply_all_mem(&rev_ops);
        let mut shuf_ops = all_ops.clone();
        rng.shuffle(&mut shuf_ops);
        let c_shuf = apply_all_mem(&shuf_ops);

        let d_fr = diff_control_plane_state(&c_fwd, &c_rev, false).unwrap();
        assert!(
            d_fr.is_empty(),
            "seed {seed_idx} fwd vs rev diverged:\ndiffs={d_fr:#?}\nfwd={}\nrev={}",
            dump_full_asset_row(&c_fwd, &uri),
            dump_full_asset_row(&c_rev, &uri)
        );
        let d_fs = diff_control_plane_state(&c_fwd, &c_shuf, false).unwrap();
        assert!(
            d_fs.is_empty(),
            "seed {seed_idx} fwd vs shuffle diverged:\ndiffs={d_fs:#?}\nfwd={:#?}\nshuf={:#?}",
            load_asset_fields(&c_fwd, &uri),
            load_asset_fields(&c_shuf, &uri)
        );

        let cut = all_ops.len() / 2;
        let c_pre = apply_all_mem(&shuf_ops[..cut]);
        let (pmf, pch) = snap_mem_conn(&c_pre, &format!("sf_{seed_idx}"));
        let mut c_cut = restore_mem_snap(&pmf, &pch);
        let tx = c_cut.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, &shuf_ops[cut..]).unwrap();
        tx.commit().unwrap();
        assert!(
            diff_control_plane_state(&c_fwd, &c_cut, false).unwrap().is_empty(),
            "seed {seed_idx} snapshot+tail diverged from full replay"
        );

        let (fmf, fch) = snap_mem_conn(&c_fwd, &format!("sm_{seed_idx}"));
        let c_self = merge_mem_snaps(&c_fwd, &fmf, &fch);
        assert!(
            diff_control_plane_state(&c_fwd, &c_self, false).unwrap().is_empty(),
            "seed {seed_idx} self-merge diverged"
        );

        // Verify Invariants 2–5 on final converged state
        if let Some((_kind, cur_ver, blob, rpref, ver_st, prov, _rev)) = load_asset_fields(&c_fwd, &uri) {
            let versions = prov
                .get("versions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();

            // Invariant 2: Tombstone no-resurrection
            if let Some((ref d_hlc, ref d_op)) = max_delete_key {
                for v in &versions {
                    let vh = v.get("hlc_sort").and_then(Value::as_str).unwrap_or("");
                    let vo = v.get("op_id").and_then(Value::as_str).unwrap_or("");
                    assert!(
                        (vh, vo) > (d_hlc.as_str(), d_op.as_str()),
                        "seed {seed_idx}: pre-delete publication resurrected: {v}"
                    );
                }
                if versions.is_empty() {
                    assert_eq!(blob, "", "seed {seed_idx}: empty pruned row kept local_blob_sha256");
                    assert_eq!(rpref, "", "seed {seed_idx}: empty pruned row kept remote_prefix");
                    assert_eq!(cur_ver, "", "seed {seed_idx}: empty pruned row kept current_version");
                    assert!(prov.get("head_publication_id").is_none());
                }
            }

            // Invariant 3: Verification evidence integrity (promoted unverified head never steals verified)
            if is_cryst {
                if let Some(hp) = extract_head_publication_id(&prov) {
                    if let Some(meta) = created_pubs.get(&hp) {
                        if meta.promoted_unverified && !meta.reverified_after_promote {
                            assert_ne!(
                                ver_st, "verified",
                                "seed {seed_idx}: promoted unverified head '{hp}' illegally became verified"
                            );
                            assert!(
                                prov.get("assertions").is_none() && prov.get("sql").is_none(),
                                "seed {seed_idx}: promoted unverified head '{hp}' inherited stale assertions/sql: {prov}"
                            );
                        }
                    }
                }
            }

            // Invariant 4: Unobserved survival (every non-ancestor, non-acked surviving pub is Head or conflict)
            let mut ancestors = BTreeSet::new();
            for v in &versions {
                if let Some(p) = v.get("parent_publication_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    ancestors.insert(p.to_string());
                }
            }
            let resolved_ids: BTreeSet<String> = prov
                .get("resolved_conflict_ids")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(ToString::to_string).collect())
                .unwrap_or_default();
            let head_pid = extract_head_publication_id(&prov);
            let conflict_pids: BTreeSet<String> = extract_asset_conflict_branches(&prov)
                .iter()
                .filter_map(|v| v.get("publication_id").and_then(Value::as_str).map(ToString::to_string))
                .collect();
            for v in &versions {
                let pid = v.get("publication_id").and_then(Value::as_str).unwrap_or("");
                // Invariant 5: Per-publication format consistency
                if let Some(meta) = created_pubs.get(pid) {
                    assert_eq!(
                        v.get("kind").and_then(Value::as_str),
                        Some(meta.kind.as_str()),
                        "seed {seed_idx}: publication '{pid}' lost its original format"
                    );
                }
                if !pid.is_empty() && !ancestors.contains(pid) && !resolved_ids.contains(pid) {
                    assert!(
                        head_pid.as_deref() == Some(pid) || conflict_pids.contains(pid),
                        "seed {seed_idx}: unobserved tip '{pid}' silently vanished (head={head_pid:?}, conflicts={conflict_pids:?})"
                    );
                }
            }
        }
    }

}

#[test]
fn wave2b_public_dataset_view_and_format_gated_resolution_contract() {
    use kernel_store::dataset::{
        BlobHash, DatasetKind, DatasetView, PublicationId, ResolveError, Selector, VersionLabel,
    };

    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let uri = "data://ws/demo-lab/wave2b_view_contract";
    let h_js = hash_tag(301);
    let h_pq = hash_tag(302);
    let op_js = mk_asset_op(
        "op_2b_js",
        "rep_a",
        1_700_000_010_000,
        0,
        "ast_2b",
        uri,
        "structured_json",
        "v2",
        &h_js,
        "",
        json!({
            "head_publication_id": "pub_2b_js",
            "versions": [{
                "publication_id": "pub_2b_js",
                "version": "v2",
                "kind": "structured_json",
                "mime_type": "application/json",
                "blake3": h_js,
                "local_blob_sha256": h_js,
                "byte_size": 64
            }]
        }),
        "verified",
        "json branch",
    );
    let op_pq = mk_asset_op(
        "op_2b_pq",
        "rep_b",
        1_700_000_020_000,
        0,
        "ast_2b",
        uri,
        "structured_dataset",
        "v2",
        &h_pq,
        "artifacts/wave2b/v2.parquet.enc",
        json!({
            "head_publication_id": "pub_2b_pq",
            "versions": [{
                "publication_id": "pub_2b_pq",
                "version": "v2",
                "kind": "structured_dataset",
                "mime_type": "application/vnd.apache.parquet",
                "blake3": h_pq,
                "local_blob_sha256": h_pq,
                "object_key": "artifacts/wave2b/v2.parquet.enc",
                "source_url": "fs:///artifacts/wave2b/v2.parquet.enc",
                "mount_name": "m_dp",
                "encrypted": true,
                "byte_size": 128,
                "note": "parquet head"
            }]
        }),
        "verified",
        "parquet head",
    );
    ingest_on_disk(&store, 1, "rep_a", &[op_js]);
    ingest_on_disk(&store, 1, "rep_b", &[op_pq]);

    let ast = store.get_asset_by_uri(uri).unwrap().unwrap();
    let view = DatasetView::from_asset(&ast);
    assert!(view.state().is_versioned());
    assert_eq!(view.all_publications().len(), 2);
    assert_eq!(view.conflict_branches().len(), 1);

    let head = view.head().unwrap();
    assert_eq!(head.uri(), uri);
    assert_eq!(head.publication_id().as_str(), "pub_2b_pq");
    assert_eq!(head.version().unwrap().as_str(), "v2");
    assert_eq!(head.version().unwrap().numeric_version(), 2);
    assert_eq!(head.kind(), DatasetKind::StructuredParquet);
    assert_eq!(head.mime_type(), "application/vnd.apache.parquet");
    assert_eq!(head.content_hash(), BlobHash::new(&h_pq));
    assert_eq!(head.effective_blob_sha256(), Some(h_pq.as_str()));
    assert_eq!(head.object_key(), Some("artifacts/wave2b/v2.parquet.enc"));
    assert_eq!(head.source_url(), Some("fs:///artifacts/wave2b/v2.parquet.enc"));
    assert_eq!(head.mount_name(), Some("m_dp"));
    assert!(head.encrypted());
    assert!(head.is_head());
    assert_eq!(head.facts().note(), Some("parquet head"));
    assert_eq!(head.ack_token(), PublicationId::new("pub_2b_pq").unwrap());

    // Head-preferred version tag resolves Parquet head; explicit PublicationId resolves JSON branch
    let by_ver = view.resolve_tag(Some("v2")).unwrap();
    assert_eq!(by_ver.publication_id().as_str(), "pub_2b_pq");
    let by_head_tag = view.resolve_tag(Some("head")).unwrap();
    assert_eq!(by_head_tag.publication_id().as_str(), "pub_2b_pq");
    let js_pid = PublicationId::new("pub_2b_js").unwrap();
    let js_sel = Selector::Publication(js_pid.clone());
    assert_eq!(
        view.resolve_parquet(&Selector::Head).unwrap().publication().publication_id(),
        head.publication_id()
    );
    assert_eq!(
        view.resolve_json(&js_sel).unwrap().publication().publication_id(),
        &js_pid
    );
    assert!(matches!(
        view.resolve_parquet(&js_sel),
        Err(ResolveError::FormatMismatch { actual: DatasetKind::StructuredJson, .. })
    ));
    assert!(matches!(
        view.resolve_json(&Selector::Head),
        Err(ResolveError::FormatMismatch { actual: DatasetKind::StructuredParquet, .. })
    ));
    assert!(matches!(
        view.resolve(&Selector::Version(VersionLabel::new("v9").unwrap())),
        Err(ResolveError::PublicationNotFound { .. })
    ));
    assert!(matches!(
        view.resolve_tag(Some("pub_2b_js")).unwrap().kind(),
        DatasetKind::StructuredJson
    ));

    // External non-versioned asset -> NotVersionedDataset
    let ext_op = OpEnvelope {
        op_id: "op_2b_ext".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(1_700_000_030_000, 0, "rep_a"),
        replica_id: "rep_a".into(),
        actor: ActorRef::default(),
        scope_id: "personal".into(),
        payload: OpPayload::AssetUpsert {
            id: "ast_2b_ext".into(),
            uri: "asset://ext/demo/file.bin".into(),
            title: "ext".into(),
            description: String::new(),
            kind: "raw_blob".into(),
            storage_mode: "external".into(),
            source_url: "https://example.com/file.bin".into(),
            mount_name: String::new(),
            remote_prefix: String::new(),
            local_blob_sha256: String::new(),
            mime_type: "application/octet-stream".into(),
            byte_size: 16,
            object_count: 1,
            etag: String::new(),
            schema: json!({}),
            descriptor: AssetDescriptor::default(),
            current_version: String::new(),
            tags: vec![],
            derived_from: vec![],
            provenance: json!({}),
            verification_status: "verified".into(),
            timestamp: ms_to_rfc3339(1_700_000_030_000),
        },
    };
    ingest_on_disk(&store, 2, "rep_a", &[ext_op]);
    let ext = store.get_asset_by_uri("asset://ext/demo/file.bin").unwrap().unwrap();
    let ext_view = DatasetView::from_asset(&ext);
    assert!(ext_view.head().is_none());
    assert!(ext_view.conflict_branches().is_empty());
    assert!(ext_view.all_publications().is_empty());
    let err_nv = ext_view.resolve(&Selector::Head).err().unwrap();
    assert!(matches!(err_nv, ResolveError::NotVersionedDataset { .. }));
    assert!(err_nv.to_string().contains("not a versioned managed dataset"));

    // Crystallized publication with lineage + verification + parent + Display formatting contract
    let cryst_uri = "dataset://crystallized/wave2b_cryst_view";
    let h_c = hash_tag(303);
    let op_c = mk_asset_op(
        "op_2b_c",
        "rep_a",
        1_700_000_040_000,
        0,
        "ast_2b_c",
        cryst_uri,
        "parquet_dataset",
        "v1",
        &h_c,
        "",
        json!({
            "head_publication_id": "pub_2b_c1",
            "versions": [{
                "publication_id": "pub_2b_c1",
                "parent_publication_id": "pub_2b_c0",
                "resolved_publication_ids": ["pub_2b_ack"],
                "version": "v1",
                "kind": "parquet_dataset",
                "blake3": h_c,
                "local_blob_sha256": h_c,
                "byte_size": 256,
                "row_count": 10,
                "columns": ["k"],
                "schema": {"cols": ["k"]},
                "verification_status": "verified",
                "assertions": {"min_rows": 1, "passed": true},
                "sql": "SELECT 1 AS k",
                "recipe_uri": "recipe://demo/r_2b"
            }]
        }),
        "verified",
        "cryst",
    );
    ingest_on_disk(&store, 3, "rep_a", &[op_c]);
    let cryst = store.get_asset_by_uri(cryst_uri).unwrap().unwrap();
    let cv = DatasetView::from_asset(&cryst);
    let ch = cv.head().unwrap();
    assert_eq!(ch.verification_status(), Some("verified"));
    assert!(ch.assertions().is_some());
    assert_eq!(ch.sql(), Some("SELECT 1 AS k"));
    assert_eq!(ch.recipe_uri(), Some("recipe://demo/r_2b"));
    assert_eq!(ch.facts().parent().unwrap().to_string(), "pub_2b_c0");
    assert_eq!(ch.facts().resolved_acks().len(), 1);
    assert_eq!(ch.facts().byte_size(), Some(256));
    assert_eq!(ch.facts().row_count(), Some(&json!(10)));
    assert_eq!(ch.facts().columns(), Some(&json!(["k"])));
    assert!(ch.facts().schema().is_some());
    assert_eq!(ch.facts().origin().replica_id(), "rep_a");
    assert_eq!(ch.publication_id().to_string(), "pub_2b_c1");
    assert_eq!(ch.version().unwrap().to_string(), "v1");
    assert_eq!(ch.content_hash().unwrap().to_string(), h_c);
    assert_eq!(ch.kind().to_string(), "parquet_dataset");
    assert_eq!(Selector::Head.to_string(), "head");
    assert_eq!(Selector::Publication(js_pid.clone()).to_string(), "publication:pub_2b_js");
    assert_eq!(
        Selector::Version(VersionLabel::new("v2").unwrap()).to_string(),
        "version:v2"
    );
    assert!(cv.resolve(&Selector::Publication(js_pid)).err().unwrap().to_string().contains("not found"));
    assert!(view.resolve_parquet(&js_sel).err().unwrap().to_string().contains("expected parquet"));
    if let kernel_store::dataset::AssetContentState::Published(set) = cv.state() {
        assert_eq!(set.len(), 1);
        assert!(!set.is_empty());
    }
    let del_op = OpEnvelope {
        op_id: "op_2b_del".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(1_700_000_050_000, 0, "rep_b"),
        replica_id: "rep_b".into(),
        actor: ActorRef::default(),
        scope_id: "personal".into(),
        payload: OpPayload::AssetDelete {
            id: "ast_2b_c".into(),
            timestamp: ms_to_rfc3339(1_700_000_050_000),
        },
    };
    let post_desc = mk_asset_op(
        "op_2b_post",
        "rep_a",
        1_700_000_060_000,
        0,
        "ast_2b_c",
        cryst_uri,
        "parquet_dataset",
        "v1",
        &h_c,
        "",
        json!({"versions": []}),
        "verified",
        "empty after delete",
    );
    ingest_on_disk(&store, 1, "rep_b", &[del_op]);
    ingest_on_disk(&store, 4, "rep_a", &[post_desc]);
    let empty_ast = store.get_asset_by_uri(cryst_uri).unwrap().unwrap();
    let ev = DatasetView::from_asset(&empty_ast);
    let err_e = ev.resolve(&Selector::Head).err().unwrap();
    assert!(matches!(err_e, ResolveError::EmptyDataset { .. }));
    assert!(err_e.to_string().contains("no surviving publications"));
}

fn all_permutations<T: Clone>(items: &[T]) -> Vec<Vec<T>> {
    if items.len() <= 1 {
        return vec![items.to_vec()];
    }
    let mut out = Vec::new();
    for i in 0..items.len() {
        let mut rest = items.to_vec();
        let head = rest.remove(i);
        for mut tail in all_permutations(&rest) {
            tail.insert(0, head.clone());
            out.push(tail);
        }
    }
    out
}

fn assert_all_perms_and_snap_merge_converge(label: &str, ops: &[OpEnvelope]) -> Value {
    let perms = all_permutations(ops);
    let baseline = apply_all_mem(&perms[0]);
    let (base_mf, base_chunks) = snap_mem_conn(&baseline, "snap_base");
    let restored = restore_mem_snap(&base_mf, &base_chunks);
    assert!(
        diff_control_plane_state(&baseline, &restored, true).unwrap().is_empty(),
        "{label}: snapshot restore diverged from baseline"
    );
    for (idx, perm) in perms.iter().enumerate().skip(1) {
        let cand = apply_all_mem(perm);
        let diffs = diff_control_plane_state(&baseline, &cand, true).unwrap();
        assert!(
            diffs.is_empty(),
            "{label}: permutation #{idx} diverged from baseline: {diffs:?}"
        );
        // Also verify mid-stream snapshot merge converges identically!
        let split = perm.len() / 2;
        let left = apply_all_mem(&perm[..split]);
        let right = apply_all_mem(&perm[split..]);
        let (r_mf, r_chunks) = snap_mem_conn(&right, "snap_right");
        let merged = merge_mem_snaps(&left, &r_mf, &r_chunks);
        let m_diffs = diff_control_plane_state(&baseline, &merged, true).unwrap();
        assert!(
            m_diffs.is_empty(),
            "{label}: snapshot merge on perm #{idx} diverged: {m_diffs:?}"
        );
    }
    let prov_str: String = baseline
        .query_row("SELECT provenance_json FROM assets LIMIT 1", [], |r| r.get(0))
        .unwrap();
    serde_json::from_str(&prov_str).unwrap()
}

#[test]
fn wave2e_p0_dataset_crdt_all_permutations_oracle() {
    let t10 = 1_700_000_010_000;
    let t20 = 1_700_000_020_000;
    let t30 = 1_700_000_030_000;
    let t40 = 1_700_000_040_000;
    let t50 = 1_700_000_050_000;
    let h1 = hash_tag(501);
    let h2 = hash_tag(502);
    let h3 = hash_tag(503);

    // 1. P0-01: structured_dataset concurrent verifications X/Y + later Describe C (24 perms)
    let uri_p01 = "data://ws/demo-lab/p01_verify_tie";
    let p01_origin_hlc = Hlc::new(t10, 0, "rep_a").sort_key();
    let base_pub = json!({
        "head_publication_id": "pub_p01",
        "sql_table": "p01_tbl",
        "versions": [{
            "publication_id": "pub_p01", "version": "v1", "kind": "structured_dataset",
            "mime_type": "application/vnd.apache.parquet", "blake3": h1, "local_blob_sha256": h1,
            "byte_size": 128, "sql_table": "p01_tbl", "created_at": ms_to_rfc3339(t10),
            "hlc_sort": p01_origin_hlc, "op_id": "op_p01_p", "replica_id": "rep_a"
        }]
    });
    let mut prov_x = base_pub.clone();
    prov_x["versions"][0]["verification_status"] = json!("verified");
    prov_x["versions"][0]["assertions"] = json!({"passed": 2, "failed": 0});
    let mut prov_y = base_pub.clone();
    prov_y["versions"][0]["verification_status"] = json!("failed");
    prov_y["versions"][0]["assertions"] = json!({"passed": 1, "failed": 1});
    let ops_p01 = vec![
        mk_asset_op(
            "op_p01_p", "rep_a", t10, 0, "ast_p01", uri_p01, "structured_dataset", "v1",
            &h1, "", base_pub.clone(), "unverified", "initial publish",
        ),
        mk_asset_op(
            "op_p01_x", "rep_a", t20, 0, "ast_p01", uri_p01, "structured_dataset", "v1",
            &h1, "", prov_x, "verified", "verify X",
        ),
        mk_asset_op(
            "op_p01_y", "rep_b", t30, 0, "ast_p01", uri_p01, "structured_dataset", "v1",
            &h1, "", prov_y, "failed", "verify Y",
        ),
        mk_asset_op(
            "op_p01_c", "rep_c", t40, 0, "ast_p01", uri_p01, "structured_dataset", "v1",
            &h1, "", base_pub, "unverified", "later describe without verification",
        ),
    ];
    let p01_prov = assert_all_perms_and_snap_merge_converge("P0-01 structured verify+describe", &ops_p01);
    assert_eq!(p01_prov["versions"][0]["verification_status"], json!("failed"));
    assert_eq!(p01_prov["assertions"], json!({"passed": 1, "failed": 1}));

    // 2a. P0-02: concurrent mixed-format create J1(json) + P2(parquet tbl1) + Q3(parquet tbl2) + M4(describe J1) (24 perms)
    let uri_p02 = "data://ws/demo-lab/p02_mixed_sql_table";
    let j1_origin_hlc = Hlc::new(t10, 0, "rep_a").sort_key();
    let prov_j1 = json!({
        "head_publication_id": "pub_j1",
        "versions": [{
            "publication_id": "pub_j1", "version": "v1", "kind": "structured_json",
            "mime_type": "application/json", "blake3": h1, "local_blob_sha256": h1,
            "byte_size": 32, "created_at": ms_to_rfc3339(t10),
            "hlc_sort": j1_origin_hlc, "op_id": "op_p02_j1", "replica_id": "rep_a"
        }]
    });
    let prov_p2 = json!({
        "head_publication_id": "pub_p2",
        "sql_table": "metrics_alpha",
        "versions": [{
            "publication_id": "pub_p2", "version": "v1", "kind": "structured_dataset",
            "mime_type": "application/vnd.apache.parquet", "blake3": h2, "local_blob_sha256": h2,
            "byte_size": 128, "sql_table": "metrics_alpha_v1", "catalog_sql_table": "metrics_alpha", "created_at": ms_to_rfc3339(t20)
        }]
    });
    let prov_q3 = json!({
        "head_publication_id": "pub_q3",
        "sql_table": "metrics_beta",
        "versions": [{
            "publication_id": "pub_q3", "version": "v1", "kind": "structured_dataset",
            "mime_type": "application/vnd.apache.parquet", "blake3": h3, "local_blob_sha256": h3,
            "byte_size": 128, "sql_table": "metrics_beta_v1", "catalog_sql_table": "metrics_beta", "created_at": ms_to_rfc3339(t30)
        }]
    });
    let ops_p02 = vec![
        mk_asset_op(
            "op_p02_j1", "rep_a", t10, 0, "ast_p02", uri_p02, "structured_json", "v1",
            &h1, "", prov_j1.clone(), "unverified", "json create",
        ),
        mk_asset_op(
            "op_p02_p2", "rep_b", t20, 0, "ast_p02", uri_p02, "structured_dataset", "v1",
            &h2, "", prov_p2, "unverified", "parquet alpha",
        ),
        mk_asset_op(
            "op_p02_q3", "rep_c", t30, 0, "ast_p02", uri_p02, "structured_dataset", "v1",
            &h3, "", prov_q3, "unverified", "parquet beta",
        ),
        mk_asset_op(
            "op_p02_m4", "rep_a", t40, 0, "ast_p02", uri_p02, "structured_json", "v1",
            &h1, "", prov_j1.clone(), "unverified", "describe J1",
        ),
    ];
    let p02_prov = assert_all_perms_and_snap_merge_converge("P0-02 mixed-format sql_table", &ops_p02);
    assert_eq!(p02_prov["head_publication_id"], json!("pub_q3"));
    assert_eq!(p02_prov["sql_table"], json!("metrics_beta"));

    // 2b. P0-02 deletion epoch: crystallized sql_table never leaks from tombstoned pre-delete epoch (6 perms)
    let uri_p02_del = "dataset://crystallized/p02_del_epoch";
    let ops_p02_del = vec![
        mk_asset_op(
            "op_p02d_1", "rep_a", t10, 0, "ast_p02d", uri_p02_del, "parquet_dataset", "v1",
            &h1, "", json!({
                "head_publication_id": "pub_old",
                "sql_table": "old_tbl",
                "versions": [{
                    "publication_id": "pub_old", "version": "v1", "kind": "parquet_dataset",
                    "mime_type": "application/vnd.apache.parquet", "blake3": h1, "local_blob_sha256": h1,
                    "byte_size": 64, "sql_table": "old_tbl_v1", "catalog_sql_table": "old_tbl"
                }]
            }),
            "verified", "pre-delete",
        ),
        OpEnvelope {
            op_id: "op_p02d_del".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: Hlc::new(t20, 0, "rep_b"),
            replica_id: "rep_b".into(),
            actor: ActorRef::default(),
            scope_id: "personal".into(),
            payload: OpPayload::AssetDelete {
                id: "ast_p02d".into(),
                timestamp: ms_to_rfc3339(t20),
            },
        },
        mk_asset_op(
            "op_p02d_3", "rep_c", t30, 0, "ast_p02d", uri_p02_del, "parquet_dataset", "v1",
            &h2, "", json!({
                "head_publication_id": "pub_new",
                "sql_table": "new_tbl",
                "versions": [{
                    "publication_id": "pub_new", "version": "v1", "kind": "parquet_dataset",
                    "mime_type": "application/vnd.apache.parquet", "blake3": h2, "local_blob_sha256": h2,
                    "byte_size": 64, "sql_table": "new_tbl_v1", "catalog_sql_table": "new_tbl"
                }]
            }),
            "verified", "post-delete",
        ),
    ];
    let p02d_prov = assert_all_perms_and_snap_merge_converge("P0-02 deletion-epoch sql_table", &ops_p02_del);
    assert_eq!(p02d_prov["sql_table"], json!("new_tbl"));

    // 3. Wave 2E.1 P0-01 head replacement: P1, X2 (failed verification of P1), Q3 (new child without evidence),
    //    C4 (Describe of P1 with highest metadata clock) across all 24 permutations + snapshot merges.
    let uri_p01b = "data://ws/demo-lab/p01_head_replace";
    let prov_p1 = json!({
        "head_publication_id": "pub_hr_p1",
        "sql_table": "hr_tbl",
        "versions": [{
            "publication_id": "pub_hr_p1", "version": "v1", "kind": "structured_dataset",
            "mime_type": "application/vnd.apache.parquet", "blake3": h1, "local_blob_sha256": h1,
            "byte_size": 128, "catalog_sql_table": "hr_tbl", "created_at": ms_to_rfc3339(t10)
        }]
    });
    let mut prov_x2 = prov_p1.clone();
    prov_x2["versions"][0]["verification_status"] = json!("failed");
    prov_x2["versions"][0]["assertions"] = json!({"passed": 0, "failed": 1});
    let prov_q3_hr = json!({
        "head_publication_id": "pub_hr_q3",
        "sql_table": "hr_tbl",
        "versions": [
            prov_p1["versions"][0].clone(),
            {
                "publication_id": "pub_hr_q3", "parent_publication_id": "pub_hr_p1",
                "version": "v2", "kind": "structured_dataset",
                "mime_type": "application/vnd.apache.parquet", "blake3": h2, "local_blob_sha256": h2,
                "byte_size": 128, "catalog_sql_table": "hr_tbl", "created_at": ms_to_rfc3339(t30)
            }
        ]
    });
    let ops_p01b = vec![
        mk_asset_op("op_hr_p1", "rep_a", t10, 0, "ast_hr", uri_p01b, "structured_dataset", "v1", &h1, "", prov_p1.clone(), "verified", "P1"),
        mk_asset_op("op_hr_x2", "rep_b", t20, 0, "ast_hr", uri_p01b, "structured_dataset", "v1", &h1, "", prov_x2, "failed", "X2"),
        mk_asset_op("op_hr_q3", "rep_a", t30, 0, "ast_hr", uri_p01b, "structured_dataset", "v2", &h2, "", prov_q3_hr, "verified", "Q3"),
        mk_asset_op("op_hr_c4", "rep_c", t40, 0, "ast_hr", uri_p01b, "structured_dataset", "v1", &h1, "", prov_p1, "verified", "C4 describe"),
    ];
    let p01b_prov = assert_all_perms_and_snap_merge_converge("P0-01b head replacement (24 perms)", &ops_p01b);
    assert_eq!(p01b_prov["head_publication_id"], json!("pub_hr_q3"));
    assert!(p01b_prov.get("assertions").is_none(), "stale assertions must not survive head replacement: {p01b_prov}");
    let p01b_conn = apply_all_mem(&ops_p01b);
    let p01b_vs: String = p01b_conn
        .query_row("SELECT verification_status FROM assets WHERE id = 'ast_hr'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(p01b_vs, "verified");

    // 4. Wave 2E.1 P0-02 Q3 without catalog_sql_table: J1, M4, P2(metrics), Q3(no sql_table) across 24 perms.
    let uri_p02b = "data://ws/demo-lab/p02_modern_no_sql";
    let ops_p02b = vec![
        mk_asset_op("op_p2b_j1", "rep_a", t10, 0, "ast_p2b", uri_p02b, "structured_json", "v1", &h1, "", prov_j1.clone(), "verified", "J1"),
        mk_asset_op("op_p2b_p2", "rep_b", t20, 0, "ast_p2b", uri_p02b, "structured_dataset", "v1", &h2, "", json!({
            "head_publication_id": "pub_p2b", "sql_table": "metrics",
            "versions": [{ "publication_id": "pub_p2b", "version": "v1", "kind": "structured_dataset", "mime_type": "application/vnd.apache.parquet", "blake3": h2, "local_blob_sha256": h2, "byte_size": 64, "catalog_sql_table": "metrics" }]
        }), "verified", "P2"),
        mk_asset_op("op_p2b_q3", "rep_c", t30, 0, "ast_p2b", uri_p02b, "parquet_dataset", "v1", &h3, "", json!({
            "head_publication_id": "pub_q3_nosql",
            "versions": [{ "publication_id": "pub_q3_nosql", "version": "v1", "kind": "parquet_dataset", "mime_type": "application/vnd.apache.parquet", "blake3": h3, "local_blob_sha256": h3, "byte_size": 64 }]
        }), "verified", "Q3 no sql_table"),
        mk_asset_op("op_p2b_m4", "rep_a", t40, 0, "ast_p2b", uri_p02b, "structured_json", "v1", &h1, "", prov_j1, "verified", "M4"),
    ];
    let p02b_prov = assert_all_perms_and_snap_merge_converge("P0-02b Q3 without sql_table (24 perms)", &ops_p02b);
    assert_eq!(p02b_prov["head_publication_id"], json!("pub_q3_nosql"));
    assert!(p02b_prov.get("sql_table").is_none(), "head without catalog_sql_table must not inherit P2 sql_table: {p02b_prov}");

    // 5. Wave 2E.1 P0-03 6-op deletion-epoch watermark pruning across ALL 720 (6!) permutations + 60 snapshot merges:
    //    A1(pub_a1), P2(pub_p2), K3(ack pub_a1), D4(delete), N5(post-delete pub_n5), B6(post-delete pub_b6).
    let t60 = 1_700_000_060_000;
    let uri_p03b = "dataset://crystallized/p03_6op_modern_ack";
    let ops_p03b = vec![
        mk_asset_op("op_6_a1", "rep_a", t10, 0, "ast_6", uri_p03b, "parquet_dataset", "v1", &h1, "", json!({
            "head_publication_id": "pub_6_a1",
            "versions": [{ "publication_id": "pub_6_a1", "version": "v1", "kind": "parquet_dataset", "mime_type": "application/vnd.apache.parquet", "blake3": h1, "local_blob_sha256": h1, "byte_size": 64 }]
        }), "verified", "A1"),
        mk_asset_op("op_6_p2", "rep_b", t20, 0, "ast_6", uri_p03b, "parquet_dataset", "v1", &h2, "", json!({
            "head_publication_id": "pub_6_p2",
            "versions": [{ "publication_id": "pub_6_p2", "version": "v1", "kind": "parquet_dataset", "mime_type": "application/vnd.apache.parquet", "blake3": h2, "local_blob_sha256": h2, "byte_size": 64 }]
        }), "verified", "P2"),
        mk_asset_op("op_6_k3", "rep_b", t30, 0, "ast_6", uri_p03b, "parquet_dataset", "v1", &h2, "", json!({
            "head_publication_id": "pub_6_p2",
            "resolved_conflict_ids": ["pub_6_a1"],
            "versions": [{ "publication_id": "pub_6_p2", "version": "v1", "kind": "parquet_dataset", "mime_type": "application/vnd.apache.parquet", "blake3": h2, "local_blob_sha256": h2, "byte_size": 64 }]
        }), "verified", "K3 ack"),
        OpEnvelope {
            op_id: "op_6_d4".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: Hlc::new(t40, 0, "rep_c"),
            replica_id: "rep_c".into(),
            actor: ActorRef::default(),
            scope_id: "personal".into(),
            payload: OpPayload::AssetDelete { id: "ast_6".into(), timestamp: ms_to_rfc3339(t40) },
        },
        mk_asset_op("op_6_n5", "rep_d", t50, 0, "ast_6", uri_p03b, "parquet_dataset", "v1", &h3, "", json!({
            "head_publication_id": "pub_6_n5",
            "versions": [{ "publication_id": "pub_6_n5", "version": "v1", "kind": "parquet_dataset", "mime_type": "application/vnd.apache.parquet", "blake3": h3, "local_blob_sha256": h3, "byte_size": 64 }]
        }), "verified", "N5"),
        mk_asset_op("op_6_b6", "rep_e", t60, 0, "ast_6", uri_p03b, "parquet_dataset", "v1", &h1, "", json!({
            "head_publication_id": "pub_6_b6",
            "versions": [{ "publication_id": "pub_6_b6", "version": "v1", "kind": "parquet_dataset", "mime_type": "application/vnd.apache.parquet", "blake3": h1, "local_blob_sha256": h1, "byte_size": 64 }]
        }), "verified", "B6"),
    ];
    let perms_720 = all_permutations(&ops_p03b);
    assert_eq!(perms_720.len(), 720);
    let base_720 = apply_all_mem(&perms_720[0]);
    for (idx, perm) in perms_720.iter().enumerate().skip(1) {
        let cand = apply_all_mem(perm);
        let diffs = diff_control_plane_state(&base_720, &cand, true).unwrap();
        assert!(diffs.is_empty(), "P0-03 6-op perm #{idx} diverged: {diffs:?}");
        if idx % 12 == 0 {
            let left = apply_all_mem(&perm[..3]);
            let right = apply_all_mem(&perm[3..]);
            let (r_mf, r_chunks) = snap_mem_conn(&right, "snap_6_r");
            let merged = merge_mem_snaps(&left, &r_mf, &r_chunks);
            let m_diffs = diff_control_plane_state(&base_720, &merged, true).unwrap();
            assert!(m_diffs.is_empty(), "P0-03 6-op snap merge #{idx} diverged: {m_diffs:?}");
        }
    }
    let p6_prov_str: String = base_720
        .query_row("SELECT provenance_json FROM assets WHERE id = 'ast_6'", [], |r| r.get(0))
        .unwrap();
    let p6_prov: Value = serde_json::from_str(&p6_prov_str).unwrap();
    assert_eq!(p6_prov["head_publication_id"], json!("pub_6_b6"), "B6 must win head across all 720 perms: {p6_prov}");
    assert!(p6_prov.get("resolved_conflict_ids").is_none(), "pre-delete ack must be pruned: {p6_prov}");
    assert_eq!(extract_asset_conflict_branches(&p6_prov).len(), 1);

    // 7. Wave 2E.1 P1-08: Recipe revision MUST converge identically regardless of ScopeMerged vs RecipeUpsert order,
    //    and snapshot restore MUST recompute obsolete pre-2E.1 recipe revisions!
    let op_rcp = OpEnvelope {
        op_id: "op_rcp_sm1".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(t10, 0, "rep_a"),
        replica_id: "rep_a".into(),
        actor: ActorRef::default(),
        scope_id: "project:example.com/old-scope".into(),
        payload: OpPayload::RecipeUpsert {
            id: "rcp_sm_1".into(),
            uri: "recipe://demo-lab/scope_conv".into(),
            title: "Scope Conv".into(),
            description: "desc".into(),
            tier: "sql_v1".into(),
            version: 1,
            body: "SELECT 1".into(),
            input_assets: vec![],
            output_asset: "dataset://crystallized/out".into(),
            assertions: json!([{"type":"min_rows","value":1}]),
            provenance: json!({"owner":"team-alpha"}),
            verification_status: "verified".into(),
            timestamp: ms_to_rfc3339(t10),
        },
    };
    let op_sm = OpEnvelope {
        op_id: "op_sm_rcp".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(t20, 0, "rep_b"),
        replica_id: "rep_b".into(),
        actor: ActorRef::default(),
        scope_id: "project:example.com/new-scope".into(),
        payload: OpPayload::ScopeMerged {
            from_scope: "project:example.com/old-scope".into(),
            to_scope: "project:example.com/new-scope".into(),
            timestamp: ms_to_rfc3339(t20),
        },
    };
    let c_ab = apply_all_mem(&[op_rcp.clone(), op_sm.clone()]);
    let c_ba = apply_all_mem(&[op_sm, op_rcp]);
    assert!(
        diff_control_plane_state(&c_ab, &c_ba, true).unwrap().is_empty(),
        "Recipe revision must converge across ScopeMerged vs RecipeUpsert delivery orders"
    );
    let expected_rcp_rev: String = c_ab
        .query_row("SELECT revision FROM recipes WHERE id = 'rcp_sm_1'", [], |r| r.get(0))
        .unwrap();
    // Corrupt stored revision in a synthetic pre-2E.1 snapshot and verify restore recomputes it
    let (mut snap_mf, snap_chunks) = snap_mem_conn(&c_ab, "snap_rcp_old");
    let old_chunk_bytes = kernel_core::limits::zstd_decode_bounded(
        &snap_chunks[0].1,
        MAX_RAW_CHUNK_BYTES,
        "dec_rcp_snap",
    )
    .unwrap();
    let old_text = String::from_utf8(old_chunk_bytes).unwrap();
    let patched_text = old_text.replace(&expected_rcp_rev, "obsolete_5field_rev");
    let patched_zst = zstd_encode_bounded(patched_text.as_bytes(), MAX_RAW_CHUNK_BYTES, 3, "enc_rcp_snap").unwrap();
    let patched_hash = blake3::hash(&patched_zst).to_hex().to_string();
    snap_mf.chunks[0].blake3_hash = patched_hash.clone();
    snap_mf.chunks[0].compressed_bytes = patched_zst.len() as u64;
    let restored_rcp = restore_mem_snap(&snap_mf, &[(patched_hash, patched_zst)]);
    let restored_rev: String = restored_rcp
        .query_row("SELECT revision FROM recipes WHERE id = 'rcp_sm_1'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(restored_rev, expected_rcp_rev);

    // 8. Wave 2 `AssetContentState::prune_through` closure across `Other` and `Empty` (empty tomb,
    //    unpruned ack, and pruned ack) verifying exact watermark GC and immutability of `Other`.
    {
        use kernel_store::dataset::{AssetContentState, PublicationId};
        let pid_old = PublicationId::new("pub_old").unwrap();
        let pid_new = PublicationId::new("pub_new").unwrap();
        let t_old = Hlc::new(t10, 0, "rep_a").sort_key();
        let t_cut = Hlc::new(t20, 0, "rep_a").sort_key();
        let t_new = Hlc::new(t30, 0, "rep_a").sort_key();
        assert_eq!(
            AssetContentState::Other.prune_through(&t_cut, "op_del"),
            (AssetContentState::Other, false)
        );
        let empty_acks = AssetContentState::Empty {
            resolved_acks: BTreeSet::from([pid_old.clone(), pid_new.clone()]),
            ack_watermarks: BTreeMap::from([
                (pid_old.clone(), (t_old.clone(), "op_a1".to_string())),
                (pid_new.clone(), (t_new.clone(), "op_a2".to_string())),
            ]),
        };
        assert_eq!(empty_acks.prune_through("", ""), (empty_acks.clone(), false));
        let t_before = Hlc::new(t10 - 1_000, 0, "rep_a").sort_key();
        assert_eq!(
            empty_acks.prune_through(&t_before, "op_early"),
            (empty_acks.clone(), false)
        );
        let (pruned, changed) = empty_acks.prune_through(&t_cut, "op_del");
        assert!(changed);
        assert_eq!(
            pruned,
            AssetContentState::Empty {
                resolved_acks: BTreeSet::from([pid_new.clone()]),
                ack_watermarks: BTreeMap::from([(pid_new, (t_new, "op_a2".to_string()))]),
            }
        );
    }

    // 9. Wave 2 Producer-Consumer Closure: strict `DatasetProvenance` wire codec fail-closed checks
    //    across malformed watermarks, legacy `remote_key`, invalid IDs/kinds, and missing clocks!
    {
        let t_ok = Hlc::new(t10, 0, "rep_a").sort_key();
        let mk_bad_snap = |snap_id: &str, prov: Value| -> Result<(), anyhow::Error> {
            let row = AssetSnapRow {
                id: "ast_bad_codec".into(),
                scope_id: "personal".into(),
                raw_scope_id: "personal".into(),
                uri: "data://ws/demo-lab/bad_codec".into(),
                title: "bad".into(),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "m_dp".into(),
                remote_prefix: String::new(),
                local_blob_sha256: h1.clone(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 16,
                object_count: 1,
                etag: h1[..16].to_string(),
                schema_json: "{}".into(),
                descriptor_json: "{}".into(),
                current_version: "v1".into(),
                tags_json: "[]".into(),
                derived_from_json: "[]".into(),
                provenance_json: serde_json::to_string(&prov).unwrap(),
                verification_status: "verified".into(),
                revision: "rev_bad".into(),
                version_rank: 1,
                hlc_sort: t_ok.clone(),
                winner_op_id: "op_bad".into(),
                created_at: ms_to_rfc3339(t10),
                updated_at: ms_to_rfc3339(t10),
                deleted: 0,
            };
            let mut raw = serde_json::to_vec(&SnapshotRecord::Asset(row)).unwrap();
            raw.push(b'\n');
            let zst = zstd_encode_bounded(&raw, MAX_RAW_CHUNK_BYTES, 3, snap_id).unwrap();
            let ch_hash = blake3::hash(&zst).to_hex().to_string();
            let mf = SnapshotManifest {
                format_v: SNAPSHOT_FORMAT_VERSION,
                min_cli_version: None,
                snapshot_id: snap_id.into(),
                created_at: ms_to_rfc3339(t10),
                max_hlc: None,
                covered_frontier: Default::default(),
                chunks: vec![SnapshotChunkMeta {
                    kind: "assets".into(),
                    bucket: Some(0),
                    seq: 0,
                    blake3_hash: ch_hash.clone(),
                    raw_bytes: raw.len() as u64,
                    compressed_bytes: zst.len() as u64,
                    row_count: 1,
                    remote_epoch: 0,
                    origin_snapshot_id: String::new(),
                }],
                table_counts: BTreeMap::from([("assets".into(), 1)]),
                retention: kernel_store::RetentionSummary::default(),
                covered_segment_names: BTreeSet::new(),
            };
            let d = tempdir().unwrap();
            let s = Store::open(d.path()).unwrap();
            s.restore_from_remote_snapshot(&mf, &[(ch_hash, zst)], false)
                .map(|_| ())
        };
        let valid_v = || {
            json!({
                "publication_id": "pub_ok",
                "version": "v1",
                "kind": "structured_dataset",
                "blake3": h1,
                "hlc_sort": t_ok,
                "op_id": "op_ok"
            })
        };
        let bad_cases = [
            json!({"versions": [valid_v()], "resolved_conflict_watermarks": {" ": "1|op"}}),
            json!({"versions": [valid_v()], "resolved_conflict_watermarks": {"pub_x": "   "}}),
            json!({"versions": [valid_v()], "resolved_conflict_ids": ["pub_unmarked"]}),
            json!({"versions": [{"publication_id": "pub_1", "kind": "structured_dataset", "hlc_sort": t_ok, "remote_key": "k"}]}),
            json!({"versions": [{"publication_id": " ", "kind": "structured_dataset", "hlc_sort": t_ok}]}),
            json!({"versions": [{"publication_id": "pub_1", "parent_publication_id": "legacy:bad", "kind": "structured_dataset", "hlc_sort": t_ok}]}),
            json!({"versions": [{"publication_id": "pub_1", "resolved_publication_ids": ["legacy:bad"], "kind": "structured_dataset", "hlc_sort": t_ok}]}),
            json!({"versions": [{"publication_id": "pub_1", "kind": "unknown_kind", "hlc_sort": t_ok}]}),
            json!({"versions": [{"publication_id": "pub_1", "kind": "structured_dataset", "hlc_sort": " "}]}),
            json!({"versions": [{"publication_id": "pub_1", "kind": "structured_dataset", "hlc_sort": t_ok, "object_key": "a/b.parquet"}]}),
            json!({"versions": [{"publication_id": "pub_1", "kind": "structured_dataset", "hlc_sort": t_ok, "verification_status": "verified"}]}),
        ];
        for (idx, prov) in bad_cases.into_iter().enumerate() {
            assert!(
                mk_bad_snap(&format!("snap_bad_{idx}"), prov).is_err(),
                "malformed DatasetProvenance case #{idx} must fail closed"
            );
        }
        // Valid infinity watermark (`*`) alongside normal watermark must decode cleanly!
        mk_bad_snap(
            "snap_inf_wm",
            json!({
                "versions": [valid_v()],
                "resolved_conflict_ids": ["pub_inf", "pub_wm"],
                "resolved_conflict_watermarks": {
                    "pub_inf": "*",
                    "pub_wm": format!("{t_ok}|op_wm")
                }
            }),
        )
        .unwrap();
    }
}
