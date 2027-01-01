import { useMemo, useRef, useState, type MutableRefObject } from 'react';

export interface RecordConflictOptions<TRecord> {
  rejectedExpected?: unknown;
  explicitRev?: unknown;
  explicitRecord?: TRecord | null;
  observedPropRev?: unknown;
}

export interface ConflictRevisionTracker<TRecord = unknown> {
  baseRevision: string;
  baseRevisionRef: MutableRefObject<string>;
  conflictRevisionRef: MutableRefObject<string | null>;
  conflictRecordRef: MutableRefObject<TRecord | null>;
  hasAuthoritative: boolean;
  isFreshCandidate: (rev: unknown) => rev is string;
  isObsolete: (rev: unknown) => boolean;
  resetSession: (baseRev: unknown) => void;
  rebaseSession: (baseRev: unknown) => void;
  advanceBase: (nextRev: unknown) => void;
  clearActiveConflict: () => void;
  beginSaveAttempt: (observedPropRev?: unknown) => void;
  captureAuthorityGen: () => number;
  recordConflict: (opts: RecordConflictOptions<TRecord>) => string | null;
  acceptFetchedCandidate: (
    rev: unknown,
    record?: TRecord | null,
    expectedAuthorityGen?: number
  ) => boolean;
  observePropRevision: (propRev: unknown, conflictActive: boolean, saving?: boolean) => boolean;
  canUseFallbackRecord: (rev: unknown) => boolean;
  canOverwriteWith: (fallbackPropRev?: unknown) => boolean;
  resolveOverwriteRevision: (fallbackPropRev?: unknown) => string | null;
}

interface TrackerRefs<TRecord> {
  baseRevisionRef: MutableRefObject<string>;
  obsoleteRevisionsRef: MutableRefObject<Set<string>>;
  preSubmitObservedRef: MutableRefObject<Set<string>>;
  activeSavePrePropsRef: MutableRefObject<Set<string>>;
  inFlightObservedRef: MutableRefObject<Set<string>>;
  conflictRevisionRef: MutableRefObject<string | null>;
  conflictRecordRef: MutableRefObject<TRecord | null>;
  conflictPropBaselineRef: MutableRefObject<string | null>;
  conflictAmbiguousRef: MutableRefObject<boolean>;
  authorityGenRef: MutableRefObject<number>;
}

function asNonEmptyRevision(rev: unknown): string | null {
  return typeof rev === 'string' && rev.trim().length > 0 ? rev : null;
}

function isRevisionFresh<TRecord>(refs: TrackerRefs<TRecord>, rev: unknown): rev is string {
  const valid = asNonEmptyRevision(rev);
  return Boolean(
    valid &&
      valid !== refs.baseRevisionRef.current &&
      !refs.obsoleteRevisionsRef.current.has(valid)
  );
}

function applyConflictRecord<TRecord>(
  refs: TrackerRefs<TRecord>,
  opts: RecordConflictOptions<TRecord>,
  setHasAuthoritative: (v: boolean) => void
): string | null {
  refs.authorityGenRef.current += 1;
  const rejected = asNonEmptyRevision(opts.rejectedExpected);
  if (rejected) refs.obsoleteRevisionsRef.current.add(rejected);
  const auth = isRevisionFresh(refs, opts.explicitRev) ? opts.explicitRev : null;
  if (auth) {
    // Causal happens-before: every revision observed strictly BEFORE this save attempt began
    // is causally older than the server's explicit conflict revision `auth`.
    for (const preRev of refs.activeSavePrePropsRef.current) {
      if (preRev !== auth) refs.obsoleteRevisionsRef.current.add(preRev);
    }
  }
  const obs = asNonEmptyRevision(opts.observedPropRev);
  const disagreesWithAuth = (rev: string | null): boolean =>
    Boolean(
      auth &&
        rev &&
        rev !== auth &&
        !refs.activeSavePrePropsRef.current.has(rev) &&
        isRevisionFresh(refs, rev)
    );
  const concurrentDisagrees =
    disagreesWithAuth(obs) ||
    Array.from(refs.inFlightObservedRef.current).some((rev) => disagreesWithAuth(rev));
  refs.inFlightObservedRef.current.clear();
  if (auth) refs.preSubmitObservedRef.current.add(auth);
  if (obs) refs.preSubmitObservedRef.current.add(obs);
  const authoritativeAuth = auth && !concurrentDisagrees ? auth : null;
  refs.conflictAmbiguousRef.current = Boolean(auth && concurrentDisagrees);
  refs.conflictPropBaselineRef.current = obs;
  refs.conflictRevisionRef.current = authoritativeAuth;
  // Withhold conflict authority & cached record when concurrent in-flight SSE revisions disagree.
  refs.conflictRecordRef.current =
    authoritativeAuth && opts.explicitRecord ? opts.explicitRecord : null;
  setHasAuthoritative(Boolean(authoritativeAuth));
  return authoritativeAuth;
}

function applyObservedPropRevision<TRecord>(
  refs: TrackerRefs<TRecord>,
  propRev: unknown,
  conflictActive: boolean,
  saving: boolean,
  setHasAuthoritative: (v: boolean) => void
): boolean {
  const valid = asNonEmptyRevision(propRev);
  if (!valid) return false;
  // Always record in session history for FUTURE save snapshots (never alters activeSavePrePropsRef).
  refs.preSubmitObservedRef.current.add(valid);
  if (saving) refs.inFlightObservedRef.current.add(valid);
  if (!conflictActive) return false;
  if (valid === refs.conflictPropBaselineRef.current) return false;
  refs.conflictPropBaselineRef.current = valid;
  if (!isRevisionFresh(refs, valid)) return false;
  refs.authorityGenRef.current += 1;
  refs.conflictAmbiguousRef.current = false;
  if (refs.conflictRevisionRef.current !== valid) {
    refs.conflictRevisionRef.current = valid;
    refs.conflictRecordRef.current = null;
  }
  setHasAuthoritative(true);
  return true;
}

function applyAcceptFetchedCandidate<TRecord>(
  refs: TrackerRefs<TRecord>,
  rev: unknown,
  record: TRecord | null | undefined,
  expectedAuthorityGen: number | undefined,
  setHasAuthoritative: (v: boolean) => void
): boolean {
  if (
    expectedAuthorityGen !== undefined &&
    expectedAuthorityGen !== refs.authorityGenRef.current
  ) {
    return false;
  }
  if (!isRevisionFresh(refs, rev)) return false;
  const prevConflict = refs.conflictRevisionRef.current;
  if (prevConflict && prevConflict !== rev) refs.obsoleteRevisionsRef.current.add(prevConflict);
  refs.conflictAmbiguousRef.current = false;
  refs.preSubmitObservedRef.current.add(rev);
  refs.conflictRevisionRef.current = rev;
  if (record !== undefined) refs.conflictRecordRef.current = record;
  setHasAuthoritative(true);
  return true;
}

function applySessionTransition<TRecord>(
  refs: TrackerRefs<TRecord>,
  nextBaseRev: unknown,
  preserveObsolete: boolean,
  setBaseRevision: (v: string) => void,
  clearActiveConflict: () => void
) {
  const valid = asNonEmptyRevision(nextBaseRev) ?? '';
  refs.authorityGenRef.current += 1;
  if (preserveObsolete) {
    const prev = refs.baseRevisionRef.current;
    if (prev && prev !== valid) refs.obsoleteRevisionsRef.current.add(prev);
    const prevConflict = refs.conflictRevisionRef.current;
    if (prevConflict && prevConflict !== valid) refs.obsoleteRevisionsRef.current.add(prevConflict);
    if (valid) refs.obsoleteRevisionsRef.current.delete(valid);
  } else {
    refs.obsoleteRevisionsRef.current.clear();
  }
  refs.preSubmitObservedRef.current.clear();
  if (valid) refs.preSubmitObservedRef.current.add(valid);
  refs.activeSavePrePropsRef.current.clear();
  refs.inFlightObservedRef.current.clear();
  refs.baseRevisionRef.current = valid;
  setBaseRevision(valid);
  clearActiveConflict();
}

function applyAdvanceBase<TRecord>(
  refs: TrackerRefs<TRecord>,
  nextRev: unknown,
  setBaseRevision: (v: string) => void
) {
  const valid = asNonEmptyRevision(nextRev);
  if (!valid) return;
  refs.authorityGenRef.current += 1;
  const prev = refs.baseRevisionRef.current;
  if (prev && prev !== valid) refs.obsoleteRevisionsRef.current.add(prev);
  refs.obsoleteRevisionsRef.current.delete(valid);
  refs.preSubmitObservedRef.current.add(valid);
  refs.baseRevisionRef.current = valid;
  setBaseRevision(valid);
}

function buildTrackerActions<TRecord>(
  refs: TrackerRefs<TRecord>,
  setBaseRevision: (v: string) => void,
  setHasAuthoritative: (v: boolean) => void
) {
  const clearActiveConflict = () => {
    refs.conflictRevisionRef.current = null;
    refs.conflictRecordRef.current = null;
    refs.conflictPropBaselineRef.current = null;
    refs.conflictAmbiguousRef.current = false;
    setHasAuthoritative(false);
  };
  const resolveOverwriteRevision = (fallbackPropRev?: unknown): string | null => {
    if (isRevisionFresh(refs, refs.conflictRevisionRef.current)) return refs.conflictRevisionRef.current;
    if (
      !refs.conflictAmbiguousRef.current &&
      fallbackPropRev !== undefined &&
      isRevisionFresh(refs, fallbackPropRev)
    ) {
      return fallbackPropRev;
    }
    return null;
  };
  const canUseFallbackRecord = (rev: unknown): boolean =>
    !refs.conflictAmbiguousRef.current &&
    isRevisionFresh(refs, rev) &&
    (!refs.conflictRevisionRef.current || rev === refs.conflictRevisionRef.current);
  return {
    isFreshCandidate: (rev: unknown): rev is string => isRevisionFresh(refs, rev),
    isObsolete: (rev: unknown) => {
      const valid = asNonEmptyRevision(rev);
      return valid !== null && refs.obsoleteRevisionsRef.current.has(valid);
    },
    clearActiveConflict,
    resetSession: (nextBaseRev: unknown) =>
      applySessionTransition(refs, nextBaseRev, false, setBaseRevision, clearActiveConflict),
    rebaseSession: (nextBaseRev: unknown) =>
      applySessionTransition(refs, nextBaseRev, true, setBaseRevision, clearActiveConflict),
    advanceBase: (nextRev: unknown) => applyAdvanceBase(refs, nextRev, setBaseRevision),
    beginSaveAttempt: (observedPropRev?: unknown) => {
      const snapshot = new Set(refs.preSubmitObservedRef.current);
      const validProp = asNonEmptyRevision(observedPropRev);
      if (validProp) snapshot.add(validProp);
      refs.activeSavePrePropsRef.current = snapshot;
      refs.inFlightObservedRef.current.clear();
    },
    captureAuthorityGen: () => refs.authorityGenRef.current,
    recordConflict: (opts: RecordConflictOptions<TRecord>) =>
      applyConflictRecord(refs, opts, setHasAuthoritative),
    acceptFetchedCandidate: (
      rev: unknown,
      record?: TRecord | null,
      expectedAuthorityGen?: number
    ): boolean =>
      applyAcceptFetchedCandidate(refs, rev, record, expectedAuthorityGen, setHasAuthoritative),
    observePropRevision: (propRev: unknown, conflictActive: boolean, saving = false) =>
      applyObservedPropRevision(refs, propRev, conflictActive, saving, setHasAuthoritative),
    canUseFallbackRecord,
    resolveOverwriteRevision,
  };
}

/**
 * Single semantic authority for OCC conflict revisions and obsolete-revision tracking
 * across editable drafts. Enforces causal happens-before:
 * - Superseded draft bases and 409-rejected expected_revisions are permanently obsolete.
 * - Pre-submit observed props causally older than an explicit server conflict revision are
 *   obsoleted without ever blacklisting newer revisions arriving concurrently during a save.
 * - All revision arguments are runtime-validated so malformed 409 payloads never throw.
 */
export function useConflictRevisionTracker<TRecord = unknown>(
  initialBaseRevision = ''
): ConflictRevisionTracker<TRecord> {
  const [baseRevision, setBaseRevision] = useState(initialBaseRevision);
  const [hasAuthoritative, setHasAuthoritative] = useState(false);
  const refsRef = useRef<TrackerRefs<TRecord> | null>(null);
  if (!refsRef.current) {
    refsRef.current = {
      baseRevisionRef: { current: initialBaseRevision },
      obsoleteRevisionsRef: { current: new Set<string>() },
      preSubmitObservedRef: { current: new Set<string>() },
      activeSavePrePropsRef: { current: new Set<string>() },
      inFlightObservedRef: { current: new Set<string>() },
      conflictRevisionRef: { current: null },
      conflictRecordRef: { current: null },
      conflictPropBaselineRef: { current: null },
      conflictAmbiguousRef: { current: false },
      authorityGenRef: { current: 0 },
    };
  }
  const refs = refsRef.current;
  const actions = useMemo(
    () => buildTrackerActions(refs, setBaseRevision, setHasAuthoritative),
    [refs]
  );

  return {
    baseRevision,
    baseRevisionRef: refs.baseRevisionRef,
    conflictRevisionRef: refs.conflictRevisionRef,
    conflictRecordRef: refs.conflictRecordRef,
    hasAuthoritative,
    ...actions,
    canOverwriteWith: (fallbackPropRev?: unknown): boolean =>
      Boolean(
        (hasAuthoritative && actions.isFreshCandidate(refs.conflictRevisionRef.current)) ||
          actions.resolveOverwriteRevision(fallbackPropRev)
      ),
  };
}
