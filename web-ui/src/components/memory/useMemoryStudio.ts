import { useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../../lib/api';
import { buildSearchSuggestions } from '../../lib/searchSuggestions';
import type { GraphOverviewResponse, LocateResponse, NavigateNodeView } from '../../types';
import {
  computeConstellationLayout,
  computeVisibleEdges,
  filterAndSortRecentNodes,
  groupRecentBuckets,
  matchesDomainFilter,
} from './studioGraph';

export type MemoryStudioMode = 'navigate' | 'map' | 'recent' | 'locate';
export type LocateScope = 'all' | 'memories' | 'todos' | 'workstreams' | 'refs' | 'learnings';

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
  navHistory: { label: string; startIds: string[] }[]
) {
  const [feedbackToast, setFeedbackToast] = useState<string | null>(null);
  const sendFeedback = async (outcome: 'helpful' | 'missed' | 'stale') => {
    if (!traceId) return;
    const res = await api.memoryFeedback({
      trace_id: traceId,
      outcome,
      notes: `Logged from Memory Studio (${navHistory.map((h) => h.label).join(' -> ')})`,
    });
    setFeedbackToast(`${outcome}: ${res.next_hint}`);
    setTimeout(() => setFeedbackToast(null), 3500);
  };
  return { feedbackToast, sendFeedback };
}

function useNavigateWalk() {
  const [traceId, setTraceId] = useState<string | null>(null);
  const [navHistory, setNavHistory] = useState<{ label: string; startIds: string[] }[]>([
    { label: 'init_set (roots)', startIds: [] },
  ]);
  const navHistoryRef = useRef(navHistory);
  navHistoryRef.current = navHistory;
  const [navNodes, setNavNodes] = useState<NavigateNodeView[]>([]);
  const [navWarnings, setNavWarnings] = useState<string[]>([]);
  const [navHint, setNavHint] = useState('');
  const [navLoading, setNavLoading] = useState(false);
  const navSeqRef = useRef(0);
  const fgNavInFlightRef = useRef(false);
  const { feedbackToast, sendFeedback } = useFeedbackToast(traceId, navHistory);

  const runNavigate = async (
    startIds: string[],
    label?: string,
    resetHistory = false,
    background = false
  ) => {
    if (background && fgNavInFlightRef.current) return;
    if (!background) fgNavInFlightRef.current = true;
    const seq = ++navSeqRef.current;
    setNavLoading(true);
    try {
      const res = await api.navigate({
        start_ids: startIds,
        depth: startIds.length === 0 ? 0 : 1,
        trace_id: resetHistory ? undefined : traceId ?? undefined,
      });
      if (navSeqRef.current !== seq) return;
      const nodes = Array.isArray(res.nodes) ? res.nodes : [];
      setTraceId(res.trace_id);
      setNavNodes(nodes);
      setNavWarnings(collectStaleWarnings(nodes));
      setNavHint(res.next_hint || '');
      if (resetHistory) {
        setNavHistory([{ label: label || 'init_set (roots)', startIds }]);
      } else if (label) {
        setNavHistory((prev) => [...prev, { label, startIds }]);
      }
    } finally {
      if (navSeqRef.current === seq) {
        setNavLoading(false);
        if (!background) fgNavInFlightRef.current = false;
      }
    }
  };

  const walkToParent = (parentKey: string) => {
    const idx = navHistory.findIndex((h) => h.startIds.length === 1 && h.startIds[0] === parentKey);
    if (idx >= 0) {
      setNavHistory((prev) => prev.slice(0, idx + 1));
      void runNavigate([parentKey]);
    } else {
      void runNavigate([parentKey], parentKey, true);
    }
  };

  const jumpToBreadcrumb = (index: number, startIds: string[]) => {
    setNavHistory((prev) => prev.slice(0, index + 1));
    void runNavigate(startIds);
  };

  return {
    traceId, navHistory, navHistoryRef, navNodes, navWarnings, navHint, navLoading,
    feedbackToast, runNavigate, walkToParent, jumpToBreadcrumb, sendFeedback,
  };
}

function useLocateLab(initialQuery: string) {
  const [locateQuery, setLocateQuery] = useState(initialQuery || '');
  const [locateScope, setLocateScope] = useState<LocateScope>('all');
  const [locateFile, setLocateFile] = useState('');
  const [locateSymbol, setLocateSymbol] = useState('');
  const [locatePattern, setLocatePattern] = useState('');
  const [locateRes, setLocateRes] = useState<LocateResponse | null>(null);
  const locateResRef = useRef<LocateResponse | null>(null);
  locateResRef.current = locateRes;
  const [locateLoading, setLocateLoading] = useState(false);
  const [copiedEvidenceId, setCopiedEvidenceId] = useState<string | null>(null);
  const locateSeqRef = useRef(0);

  const runLocate = async (qOverride?: string, scopeOverride?: LocateScope) => {
    const seq = ++locateSeqRef.current;
    setLocateLoading(true);
    try {
      const res = await api.locate({
        query: (qOverride ?? locateQuery).trim() || undefined,
        file: locateFile.trim() || undefined,
        symbol: locateSymbol.trim() || undefined,
        pattern_key: locatePattern.trim() || undefined,
        scopes: [scopeOverride ?? locateScope],
        limit: 15,
      });
      if (locateSeqRef.current !== seq) return;
      setLocateRes(res);
    } finally {
      if (locateSeqRef.current === seq) setLocateLoading(false);
    }
  };

  return {
    locateQuery, setLocateQuery, locateScope, setLocateScope, locateFile, setLocateFile,
    locateSymbol, setLocateSymbol, locatePattern, setLocatePattern, locateRes, locateResRef,
    locateLoading, copiedEvidenceId, setCopiedEvidenceId, runLocate,
  };
}

function useConstellationState(overview: GraphOverviewResponse | null) {
  const [domainFilter, setDomainFilter] = useState<string>('all');
  const [edgeFilter, setEdgeFilter] = useState<'all' | 'load_next' | 'related' | 'supersedes'>('load_next');
  const [mapSearch, setMapSearch] = useState('');
  const [spotlightKey, setSpotlightKey] = useState<string | null>(null);
  const [mapPan, setMapPan] = useState({ x: 0, y: 0 });
  const [mapZoom, setMapZoom] = useState(0.95);
  const mapDragRef = useRef<{ sx: number; sy: number; ox: number; oy: number } | null>(null);

  const layout = useMemo(
    () => computeConstellationLayout(overview, domainFilter),
    [overview, domainFilter]
  );

  const spotlightNeighbors = useMemo(() => {
    const set = new Set<string>();
    if (!spotlightKey || !overview) return set;
    set.add(spotlightKey);
    for (const e of overview.edges) {
      if (e.src === spotlightKey) set.add(e.dst);
      if (e.dst === spotlightKey) set.add(e.src);
    }
    return set;
  }, [spotlightKey, overview]);

  const visibleNodes = useMemo(
    () => (overview ? overview.nodes.filter((n) => matchesDomainFilter(n, domainFilter)) : []),
    [overview, domainFilter]
  );

  const visibleEdges = useMemo(
    () => computeVisibleEdges(overview, edgeFilter, layout.pos),
    [overview, edgeFilter, layout.pos]
  );

  const resetView = () => {
    setMapPan({ x: 0, y: 0 });
    setMapZoom(0.95);
    setSpotlightKey(null);
  };

  return {
    domainFilter, setDomainFilter, edgeFilter, setEdgeFilter, mapSearch, setMapSearch,
    spotlightKey, setSpotlightKey, mapPan, setMapPan, mapZoom, setMapZoom, mapDragRef,
    layout, spotlightNeighbors, visibleNodes, visibleEdges, resetView,
  };
}

function useRecentStreamState(overview: GraphOverviewResponse | null) {
  const [recentSort, setRecentSort] = useState<'updated' | 'recalled'>('updated');
  const [recentDomain, setRecentDomain] = useState<string>('all');
  const [recentLayer, setRecentLayer] = useState<'all' | 'abstract' | 'summary' | 'detailed'>('all');
  const [recentStatus, setRecentStatus] = useState<'active' | 'superseded' | 'all'>('active');
  const [recentSearch, setRecentSearch] = useState('');
  const [recentShowAll, setRecentShowAll] = useState(false);

  const recentFiltered = useMemo(
    () =>
      filterAndSortRecentNodes(
        overview, recentStatus, recentDomain, recentLayer, recentSearch, recentSort
      ),
    [overview, recentStatus, recentDomain, recentLayer, recentSearch, recentSort]
  );

  const recentBuckets = useMemo(
    () => groupRecentBuckets(recentFiltered, recentShowAll, recentSort),
    [recentFiltered, recentShowAll, recentSort]
  );

  return {
    recentSort, setRecentSort, recentDomain, setRecentDomain, recentLayer, setRecentLayer,
    recentStatus, setRecentStatus, recentSearch, setRecentSearch, recentShowAll, setRecentShowAll,
    recentFiltered, recentBuckets,
  };
}

export function useMemoryStudio(
  initialMode: MemoryStudioMode,
  initialQuery: string,
  refreshTick: number,
  onModeChange?: (mode: MemoryStudioMode) => void
) {
  const [mode, setMode] = useState<MemoryStudioMode>(initialMode);
  const modeRef = useRef(mode);
  modeRef.current = mode;
  const [pendingInboxCount, setPendingInboxCount] = useState<number>(0);
  const [overview, setOverview] = useState<GraphOverviewResponse | null>(null);

  const changeMode = (nextMode: MemoryStudioMode) => {
    setMode(nextMode);
    onModeChange?.(nextMode);
  };

  useEffect(() => {
    setMode(initialMode);
  }, [initialMode]);

  const walk = useNavigateWalk();
  const locate = useLocateLab(initialQuery);
  const constellation = useConstellationState(overview);
  const recent = useRecentStreamState(overview);
  const suggestedQueries = useMemo(() => buildSearchSuggestions(overview?.nodes), [overview?.nodes]);

  useEffect(() => {
    const current = walk.navHistoryRef.current[walk.navHistoryRef.current.length - 1];
    void walk.runNavigate(current.startIds, undefined, current.startIds.length === 0, true);
    void api.graphOverview().then(setOverview);
    void api.listLearnings({ status: 'inbox', limit: 1 }).then((r) => setPendingInboxCount(r.total));
    if (refreshTick > 0 && modeRef.current === 'locate' && locate.locateResRef.current) {
      void locate.runLocate();
    }
  }, [refreshTick]);

  useEffect(() => {
    if (initialQuery) {
      changeMode('locate');
      locate.setLocateQuery(initialQuery);
      void locate.runLocate(initialQuery);
    }
  }, [initialQuery]);

  const walkNode = (key: string) => {
    changeMode('navigate');
    void walk.runNavigate([key], key, true);
  };

  return {
    mode, changeMode, pendingInboxCount, overview, walk, locate,
    constellation, recent, suggestedQueries, walkNode,
  };
}
