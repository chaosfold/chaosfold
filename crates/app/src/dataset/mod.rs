//! HTTP-free dataset vertical slice: URI parsing, PK-ledger merging, structured
//! [`DatasetConflict`] + single CLI recovery hint formatter, and the core dataset
//! application use cases (`put_dataset`, `put_dataset_batch`, `resolve_dataset`,
//! `materialize_query`, `verify_publication`).

pub mod catalog;
pub mod error;
pub mod guard;
pub mod ledger;
pub mod materialize;
pub mod ports;
pub mod put;
pub mod put_prepare;
pub mod resolve;
pub mod summary;
pub mod uri;
pub mod verify;

pub use catalog::{
    build_asset_tree_core, dismiss_asset_candidate, dismiss_asset_candidate_with_cap,
    list_asset_candidates_with_folders, list_existing_virtual_folders, AssetCandidatesResult,
    AssetTreeCore,
};
pub use error::{DatasetConflict, DatasetConflictCode, DatasetError, DatasetRecoveryOptions};
pub use guard::{
    guard_fields_mut, guard_json_value, guard_mut, guard_opt_mut, guard_text, guard_vec_mut,
};
pub use ledger::{
    merge_rows_by_pk, parse_rows_for_ledger, DEFAULT_INGEST_MAX_ROWS, DEFAULT_INGEST_TIMEOUT_MS,
};
pub use materialize::{
    materialize_query, materialize_query_with_cap, MaterializeQueryInput, MaterializeQueryOutcome,
};
pub use ports::{
    AppFuture, CrystallizedUploadOutcome, DatasetRuntimePort, LocalViewRunStatusUpdate,
    StagedTempFile, StructuredUploadPlan, UploadedLocation, ViewGateCandidate, ViewGateOutcome,
};
pub use put::{
    put_dataset, put_dataset_batch, PutBatchOutcome, PutBatchRequest, PutDatasetOutcome,
    MAX_DATA_PUT_BATCH_ITEMS,
};
pub use put_prepare::{validate_resolve_conflicts_request, PutDatasetItem};
pub use resolve::{resolve_dataset, ResolveDatasetInput, ResolveDatasetOutcome};
pub use summary::{
    build_put_batch_unlinked_hint, data_shorthand_from_uri, format_artifact_summary,
    resolve_default_diff_pair, resolve_target_dataset, unique_table_name,
};
pub use uri::{
    enrich_conflict_branches, find_head_summary, json_str_vec, parse_data_uri,
    publication_availability, ParsedDataUri,
};
pub use verify::{
    verification_status_from_assertions, verify_publication, AssertionFailureAlert,
    VerifyPublicationInput, VerifyPublicationOutcome, DEFAULT_SQL_TIMEOUT_MS,
};
