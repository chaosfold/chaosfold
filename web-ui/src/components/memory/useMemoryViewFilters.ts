import { useEffect, useMemo, useRef, useState } from 'react';
import type { GraphOverviewResponse, LocateResponse } from '../../types';
import {
  computeConstellationLayout,
  computeVisibleEdges,
  filterAndSortRecentNodes,
  groupRecentBuckets,
  matchesDomainFilter,
  type RecentLayerFilter,
} from './studioGraph';

export type LocateScope =
  | 'all'
  | 'memories'
  | 'todos'
  | 'workstreams'
  | 'refs'
  | 'learnings'
  | 'transcripts';

export interface CommittedLocateParams {
  query?: string;
  file?: string;
  symbol?: string;
  pattern_key?: string;
  scopes: [LocateScope];
}

export interface LocateResultSnapshot {
  res: LocateResponse;
  query: string;
  scope: LocateScope;
}

export function buildCommittedLocateParams(
  query: string,
  file: string,
  symbol: string,
  pattern: string,
  scope: LocateScope
): CommittedLocateParams {
  return {
    query: query.trim() || undefined,
    file: file.trim() || undefined,
    symbol: symbol.trim() || undefined,
    pattern_key: pattern.trim() || undefined,
    scopes: [scope],
  };
}

export function useLocateFilters() {
  const [locateFile, setLocateFileState] = useState('');
  const [locateSymbol, setLocateSymbolState] = useState('');
  const [locatePattern, setLocatePatternState] = useState('');
  const filtersRef = useRef({ file: '', symbol: '', pattern: '' });
  const setLocateFile = (v: string) => { filtersRef.current.file = v; setLocateFileState(v); };
  const setLocateSymbol = (v: string) => { filtersRef.current.symbol = v; setLocateSymbolState(v); };
  const setLocatePattern = (v: string) => { filtersRef.current.pattern = v; setLocatePatternState(v); };
  const resetFilters = () => {
    filtersRef.current = { file: '', symbol: '', pattern: '' };
    setLocateFileState(''); setLocateSymbolState(''); setLocatePatternState('');
  };
  return {
    locateFile, setLocateFile, locateSymbol, setLocateSymbol,
    locatePattern, setLocatePattern, filtersRef, resetFilters,
  };
}

function isDomainFilterValid(overview: GraphOverviewResponse, domainFilter: string): boolean {
  if (domainFilter === 'all') return true;
  if (domainFilter === '__islands__') return (overview.unreachable_count ?? 0) > 0;
  return domainFilter in overview.domain_counts;
}

export function useConstellationState(overview: GraphOverviewResponse | null, scopeGen = 0) {
  const [domainFilter, setDomainFilterState] = useState<string>('all');
  const [edgeFilter, setEdgeFilter] = useState<'all' | 'load_next' | 'related' | 'supersedes'>('load_next');
  const [mapSearch, setMapSearch] = useState('');
  const [spotlightKey, setSpotlightKey] = useState<string | null>(null);
  const [mapPan, setMapPan] = useState({ x: 0, y: 0 });
  const [mapZoom, setMapZoom] = useState(0.95);
  const mapDragRef = useRef<{ sx: number; sy: number; ox: number; oy: number } | null>(null);

  const setDomainFilter = (next: string) => { setDomainFilterState(next); setSpotlightKey(null); };
  const layout = useMemo(() => computeConstellationLayout(overview, domainFilter), [overview, domainFilter]);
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

  useEffect(() => {
    setSpotlightKey(null);
    setDomainFilterState('all');
    setMapSearch('');
  }, [scopeGen]);
  useEffect(() => {
    if (overview && !isDomainFilterValid(overview, domainFilter)) {
      setDomainFilterState((cur) => (cur === domainFilter ? 'all' : cur));
    }
  }, [overview, domainFilter]);
  useEffect(() => {
    if (spotlightKey && overview && !visibleNodes.some((n) => n.key === spotlightKey)) {
      setSpotlightKey((cur) => (cur === spotlightKey ? null : cur));
    }
  }, [spotlightKey, overview, visibleNodes]);

  const resetView = () => { setMapPan({ x: 0, y: 0 }); setMapZoom(0.95); setSpotlightKey(null); };

  return {
    domainFilter, setDomainFilter, edgeFilter, setEdgeFilter, mapSearch, setMapSearch,
    spotlightKey, setSpotlightKey, mapPan, setMapPan, mapZoom, setMapZoom, mapDragRef,
    layout, spotlightNeighbors, visibleNodes, visibleEdges, resetView,
  };
}

export function useRecentStreamState(overview: GraphOverviewResponse | null, scopeGen = 0) {
  const [recentSort, setRecentSort] = useState<'updated' | 'recalled'>('updated');
  const [recentDomain, setRecentDomain] = useState<string>('all');
  const [recentLayer, setRecentLayer] = useState<RecentLayerFilter>('all');
  const [recentStatus, setRecentStatus] = useState<'active' | 'superseded' | 'all'>('active');
  const [recentSearch, setRecentSearch] = useState('');
  const [recentShowAll, setRecentShowAll] = useState(false);
  const prevScopeGenRef = useRef(scopeGen);

  useEffect(() => {
    if (prevScopeGenRef.current === scopeGen) return;
    prevScopeGenRef.current = scopeGen;
    setRecentDomain('all');
    setRecentLayer('all');
    setRecentStatus('active');
    setRecentSearch('');
  }, [scopeGen]);

  useEffect(() => {
    if (overview && recentDomain !== 'all' && !(recentDomain in overview.domain_counts)) {
      setRecentDomain((cur) => (cur === recentDomain ? 'all' : cur));
    }
  }, [overview, recentDomain]);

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
