import type {
  CanvasCard,
  CanvasEdge,
  CanvasLayout,
  GraphOverviewNode,
  Workstream,
  WorkstreamRefMeta,
} from '../../types';

export const CARD_STYLES: Record<string, string> = {
  paper: 'bg-[var(--bg-surface)] border-[var(--border-hairline)]',
  indigo: 'bg-indigo-50/90 dark:bg-indigo-950/50 border-indigo-400/50',
  amber: 'bg-amber-50/90 dark:bg-amber-950/40 border-amber-400/50',
  emerald: 'bg-emerald-50/90 dark:bg-emerald-950/40 border-emerald-400/50',
  sky: 'bg-sky-50/90 dark:bg-sky-950/40 border-sky-400/50',
  rose: 'bg-rose-50/90 dark:bg-rose-950/40 border-rose-400/50',
};

const CANVAS_GENERIC_TOKENS = new Set([
  'core',
  'the',
  'and',
  'for',
  'with',
  'data',
  'app',
  'dev',
  'test',
]);

export function hasSavedCanvasLayout(
  saved: CanvasLayout | undefined
): saved is CanvasLayout & { cards: CanvasCard[] } {
  return Boolean(saved && Array.isArray(saved.cards) && (saved.cards.length > 0 || saved.viewport));
}

export function matchAutoSeedMemories(
  workstream: Workstream,
  nodes: GraphOverviewNode[]
): GraphOverviewNode[] {
  const tokens = Array.from(
    new Set(
      `${workstream.slug} ${workstream.title}`
        .toLowerCase()
        .split(/[^\p{L}\p{N}]+/u)
        .filter((t) => t.length >= 3 && !CANVAS_GENERIC_TOKENS.has(t))
    )
  );
  return nodes
    .map((n) => {
      const hay = `${n.key} ${n.title} ${n.description}`.toLowerCase();
      const hits = tokens.filter((t) => hay.includes(t)).length;
      const initBoost = n.is_init ? (hits > 0 ? 4 : 1) : 0;
      return { n, score: hits * 10 + initBoost };
    })
    .filter((x) => x.score > 0)
    .sort((a, b) => b.score - a.score)
    .map((x) => x.n);
}

function appendSeedRefs(
  refs: WorkstreamRefMeta[],
  cards: CanvasCard[],
  edges: CanvasEdge[]
): number {
  const sortedRefs = [...refs].sort((a, b) => b.updated_at.localeCompare(a.updated_at));
  sortedRefs.slice(0, 4).forEach((r, idx) => {
    const id = `card-ref-${idx}`;
    cards.push({
      id,
      kind: 'ref',
      x: 470,
      y: 50 + idx * 190,
      w: 310,
      h: 165,
      title: r.name,
      body: r.description,
      entity_key: r.id,
      color: 'paper',
    });
    edges.push({ id: `e-goal-${id}`, from: 'card-goal', to: id });
  });
  return sortedRefs.length;
}

function appendSeedMemories(
  relatedNodes: GraphOverviewNode[],
  refCount: number,
  cards: CanvasCard[],
  edges: CanvasEdge[]
) {
  relatedNodes.slice(0, 3).forEach((m, idx) => {
    const id = `card-mem-${idx}`;
    cards.push({
      id,
      kind: 'memory',
      x: 840,
      y: 50 + idx * 225,
      w: 325,
      h: 190,
      title: m.title,
      body: m.description,
      entity_key: m.key,
      color: 'emerald',
    });
    if (refCount > 0) {
      const refIdx = Math.min(idx, Math.min(refCount, 4) - 1);
      edges.push({ id: `e-ref-${id}`, from: `card-ref-${refIdx}`, to: id });
    } else {
      edges.push({ id: `e-goal-${id}`, from: 'card-goal', to: id });
    }
  });
}

export function buildAutoSeedLayout(
  ws: Workstream,
  refs: WorkstreamRefMeta[],
  relatedNodes: GraphOverviewNode[]
): {
  cards: CanvasCard[];
  edges: CanvasEdge[];
  viewport: { x: number; y: number; zoom: number };
} {
  const cards: CanvasCard[] = [
    {
      id: 'card-goal',
      kind: 'goal',
      x: 60,
      y: 50,
      w: 360,
      h: 190,
      title: ws.title,
      body: ws.goal || ws.current_state.slice(0, 260),
      color: 'indigo',
    },
    {
      id: 'card-todos',
      kind: 'todo',
      x: 60,
      y: 275,
      w: 360,
      h: 220,
      title: 'Workstream Todos & Next Actions',
      color: 'amber',
    },
  ];
  const edges: CanvasEdge[] = [{ id: 'e-goal-todos', from: 'card-goal', to: 'card-todos' }];
  const refCount = appendSeedRefs(refs, cards, edges);
  appendSeedMemories(relatedNodes, refCount, cards, edges);
  return { cards, edges, viewport: { x: 0, y: 0, zoom: 0.92 } };
}

export function filterPinMemories(
  allMemories: GraphOverviewNode[],
  pinQuery: string
): GraphOverviewNode[] {
  const q = pinQuery.trim().toLowerCase();
  return allMemories
    .filter((m) => {
      if (!q) return true;
      return (
        m.key.toLowerCase().includes(q) ||
        m.title.toLowerCase().includes(q) ||
        m.description.toLowerCase().includes(q)
      );
    })
    .slice(0, 30);
}
