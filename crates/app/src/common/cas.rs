//! Shared optimistic-concurrency retry primitive (Axiom 3).
//!
//! - Explicit `expected_revision` / `If-Match` fails fast so callers receive `409 Conflict`.
//! - Omitted revision runs implicit CAS against the read revision and retries up to
//!   `MAX_ATTEMPTS` on [`kernel_store::RevisionConflictError`], preventing silent lost updates
//!   across concurrent single-daemon requests or background sync.

const MAX_IMPLICIT_CAS_ATTEMPTS: usize = 6;

pub fn commit_with_implicit_cas<T, F>(
    explicit_expected_rev: Option<&str>,
    mut attempt_fn: F,
) -> Result<T, anyhow::Error>
where
    F: FnMut(Option<&str>) -> Result<T, anyhow::Error>,
{
    if explicit_expected_rev.is_some() {
        return attempt_fn(explicit_expected_rev);
    }
    let mut attempt = 0usize;
    loop {
        match attempt_fn(None) {
            Ok(val) => return Ok(val),
            Err(err)
                if err
                    .downcast_ref::<kernel_store::RevisionConflictError>()
                    .is_some()
                    && attempt + 1 < MAX_IMPLICIT_CAS_ATTEMPTS =>
            {
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}
