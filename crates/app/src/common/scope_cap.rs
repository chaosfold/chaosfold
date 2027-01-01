//! Monotonic, fallible caller scope capability algebra (`CallerScopeCap`, `CallerReadCap`,
//! `WriteScopeTarget`) — Single Semantic Authority for scope derivation, narrowing, subset
//! enforcement, and concrete write targeting across `kernel-app` and `kernel-daemon`.

use super::error::ControlPlaneError;
use super::request::{canonicalize_existing_cwd, RequestFacts};
use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::scope::{
    build_scope_filter, is_scope_filter_keyword, resolve_missing_workspace_scope,
    resolve_project_scope_for_cwd, CwdScopeError, CwdScopeResolution, ScopeFilter, ScopeMode,
};
use kernel_store::Store;
use std::path::Path;

/// Provenance of the caller's derived `active_scope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeAuthoritySource {
    HeaderScope,
    BodyCwd,
    SessionScope,
    HeaderCwd,
    UnscopedAmbient,
}

/// Derivation preset capturing the exact caller authority precedence for each endpoint family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopePreset<'a> {
    /// Collection/listing reads: `HeaderScope > SessionScope > HeaderCwd > UnscopedAmbient (All)`.
    CollectionRead,
    /// Scoped actions / mutations: `HeaderScope > SessionScope > HeaderCwd > UnscopedAmbient (personal)`.
    ScopedAction,
    /// Workstream actions carrying an optional body `cwd`:
    /// `HeaderScope > BodyCwd > HeaderCwd > SessionScope > UnscopedAmbient (active=personal, read=All)`.
    WorkstreamAction { body_cwd: Option<&'a str> },
}

/// Result of intersecting two canonical read scopes (`ScopeFilter` lacks an explicit empty `∅` variant).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeIntersection {
    Empty,
    Allowed(CallerReadCap),
}

/// Immutable, store-canonicalized read visibility capability with strictly monotonic narrowing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallerReadCap {
    filter: ScopeFilter,
}

impl CallerReadCap {
    pub(crate) fn from_canonical_filter(filter: ScopeFilter) -> Self {
        Self { filter }
    }

    pub fn filter(&self) -> &ScopeFilter {
        &self.filter
    }

    pub fn matches(&self, scope_id: &str) -> bool {
        self.filter.matches(scope_id)
    }

    /// Monotonically narrow `Layered { project }` to `Exact { scope_id: project }`, leaving
    /// `Exact` and `All` unchanged (`Exact(p) ⊂ Layered(p)`).
    pub fn narrow_to_exact_project(&self) -> Self {
        match &self.filter {
            ScopeFilter::Layered { project } => Self {
                filter: ScopeFilter::Exact {
                    scope_id: project.clone(),
                },
            },
            other => Self {
                filter: other.clone(),
            },
        }
    }

    /// Monotonically intersect this capability with an inner `ScopeFilter` (e.g. a saved view's
    /// owner scope), returning [`ScopeIntersection::Empty`] when disjoint (`Exact(A) ∩ Exact(B) = ∅`).
    pub fn intersect(
        &self,
        store: &Store,
        inner: &ScopeFilter,
    ) -> Result<ScopeIntersection, ControlPlaneError> {
        let outer = store
            .try_resolve_scope_filter(self.filter.clone())
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
        let inner_r = store
            .try_resolve_scope_filter(inner.clone())
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
        Ok(intersect_canonical_filters(&outer, &inner_r))
    }

    /// Enforce `inner ⊆ self` (failing closed with `403 Forbidden` when an inner override attempts
    /// to widen outside this capability, e.g. SQL `scope_filter` overrides).
    pub fn require_subset(
        &self,
        store: &Store,
        inner: &ScopeFilter,
    ) -> Result<CallerReadCap, ControlPlaneError> {
        let outer = store
            .try_resolve_scope_filter(self.filter.clone())
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
        let inner_r = store
            .try_resolve_scope_filter(inner.clone())
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
        if is_canonical_subset(&inner_r, &outer) {
            Ok(CallerReadCap { filter: inner_r })
        } else {
            Err(ControlPlaneError::Forbidden(format!(
                "requested scope '{}' exceeds caller scope '{}'",
                inner_r.display_label(),
                outer.display_label()
            )))
        }
    }

    /// Authorize an entity owned by `entity_scope_id` against this capability using fallible
    /// canonicalization. On denial, returns `403 Forbidden` without leaking the foreign owner's
    /// canonical scope identifier.
    pub fn ensure_entity_in_scope(
        &self,
        store: &Store,
        kind: &str,
        label: &str,
        entity_scope_id: &str,
    ) -> Result<(), ControlPlaneError> {
        let canon = store
            .try_resolve_canonical_scope(entity_scope_id)
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
        if self.matches(&canon) {
            return Ok(());
        }
        Err(ControlPlaneError::Forbidden(format!(
            "{kind} '{label}' is outside caller scope '{}'",
            self.filter().display_label()
        )))
    }
}

fn intersect_canonical_filters(outer: &ScopeFilter, inner: &ScopeFilter) -> ScopeIntersection {
    match (outer, inner) {
        (ScopeFilter::All, other) | (other, ScopeFilter::All) => {
            ScopeIntersection::Allowed(CallerReadCap {
                filter: other.clone(),
            })
        }
        (ScopeFilter::Exact { scope_id: a }, ScopeFilter::Exact { scope_id: b }) => {
            if a == b {
                ScopeIntersection::Allowed(CallerReadCap {
                    filter: ScopeFilter::Exact {
                        scope_id: a.clone(),
                    },
                })
            } else {
                ScopeIntersection::Empty
            }
        }
        (ScopeFilter::Exact { scope_id: x }, ScopeFilter::Layered { project: p })
        | (ScopeFilter::Layered { project: p }, ScopeFilter::Exact { scope_id: x }) => {
            if x == p || x == DEFAULT_SCOPE_ID {
                ScopeIntersection::Allowed(CallerReadCap {
                    filter: ScopeFilter::Exact {
                        scope_id: x.clone(),
                    },
                })
            } else {
                ScopeIntersection::Empty
            }
        }
        (ScopeFilter::Layered { project: p1 }, ScopeFilter::Layered { project: p2 }) => {
            if p1 == p2 {
                ScopeIntersection::Allowed(CallerReadCap {
                    filter: ScopeFilter::Layered {
                        project: p1.clone(),
                    },
                })
            } else {
                ScopeIntersection::Allowed(CallerReadCap {
                    filter: ScopeFilter::Exact {
                        scope_id: DEFAULT_SCOPE_ID.to_string(),
                    },
                })
            }
        }
    }
}

fn is_canonical_subset(inner: &ScopeFilter, outer: &ScopeFilter) -> bool {
    match (inner, outer) {
        (_, ScopeFilter::All) => true,
        (ScopeFilter::All, _) => false,
        (ScopeFilter::Exact { scope_id }, out) => out.matches(scope_id),
        (ScopeFilter::Layered { project }, out) => {
            out.matches(project) && out.matches(DEFAULT_SCOPE_ID)
        }
    }
}

/// Concrete, canonical write scope target (guaranteed non-empty and never a filter keyword
/// both before and after `scope_redirects` canonicalization).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteScopeTarget(String);

impl WriteScopeTarget {
    /// Strictly validate and canonicalize a concrete write scope, failing closed (`400 Bad Request`)
    /// if empty or a filter keyword either before or after redirect canonicalization.
    pub fn try_from_strict(store: &Store, raw: &str) -> Result<Self, ControlPlaneError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || is_scope_filter_keyword(trimmed) {
            return Err(ControlPlaneError::BadRequest(format!(
                "invalid concrete write scope '{}': filter keywords and empty scopes are not allowed",
                raw
            )));
        }
        let canonical = store
            .try_resolve_canonical_scope(trimmed)
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
        let canon_t = canonical.trim();
        if canon_t.is_empty() || is_scope_filter_keyword(canon_t) {
            return Err(ControlPlaneError::BadRequest(format!(
                "scope '{}' resolved to invalid concrete write scope '{}'",
                raw, canonical
            )));
        }
        Ok(Self(canon_t.to_string()))
    }

    /// Validate and canonicalize an optional concrete write scope, ignoring `None`, empty strings,
    /// and read-only scope filter keywords (`all`, `*`, `project`, `layered`, `default`) both
    /// before and after redirect canonicalization (`S4_09`).
    pub fn try_from_optional(
        store: &Store,
        candidate: Option<&str>,
    ) -> Result<Option<Self>, ControlPlaneError> {
        let Some(raw) = candidate
            .map(str::trim)
            .filter(|s| !s.is_empty() && !is_scope_filter_keyword(s))
        else {
            return Ok(None);
        };
        let canon = store
            .try_resolve_canonical_scope(raw)
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
        let canon_t = canon.trim();
        if canon_t.is_empty() || is_scope_filter_keyword(canon_t) {
            return Ok(None);
        }
        Ok(Some(Self(canon_t.to_string())))
    }

    /// Resolve a concrete write scope using `S4_09` fallback semantics: if `candidate` is a valid
    /// non-keyword concrete scope (both before and after redirect resolution), use it; otherwise
    /// fall back to canonical `fallback` or `DEFAULT_SCOPE_ID`.
    pub fn from_candidate_or_fallback(
        store: &Store,
        candidate: Option<&str>,
        fallback: &str,
    ) -> Result<Self, ControlPlaneError> {
        if let Some(target) = Self::try_from_optional(store, candidate)? {
            return Ok(target);
        }
        if let Some(target) = Self::try_from_optional(store, Some(fallback))? {
            return Ok(target);
        }
        let default_canon = store
            .try_resolve_canonical_scope(DEFAULT_SCOPE_ID)
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
        Ok(Self(default_canon))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

/// Complete, fallibly derived caller scope capability carrying provenance, concrete `active_scope`,
/// monotonic `CallerReadCap`, optional explicit request scope narrowing, `effective_cwd`, and `ScopeMode`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallerScopeCap {
    source: ScopeAuthoritySource,
    active_scope: String,
    read_cap: CallerReadCap,
    explicit_read_cap: Option<CallerReadCap>,
    effective_cwd: Option<String>,
    scope_mode: ScopeMode,
}

fn derive_cwd_raw_scope(cwd: &str) -> Result<String, ControlPlaneError> {
    let path = Path::new(cwd);
    match resolve_project_scope_for_cwd(path) {
        Ok(CwdScopeResolution::ProjectScope(resolved)) => Ok(resolved.scope_id),
        Ok(CwdScopeResolution::NonProjectPath)
        | Err(CwdScopeError::NotAbsolute)
        | Err(CwdScopeError::NotDirectory)
        | Err(CwdScopeError::PermissionDenied) => Ok(DEFAULT_SCOPE_ID.to_string()),
        Err(CwdScopeError::Missing) => match resolve_missing_workspace_scope(path) {
            CwdScopeResolution::ProjectScope(resolved) => Ok(resolved.scope_id),
            CwdScopeResolution::NonProjectPath => Ok(DEFAULT_SCOPE_ID.to_string()),
        },
        Err(CwdScopeError::GitProbeFailed(msg)) | Err(CwdScopeError::Io(msg)) => {
            Err(ControlPlaneError::Internal(format!(
                "failed to resolve scope for cwd '{cwd}': {msg}"
            )))
        }
    }
}

fn lookup_session_scope(
    store: &Store,
    facts: &RequestFacts,
) -> Result<Option<String>, ControlPlaneError> {
    let Some(sid) = facts
        .header_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let sess = store
        .get_session(sid)
        .map_err(|e| ControlPlaneError::Internal(format!("lookup session '{sid}': {e}")))?;
    Ok(sess
        .map(|s| s.scope_id)
        .filter(|s| !s.trim().is_empty() && !is_scope_filter_keyword(s)))
}

fn resolve_authority_raw_scope(
    store: &Store,
    facts: &RequestFacts,
    body_cwd: Option<&str>,
    header_cwd_beats_session: bool,
) -> Result<(ScopeAuthoritySource, String), ControlPlaneError> {
    if let Some(hdr) = facts
        .header_scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_scope_filter_keyword(s))
    {
        return Ok((ScopeAuthoritySource::HeaderScope, hdr.to_string()));
    }
    if let Some(cwd) = body_cwd {
        return Ok((ScopeAuthoritySource::BodyCwd, derive_cwd_raw_scope(cwd)?));
    }
    let header_cwd = facts
        .header_cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if header_cwd_beats_session {
        if let Some(cwd) = header_cwd {
            return Ok((ScopeAuthoritySource::HeaderCwd, derive_cwd_raw_scope(cwd)?));
        }
        if let Some(scope_id) = lookup_session_scope(store, facts)? {
            return Ok((ScopeAuthoritySource::SessionScope, scope_id));
        }
    } else {
        if let Some(scope_id) = lookup_session_scope(store, facts)? {
            return Ok((ScopeAuthoritySource::SessionScope, scope_id));
        }
        if let Some(cwd) = header_cwd {
            return Ok((ScopeAuthoritySource::HeaderCwd, derive_cwd_raw_scope(cwd)?));
        }
    }
    Ok((
        ScopeAuthoritySource::UnscopedAmbient,
        DEFAULT_SCOPE_ID.to_string(),
    ))
}

impl CallerScopeCap {
    /// Single fallible entry point deriving caller scope provenance, concrete `active_scope`,
    /// and monotonic [`CallerReadCap`] from validated [`RequestFacts`] and [`ScopePreset`].
    pub fn derive(
        store: &Store,
        facts: &RequestFacts,
        preset: ScopePreset<'_>,
        requested_read_scope: Option<&str>,
    ) -> Result<Self, ControlPlaneError> {
        let is_ws_action = matches!(preset, ScopePreset::WorkstreamAction { .. });
        let body_cwd_norm = match preset {
            ScopePreset::WorkstreamAction { body_cwd } => body_cwd
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(canonicalize_existing_cwd),
            ScopePreset::CollectionRead | ScopePreset::ScopedAction => None,
        };
        let effective_cwd = body_cwd_norm.clone().or_else(|| {
            facts
                .header_cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        });
        let (source, raw_active) =
            resolve_authority_raw_scope(store, facts, body_cwd_norm.as_deref(), is_ws_action)?;
        let active_scope =
            WriteScopeTarget::from_candidate_or_fallback(store, Some(&raw_active), DEFAULT_SCOPE_ID)?
                .into_string();
        let scope_mode = store.live_config().scope_mode;
        let req_clean = requested_read_scope.map(str::trim).filter(|s| !s.is_empty());

        let raw_filter = if matches!(
            preset,
            ScopePreset::CollectionRead | ScopePreset::WorkstreamAction { .. }
        ) && source == ScopeAuthoritySource::UnscopedAmbient
            && req_clean.is_none()
        {
            ScopeFilter::All
        } else {
            build_scope_filter(&active_scope, scope_mode, req_clean)
        };
        let canonical_filter = store
            .try_resolve_scope_filter(raw_filter)
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
        let explicit_read_cap = if let Some(req) = req_clean {
            let explicit_raw = build_scope_filter(&active_scope, scope_mode, Some(req));
            let explicit_canon = store
                .try_resolve_scope_filter(explicit_raw)
                .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
            Some(CallerReadCap::from_canonical_filter(explicit_canon))
        } else {
            None
        };

        Ok(Self {
            source,
            active_scope,
            read_cap: CallerReadCap::from_canonical_filter(canonical_filter),
            explicit_read_cap,
            effective_cwd,
            scope_mode,
        })
    }

    pub fn source(&self) -> ScopeAuthoritySource {
        self.source
    }

    pub fn active_scope(&self) -> &str {
        &self.active_scope
    }

    pub fn read_cap(&self) -> &CallerReadCap {
        &self.read_cap
    }

    pub fn read_filter(&self) -> &ScopeFilter {
        self.read_cap.filter()
    }

    pub fn effective_cwd(&self) -> Option<&str> {
        self.effective_cwd.as_deref()
    }

    pub fn scope_mode(&self) -> ScopeMode {
        self.scope_mode
    }

    /// Derive the caller's ambient read capability (ignoring any per-request query/body `scope`
    /// override) without repeating session lookup or CWD git subprocess queries.
    pub fn ambient_read_cap(
        &self,
        store: &Store,
        default_all_when_unscoped: bool,
    ) -> Result<CallerReadCap, ControlPlaneError> {
        if self.source == ScopeAuthoritySource::UnscopedAmbient && default_all_when_unscoped {
            return Ok(CallerReadCap::from_canonical_filter(ScopeFilter::All));
        }
        let raw = build_scope_filter(&self.active_scope, self.scope_mode, None);
        let canonical = store
            .try_resolve_scope_filter(raw)
            .map_err(|e| ControlPlaneError::Internal(e.to_string()))?;
        Ok(CallerReadCap::from_canonical_filter(canonical))
    }

    /// Derive the monotonic effective read capability for mutation/write-adjacent actions:
    /// `ambient_read_cap ∩ explicit_requested_read_cap` (when explicitly provided).
    /// - Unscoped callers (`ambient = All` when `default_all_when_unscoped = true`) preserve
    ///   full access when no explicit `body.scope`/`query.scope` was supplied (even under
    ///   `ScopePreset::ScopedAction`), and narrow cleanly when an explicit scope IS supplied.
    /// - Scoped callers (`ambient = Layered(A)`) can NEVER widen via `body.scope = "all"`
    ///   (`Layered(A) ∩ All = Layered(A)`) and are rejected (`403 Forbidden`) when attempting to
    ///   pivot to a disjoint project (`Layered(A) ∩ Exact(B) = Empty`).
    pub fn monotonic_mutation_read_cap(
        &self,
        store: &Store,
        default_all_when_unscoped: bool,
    ) -> Result<CallerReadCap, ControlPlaneError> {
        let ambient = self.ambient_read_cap(store, default_all_when_unscoped)?;
        let Some(explicit) = self.explicit_read_cap.as_ref() else {
            return Ok(ambient);
        };
        match ambient.intersect(store, explicit.filter())? {
            ScopeIntersection::Allowed(eff) => Ok(eff),
            ScopeIntersection::Empty => Err(ControlPlaneError::Forbidden(format!(
                "requested scope '{}' is outside caller scope '{}'",
                explicit.filter().display_label(),
                ambient.filter().display_label()
            ))),
        }
    }

    /// Canonical effective authority capability for entity-addressed reads and writes:
    /// `UnscopedAmbient` -> `All` (unless explicitly narrowed), `HeaderScope(personal)` -> `Exact(personal)`,
    /// project-scoped -> `Layered(project)` intersected monotonically with any explicit request scope.
    pub fn effective_authority_cap(&self, store: &Store) -> Result<CallerReadCap, ControlPlaneError> {
        self.monotonic_mutation_read_cap(store, true)
    }

    /// Narrow an active context scope to an exact single-scope filter (used for folder/asset
    /// classification writes so project mutations never accidentally rewrite `personal` assets).
    pub fn exact_active_scope_filter(&self) -> ScopeFilter {
        ScopeFilter::Exact {
            scope_id: self.active_scope.clone(),
        }
    }

    /// Resolve a validated concrete [`WriteScopeTarget`] honoring optional explicit override
    /// (`S4_09` keyword-ignoring fallback to `self.active_scope()`).
    pub fn write_target(
        &self,
        store: &Store,
        explicit_override: Option<&str>,
    ) -> Result<WriteScopeTarget, ControlPlaneError> {
        WriteScopeTarget::from_candidate_or_fallback(store, explicit_override, &self.active_scope)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel_core::ops::{ActorRef, OpPayload};
    use std::process::Command;

    fn test_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn scope_intersection_and_require_subset_satisfy_exact_set_algebra_over_all_6x6_pairs() {
        let (_dir, store) = test_store();
        let filters = [
            ScopeFilter::All,
            ScopeFilter::Exact {
                scope_id: "project:example.com/a".into(),
            },
            ScopeFilter::Exact {
                scope_id: "project:example.com/b".into(),
            },
            ScopeFilter::Exact {
                scope_id: DEFAULT_SCOPE_ID.into(),
            },
            ScopeFilter::Layered {
                project: "project:example.com/a".into(),
            },
            ScopeFilter::Layered {
                project: "project:example.com/b".into(),
            },
        ];
        let universe = [
            "project:example.com/a",
            "project:example.com/b",
            "project:example.com/c",
            DEFAULT_SCOPE_ID,
        ];
        let matches_inter = |inter: &ScopeIntersection, s: &str| match inter {
            ScopeIntersection::Empty => false,
            ScopeIntersection::Allowed(cap) => cap.matches(s),
        };

        // 1. Exact membership, commutativity, idempotence, and subset equivalence across all 36 pairs
        for a in &filters {
            let cap_a = CallerReadCap::from_canonical_filter(a.clone());
            assert_eq!(
                cap_a.intersect(&store, a).unwrap(),
                ScopeIntersection::Allowed(cap_a.clone()),
                "idempotence failed for {a:?}"
            );
            for b in &filters {
                let cap_b = CallerReadCap::from_canonical_filter(b.clone());
                let ab = cap_a.intersect(&store, b).unwrap();
                let ba = cap_b.intersect(&store, a).unwrap();
                assert_eq!(ab, ba, "commutativity failed for {a:?} ∩ {b:?}");
                for s in universe {
                    assert_eq!(
                        matches_inter(&ab, s),
                        a.matches(s) && b.matches(s),
                        "membership failed for ({a:?} ∩ {b:?}) on {s}"
                    );
                }
                let subset_ok = cap_a.require_subset(&store, b).is_ok();
                let expected_subset = ab == ScopeIntersection::Allowed(cap_b.clone());
                assert_eq!(
                    subset_ok, expected_subset,
                    "require_subset diverged from intersection for {b:?} ⊆ {a:?}"
                );
            }
        }

        // 2. Associativity over all 6^3 = 216 triples
        for a in &filters {
            let cap_a = CallerReadCap::from_canonical_filter(a.clone());
            for b in &filters {
                let cap_b = CallerReadCap::from_canonical_filter(b.clone());
                for c in &filters {
                    let left = match cap_a.intersect(&store, b).unwrap() {
                        ScopeIntersection::Empty => ScopeIntersection::Empty,
                        ScopeIntersection::Allowed(ab) => ab.intersect(&store, c).unwrap(),
                    };
                    let right = match cap_b.intersect(&store, c).unwrap() {
                        ScopeIntersection::Empty => ScopeIntersection::Empty,
                        ScopeIntersection::Allowed(bc) => cap_a.intersect(&store, bc.filter()).unwrap(),
                    };
                    assert_eq!(left, right, "associativity failed for ({a:?}, {b:?}, {c:?})");
                }
            }
        }
    }

    #[test]
    fn caller_scope_cap_derive_precedence_redirects_cwd_and_write_targets() {
        let (_dir, store) = test_store();
        let repo_a = tempfile::tempdir().unwrap();
        Command::new("git")
            .current_dir(repo_a.path())
            .arg("init")
            .output()
            .unwrap();
        Command::new("git")
            .current_dir(repo_a.path())
            .args(["remote", "add", "origin", "https://example.com/demo/alpha.git"])
            .output()
            .unwrap();
        let repo_b = tempfile::tempdir().unwrap();
        Command::new("git")
            .current_dir(repo_b.path())
            .arg("init")
            .output()
            .unwrap();
        Command::new("git")
            .current_dir(repo_b.path())
            .args(["remote", "add", "origin", "https://example.com/demo/beta.git"])
            .output()
            .unwrap();

        // Redirect old_alpha -> project:example.com/demo/alpha
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::ScopeMerged {
                    from_scope: "project:example.com/demo/old-alpha".into(),
                    to_scope: "project:example.com/demo/alpha".into(),
                    timestamp: "2026-02-12T00:00:00Z".into(),
                }],
            )
            .unwrap();
        store
            .upsert_session(
                "ses-redirect",
                "cli",
                "/tmp",
                "/tmp",
                "project:example.com/demo/old-alpha",
            )
            .unwrap();

        // 1. UnscopedAmbient: CollectionRead => All, ScopedAction => Exact(personal)
        let empty_facts = RequestFacts::default();
        let cap_col = CallerScopeCap::derive(&store, &empty_facts, ScopePreset::CollectionRead, None).unwrap();
        assert_eq!(cap_col.source(), ScopeAuthoritySource::UnscopedAmbient);
        assert_eq!(cap_col.active_scope(), "personal");
        assert_eq!(cap_col.read_filter(), &ScopeFilter::All);

        let cap_act = CallerScopeCap::derive(&store, &empty_facts, ScopePreset::ScopedAction, None).unwrap();
        assert_eq!(cap_act.source(), ScopeAuthoritySource::UnscopedAmbient);
        assert_eq!(cap_act.active_scope(), "personal");
        assert_eq!(
            cap_act.read_filter(),
            &ScopeFilter::Exact {
                scope_id: "personal".into()
            }
        );

        // 2. CWD-only CollectionRead derives project scope & never widens to All
        let cwd_facts = RequestFacts {
            header_cwd: Some(repo_a.path().to_string_lossy().to_string()),
            ..Default::default()
        };
        let cap_cwd = CallerScopeCap::derive(&store, &cwd_facts, ScopePreset::CollectionRead, None).unwrap();
        assert_eq!(cap_cwd.source(), ScopeAuthoritySource::HeaderCwd);
        assert_eq!(cap_cwd.active_scope(), "project:example.com/demo/alpha");
        assert_eq!(
            cap_cwd.read_filter(),
            &ScopeFilter::Layered {
                project: "project:example.com/demo/alpha".into()
            }
        );

        // 3. WorkstreamAction: HeaderScope > BodyCwd > HeaderCwd > SessionScope; UnscopedAmbient -> All
        let cap_ws_unscoped = CallerScopeCap::derive(
            &store,
            &empty_facts,
            ScopePreset::WorkstreamAction { body_cwd: None },
            None,
        )
        .unwrap();
        assert_eq!(cap_ws_unscoped.source(), ScopeAuthoritySource::UnscopedAmbient);
        assert_eq!(cap_ws_unscoped.active_scope(), "personal");
        assert_eq!(cap_ws_unscoped.read_filter(), &ScopeFilter::All);

        let sess_only = RequestFacts {
            header_session_id: Some("ses-redirect".into()),
            ..Default::default()
        };
        let cap_sess_only = CallerScopeCap::derive(
            &store,
            &sess_only,
            ScopePreset::WorkstreamAction { body_cwd: None },
            None,
        )
        .unwrap();
        assert_eq!(cap_sess_only.source(), ScopeAuthoritySource::SessionScope);
        assert_eq!(cap_sess_only.active_scope(), "project:example.com/demo/alpha");

        let sess_and_cwd = RequestFacts {
            header_session_id: Some("ses-redirect".into()),
            header_cwd: Some(repo_b.path().to_string_lossy().to_string()),
            ..Default::default()
        };
        let cap_hdr_cwd = CallerScopeCap::derive(
            &store,
            &sess_and_cwd,
            ScopePreset::WorkstreamAction { body_cwd: None },
            None,
        )
        .unwrap();
        assert_eq!(cap_hdr_cwd.source(), ScopeAuthoritySource::HeaderCwd);
        assert_eq!(cap_hdr_cwd.active_scope(), "project:example.com/demo/beta");

        // Non-WorkstreamAction (CollectionRead/ScopedAction) keeps SessionScope > HeaderCwd
        let cap_col_sess = CallerScopeCap::derive(
            &store,
            &sess_and_cwd,
            ScopePreset::CollectionRead,
            None,
        )
        .unwrap();
        assert_eq!(cap_col_sess.source(), ScopeAuthoritySource::SessionScope);
        assert_eq!(cap_col_sess.active_scope(), "project:example.com/demo/alpha");

        // Remote SSH missing workspace hashes deterministically (matching hooks)
        let missing_ssh = RequestFacts {
            header_cwd: Some("/workspace/remote-ssh-demo".into()),
            ..Default::default()
        };
        let cap_ssh = CallerScopeCap::derive(
            &store,
            &missing_ssh,
            ScopePreset::WorkstreamAction { body_cwd: None },
            None,
        )
        .unwrap();
        assert!(cap_ssh.active_scope().starts_with("project:local/remote-ssh-demo-"));

        let cap_body_cwd = CallerScopeCap::derive(
            &store,
            &sess_and_cwd,
            ScopePreset::WorkstreamAction {
                body_cwd: Some(&repo_b.path().to_string_lossy()),
            },
            None,
        )
        .unwrap();
        assert_eq!(cap_body_cwd.source(), ScopeAuthoritySource::BodyCwd);
        assert_eq!(cap_body_cwd.active_scope(), "project:example.com/demo/beta");

        let hdr_overrides_all = RequestFacts {
            header_scope: Some("project:example.com/demo/old-alpha".into()),
            ..sess_and_cwd
        };
        let cap_hdr = CallerScopeCap::derive(
            &store,
            &hdr_overrides_all,
            ScopePreset::WorkstreamAction {
                body_cwd: Some(&repo_b.path().to_string_lossy()),
            },
            None,
        )
        .unwrap();
        assert_eq!(cap_hdr.source(), ScopeAuthoritySource::HeaderScope);
        assert_eq!(cap_hdr.active_scope(), "project:example.com/demo/alpha");

        // 4. WriteScopeTarget rejects filter keywords on strict & falls back cleanly on S4_09
        for kw in ["", "   ", "all", "*", "project", "layered", "default"] {
            assert!(WriteScopeTarget::try_from_strict(&store, kw).is_err());
            let wt = cap_hdr.write_target(&store, Some(kw)).unwrap();
            assert_eq!(wt.as_str(), "project:example.com/demo/alpha");
        }
        assert_eq!(
            WriteScopeTarget::try_from_strict(&store, "project:example.com/demo/old-alpha")
                .unwrap()
                .as_str(),
            "project:example.com/demo/alpha"
        );

        // 5. Redirect-aware intersection & subset check
        let exact_old = ScopeFilter::Exact {
            scope_id: "project:example.com/demo/old-alpha".into(),
        };
        let inter = cap_cwd.read_cap().intersect(&store, &exact_old).unwrap();
        assert_eq!(
            inter,
            ScopeIntersection::Allowed(CallerReadCap::from_canonical_filter(ScopeFilter::Exact {
                scope_id: "project:example.com/demo/alpha".into()
            }))
        );
        assert!(cap_cwd.read_cap().require_subset(&store, &exact_old).is_ok());
        assert!(cap_cwd
            .read_cap()
            .require_subset(&store, &ScopeFilter::All)
            .is_err());

        // 6. 3-concept authority cap & ensure_entity_in_scope (no foreign scope leak)
        let eff_unscoped = cap_act.effective_authority_cap(&store).unwrap();
        assert_eq!(
            eff_unscoped.filter(),
            &ScopeFilter::All,
            "unscoped ScopedAction (Web UI All Scopes) must preserve All authority"
        );
        assert_eq!(cap_act.active_scope(), "personal");

        let cap_unscoped_narrow = CallerScopeCap::derive(
            &store,
            &empty_facts,
            ScopePreset::ScopedAction,
            Some("project:example.com/demo/alpha"),
        )
        .unwrap();
        assert_eq!(
            cap_unscoped_narrow.effective_authority_cap(&store).unwrap().filter(),
            &ScopeFilter::Exact {
                scope_id: "project:example.com/demo/alpha".into()
            }
        );

        let alpha_facts = RequestFacts {
            header_scope: Some("project:example.com/demo/alpha".into()),
            ..Default::default()
        };
        let cap_alpha_widen = CallerScopeCap::derive(
            &store,
            &alpha_facts,
            ScopePreset::ScopedAction,
            Some("all"),
        )
        .unwrap();
        assert_eq!(
            cap_alpha_widen.effective_authority_cap(&store).unwrap().filter(),
            &ScopeFilter::Layered {
                project: "project:example.com/demo/alpha".into()
            },
            "project:A caller requesting scope=all must stay monotonically bounded to Layered(A)"
        );

        let cap_alpha_pivot = CallerScopeCap::derive(
            &store,
            &alpha_facts,
            ScopePreset::ScopedAction,
            Some("project:example.com/demo/beta"),
        )
        .unwrap();
        assert!(matches!(
            cap_alpha_pivot.effective_authority_cap(&store),
            Err(ControlPlaneError::Forbidden(_))
        ));

        let personal_facts = RequestFacts {
            header_scope: Some("personal".into()),
            ..Default::default()
        };
        let cap_personal =
            CallerScopeCap::derive(&store, &personal_facts, ScopePreset::ScopedAction, None)
                .unwrap();
        let eff_personal = cap_personal.effective_authority_cap(&store).unwrap();
        assert_eq!(
            eff_personal.filter(),
            &ScopeFilter::Exact {
                scope_id: "personal".into()
            }
        );
        let deny_err = eff_personal
            .ensure_entity_in_scope(&store, "memory", "alpha.secret", "project:example.com/demo/alpha")
            .unwrap_err();
        assert!(matches!(deny_err, ControlPlaneError::Forbidden(_)));
        assert!(
            !deny_err.to_string().contains("project:example.com/demo/alpha"),
            "403 error message must NOT leak foreign canonical owner scope: {deny_err}"
        );
        let eff_alpha = cap_alpha_widen.effective_authority_cap(&store).unwrap();
        assert!(eff_alpha
            .ensure_entity_in_scope(&store, "memory", "m.old", "project:example.com/demo/old-alpha")
            .is_ok());
    }
}
