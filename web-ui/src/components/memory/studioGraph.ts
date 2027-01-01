import type { GraphOverviewEdge, GraphOverviewNode, GraphOverviewResponse } from '../../types';

export const RECENT_PAGE_SIZE = 60;

export type RecentBucketLabel =
  | 'Last 24 Hours'
  | 'Last 7 Days'
  | 'Last 30 Days'
  | 'Earlier'
  | 'Never Recalled';

export const RECENT_BUCKET_ORDER: RecentBucketLabel[] = [
  'Last 24 Hours',
  'Last 7 Days',
  'Last 30 Days',
  'Earlier',
  'Never Recalled',
];

export interface ConstellationLayout {
  pos: Map<string, { x: number; y: number }>;
  centers: { domain: string; x: number; y: number; count: number }[];
}

export interface VisibleEdgeItem {
  edge: GraphOverviewEdge;
  p1: { x: number; y: number };
  p2: { x: number; y: number };
}

export function parseTsMs(iso?: string): number {
  if (!iso) return 0;
  const ms = Date.parse(iso);
  return Number.isNaN(ms) ? 0 : ms;
}

export function classifyAgeBucket(tsMs: number, nowMs: number): RecentBucketLabel {
  if (tsMs === 0) return 'Earlier';
  const ageMs = nowMs - tsMs;
  if (ageMs <= 24 * 3_600_000) return 'Last 24 Hours';
  if (ageMs <= 7 * 24 * 3_600_000) return 'Last 7 Days';
  if (ageMs <= 30 * 24 * 3_600_000) return 'Last 30 Days';
  return 'Earlier';
}

export function classifyRecentBucket(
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

export function matchesDomainFilter(n: GraphOverviewNode, domainFilter: string): boolean {
  if (domainFilter === 'all') return true;
  if (domainFilter === '__islands__') {
    return n.status === 'active' && n.reachable_from_init === false;
  }
  return n.domain === domainFilter;
}

function nodePriorityWeight(n: GraphOverviewNode): number {
  return (
    (n.is_init ? 100 : 0) +
    (n.layer === 'abstract' ? 50 : 0) +
    Math.round((n.activation_score ?? 0) * 10) +
    n.degree
  );
}

export function computeConstellationLayout(
  overview: GraphOverviewResponse | null,
  domainFilter: string
): ConstellationLayout {
  if (!overview) {
    return { pos: new Map(), centers: [] };
  }
  const byDomain = new Map<string, GraphOverviewNode[]>();
  for (const n of overview.nodes) {
    if (!matchesDomainFilter(n, domainFilter)) continue;
    const list = byDomain.get(n.domain) ?? [];
    list.push(n);
    byDomain.set(n.domain, list);
  }

  const domains = Array.from(byDomain.entries()).sort((a, b) => b[1].length - a[1].length);
  const pos = new Map<string, { x: number; y: number }>();
  const centers: { domain: string; x: number; y: number; count: number }[] = [];
  const W = 1280;
  const H = 840;
  const clusterCoords: [number, number][] =
    domains.length === 1
      ? [[W / 2, H / 2]]
      : [
          [325, 445],
          [865, 290],
          [780, 650],
          [1105, 625],
        ];

  domains.forEach(([dom, nodes], dIdx) => {
    const [cx, cy] = clusterCoords[dIdx] || [W / 2 + (dIdx - 2) * 200, H / 2];
    centers.push({ domain: dom, x: cx, y: cy, count: nodes.length });
    const sorted = [...nodes].sort((a, b) => nodePriorityWeight(b) - nodePriorityWeight(a));
    const golden = 2.399963229728653;
    const spread = nodes.length > 100 ? 27 : nodes.length > 40 ? 28 : 30;
    sorted.forEach((n, idx) => {
      if (sorted.length === 1) {
        pos.set(n.key, { x: cx, y: cy });
        return;
      }
      const r = Math.sqrt(idx + 1.6) * spread;
      const theta = idx * golden;
      pos.set(n.key, { x: cx + Math.cos(theta) * r, y: cy + Math.sin(theta) * r * 0.88 });
    });
  });

  return { pos, centers };
}

export function computeVisibleEdges(
  overview: GraphOverviewResponse | null,
  edgeFilter: 'all' | 'load_next' | 'related' | 'supersedes',
  pos: Map<string, { x: number; y: number }>
): VisibleEdgeItem[] {
  if (!overview) return [];
  const out: VisibleEdgeItem[] = [];
  for (const e of overview.edges) {
    if (edgeFilter !== 'all' && e.kind !== edgeFilter) continue;
    const p1 = pos.get(e.src);
    const p2 = pos.get(e.dst);
    if (!p1 || !p2) continue;
    out.push({ edge: e, p1, p2 });
  }
  return out;
}

export type RecentLayerFilter = 'all' | 'abstract' | 'detailed' | 'procedural' | 'summary';

export function filterAndSortRecentNodes(
  overview: GraphOverviewResponse | null,
  recentStatus: 'active' | 'superseded' | 'all',
  recentDomain: string,
  recentLayer: RecentLayerFilter,
  recentSearch: string,
  recentSort: 'updated' | 'recalled'
): GraphOverviewNode[] {
  if (!overview) return [];
  const q = recentSearch.trim().toLowerCase();
  const filtered = overview.nodes.filter((n) => {
    const isSuperseded = n.status === 'superseded' || (n.superseded_by?.length ?? 0) > 0;
    if (recentStatus === 'active' && (n.status !== 'active' || isSuperseded)) return false;
    if (recentStatus === 'superseded' && !isSuperseded) return false;
    if (recentDomain !== 'all' && n.domain !== recentDomain) return false;
    if (recentLayer !== 'all' && n.layer !== recentLayer) return false;
    if (q && !`${n.key}\n${n.title}\n${n.description}`.toLowerCase().includes(q)) return false;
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
}

export function groupRecentBuckets(
  recentFiltered: GraphOverviewNode[],
  recentShowAll: boolean,
  recentSort: 'updated' | 'recalled'
): { label: RecentBucketLabel; items: GraphOverviewNode[] }[] {
  const nowMs = Date.now();
  const slice = recentShowAll ? recentFiltered : recentFiltered.slice(0, RECENT_PAGE_SIZE);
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
}
