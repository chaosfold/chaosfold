use kernel_core::branding::SQLITE_SCHEMA_VERSION;
use rusqlite::Connection;

/// Single semantic authority for unreviewed Learning Inbox statuses across Dream, Start Hook,
/// Workstream pending corrections, filter-based archive, and snapshot compaction retention.
pub(crate) const UNREVIEWED_LEARNING_STATUS_SQL: &str = "status IN ('inbox', 'new')";
pub(crate) const REVIEWED_LEARNING_STATUS_SQL: &str = "status NOT IN ('inbox', 'new')";

pub const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS meta_state (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS applied_ops (
    op_id          TEXT PRIMARY KEY,
    hlc_ms         INTEGER NOT NULL,
    hlc_log        INTEGER NOT NULL,
    replica_id     TEXT NOT NULL,
    applied_at     TEXT NOT NULL,
    payload_digest TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS workstreams (
    id                  TEXT PRIMARY KEY,
    scope_id            TEXT NOT NULL DEFAULT 'personal',
    raw_scope_id        TEXT NOT NULL DEFAULT 'personal',
    slug                TEXT NOT NULL UNIQUE,
    title               TEXT NOT NULL,
    status              TEXT NOT NULL DEFAULT 'active',
    goal                TEXT NOT NULL DEFAULT '',
    current_state       TEXT NOT NULL DEFAULT '',
    cautions_json       TEXT NOT NULL DEFAULT '[]',
    decisions_json      TEXT NOT NULL DEFAULT '[]',
    blockers_json       TEXT NOT NULL DEFAULT '[]',
    open_questions_json TEXT NOT NULL DEFAULT '[]',
    next_steps_json     TEXT NOT NULL DEFAULT '[]',
    touched_files_json  TEXT NOT NULL DEFAULT '[]',
    provenance_json     TEXT NOT NULL DEFAULT '{}',
    repo_refs_json      TEXT NOT NULL DEFAULT '[]',
    canvas_layout_json  TEXT NOT NULL DEFAULT '{}',
    revision            TEXT NOT NULL,
    hlc_sort            TEXT NOT NULL,
    winner_op_id        TEXT NOT NULL DEFAULT '',
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL,
    deleted             INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS workstream_id_aliases (
    alias_id     TEXT PRIMARY KEY,
    canonical_id TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS workstream_refs (
    id            TEXT PRIMARY KEY,
    workstream_id TEXT NOT NULL,
    name          TEXT NOT NULL,
    description   TEXT NOT NULL DEFAULT '',
    kind          TEXT NOT NULL DEFAULT 'reference',
    content_md    TEXT NOT NULL,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    hlc_sort      TEXT NOT NULL DEFAULT '',
    winner_op_id  TEXT NOT NULL DEFAULT '',
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL,
    UNIQUE(workstream_id, name)
);

CREATE VIRTUAL TABLE IF NOT EXISTS workstreams_fts USING fts5(
    workstream_id UNINDEXED,
    slug_tok,
    title_tok,
    goal_tok,
    structured_tok,
    state_tok,
    tokenize = 'unicode61 remove_diacritics 2 tokenchars ''._-/:'''
);

CREATE VIRTUAL TABLE IF NOT EXISTS workstream_refs_fts USING fts5(
    ref_id UNINDEXED,
    workstream_id UNINDEXED,
    name_tok,
    desc_tok,
    body_tok,
    tokenize = 'unicode61 remove_diacritics 2 tokenchars ''._-/:'''
);

CREATE TABLE IF NOT EXISTS todos (
    id             TEXT PRIMARY KEY,
    scope_id       TEXT NOT NULL DEFAULT 'personal',
    raw_scope_id   TEXT NOT NULL DEFAULT 'personal',
    workstream_id  TEXT,
    title          TEXT NOT NULL,
    description    TEXT NOT NULL DEFAULT '',
    status         TEXT NOT NULL DEFAULT 'inbox',
    priority       INTEGER NOT NULL DEFAULT 2,
    due_at         TEXT,
    source         TEXT NOT NULL DEFAULT 'user',
    blocker_reason TEXT NOT NULL DEFAULT '',
    tags_json      TEXT NOT NULL DEFAULT '[]',
    attachments_json TEXT NOT NULL DEFAULT '[]',
    revision       TEXT NOT NULL,
    hlc_sort       TEXT NOT NULL,
    winner_op_id   TEXT NOT NULL DEFAULT '',
    created_at     TEXT NOT NULL,
    updated_at     TEXT NOT NULL,
    deleted        INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_todos_status_prio ON todos(deleted, status, priority, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_todos_ws ON todos(workstream_id, status);

CREATE TABLE IF NOT EXISTS memories (
    id                     TEXT PRIMARY KEY,
    scope_id               TEXT NOT NULL DEFAULT 'personal',
    raw_scope_id           TEXT NOT NULL DEFAULT 'personal',
    key                    TEXT NOT NULL UNIQUE,
    name                   TEXT NOT NULL,
    title                  TEXT NOT NULL,
    layer                  TEXT NOT NULL DEFAULT 'detailed',
    status                 TEXT NOT NULL DEFAULT 'active',
    is_init                INTEGER NOT NULL DEFAULT 0,
    freshness_profile      TEXT NOT NULL DEFAULT 'workflow',
    description            TEXT NOT NULL DEFAULT '',
    body                   TEXT NOT NULL DEFAULT '',
    pattern_key            TEXT NOT NULL DEFAULT '',
    component              TEXT NOT NULL DEFAULT '',
    kind                   TEXT NOT NULL DEFAULT '',
    stage                  TEXT NOT NULL DEFAULT '',
    actionability          TEXT NOT NULL DEFAULT '',
    recurrence_count       INTEGER NOT NULL DEFAULT 1,
    last_updated_at        TEXT NOT NULL,
    last_confirmed_at      TEXT,
    verification_status    TEXT NOT NULL DEFAULT 'verified',
    provenance_json        TEXT NOT NULL DEFAULT '{}',
    body_base_op_id        TEXT NOT NULL DEFAULT '',
    conflict_branches_json TEXT NOT NULL DEFAULT '[]',
    winner_dot             TEXT NOT NULL DEFAULT '',
    meta_hlc_sort          TEXT NOT NULL DEFAULT '',
    meta_op_id             TEXT NOT NULL DEFAULT '',
    revision               TEXT NOT NULL,
    hlc_sort               TEXT NOT NULL,
    deleted                INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_memories_pattern ON memories(pattern_key) WHERE pattern_key != '';
CREATE INDEX IF NOT EXISTS idx_memories_init ON memories(is_init, status) WHERE is_init = 1;

CREATE TABLE IF NOT EXISTS memory_content_versions (
    memory_id   TEXT NOT NULL,
    dot_op_id   TEXT NOT NULL,
    replica_id  TEXT NOT NULL,
    hlc_sort    TEXT NOT NULL,
    updated_at  TEXT NOT NULL,
    title       TEXT NOT NULL,
    description TEXT NOT NULL,
    body        TEXT NOT NULL,
    PRIMARY KEY (memory_id, dot_op_id)
);

CREATE TABLE IF NOT EXISTS memory_retired_dots (
    memory_id TEXT NOT NULL,
    dot_op_id TEXT NOT NULL,
    PRIMARY KEY (memory_id, dot_op_id)
);

CREATE TABLE IF NOT EXISTS memory_id_aliases (
    alias_id     TEXT PRIMARY KEY,
    canonical_id TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS memory_edges (
    src_id       TEXT NOT NULL,
    kind         TEXT NOT NULL,
    dst_id       TEXT NOT NULL,
    last_hlc     TEXT NOT NULL,
    winner_op_id TEXT NOT NULL DEFAULT '',
    deleted      INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (src_id, kind, dst_id)
);
CREATE INDEX IF NOT EXISTS idx_edges_dst ON memory_edges(dst_id, kind) WHERE deleted = 0;

CREATE TABLE IF NOT EXISTS memory_set_items (
    memory_id    TEXT NOT NULL,
    field        TEXT NOT NULL,
    value        TEXT NOT NULL,
    last_hlc     TEXT NOT NULL,
    winner_op_id TEXT NOT NULL DEFAULT '',
    deleted      INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (memory_id, field, value)
);
CREATE INDEX IF NOT EXISTS idx_mem_set_lookup ON memory_set_items(field, value) WHERE deleted = 0;

CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(
    memory_id UNINDEXED,
    key_tok,
    title_tok,
    pattern_tok,
    aliases_tok,
    symbols_tok,
    desc_tok,
    body_tok,
    tokenize = 'unicode61 remove_diacritics 2 tokenchars ''._-/:'''
);

CREATE TABLE IF NOT EXISTS learnings (
    id                       TEXT PRIMARY KEY,
    scope_id                 TEXT NOT NULL DEFAULT 'personal',
    raw_scope_id             TEXT NOT NULL DEFAULT 'personal',
    external_dl_id           TEXT UNIQUE,
    timestamp                TEXT NOT NULL,
    source_workstream_id     TEXT,
    source_slug              TEXT NOT NULL DEFAULT '',
    source_sections          TEXT NOT NULL DEFAULT '',
    learning_type            TEXT NOT NULL DEFAULT 'observation',
    pattern_key              TEXT NOT NULL DEFAULT '',
    summary                  TEXT NOT NULL,
    details                  TEXT NOT NULL DEFAULT '',
    why_reusable             TEXT NOT NULL DEFAULT '',
    suggested_targets_json   TEXT NOT NULL DEFAULT '[]',
    related_files_json       TEXT NOT NULL DEFAULT '[]',
    see_also                 TEXT NOT NULL DEFAULT '',
    status                   TEXT NOT NULL DEFAULT 'inbox',
    promoted_memory_ids_json TEXT NOT NULL DEFAULT '[]',
    hlc_sort                 TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_learnings_status_ts ON learnings(status, timestamp DESC);
CREATE INDEX IF NOT EXISTS idx_learnings_source_slug ON learnings(source_slug, timestamp DESC);
CREATE INDEX IF NOT EXISTS idx_learnings_source_ws ON learnings(source_workstream_id, timestamp DESC);

CREATE TABLE IF NOT EXISTS learning_id_aliases (
    alias_id     TEXT PRIMARY KEY,
    canonical_id TEXT NOT NULL
);

CREATE VIRTUAL TABLE IF NOT EXISTS learnings_fts USING fts5(
    learning_id UNINDEXED,
    dl_id_tok,
    pattern_tok,
    slug_tok,
    summary_tok,
    details_tok,
    tokenize = 'unicode61 remove_diacritics 2 tokenchars ''._-/:'''
);

CREATE TABLE IF NOT EXISTS timeline_events (
    id            TEXT PRIMARY KEY,
    scope_id      TEXT NOT NULL DEFAULT 'personal',
    raw_scope_id  TEXT NOT NULL DEFAULT 'personal',
    timestamp     TEXT NOT NULL,
    workstream_id TEXT,
    todo_id       TEXT,
    kind          TEXT NOT NULL,
    summary       TEXT NOT NULL,
    details       TEXT NOT NULL DEFAULT '',
    files_json    TEXT NOT NULL DEFAULT '[]',
    commit_sha    TEXT NOT NULL DEFAULT '',
    metadata_json TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS idx_timeline_ts ON timeline_events(timestamp DESC);
CREATE INDEX IF NOT EXISTS idx_timeline_ws ON timeline_events(workstream_id, timestamp DESC);

CREATE TABLE IF NOT EXISTS assets (
    id                  TEXT PRIMARY KEY,
    scope_id            TEXT NOT NULL DEFAULT 'personal',
    raw_scope_id        TEXT NOT NULL DEFAULT 'personal',
    uri                 TEXT NOT NULL UNIQUE,
    title               TEXT NOT NULL,
    description         TEXT NOT NULL DEFAULT '',
    kind                TEXT NOT NULL,
    storage_mode        TEXT NOT NULL,
    source_url          TEXT NOT NULL DEFAULT '',
    mount_name          TEXT NOT NULL DEFAULT '',
    remote_prefix       TEXT NOT NULL DEFAULT '',
    local_blob_sha256   TEXT NOT NULL DEFAULT '',
    mime_type           TEXT NOT NULL DEFAULT '',
    byte_size           INTEGER NOT NULL DEFAULT 0,
    object_count        INTEGER NOT NULL DEFAULT 1,
    etag                TEXT NOT NULL DEFAULT '',
    schema_json         TEXT NOT NULL DEFAULT '{}',
    descriptor_json     TEXT NOT NULL DEFAULT '{}',
    current_version     TEXT NOT NULL DEFAULT 'v1',
    tags_json           TEXT NOT NULL DEFAULT '[]',
    derived_from_json   TEXT NOT NULL DEFAULT '[]',
    provenance_json     TEXT NOT NULL DEFAULT '{}',
    verification_status TEXT NOT NULL DEFAULT 'draft',
    revision            TEXT NOT NULL,
    version_rank        INTEGER NOT NULL DEFAULT 1,
    hlc_sort            TEXT NOT NULL DEFAULT '',
    winner_op_id        TEXT NOT NULL DEFAULT '',
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL,
    deleted             INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS asset_id_aliases (
    alias_id     TEXT PRIMARY KEY,
    canonical_id TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS scope_redirects (
    from_scope   TEXT PRIMARY KEY,
    to_scope     TEXT NOT NULL,
    hlc_sort     TEXT NOT NULL,
    source_op_id TEXT NOT NULL DEFAULT '',
    updated_at   TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS entity_tombstones (
    entity_kind        TEXT NOT NULL,
    entity_id          TEXT NOT NULL,
    natural_key        TEXT NOT NULL DEFAULT '',
    hlc_sort           TEXT NOT NULL,
    source_op_id       TEXT NOT NULL DEFAULT '',
    terminal_status    TEXT NOT NULL DEFAULT 'deleted',
    pruned_through_hlc TEXT NOT NULL DEFAULT '',
    payload_json       TEXT NOT NULL DEFAULT '',
    updated_at         TEXT NOT NULL,
    PRIMARY KEY (entity_kind, entity_id)
);
CREATE INDEX IF NOT EXISTS idx_tombstones_kind_natkey ON entity_tombstones(entity_kind, natural_key);

CREATE TABLE IF NOT EXISTS recipes (
    id                  TEXT PRIMARY KEY,
    scope_id            TEXT NOT NULL DEFAULT 'personal',
    raw_scope_id        TEXT NOT NULL DEFAULT 'personal',
    uri                 TEXT NOT NULL UNIQUE,
    title               TEXT NOT NULL,
    description         TEXT NOT NULL DEFAULT '',
    tier                TEXT NOT NULL,
    version             INTEGER NOT NULL DEFAULT 1,
    body                TEXT NOT NULL,
    input_assets_json   TEXT NOT NULL DEFAULT '[]',
    output_asset        TEXT NOT NULL DEFAULT '',
    assertions_json     TEXT NOT NULL DEFAULT '[]',
    last_run_at         TEXT,
    last_run_status     TEXT NOT NULL DEFAULT 'never',
    provenance_json     TEXT NOT NULL DEFAULT '{}',
    verification_status TEXT NOT NULL DEFAULT 'draft',
    revision            TEXT NOT NULL,
    hlc_sort            TEXT NOT NULL DEFAULT '',
    winner_op_id        TEXT NOT NULL DEFAULT '',
    updated_at          TEXT NOT NULL,
    deleted             INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS eval_cases (
    id                   TEXT PRIMARY KEY,
    scope_id             TEXT NOT NULL DEFAULT 'personal',
    raw_scope_id         TEXT NOT NULL DEFAULT 'personal',
    case_id              TEXT NOT NULL UNIQUE,
    suite                TEXT NOT NULL DEFAULT 'memory-behavior',
    case_type            TEXT NOT NULL DEFAULT 'behavior',
    status               TEXT NOT NULL DEFAULT 'draft',
    description          TEXT NOT NULL,
    question             TEXT NOT NULL DEFAULT '',
    active_answer_id     TEXT NOT NULL DEFAULT '',
    current_answer_json  TEXT NOT NULL DEFAULT '{}',
    answer_history_json  TEXT NOT NULL DEFAULT '[]',
    evidence_json        TEXT NOT NULL DEFAULT '{}',
    diagnostics_json     TEXT NOT NULL DEFAULT '{}',
    tags_json            TEXT NOT NULL DEFAULT '[]',
    hlc_sort             TEXT NOT NULL DEFAULT '',
    updated_at           TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS recall_traces (
    trace_id       TEXT PRIMARY KEY,
    session_id     TEXT,
    question       TEXT NOT NULL DEFAULT '',
    steps_json     TEXT NOT NULL DEFAULT '[]',
    outcome        TEXT NOT NULL DEFAULT 'pending',
    notes          TEXT NOT NULL DEFAULT '',
    missing_target TEXT NOT NULL DEFAULT '',
    created_at     TEXT NOT NULL,
    updated_at     TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS memory_activation_stats (
    memory_key       TEXT PRIMARY KEY,
    citation_days    INTEGER NOT NULL DEFAULT 0,
    last_cited_day   TEXT NOT NULL DEFAULT '',
    cited_days_mask  INTEGER NOT NULL DEFAULT 0,
    fast_energy      REAL NOT NULL DEFAULT 0.0,
    slow_energy      REAL NOT NULL DEFAULT 0.0,
    ref_ts           TEXT NOT NULL DEFAULT '',
    last_touched_at  TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS activation_citation_days (
    raw_target TEXT NOT NULL,
    day_utc    TEXT NOT NULL,
    PRIMARY KEY (raw_target, day_utc)
);

CREATE TABLE IF NOT EXISTS activation_pulses (
    pulse_id   TEXT PRIMARY KEY,
    raw_target TEXT NOT NULL,
    ts_ms      INTEGER NOT NULL,
    fast_milli INTEGER NOT NULL,
    slow_milli INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_activation_pulses_target ON activation_pulses(raw_target);

CREATE TABLE IF NOT EXISTS activation_trace_targets (
    trace_id   TEXT NOT NULL,
    raw_target TEXT NOT NULL,
    PRIMARY KEY (trace_id, raw_target)
);
CREATE INDEX IF NOT EXISTS idx_activation_trace_targets_target
    ON activation_trace_targets(raw_target);

CREATE TABLE IF NOT EXISTS activation_trace_feedbacks (
    op_id    TEXT PRIMARY KEY,
    trace_id TEXT NOT NULL,
    outcome  TEXT NOT NULL,
    ts_ms    INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_activation_trace_feedbacks_trace
    ON activation_trace_feedbacks(trace_id);

CREATE TABLE IF NOT EXISTS reflection_proposals (
    id                       TEXT PRIMARY KEY,
    scope_id                 TEXT NOT NULL DEFAULT 'personal',
    raw_scope_id             TEXT NOT NULL DEFAULT 'personal',
    kind                     TEXT NOT NULL,
    status                   TEXT NOT NULL DEFAULT 'pending',
    title                    TEXT NOT NULL,
    rationale                TEXT NOT NULL DEFAULT '',
    target_memory_key        TEXT NOT NULL DEFAULT '',
    payload_json             TEXT NOT NULL DEFAULT '{}',
    source_trace_ids_json    TEXT NOT NULL DEFAULT '[]',
    source_learning_ids_json TEXT NOT NULL DEFAULT '[]',
    source_turn_refs_json    TEXT NOT NULL DEFAULT '[]',
    dream_run_id             TEXT,
    created_at               TEXT NOT NULL,
    resolved_at              TEXT,
    hlc_sort                 TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_reflections_status_ts ON reflection_proposals(status, created_at DESC);

CREATE TABLE IF NOT EXISTS transcript_sessions (
    session_id         TEXT PRIMARY KEY,
    scope_id           TEXT NOT NULL DEFAULT 'personal',
    raw_scope_id       TEXT NOT NULL DEFAULT 'personal',
    host               TEXT NOT NULL DEFAULT 'generic',
    cwd                TEXT NOT NULL DEFAULT '',
    repo_root          TEXT NOT NULL DEFAULT '',
    workstream_id      TEXT,
    turn_count         INTEGER NOT NULL DEFAULT 0,
    user_turn_count    INTEGER NOT NULL DEFAULT 0,
    signal_count       INTEGER NOT NULL DEFAULT 0,
    dreamed_up_to_turn INTEGER NOT NULL DEFAULT -1,
    first_ts           TEXT NOT NULL DEFAULT '',
    last_ts            TEXT NOT NULL DEFAULT '',
    purged             INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_transcript_sessions_last_ts ON transcript_sessions(purged, last_ts DESC);
CREATE INDEX IF NOT EXISTS idx_transcript_sessions_ws
    ON transcript_sessions(workstream_id, purged, last_ts DESC, session_id DESC)
    WHERE workstream_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS transcript_chunks (
    chunk_id          TEXT PRIMARY KEY,
    session_id        TEXT NOT NULL,
    blob_rel_path     TEXT NOT NULL,
    blake3_hash       TEXT NOT NULL,
    start_turn_index  INTEGER NOT NULL,
    end_turn_index    INTEGER NOT NULL,
    turn_count        INTEGER NOT NULL,
    user_turn_count   INTEGER NOT NULL DEFAULT 0,
    signal_count      INTEGER NOT NULL DEFAULT 0,
    raw_workstream_id TEXT,
    user_turn_bitmap  TEXT NOT NULL DEFAULT '',
    signal_turn_bitmap TEXT NOT NULL DEFAULT '',
    indexed_local     INTEGER NOT NULL DEFAULT 0,
    created_at        TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_transcript_chunks_session ON transcript_chunks(session_id, start_turn_index ASC);
CREATE INDEX IF NOT EXISTS idx_transcript_chunks_indexed ON transcript_chunks(indexed_local, created_at ASC);

CREATE TABLE IF NOT EXISTS transcript_remote_objects (
    destination_id  TEXT NOT NULL,
    remote_key      TEXT NOT NULL,
    session_id      TEXT NOT NULL,
    chunk_id        TEXT NOT NULL,
    blake3_hash     TEXT NOT NULL DEFAULT '',
    encrypted       INTEGER NOT NULL DEFAULT 0,
    deleted         INTEGER NOT NULL DEFAULT 0,
    state           TEXT NOT NULL DEFAULT 'intent',
    key_fingerprint TEXT NOT NULL DEFAULT '',
    updated_at      TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (destination_id, remote_key)
);
CREATE INDEX IF NOT EXISTS idx_transcript_remote_objects_session
    ON transcript_remote_objects(session_id, deleted);
CREATE INDEX IF NOT EXISTS idx_transcript_remote_objects_state
    ON transcript_remote_objects(session_id, state);
CREATE INDEX IF NOT EXISTS idx_transcript_remote_objects_dest_chunk
    ON transcript_remote_objects(destination_id, chunk_id, updated_at DESC, remote_key DESC)
    WHERE state != 'delete_confirmed';

CREATE TABLE IF NOT EXISTS transcript_turns (
    turn_id          TEXT PRIMARY KEY,
    session_id       TEXT NOT NULL,
    workstream_id    TEXT,
    host             TEXT NOT NULL,
    turn_index       INTEGER NOT NULL,
    source_seq       INTEGER NOT NULL,
    role             TEXT NOT NULL,
    phase            TEXT NOT NULL DEFAULT '',
    timestamp        TEXT NOT NULL,
    content          TEXT NOT NULL,
    tool_calls_json  TEXT NOT NULL DEFAULT '[]',
    signal_tags_json TEXT NOT NULL DEFAULT '[]',
    redacted         INTEGER NOT NULL DEFAULT 0,
    char_len         INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_transcript_turns_session_idx ON transcript_turns(session_id, turn_index ASC);
CREATE INDEX IF NOT EXISTS idx_transcript_turns_ts ON transcript_turns(timestamp DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS transcript_turns_fts USING fts5(
    turn_id UNINDEXED,
    session_id UNINDEXED,
    role UNINDEXED,
    content_tok,
    signal_tok,
    tokenize = 'unicode61 remove_diacritics 2 tokenchars ''._-/:'''
);

CREATE TABLE IF NOT EXISTS transcript_ingest_cursors (
    source_path     TEXT PRIMARY KEY,
    session_id      TEXT NOT NULL,
    host            TEXT NOT NULL,
    byte_offset     INTEGER NOT NULL DEFAULT 0,
    line_count      INTEGER NOT NULL DEFAULT 0,
    next_turn_index INTEGER NOT NULL DEFAULT 0,
    chunk_seq       INTEGER NOT NULL DEFAULT 0,
    file_size       INTEGER NOT NULL DEFAULT 0,
    prefix_hash     TEXT NOT NULL DEFAULT '',
    updated_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS dream_runs (
    run_id                TEXT PRIMARY KEY,
    scope_id              TEXT NOT NULL DEFAULT 'personal',
    raw_scope_id          TEXT NOT NULL DEFAULT 'personal',
    mode                  TEXT NOT NULL,
    status                TEXT NOT NULL,
    executor              TEXT NOT NULL,
    lease_expires_at        TEXT NOT NULL,
    sessions_covered_json   TEXT NOT NULL DEFAULT '[]',
    session_watermarks_json TEXT NOT NULL DEFAULT '{}',
    turns_scanned           INTEGER NOT NULL DEFAULT 0,
    proposals_created     INTEGER NOT NULL DEFAULT 0,
    notes                 TEXT NOT NULL DEFAULT '',
    started_at            TEXT NOT NULL,
    completed_at          TEXT
);
CREATE INDEX IF NOT EXISTS idx_dream_runs_status_ts ON dream_runs(status, started_at DESC);

CREATE TABLE IF NOT EXISTS sessions (
    session_id                  TEXT PRIMARY KEY,
    client_name                 TEXT NOT NULL DEFAULT 'unknown',
    scope_id                    TEXT NOT NULL DEFAULT 'personal',
    cwd                         TEXT NOT NULL DEFAULT '',
    repo_root                   TEXT NOT NULL DEFAULT '',
    bound_workstream_id         TEXT,
    transcript_path             TEXT NOT NULL DEFAULT '',
    touched_files_json          TEXT NOT NULL DEFAULT '[]',
    exploration_count           INTEGER NOT NULL DEFAULT 0,
    chat_turns_since_persist    INTEGER NOT NULL DEFAULT 0,
    chat_chars_since_persist    INTEGER NOT NULL DEFAULT 0,
    chat_total_turns            INTEGER NOT NULL DEFAULT 0,
    chat_nudge_cooldown_until   INTEGER NOT NULL DEFAULT 0,
    chat_transcript_byte_off    INTEGER NOT NULL DEFAULT 0,
    pending_external_hints_json TEXT NOT NULL DEFAULT '[]',
    pending_unlinked_datasets_json TEXT NOT NULL DEFAULT '[]',
    unbound_nudge_sent          INTEGER NOT NULL DEFAULT 0,
    last_reminded_touch_count   INTEGER NOT NULL DEFAULT 0,
    recalled_conceptual_keys_json TEXT NOT NULL DEFAULT '[]',
    last_persisted_at           TEXT,
    started_at                  TEXT NOT NULL,
    last_seen_at                TEXT NOT NULL,
    status                      TEXT NOT NULL DEFAULT 'active'
);

CREATE TABLE IF NOT EXISTS session_graph_state (
    session_id             TEXT PRIMARY KEY,
    read_revisions_json    TEXT NOT NULL DEFAULT '{}',
    visited_routers_json   TEXT NOT NULL DEFAULT '{}',
    self_revisions_json    TEXT NOT NULL DEFAULT '{}',
    last_watermark_at      TEXT NOT NULL DEFAULT '',
    last_prompt_at         TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS cwd_workstream_hints (
    repo_or_cwd        TEXT PRIMARY KEY,
    last_workstream_id TEXT NOT NULL,
    updated_at         TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS asset_candidates (
    path                   TEXT PRIMARY KEY,
    kind_hint              TEXT NOT NULL DEFAULT 'file',
    ext                    TEXT NOT NULL DEFAULT '',
    byte_size              INTEGER NOT NULL DEFAULT 0,
    first_seen_at          TEXT NOT NULL,
    last_seen_at           TEXT NOT NULL,
    seen_count             INTEGER NOT NULL DEFAULT 1,
    session_id             TEXT NOT NULL DEFAULT '',
    cwd                    TEXT NOT NULL DEFAULT '',
    suggested_virtual_path TEXT NOT NULL DEFAULT '',
    status                 TEXT NOT NULL DEFAULT 'pending',
    nudged_at              TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_asset_candidates_status ON asset_candidates(status, last_seen_at DESC);
CREATE INDEX IF NOT EXISTS idx_assets_scope_updated ON assets(scope_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS hydrated_cache_entries (
    cache_key        TEXT PRIMARY KEY,
    asset_id         TEXT NOT NULL DEFAULT '',
    source_url       TEXT NOT NULL DEFAULT '',
    bucket           TEXT NOT NULL DEFAULT '',
    object_key       TEXT NOT NULL DEFAULT '',
    etag             TEXT NOT NULL DEFAULT '',
    rel_path         TEXT NOT NULL,
    byte_size        INTEGER NOT NULL DEFAULT 0,
    pinned           INTEGER NOT NULL DEFAULT 0,
    created_at       TEXT NOT NULL,
    last_accessed_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_hydrated_cache_lru ON hydrated_cache_entries(pinned, last_accessed_at ASC);

CREATE TABLE IF NOT EXISTS data_plane_uploads (
    local_key   TEXT PRIMARY KEY,
    remote_key  TEXT NOT NULL,
    kind        TEXT NOT NULL,
    blake3_hash TEXT NOT NULL,
    byte_size   INTEGER NOT NULL DEFAULT 0,
    encrypted   INTEGER NOT NULL DEFAULT 0,
    uploaded_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS eval_runs (
    run_id       TEXT PRIMARY KEY,
    case_id      TEXT NOT NULL,
    scope_id     TEXT NOT NULL DEFAULT 'personal',
    raw_scope_id TEXT NOT NULL DEFAULT 'personal',
    verdict      TEXT NOT NULL,
    trace_id     TEXT NOT NULL DEFAULT '',
    summary_json TEXT NOT NULL DEFAULT '{}',
    ran_at       TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_eval_runs_case_ts ON eval_runs(case_id, ran_at DESC);

CREATE TABLE IF NOT EXISTS daily_notes (
    date            TEXT PRIMARY KEY,
    scope_id        TEXT NOT NULL DEFAULT 'personal',
    raw_scope_id    TEXT NOT NULL DEFAULT 'personal',
    headline        TEXT NOT NULL DEFAULT '',
    summary         TEXT NOT NULL DEFAULT '',
    user_notes      TEXT NOT NULL DEFAULT '',
    highlights_json TEXT NOT NULL DEFAULT '[]',
    tags_json       TEXT NOT NULL DEFAULT '[]',
    revision        TEXT NOT NULL,
    hlc_sort        TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_daily_notes_updated ON daily_notes(updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_memories_scope ON memories(scope_id, deleted, status);
CREATE INDEX IF NOT EXISTS idx_workstreams_scope ON workstreams(scope_id, deleted, status);
CREATE INDEX IF NOT EXISTS idx_todos_scope ON todos(scope_id, deleted, status);
CREATE INDEX IF NOT EXISTS idx_refs_ws_updated_name ON workstream_refs(workstream_id, updated_at DESC, name ASC);
CREATE INDEX IF NOT EXISTS idx_recall_traces_updated ON recall_traces(updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_todos_ws_updated_active ON todos(workstream_id, updated_at DESC) WHERE deleted = 0;
CREATE INDEX IF NOT EXISTS idx_memories_scope_recent ON memories(scope_id, last_updated_at DESC) WHERE deleted = 0 AND last_updated_at != '';
"#;

pub fn configure_and_init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;
         PRAGMA temp_store = MEMORY;",
    )?;
    conn.execute_batch(SCHEMA_SQL)?;
    conn.execute(
        "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('schema_version', ?1)",
        [SQLITE_SCHEMA_VERSION.to_string()],
    )?;
    Ok(())
}
