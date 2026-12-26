//! Single semantic authority for `transcript_remote_objects` lifecycle states and
//! monotonic join-semilattice merging (`B07-1/4/5`, `P1-06`).

use anyhow::{anyhow, Result};
use rusqlite::{params, OptionalExtension, Transaction};

pub const TX_OBJ_STATE_INTENT: &str = "intent";
pub const TX_OBJ_STATE_UPLOADED: &str = "uploaded";
pub const TX_OBJ_STATE_RETIRING: &str = "retiring";
pub const TX_OBJ_STATE_DELETE_RECHECK: &str = "delete_recheck_pending";
pub const TX_OBJ_STATE_DELETE_CONFIRMED: &str = "delete_confirmed";

/// Exhaustive lifecycle state machine for `transcript_remote_objects` (`P1-06`).
///
/// Strict monotonic lattice order:
/// `Intent(0) < Uploaded(1) < Retiring(2) < DeleteRecheckPending(3) < DeleteConfirmed(4)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RemoteObjectState {
    Intent = 0,
    Uploaded = 1,
    Retiring = 2,
    DeleteRecheckPending = 3,
    DeleteConfirmed = 4,
}

impl RemoteObjectState {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            TX_OBJ_STATE_INTENT => Ok(Self::Intent),
            TX_OBJ_STATE_UPLOADED => Ok(Self::Uploaded),
            TX_OBJ_STATE_RETIRING => Ok(Self::Retiring),
            TX_OBJ_STATE_DELETE_RECHECK => Ok(Self::DeleteRecheckPending),
            TX_OBJ_STATE_DELETE_CONFIRMED => Ok(Self::DeleteConfirmed),
            other => Err(anyhow!(
                "invalid transcript_remote_objects state '{}'; expected intent|uploaded|retiring|delete_recheck_pending|delete_confirmed",
                other
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Intent => TX_OBJ_STATE_INTENT,
            Self::Uploaded => TX_OBJ_STATE_UPLOADED,
            Self::Retiring => TX_OBJ_STATE_RETIRING,
            Self::DeleteRecheckPending => TX_OBJ_STATE_DELETE_RECHECK,
            Self::DeleteConfirmed => TX_OBJ_STATE_DELETE_CONFIRMED,
        }
    }

    pub const fn rank(self) -> u8 {
        self as u8
    }

    /// Target retirement state when this object is superseded by a newer verified upload or key
    /// rotation (`P1-06`).
    ///
    /// - `Uploaded` -> `Retiring` (deleted once a live surviving remote copy is confirmed).
    /// - `Intent` -> `DeleteRecheckPending` (sweeper deletes & confirms immediately if the
    ///   crashed PUT landed on remote, or keeps rechecking if a foreign PUT is still in flight).
    /// - Already retiring/rechecking/confirmed states return `None`.
    pub const fn superseded_retirement_target(self) -> Option<Self> {
        match self {
            Self::Intent => Some(Self::DeleteRecheckPending),
            Self::Uploaded => Some(Self::Retiring),
            Self::Retiring | Self::DeleteRecheckPending | Self::DeleteConfirmed => None,
        }
    }
}

/// Strict monotonic lattice rank for `transcript_remote_objects.state` (`B07-1/4/5`).
pub fn transcript_remote_object_state_rank(state: &str) -> u8 {
    RemoteObjectState::parse(state).map_or(0, RemoteObjectState::rank)
}

pub(crate) struct TranscriptRemoteObjectUpsert<'a> {
    pub destination_id: &'a str,
    pub remote_key: &'a str,
    pub session_id: &'a str,
    pub chunk_id: &'a str,
    pub blake3_hash: &'a str,
    pub encrypted: i64,
    pub state: &'a str,
    pub key_fingerprint: &'a str,
    pub updated_at: &'a str,
}

fn merge_non_empty<'a>(cur: &'a str, inc: &'a str) -> &'a str {
    match (cur.is_empty(), inc.is_empty()) {
        (true, _) => inc,
        (_, true) => cur,
        (false, false) => cur.max(inc),
    }
}

/// Single semantic authority for commutative, idempotent, monotonic join-semilattice merging of
/// `transcript_remote_objects` shared by both incremental OpLog apply and Snapshot merge.
pub(crate) fn upsert_transcript_remote_object_in_tx(
    tx: &Transaction<'_>,
    inc: &TranscriptRemoteObjectUpsert<'_>,
) -> Result<()> {
    if inc.destination_id.trim().is_empty() || inc.remote_key.trim().is_empty() {
        return Err(anyhow!(
            "transcript_remote_objects requires non-empty destination_id and remote_key"
        ));
    }
    let inc_state = RemoteObjectState::parse(inc.state)?;
    let existing: Option<(String, String, String, i64, String, String, String)> = tx
        .query_row(
            "SELECT session_id, chunk_id, blake3_hash, encrypted, state, key_fingerprint, updated_at
             FROM transcript_remote_objects
             WHERE destination_id = ?1 AND remote_key = ?2",
            params![inc.destination_id, inc.remote_key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
        )
        .optional()?;
    let (session_id, chunk_id, blake3_hash, encrypted, state, key_fp, updated_at) = match existing {
        Some((cur_sid, cur_cid, cur_b3, cur_enc, cur_state, cur_kfp, cur_ts)) => {
            let cur_norm = RemoteObjectState::parse(&cur_state)?;
            let merged_state = if inc_state >= cur_norm {
                inc_state
            } else {
                cur_norm
            };
            (
                merge_non_empty(&cur_sid, inc.session_id).to_string(),
                merge_non_empty(&cur_cid, inc.chunk_id).to_string(),
                merge_non_empty(&cur_b3, inc.blake3_hash).to_string(),
                cur_enc.max(inc.encrypted),
                merged_state,
                merge_non_empty(&cur_kfp, inc.key_fingerprint).to_string(),
                if cur_ts.as_str() >= inc.updated_at {
                    cur_ts
                } else {
                    inc.updated_at.to_string()
                },
            )
        }
        None => (
            inc.session_id.to_string(),
            inc.chunk_id.to_string(),
            inc.blake3_hash.to_string(),
            inc.encrypted,
            inc_state,
            inc.key_fingerprint.to_string(),
            inc.updated_at.to_string(),
        ),
    };
    let deleted = i64::from(state == RemoteObjectState::DeleteConfirmed);
    tx.execute(
        "INSERT OR REPLACE INTO transcript_remote_objects(
            destination_id, remote_key, session_id, chunk_id, blake3_hash, encrypted,
            deleted, state, key_fingerprint, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            inc.destination_id,
            inc.remote_key,
            session_id,
            chunk_id,
            blake3_hash,
            encrypted,
            deleted,
            state.as_str(),
            key_fp,
            updated_at,
        ],
    )?;
    Ok(())
}
