import { matchesTodoSearch } from '../../lib/searchSuggestions';
import { sortTodos, type TodoSortMode } from '../../lib/todoSort';
import { isClosedWsStatus } from '../../lib/workstreamDag';
import type {
  ActivityItem,
  DailyDaySummary,
  GraphOverviewResponse,
  SessionRecord,
  Todo,
  WorkstreamSummary,
} from '../../types';

export type WsFilterMode = 'active' | 'blocked' | 'done' | 'all';
export type TodoFilterMode = 'open' | 'blocked' | 'done' | 'all';
export type ActivityFilterMode = 'all' | 'timeline' | 'learning' | 'memory';

export const TODO_NEXT_STATUS: Record<string, string> = {
  inbox: 'next',
  next: 'in_progress',
  in_progress: 'done',
  blocked: 'in_progress',
  done: 'inbox',
};

export const DOMAIN_PALETTE = [
  'bg-indigo-500',
  'bg-emerald-500',
  'bg-sky-500',
  'bg-amber-500',
  'bg-violet-500',
  'bg-slate-400',
];

export const DAY_MS = 86_400_000;
export const ACTIVE_AGENTS_COLLAPSED_LIMIT = 6;

export interface CadenceBucket {
  date: string;
  count: number;
  counts?: Record<string, number>;
}

export function formatLocalYmd(date: Date): string {
  const y = date.getFullYear();
  const m = String(date.getMonth() + 1).padStart(2, '0');
  const d = String(date.getDate()).padStart(2, '0');
  return `${y}-${m}-${d}`;
}

export function build14DayHeatmap(
  dailyDays: DailyDaySummary[] | null,
  fallbackItems: ActivityItem[]
): CadenceBucket[] {
  const now = Date.now();
  const dates: string[] = [];
  for (let i = 13; i >= 0; i -= 1) {
    dates.push(formatLocalYmd(new Date(now - i * DAY_MS)));
  }
  if (dailyDays) {
    const byDate = new Map(dailyDays.map((d) => [d.date, d]));
    return dates.map((date) => {
      const summary = byDate.get(date);
      return {
        date,
        count: summary?.total_events ?? 0,
        counts: summary?.counts,
      };
    });
  }
  const buckets = new Map<string, number>(dates.map((d) => [d, 0]));
  for (const item of fallbackItems) {
    const key = formatLocalYmd(new Date(item.timestamp));
    const cur = buckets.get(key);
    if (cur !== undefined) {
      buckets.set(key, cur + 1);
    }
  }
  return dates.map((date) => ({ date, count: buckets.get(date)! }));
}

export function heatTileClass(count: number, maxCount: number): string {
  if (count === 0) return 'bg-[var(--bg-subtle)] border-[var(--border-hairline)]';
  const ratio = count / Math.max(1, maxCount);
  if (ratio <= 0.25) return 'bg-indigo-300/75 dark:bg-indigo-500/40 border-indigo-400/40';
  if (ratio <= 0.6) return 'bg-indigo-500/80 border-indigo-500';
  return 'bg-indigo-600 border-indigo-700';
}

export function formatCadenceTooltip(bucket: CadenceBucket): string {
  const parts = Object.entries(bucket.counts ?? {})
    .filter(([, n]) => n > 0)
    .sort((a, b) => b[1] - a[1])
    .slice(0, 4)
    .map(([k, n]) => `${n} ${k}`);
  return parts.length > 0
    ? `${bucket.date}: ${bucket.count} events (${parts.join(' · ')})`
    : `${bucket.date}: ${bucket.count} events`;
}

export function isWorkstreamDone(ws: WorkstreamSummary): boolean {
  return isClosedWsStatus(ws.status);
}

export function isWorkstreamBlocked(ws: WorkstreamSummary): boolean {
  if (isWorkstreamDone(ws)) return false;
  return ws.status === 'blocked' || ws.blockers_count > 0 || ws.blocked_todos_count > 0;
}

export function workstreamStagePill(ws: WorkstreamSummary): { label: string; cls: string } {
  if (isWorkstreamBlocked(ws)) {
    return { label: 'Blocked', cls: 'bg-rose-500/15 text-rose-700 dark:text-rose-300' };
  }
  if (isWorkstreamDone(ws)) {
    return {
      label: ws.status === 'archived' ? 'Archived' : 'Done',
      cls: 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300',
    };
  }
  if (ws.status === 'paused') {
    return { label: 'Paused', cls: 'bg-amber-500/15 text-amber-700 dark:text-amber-300' };
  }
  if (ws.status === 'planned') {
    return { label: 'Planned', cls: 'bg-violet-500/15 text-violet-700 dark:text-violet-300' };
  }
  return { label: 'Active', cls: 'bg-indigo-500/12 text-indigo-700 dark:text-indigo-300' };
}

export function filterAndSortWorkstreams(
  workstreams: WorkstreamSummary[],
  wsById: Map<string, WorkstreamSummary>,
  wsFilter: WsFilterMode,
  wsQuery: string
): WorkstreamSummary[] {
  const trimmed = wsQuery.trim().toLowerCase();
  return workstreams
    .filter((ws) => {
      const isTuckedChild = Boolean(ws.parent_workstream_id && wsById.has(ws.parent_workstream_id));
      if (wsFilter === 'active') {
        if (isWorkstreamDone(ws)) return false;
        if (!trimmed && isTuckedChild) return false;
      }
      if (wsFilter === 'blocked' && !isWorkstreamBlocked(ws)) return false;
      if (wsFilter === 'done' && !isWorkstreamDone(ws)) return false;
      if (!trimmed) return true;
      const hay =
        `${ws.title} ${ws.slug} ${ws.goal} ${ws.stage_preview} ${ws.next_step_preview} ${ws.blocker_preview}`.toLowerCase();
      return hay.includes(trimmed);
    })
    .sort((a, b) => Number(Boolean(b.pinned)) - Number(Boolean(a.pinned)));
}

export function filterAndSortTodos(
  todos: Todo[],
  wsById: Map<string, WorkstreamSummary>,
  todoFilter: TodoFilterMode,
  todoSearch: string,
  todoSort: TodoSortMode
): Todo[] {
  return sortTodos(
    todos.filter((t) => {
      if (todoFilter === 'open' && (t.status === 'done' || t.status === 'cancelled')) return false;
      if (todoFilter === 'blocked' && t.status !== 'blocked') return false;
      if (todoFilter === 'done' && t.status !== 'done') return false;
      const wsSlug = t.workstream_id ? wsById.get(t.workstream_id)?.slug : undefined;
      return matchesTodoSearch(t, todoSearch, wsSlug);
    }),
    todoSort
  );
}

export function computeDomainBars(graph: GraphOverviewResponse | null): {
  domainBars: Array<[string, number]>;
  totalGraphNodes: number;
} {
  const domainEntries = Object.entries(graph?.domain_counts ?? {}).sort((a, b) => b[1] - a[1]);
  const topDomains = domainEntries.slice(0, 5);
  const otherCount = domainEntries.slice(5).reduce((sum, [, c]) => sum + c, 0);
  const domainBars =
    otherCount > 0 ? [...topDomains, ['other', otherCount] as [string, number]] : topDomains;
  return { domainBars, totalGraphNodes: graph?.nodes.length ?? 0 };
}

export function sortActiveSessions(sessions: SessionRecord[]): SessionRecord[] {
  return [...sessions].sort(
    (a, b) =>
      b.touched_files.length - a.touched_files.length ||
      b.last_seen_at.localeCompare(a.last_seen_at)
  );
}
