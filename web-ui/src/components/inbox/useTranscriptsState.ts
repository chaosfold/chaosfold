import { useEffect, useRef, useState, type Dispatch, type SetStateAction } from 'react';
import { api, ApiError } from '../../lib/api';
import { useLatestRequest } from '../../lib/useLatestRequest';
import type {
  CrossEntityHit,
  TranscriptPurgeResult,
  TranscriptSessionSummary,
  TranscriptTurn,
} from '../../types';

export function parseTurnRef(turnRef: string): { sessionId: string; targetTurn: number | null } {
  const hashIdx = turnRef.lastIndexOf('#');
  const sessionId = hashIdx >= 0 ? turnRef.slice(0, hashIdx) : turnRef;
  const turnNum = hashIdx >= 0 ? Number.parseInt(turnRef.slice(hashIdx + 1), 10) : null;
  const targetTurn = turnNum !== null && !Number.isNaN(turnNum) ? turnNum : null;
  return { sessionId, targetTurn };
}

function useTranscriptSearch() {
  const [tSearchQuery, setTSearchQuery] = useState('');
  const [tSearchHits, setTSearchHits] = useState<CrossEntityHit[]>([]);
  const searchGuard = useLatestRequest();

  const handleSearchTranscripts = async () => {
    const q = tSearchQuery.trim();
    if (!q) {
      searchGuard.invalidate();
      setTSearchHits([]);
      return;
    }
    await searchGuard.runLatest(
      () => api.searchTranscripts(q, undefined, 20),
      (res) => setTSearchHits(res.hits)
    );
  };

  return {
    tSearchQuery,
    setTSearchQuery,
    tSearchHits,
    setTSearchHits,
    invalidateSearch: searchGuard.invalidate,
    handleSearchTranscripts,
  };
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

function useSelectedTranscriptSession(
  setTSearchHits: Dispatch<SetStateAction<CrossEntityHit[]>>,
  invalidateSearch: () => void
) {
  const [activeView, setActiveView] = useState<ActiveTranscriptView | null>(null);
  const selectionGuard = useLatestRequest();
  const selectionGenRef = useRef(0);
  const requestedSessionIdRef = useRef<string | null>(null);
  const activeViewRef = useRef<ActiveTranscriptView | null>(null);
  activeViewRef.current = activeView;

  const clearSelectedSession = (purgedId?: string) => {
    if (purgedId) {
      invalidateSearch();
      setTSearchHits((prev) => prev.filter((hit) => parseTurnRef(hit.id).sessionId !== purgedId));
      const activeMatches = activeViewRef.current?.session.session_id === purgedId;
      const requestedMatches = requestedSessionIdRef.current === purgedId;
      if (!activeMatches && !requestedMatches) {
        return;
      }
      // P2-04: If the user already initiated loading a DIFFERENT session B while purge(A)
      // was in flight, clear stale A without cancelling B's pending selection load!
      if (requestedSessionIdRef.current && !requestedMatches) {
        activeViewRef.current = null;
        setActiveView(null);
        return;
      }
    }
    selectionGuard.invalidate();
    selectionGenRef.current += 1;
    requestedSessionIdRef.current = null;
    activeViewRef.current = null;
    setActiveView(null);
  };

  const openTranscriptSession = async (sessionId: string, targetTurn: number | null) => {
    const ticket = selectionGuard.begin();
    const gen = ++selectionGenRef.current;
    requestedSessionIdRef.current = sessionId;
    const fromTurn = targetTurn !== null ? Math.max(0, targetTurn - 5) : 0;
    const detail = await api.getTranscriptSession(sessionId, fromTurn, 60);
    if (!selectionGuard.isCurrent(ticket) || selectionGenRef.current !== gen) return;
    const next: ActiveTranscriptView = {
      session: detail.session,
      turns: detail.turns,
      highlightTurnIdx: targetTurn,
    };
    activeViewRef.current = next;
    setActiveView(next);
  };

  const updateSessionSummary = (
    expectedGen: number,
    expectedSessionId: string,
    updated: TranscriptSessionSummary
  ) => {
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
    clearSelectedSession, openTranscriptSession, updateSessionSummary,
  };
}

async function reconcileSelectedSession(
  detail: ReturnType<typeof useSelectedTranscriptSession>,
  sessions: TranscriptSessionSummary[],
  total: number,
  isUnfiltered: boolean,
  isListCurrent: () => boolean
) {
  const cur = detail.activeViewRef.current?.session ?? null;
  const requested = detail.requestedSessionIdRef.current;
  if (requested && (!cur || requested !== cur.session_id)) return;
  if (!cur) {
    if (sessions.length > 0) await detail.openTranscriptSession(sessions[0].session_id, null);
    return;
  }
  const selectionGen = detail.selectionGenRef.current;
  const check = await isSelectedSessionStillLive(cur.session_id, sessions, total, isUnfiltered);
  if (
    !isListCurrent() ||
    detail.selectionGenRef.current !== selectionGen ||
    detail.requestedSessionIdRef.current !== cur.session_id
  ) {
    return;
  }
  if (check === 'purged') {
    detail.clearSelectedSession(cur.session_id);
    if (sessions.length > 0) await detail.openTranscriptSession(sessions[0].session_id, null);
  } else if (check !== 'keep') {
    if (check.turn_count !== cur.turn_count || check.last_ts !== cur.last_ts) {
      await detail.openTranscriptSession(
        cur.session_id,
        detail.activeViewRef.current?.highlightTurnIdx ?? null
      );
    } else {
      detail.updateSessionSummary(selectionGen, cur.session_id, check);
    }
  }
}

export function useTranscriptsState(active: boolean, refreshTick: number) {
  const [transcriptSessions, setTranscriptSessions] = useState<TranscriptSessionSummary[]>([]);
  const [transcriptTotal, setTranscriptTotal] = useState(0);
  const [tHost, setTHost] = useState('all');
  const [tUndreamedOnly, setTUndreamedOnly] = useState(false);
  const [purgingSession, setPurgingSession] = useState(false);
  const [purgeNotice, setPurgeNotice] = useState<TranscriptPurgeResult | null>(null);
  const listGuard = useLatestRequest();
  const search = useTranscriptSearch();
  const detail = useSelectedTranscriptSession(search.setTSearchHits, search.invalidateSearch);
  const filterRef = useRef({ host: tHost, undreamedOnly: tUndreamedOnly });
  filterRef.current = { host: tHost, undreamedOnly: tUndreamedOnly };
  const activeRef = useRef(active);
  activeRef.current = active;

  const loadTranscripts = async () => {
    const ticket = listGuard.begin();
    const { host, undreamedOnly } = filterRef.current;
    const res = await api.listTranscripts({ host, undreamed_only: undreamedOnly, limit: 50 });
    if (!listGuard.isCurrent(ticket)) return;
    setTranscriptSessions(res.sessions);
    setTranscriptTotal(res.total);
    await reconcileSelectedSession(
      detail,
      res.sessions,
      res.total,
      host === 'all' && !undreamedOnly,
      () => listGuard.isCurrent(ticket)
    );
  };

  useEffect(() => {
    if (active) void loadTranscripts();
  }, [active, tHost, tUndreamedOnly, refreshTick]);

  const handlePurgeSession = async (sessionId: string) => {
    setPurgingSession(true);
    try {
      const res = await api.purgeTranscript(sessionId);
      setPurgeNotice(res);
      detail.clearSelectedSession(sessionId);
      if (activeRef.current) await loadTranscripts();
    } finally {
      setPurgingSession(false);
    }
  };

  return {
    transcriptSessions, transcriptTotal, tHost, setTHost, tUndreamedOnly, setTUndreamedOnly,
    selectedSession: detail.activeView?.session ?? null,
    sessionTurns: detail.activeView?.turns ?? [],
    highlightTurnIdx: detail.activeView?.highlightTurnIdx ?? null,
    purgingSession, purgeNotice, setPurgeNotice,
    openTranscriptSession: detail.openTranscriptSession, handlePurgeSession, ...search,
  };
}
