import type {
  WorkstreamDagEdge,
  WorkstreamDagNode,
  WorkstreamDagReadiness,
  WorkstreamSubDag,
  WorkstreamSummary,
} from '../types';

export interface SidebarWorkstreamRow {
  workstream: WorkstreamSummary;
  children: WorkstreamSummary[];
  parentSlug: string | null;
}

export interface DagPositionedNode {
  node: WorkstreamDagNode;
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface DagPositionedEdge {
  edge: WorkstreamDagEdge;
  path: string;
}

export interface DagLayoutResult {
  width: number;
  height: number;
  waveCount: number;
  colWidth: number;
  colGap: number;
  pad: number;
  nodes: DagPositionedNode[];
  edges: DagPositionedEdge[];
}

export function isClosedWsStatus(status: string): boolean {
  return status === 'done' || status === 'completed' || status === 'archived';
}

function childSortRank(status: string): number {
  if (isClosedWsStatus(status)) return 2;
  if (status === 'planned') return 1;
  return 0;
}

function groupChildrenByParent(
  list: WorkstreamSummary[],
  byId: Map<string, WorkstreamSummary>
): Map<string, WorkstreamSummary[]> {
  const childrenByParent = new Map<string, WorkstreamSummary[]>();
  for (const w of list) {
    if (w.parent_workstream_id && byId.has(w.parent_workstream_id)) {
      const bucket = childrenByParent.get(w.parent_workstream_id) ?? [];
      bucket.push(w);
      childrenByParent.set(w.parent_workstream_id, bucket);
    }
  }
  for (const kids of childrenByParent.values()) {
    kids.sort((a, b) => {
      const dr = childSortRank(a.status) - childSortRank(b.status);
      return dr !== 0 ? dr : b.updated_at.localeCompare(a.updated_at);
    });
  }
  return childrenByParent;
}

function sortWorkstreamRows(
  items: WorkstreamSummary[],
  sortBy: 'recent' | 'refs'
): WorkstreamSummary[] {
  return [...items].sort((a, b) => {
    const pinDiff = Number(Boolean(b.pinned)) - Number(Boolean(a.pinned));
    if (pinDiff !== 0) return pinDiff;
    return sortBy === 'refs'
      ? b.refs_count - a.refs_count
      : b.updated_at.localeCompare(a.updated_at);
  });
}

export function buildSidebarWorkstreamGroups(
  list: WorkstreamSummary[],
  statusFilter: 'active' | 'done' | 'all',
  search: string,
  sortBy: 'recent' | 'refs',
  selectedSlug: string | null
): SidebarWorkstreamRow[] {
  const byId = new Map(list.map((w) => [w.id, w]));
  const childrenByParent = groupChildrenByParent(list, byId);
  const q = search.trim().toLowerCase();

  // When searching explicitly, surface every matching workstream (including tucked children) directly
  if (q) {
    const matched = list.filter((w) => {
      if (statusFilter === 'done' && !isClosedWsStatus(w.status)) return false;
      if (statusFilter === 'active' && isClosedWsStatus(w.status) && w.slug !== selectedSlug) {
        return false;
      }
      return (
        w.slug.toLowerCase().includes(q) ||
        w.title.toLowerCase().includes(q) ||
        w.goal.toLowerCase().includes(q)
      );
    });
    return sortWorkstreamRows(matched, sortBy).map((w) => ({
      workstream: w,
      children: [],
      parentSlug: w.parent_workstream_id ? (byId.get(w.parent_workstream_id)?.slug ?? null) : null,
    }));
  }

  // Default hierarchy mode: tuck children (including `planned` nodes) under their Master Workstream.
  // Top-level workstreams and missing-parent orphans remain visible in `active` mode.
  const topLevel = list.filter((w) => {
    if (w.parent_workstream_id && byId.has(w.parent_workstream_id)) return false;
    const hasSelectedChild = (childrenByParent.get(w.id) ?? []).some((k) => k.slug === selectedSlug);
    if (statusFilter === 'active' && isClosedWsStatus(w.status) && w.slug !== selectedSlug && !hasSelectedChild) {
      return false;
    }
    return statusFilter !== 'done' || isClosedWsStatus(w.status);
  });

  return sortWorkstreamRows(topLevel, sortBy).map((w) => ({
    workstream: w,
    children: childrenByParent.get(w.id) ?? [],
    parentSlug: null,
  }));
}

export function readinessBadgeMeta(readiness: WorkstreamDagReadiness): {
  label: string;
  pillCls: string;
  cardCls: string;
} {
  if (readiness === 'done') {
    return {
      label: 'Done',
      pillCls: 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300',
      cardCls: 'border-emerald-500/35 bg-emerald-500/[0.05]',
    };
  }
  if (readiness === 'running') {
    return {
      label: 'Running',
      pillCls: 'bg-indigo-500/15 text-indigo-700 dark:text-indigo-300',
      cardCls: 'border-indigo-500/45 bg-indigo-500/[0.06]',
    };
  }
  if (readiness === 'ready') {
    return {
      label: 'Ready',
      pillCls: 'bg-violet-500/15 text-violet-700 dark:text-violet-300',
      cardCls: 'border-violet-500/45 bg-violet-500/[0.06]',
    };
  }
  return {
    label: 'Waiting',
    pillCls: 'bg-amber-500/15 text-amber-800 dark:text-amber-300',
    cardCls: 'border-[var(--border-hairline)] bg-[var(--bg-canvas)]/80',
  };
}

export function computeDagLayout(dag: WorkstreamSubDag, compact: boolean): DagLayoutResult {
  const nodeW = 224;
  const nodeH = compact ? 92 : 112;
  const colGap = 68;
  const rowGap = 14;
  const pad = 16;
  const headerH = 26;

  const byWave = new Map<number, WorkstreamDagNode[]>();
  let maxWave = 0;
  for (const n of dag.nodes) {
    if (n.wave > maxWave) maxWave = n.wave;
    const list = byWave.get(n.wave) ?? [];
    list.push(n);
    byWave.set(n.wave, list);
  }
  const waveCount = dag.nodes.length > 0 ? maxWave + 1 : 0;

  let maxRows = 1;
  for (const list of byWave.values()) {
    if (list.length > maxRows) maxRows = list.length;
  }

  const contentHeight = maxRows * nodeH + (maxRows - 1) * rowGap;
  const positioned: DagPositionedNode[] = [];
  const posById = new Map<string, DagPositionedNode>();

  for (let w = 0; w < waveCount; w++) {
    const colNodes = byWave.get(w) ?? [];
    const colHeight = colNodes.length * nodeH + Math.max(0, colNodes.length - 1) * rowGap;
    const startY = pad + headerH + Math.floor((contentHeight - colHeight) / 2);
    const x = pad + w * (nodeW + colGap);
    colNodes.forEach((node, idx) => {
      const y = startY + idx * (nodeH + rowGap);
      const item: DagPositionedNode = { node, x, y, w: nodeW, h: nodeH };
      positioned.push(item);
      posById.set(node.id, item);
    });
  }

  const edges: DagPositionedEdge[] = [];
  for (const edge of dag.edges) {
    const src = posById.get(edge.from_id);
    const dst = posById.get(edge.to_id);
    if (!src || !dst) continue;
    const x1 = src.x + src.w;
    const y1 = src.y + src.h / 2;
    const x2 = dst.x;
    const y2 = dst.y + dst.h / 2;
    const cx = Math.round((x1 + x2) / 2);
    edges.push({
      edge,
      path: `M ${x1} ${y1} C ${cx} ${y1}, ${cx} ${y2}, ${x2} ${y2}`,
    });
  }

  const width = Math.max(360, pad * 2 + waveCount * nodeW + Math.max(0, waveCount - 1) * colGap);
  const height = pad * 2 + headerH + contentHeight;
  return { width, height, waveCount, colWidth: nodeW, colGap, pad, nodes: positioned, edges };
}

export function getConnectedDagIds(dag: WorkstreamSubDag, focusNodeId: string): Set<string> {
  const result = new Set<string>([focusNodeId]);
  const forward = new Map<string, string[]>();
  const backward = new Map<string, string[]>();
  for (const e of dag.edges) {
    const f = forward.get(e.from_id) ?? [];
    f.push(e.to_id);
    forward.set(e.from_id, f);
    const b = backward.get(e.to_id) ?? [];
    b.push(e.from_id);
    backward.set(e.to_id, b);
  }
  const walk = (adj: Map<string, string[]>) => {
    const stack = [focusNodeId];
    while (stack.length > 0) {
      const cur = stack.pop()!;
      for (const next of adj.get(cur) ?? []) {
        if (!result.has(next)) {
          result.add(next);
          stack.push(next);
        }
      }
    }
  };
  walk(forward);
  walk(backward);
  return result;
}

export interface TodoHandlerWorkstream {
  id: string;
  slug: string;
  title: string;
  readiness: WorkstreamDagReadiness;
}

const READINESS_ORDER: Record<WorkstreamDagReadiness, number> = {
  running: 0,
  ready: 1,
  waiting: 2,
  done: 3,
};

export function deriveSummaryReadiness(
  ws: WorkstreamSummary,
  byId: Map<string, WorkstreamSummary>
): WorkstreamDagReadiness {
  if (isClosedWsStatus(ws.status)) return 'done';
  if (ws.status === 'planned') {
    const deps = ws.depends_on ?? [];
    const allDepsDone = deps.every((depId) => {
      const dep = byId.get(depId);
      return dep ? isClosedWsStatus(dep.status) : false;
    });
    return allDepsDone && ws.blockers_count === 0 ? 'ready' : 'waiting';
  }
  return 'running';
}

export function buildTodoHandlerMap(
  summaries: WorkstreamSummary[],
  subDag?: WorkstreamSubDag | null
): Map<string, TodoHandlerWorkstream[]> {
  const byId = new Map(summaries.map((w) => [w.id, w]));
  const map = new Map<string, TodoHandlerWorkstream[]>();
  const seen = new Set<string>();

  const pushHandler = (todoId: string, entry: TodoHandlerWorkstream) => {
    const key = `${todoId}:${entry.id}`;
    if (seen.has(key)) return;
    seen.add(key);
    const list = map.get(todoId) ?? [];
    list.push(entry);
    map.set(todoId, list);
  };

  for (const node of subDag?.nodes ?? []) {
    if (node.parent_todo_id) {
      pushHandler(node.parent_todo_id, {
        id: node.id,
        slug: node.slug,
        title: node.title,
        readiness: node.readiness,
      });
    }
  }

  for (const w of summaries) {
    if (w.parent_todo_id) {
      pushHandler(w.parent_todo_id, {
        id: w.id,
        slug: w.slug,
        title: w.title,
        readiness: deriveSummaryReadiness(w, byId),
      });
    }
  }

  for (const list of map.values()) {
    list.sort(
      (a, b) =>
        READINESS_ORDER[a.readiness] - READINESS_ORDER[b.readiness] ||
        a.slug.localeCompare(b.slug)
    );
  }
  return map;
}

export function resolveTodoUnassignedInfo(
  todoStatus: string,
  handlersCount: number,
  linkedWorkstream: { hasChildren: boolean } | null
): { label: string; title: string } | null {
  if (handlersCount > 0 || todoStatus === 'done' || todoStatus === 'cancelled') {
    return null;
  }
  if (!linkedWorkstream) {
    return {
      label: 'No workstream',
      title: 'Not linked to any workstream',
    };
  }
  if (linkedWorkstream.hasChildren) {
    return {
      label: 'No sub-stream',
      title: 'No child workstream is handling this todo yet',
    };
  }
  return null;
}
