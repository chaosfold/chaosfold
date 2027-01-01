import { useCallback, useEffect, useRef, useState } from 'react';
import { api, formatApiError, getActiveSpace } from '../../lib/api';
import type {
  DailyDetailResponse,
  DailySessionSummary,
  SyncLocalTranscriptsReport,
} from '../../types';
import { fetchTurnsInRange, type CachedTurnSlice } from './dailyActivity';

export interface DailySessionsState {
  expandedSessionId: string | null;
  markdownSessions: Record<string, boolean>;
  allTurnsSessions: Record<string, boolean>;
  oldestFirstSessions: Record<string, boolean>;
  daySessionTurns: Record<string, CachedTurnSlice>;
  fullSessionTurns: Record<string, CachedTurnSlice>;
  dayTurnsLoading: Record<string, boolean>;
  fullTurnsLoading: Record<string, boolean>;
  dayTurnsError: Record<string, string | null>;
  fullTurnsError: Record<string, string | null>;
  syncMessage: string | null;
  syncError: string | null;
  demoBlocked: boolean;
  syncing: boolean;
  resetForDate: () => void;
  handleSyncSessions: () => Promise<void>;
  handleToggleSession: (s: DailySessionSummary) => Promise<void>;
  handleToggleAllTurns: (s: DailySessionSummary, totalTurns: number) => Promise<void>;
  handleRetryTurns: (s: DailySessionSummary, isAllTurns: boolean, totalTurns: number) => Promise<void>;
  toggleMarkdownSession: (sessionId: string) => void;
  toggleOldestFirstSession: (sessionId: string) => void;
}

function useExpandedSessionLiveRefresh(args: {
  activeDetail: DailyDetailResponse | null;
  expandedSessionId: string | null;
  selectedDate: string;
  allTurnsSessions: Record<string, boolean>;
  daySessionTurns: Record<string, CachedTurnSlice>;
  fullSessionTurns: Record<string, CachedTurnSlice>;
  loadDayTurnsForSession: (s: DailySessionSummary) => Promise<void>;
  loadFullTurnsForSession: (sessionId: string, expectedTotal: number) => Promise<void>;
}) {
  const {
    activeDetail,
    expandedSessionId,
    selectedDate,
    allTurnsSessions,
    daySessionTurns,
    fullSessionTurns,
    loadDayTurnsForSession,
    loadFullTurnsForSession,
  } = args;

  const dayTurnsRef = useRef(daySessionTurns);
  const fullTurnsRef = useRef(fullSessionTurns);
  const lastSyncedDetailRef = useRef<DailyDetailResponse | null>(null);
  dayTurnsRef.current = daySessionTurns;
  fullTurnsRef.current = fullSessionTurns;

  // Live refresh of newly arrived (or previously unhydrated) turns for an already-expanded
  // session whenever `activeDetail` refreshes, without looping on repeated failed hydrations.
  useEffect(() => {
    if (!activeDetail || lastSyncedDetailRef.current === activeDetail) return;
    lastSyncedDetailRef.current = activeDetail;
    if (!expandedSessionId) return;
    const activeSession = activeDetail.sessions.find((x) => x.session_id === expandedSessionId);
    if (!activeSession) return;
    if (allTurnsSessions[expandedSessionId]) {
      const sessionMaxTurn = Math.max(
        (activeSession.session_turn_count ?? 0) - 1,
        activeSession.last_turn_index ?? -1
      );
      const cachedFull = fullTurnsRef.current[expandedSessionId];
      if (cachedFull && sessionMaxTurn >= 0 && cachedFull.coveredUpTo < sessionMaxTurn) {
        const total = Math.max(activeSession.session_turn_count ?? 0, sessionMaxTurn + 1);
        void loadFullTurnsForSession(expandedSessionId, total);
      }
    } else if (activeSession.last_turn_index !== undefined) {
      const cachedDay = dayTurnsRef.current[`${selectedDate}:${expandedSessionId}`];
      if (cachedDay && cachedDay.coveredUpTo < activeSession.last_turn_index) {
        void loadDayTurnsForSession(activeSession);
      }
    }
  }, [
    activeDetail,
    expandedSessionId,
    selectedDate,
    allTurnsSessions,
    loadDayTurnsForSession,
    loadFullTurnsForSession,
  ]);
}

function useTurnCacheBucket(scopeGen: number) {
  const [slices, setSlices] = useState<Record<string, CachedTurnSlice>>({});
  const [loading, setLoading] = useState<Record<string, boolean>>({});
  const [errors, setErrors] = useState<Record<string, string | null>>({});
  const seqRef = useRef<Map<string, number>>(new Map());
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;

  const resetAll = useCallback(() => {
    seqRef.current.clear();
    setSlices({});
    setLoading({});
    setErrors({});
  }, []);

  const runFetch = useCallback(
    async (key: string, fetcher: () => Promise<CachedTurnSlice>, fallbackErr: string) => {
      const originSpace = getActiveSpace();
      const originScopeGen = scopeGenRef.current;
      const seq = (seqRef.current.get(key) ?? 0) + 1;
      seqRef.current.set(key, seq);
      const isCurrent = () =>
        seqRef.current.get(key) === seq &&
        scopeGenRef.current === originScopeGen &&
        getActiveSpace() === originSpace;
      setLoading((prev) => ({ ...prev, [key]: true }));
      setErrors((prev) => ({ ...prev, [key]: null }));
      try {
        const slice = await fetcher();
        if (!isCurrent()) return;
        setSlices((prev) => ({ ...prev, [key]: slice }));
      } catch (err) {
        if (!isCurrent()) return;
        setErrors((prev) => ({ ...prev, [key]: formatApiError(err, fallbackErr) }));
      } finally {
        if (isCurrent()) setLoading((prev) => ({ ...prev, [key]: false }));
      }
    },
    []
  );

  return { slices, loading, errors, runFetch, resetAll };
}

function useSessionTurnLoaders(selectedDate: string, scopeGen: number) {
  const day = useTurnCacheBucket(scopeGen);
  const full = useTurnCacheBucket(scopeGen);

  const resetTurnCaches = useCallback(() => {
    day.resetAll();
    full.resetAll();
  }, [day.resetAll, full.resetAll]);

  const loadDayTurnsForSession = useCallback(
    (s: DailySessionSummary) => {
      const startTurn = s.first_turn_index ?? 0;
      const expectedCount =
        s.last_turn_index !== undefined
          ? Math.max(s.last_turn_index - startTurn + 1, s.turn_count)
          : s.turn_count;
      return day.runFetch(
        `${selectedDate}:${s.session_id}`,
        () => fetchTurnsInRange(s.session_id, startTurn, expectedCount, s.last_turn_index),
        'Failed to load conversation turns'
      );
    },
    [selectedDate, day.runFetch]
  );

  const loadFullTurnsForSession = useCallback(
    (sessionId: string, expectedTotal: number) =>
      full.runFetch(
        sessionId,
        () => fetchTurnsInRange(sessionId, 0, expectedTotal),
        'Failed to load all session turns'
      ),
    [full.runFetch]
  );

  return {
    daySessionTurns: day.slices,
    fullSessionTurns: full.slices,
    dayTurnsLoading: day.loading,
    fullTurnsLoading: full.loading,
    dayTurnsError: day.errors,
    fullTurnsError: full.errors,
    loadDayTurnsForSession,
    loadFullTurnsForSession,
    resetTurnCaches,
  };
}

function formatTranscriptSyncOutcome(rep: SyncLocalTranscriptsReport): {
  notice: string | null;
  err: string | null;
} {
  if (rep.demo_mode) {
    return {
      notice: 'Host chat sync is disabled in Sandbox Demo.',
      err: null,
    };
  }
  const deferred =
    (rep.deferred_remote_sessions ?? 0) + (rep.deferred_unattributed_sessions ?? 0);
  const deferredSuffix = deferred > 0 ? `, ${deferred} deferred` : '';
  const summary = `Scanned ${rep.scanned} local chats · +${rep.new_turns} turns (${rep.ingested_sessions} updated${deferredSuffix})`;
  const errs = rep.errors ?? [];
  if (!rep.ok || errs.length > 0) {
    const errText = errs.length > 0 ? errs.join('; ') : 'Local transcript sync failed';
    return {
      notice:
        rep.ingested_sessions > 0 || rep.new_turns > 0 || deferred > 0 ? summary : null,
      err: errText,
    };
  }
  return { notice: summary, err: null };
}

function useSessionSyncAction(reloadAll: () => Promise<void>) {
  const [syncMessage, setSyncMessage] = useState<string | null>(null);
  const [syncError, setSyncError] = useState<string | null>(null);
  const [demoBlocked, setDemoBlocked] = useState(false);
  const [syncing, setSyncing] = useState(false);

  const handleSyncSessions = async () => {
    setSyncing(true);
    setSyncMessage(null);
    setSyncError(null);
    try {
      const rep = await api.syncLocalTranscripts();
      if (rep.demo_mode) setDemoBlocked(true);
      const outcome = formatTranscriptSyncOutcome(rep);
      setSyncMessage(outcome.notice);
      setSyncError(outcome.err);
      if (!rep.demo_mode && (rep.ok || rep.ingested_sessions > 0 || rep.new_turns > 0)) {
        await reloadAll();
      }
    } catch (e) {
      setSyncError(e instanceof Error ? e.message : 'Local transcript sync failed');
    } finally {
      setSyncing(false);
    }
  };

  return { syncMessage, syncError, demoBlocked, syncing, handleSyncSessions };
}

function useSessionViewFlags() {
  const [expandedSessionId, setExpandedSessionId] = useState<string | null>(null);
  const [markdownSessions, setMarkdownSessions] = useState<Record<string, boolean>>({});
  const [allTurnsSessions, setAllTurnsSessions] = useState<Record<string, boolean>>({});
  const [oldestFirstSessions, setOldestFirstSessions] = useState<Record<string, boolean>>({});

  const resetForDate = useCallback(() => {
    setExpandedSessionId(null);
    setMarkdownSessions({});
    setAllTurnsSessions({});
    setOldestFirstSessions({});
  }, []);

  const toggleMarkdownSession = (sessionId: string) =>
    setMarkdownSessions((prev) => ({ ...prev, [sessionId]: !prev[sessionId] }));

  const toggleOldestFirstSession = (sessionId: string) =>
    setOldestFirstSessions((prev) => ({ ...prev, [sessionId]: !prev[sessionId] }));

  return {
    expandedSessionId,
    setExpandedSessionId,
    markdownSessions,
    allTurnsSessions,
    setAllTurnsSessions,
    oldestFirstSessions,
    resetForDate,
    toggleMarkdownSession,
    toggleOldestFirstSession,
  };
}

export function useDailySessions({
  selectedDate,
  activeDetail,
  reloadAll,
  scopeGen = 0,
}: {
  selectedDate: string;
  activeDetail: DailyDetailResponse | null;
  reloadAll: () => Promise<void>;
  scopeGen?: number;
}): DailySessionsState {
  const flags = useSessionViewFlags();
  const sync = useSessionSyncAction(reloadAll);
  const loaders = useSessionTurnLoaders(selectedDate, scopeGen);
  const prevScopeGenRef = useRef(scopeGen);

  useEffect(() => {
    if (prevScopeGenRef.current === scopeGen) return;
    prevScopeGenRef.current = scopeGen;
    flags.resetForDate();
    loaders.resetTurnCaches();
  }, [scopeGen, flags.resetForDate, loaders.resetTurnCaches]);

  useExpandedSessionLiveRefresh({ activeDetail, selectedDate, ...flags, ...loaders });

  const handleToggleSession = async (s: DailySessionSummary) => {
    if (flags.expandedSessionId === s.session_id) {
      flags.setExpandedSessionId(null);
      return;
    }
    flags.setExpandedSessionId(s.session_id);
    const cached = loaders.daySessionTurns[`${selectedDate}:${s.session_id}`];
    if (!cached || (s.last_turn_index !== undefined && cached.coveredUpTo < s.last_turn_index)) {
      await loaders.loadDayTurnsForSession(s);
    }
  };

  const handleToggleAllTurns = async (s: DailySessionSummary, totalTurns: number) => {
    const nextAll = !flags.allTurnsSessions[s.session_id];
    flags.setAllTurnsSessions((prev) => ({ ...prev, [s.session_id]: nextAll }));
    const cachedFull = loaders.fullSessionTurns[s.session_id];
    if (nextAll && (!cachedFull || cachedFull.coveredUpTo < totalTurns - 1)) {
      await loaders.loadFullTurnsForSession(s.session_id, totalTurns);
    }
  };

  const handleRetryTurns = (s: DailySessionSummary, isAllTurns: boolean, totalTurns: number) =>
    isAllTurns
      ? loaders.loadFullTurnsForSession(s.session_id, totalTurns)
      : loaders.loadDayTurnsForSession(s);

  return { ...flags, ...sync, ...loaders, handleToggleSession, handleToggleAllTurns, handleRetryTurns };
}
