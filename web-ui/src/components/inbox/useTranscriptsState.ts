import { useEffect, useRef, useState, type Dispatch, type SetStateAction } from 'react';
import { api, ApiError, formatApiError, getActiveSpace } from '../../lib/api';
import { useLatestRequest } from '../../lib/useLatestRequest';
import type {
  CrossEntityHit,
  TranscriptPurgeResult,
  TranscriptSessionSummary,
  TranscriptTurn,
} from '../../types';

export function parseTurnRef(turnRef: string): { sessionId: string; targetTurn: number | null } {
  const trimmed = turnRef.trim();
  const hashIdx = trimmed.lastIndexOf('#');
  if (hashIdx > 0) {
    const head = trimmed.slice(0, hashIdx).trim();
    const tail = trimmed.slice(hashIdx + 1).trim();
    if (head.length > 0 && /^\d+$/.test(tail)) {
      const turnNum = Number.parseInt(tail, 10);
      if (Number.isSafeInteger(turnNum)) {
        return { sessionId: head, targetTurn: turnNum };
      }
    }
  }
  return { sessionId: trimmed, targetTurn: null };
}

function useTranscriptSearch(
  scopeGenRef: React.MutableRefObject<number>,
  setError: (err: string | null) => void,
  setRetryOp: (op: (() => Promise<void>) | null) => void
) {
  const [tSearchQuery, setTSearchQuery] = useState('');
  const [committedSearchQuery, setCommittedSearchQuery] = useState('');
  const [tSearchHits, setTSearchHits] = useState<CrossEntityHit[]>([]);
  const [searchExecuted, setSearchExecuted] = useState(false);
  const searchGuard = useLatestRequest();

  const clearSearchHits = () => {
    searchGuard.invalidate();
    setCommittedSearchQuery('');
    setTSearchHits([]);
    setSearchExecuted(false);
  };

  const handleSearchTranscripts = async () => {
    const q = tSearchQuery.trim();
    if (!q) {
      clearSearchHits();
      return;
    }
    const originSpace = getActiveSpace();
    const originScopeGen = scopeGenRef.current;
    const ticket = searchGuard.begin();
    setError(null);
    setSearchExecuted(false);
    try {
      const res = await api.searchTranscripts(q, undefined, 20);
      if (
        !searchGuard.isCurrent(ticket) ||
        getActiveSpace() !== originSpace ||
        scopeGenRef.current !== originScopeGen
      ) {
        return;
      }
      setCommittedSearchQuery(q);
      setTSearchHits(res.hits);
      setSearchExecuted(true);
      setRetryOp(null);
    } catch (err) {
      if (
        searchGuard.isCurrent(ticket) &&
        getActiveSpace() === originSpace &&
        scopeGenRef.current === originScopeGen
      ) {
        setCommittedSearchQuery('');
        setTSearchHits([]);
        setSearchExecuted(false);
        setError(formatApiError(err, 'Failed to search cold archive'));
        setRetryOp(handleSearchTranscripts);
      }
    }
  };

  return {
    tSearchQuery, setTSearchQuery, committedSearchQuery, tSearchHits, setTSearchHits, searchExecuted,
    clearSearchHits, invalidateSearch: searchGuard.invalidate, handleSearchTranscripts,
  };
}

function mergeTranscriptTurns(existing: TranscriptTurn[], incoming: TranscriptTurn[]): TranscriptTurn[] {
  const byIdx = new Map<number, TranscriptTurn>();
  for (const t of existing) byIdx.set(t.turn_index, t);
  for (const t of incoming) byIdx.set(t.turn_index, t);
  return Array.from(byIdx.values()).sort((a, b) => a.turn_index - b.turn_index);
}

async function isSelectedSessionStillLive(
  sessionId: string,
  sessions: TranscriptSessionSummary[],
  total: number,
  isUnfiltered: boolean
): Promise<TranscriptSessionSummary | 'keep' | 'purged'> {
  const inPage = sessions.find((s) => s.session_id === sessionId);
  if (inPage) return inPage.purged ? 'purged' : inPage;
  if (isUnfiltered && total <= sessions.length) return 'purged';
  try {
    const detail = await api.getTranscriptSession(sessionId, 0, 1);
    return detail.session.purged ? 'purged' : detail.session;
  } catch (err) {
    if (err instanceof ApiError && err.status === 404) return 'purged';
    return 'keep';
  }
}

interface ActiveTranscriptView {
  session: TranscriptSessionSummary;
  turns: TranscriptTurn[];
  highlightTurnIdx: number | null;
}

function resolveNextTranscriptView(
  prev: ActiveTranscriptView | null,
  detail: { session: TranscriptSessionSummary; turns: TranscriptTurn[] },
  sessionId: string,
  targetTurn: number | null,
  merge?: boolean
): ActiveTranscriptView {
  const keepMerge = Boolean(merge && prev && prev.session.session_id === sessionId);
  return {
    session: detail.session,
    turns: keepMerge && prev ? mergeTranscriptTurns(prev.turns, detail.turns) : detail.turns,
    highlightTurnIdx: keepMerge && prev ? prev.highlightTurnIdx : targetTurn,
  };
}

async function executeOpenTranscriptSession(args: {
  sessionId: string;
  targetTurn: number | null;
  limit: number;
  opts?: { fromTurn?: number; merge?: boolean; background?: boolean };
  scopeGenRef: React.MutableRefObject<number>;
  selectionGuard: ReturnType<typeof useLatestRequest>;
  selectionGenRef: React.MutableRefObject<number>;
  requestedSessionIdRef: React.MutableRefObject<string | null>;
  fgSelectionInFlightRef: React.MutableRefObject<boolean>;
  explicitFailureRef: React.MutableRefObject<boolean>;
  activeViewRef: React.MutableRefObject<ActiveTranscriptView | null>;
  setActiveView: Dispatch<SetStateAction<ActiveTranscriptView | null>>;
  setError: (err: string | null) => void;
  setRetryOp: (op: (() => Promise<void>) | null) => void;
  retrySelf: () => Promise<void>;
}) {
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  const ticket = args.selectionGuard.begin();
  const gen = ++args.selectionGenRef.current;
  const isForeground = !args.opts?.background;
  if (isForeground) {
    args.fgSelectionInFlightRef.current = true;
    args.explicitFailureRef.current = false;
  }
  const canClearError = isForeground || !args.explicitFailureRef.current;
  args.requestedSessionIdRef.current = args.sessionId;
  if (canClearError) args.setError(null);
  const fromTurn =
    args.opts?.fromTurn ?? (args.targetTurn !== null ? Math.max(0, args.targetTurn - 5) : 0);
  const isCurrent = () =>
    args.selectionGuard.isCurrent(ticket) &&
    args.selectionGenRef.current === gen &&
    args.scopeGenRef.current === originScopeGen;
  try {
    const detail = await api.getTranscriptSession(args.sessionId, fromTurn, args.limit);
    if (!isCurrent() || getActiveSpace() !== originSpace) return;
    const next = resolveNextTranscriptView(
      args.activeViewRef.current, detail, args.sessionId, args.targetTurn, args.opts?.merge
    );
    args.activeViewRef.current = next;
    args.setActiveView(next);
    if (isForeground || !args.explicitFailureRef.current) args.setRetryOp(null);
  } catch (err) {
    if (isCurrent()) {
      args.requestedSessionIdRef.current = args.activeViewRef.current?.session.session_id ?? null;
      if (isForeground) args.explicitFailureRef.current = true;
      if (getActiveSpace() === originSpace) {
        args.setError(formatApiError(err, `Failed to open session ${args.sessionId}`));
        args.setRetryOp(args.retrySelf);
      }
    }
  } finally {
    if (isForeground && args.selectionGenRef.current === gen) {
      args.fgSelectionInFlightRef.current = false;
    }
  }
}

function useSelectedTranscriptSession(
  scopeGenRef: React.MutableRefObject<number>,
  setTSearchHits: Dispatch<SetStateAction<CrossEntityHit[]>>,
  invalidateSearch: () => void,
  setError: (err: string | null) => void,
  setRetryOp: (op: (() => Promise<void>) | null) => void
) {
  const [activeView, setActiveView] = useState<ActiveTranscriptView | null>(null);
  const selectionGuard = useLatestRequest();
  const selectionGenRef = useRef(0);
  const requestedSessionIdRef = useRef<string | null>(null);
  const fgSelectionInFlightRef = useRef(false);
  const explicitFailureRef = useRef(false);
  const activeViewRef = useRef<ActiveTranscriptView | null>(null);
  activeViewRef.current = activeView;

  const clearSelectedSession = (purgedId?: string) => {
    if (purgedId) {
      invalidateSearch();
      setTSearchHits((prev) => prev.filter((hit) => parseTurnRef(hit.id).sessionId !== purgedId));
      const activeMatches = activeViewRef.current?.session.session_id === purgedId;
      const requestedMatches = requestedSessionIdRef.current === purgedId;
      if (!activeMatches && !requestedMatches) return;
      if (requestedSessionIdRef.current && !requestedMatches) {
        activeViewRef.current = null;
        setActiveView(null);
        return;
      }
    }
    selectionGuard.invalidate();
    selectionGenRef.current += 1;
    requestedSessionIdRef.current = null;
    fgSelectionInFlightRef.current = false;
    explicitFailureRef.current = false;
    activeViewRef.current = null;
    setActiveView(null);
  };

  const openTranscriptSession = (
    sessionId: string,
    targetTurn: number | null,
    limit = 60,
    opts?: { fromTurn?: number; merge?: boolean; background?: boolean }
  ): Promise<void> =>
    executeOpenTranscriptSession({
      sessionId, targetTurn, limit, opts, scopeGenRef, selectionGuard, selectionGenRef,
      requestedSessionIdRef, fgSelectionInFlightRef, explicitFailureRef, activeViewRef,
      setActiveView, setError, setRetryOp,
      retrySelf: () => openTranscriptSession(sessionId, targetTurn, limit, opts),
    });

  const updateSessionSummary = (expectedGen: number, expectedSessionId: string, updated: TranscriptSessionSummary) => {
    if (selectionGenRef.current !== expectedGen) return;
    setActiveView((prev) => {
      if (!prev || prev.session.session_id !== expectedSessionId) return prev;
      const next = { ...prev, session: updated };
      activeViewRef.current = next;
      return next;
    });
  };

  return {
    activeView, activeViewRef, selectionGenRef, requestedSessionIdRef,
    fgSelectionInFlightRef, explicitFailureRef,
    clearSelectedSession, openTranscriptSession, updateSessionSummary,
  };
}

async function reconcileSelectedSession(
  detail: ReturnType<typeof useSelectedTranscriptSession>,
  sessions: TranscriptSessionSummary[],
  total: number,
  isUnfiltered: boolean,
  isListCurrent: () => boolean,
  suppressAutoSelect: boolean
) {
  if (detail.fgSelectionInFlightRef.current || detail.explicitFailureRef.current) return;
  const curView = detail.activeViewRef.current;
  const cur = curView?.session ?? null;
  const requested = detail.requestedSessionIdRef.current;
  if (requested && (!cur || requested !== cur.session_id)) return;
  if (!cur) {
    if (suppressAutoSelect) return;
    if (sessions.length > 0) {
      await detail.openTranscriptSession(sessions[0].session_id, null, 60, { background: true });
    }
    return;
  }
  const selectionGen = detail.selectionGenRef.current;
  const check = await isSelectedSessionStillLive(cur.session_id, sessions, total, isUnfiltered);
  if (
    !isListCurrent() ||
    detail.fgSelectionInFlightRef.current ||
    detail.selectionGenRef.current !== selectionGen ||
    detail.requestedSessionIdRef.current !== cur.session_id
  ) {
    return;
  }
  if (check === 'purged') {
    detail.clearSelectedSession(cur.session_id);
    if (sessions.length > 0) {
      await detail.openTranscriptSession(sessions[0].session_id, null, 60, { background: true });
    }
  } else if (check !== 'keep') {
    if (check.turn_count !== cur.turn_count || check.last_ts !== cur.last_ts) {
      const turns = curView?.turns ?? [];
      const minTurn = turns.length > 0 ? turns[0].turn_index : 0;
      const span = Math.max(60, turns.length);
      await detail.openTranscriptSession(
        cur.session_id,
        curView?.highlightTurnIdx ?? null,
        span,
        { fromTurn: minTurn, merge: true, background: true }
      );
    } else {
      detail.updateSessionSummary(selectionGen, cur.session_id, check);
    }
  }
}

function useTranscriptPurgeAction(
  activeRef: React.MutableRefObject<boolean>,
  scopeGenRef: React.MutableRefObject<number>,
  clearSelectedSession: (id?: string) => void,
  loadTranscripts: () => Promise<void>,
  setError: (err: string | null) => void
) {
  const [purgingSession, setPurgingSession] = useState(false);
  const [purgeNotice, setPurgeNotice] = useState<TranscriptPurgeResult | null>(null);
  const purgeTokenRef = useRef<object | null>(null);

  const resetPurge = () => {
    purgeTokenRef.current = null;
    setPurgingSession(false);
    setPurgeNotice(null);
  };

  const handlePurgeSession = async (sessionId: string) => {
    if (purgeTokenRef.current !== null) return;
    const token = {};
    const originSpace = getActiveSpace();
    const originScopeGen = scopeGenRef.current;
    purgeTokenRef.current = token;
    setPurgingSession(true);
    setError(null);
    try {
      const res = await api.purgeTranscript(sessionId);
      if (getActiveSpace() !== originSpace || scopeGenRef.current !== originScopeGen) return;
      setPurgeNotice(res);
      clearSelectedSession(sessionId);
      if (activeRef.current) await loadTranscripts();
    } catch (err) {
      if (getActiveSpace() === originSpace && scopeGenRef.current === originScopeGen) {
        setError(formatApiError(err, 'Failed to purge session'));
      }
    } finally {
      if (purgeTokenRef.current === token) {
        purgeTokenRef.current = null;
        setPurgingSession(false);
      }
    }
  };

  return { purgingSession, purgeNotice, setPurgeNotice, resetPurge, handlePurgeSession };
}

function computeNextTurnsRange(cur: ActiveTranscriptView): { fromTurn: number; limit: number } | null {
  const minTurn = cur.turns.length > 0 ? cur.turns[0].turn_index : 0;
  const maxTurn = cur.turns.length > 0 ? cur.turns[cur.turns.length - 1].turn_index : -1;
  if (maxTurn + 1 < cur.session.turn_count) return { fromTurn: maxTurn + 1, limit: 60 };
  if (minTurn > 0) {
    const nextFrom = Math.max(0, minTurn - 60);
    return { fromTurn: nextFrom, limit: minTurn - nextFrom };
  }
  return null;
}

const TRANSCRIPT_PAGE_MAX = 200;

async function fetchTranscriptSessionPages(
  host: string,
  undreamedOnly: boolean,
  requestedLimit: number,
  isCurrent: () => boolean
): Promise<{ sessions: TranscriptSessionSummary[]; total: number } | null> {
  const targetLimit = Math.max(requestedLimit, 1);
  if (targetLimit <= TRANSCRIPT_PAGE_MAX) {
    const res = await api.listTranscripts({ host, undreamed_only: undreamedOnly, limit: targetLimit });
    return isCurrent() ? res : null;
  }
  const merged: TranscriptSessionSummary[] = [];
  const seen = new Set<string>();
  let total = 0;
  let offset = 0;
  while (merged.length < targetLimit) {
    const pageLimit = Math.min(TRANSCRIPT_PAGE_MAX, targetLimit - merged.length);
    const res = await api.listTranscripts({ host, undreamed_only: undreamedOnly, limit: pageLimit, offset });
    if (!isCurrent()) return null;
    total = res.total;
    if (res.sessions.length === 0) break;
    for (const s of res.sessions) {
      if (!seen.has(s.session_id)) {
        seen.add(s.session_id);
        merged.push(s);
      }
    }
    if (res.sessions.length < pageLimit || offset + res.sessions.length >= total) break;
    offset += res.sessions.length;
  }
  return { sessions: merged, total };
}

async function executeLoadTranscripts(args: {
  scopeGenRef: React.MutableRefObject<number>;
  listGuard: ReturnType<typeof useLatestRequest>;
  filterRef: React.MutableRefObject<{ host: string; undreamedOnly: boolean; limit: number }>;
  suppressAutoSelectRef: React.MutableRefObject<boolean>;
  detail: ReturnType<typeof useSelectedTranscriptSession>;
  setTranscriptSessions: (s: TranscriptSessionSummary[]) => void;
  setTranscriptTotal: (n: number) => void;
  setLoadedScopeGen: (gen: number | null) => void;
  setError: (err: string | null) => void;
  setRetryOp: (op: (() => Promise<void>) | null) => void;
  retrySelf: () => Promise<void>;
}) {
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  const ticket = args.listGuard.begin();
  const { host, undreamedOnly, limit } = args.filterRef.current;
  const isCurrent = () =>
    args.listGuard.isCurrent(ticket) &&
    getActiveSpace() === originSpace &&
    args.scopeGenRef.current === originScopeGen;
  if (!args.detail.explicitFailureRef.current) {
    args.setError(null);
  }
  try {
    const res = await fetchTranscriptSessionPages(host, undreamedOnly, limit, isCurrent);
    if (!res || !isCurrent()) return;
    args.setTranscriptSessions(res.sessions);
    args.setTranscriptTotal(res.total);
    args.setLoadedScopeGen(originScopeGen);
    if (!args.detail.explicitFailureRef.current) {
      args.setRetryOp(null);
    }
    await reconcileSelectedSession(
      args.detail,
      res.sessions,
      res.total,
      host === 'all' && !undreamedOnly,
      isCurrent,
      args.suppressAutoSelectRef.current
    );
  } catch (err) {
    if (isCurrent() && !args.detail.explicitFailureRef.current) {
      args.setError(formatApiError(err, 'Failed to load archived conversations'));
      args.setRetryOp(args.retrySelf);
    }
  }
}

function useTranscriptScopeReset(scopeGen: number, onReset: () => void) {
  const prevScopeGenRef = useRef(scopeGen);
  const onResetRef = useRef(onReset);
  onResetRef.current = onReset;
  useEffect(() => {
    if (prevScopeGenRef.current === scopeGen) return;
    prevScopeGenRef.current = scopeGen;
    onResetRef.current();
  }, [scopeGen]);
}

function useTranscriptFilterState() {
  const [tHost, setTHost] = useState('all');
  const [tUndreamedOnly, setTUndreamedOnly] = useState(false);
  const [sessionLimit, setSessionLimit] = useState(50);
  const filterRef = useRef({ host: tHost, undreamedOnly: tUndreamedOnly, limit: sessionLimit });
  filterRef.current = { host: tHost, undreamedOnly: tUndreamedOnly, limit: sessionLimit };
  const resetFilters = () => {
    filterRef.current = { host: 'all', undreamedOnly: false, limit: 50 };
    setTHost('all');
    setTUndreamedOnly(false);
    setSessionLimit(50);
  };
  return {
    tHost, setTHost, tUndreamedOnly, setTUndreamedOnly, sessionLimit, filterRef,
    resetFilters, loadMoreSessions: () => setSessionLimit((n) => n + 50),
  };
}

export function useTranscriptsState(
  active: boolean, refreshTick: number, scopeGen = 0, hasExplicitTurnIntent = false
) {
  const [transcriptSessions, setTranscriptSessions] = useState<TranscriptSessionSummary[]>([]);
  const [transcriptTotal, setTranscriptTotal] = useState(0);
  const [loadedScopeGen, setLoadedScopeGen] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const retryOpRef = useRef<(() => Promise<void>) | null>(null);
  const scopeGenRef = useRef(scopeGen); scopeGenRef.current = scopeGen;
  const suppressAutoSelectRef = useRef(hasExplicitTurnIntent);
  suppressAutoSelectRef.current = hasExplicitTurnIntent;
  const listGuard = useLatestRequest();
  const setRetryOp = (op: (() => Promise<void>) | null) => { retryOpRef.current = op; };
  const filters = useTranscriptFilterState();
  const search = useTranscriptSearch(scopeGenRef, setError, setRetryOp);
  const detail = useSelectedTranscriptSession(
    scopeGenRef, search.setTSearchHits, search.invalidateSearch, setError, setRetryOp
  );
  const activeRef = useRef(active); activeRef.current = active;

  const loadTranscripts = (): Promise<void> =>
    executeLoadTranscripts({
      scopeGenRef, listGuard, filterRef: filters.filterRef, suppressAutoSelectRef, detail,
      setTranscriptSessions, setTranscriptTotal, setLoadedScopeGen, setError, setRetryOp,
      retrySelf: loadTranscripts,
    });
  const purge = useTranscriptPurgeAction(
    activeRef, scopeGenRef, detail.clearSelectedSession, loadTranscripts, setError
  );

  useTranscriptScopeReset(scopeGen, () => {
    listGuard.invalidate(); search.setTSearchQuery(''); search.clearSearchHits();
    detail.clearSelectedSession(); purge.resetPurge(); filters.resetFilters();
    setTranscriptSessions([]); setTranscriptTotal(0); setLoadedScopeGen(null);
    setError(null); setRetryOp(null);
  });

  useEffect(() => {
    if (active) void loadTranscripts();
    else search.clearSearchHits();
  }, [active, filters.tHost, filters.tUndreamedOnly, filters.sessionLimit, refreshTick, scopeGen]);

  const loadMoreTurns = () => {
    const cur = detail.activeView;
    const range = cur ? computeNextTurnsRange(cur) : null;
    if (cur && range) {
      void detail.openTranscriptSession(cur.session.session_id, cur.highlightTurnIdx, range.limit, {
        fromTurn: range.fromTurn, merge: true,
      });
    }
  };

  return {
    transcriptSessions, transcriptTotal, loaded: loadedScopeGen === scopeGen,
    tHost: filters.tHost, setTHost: filters.setTHost,
    tUndreamedOnly: filters.tUndreamedOnly, setTUndreamedOnly: filters.setTUndreamedOnly,
    selectedSession: detail.activeView?.session ?? null,
    sessionTurns: detail.activeView?.turns ?? [],
    highlightTurnIdx: detail.activeView?.highlightTurnIdx ?? null,
    ...purge, error,
    dismissError: () => { detail.explicitFailureRef.current = false; setError(null); },
    retry: () => void (retryOpRef.current ? retryOpRef.current() : loadTranscripts()),
    loadMoreSessions: filters.loadMoreSessions,
    loadMoreTurns, openTranscriptSession: detail.openTranscriptSession, ...search,
  };
}
