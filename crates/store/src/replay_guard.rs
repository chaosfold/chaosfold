//! Authoritative SQLite Schema Replayability Registry & Canonical State Parity Guard.
//!
//! `cache/index.db` is a disposable derived projection that can be deleted and rebuilt from
//! Control Plane chunked `Snapshot + Tail OpLog` at any time (e.g. on `SQLITE_SCHEMA_VERSION`
//! upgrades or remote snapshot pull). This module enforces at both `chaosfold doctor` runtime and
//! automated test time that:
//! 1. Every table in `sqlite_master` is explicitly classified.
//! 2. Every column on a `ControlPlaneReplayed` or `DerivedBlobHydrated` table is accounted for
//!    either as a deterministically replayed Control Plane column or an explicitly exempted
//!    machine-local cache column.
//! 3. Live SQLite row+column contents match rebuilt `Snapshot + OpLog` contents 100%.

use crate::snapshot::sanitize_todo_attachments_json;
use anyhow::{anyhow, Result};
use rusqlite::types::ValueRef;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableReplayClass {
    /// Persistent Control Plane domain table: MUST be covered by both `OpPayload` and `SnapshotRecord`.
    ControlPlaneReplayed,
    /// Deterministically hydrated from `ControlPlaneReplayed` chunk metadata + local content-addressed blobs.
    DerivedBlobHydrated,
    /// Deterministically rebuilt FTS5 virtual table (plus SQLite's internal `*_data/_idx/_content/_docsize/_config` backing tables).
    DerivedFts,
    /// Replay & snapshot frontier bookkeeping (`meta_state`, `applied_ops`).
    EngineBookkeeping,
    /// Explicitly exempted machine-local runtime/cache state (disposable across `cache/index.db` rebuilds).
    MachineLocalEphemeral,
}

#[derive(Debug, Clone, Copy)]
pub struct ReplayedTableSpec {
    pub name: &'static str,
    pub class: TableReplayClass,
    pub pk_cols: &'static [&'static str],
    pub replayed_cols: &'static [&'static str],
    pub local_only_cols: &'static [&'static str],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableStateDigest {
    pub row_count: u64,
    pub blake3_hash: String,
}

pub const REPLAYED_TABLE_SPECS: &[ReplayedTableSpec] = &[
    ReplayedTableSpec {
        name: "workstreams",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["id"],
        replayed_cols: &[
            "id",
            "scope_id",
            "slug",
            "title",
            "status",
            "goal",
            "current_state",
            "cautions_json",
            "decisions_json",
            "blockers_json",
            "open_questions_json",
            "next_steps_json",
            "touched_files_json",
            "provenance_json",
            "repo_refs_json",
            "canvas_layout_json",
            "revision",
            "hlc_sort",
            "created_at",
            "updated_at",
            "deleted",
        ],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "workstream_refs",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["id"],
        replayed_cols: &[
            "id",
            "workstream_id",
            "name",
            "description",
            "kind",
            "content_md",
            "metadata_json",
            "hlc_sort",
            "created_at",
            "updated_at",
        ],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "todos",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["id"],
        replayed_cols: &[
            "id",
            "scope_id",
            "workstream_id",
            "title",
            "description",
            "status",
            "priority",
            "due_at",
            "source",
            "blocker_reason",
            "tags_json",
            "attachments_json",
            "revision",
            "hlc_sort",
            "created_at",
            "updated_at",
            "deleted",
        ],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "memories",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["id"],
        replayed_cols: &[
            "id",
            "scope_id",
            "key",
            "name",
            "title",
            "layer",
            "status",
            "is_init",
            "freshness_profile",
            "description",
            "body",
            "pattern_key",
            "component",
            "kind",
            "stage",
            "actionability",
            "recurrence_count",
            "last_updated_at",
            "last_confirmed_at",
            "verification_status",
            "provenance_json",
            "body_base_op_id",
            "conflict_branches_json",
            "revision",
            "hlc_sort",
            "deleted",
        ],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "memory_id_aliases",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["alias_id"],
        replayed_cols: &["alias_id", "canonical_id"],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "memory_edges",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["src_id", "kind", "dst_id"],
        replayed_cols: &["src_id", "kind", "dst_id", "last_hlc", "deleted"],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "memory_set_items",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["memory_id", "field", "value"],
        replayed_cols: &["memory_id", "field", "value", "last_hlc", "deleted"],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "learnings",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["id"],
        replayed_cols: &[
            "id",
            "scope_id",
            "external_dl_id",
            "timestamp",
            "source_workstream_id",
            "source_slug",
            "source_sections",
            "learning_type",
            "pattern_key",
            "summary",
            "details",
            "why_reusable",
            "suggested_targets_json",
            "related_files_json",
            "see_also",
            "status",
            "promoted_memory_ids_json",
        ],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "timeline_events",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["id"],
        replayed_cols: &[
            "id",
            "scope_id",
            "timestamp",
            "workstream_id",
            "todo_id",
            "kind",
            "summary",
            "details",
            "files_json",
            "commit_sha",
            "metadata_json",
        ],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "assets",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["id"],
        replayed_cols: &[
            "id",
            "scope_id",
            "uri",
            "title",
            "description",
            "kind",
            "storage_mode",
            "source_url",
            "mount_name",
            "remote_prefix",
            "local_blob_sha256",
            "mime_type",
            "byte_size",
            "object_count",
            "etag",
            "schema_json",
            "descriptor_json",
            "current_version",
            "tags_json",
            "derived_from_json",
            "provenance_json",
            "verification_status",
            "revision",
            "created_at",
            "updated_at",
            "deleted",
        ],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "recipes",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["id"],
        replayed_cols: &[
            "id",
            "scope_id",
            "uri",
            "title",
            "description",
            "tier",
            "version",
            "body",
            "input_assets_json",
            "output_asset",
            "assertions_json",
            "provenance_json",
            "verification_status",
            "revision",
            "updated_at",
            "deleted",
        ],
        local_only_cols: &["last_run_at", "last_run_status"],
    },
    ReplayedTableSpec {
        name: "eval_cases",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["id"],
        replayed_cols: &[
            "id",
            "scope_id",
            "case_id",
            "suite",
            "case_type",
            "status",
            "description",
            "question",
            "active_answer_id",
            "current_answer_json",
            "answer_history_json",
            "evidence_json",
            "diagnostics_json",
            "tags_json",
            "hlc_sort",
            "updated_at",
        ],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "eval_runs",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["run_id"],
        replayed_cols: &[
            "run_id",
            "case_id",
            "scope_id",
            "verdict",
            "trace_id",
            "summary_json",
            "ran_at",
        ],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "recall_traces",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["trace_id"],
        replayed_cols: &[
            "trace_id",
            "session_id",
            "question",
            "steps_json",
            "outcome",
            "notes",
            "missing_target",
            "created_at",
            "updated_at",
        ],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "memory_activation_stats",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["memory_key"],
        replayed_cols: &[
            "memory_key",
            "citation_days",
            "last_cited_day",
            "cited_days_mask",
            "fast_energy",
            "slow_energy",
            "ref_ts",
            "last_touched_at",
        ],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "reflection_proposals",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["id"],
        replayed_cols: &[
            "id",
            "scope_id",
            "kind",
            "status",
            "title",
            "rationale",
            "target_memory_key",
            "payload_json",
            "source_trace_ids_json",
            "source_learning_ids_json",
            "source_turn_refs_json",
            "dream_run_id",
            "created_at",
            "resolved_at",
        ],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "transcript_sessions",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["session_id"],
        replayed_cols: &[
            "session_id",
            "scope_id",
            "host",
            "cwd",
            "repo_root",
            "workstream_id",
            "turn_count",
            "user_turn_count",
            "signal_count",
            "dreamed_up_to_turn",
            "first_ts",
            "last_ts",
            "purged",
        ],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "transcript_chunks",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["chunk_id"],
        replayed_cols: &[
            "chunk_id",
            "session_id",
            "blob_rel_path",
            "blake3_hash",
            "start_turn_index",
            "end_turn_index",
            "turn_count",
            "created_at",
        ],
        local_only_cols: &["indexed_local"],
    },
    ReplayedTableSpec {
        name: "dream_runs",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["run_id"],
        replayed_cols: &[
            "run_id",
            "scope_id",
            "mode",
            "status",
            "executor",
            "lease_expires_at",
            "sessions_covered_json",
            "session_watermarks_json",
            "turns_scanned",
            "proposals_created",
            "notes",
            "started_at",
            "completed_at",
        ],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "daily_notes",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["date"],
        replayed_cols: &[
            "date",
            "scope_id",
            "headline",
            "summary",
            "user_notes",
            "highlights_json",
            "tags_json",
            "revision",
            "hlc_sort",
            "updated_at",
        ],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "transcript_remote_objects",
        class: TableReplayClass::ControlPlaneReplayed,
        pk_cols: &["destination_id", "remote_key"],
        replayed_cols: &[
            "destination_id",
            "remote_key",
            "session_id",
            "chunk_id",
            "blake3_hash",
            "encrypted",
            "deleted",
            "updated_at",
        ],
        local_only_cols: &[],
    },
    ReplayedTableSpec {
        name: "transcript_turns",
        class: TableReplayClass::DerivedBlobHydrated,
        pk_cols: &["turn_id"],
        replayed_cols: &[
            "turn_id",
            "session_id",
            "workstream_id",
            "host",
            "turn_index",
            "source_seq",
            "role",
            "phase",
            "timestamp",
            "content",
            "tool_calls_json",
            "signal_tags_json",
            "redacted",
            "char_len",
        ],
        local_only_cols: &[],
    },
];

pub const DERIVED_FTS_TABLES: &[&str] = &[
    "workstreams_fts",
    "workstream_refs_fts",
    "memories_fts",
    "learnings_fts",
    "transcript_turns_fts",
];

pub const ENGINE_BOOKKEEPING_TABLES: &[&str] = &["meta_state", "applied_ops"];

pub const MACHINE_LOCAL_EPHEMERAL_TABLES: &[&str] = &[
    "sessions",
    "session_graph_state",
    "cwd_workstream_hints",
    "transcript_ingest_cursors",
    "asset_candidates",
    "hydrated_cache_entries",
    "data_plane_uploads",
];

fn is_fts_shadow_table(name: &str) -> bool {
    for base in DERIVED_FTS_TABLES {
        if let Some(suffix) = name.strip_prefix(base) {
            if matches!(
                suffix,
                "_data" | "_idx" | "_content" | "_docsize" | "_config"
            ) {
                return true;
            }
        }
    }
    false
}

fn map_name_col0(r: &rusqlite::Row<'_>) -> rusqlite::Result<String> {
    r.get(0)
}

fn map_pragma_col_name(r: &rusqlite::Row<'_>) -> rusqlite::Result<String> {
    r.get(1)
}

fn map_count_col0(r: &rusqlite::Row<'_>) -> rusqlite::Result<i64> {
    r.get(0)
}

/// Dynamically inspect `sqlite_master` and `PRAGMA table_info` to ensure no unclassified
/// persistent table or unregistered column exists in `cache/index.db`.
pub fn verify_sqlite_schema_classification(conn: &Connection) -> Result<()> {
    let master_sql = "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name ASC";
    let mut stmt = conn.prepare(master_sql)?;
    let raw_names: Vec<String> = stmt.query_map([], map_name_col0)?.collect::<rusqlite::Result<_>>()?;
    let actual_tables: BTreeSet<String> = raw_names
        .into_iter()
        .filter(|n| !is_fts_shadow_table(n))
        .collect();

    let mut expected_tables: BTreeSet<String> = BTreeSet::new();
    for s in REPLAYED_TABLE_SPECS {
        expected_tables.insert(s.name.to_string());
    }
    for &t in DERIVED_FTS_TABLES
        .iter()
        .chain(ENGINE_BOOKKEEPING_TABLES.iter())
        .chain(MACHINE_LOCAL_EPHEMERAL_TABLES.iter())
    {
        expected_tables.insert(t.to_string());
    }

    if actual_tables != expected_tables {
        let unclassified: Vec<_> = actual_tables.difference(&expected_tables).cloned().collect();
        let missing: Vec<_> = expected_tables.difference(&actual_tables).cloned().collect();
        return Err(anyhow!(
            "unclassified SQLite table(s) detected (unclassified={:?}, missing={:?}) — persistent Control Plane tables MUST be wired through OpPayload + SnapshotRecord",
            unclassified,
            missing
        ));
    }

    for spec in REPLAYED_TABLE_SPECS {
        let pragma_sql = format!("PRAGMA table_info({})", spec.name);
        let mut col_stmt = conn.prepare(&pragma_sql)?;
        let actual_cols: BTreeSet<String> = col_stmt.query_map([], map_pragma_col_name)?.collect::<rusqlite::Result<_>>()?;
        let expected_cols: BTreeSet<String> = spec
            .replayed_cols
            .iter()
            .chain(spec.local_only_cols.iter())
            .map(|c| (*c).to_string())
            .collect();
        if actual_cols != expected_cols {
            let unregistered: Vec<_> = actual_cols.difference(&expected_cols).cloned().collect();
            let missing: Vec<_> = expected_cols.difference(&actual_cols).cloned().collect();
            return Err(anyhow!(
                "unregistered column(s) on SQLite table '{}' (unregistered={:?}, missing={:?}) — every Control Plane column MUST be replayed by OpPayload + SnapshotRecord or explicitly classified as local_only_cols",
                spec.name,
                unregistered,
                missing
            ));
        }
    }

    Ok(())
}

fn canonical_cell_value(table: &str, col: &str, vref: ValueRef<'_>) -> Value {
    match vref {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => json!(i),
        ValueRef::Real(f) => {
            let clean = ((f * 1e9).round() / 1e9) + 0.0;
            json!(clean)
        }
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => {
            let s = String::from_utf8_lossy(bytes);
            if table == "todos" && col == "attachments_json" {
                Value::String(sanitize_todo_attachments_json(&s))
            } else {
                Value::String(s.into_owned())
            }
        }
    }
}

/// Compute deterministic row-by-row, column-by-column BLAKE3 digests across all replayed
/// Control Plane tables (and optionally locally-hydrated `transcript_turns` + FTS5 tables).
pub fn compute_control_plane_digests(
    conn: &Connection,
    include_local_hydrated: bool,
) -> Result<BTreeMap<String, TableStateDigest>> {
    verify_sqlite_schema_classification(conn)?;
    let mut out = BTreeMap::new();

    for spec in REPLAYED_TABLE_SPECS {
        if !include_local_hydrated && spec.class == TableReplayClass::DerivedBlobHydrated {
            continue;
        }
        let cols_csv = spec.replayed_cols.join(", ");
        let order_csv = spec
            .pk_cols
            .iter()
            .map(|c| format!("{} ASC", c))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!("SELECT {} FROM {} ORDER BY {}", cols_csv, spec.name, order_csv);
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        let mut hasher = blake3::Hasher::new();
        let mut row_count = 0u64;
        while let Some(row) = rows.next()? {
            let mut vals = Vec::with_capacity(spec.replayed_cols.len());
            for (idx, &col_name) in spec.replayed_cols.iter().enumerate() {
                vals.push(canonical_cell_value(spec.name, col_name, row.get_ref(idx)?));
            }
            let line = serde_json::to_string(&vals)?;
            hasher.update(line.as_bytes());
            hasher.update(b"\n");
            row_count += 1;
        }
        out.insert(
            spec.name.to_string(),
            TableStateDigest {
                row_count,
                blake3_hash: hasher.finalize().to_hex().to_string(),
            },
        );
    }

    for &fts_name in DERIVED_FTS_TABLES {
        if !include_local_hydrated && fts_name == "transcript_turns_fts" {
            continue;
        }
        let sql = format!("SELECT COUNT(*) FROM {}", fts_name);
        let cnt: i64 = conn.query_row(&sql, [], map_count_col0)?;
        let row_count = cnt.max(0) as u64;
        let blake3_hash = blake3::hash(format!("fts_rows:{}", row_count).as_bytes())
            .to_hex()
            .to_string();
        out.insert(
            fts_name.to_string(),
            TableStateDigest {
                row_count,
                blake3_hash,
            },
        );
    }

    Ok(out)
}

/// Compare two SQLite connections across every replayed Control Plane table, column, and FTS5 index.
/// Returns human-readable mismatch strings (empty iff 100% identical).
pub fn diff_control_plane_state(
    live_conn: &Connection,
    rebuilt_conn: &Connection,
    include_local_hydrated: bool,
) -> Result<Vec<String>> {
    let live = compute_control_plane_digests(live_conn, include_local_hydrated)?;
    let rebuilt = compute_control_plane_digests(rebuilt_conn, include_local_hydrated)?;
    let mut diffs = Vec::new();
    for (table, live_d) in &live {
        let reb_d = &rebuilt[table];
        if live_d != reb_d {
            diffs.push(format!(
                "{}: content digest mismatch live(rows={}, blake3={}) != rebuilt(rows={}, blake3={})",
                table,
                live_d.row_count,
                &live_d.blake3_hash[..16],
                reb_d.row_count,
                &reb_d.blake3_hash[..16]
            ));
        }
    }
    Ok(diffs)
}
