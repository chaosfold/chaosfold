use super::snapshot_divergent_seed::{seed_local_divergent_store, seed_remote_divergent_store};
use kernel_core::scope::ScopeFilter;
use kernel_store::{
    SnapshotManager, Store,
};
use serde_json::json;
use std::fs;
use tempfile::tempdir;


#[test]
fn divergent_snapshot_merge_covers_all_21_variants_same_slug_fk_purged_transcripts_and_no_double_replay() {
    let local_dir = tempdir().unwrap();
    let remote_dir = tempdir().unwrap();
    let local_store = Store::open(local_dir.path()).unwrap();
    let remote_store = Store::open(remote_dir.path()).unwrap();

    let now = chrono::Utc::now();
    let ts_old = (now - chrono::Duration::hours(2)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let ts_new = (now - chrono::Duration::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);

    seed_remote_divergent_store(&remote_store, &ts_old, &ts_new);
    seed_local_divergent_store(&local_store, &remote_store, &ts_old, &ts_new);

    // Seal remote WAL and save a copy of its sealed segment bytes before remote compaction prunes it.
    let rem_seg = remote_store.seal_wal().unwrap().unwrap();
    let rem_seg_name = rem_seg.file_name().unwrap().to_os_string();
    let rem_seg_bytes = fs::read(&rem_seg).unwrap();
    let rem_rep = remote_store.replica().replica_id;

    let (remote_manifest, _) = remote_store.compact_local(30, true).unwrap();
    let remote_chunks: Vec<(String, Vec<u8>)> = remote_manifest
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(
                    &remote_dir.path().join("store"),
                    &c.blake3_hash,
                ))
                .unwrap(),
            )
        })
        .collect();

    local_store.seal_wal().unwrap();
    let (local_manifest, _) = local_store.compact_local(30, true).unwrap();

    // Place remote's sealed segment on local disk AFTER local compaction so build_shadow_merge_db
    // sees it on disk and proves it does NOT double-replay segments already covered by remote_manifest!
    let local_copy_dir = local_dir.path().join("store/ops").join(&rem_rep);
    fs::create_dir_all(&local_copy_dir).unwrap();
    fs::write(local_copy_dir.join(&rem_seg_name), &rem_seg_bytes).unwrap();

    let merge_rep = local_store
        .merge_remote_snapshot(&remote_manifest, &remote_chunks, &local_manifest, true)
        .unwrap();
    // Remote's sealed segment on local disk was already in remote_manifest.covered_frontier -> 0 tail segments replayed!
    assert_eq!(merge_rep.tail_segments_replayed, 0);

    // Verify every single merged invariant!
    assert_eq!(
        local_store.get_workstream_by_id_or_slug("shared-slug-local-wins").unwrap().unwrap().title,
        "Newer Local WS"
    );
    let refs_a = local_store.list_workstream_refs("ws_loc_slug_a").unwrap();
    assert_eq!(refs_a.len(), 2);
    let shared_ref = local_store
        .get_workstream_ref("ws_loc_slug_a", "shared.md")
        .unwrap()
        .unwrap();
    assert_eq!(shared_ref.content_md, "Newer local ref");
    assert!(local_store
        .get_workstream_ref("ws_loc_slug_a", "remote-only.md")
        .unwrap()
        .is_some());

    assert_eq!(
        local_store.get_workstream_by_id_or_slug("shared-slug-remote-wins").unwrap().unwrap().title,
        "Newer Remote WS"
    );
    let refs_b = local_store.list_workstream_refs("ws_loc_lose").unwrap();
    assert_eq!(refs_b.len(), 2);

    assert_eq!(local_store.get_todo("tod_merge").unwrap().unwrap().title, "Newer Local Todo");
    let merged_mem = local_store.get_memory("merge.mem").unwrap().unwrap();
    assert_eq!(merged_mem.id, "mem_merge_aaa"); // deterministic lexicographic convergence!
    assert_eq!(merged_mem.title, "Newer Local Mem");
    assert!(merged_mem.aliases.contains(&"loc_alias".to_string()));
    assert!(merged_mem.aliases.contains(&"rem_alias".to_string()));

    assert_eq!(
        local_store.get_learning("lrn_merge").unwrap().unwrap().status,
        "promoted"
    );
    assert!(
        local_store
            .list_learnings(None, 50)
            .unwrap()
            .iter()
            .all(|l| l.id != "lrn_merge_loc"),
        "merged duplicate learning row must be deduplicated"
    );
    assert_eq!(
        local_store
            .get_learning("lrn_merge_loc")
            .unwrap()
            .unwrap()
            .id,
        "lrn_merge"
    );
    assert_eq!(
        local_store.get_recipe_by_id_or_uri("view://shared/m/rcp").unwrap().unwrap().title,
        "Newer Local Recipe"
    );
    assert_eq!(
        local_store.get_eval_case("CASE-MERGE").unwrap().unwrap().status,
        "verified"
    );
    let traces = local_store.list_recall_traces(50).unwrap();
    let trc = traces.iter().find(|t| t.trace_id == "trc_merge").unwrap();
    assert_eq!(trc.outcome, "helpful");
    let props = local_store
        .list_reflection_proposals(None, 50, &ScopeFilter::All)
        .unwrap();
    assert_eq!(
        props.iter().find(|p| p.id == "prp_merge").unwrap().status,
        "applied"
    );
    let dreams = local_store.list_dream_runs(20).unwrap();
    assert_eq!(
        dreams.iter().find(|d| d.run_id == "drm_merge").unwrap().status,
        "completed"
    );
    assert_eq!(
        local_store.get_daily_note("2026-02-12").unwrap().unwrap().headline,
        "Newer local headline"
    );
    // Purged sessions NEVER resurrect in either direction!
    let s_loc = local_store
        .get_transcript_session("ses_purged_local")
        .unwrap()
        .unwrap();
    assert!(s_loc.purged);
    assert_eq!(s_loc.turn_count, 0);
    let s_rem = local_store
        .get_transcript_session("ses_purged_remote")
        .unwrap()
        .unwrap();
    assert!(s_rem.purged);
    assert_eq!(s_rem.turn_count, 0);
    assert!(local_store.read_transcript_turns("ses_purged_remote", 0, 50).unwrap().is_empty());

    assert!(local_store.doctor_verify().unwrap().ok);

    // Also test symmetric reverse merge (remote_store merges local's newer merged snapshot over its older rows)
    // so BOTH (local_newer > remote_older) AND (remote_newer > local_older) branches are exercised for every entity!
    let merged_manifest = local_store.latest_local_snapshot().unwrap().unwrap();
    let merged_chunks: Vec<(String, Vec<u8>)> = merged_manifest
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(
                    &local_dir.path().join("store"),
                    &c.blake3_hash,
                ))
                .unwrap(),
            )
        })
        .collect();
    remote_store
        .merge_remote_snapshot(&merged_manifest, &merged_chunks, &remote_manifest, true)
        .unwrap();
    assert_eq!(
        remote_store.get_workstream_by_id_or_slug("shared-slug-local-wins").unwrap().unwrap().title,
        "Newer Local WS"
    );
    assert_eq!(
        remote_store.get_recipe_by_id_or_uri("view://shared/m/rcp").unwrap().unwrap().title,
        "Newer Local Recipe"
    );
    assert_eq!(
        remote_store.get_eval_case("CASE-MERGE").unwrap().unwrap().status,
        "verified"
    );
    assert!(remote_store.get_transcript_session("ses_purged_local").unwrap().unwrap().purged);
    assert!(remote_store.doctor_verify().unwrap().ok);

    // Exercise default_empty_json_obj serde default for legacy DreamRunSnapRow lacking session_watermarks_json
    let legacy_drm: kernel_store::snapshot::DreamRunSnapRow = serde_json::from_value(json!({
        "run_id": "drm_legacy",
        "mode": "host_agent",
        "status": "completed",
        "executor": "host",
        "started_at": ts_old
    }))
    .unwrap();
    assert_eq!(legacy_drm.session_watermarks_json, "{}");
}

