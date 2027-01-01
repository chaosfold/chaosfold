//! Commutative, associative, idempotent join-semilattice and deletion-epoch tombstone pruning
//! over [`PublicationFacts`], [`PublicationSet`], and [`AssetContentState`].

use super::types::{
    canonical_json_bytes, merge_resolved_and_watermarks, AssetContentState, CrystallizedLineage,
    DatasetKind, PublicationFacts, PublicationId, PublicationOrigin, PublicationSet,
    PublicationVerification, RankedLocation, VersionLabel,
};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

fn min_opt_str(a: Option<&String>, b: Option<&String>) -> Option<String> {
    match (a, b) {
        (None, x) | (x, None) => x.cloned(),
        (Some(x), Some(y)) => Some(x.min(y).clone()),
    }
}

fn min_opt_pid(a: Option<&PublicationId>, b: Option<&PublicationId>) -> Option<PublicationId> {
    match (a, b) {
        (None, x) | (x, None) => x.cloned(),
        (Some(x), Some(y)) => Some(x.min(y).clone()),
    }
}

fn merge_extra_semilattice(
    a: &BTreeMap<String, Value>,
    b: &BTreeMap<String, Value>,
) -> BTreeMap<String, Value> {
    let mut out = a.clone();
    for (k, vb) in b {
        match out.get(k) {
            None => {
                out.insert(k.clone(), vb.clone());
            }
            Some(va) => {
                if canonical_json_bytes(vb) < canonical_json_bytes(va) {
                    out.insert(k.clone(), vb.clone());
                }
            }
        }
    }
    out
}

fn join_location(a: &RankedLocation, b: &RankedLocation) -> RankedLocation {
    if a.rank() >= b.rank() {
        a.clone()
    } else {
        b.clone()
    }
}

fn join_verification(
    a: &PublicationVerification,
    b: &PublicationVerification,
) -> PublicationVerification {
    if a.evidence_rank() >= b.evidence_rank() {
        a.clone()
    } else {
        b.clone()
    }
}

struct CoupledContentTuple {
    version: Option<VersionLabel>,
    kind: Option<DatasetKind>,
    mime_type: Option<String>,
    blake3: Option<String>,
    local_blob_sha256: Option<String>,
    byte_size: Option<i64>,
    row_count: Option<Value>,
    columns: Option<Value>,
    schema: Option<Value>,
}

fn content_witness_rank(f: &PublicationFacts) -> (u8, String) {
    let richness = u8::from(f.version.is_some())
        + u8::from(f.kind.is_some())
        + u8::from(f.mime_type.is_some())
        + u8::from(f.blake3.is_some())
        + u8::from(f.local_blob_sha256.is_some())
        + u8::from(f.byte_size.is_some())
        + u8::from(f.row_count.is_some())
        + u8::from(f.columns.is_some())
        + u8::from(f.schema.is_some());
    let tie = serde_json::json!([
        f.version.as_ref().map(VersionLabel::as_str),
        f.kind.map(DatasetKind::as_str),
        f.mime_type,
        f.blake3,
        f.local_blob_sha256,
        f.byte_size,
        f.row_count,
        f.columns,
        f.schema,
    ]);
    (richness, canonical_json_bytes(&tie))
}

fn join_coupled_content(a: &PublicationFacts, b: &PublicationFacts) -> CoupledContentTuple {
    let win = if content_witness_rank(a) >= content_witness_rank(b) {
        a
    } else {
        b
    };
    CoupledContentTuple {
        version: win.version.clone(),
        kind: win.kind,
        mime_type: win.mime_type.clone(),
        blake3: win.blake3.clone(),
        local_blob_sha256: win.local_blob_sha256.clone(),
        byte_size: win.byte_size,
        row_count: win.row_count.clone(),
        columns: win.columns.clone(),
        schema: win.schema.clone(),
    }
}

impl PublicationFacts {
    /// Commutative, associative, idempotent epoch-isolated join of two observations of the
    /// same `PublicationId`:
    /// - Differing causal epochs `(hlc_sort, op_id)`: strictly greater epoch wins atomically
    ///   (zero cross-epoch mixing), ensuring `prune_t(A ⊔ B) == prune_t(A) ⊔ prune_t(B)` holds
    ///   even when repeated `PublicationId`s straddle deletion threshold `t`.
    /// - Equal causal epochs: joins coupled tuples (`location`, `verification`, content tuple)
    ///   atomically and independent metadata fields via deterministic component semilattices.
    pub fn join(&self, other: &Self) -> Self {
        let a = self.normalized();
        let b = other.normalized();
        match a.origin_epoch().cmp(&b.origin_epoch()) {
            Ordering::Greater => return a,
            Ordering::Less => return b,
            Ordering::Equal => {}
        }

        let mut resolved_acks = a.resolved_acks.clone();
        resolved_acks.extend(b.resolved_acks.iter().cloned());
        let content = join_coupled_content(&a, &b);
        let origin = PublicationOrigin {
            hlc_sort: a.origin.hlc_sort.clone(),
            op_id: a.origin.op_id.clone(),
            replica_id: min_opt_str(a.origin.replica_id.as_ref(), b.origin.replica_id.as_ref()),
            created_at: min_opt_str(a.origin.created_at.as_ref(), b.origin.created_at.as_ref()),
        };
        let lineage = CrystallizedLineage {
            sql: min_opt_str(a.lineage.sql.as_ref(), b.lineage.sql.as_ref()),
            recipe_uri: min_opt_str(a.lineage.recipe_uri.as_ref(), b.lineage.recipe_uri.as_ref()),
        };
        Self {
            id: a.id.clone(),
            parent: min_opt_pid(a.parent.as_ref(), b.parent.as_ref()),
            resolved_acks,
            version: content.version,
            kind: content.kind,
            mime_type: content.mime_type,
            blake3: content.blake3,
            local_blob_sha256: content.local_blob_sha256,
            byte_size: content.byte_size,
            row_count: content.row_count,
            columns: content.columns,
            schema: content.schema,
            catalog_sql_table: min_opt_str(
                a.catalog_sql_table.as_ref(),
                b.catalog_sql_table.as_ref(),
            ),
            note: min_opt_str(a.note.as_ref(), b.note.as_ref()),
            origin,
            location: join_location(&a.location, &b.location),
            verification: join_verification(&a.verification, &b.verification),
            lineage,
            extra: merge_extra_semilattice(&a.extra, &b.extra),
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
        let mut entries: BTreeMap<PublicationId, PublicationFacts> = self
            .entries
            .iter()
            .map(|(k, v)| (k.clone(), v.normalized()))
            .collect();
        for (pid, entry) in &other.entries {
            match entries.get(pid) {
                Some(prev) => {
                    let joined = prev.join(entry);
                    entries.insert(pid.clone(), joined);
                }
                None => {
                    entries.insert(pid.clone(), entry.normalized());
                }
            }
        }
        let (resolved_acks, ack_watermarks) = merge_resolved_and_watermarks(
            &self.resolved_acks,
            &self.ack_watermarks,
            &other.resolved_acks,
            &other.ack_watermarks,
        );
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
        let entries = self
            .entries
            .iter()
            .map(|(k, v)| (k.clone(), v.normalized()))
            .collect();
        let (resolved_acks, ack_watermarks) = merge_resolved_and_watermarks(
            &self.resolved_acks,
            &self.ack_watermarks,
            extra,
            extra_watermarks,
        );
        Self {
            entries,
            resolved_acks,
            ack_watermarks,
        }
    }

    /// Prune publications and conflict acknowledgements at or before deletion epoch `(tomb_hlc, tomb_op)`.
    /// Because both epoch-isolated `PublicationFacts::join` and `ack_watermarks` use causal `max`
    /// and `max(x, y) > t <=> x > t || y > t`, pruning is an exact join-semilattice homomorphism.
    pub fn prune_through(&self, tomb_hlc: &str, tomb_op: &str) -> (AssetContentState, bool) {
        if tomb_hlc.is_empty() {
            return (AssetContentState::Published(self.clone()), false);
        }
        let mut surviving: Vec<PublicationFacts> = Vec::with_capacity(self.entries.len());
        let mut pruned_any_entry = false;
        let mut pruned_any_ack = false;
        for entry in self.entries.values() {
            if entry.origin_epoch() <= (tomb_hlc, tomb_op) {
                pruned_any_entry = true;
            } else {
                let mut kept = entry.normalized();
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
        if next_resolved.len() != before_top {
            pruned_any_ack = true;
        }
        if !pruned_any_entry && !pruned_any_ack {
            return (AssetContentState::Published(self.clone()), false);
        }
        let mut next_watermarks = self.ack_watermarks.clone();
        next_watermarks
            .retain(|id, _| next_resolved.contains(id) || referenced_by_surviving.contains(id));
        if surviving.is_empty() {
            return (
                AssetContentState::Empty {
                    resolved_acks: next_resolved,
                    ack_watermarks: next_watermarks,
                },
                true,
            );
        }
        let mut entries = BTreeMap::new();
        for entry in surviving {
            next_resolved.extend(entry.resolved_acks.iter().cloned());
            entries.insert(entry.id.clone(), entry);
        }
        next_resolved.extend(next_watermarks.keys().cloned());
        (
            AssetContentState::Published(PublicationSet {
                entries,
                resolved_acks: next_resolved,
                ack_watermarks: next_watermarks,
            }),
            true,
        )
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
                let (resolved_acks, ack_watermarks) = merge_resolved_and_watermarks(r1, w1, r2, w2);
                Self::Empty {
                    resolved_acks,
                    ack_watermarks,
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
                let mut next_resolved = resolved_acks.clone();
                let before = next_resolved.len();
                next_resolved.retain(|id| !ack_is_pruned(id, ack_watermarks, tomb_hlc, tomb_op));
                if next_resolved.len() == before {
                    return (self.clone(), false);
                }
                let mut next_wm = ack_watermarks.clone();
                next_wm.retain(|id, _| next_resolved.contains(id));
                (
                    Self::Empty {
                        resolved_acks: next_resolved,
                        ack_watermarks: next_wm,
                    },
                    true,
                )
            }
            Self::Published(set) => set.prune_through(tomb_hlc, tomb_op),
        }
    }
}
