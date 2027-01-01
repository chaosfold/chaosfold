mod activation_tests;
mod alias_union_and_legacy_snap_tests;
mod all_tables_convergence_matrix_tests;
mod apply_conflicts_tests;
mod apply_merge_tests;
mod apply_tests;
mod snapshot_conflict_and_purge_tests;
mod post_commit_seal_and_cursor_tests;
mod purged_blob_rebuild_tests;
mod todo_order_and_memory_revision_tests;
mod convergence_harness;
mod convergence_permutation_tests;
mod daily_tests;
mod graph_tests;
mod model_based_convergence_fuzz_tests;
mod open_rebuild_recovery_fault_tests;
mod oplog_tests;
mod perf_and_replay_contracts;
mod replica_convergence_tests;
mod replica_tests;
mod entity_three_op_convergence_tests;
mod markdown_three_way_convergence_tests;
mod fast_start_and_activation_idempotency_tests;
mod three_op_permutation_oracle_tests;
mod snapshot_budget_and_replay_tests;
mod memory_override_commutativity_tests;
mod causal_dag_reference_oracles_tests;
mod persistence_budget_and_migration_oracles_tests;
mod snapshot_divergent_seed;
mod snapshot_divergent_tests;
mod snapshot_occ_asset_tests;
mod snapshot_restore_tests;
mod snapshot_retention_tests;
mod snapshot_tests;
mod store_assets_cache_tests;
mod store_delta_scopes_tests;
mod store_graph_daily_tests;
mod store_queries_tests;
mod store_tables_guards_tests;
mod store_tests;
mod telemetry_store_tests;
mod tokenizer_tests;
mod transcript_delta_tests;
mod transcript_ingest_tests;
mod transcript_tests;
mod vault_import_tests;
mod vault_skills_tests;
mod vault_tests;
mod schema_migration_and_seal_rotation_tests;
mod cursor_recovery_and_security_reload_tests;
mod hlc_bounds_and_asset_lookup_tests;
mod dataset_conflict_convergence_tests;
mod entity_tombstone_convergence_tests;
mod dataset_crdt_oracle_fuzz_tests;
mod dataset_command_contract_tests;
mod w1_convergence_and_aliases_tests;
mod w5_vault_graph_transcript_tests;
mod warm_cache_upgrade_migration_tests;
mod wave_a_upgrade_compat_tests;
mod wave_b_commit_outcomes_tests;
mod wave_d_golden_baseline_and_failure_tests;

pub(crate) fn open_ro_index(store: &kernel_store::Store) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open_with_flags(
        store.cache_dir().join("index.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .expect("open read-only index.db");
    conn.execute_batch("PRAGMA busy_timeout = 5000; PRAGMA query_only = ON;")
        .expect("configure read-only index.db");
    conn
}
