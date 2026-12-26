use kernel_core::ops::ActorRef;
use kernel_store::{SnapshotManager, Store};
use std::fs;
use std::path::Path;
use tempfile::tempdir;

fn write_demo_transcript(path: &Path, text: &str) {
    fs::write(
        path,
        format!(
            "{{\"role\":\"user\",\"content\":\"{}\",\"timestamp\":\"2026-02-12T10:00:00Z\"}}\n\
             {{\"role\":\"assistant\",\"content\":\"Acknowledged {}\",\"timestamp\":\"2026-02-12T10:00:05Z\"}}\n",
            text, text
        ),
    )
    .unwrap();
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap().flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_recursive(&from, &to);
        } else {
            fs::copy(&from, &to).unwrap();
        }
    }
}

fn count_zst_files(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".jsonl.zst"))
        .count()
}

#[test]
fn p1_09_snapshot_restore_merge_and_cold_rebuild_clean_purged_blobs_safely() {
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    let dir_c = tempdir().unwrap();

    // Replica A ingests two sessions: one to be purged in snapshot, plus a colliding sibling pair
    // (`ses:alpha` and `ses/alpha` both sanitize to `ses_alpha`) where only `ses:alpha` is purged.
    let store_a = Store::open(dir_a.path()).unwrap();
    let tx_main = dir_a.path().join("main.jsonl");
    let tx_col_purge = dir_a.path().join("col_purge.jsonl");
    let tx_col_keep = dir_a.path().join("col_keep.jsonl");
    write_demo_transcript(&tx_main, "Main session to purge");
    write_demo_transcript(&tx_col_purge, "Colliding purged session");
    write_demo_transcript(&tx_col_keep, "Colliding live session");

    for (path, sid) in [
        (&tx_main, "ses_purge_snap"),
        (&tx_col_purge, "ses:alpha"),
        (&tx_col_keep, "ses/alpha"),
    ] {
        store_a
            .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: path, host_hint: "generic", session_id_override: Some(sid), workstream_id: None, cwd: "/Users/dev/demo-lab", repo_root: "/Users/dev/demo-lab", actor: ActorRef::default() })
            .unwrap();
    }
    let seg_a = store_a.seal_wal().unwrap().unwrap();
    let chunks_a = store_a.list_transcript_chunks_for_sync().unwrap();
    let main_blob_rel = chunks_a
        .iter()
        .find(|c| c.session_id == "ses_purge_snap")
        .unwrap()
        .blob_rel_path
        .clone();
    let col_purge_blob_rel = chunks_a
        .iter()
        .find(|c| c.session_id == "ses:alpha")
        .unwrap()
        .blob_rel_path
        .clone();
    let col_keep_blob_rel = chunks_a
        .iter()
        .find(|c| c.session_id == "ses/alpha")
        .unwrap()
        .blob_rel_path
        .clone();

    // Clone A's store state to C before purging so we can test restore_from_remote_snapshot too.
    copy_dir_recursive(&dir_a.path().join("store"), &dir_c.path().join("store"));
    let store_c = Store::open(dir_c.path()).unwrap();

    // Compact A locally so A has a local_manifest to merge against B's remote snapshot.
    let (local_manifest_a, _) = store_a.compact_local(30, false).unwrap();

    // Replica B ingests A's segment, purges `ses_purge_snap` + `ses:alpha`, and compacts to snapshot.
    let store_b = Store::open(dir_b.path()).unwrap();
    let b_seg = store_b
        .store_dir()
        .join("ops")
        .join(seg_a.parent().unwrap().file_name().unwrap())
        .join(seg_a.file_name().unwrap());
    fs::create_dir_all(b_seg.parent().unwrap()).unwrap();
    fs::copy(&seg_a, &b_seg).unwrap();
    store_b.ingest_remote_segments(&[b_seg]).unwrap();
    store_b
        .purge_transcript_session("ses_purge_snap", ActorRef::default())
        .unwrap();
    store_b
        .purge_transcript_session("ses:alpha", ActorRef::default())
        .unwrap();
    let (remote_manifest_b, _) = store_b.compact_local(30, false).unwrap();
    let chunk_files: Vec<(String, Vec<u8>)> = remote_manifest_b
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(store_b.store_dir(), &c.blake3_hash)).unwrap(),
            )
        })
        .collect();
    assert!(!chunk_files.is_empty());

    // 1. Corrupt snapshot failure MUST NOT delete A's local blobs before swap succeeds.
    let mut bad_chunks = chunk_files.clone();
    bad_chunks[0].1 = b"corrupt-zstd-payload".to_vec();
    assert!(store_a
        .merge_remote_snapshot(&remote_manifest_b, &bad_chunks, &local_manifest_a, false)
        .is_err());
    assert!(store_a.data_store_dir().join(&main_blob_rel).is_file());
    assert!(store_a.data_store_dir().join(&col_purge_blob_rel).is_file());
    assert!(store_a.data_store_dir().join(&col_keep_blob_rel).is_file());

    // 2. Successful merge_remote_snapshot removes purged blobs post-swap AND preserves colliding live sibling!
    store_a
        .merge_remote_snapshot(&remote_manifest_b, &chunk_files, &local_manifest_a, false)
        .unwrap();
    assert!(
        !store_a.data_store_dir().join(&main_blob_rel).exists(),
        "purged session blob must be removed after merge_remote_snapshot"
    );
    assert!(
        !store_a.data_store_dir().join(&col_purge_blob_rel).exists(),
        "colliding purged session blob must be removed via prev_conn lookup"
    );
    assert!(
        store_a.data_store_dir().join(&col_keep_blob_rel).is_file(),
        "colliding live sibling blob must NOT be deleted"
    );
    assert!(store_a.doctor_verify().unwrap().ok);

    // 3. Successful restore_from_remote_snapshot removes purged blobs post-swap AND preserves colliding live sibling!
    store_c
        .restore_from_remote_snapshot(&remote_manifest_b, &chunk_files, false)
        .unwrap();
    assert!(!store_c.data_store_dir().join(&main_blob_rel).exists());
    assert!(!store_c.data_store_dir().join(&col_purge_blob_rel).exists());
    assert!(store_c.data_store_dir().join(&col_keep_blob_rel).is_file());
    assert!(store_c.doctor_verify().unwrap().ok);

    // 4. Cold cache-wipe snapshot rebuild in open.rs also cleans up stale blobs for purged sessions!
    let stale_dir = store_c
        .data_store_dir()
        .join("blobs")
        .join("transcripts")
        .join("ses_purge_snap");
    fs::create_dir_all(&stale_dir).unwrap();
    fs::write(stale_dir.join("stale_orphan.jsonl.zst"), b"stale").unwrap();
    assert_eq!(count_zst_files(&stale_dir), 1);

    let index_db = dir_c.path().join("cache").join("index.db");
    drop(store_c);
    fs::remove_file(&index_db).unwrap();
    let reopened_c = Store::open(dir_c.path()).unwrap();
    assert_eq!(
        count_zst_files(&stale_dir),
        0,
        "cold snapshot rebuild must purge stray blobs for purged sessions"
    );
    assert!(reopened_c.data_store_dir().join(&col_keep_blob_rel).is_file());
    assert!(reopened_c.doctor_verify().unwrap().ok);
}
