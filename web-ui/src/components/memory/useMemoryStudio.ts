import { useEffect, useMemo, useRef, useState } from 'react';
import { api, formatApiError, getActiveSpace } from '../../lib/api';
import { buildSearchSuggestions } from '../../lib/searchSuggestions';
import { useLatestRequest } from '../../lib/useLatestRequest';
import type { GraphOverviewResponse, NavigateNodeView } from '../../types';
import {
  buildCommittedLocateParams,
  useConstellationState,
  useLocateFilters,
  useRecentStreamState,
  type CommittedLocateParams,
  type LocateResultSnapshot,
  type LocateScope,
} from './useMemoryViewFilters';

export type MemoryStudioMode = 'navigate' | 'map' | 'recent' | 'locate';
export type { LocateResultSnapshot, LocateScope };

function collectStaleWarnings(nodes: NavigateNodeView[]): string[] {
  return nodes
    .filter((n) => n.freshness?.freshness === 'stale' || n.freshness?.use_posture === 'skeptical')
    .map(
      (n) =>
        `${n.key}: ${n.freshness.guidance || `${n.freshness.profile} (${n.freshness.freshness})`}`
    );
}

function useFeedbackToast(
  traceId: string | null,
  navHistory: { label: string; startIds: string[] }[],
  scopeGenRef: React.MutableRefObject<number>
) {
  const [feedbackToast, setFeedbackToast] = useState<string | null>(null);
  const [feedbackError, setFeedbackError] = useState<string | null>(null);
  const [feedbackBusy, setFeedbackBusy] = useState(false);
  const tokenRef = useRef<object | null>(null);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(() => () => { if (timerRef.current) clearTimeout(timerRef.current); }, []);

  const resetFeedback = () => {
    tokenRef.current = null;
    if (timerRef.current) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    setFeedbackBusy(false);
    setFeedbackToast(null);
    setFeedbackError(null);
  };

  const sendFeedback = async (outcome: 'helpful' | 'missed' | 'stale') => {
    if (!traceId || tokenRef.current !== null) return;
    const token = {};
    const originSpace = getActiveSpace();
    const originScopeGen = scopeGenRef.current;
    const isAlive = () =>
      tokenRef.current === token &&
      getActiveSpace() === originSpace &&
      scopeGenRef.current === originScopeGen;
    tokenRef.current = token;
    setFeedbackBusy(true);
    setFeedbackError(null);
    try {
      const res = await api.memoryFeedback({
        trace_id: traceId,
        outcome,
        notes: `Logged from Memory Studio (${navHistory.map((h) => h.label).join(' -> ')})`,
      });
      if (!isAlive()) return;
      setFeedbackToast(`${outcome}: ${res.next_hint}`);
      if (timerRef.current) clearTimeout(timerRef.current);
      timerRef.current = setTimeout(() => {
        timerRef.current = null;
        if (getActiveSpace() === originSpace && scopeGenRef.current === originScopeGen) {
          setFeedbackToast(null);
        }
      }, 3500);
    } catch (err) {
      if (isAlive()) setFeedbackError(formatApiError(err, 'Failed to submit recall feedback'));
    } finally {
      if (tokenRef.current === token) {
        tokenRef.current = null;
        if (getActiveSpace() === originSpace && scopeGenRef.current === originScopeGen) {
          setFeedbackBusy(false);
        }
      }
    }
  };
  return { feedbackToast, feedbackError, feedbackBusy, sendFeedback, resetFeedback };
}

type NavHistoryUpdate =
  | { kind: 'reset'; label: string; startIds: string[] }
  | { kind: 'push'; label: string; startIds: string[] }
  | { kind: 'slice'; index: number };

function applyNavHistoryUpdate(
  prev: { label: string; startIds: string[] }[],
  upd?: NavHistoryUpdate
) {
  if (!upd) return prev;
  if (upd.kind === 'reset') return [{ label: upd.label, startIds: upd.startIds }];
  if (upd.kind === 'push') return [...prev, { label: upd.label, startIds: upd.startIds }];
  return prev.slice(0, upd.index + 1);
}

function resolveNavHistoryUpdate(
  startIds: string[],
  label?: string,
  resetHistory = false
): NavHistoryUpdate | undefined {
  if (resetHistory) return { kind: 'reset', label: label || 'init_set (roots)', startIds };
  return label ? { kind: 'push', label, startIds } : undefined;
}

async function executeNavigateRequest(args: {
  startIds: string[];
  resetTrace: boolean;
  background: boolean;
  historyUpdate?: NavHistoryUpdate;
  traceId: string | null;
  navNodesRef: React.MutableRefObject<NavigateNodeView[]>;
  navSeqRef: React.MutableRefObject<number>;
  fgNavInFlightRef: React.MutableRefObject<boolean>;
  setNavError: (e: string | null) => void;
  setNavLoading: (v: boolean) => void;
  setTraceId: (id: string | null) => void;
  setNavNodes: (n: NavigateNodeView[]) => void;
  setNavWarnings: (w: string[]) => void;
  setNavHint: (h: string) => void;
  setFoldedColdCount: (c: number) => void;
  setNavHistory: React.Dispatch<React.SetStateAction<{ label: string; startIds: string[] }[]>>;
}) {
  const showErrors = !args.background || args.navNodesRef.current.length === 0;
  if (args.background && args.fgNavInFlightRef.current) return;
  if (!args.background) {
    args.fgNavInFlightRef.current = true;
    args.setNavError(null);
  } else if (showErrors) {
    args.setNavError(null);
  }
  const originSpace = getActiveSpace();
  const seq = ++args.navSeqRef.current;
  if (showErrors) args.setNavLoading(true);
  try {
    const res = await api.navigate({
      start_ids: args.startIds,
      depth: args.startIds.length === 0 ? 0 : 1,
      trace_id: args.resetTrace ? undefined : args.traceId ?? undefined,
    });
    if (args.navSeqRef.current !== seq || getActiveSpace() !== originSpace) return;
    const nodes = Array.isArray(res.nodes) ? res.nodes : [];
    args.setTraceId(res.trace_id);
    args.setNavNodes(nodes);
    args.setNavWarnings(collectStaleWarnings(nodes));
    args.setNavHint(res.next_hint || '');
    args.setFoldedColdCount(res.folded_cold_count ?? 0);
    args.setNavError(null);
    if (args.historyUpdate) args.setNavHistory((prev) => applyNavHistoryUpdate(prev, args.historyUpdate));
  } catch (err) {
    if (args.navSeqRef.current === seq && getActiveSpace() === originSpace && showErrors) {
      args.setNavError(formatApiError(err, 'Failed to traverse memory graph'));
    }
  } finally {
    if (args.navSeqRef.current === seq) {
      args.setNavLoading(false);
      if (!args.background) args.fgNavInFlightRef.current = false;
    }
  }
}

function useNavigateWalk(scopeGenRef: React.MutableRefObject<number>) {
  const [traceId, setTraceId] = useState<string | null>(null);
  const [navHistory, setNavHistory] = useState<{ label: string; startIds: string[] }[]>([
    { label: 'init_set (roots)', startIds: [] },
  ]);
  const navHistoryRef = useRef(navHistory);
  navHistoryRef.current = navHistory;
  const [navNodes, setNavNodes] = useState<NavigateNodeView[]>([]);
  const [navWarnings, setNavWarnings] = useState<string[]>([]);
  const [navHint, setNavHint] = useState('');
  const [foldedColdCount, setFoldedColdCount] = useState(0);
  const [navLoading, setNavLoading] = useState(false);
  const [navError, setNavError] = useState<string | null>(null);
  const navNodesRef = useRef<NavigateNodeView[]>([]);
  navNodesRef.current = navNodes;
  const navSeqRef = useRef(0);
  const fgNavInFlightRef = useRef(false);
  const feedback = useFeedbackToast(traceId, navHistory, scopeGenRef);

  const executeNavigate = (
    startIds: string[],
    resetTrace: boolean,
    background: boolean,
    historyUpdate?: NavHistoryUpdate
  ) =>
    executeNavigateRequest({
      startIds, resetTrace, background, historyUpdate, traceId, navNodesRef, navSeqRef,
      fgNavInFlightRef, setNavError, setNavLoading, setTraceId, setNavNodes,
      setNavWarnings, setNavHint, setFoldedColdCount, setNavHistory,
    });

  const resetForScope = () => {
    navSeqRef.current += 1;
    fgNavInFlightRef.current = false;
    navNodesRef.current = [];
    const rootHistory = [{ label: 'init_set (roots)', startIds: [] }];
    navHistoryRef.current = rootHistory;
    setTraceId(null);
    setNavHistory(rootHistory);
    setNavNodes([]);
    setNavWarnings([]);
    setNavHint('');
    setFoldedColdCount(0);
    setNavError(null);
    setNavLoading(false);
    feedback.resetFeedback();
  };

  const runNavigate = (startIds: string[], label?: string, resetHistory = false, background = false) =>
    executeNavigate(startIds, resetHistory, background, resolveNavHistoryUpdate(startIds, label, resetHistory));
  const walkToParent = (parentKey: string) => {
    const idx = navHistory.findIndex((h) => h.startIds.length === 1 && h.startIds[0] === parentKey);
    if (idx >= 0) void executeNavigate([parentKey], false, false, { kind: 'slice', index: idx });
    else void runNavigate([parentKey], parentKey, true);
  };
  const jumpToBreadcrumb = (index: number, startIds: string[]) =>
    void executeNavigate(startIds, false, false, { kind: 'slice', index });

  return {
    traceId, navHistory, navHistoryRef, navNodes, navWarnings, navHint, foldedColdCount,
    navLoading, navError, ...feedback, runNavigate, walkToParent, jumpToBreadcrumb, resetForScope,
  };
}

async function executeLocateRequest(args: {
  params: CommittedLocateParams;
  background: boolean;
  locateSnapshotRef: React.MutableRefObject<LocateResultSnapshot | null>;
  locateSeqRef: React.MutableRefObject<number>;
  fgLocateInFlightRef: React.MutableRefObject<boolean>;
  setLocateLoading: (v: boolean) => void;
  setLocateSnapshot: (snap: LocateResultSnapshot | null) => void;
  setLocateError: (err: string | null) => void;
}) {
  if (args.background && args.fgLocateInFlightRef.current) return;
  if (!args.background) args.fgLocateInFlightRef.current = true;
  const originSpace = getActiveSpace();
  const seq = ++args.locateSeqRef.current;
  const nextScope = args.params.scopes[0];
  const prevScope = args.locateSnapshotRef.current?.scope;
  if (!args.background && prevScope && (prevScope === 'transcripts' || nextScope === 'transcripts') && prevScope !== nextScope) {
    args.locateSnapshotRef.current = null;
    args.setLocateSnapshot(null);
  }
  if (!args.background || !args.locateSnapshotRef.current) args.setLocateLoading(true);
  try {
    const res = await api.locate({ ...args.params, limit: 15 });
    if (args.locateSeqRef.current !== seq || getActiveSpace() !== originSpace) return;
    const snap: LocateResultSnapshot = {
      res,
      query: args.params.query ?? '',
      scope: nextScope,
    };
    args.locateSnapshotRef.current = snap;
    args.setLocateSnapshot(snap);
    args.setLocateError(null);
  } catch (err) {
    if (args.locateSeqRef.current === seq && getActiveSpace() === originSpace && !args.background) {
      args.setLocateError(formatApiError(err, 'Failed to run memory search'));
    }
  } finally {
    if (args.locateSeqRef.current === seq) {
      args.setLocateLoading(false);
      if (!args.background) args.fgLocateInFlightRef.current = false;
    }
  }
}

function useLocateLab(
  initialQuery: string,
  initialScope: LocateScope,
  onQueryChange?: (query: string, scope?: LocateScope) => void
) {
  const [locateQuery, setLocateQuery] = useState(initialQuery || '');
  const [locateScope, setLocateScope] = useState<LocateScope>(initialScope);
  const filters = useLocateFilters();
  const [locateSnapshot, setLocateSnapshot] = useState<LocateResultSnapshot | null>(null);
  const locateSnapshotRef = useRef<LocateResultSnapshot | null>(null);
  locateSnapshotRef.current = locateSnapshot;
  const committedLocateRef = useRef<CommittedLocateParams | null>(null);
  const [locateLoading, setLocateLoading] = useState(false);
  const [locateError, setLocateError] = useState<string | null>(null);
  const [copiedEvidenceId, setCopiedEvidenceId] = useState<string | null>(null);
  const locateSeqRef = useRef(0);
  const fgLocateInFlightRef = useRef(false);
  const lastSelfEmittedRef = useRef<{ query: string; scope: LocateScope } | null>(null);
  const onQueryChangeRef = useRef(onQueryChange);
  onQueryChangeRef.current = onQueryChange;

  const clearLocateResults = (nextScope: LocateScope = 'all', clearFilters = false) => {
    locateSeqRef.current += 1;
    fgLocateInFlightRef.current = false;
    locateSnapshotRef.current = null;
    committedLocateRef.current = null;
    lastSelfEmittedRef.current = null;
    setLocateQuery(''); setLocateScope(nextScope); setLocateSnapshot(null);
    setLocateError(null); setLocateLoading(false); setCopiedEvidenceId(null);
    if (clearFilters) filters.resetFilters();
  };

  const runLocate = async (qOverride?: string, scopeOverride?: LocateScope, background = false) => {
    const resolvedScope = scopeOverride ?? locateScope;
    const { file, symbol, pattern } = filters.filtersRef.current;
    const params =
      background && committedLocateRef.current
        ? committedLocateRef.current
        : buildCommittedLocateParams(qOverride ?? locateQuery, file, symbol, pattern, resolvedScope);
    if (!background) {
      committedLocateRef.current = params;
      setLocateError(null);
      const emitted = params.query ?? '';
      lastSelfEmittedRef.current = { query: emitted, scope: resolvedScope };
      onQueryChangeRef.current?.(emitted, resolvedScope);
    }
    await executeLocateRequest({
      params, background, locateSnapshotRef, locateSeqRef, fgLocateInFlightRef,
      setLocateLoading, setLocateSnapshot, setLocateError,
    });
  };

  return {
    locateQuery, setLocateQuery, committedQuery: locateSnapshot?.query ?? '',
    locateScope, setLocateScope, locateFile: filters.locateFile, setLocateFile: filters.setLocateFile,
    locateSymbol: filters.locateSymbol, setLocateSymbol: filters.setLocateSymbol,
    locatePattern: filters.locatePattern, setLocatePattern: filters.setLocatePattern,
    locateRes: locateSnapshot?.res ?? null, locateSnapshotRef,
    committedLocateRef, lastSelfEmittedRef, locateLoading, locateError, copiedEvidenceId,
    setCopiedEvidenceId, runLocate,
    clearLocateForEmptyRoute: (nextScope: LocateScope) => clearLocateResults(nextScope, true),
    resetForScope: () => clearLocateResults('all', true),
  };
}

function useStudioOverviewSync(
  refreshTick: number,
  scopeGen: number,
  overviewRef: React.MutableRefObject<GraphOverviewResponse | null>,
  setOverview: (v: GraphOverviewResponse | null) => void,
  setOverviewError: (err: string | null) => void,
  setPendingInboxCount: (n: number) => void
) {
  const overviewGuard = useLatestRequest();
  const inboxGuard = useLatestRequest();
  const prevScopeGenRef = useRef(scopeGen);
  const [retryNonce, setRetryNonce] = useState(0);

  useEffect(() => {
    const scopeChanged = prevScopeGenRef.current !== scopeGen;
    prevScopeGenRef.current = scopeGen;
    if (scopeChanged) {
      overviewRef.current = null;
      setOverview(null);
      setOverviewError(null);
      setPendingInboxCount(0);
    }
    const originSpace = getActiveSpace();
    const ovTicket = overviewGuard.begin();
    const isForeground = scopeChanged || !overviewRef.current || retryNonce > 0;
    if (isForeground) setOverviewError(null);
    void api
      .graphOverview()
      .then((res) => {
        if (overviewGuard.isCurrent(ovTicket) && getActiveSpace() === originSpace) {
          setOverview(res);
          setOverviewError(null);
        }
      })
      .catch((err) => {
        if (overviewGuard.isCurrent(ovTicket) && getActiveSpace() === originSpace && isForeground) {
          setOverviewError(formatApiError(err, 'Failed to load memory graph overview'));
        }
      });
    const inboxTicket = inboxGuard.begin();
    void api
      .listLearnings({ status: 'inbox', limit: 1 })
      .then((r) => {
        if (inboxGuard.isCurrent(inboxTicket) && getActiveSpace() === originSpace) {
          setPendingInboxCount(r.total);
        }
      })
      .catch(() => {});
  }, [refreshTick, scopeGen, retryNonce, overviewGuard, inboxGuard, overviewRef, setOverview, setOverviewError, setPendingInboxCount]);

  return () => setRetryNonce((n) => n + 1);
}

interface LocateTriggerPrev {
  query: string;
  scope: LocateScope;
  mode: MemoryStudioMode;
  nonce: number;
  scopeGen: number;
}

function useInitialLocateTrigger(args: {
  initialMode: MemoryStudioMode;
  initialQuery: string;
  initialLocateScope: LocateScope;
  searchNonce: number;
  scopeGen: number;
  lastSelfEmittedRef: React.MutableRefObject<{ query: string; scope: LocateScope } | null>;
  hasLocateResult: () => boolean;
  changeMode: (mode: MemoryStudioMode) => void;
  setLocateQuery: (q: string) => void;
  setLocateScope: (sc: LocateScope) => void;
  clearLocateForEmptyRoute: (sc: LocateScope) => void;
  runLocate: (q?: string, sc?: LocateScope) => Promise<void>;
}) {
  const prevRef = useRef<LocateTriggerPrev | null>(null);
  const callbacksRef = useRef(args);
  callbacksRef.current = args;

  useEffect(() => {
    const prev = prevRef.current;
    const isInitial = prev === null;
    const queryChanged = !isInitial && prev.query !== args.initialQuery;
    const scopeChanged = !isInitial && prev.scope !== args.initialLocateScope;
    const leftLocate = !isInitial && prev.mode === 'locate' && args.initialMode !== 'locate';
    const enteredLocate = !isInitial && prev.mode !== 'locate' && args.initialMode === 'locate';
    const nonceChanged = !isInitial && prev.nonce !== args.searchNonce;
    const scopeGenChanged = !isInitial && prev.scopeGen !== args.scopeGen;
    prevRef.current = {
      query: args.initialQuery, scope: args.initialLocateScope,
      mode: args.initialMode, nonce: args.searchNonce, scopeGen: args.scopeGen,
    };
    if (queryChanged || scopeChanged) {
      const emitted = args.lastSelfEmittedRef.current;
      args.lastSelfEmittedRef.current = null;
      if (
        !nonceChanged && !scopeGenChanged && !leftLocate && emitted &&
        emitted.query === args.initialQuery && emitted.scope === args.initialLocateScope
      ) return;
    }
    if (!args.initialQuery) {
      if ((args.initialMode === 'locate' && (queryChanged || scopeChanged || nonceChanged || scopeGenChanged)) || leftLocate) {
        callbacksRef.current.clearLocateForEmptyRoute(nonceChanged ? 'all' : args.initialLocateScope);
      }
      return;
    }
    if (
      nonceChanged || (scopeGenChanged && args.initialMode === 'locate') ||
      (isInitial && args.initialMode === 'locate') ||
      (!isInitial && (queryChanged || scopeChanged) && args.initialMode === 'locate') ||
      (enteredLocate && !callbacksRef.current.hasLocateResult())
    ) {
      const targetScope: LocateScope = nonceChanged ? 'all' : args.initialLocateScope;
      callbacksRef.current.changeMode('locate');
      callbacksRef.current.setLocateQuery(args.initialQuery);
      callbacksRef.current.setLocateScope(targetScope);
      void callbacksRef.current.runLocate(args.initialQuery, targetScope);
    }
  }, [args.initialQuery, args.initialLocateScope, args.searchNonce, args.initialMode, args.scopeGen]);
}

function useStudioRefreshSync(
  refreshTick: number,
  scopeGen: number,
  modeRef: React.MutableRefObject<MemoryStudioMode>,
  walk: ReturnType<typeof useNavigateWalk>,
  locate: ReturnType<typeof useLocateLab>
) {
  const prevScopeGenRef = useRef(scopeGen);
  useEffect(() => {
    const scopeChanged = prevScopeGenRef.current !== scopeGen;
    prevScopeGenRef.current = scopeGen;
    if (scopeChanged) {
      walk.resetForScope();
      locate.resetForScope();
      void walk.runNavigate([], 'init_set (roots)', true, false);
      return;
    }
    const current = walk.navHistoryRef.current[walk.navHistoryRef.current.length - 1];
    void walk.runNavigate(current.startIds, undefined, current.startIds.length === 0, true);
    if (
      refreshTick > 0 &&
      modeRef.current === 'locate' &&
      locate.locateSnapshotRef.current &&
      locate.committedLocateRef.current
    ) {
      void locate.runLocate(undefined, undefined, true);
    }
  }, [refreshTick, scopeGen]);
}

export function useMemoryStudio(
  initialMode: MemoryStudioMode,
  initialQuery: string,
  refreshTick: number,
  onModeChange?: (mode: MemoryStudioMode) => void,
  onQueryChange?: (query: string, scope?: LocateScope) => void,
  searchNonce = 0,
  scopeGen = 0,
  initialLocateScope: LocateScope = 'all'
) {
  const [mode, setMode] = useState<MemoryStudioMode>(initialMode);
  const modeRef = useRef(mode);
  modeRef.current = mode;
  const [pendingInboxCount, setPendingInboxCount] = useState<number>(0);
  const [overview, setOverview] = useState<GraphOverviewResponse | null>(null);
  const overviewRef = useRef<GraphOverviewResponse | null>(null);
  overviewRef.current = overview;
  const [overviewError, setOverviewError] = useState<string | null>(null);

  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;

  const walk = useNavigateWalk(scopeGenRef);
  const locate = useLocateLab(initialQuery, initialLocateScope, onQueryChange);
  const changeMode = (nextMode: MemoryStudioMode) => {
    if (modeRef.current === 'locate' && nextMode !== 'locate') {
      locate.clearLocateForEmptyRoute('all');
    }
    setMode(nextMode);
    onModeChange?.(nextMode);
  };
  useEffect(() => {
    if (modeRef.current === 'locate' && initialMode !== 'locate') {
      locate.clearLocateForEmptyRoute('all');
    }
    setMode(initialMode);
  }, [initialMode]);
  const constellation = useConstellationState(overview, scopeGen);
  const recent = useRecentStreamState(overview, scopeGen);
  const suggestedQueries = useMemo(() => buildSearchSuggestions(overview?.nodes), [overview?.nodes]);
  const retryOverview = useStudioOverviewSync(
    refreshTick, scopeGen, overviewRef, setOverview, setOverviewError, setPendingInboxCount
  );
  useStudioRefreshSync(refreshTick, scopeGen, modeRef, walk, locate);
  useInitialLocateTrigger({
    initialMode, initialQuery, initialLocateScope, searchNonce, scopeGen,
    lastSelfEmittedRef: locate.lastSelfEmittedRef,
    hasLocateResult: () => locate.locateSnapshotRef.current !== null,
    changeMode, setLocateQuery: locate.setLocateQuery, setLocateScope: locate.setLocateScope,
    clearLocateForEmptyRoute: locate.clearLocateForEmptyRoute,
    runLocate: locate.runLocate,
  });

  const walkNode = (key: string) => {
    changeMode('navigate');
    void walk.runNavigate([key], key, true);
  };

  return {
    mode, changeMode, pendingInboxCount, overview, overviewError, retryOverview,
    walk, locate, constellation, recent, suggestedQueries, walkNode,
  };
}
