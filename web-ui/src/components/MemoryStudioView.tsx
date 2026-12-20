import { useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  ArrowRight,
  ArrowUp,
  Compass,
  Eye,
  GitBranch,
  Inbox,
  Maximize2,
  Network,
  RotateCcw,
  Search,
  Sparkles,
  ThumbsDown,
  ThumbsUp,
  Clock,
  ZoomIn,
  ZoomOut,
  Check,
} from 'lucide-react';
import { api, formatShortDate } from '../lib/api';
import {
  buildSearchSuggestions,
  copyTextToClipboard,
  domainColor,
} from '../lib/searchSuggestions';
import type {
  GraphOverviewNode,
  GraphOverviewResponse,
  LocateResponse,
  NavigateNodeView,
} from '../types';

export type MemoryStudioMode = 'navigate' | 'map' | 'recent' | 'locate';

interface MemoryStudioViewProps {
  initialMode?: MemoryStudioMode;
  initialQuery?: string;
  refreshTick: number;
  onModeChange?: (mode: MemoryStudioMode) => void;
  onOpenMemory: (key: string) => void;
  onOpenWorkstream?: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onOpenInbox?: () => void;
}

const RECENT_PAGE_SIZE = 60;

type RecentBucketLabel =
  | 'Last 24 Hours'
  | 'Last 7 Days'
  | 'Last 30 Days'
  | 'Earlier'
  | 'Never Recalled';

const RECENT_BUCKET_ORDER: RecentBucketLabel[] = [
  'Last 24 Hours',
  'Last 7 Days',
  'Last 30 Days',
  'Earlier',
  'Never Recalled',
];

function parseTsMs(iso?: string): number {
  if (!iso) return 0;
  const ms = Date.parse(iso);
  return Number.isNaN(ms) ? 0 : ms;
}

function classifyAgeBucket(tsMs: number, nowMs: number): RecentBucketLabel {
  if (tsMs === 0) return 'Earlier';
  const ageMs = nowMs - tsMs;
  if (ageMs <= 24 * 3_600_000) return 'Last 24 Hours';
  if (ageMs <= 7 * 24 * 3_600_000) return 'Last 7 Days';
  if (ageMs <= 30 * 24 * 3_600_000) return 'Last 30 Days';
  return 'Earlier';
}

function classifyRecentBucket(
  node: GraphOverviewNode,
  sortBy: 'updated' | 'recalled',
  nowMs: number
): RecentBucketLabel {
  if (sortBy === 'recalled') {
    const touchMs = parseTsMs(node.last_touched_at);
    return touchMs === 0 ? 'Never Recalled' : classifyAgeBucket(touchMs, nowMs);
  }
  return classifyAgeBucket(parseTsMs(node.last_updated_at), nowMs);
}

export function MemoryStudioView({
  initialMode = 'map',
  initialQuery = '',
  refreshTick,
  onModeChange,
  onOpenMemory,
  onOpenWorkstream,
  onOpenInbox,
}: MemoryStudioViewProps) {
  const [mode, setMode] = useState<MemoryStudioMode>(initialMode);
  const modeRef = useRef(mode);
  modeRef.current = mode;
  const [pendingInboxCount, setPendingInboxCount] = useState<number>(0);

  const changeMode = (nextMode: MemoryStudioMode) => {
    setMode(nextMode);
    onModeChange?.(nextMode);
  };

  useEffect(() => {
    setMode(initialMode);
  }, [initialMode]);

  // ---- Mode 1: Graph-First Navigate State ----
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
  const [feedbackToast, setFeedbackToast] = useState<string | null>(null);

  // ---- Mode 2: Full Constellation Map State ----
  const [overview, setOverview] = useState<GraphOverviewResponse | null>(null);
  const [domainFilter, setDomainFilter] = useState<string>('all');
  const [edgeFilter, setEdgeFilter] = useState<'all' | 'load_next' | 'related' | 'supersedes'>('load_next');
  const [mapSearch, setMapSearch] = useState('');
  const [spotlightKey, setSpotlightKey] = useState<string | null>(null);
  const [mapPan, setMapPan] = useState({ x: 0, y: 0 });
  const [mapZoom, setMapZoom] = useState(0.95);
  const mapDragRef = useRef<{ sx: number; sy: number; ox: number; oy: number } | null>(null);

  // ---- Mode 3: Recent Updates (Chronological Stream) State ----
  const [recentSort, setRecentSort] = useState<'updated' | 'recalled'>('updated');
  const [recentDomain, setRecentDomain] = useState<string>('all');
  const [recentLayer, setRecentLayer] = useState<'all' | 'abstract' | 'summary' | 'detailed'>('all');
  const [recentStatus, setRecentStatus] = useState<'active' | 'superseded' | 'all'>('active');
  const [recentSearch, setRecentSearch] = useState('');
  const [recentShowAll, setRecentShowAll] = useState(false);

  // ---- Mode 3: White-Box Locate State ----
  const [locateQuery, setLocateQuery] = useState(initialQuery || '');
  const [locateScope, setLocateScope] = useState<'all' | 'memories' | 'todos' | 'workstreams' | 'refs' | 'learnings'>('all');
  const [locateFile, setLocateFile] = useState('');
  const [locateSymbol, setLocateSymbol] = useState('');
  const [locatePattern, setLocatePattern] = useState('');
  const [locateRes, setLocateRes] = useState<LocateResponse | null>(null);
  const locateResRef = useRef<LocateResponse | null>(null);
  locateResRef.current = locateRes;
  const [locateLoading, setLocateLoading] = useState(false);
  const [copiedEvidenceId, setCopiedEvidenceId] = useState<string | null>(null);
  const navSeqRef = useRef(0);
  const fgNavInFlightRef = useRef(false);
  const locateSeqRef = useRef(0);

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
      setTraceId(res.trace_id);
      const nodes = Array.isArray(res.nodes) ? res.nodes : [];
      setNavNodes(nodes);
      const staleMsgs = nodes
        .filter((n) => n.freshness?.freshness === 'stale' || n.freshness?.use_posture === 'skeptical')
        .map((n) => `${n.key}: ${n.freshness.guidance || `${n.freshness.profile} (${n.freshness.freshness})`}`);
      setNavWarnings(staleMsgs);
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
    const existingIdx = navHistory.findIndex(
      (h) => h.startIds.length === 1 && h.startIds[0] === parentKey
    );
    if (existingIdx >= 0) {
      setNavHistory((prev) => prev.slice(0, existingIdx + 1));
      void runNavigate([parentKey]);
    } else {
      void runNavigate([parentKey], parentKey, true);
    }
  };

  const runLocate = async (qOverride?: string, scopeOverride?: typeof locateScope) => {
    const seq = ++locateSeqRef.current;
    setLocateLoading(true);
    try {
      const sc = scopeOverride ?? locateScope;
      const res = await api.locate({
        query: (qOverride ?? locateQuery).trim() || undefined,
        file: locateFile.trim() || undefined,
        symbol: locateSymbol.trim() || undefined,
        pattern_key: locatePattern.trim() || undefined,
        scopes: [sc],
        limit: 15,
      });
      if (locateSeqRef.current !== seq) return;
      setLocateRes(res);
    } finally {
      if (locateSeqRef.current === seq) setLocateLoading(false);
    }
  };

  useEffect(() => {
    const current = navHistoryRef.current[navHistoryRef.current.length - 1];
    void runNavigate(current.startIds, undefined, current.startIds.length === 0, true);
    void api.graphOverview().then(setOverview);
    void api.listLearnings({ status: 'inbox', limit: 1 }).then((r) => setPendingInboxCount(r.total));
    if (refreshTick > 0 && modeRef.current === 'locate' && locateResRef.current) {
      void runLocate();
    }
  }, [refreshTick]);

  useEffect(() => {
    if (initialQuery) {
      changeMode('locate');
      setLocateQuery(initialQuery);
      void runLocate(initialQuery);
    }
  }, [initialQuery]);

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

  const matchesNodeFilter = (n: GraphOverviewResponse['nodes'][number]) => {
    if (domainFilter === 'all') return true;
    if (domainFilter === '__islands__') {
      return n.status === 'active' && n.reachable_from_init === false;
    }
    return n.domain === domainFilter;
  };

  // Compute deterministic radial domain-cluster layout for all graph nodes
  const layout = useMemo(() => {
    if (!overview) return { pos: new Map<string, { x: number; y: number }>(), centers: [] as { domain: string; x: number; y: number; count: number }[] };
    const byDomain = new Map<string, typeof overview.nodes>();
    for (const n of overview.nodes) {
      if (!matchesNodeFilter(n)) continue;
      const list = byDomain.get(n.domain) ?? [];
      list.push(n);
      byDomain.set(n.domain, list);
    }

    const domains = Array.from(byDomain.entries()).sort((a, b) => b[1].length - a[1].length);
    const pos = new Map<string, { x: number; y: number }>();
    const centers: { domain: string; x: number; y: number; count: number }[] = [];

    const W = 1280;
    const H = 840;

    // Smart cluster centers depending on domain count
    const clusterCoords: [number, number][] =
      domains.length === 1
        ? [[W / 2, H / 2]]
        : [
            [325, 445], // largest domain cluster
            [865, 290], // 2nd domain cluster
            [780, 650], // 3rd domain cluster
            [1105, 625], // 4th domain cluster
          ];

    domains.forEach(([dom, nodes], dIdx) => {
      const [cx, cy] = clusterCoords[dIdx] || [W / 2 + (dIdx - 2) * 200, H / 2];
      centers.push({ domain: dom, x: cx, y: cy, count: nodes.length });

      // Sort: init_set & abstract in inner ring, high-activation & high-degree next, remaining in concentric golden-angle spiral
      const sorted = [...nodes].sort((a, b) => {
        const wa =
          (a.is_init ? 100 : 0) +
          (a.layer === 'abstract' ? 50 : 0) +
          Math.round((a.activation_score ?? 0) * 10) +
          a.degree;
        const wb =
          (b.is_init ? 100 : 0) +
          (b.layer === 'abstract' ? 50 : 0) +
          Math.round((b.activation_score ?? 0) * 10) +
          b.degree;
        return wb - wa;
      });

      const golden = 2.399963229728653;
      const spread = nodes.length > 100 ? 27 : nodes.length > 40 ? 28 : 30;
      sorted.forEach((n, idx) => {
        if (sorted.length === 1) {
          pos.set(n.key, { x: cx, y: cy });
          return;
        }
        const r = Math.sqrt(idx + 1.6) * spread;
        const theta = idx * golden;
        pos.set(n.key, {
          x: cx + Math.cos(theta) * r,
          y: cy + Math.sin(theta) * r * 0.88,
        });
      });
    });

    return { pos, centers };
  }, [overview, domainFilter]);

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

  const visibleNodes = useMemo(() => {
    if (!overview) return [];
    return overview.nodes.filter(matchesNodeFilter);
  }, [overview, domainFilter]);

  const visibleEdges = useMemo(() => {
    if (!overview) return [];
    const out: {
      edge: (typeof overview.edges)[number];
      p1: { x: number; y: number };
      p2: { x: number; y: number };
    }[] = [];
    for (const e of overview.edges) {
      if (edgeFilter !== 'all' && e.kind !== edgeFilter) continue;
      const p1 = layout.pos.get(e.src);
      const p2 = layout.pos.get(e.dst);
      if (!p1 || !p2) continue;
      out.push({ edge: e, p1, p2 });
    }
    return out;
  }, [overview, edgeFilter, layout.pos]);

  const recentFiltered = useMemo(() => {
    if (!overview) return [];
    const q = recentSearch.trim().toLowerCase();
    const filtered = overview.nodes.filter((n) => {
      const isSuperseded = n.status === 'superseded' || (n.superseded_by?.length ?? 0) > 0;
      if (recentStatus === 'active' && (n.status !== 'active' || isSuperseded)) return false;
      if (recentStatus === 'superseded' && !isSuperseded) return false;
      if (recentDomain !== 'all' && n.domain !== recentDomain) return false;
      if (recentLayer !== 'all' && n.layer !== recentLayer) return false;
      if (q) {
        const hay = `${n.key}\n${n.title}\n${n.description}`.toLowerCase();
        if (!hay.includes(q)) return false;
      }
      return true;
    });
    return filtered.sort((a, b) => {
      if (recentSort === 'recalled') {
        const aTouch = parseTsMs(a.last_touched_at);
        const bTouch = parseTsMs(b.last_touched_at);
        if (aTouch !== bTouch) return bTouch - aTouch;
      }
      return parseTsMs(b.last_updated_at) - parseTsMs(a.last_updated_at) || a.key.localeCompare(b.key);
    });
  }, [overview, recentStatus, recentDomain, recentLayer, recentSearch, recentSort]);

  const recentBuckets = useMemo(() => {
    const nowMs = Date.now();
    const slice = recentShowAll
      ? recentFiltered
      : recentFiltered.slice(0, RECENT_PAGE_SIZE);
    const byBucket = new Map<RecentBucketLabel, GraphOverviewNode[]>();
    for (const n of slice) {
      const b = classifyRecentBucket(n, recentSort, nowMs);
      const list = byBucket.get(b) ?? [];
      list.push(n);
      byBucket.set(b, list);
    }
    return RECENT_BUCKET_ORDER.map((label) => ({
      label,
      items: byBucket.get(label) ?? [],
    })).filter((g) => g.items.length > 0);
  }, [recentFiltered, recentShowAll, recentSort]);

  const suggestedQueries = useMemo(
    () => buildSearchSuggestions(overview?.nodes),
    [overview?.nodes]
  );

  const initRootCount = overview?.init_keys.length ?? 0;

  return (
    <div className="flex h-full flex-col overflow-hidden">
      {/* Studio Sub-Navigation */}
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-5 py-3">
        <div>
          <h1 className="text-base font-bold tracking-tight">Memory Graph & White-Box Search Studio</h1>
          <p className="text-xs text-[var(--ink-secondary)]">
            Graph-First Reasoning Navigation ({initRootCount} init roots · {overview?.nodes.length ?? 0} memories · {overview?.edges.length ?? 0} typed edges)
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {(overview?.unreachable_count ?? 0) > 0 && (
            <button
              onClick={() => {
                changeMode('map');
                setDomainFilter('__islands__');
              }}
              className="inline-flex items-center gap-1.5 rounded-xl border border-amber-500/40 bg-amber-500/12 px-3 py-1.5 text-xs font-semibold text-amber-800 transition hover:bg-amber-500/20 dark:text-amber-200"
            >
              <AlertTriangle className="h-3.5 w-3.5" />
              <span>Islands ({overview?.unreachable_count})</span>
            </button>
          )}
          {pendingInboxCount > 0 && onOpenInbox && (
            <button
              onClick={onOpenInbox}
              className="inline-flex items-center gap-1.5 rounded-xl border border-amber-500/35 bg-amber-500/10 px-3 py-1.5 text-xs font-semibold text-amber-800 transition hover:bg-amber-500/20 dark:text-amber-300"
            >
              <Inbox className="h-3.5 w-3.5" />
              <span>Inbox ({pendingInboxCount})</span>
            </button>
          )}
        <div className="no-scrollbar flex max-w-full items-center gap-1 overflow-x-auto rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-1 text-xs">
          <button
            onClick={() => changeMode('navigate')}
            className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium transition sm:px-3 ${
              mode === 'navigate' ? 'bg-indigo-600 text-white' : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
            }`}
          >
            <Compass className="h-3.5 w-3.5 shrink-0" /> Graph-First Walk
          </button>
          <button
            onClick={() => changeMode('map')}
            className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium transition sm:px-3 ${
              mode === 'map' ? 'bg-indigo-600 text-white' : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
            }`}
          >
            <Network className="h-3.5 w-3.5 shrink-0" /> Full Constellation ({overview?.nodes.length ?? 0})
          </button>
          <button
            onClick={() => changeMode('recent')}
            className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium transition sm:px-3 ${
              mode === 'recent' ? 'bg-indigo-600 text-white' : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
            }`}
          >
            <Clock className="h-3.5 w-3.5 shrink-0" /> Recent Updates
          </button>
          <button
            onClick={() => changeMode('locate')}
            className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium transition sm:px-3 ${
              mode === 'locate' ? 'bg-indigo-600 text-white' : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
            }`}
          >
            <Search className="h-3.5 w-3.5 shrink-0" /> White-Box Search Lab
          </button>
        </div>
        </div>
      </div>

      {/* MODE 1: Graph-First Reasoning Walk */}
      {mode === 'navigate' && (
        <div className="flex-1 overflow-y-auto p-6">
          <div className="mx-auto max-w-6xl space-y-4">
            {/* Breadcrumb & Trace Feedback Bar */}
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-4 py-3">
              <div className="flex flex-wrap items-center gap-1.5 text-xs">
                <button
                  onClick={() => void runNavigate([], 'init_set (roots)', true)}
                  className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1 font-medium hover:border-indigo-400"
                >
                  <RotateCcw className="h-3 w-3" /> Reset
                </button>
                {navHistory.map((step, i) => (
                  <span key={i} className="inline-flex items-center gap-1">
                    {i > 0 && <ArrowRight className="h-3 w-3 text-[var(--ink-muted)]" />}
                    <button
                      onClick={() => {
                        setNavHistory((prev) => prev.slice(0, i + 1));
                        void runNavigate(step.startIds);
                      }}
                      className={`font-mono-code rounded px-2 py-0.5 ${
                        i === navHistory.length - 1
                          ? 'bg-indigo-500/15 font-semibold text-indigo-700 dark:text-indigo-300'
                          : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
                      }`}
                    >
                      {step.label}
                    </button>
                  </span>
                ))}
              </div>

              <div className="flex items-center gap-2 text-xs">
                {traceId && (
                  <span className="font-mono-code hidden text-[11px] text-[var(--ink-muted)] sm:inline">
                    {traceId}
                  </span>
                )}
                <button
                  onClick={() => void sendFeedback('helpful')}
                  className="inline-flex items-center gap-1 rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-2.5 py-1 font-medium text-emerald-700 hover:bg-emerald-500/20 dark:text-emerald-300"
                >
                  <ThumbsUp className="h-3 w-3" /> Helpful
                </button>
                <button
                  onClick={() => void sendFeedback('missed')}
                  className="inline-flex items-center gap-1 rounded-lg border border-rose-500/30 bg-rose-500/10 px-2.5 py-1 font-medium text-rose-700 hover:bg-rose-500/20 dark:text-rose-300"
                >
                  <ThumbsDown className="h-3 w-3" /> Missed
                </button>
                <button
                  onClick={() => void sendFeedback('stale')}
                  className="inline-flex items-center gap-1 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2.5 py-1 font-medium text-amber-700 hover:bg-amber-500/20 dark:text-amber-300"
                >
                  <Clock className="h-3 w-3" /> Stale
                </button>
              </div>
            </div>

            {feedbackToast && (
              <div className="flex items-center gap-2 rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-4 py-2 text-xs text-emerald-800 dark:text-emerald-200">
                <Check className="h-4 w-4" /> {feedbackToast}
              </div>
            )}

            {navWarnings.length > 0 && (
              <div className="rounded-xl border border-amber-500/35 bg-amber-500/10 px-4 py-2.5 text-xs text-amber-800 dark:text-amber-200">
                <div className="flex items-center gap-1.5 font-semibold">
                  <AlertTriangle className="h-3.5 w-3.5" /> Freshness Advisories
                </div>
                <ul className="mt-1 list-disc pl-5 space-y-0.5">
                  {navWarnings.map((w, i) => (
                    <li key={i}>{w}</li>
                  ))}
                </ul>
              </div>
            )}

            {navHint && (
              <div className="text-xs text-[var(--ink-muted)]">{navHint}</div>
            )}

            {/* Cards Grid */}
            {navLoading ? (
              <div className="py-12 text-center text-sm text-[var(--ink-muted)]">Traversing memory graph…</div>
            ) : (
              <div className="grid gap-3.5 md:grid-cols-2">
                {navNodes.map((n) => {
                  const navAct = n.activation_score ?? 0;
                  const navCiteDays = n.citation_days ?? 0;
  return (
                  <div
                    key={n.key}
                    className="flex flex-col justify-between rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 transition hover:border-indigo-400/60 hover:shadow-sm"
                  >
                    <div>
                      <div className="flex flex-wrap items-center justify-between gap-1.5 text-[11px]">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="font-mono-code rounded bg-[var(--bg-subtle)] px-2 py-0.5 text-[var(--ink-secondary)]">
                            {n.key}
                          </span>
                          {n.is_init && (
                            <span className="inline-flex items-center gap-0.5 rounded-full bg-indigo-500/15 px-2 py-0.5 font-medium text-indigo-700 dark:text-indigo-300">
                              <Sparkles className="h-2.5 w-2.5" /> root
                            </span>
                          )}
                          <span className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[var(--ink-muted)]">
                            {n.layer} · d{n.depth}
                          </span>
                          {navAct > 0 && (
                            <span className="font-mono-code rounded-full bg-amber-500/12 px-2 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
                              act:{navAct.toFixed(2)} · {navCiteDays}d
                            </span>
                          )}
                          {n.superseded_by && n.superseded_by.length > 0 && (
                            <span className="font-mono-code rounded-full bg-rose-500/15 px-2 py-0.5 text-[10px] font-medium text-rose-700 dark:text-rose-300">
                              superseded → {n.superseded_by[0]}
                            </span>
                          )}
                        </div>
                        <span
                          className={`rounded-full px-2 py-0.5 text-[10px] font-medium ${
                            n.freshness?.freshness === 'stale'
                              ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                              : n.freshness?.freshness === 'fresh'
                                ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                                : 'bg-sky-500/10 text-sky-700 dark:text-sky-300'
                          }`}
                        >
                          {n.freshness?.profile || 'workflow'} · {n.freshness?.freshness || 'fresh'}
                        </span>
                      </div>

                      <h3 className="mt-2 text-sm font-semibold leading-snug">{n.title}</h3>
                      <p className="mt-1 text-xs leading-relaxed text-[var(--ink-secondary)]">
                        {n.description}
                      </p>

                      {(n.freshness?.freshness === 'stale' || n.freshness?.use_posture === 'skeptical') && n.freshness?.guidance && (
                        <div className="mt-2 rounded-lg bg-amber-500/10 px-2.5 py-1 text-[11px] text-amber-800 dark:text-amber-200">
                          {n.freshness.guidance}
                        </div>
                      )}

                      {n.reverse_load_next.length > 0 && (
                        <div className="mt-3">
                          <div className="text-[10px] font-semibold uppercase tracking-wider text-emerald-700 dark:text-emerald-400">
                            parents ({n.reverse_load_next.length})
                          </div>
                          <div className="mt-1 flex flex-wrap gap-1">
                            {n.reverse_load_next.map((parentKey) => (
                              <button
                                key={parentKey}
                                onClick={() => walkToParent(parentKey)}
                                title={`Walk upward to parent ${parentKey}`}
                                className="font-mono-code inline-flex items-center gap-1 rounded-md border border-emerald-500/25 bg-emerald-500/8 px-2 py-0.5 text-[11px] text-emerald-800 hover:bg-emerald-500/20 dark:text-emerald-300"
                              >
                                <ArrowUp className="h-2.5 w-2.5" /> {parentKey}
                              </button>
                            ))}
                          </div>
                        </div>
                      )}

                      {n.load_next.length > 0 && (
                        <div className="mt-3">
                          <div className="text-[10px] font-semibold uppercase tracking-wider text-indigo-600 dark:text-indigo-400">
                            load_next ({n.load_next.length})
                          </div>
                          <div className="mt-1 flex flex-wrap gap-1">
                            {n.load_next.slice(0, 6).map((child) => (
                              <button
                                key={child}
                                onClick={() => void runNavigate([child], child)}
                                className="font-mono-code inline-flex items-center gap-1 rounded-md border border-indigo-500/25 bg-indigo-500/8 px-2 py-0.5 text-[11px] text-indigo-700 hover:bg-indigo-500/20 dark:text-indigo-300"
                              >
                                <ArrowRight className="h-2.5 w-2.5" /> {child}
                              </button>
                            ))}
                            {n.load_next.length > 6 && (
                              <span className="px-1 text-[11px] text-[var(--ink-muted)]">
                                +{n.load_next.length - 6} more
                              </span>
                            )}
                            {(n.folded_cold_count ?? 0) > 0 && (
                              <span className="rounded bg-amber-500/10 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
                                +{n.folded_cold_count} cold folded
                              </span>
                            )}
                          </div>
                        </div>
                      )}
                    </div>

                    <div className="mt-3 flex items-center justify-between border-t border-[var(--border-hairline)]/70 pt-2.5 text-xs">
                      <span className="text-[11px] text-[var(--ink-muted)]">
                        {n.related.length} related · {n.linked_assets.length} assets
                      </span>
                      <div className="flex items-center gap-1.5">
                        {n.load_next.length > 0 && (
                          <button
                            onClick={() => void runNavigate([n.key], n.key)}
                            className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-indigo-500"
                          >
                            <GitBranch className="h-3 w-3" /> Expand ({n.load_next.length})
                          </button>
                        )}
                        <button
                          onClick={() => onOpenMemory(n.key)}
                          className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[11px] font-medium hover:border-indigo-400"
                        >
                          <Eye className="h-3 w-3" /> Full Details
                        </button>
                      </div>
                    </div>
                  </div>
                  );
                })}
              </div>
            )}
          </div>
        </div>
      )}

      {/* MODE 2: Full Knowledge Constellation */}
      {mode === 'map' && (
        <div className="relative flex flex-1 flex-col overflow-hidden">
          {/* Map Controls */}
          <div className="z-10 flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-4 py-2 text-xs">
            <div className="flex flex-wrap items-center gap-1.5">
              <button
                onClick={() => setDomainFilter('all')}
                className={`rounded-full px-2.5 py-0.5 font-medium ${
                  domainFilter === 'all' ? 'bg-[var(--ink-primary)] text-[var(--bg-surface)]' : 'bg-[var(--bg-subtle)]'
                }`}
              >
                All ({overview?.nodes.length ?? 0})
              </button>
              {(overview?.unreachable_count ?? 0) > 0 && (
                <button
                  onClick={() => setDomainFilter('__islands__')}
                  className={`inline-flex items-center gap-1 rounded-full px-2.5 py-0.5 font-medium ${
                    domainFilter === '__islands__'
                      ? 'bg-amber-600 text-white'
                      : 'border border-amber-500/40 bg-amber-500/12 text-amber-800 hover:bg-amber-500/20 dark:text-amber-200'
                  }`}
                >
                  <AlertTriangle className="h-3 w-3" />
                  Unreachable ({overview?.unreachable_count})
                </button>
              )}
              {Object.entries(overview?.domain_counts ?? {})
                .sort((a, b) => b[1] - a[1])
                .map(([dom, cnt]) => (
                  <button
                    key={dom}
                    onClick={() => setDomainFilter(dom)}
                    className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 font-medium ${
                      domainFilter === dom
                        ? 'bg-[var(--ink-primary)] text-[var(--bg-surface)]'
                        : 'bg-[var(--bg-subtle)] hover:opacity-80'
                    }`}
                  >
                    <span className="h-2 w-2 rounded-full" style={{ background: domainColor(dom) }} />
                    {dom} ({cnt})
                  </button>
                ))}
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <select
                value={edgeFilter}
                onChange={(e) => setEdgeFilter(e.target.value as typeof edgeFilter)}
                className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1 text-xs"
              >
                <option value="load_next">Edges: load_next only</option>
                <option value="all">Edges: all ({overview?.edges.length ?? 0})</option>
                <option value="related">Edges: related only</option>
                <option value="supersedes">Edges: supersedes only</option>
              </select>

              <input
                value={mapSearch}
                onChange={(e) => setMapSearch(e.target.value)}
                placeholder="Highlight node key/title…"
                className="w-44 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs"
              />

              <div className="flex items-center rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-1 py-0.5">
                <button onClick={() => setMapZoom((z) => Math.max(0.45, z - 0.15))} className="p-1">
                  <ZoomOut className="h-3.5 w-3.5" />
                </button>
                <span className="w-10 text-center font-mono-code text-[11px]">{Math.round(mapZoom * 100)}%</span>
                <button onClick={() => setMapZoom((z) => Math.min(2.4, z + 0.15))} className="p-1">
                  <ZoomIn className="h-3.5 w-3.5" />
                </button>
                <button
                  onClick={() => {
                    setMapPan({ x: 0, y: 0 });
                    setMapZoom(0.95);
                    setSpotlightKey(null);
                  }}
                  className="p-1"
                  title="Reset view"
                >
                  <Maximize2 className="h-3.5 w-3.5" />
                </button>
              </div>
            </div>
          </div>

          {/* Interactive SVG Constellation */}
          <div
            className="canvas-dot-grid relative flex-1 cursor-grab overflow-hidden active:cursor-grabbing"
            onPointerDown={(e) => {
              if ((e.target as HTMLElement).closest('[data-node]')) return;
              setSpotlightKey(null);
              mapDragRef.current = {
                sx: e.clientX,
                sy: e.clientY,
                ox: mapPan.x,
                oy: mapPan.y,
              };
            }}
            onPointerMove={(e) => {
              const d = mapDragRef.current;
              if (!d) return;
              setMapPan({ x: d.ox + (e.clientX - d.sx), y: d.oy + (e.clientY - d.sy) });
            }}
            onPointerUp={() => (mapDragRef.current = null)}
            onPointerLeave={() => (mapDragRef.current = null)}
          >
            <svg className="h-full w-full" viewBox="0 0 1280 840">
              <g transform={`translate(${mapPan.x}, ${mapPan.y}) scale(${mapZoom})`}>
                {/* Domain Cluster Labels */}
                {layout.centers.map((c) => (
                  <g key={c.domain} transform={`translate(${c.x}, ${c.y})`}>
                    <text
                      y={c.count > 100 ? -365 : c.count > 40 ? -245 : -130}
                      textAnchor="middle"
                      fill={domainColor(c.domain)}
                      fontSize="14"
                      fontWeight="700"
                      opacity="0.85"
                    >
                      {c.domain} ({c.count})
                    </text>
                  </g>
                ))}

                {/* Edges */}
                {visibleEdges.map(({ edge: e, p1, p2 }, i) => {
                  const isFocus =
                    spotlightKey && (e.src === spotlightKey || e.dst === spotlightKey);
                  const opacity = spotlightKey ? (isFocus ? 0.85 : 0.05) : e.kind === 'load_next' ? 0.28 : 0.14;
                  const stroke =
                    e.kind === 'load_next'
                      ? '#6366f1'
                      : e.kind === 'supersedes'
                        ? '#f59e0b'
                        : '#94a3b8';
  return (
                    <line
                      key={i}
                      x1={p1.x}
                      y1={p1.y}
                      x2={p2.x}
                      y2={p2.y}
                      stroke={stroke}
                      strokeWidth={isFocus ? 2.1 : e.kind === 'load_next' ? 1.1 : 0.75}
                      strokeOpacity={opacity}
                    />
                  );
                })}

                {/* Nodes */}
                {visibleNodes.map((n) => {
                  const p = layout.pos.get(n.key)!;
                  const q = mapSearch.trim().toLowerCase();
                  const isMatch =
                    q.length > 0 &&
                    (n.key.toLowerCase().includes(q) || n.title.toLowerCase().includes(q));
                  const dimmed =
                    (spotlightKey && !spotlightNeighbors.has(n.key)) ||
                    (q.length > 0 && !isMatch);
                  const radius = n.is_init
                    ? 10
                    : n.layer === 'abstract'
                      ? 8.5
                      : Math.min(8, 4.2 + Math.sqrt(n.degree) * 0.85);
                  const col = domainColor(n.domain);
                  const showLabel = spotlightKey
                    ? n.key === spotlightKey || spotlightNeighbors.has(n.key)
                    : n.is_init || isMatch || mapZoom >= 1.5;

  return (
                    <g
                      key={n.key}
                      data-node="true"
                      transform={`translate(${p.x}, ${p.y})`}
                      style={{ cursor: 'pointer', opacity: dimmed ? 0.18 : n.status === 'superseded' ? 0.45 : 1 }}
                      onClick={(ev) => {
                        ev.stopPropagation();
                        setSpotlightKey(n.key);
                      }}
                      onDoubleClick={(ev) => {
                        ev.stopPropagation();
                        onOpenMemory(n.key);
                      }}
                    >
                      {n.is_init && (
                        <circle r={radius + 5} fill="none" stroke={col} strokeWidth="2" strokeOpacity="0.45" />
                      )}
                      {isMatch && (
                        <circle r={radius + 7} fill="none" stroke="#f43f5e" strokeWidth="2.5" />
                      )}
                      <circle
                        r={radius}
                        fill={col}
                        stroke={n.key === spotlightKey ? '#ffffff' : 'rgba(255,255,255,0.65)'}
                        strokeWidth={n.key === spotlightKey ? 2.5 : 1}
                      />
                      {showLabel && (
                        <text
                          y={radius + 12}
                          textAnchor="middle"
                          fontSize={n.is_init || n.key === spotlightKey ? '10.5' : '9'}
                          fontWeight={n.is_init || n.key === spotlightKey ? '600' : '400'}
                          fill="currentColor"
                        >
                          {n.key.length > 34 ? `${n.key.slice(0, 32)}…` : n.key}
                        </text>
                      )}
                    </g>
                  );
                })}
              </g>
            </svg>

            {/* Spotlight Card HUD */}
            {spotlightKey && overview && (
              (() => {
                const node = overview.nodes.find((n) => n.key === spotlightKey);
                if (!node) return null;
  return (
                  <div
                    onPointerDown={(e) => e.stopPropagation()}
                    className="absolute right-3 bottom-3 left-3 z-20 w-auto rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)]/95 p-4 shadow-xl backdrop-blur-sm sm:right-4 sm:bottom-4 sm:left-auto sm:w-80"
                  >
                    <div className="flex items-center justify-between gap-2 text-[11px]">
                      <span className="font-mono-code truncate font-semibold text-indigo-600 dark:text-indigo-400">
                        {node.key}
                      </span>
                      <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5">{node.layer}</span>
                    </div>
                    <div className="mt-1 text-sm font-semibold">{node.title}</div>
                    <p className="mt-1 line-clamp-3 text-xs text-[var(--ink-secondary)]">
                      {node.description}
                    </p>
                    <div className="mt-2.5 flex items-center justify-between text-[11px] text-[var(--ink-muted)]">
                      <span>{node.load_next_count} load_next · {node.related_count} related</span>
                      <div className="flex gap-1.5">
                        <button
                          onClick={() => {
                            changeMode('navigate');
                            void runNavigate([node.key], node.key, true);
                          }}
                          className="rounded-md border border-[var(--border-hairline)] px-2 py-1 font-medium text-[var(--ink-primary)] hover:border-indigo-400"
                        >
                          Walk
                        </button>
                        <button
                          onClick={() => onOpenMemory(node.key)}
                          className="rounded-md bg-indigo-600 px-2.5 py-1 font-medium text-white hover:bg-indigo-500"
                        >
                          Inspect
                        </button>
                      </div>
                    </div>
                  </div>
                );
              })()
            )}

            <div className="pointer-events-none absolute bottom-3 left-3 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)]/90 px-2.5 py-1 text-[11px] text-[var(--ink-muted)]">
              Click a node to spotlight its 1-hop neighborhood · Double-click to inspect memory · Drag background to pan
            </div>
          </div>
        </div>
      )}

      {/* MODE 3: Recent Updates (Chronological Memory Stream) */}
      {mode === 'recent' && (
        <div className="flex-1 overflow-y-auto p-6">
          <div className="mx-auto max-w-6xl space-y-4">
            {/* Toolbar: Sort, Domain Pills, Layer/Status Filters & Search */}
            <div className="space-y-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
              <div className="flex flex-wrap items-center justify-between gap-2.5">
                <div className="inline-flex items-center gap-1 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-1 text-xs">
                  <button
                    onClick={() => setRecentSort('updated')}
                    className={`rounded-lg px-2.5 py-1 font-medium transition ${
                      recentSort === 'updated'
                        ? 'bg-indigo-600 text-white'
                        : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
                    }`}
                  >
                    Updated (Newest)
                  </button>
                  <button
                    onClick={() => setRecentSort('recalled')}
                    className={`rounded-lg px-2.5 py-1 font-medium transition ${
                      recentSort === 'recalled'
                        ? 'bg-indigo-600 text-white'
                        : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
                    }`}
                  >
                    Recalled (Cited)
                  </button>
                </div>

                <div className="flex flex-wrap items-center gap-2 text-xs">
                  <select
                    aria-label="Filter recent memories by layer"
                    value={recentLayer}
                    onChange={(e) => setRecentLayer(e.target.value as typeof recentLayer)}
                    className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
                  >
                    <option value="all">Layer: All</option>
                    <option value="abstract">Layer: abstract</option>
                    <option value="summary">Layer: summary</option>
                    <option value="detailed">Layer: detailed</option>
                  </select>

                  <select
                    aria-label="Filter recent memories by status"
                    value={recentStatus}
                    onChange={(e) => setRecentStatus(e.target.value as typeof recentStatus)}
                    className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
                  >
                    <option value="active">Status: Active</option>
                    <option value="superseded">Status: Superseded</option>
                    <option value="all">Status: All</option>
                  </select>

                  <div className="relative min-w-[220px]">
                    <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
                    <input
                      value={recentSearch}
                      onChange={(e) => setRecentSearch(e.target.value)}
                      placeholder="Filter recent memories by key, title, or summary…"
                      className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs"
                    />
                  </div>
                </div>
              </div>

              <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                <div className="flex flex-wrap items-center gap-1.5">
                  <button
                    onClick={() => setRecentDomain('all')}
                    className={`rounded-full px-2.5 py-0.5 font-medium ${
                      recentDomain === 'all'
                        ? 'bg-[var(--ink-primary)] text-[var(--bg-surface)]'
                        : 'bg-[var(--bg-subtle)]'
                    }`}
                  >
                    All ({overview?.nodes.length ?? 0})
                  </button>
                  {Object.entries(overview?.domain_counts ?? {})
                    .sort((a, b) => b[1] - a[1])
                    .map(([dom, cnt]) => (
                      <button
                        key={dom}
                        onClick={() => setRecentDomain(dom)}
                        className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 font-medium ${
                          recentDomain === dom
                            ? 'bg-[var(--ink-primary)] text-[var(--bg-surface)]'
                            : 'bg-[var(--bg-subtle)] hover:opacity-80'
                        }`}
                      >
                        <span
                          className="h-2 w-2 rounded-full"
                          style={{ background: domainColor(dom) }}
                        />
                        {dom} ({cnt})
                      </button>
                    ))}
                </div>
                <span className="font-mono-code text-[11px] text-[var(--ink-muted)]">
                  Showing {Math.min(recentFiltered.length, recentShowAll ? recentFiltered.length : RECENT_PAGE_SIZE)} of {recentFiltered.length}
                </span>
              </div>
            </div>

            {!overview ? (
              <div className="py-12 text-center text-sm text-[var(--ink-muted)]">
                Loading memory timeline…
              </div>
            ) : recentFiltered.length === 0 ? (
              <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] py-12 text-center text-xs text-[var(--ink-muted)]">
                No memories match the current recent filters.
              </div>
            ) : (
              <div className="space-y-5">
                {recentBuckets.map((bucket) => (
                  <div key={bucket.label} className="space-y-2.5">
                    <div className="flex items-center gap-2 px-1">
                      <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
                        {bucket.label}
                      </h2>
                      <span className="font-mono-code rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] text-[var(--ink-muted)]">
                        {bucket.items.length}
                      </span>
                    </div>

                    <div className="grid gap-3 md:grid-cols-2">
                      {bucket.items.map((n) => {
                        const actScore = n.activation_score ?? 0;
                        const citeDays = n.citation_days ?? 0;
                        const updDate = n.last_updated_at ? n.last_updated_at.slice(0, 10) : '';
  return (
                          <div
                            key={n.key}
                            data-recent-key={n.key}
                            className="flex flex-col justify-between rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 transition hover:border-indigo-400/60 hover:shadow-sm"
                          >
                            <div>
                              <div className="flex flex-wrap items-center justify-between gap-1.5 text-[11px]">
                                <div className="flex flex-wrap items-center gap-1.5">
                                  <span className="inline-flex items-center gap-1 rounded-full bg-indigo-500/10 px-2 py-0.5 font-medium text-indigo-700 dark:text-indigo-300">
                                    <Clock className="h-3 w-3" />
                                    Updated {formatShortDate(n.last_updated_at)}
                                    {updDate ? ` · ${updDate}` : ''}
                                  </span>
                                  {n.last_touched_at && (
                                    <span className="rounded-full bg-emerald-500/10 px-2 py-0.5 text-[10px] font-medium text-emerald-700 dark:text-emerald-300">
                                      Recalled {formatShortDate(n.last_touched_at)}
                                    </span>
                                  )}
                                </div>
                                <span className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] text-[var(--ink-muted)]">
                                  {n.layer} · {n.freshness_profile}
                                </span>
                              </div>

                              <div className="mt-2 flex flex-wrap items-center gap-1.5 text-[11px]">
                                <span className="font-mono-code rounded bg-[var(--bg-subtle)] px-2 py-0.5 text-[var(--ink-secondary)]">
                                  {n.key}
                                </span>
                                <span className="inline-flex items-center gap-1 rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] text-[var(--ink-secondary)]">
                                  <span
                                    className="h-1.5 w-1.5 rounded-full"
                                    style={{ background: domainColor(n.domain) }}
                                  />
                                  {n.domain}
                                </span>
                                {n.is_init && (
                                  <span className="inline-flex items-center gap-0.5 rounded-full bg-indigo-500/15 px-2 py-0.5 text-[10px] font-medium text-indigo-700 dark:text-indigo-300">
                                    <Sparkles className="h-2.5 w-2.5" /> root
                                  </span>
                                )}
                                {actScore > 0 && (
                                  <span className="font-mono-code rounded-full bg-amber-500/12 px-2 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
                                    act:{actScore.toFixed(2)} · {citeDays}d
                                  </span>
                                )}
                                {n.status === 'active' && n.reachable_from_init === false && (
                                  <span className="inline-flex items-center gap-0.5 rounded-full bg-amber-500/15 px-2 py-0.5 text-[10px] font-medium text-amber-800 dark:text-amber-300">
                                    <AlertTriangle className="h-2.5 w-2.5" /> island
                                  </span>
                                )}
                                {n.superseded_by && n.superseded_by.length > 0 && (
                                  <span className="font-mono-code rounded-full bg-rose-500/15 px-2 py-0.5 text-[10px] font-medium text-rose-700 dark:text-rose-300">
                                    superseded → {n.superseded_by[0]}
                                  </span>
                                )}
                              </div>

                              <h3 className="mt-2 text-sm font-semibold leading-snug">{n.title}</h3>
                              <p className="mt-1 line-clamp-2 text-xs leading-relaxed text-[var(--ink-secondary)]">
                                {n.description}
                              </p>
                            </div>

                            <div className="mt-3 flex items-center justify-between border-t border-[var(--border-hairline)]/70 pt-2.5 text-xs">
                              <span className="text-[11px] text-[var(--ink-muted)]">
                                {n.load_next_count} load_next · {n.related_count} related
                                {n.linked_skills_count > 0 ? ` · ${n.linked_skills_count} skills` : ''}
                                {n.linked_assets_count > 0 ? ` · ${n.linked_assets_count} assets` : ''}
                              </span>
                              <div className="flex items-center gap-1.5">
                                <button
                                  onClick={() => {
                                    changeMode('navigate');
                                    void runNavigate([n.key], n.key, true);
                                  }}
                                  className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[11px] font-medium hover:border-indigo-400"
                                >
                                  <GitBranch className="h-3 w-3" /> Walk
                                </button>
                                <button
                                  onClick={() => onOpenMemory(n.key)}
                                  className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-indigo-500"
                                >
                                  <Eye className="h-3 w-3" /> Inspect
                                </button>
                              </div>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  </div>
                ))}

                {!recentShowAll && recentFiltered.length > RECENT_PAGE_SIZE && (
                  <div className="flex justify-center pt-1">
                    <button
                      onClick={() => setRecentShowAll(true)}
                      className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-4 py-2 text-xs font-medium hover:border-indigo-400"
                    >
                      Show all ({recentFiltered.length})
                    </button>
                  </div>
                )}
              </div>
            )}
          </div>
        </div>
      )}

      {/* MODE 4: White-Box Search Lab */}
      {mode === 'locate' && (
        <div className="flex-1 overflow-y-auto p-6">
          <div className="mx-auto max-w-5xl space-y-5">
            {/* Search Console */}
            <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 space-y-3">
              <div className="flex flex-wrap gap-2">
                <div className="relative flex-1 min-w-[240px]">
                  <Search className="pointer-events-none absolute left-3 top-2.5 h-4 w-4 text-[var(--ink-muted)]" />
                  <input
                    value={locateQuery}
                    onChange={(e) => setLocateQuery(e.target.value)}
                    onKeyDown={(e) => e.key === 'Enter' && void runLocate()}
                    placeholder="Search memories, todos, workstreams, refs, or exact IDs (e.g. tod_…, architecture)…"
                    className="w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-2 pl-9 pr-3 text-sm"
                  />
                </div>
                <button
                  disabled={locateLoading}
                  onClick={() => void runLocate()}
                  className="rounded-xl bg-indigo-600 px-5 py-2 text-xs font-semibold text-white hover:bg-indigo-500"
                >
                  {locateLoading ? 'Locating…' : 'Locate'}
                </button>
              </div>

              <div className="grid gap-2 sm:grid-cols-3">
                <input
                  value={locateFile}
                  onChange={(e) => setLocateFile(e.target.value)}
                  placeholder="Exact related_file filter…"
                  className="font-mono-code rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
                />
                <input
                  value={locateSymbol}
                  onChange={(e) => setLocateSymbol(e.target.value)}
                  placeholder="Exact related_symbol filter…"
                  className="font-mono-code rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
                />
                <input
                  value={locatePattern}
                  onChange={(e) => setLocatePattern(e.target.value)}
                  placeholder="Exact pattern_key filter…"
                  className="font-mono-code rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
                />
              </div>

              {/* Scope Selector + Dynamic Suggested Queries */}
              <div className="flex flex-wrap items-center justify-between gap-2 text-[11px]">
                <div className="flex flex-wrap items-center gap-1">
                  <span className="text-[var(--ink-muted)] mr-1">Scope:</span>
                  {(['all', 'memories', 'todos', 'workstreams', 'refs', 'learnings'] as const).map((sc) => (
                    <button
                      key={sc}
                      onClick={() => {
                        setLocateScope(sc);
                        void runLocate(undefined, sc);
                      }}
                      className={`rounded-full px-2.5 py-0.5 capitalize ${
                        locateScope === sc
                          ? 'bg-indigo-600 font-medium text-white'
                          : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)] hover:opacity-80'
                      }`}
                    >
                      {sc === 'all' ? 'All Entities' : sc}
                    </button>
                  ))}
                </div>
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="text-[var(--ink-muted)]">Try:</span>
                  {suggestedQueries.map((q) => (
                    <button
                      key={q}
                      onClick={() => {
                        setLocateQuery(q);
                        void runLocate(q);
                      }}
                      className="rounded-full border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-0.5 hover:border-indigo-400"
                    >
                      {q}
                    </button>
                  ))}
                </div>
              </div>
            </div>

            {/* White-Box Diagnostics Panel */}
            {locateRes && (
              <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 space-y-2.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
                    White-Box Term Diagnostics (CJK Bigram + Porter FTS5)
                  </div>
                  <span className="font-mono-code text-[11px] text-[var(--ink-muted)]">
                    {locateRes.hits.length + (locateRes.related_evidence?.length ?? 0)} hits · trace {locateRes.trace_id}
                  </span>
                </div>

                <div className="flex flex-wrap gap-2">
                  {Object.entries(locateRes.diagnostics.term_doc_freq).map(([term, df]) => (
                    <span
                      key={term}
                      className={`font-mono-code inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1 text-xs ${
                        df === 0
                          ? 'border-rose-500/35 bg-rose-500/10 text-rose-700 dark:text-rose-300'
                          : 'border-emerald-500/35 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
                      }`}
                    >
                      <span>{term}</span>
                      <span className="rounded bg-black/10 px-1.5 py-0.2 text-[10px] font-bold">
                        {df} docs
                      </span>
                    </span>
                  ))}
                  {Object.keys(locateRes.diagnostics.term_doc_freq).length === 0 && (
                    <span className="text-xs text-[var(--ink-muted)]">Exact metadata filter mode (no FTS terms).</span>
                  )}
                </div>

                {locateRes.diagnostics.fallback_used && (
                  <div className="rounded-xl border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-amber-800 dark:text-amber-200">
                    <strong>Transparent OR Relaxation:</strong> {locateRes.diagnostics.hint}
                  </div>
                )}
              </div>
            )}

            {/* Hits */}
            {locateRes && (
              <div className="space-y-3">
                {locateRes.hits.map((h) => {
                  const hitAct = h.activation_score ?? 0;
                  const hitCiteDays = h.citation_days ?? 0;
  return (
                  <div
                    key={h.key}
                    className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 transition hover:border-indigo-400/60"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex flex-wrap items-center gap-1.5 text-xs">
                        <span className="font-mono-code rounded bg-[var(--bg-subtle)] px-2 py-0.5 font-medium">
                          {h.key}
                        </span>
                        {hitAct > 0 && (
                          <span className="font-mono-code rounded-full bg-amber-500/12 px-2 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
                            act:{hitAct.toFixed(2)} · {hitCiteDays}d
                          </span>
                        )}
                        {(h.match_reasons ?? []).map((m) => (
                          <span
                            key={m}
                            className="rounded-full bg-indigo-500/12 px-2 py-0.5 text-[10px] font-medium text-indigo-700 dark:text-indigo-300"
                          >
                            {m}
                          </span>
                        ))}
                      </div>
                      <div className="flex items-center gap-1.5">
                        <button
                          onClick={() => {
                            changeMode('navigate');
                            void runNavigate([h.key], h.key, true);
                          }}
                          className="rounded-lg border border-[var(--border-hairline)] px-2.5 py-1 text-[11px] hover:border-indigo-400"
                        >
                          Walk Graph
                        </button>
                        <button
                          onClick={() => onOpenMemory(h.key)}
                          className="rounded-lg bg-indigo-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-indigo-500"
                        >
                          Inspect & Add Alias
                        </button>
                      </div>
                    </div>
                    <h3 className="mt-1.5 text-sm font-semibold">{h.title}</h3>
                    <p className="mt-1 text-xs text-[var(--ink-secondary)]">{h.description}</p>
                    {h.governing_routers && h.governing_routers.length > 0 && (
                      <div className="mt-2 rounded-lg border border-emerald-500/20 bg-emerald-500/[0.06] px-2.5 py-1 text-[11px] text-emerald-800 dark:text-emerald-300">
                        Guardrail ({h.governing_routers[0].key}): {h.governing_routers[0].description}
                      </div>
                    )}
                    {h.load_next.length > 0 && (
                      <div className="mt-2 flex flex-wrap gap-1 text-[11px]">
                        <span className="text-[var(--ink-muted)]">load_next:</span>
                        {h.load_next.slice(0, 5).map((c) => (
                          <button
                            key={c}
                            onClick={() => onOpenMemory(c)}
                            className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 hover:text-indigo-600"
                          >
                            {c}
                          </button>
                        ))}
                      </div>
                    )}
                  </div>
                  );
                })}
                {locateRes.hits.length === 0 && (locateRes.related_evidence?.length ?? 0) === 0 && (
                  <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] py-12 text-center text-xs text-[var(--ink-muted)]">
                    No matching memories or cross-entity records. Check the 0-doc terms above or switch to Graph-First Walk from the {initRootCount} init roots.
                  </div>
                )}

                {/* Cross-Entity White-Box Matches (Todos / Workstreams / Refs / Learnings) */}
                {(locateRes.related_evidence?.length ?? 0) > 0 && (
                  <div className="space-y-2.5 pt-2">
                    <div className="flex items-center justify-between text-xs">
                      <span className="font-semibold uppercase tracking-wider text-emerald-700 dark:text-emerald-400">
                        Cross-Entity Evidence Matches ({locateRes.related_evidence!.length})
                      </span>
                      <span className="text-[11px] text-[var(--ink-muted)]">
                        Direct hits across Todos, Workstreams, References & Daily Learnings
                      </span>
                    </div>
                    {locateRes.related_evidence!.map((ev) => (
                      <div
                        key={`${ev.entity_type}:${ev.id}`}
                        className="rounded-2xl border border-emerald-500/25 bg-[var(--bg-surface)] p-4 text-xs"
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span
                              className={`rounded-full px-2 py-0.5 text-[10px] font-semibold uppercase ${
                                ev.entity_type === 'todo'
                                  ? 'bg-violet-500/15 text-violet-700 dark:text-violet-300'
                                  : ev.entity_type === 'workstream'
                                    ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                                    : ev.entity_type === 'workstream_ref'
                                      ? 'bg-sky-500/15 text-sky-700 dark:text-sky-300'
                                      : 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                              }`}
                            >
                              {ev.entity_type}
                            </span>
                            <span className="font-mono-code text-[11px] text-[var(--ink-muted)]">
                              {ev.subtitle}
                            </span>
                          </div>
                          <div className="flex items-center gap-1.5">
                            {ev.entity_type === 'todo' && (
                              <button
                                type="button"
                                onClick={() => {
                                  copyTextToClipboard(ev.id);
                                  setCopiedEvidenceId(ev.id);
                                }}
                                className="font-mono-code rounded-lg border border-[var(--border-hairline)] px-2 py-1 text-[10px] text-[var(--ink-secondary)] hover:border-indigo-400"
                              >
                                {copiedEvidenceId === ev.id ? 'Copied ID' : 'Copy ID'}
                              </button>
                            )}
                            {ev.workstream_slug && onOpenWorkstream && (
                              <button
                                onClick={() =>
                                  onOpenWorkstream(
                                    ev.workstream_slug,
                                    ev.entity_type === 'workstream_ref' ? 'refs' : 'overview'
                                  )
                                }
                                className="rounded-lg border border-[var(--border-hairline)] px-2.5 py-1 text-[11px] font-medium hover:border-indigo-400"
                              >
                                Open in {ev.workstream_slug} →
                              </button>
                            )}
                          </div>
                        </div>
                        <div className="mt-1.5 text-sm font-semibold">{ev.title}</div>
                        {ev.snippet && (
                          <p className="mt-1 line-clamp-3 text-xs text-[var(--ink-secondary)]">
                            {ev.snippet}
                          </p>
                        )}
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
