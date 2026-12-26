import { useCallback, useEffect, useRef, useState } from 'react';
import { api } from '../../lib/api';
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
  syncMessage: string | null;
  syncError: string | null;
  demoBlocked: boolean;
  syncing: boolean;
  resetForDate: () => void;
  handleSyncSessions: () => Promise<void>;
  handleToggleSession: (s: DailySessionSummary) => Promise<void>;
  handleToggleAllTurns: (s: DailySessionSummary, totalTurns: number) => Promise<void>;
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
    if (!activeSession || activeSession.last_turn_index === undefined) return;
    if (allTurnsSessions[expandedSessionId]) {
      const cachedFull = fullTurnsRef.current[expandedSessionId];
      if (cachedFull && cachedFull.coveredUpTo < activeSession.last_turn_index) {
        const total = Math.max(
          activeSession.session_turn_count ?? 0,
          activeSession.last_turn_index + 1
        );
        void loadFullTurnsForSession(expandedSessionId, total);
      }
    } else {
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

function useSessionTurnLoaders(selectedDate: string) {
  const [daySessionTurns, setDaySessionTurns] = useState<Record<string, CachedTurnSlice>>({});
  const [fullSessionTurns, setFullSessionTurns] = useState<Record<string, CachedTurnSlice>>({});

  const loadDayTurnsForSession = useCallback(
    async (s: DailySessionSummary) => {
      const cacheKey = `${selectedDate}:${s.session_id}`;
      const startTurn = s.first_turn_index ?? 0;
      const expectedCount =
        s.last_turn_index !== undefined
          ? Math.max(s.last_turn_index - startTurn + 1, s.turn_count)
          : s.turn_count;
      const slice = await fetchTurnsInRange(
        s.session_id,
        startTurn,
        expectedCount,
        s.last_turn_index
      );
      setDaySessionTurns((prev) => ({ ...prev, [cacheKey]: slice }));
    },
    [selectedDate]
  );

  const loadFullTurnsForSession = useCallback(
    async (sessionId: string, expectedTotal: number) => {
      const slice = await fetchTurnsInRange(sessionId, 0, expectedTotal);
      setFullSessionTurns((prev) => ({ ...prev, [sessionId]: slice }));
    },
    []
  );

  return { daySessionTurns, fullSessionTurns, loadDayTurnsForSession, loadFullTurnsForSession };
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
}: {
  selectedDate: string;
  activeDetail: DailyDetailResponse | null;
  reloadAll: () => Promise<void>;
}): DailySessionsState {
  const flags = useSessionViewFlags();
  const sync = useSessionSyncAction(reloadAll);
  const { daySessionTurns, fullSessionTurns, loadDayTurnsForSession, loadFullTurnsForSession } =
    useSessionTurnLoaders(selectedDate);

  useExpandedSessionLiveRefresh({
    activeDetail,
    expandedSessionId: flags.expandedSessionId,
    selectedDate,
    allTurnsSessions: flags.allTurnsSessions,
    daySessionTurns,
    fullSessionTurns,
    loadDayTurnsForSession,
    loadFullTurnsForSession,
  });

  const handleToggleSession = async (s: DailySessionSummary) => {
    if (flags.expandedSessionId === s.session_id) {
      flags.setExpandedSessionId(null);
      return;
    }
    flags.setExpandedSessionId(s.session_id);
    const cached = daySessionTurns[`${selectedDate}:${s.session_id}`];
    if (!cached || (s.last_turn_index !== undefined && cached.coveredUpTo < s.last_turn_index)) {
      await loadDayTurnsForSession(s);
    }
  };

  const handleToggleAllTurns = async (s: DailySessionSummary, totalTurns: number) => {
    const nextAll = !flags.allTurnsSessions[s.session_id];
    flags.setAllTurnsSessions((prev) => ({ ...prev, [s.session_id]: nextAll }));
    if (nextAll) {
      const cachedFull = fullSessionTurns[s.session_id];
      if (!cachedFull || cachedFull.coveredUpTo < totalTurns - 1) {
        await loadFullTurnsForSession(s.session_id, totalTurns);
      }
    }
  };

  return {
    expandedSessionId: flags.expandedSessionId,
    markdownSessions: flags.markdownSessions,
    allTurnsSessions: flags.allTurnsSessions,
    oldestFirstSessions: flags.oldestFirstSessions,
    daySessionTurns,
    fullSessionTurns,
    syncMessage: sync.syncMessage,
    syncError: sync.syncError,
    demoBlocked: sync.demoBlocked,
    syncing: sync.syncing,
    resetForDate: flags.resetForDate,
    handleSyncSessions: sync.handleSyncSessions,
    handleToggleSession,
    handleToggleAllTurns,
    toggleMarkdownSession: flags.toggleMarkdownSession,
    toggleOldestFirstSession: flags.toggleOldestFirstSession,
  };
}
