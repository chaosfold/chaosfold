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

mod specs;

pub use specs::{
    FtsTableDigestSpec, DERIVED_FTS_SPECS, DERIVED_FTS_TABLES, ENGINE_BOOKKEEPING_TABLES,
    MACHINE_LOCAL_EPHEMERAL_TABLES, REPLAYED_TABLE_SPECS,
};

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

/// Dynamically inspect `sqlite_master` and `PRAGMA table_xinfo` (including generated/hidden
/// columns) to ensure no unclassified persistent table or unregistered column exists in `cache/index.db`.
pub fn verify_sqlite_schema_classification(conn: &Connection) -> Result<()> {
    let master_sql = "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name ASC";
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
        let pragma_sql = format!("PRAGMA table_xinfo({})", spec.name);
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

    for fts in DERIVED_FTS_SPECS {
        let pragma_sql = format!("PRAGMA table_info({})", fts.name);
        let mut col_stmt = conn.prepare(&pragma_sql)?;
        let actual_cols: BTreeSet<String> = col_stmt.query_map([], map_pragma_col_name)?.collect::<rusqlite::Result<_>>()?;
        let expected_cols: BTreeSet<String> = fts.cols.iter().map(|c| (*c).to_string()).collect();
        if actual_cols != expected_cols {
            let unregistered: Vec<_> = actual_cols.difference(&expected_cols).cloned().collect();
            let missing: Vec<_> = expected_cols.difference(&actual_cols).cloned().collect();
            return Err(anyhow!(
                "unregistered column(s) on FTS table '{}' (unregistered={:?}, missing={:?})",
                fts.name,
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
        ValueRef::Text(bytes) => {
            let s = String::from_utf8_lossy(bytes);
            if table == "todos" && col == "attachments_json" {
                Value::String(sanitize_todo_attachments_json(&s))
            } else {
                Value::String(s.into_owned())
            }
        }
        ValueRef::Blob(bytes) => {
            let mut hex = String::with_capacity(4 + bytes.len() * 2);
            hex.push_str("hex:");
            for b in bytes {
                use std::fmt::Write as _;
                let _ = write!(&mut hex, "{b:02x}");
            }
            Value::String(hex)
        }
    }
}

fn digest_table_rows(
    conn: &Connection,
    table_name: &str,
    cols: &[&str],
    order_cols: &[&str],
    ddl_header: Option<&str>,
) -> Result<TableStateDigest> {
    let cols_csv = cols.join(", ");
    let order_csv = order_cols
        .iter()
        .map(|c| format!("{} ASC", c))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!("SELECT {} FROM {} ORDER BY {}", cols_csv, table_name, order_csv);
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let mut hasher = blake3::Hasher::new();
    if let Some(ddl) = ddl_header {
        let norm: Vec<&str> = ddl.split_whitespace().collect();
        hasher.update(norm.join(" ").as_bytes());
        hasher.update(b"\n");
    }
    let mut row_count = 0u64;
    while let Some(row) = rows.next()? {
        let mut vals = Vec::with_capacity(cols.len());
        for (idx, &col_name) in cols.iter().enumerate() {
            vals.push(canonical_cell_value(table_name, col_name, row.get_ref(idx)?));
        }
        let line = serde_json::to_string(&vals)?;
        hasher.update(line.as_bytes());
        hasher.update(b"\n");
        row_count += 1;
    }
    Ok(TableStateDigest {
        row_count,
        blake3_hash: hasher.finalize().to_hex().to_string(),
    })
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
        let digest = digest_table_rows(conn, spec.name, spec.replayed_cols, spec.pk_cols, None)?;
        out.insert(spec.name.to_string(), digest);
    }

    for fts in DERIVED_FTS_SPECS {
        if !include_local_hydrated && fts.name == "transcript_turns_fts" {
            continue;
        }
        let ddl: String = conn.query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [fts.name],
            map_name_col0,
        )?;
        let digest = digest_table_rows(conn, fts.name, fts.cols, fts.cols, Some(&ddl))?;
        out.insert(fts.name.to_string(), digest);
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
