//! Commutative, associative, idempotent join-semilattice and deletion-epoch tombstone pruning
//! over [`PublicationFacts`], [`PublicationSet`], and [`AssetContentState`] (`Wave 2B`).

use super::types::{
    merge_ack_watermarks, AssetContentState, CrystallizedLineage, PublicationFacts, PublicationId,
    PublicationOrigin, PublicationSet, PublicationVerification, RankedLocation,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

fn pick_non_empty_str(primary: Option<&String>, secondary: Option<&String>) -> Option<String> {
    if let Some(p) = primary {
        if !p.trim().is_empty() {
            return Some(p.clone());
        }
    }
    if let Some(s) = secondary {
        if !s.trim().is_empty() {
            return Some(s.clone());
        }
    }
    primary.or(secondary).cloned()
}

fn pick_non_null_val(primary: Option<&Value>, secondary: Option<&Value>) -> Option<Value> {
    match primary {
        Some(v) if !v.is_null() => Some(v.clone()),
        _ => match secondary {
            Some(v) if !v.is_null() => Some(v.clone()),
            _ => None,
        },
    }
}

fn merge_extra_fields(
    primary: &BTreeMap<String, Value>,
    secondary: &BTreeMap<String, Value>,
) -> BTreeMap<String, Value> {
    let mut out = primary.clone();
    for (k, v) in secondary {
        let missing_or_empty = match out.get(k) {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => s.trim().is_empty(),
            _ => false,
        };
        if missing_or_empty {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

fn join_verification(
    a: &PublicationVerification,
    b: &PublicationVerification,
    primary: &PublicationVerification,
    secondary: &PublicationVerification,
) -> PublicationVerification {
    if !a.has_evidence() && !b.has_evidence() {
        return PublicationVerification {
            status: pick_non_empty_str(primary.status.as_ref(), secondary.status.as_ref()),
            hlc_sort: pick_non_empty_str(primary.hlc_sort.as_ref(), secondary.hlc_sort.as_ref()),
            assertions: pick_non_null_val(primary.assertions.as_ref(), secondary.assertions.as_ref()),
        };
    }
    if a.evidence_rank() >= b.evidence_rank() {
        a.clone()
    } else {
        b.clone()
    }
}

fn join_location(a: &RankedLocation, b: &RankedLocation) -> RankedLocation {
    let win = if a.rank() >= b.rank() { a } else { b };
    RankedLocation {
        object_key: win.object_key.clone(),
        source_url: win.source_url.clone(),
        mount_name: win.mount_name.clone(),
        encrypted: win.effective_encrypted(),
        location_hlc_sort: win.location_hlc_sort.clone(),
    }
}

impl PublicationFacts {
    /// Commutative, associative, idempotent join of two observations of the SAME `PublicationId`.
    pub fn join(&self, other: &Self) -> Self {
        let mut resolved_acks = self.resolved_acks.clone();
        resolved_acks.extend(other.resolved_acks.iter().cloned());

        // Immutable publication: earliest non-empty creation origin `(hlc_sort, op_id)` wins so
        // later metadata edits never advance a publication's causal origin (`P1-01`).
        let (primary, secondary) = if self.earliest_origin_key() <= other.earliest_origin_key() {
            (self, other)
        } else {
            (other, self)
        };

        let origin = PublicationOrigin {
            hlc_sort: pick_non_empty_str(
                primary.origin.hlc_sort.as_ref(),
                secondary.origin.hlc_sort.as_ref(),
            ),
            op_id: pick_non_empty_str(
                primary.origin.op_id.as_ref(),
                secondary.origin.op_id.as_ref(),
            ),
            replica_id: pick_non_empty_str(
                primary.origin.replica_id.as_ref(),
                secondary.origin.replica_id.as_ref(),
            ),
            created_at: pick_non_empty_str(
                primary.origin.created_at.as_ref(),
                secondary.origin.created_at.as_ref(),
            ),
        };
        let lineage = CrystallizedLineage {
            sql: pick_non_empty_str(primary.lineage.sql.as_ref(), secondary.lineage.sql.as_ref()),
            recipe_uri: pick_non_empty_str(
                primary.lineage.recipe_uri.as_ref(),
                secondary.lineage.recipe_uri.as_ref(),
            ),
        };

        Self {
            id: primary.id.clone(),
            parent: primary.parent.clone().or_else(|| secondary.parent.clone()),
            resolved_acks,
            version: primary.version.clone().or_else(|| secondary.version.clone()),
            kind: primary.kind.or(secondary.kind),
            mime_type: pick_non_empty_str(primary.mime_type.as_ref(), secondary.mime_type.as_ref()),
            blake3: pick_non_empty_str(primary.blake3.as_ref(), secondary.blake3.as_ref()),
            local_blob_sha256: pick_non_empty_str(
                primary.local_blob_sha256.as_ref(),
                secondary.local_blob_sha256.as_ref(),
            ),
            byte_size: primary.byte_size.or(secondary.byte_size),
            row_count: pick_non_null_val(primary.row_count.as_ref(), secondary.row_count.as_ref()),
            columns: pick_non_null_val(primary.columns.as_ref(), secondary.columns.as_ref()),
            schema: pick_non_null_val(primary.schema.as_ref(), secondary.schema.as_ref()),
            catalog_sql_table: pick_non_empty_str(
                primary.catalog_sql_table.as_ref(),
                secondary.catalog_sql_table.as_ref(),
            ),
            note: pick_non_empty_str(primary.note.as_ref(), secondary.note.as_ref()),
            origin,
            location: join_location(&self.location, &other.location),
            verification: join_verification(
                &self.verification,
                &other.verification,
                &primary.verification,
                &secondary.verification,
            ),
            lineage,
            extra: merge_extra_fields(&primary.extra, &secondary.extra),
        }
    }
}

fn ack_is_pruned(
    id: &PublicationId,
    watermarks: &BTreeMap<PublicationId, (String, String)>,
    tomb_hlc: &str,
    tomb_op: &str,
) -> bool {
    watermarks
        .get(id)
        .is_some_and(|(h, op)| !h.is_empty() && (h.as_str(), op.as_str()) <= (tomb_hlc, tomb_op))
}

impl PublicationSet {
    pub fn join(&self, other: &Self) -> Self {
        let mut entries = self.entries.clone();
        for (pid, entry) in &other.entries {
            match entries.get(pid) {
                Some(prev) => {
                    let joined = prev.join(entry);
                    entries.insert(pid.clone(), joined);
                }
                None => {
                    entries.insert(pid.clone(), entry.clone());
                }
            }
        }
        let mut resolved_acks = self.resolved_acks.clone();
        resolved_acks.extend(other.resolved_acks.iter().cloned());
        let mut ack_watermarks = self.ack_watermarks.clone();
        merge_ack_watermarks(&mut ack_watermarks, &other.ack_watermarks);
        Self {
            entries,
            resolved_acks,
            ack_watermarks,
        }
    }

    pub(super) fn with_extra_resolved(
        &self,
        extra: &BTreeSet<PublicationId>,
        extra_watermarks: &BTreeMap<PublicationId, (String, String)>,
    ) -> Self {
        let mut out = self.clone();
        out.resolved_acks.extend(extra.iter().cloned());
        merge_ack_watermarks(&mut out.ack_watermarks, extra_watermarks);
        out
    }

    /// Prune publications and conflict acknowledgements at or before deletion epoch `(tomb_hlc, tomb_op)`.
    /// Because `ack_watermarks` takes per-token `max(hlc_sort, op_id)` and `max(x, y) > t <=> x > t || y > t`,
    /// pruning is an exact join-semilattice homomorphism (`P0-03`).
    pub fn prune_through(&self, tomb_hlc: &str, tomb_op: &str) -> (AssetContentState, bool) {
        if tomb_hlc.is_empty() {
            return (AssetContentState::Published(self.clone()), false);
        }
        let mut surviving: Vec<PublicationFacts> = Vec::with_capacity(self.entries.len());
        let mut pruned_any_entry = false;
        let mut pruned_ids: BTreeSet<PublicationId> = BTreeSet::new();
        let mut pruned_any_ack = false;
        for entry in self.entries.values() {
            if (entry.origin.hlc_sort(), entry.origin.op_id()) <= (tomb_hlc, tomb_op) {
                pruned_any_entry = true;
                pruned_ids.insert(entry.id.clone());
            } else {
                let mut kept = entry.clone();
                let before_len = kept.resolved_acks.len();
                kept.resolved_acks
                    .retain(|id| !ack_is_pruned(id, &self.ack_watermarks, tomb_hlc, tomb_op));
                if kept.resolved_acks.len() != before_len {
                    pruned_any_ack = true;
                }
                surviving.push(kept);
            }
        }
        let mut referenced_by_surviving: BTreeSet<PublicationId> = BTreeSet::new();
        for entry in &surviving {
            referenced_by_surviving.extend(entry.resolved_acks.iter().cloned());
        }
        let mut next_resolved = self.resolved_acks.clone();
        let before_top = next_resolved.len();
        next_resolved.retain(|id| !ack_is_pruned(id, &self.ack_watermarks, tomb_hlc, tomb_op));
        for id in &pruned_ids {
            if !referenced_by_surviving.contains(id) {
                next_resolved.remove(id);
            }
        }
        if next_resolved.len() != before_top {
            pruned_any_ack = true;
        }
        if !pruned_any_entry && !pruned_any_ack {
            return (AssetContentState::Published(self.clone()), false);
        }
        let mut next_watermarks = self.ack_watermarks.clone();
        next_watermarks
            .retain(|id, _| next_resolved.contains(id) || referenced_by_surviving.contains(id));
        (PublicationSet::from_entries(surviving, next_watermarks), true)
    }
}

impl AssetContentState {
    /// Commutative, associative, idempotent join across `Other`, `Empty`, and `Published`.
    pub fn join(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::Other, Self::Other) => Self::Other,
            (Self::Other, s) | (s, Self::Other) => s.clone(),
            (
                Self::Empty {
                    resolved_acks: r1,
                    ack_watermarks: w1,
                },
                Self::Empty {
                    resolved_acks: r2,
                    ack_watermarks: w2,
                },
            ) => {
                let mut merged = r1.clone();
                merged.extend(r2.iter().cloned());
                let mut watermarks = w1.clone();
                merge_ack_watermarks(&mut watermarks, w2);
                Self::Empty {
                    resolved_acks: merged,
                    ack_watermarks: watermarks,
                }
            }
            (
                Self::Published(p),
                Self::Empty {
                    resolved_acks: r,
                    ack_watermarks: w,
                },
            )
            | (
                Self::Empty {
                    resolved_acks: r,
                    ack_watermarks: w,
                },
                Self::Published(p),
            ) => Self::Published(p.with_extra_resolved(r, w)),
            (Self::Published(a), Self::Published(b)) => Self::Published(a.join(b)),
        }
    }

    /// Deletion-epoch pruning over the closed content-state machine.
    pub fn prune_through(&self, tomb_hlc: &str, tomb_op: &str) -> (Self, bool) {
        match self {
            Self::Other => (Self::Other, false),
            Self::Empty {
                resolved_acks,
                ack_watermarks,
            } => {
                if tomb_hlc.is_empty() {
                    return (self.clone(), false);
                }
                let mut next = resolved_acks.clone();
                next.retain(|r| !ack_is_pruned(r, ack_watermarks, tomb_hlc, tomb_op));
                let changed = next.len() != resolved_acks.len();
                let mut next_wm = ack_watermarks.clone();
                next_wm.retain(|r, _| next.contains(r));
                (
                    Self::Empty {
                        resolved_acks: next,
                        ack_watermarks: next_wm,
                    },
                    changed,
                )
            }
            Self::Published(set) => set.prune_through(tomb_hlc, tomb_op),
        }
    }
}
