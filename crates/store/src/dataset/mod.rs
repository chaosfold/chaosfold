//! Pure, SQLite-free managed-dataset domain state machine (`Wave 2B`):
//! `decode -> join / prune -> total HeadProjection -> typed resolve`.
//!
//! Unidirectional leaf module inside `kernel-store`: imports only `kernel_core` and standard
//! libraries (zero `crate::apply`, `crate::store`, `crate::snapshot`, or `rusqlite` edges).

pub(crate) mod codec;
mod command;
mod command_publications;
mod join;
pub(crate) mod projection;
mod resolve;
mod types;

#[cfg(test)]
mod algebra_oracle_tests;
#[cfg(test)]
mod command_tests;
#[cfg(test)]
mod tests;

pub use codec::{DatasetProvenance, PublicationWireEntry};
pub use command::{
    build_dataset_upsert_op, check_asset_precondition, compile_dataset_command,
    CheckedVerification, CrystallizedPublishMeta, DatasetCommand, DatasetCommandOutput,
    DatasetDescribePatch, DatasetLifecycleChange, NewDatasetPublication, ObservedBranchPromotion,
    ObservedConflictAck, PreconditionMismatch, PublicationLocationTransition, WritePrecondition,
};
pub use resolve::{
    conflict_branch_ack_token, extract_asset_conflict_branches, extract_head_publication_id,
    extract_head_publication_id_for_asset, next_version_label_from_asset,
    publication_count_from_asset_op, resolve_requested_conflict_ack_tokens, DatasetView,
    ResolveError, ResolvedJson, ResolvedParquet, ResolvedPublication,
};
pub use types::{
    AssetContentState, BlobHash, CrystallizedLineage, DatasetKind, PublicationFacts, PublicationId,
    PublicationOrigin, PublicationSet, PublicationVerification, RankedLocation, Selector,
    VersionLabel,
};
