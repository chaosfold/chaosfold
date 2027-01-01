//! Pure control-plane Eval Case write-boundary module (`kernel-app::eval`).
//!
//! Owns the sole application/daemon/CLI `OpPayload::EvalCaseUpsert` factory, enforcing
//! SecretGuard, answer-history archival, `retire_claims`, `RevisionTarget::EvalCase` CAS,
//! and authoritative in-tx `CommitOutcome.eval_cases` receipts.

pub mod mutation;

pub use mutation::{
    record_or_update_eval_case, record_or_update_eval_case_with_cap, EvalUpsertMode,
    RecordOrUpdateEvalInput,
};
