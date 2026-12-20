import { CLI_BIN, HOME_DIR_NAME } from '../branding';
import { useEffect, useState } from 'react';
import {
  Activity,
  AlertOctagon,
  ArrowRight,
  ArrowUpRight,
  Brain,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Circle,
  Clock,
  Compass,
  Cpu,
  Database,
  Edit3,
  FileText,
  Flag,
  FolderKanban,
  Inbox,
  Milestone,
  Pin,
  Play,
  Plus,
  RotateCcw,
  Search,
  ShieldAlert,
  Sparkles,
  Terminal,
  Trash2,
} from 'lucide-react';
import { api, formatShortDate, formatUpdatedMeta } from '../lib/api';
import { copyTextToClipboard, matchesTodoSearch } from '../lib/searchSuggestions';
import {
  groupTodosByWorkstream,
  sortTodos,
  todoPriorityBadgeClass,
  type TodoGroupMode,
  type TodoSortMode,
} from '../lib/todoSort';
import {
  buildTodoHandlerMap,
  isClosedWsStatus,
  resolveTodoUnassignedInfo,
} from '../lib/workstreamDag';
import {
  handlePasteTodoImages,
  TodoAttachmentGallery,
  TodoImageUploadButton,
  TodoPendingAttachments,
} from './TodoAttachments';
import {
  TodoDescriptionPreview,
  TodoDetailModal,
  TodoWorkstreamBadges,
  type TodoEditPayload,
  type TodoModalMode,
} from './TodoDetailModal';
import type {
  ActivityItem,
  AssetRecord,
  DailyDaySummary,
  GraphOverviewResponse,
  StatusResponse,
  Todo,
  TodoAttachment,
  WorkstreamSummary,
} from '../types';

interface NowDashboardProps {
  status: StatusResponse | null;
  refreshTick: number;
  onNavigateTab: (tab: string) => void;
  onOpenDailyDate?: (date: string) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onOpenMemory: (key: string) => void;
}

const TODO_NEXT_STATUS: Record<string, string> = {
  inbox: 'next',
  next: 'in_progress',
  in_progress: 'done',
  blocked: 'in_progress',
  done: 'inbox',
};

const DOMAIN_PALETTE = [
  'bg-indigo-500',
  'bg-emerald-500',
  'bg-sky-500',
  'bg-amber-500',
  'bg-violet-500',
  'bg-slate-400',
];

const DAY_MS = 86_400_000;
const ACTIVE_AGENTS_COLLAPSED_LIMIT = 6;

interface CadenceBucket {
  date: string;
  count: number;
  counts?: Record<string, number>;
}

function formatLocalYmd(date: Date): string {
  const y = date.getFullYear();
  const m = String(date.getMonth() + 1).padStart(2, '0');
  const d = String(date.getDate()).padStart(2, '0');
  return `${y}-${m}-${d}`;
}

function build14DayHeatmap(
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

function heatTileClass(count: number, maxCount: number): string {
  if (count === 0) return 'bg-[var(--bg-subtle)] border-[var(--border-hairline)]';
  const ratio = count / Math.max(1, maxCount);
  if (ratio <= 0.25) return 'bg-indigo-300/75 dark:bg-indigo-500/40 border-indigo-400/40';
  if (ratio <= 0.6) return 'bg-indigo-500/80 border-indigo-500';
  return 'bg-indigo-600 border-indigo-700';
}

function formatCadenceTooltip(bucket: CadenceBucket): string {
  const parts = Object.entries(bucket.counts ?? {})
    .filter(([, n]) => n > 0)
    .sort((a, b) => b[1] - a[1])
    .slice(0, 4)
    .map(([k, n]) => `${n} ${k}`);
  return parts.length > 0
    ? `${bucket.date}: ${bucket.count} events (${parts.join(' · ')})`
    : `${bucket.date}: ${bucket.count} events`;
}

function isWorkstreamBlocked(ws: WorkstreamSummary): boolean {
  if (isWorkstreamDone(ws)) return false;
  return ws.status === 'blocked' || ws.blockers_count > 0 || ws.blocked_todos_count > 0;
}

function isWorkstreamDone(ws: WorkstreamSummary): boolean {
  return isClosedWsStatus(ws.status);
}

function workstreamStagePill(ws: WorkstreamSummary): { label: string; cls: string } {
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

export function NowDashboard({
  status,
  refreshTick,
  onNavigateTab,
  onOpenDailyDate,
  onOpenWorkstream,
  onOpenMemory,
}: NowDashboardProps) {
  const [workstreams, setWorkstreams] = useState<WorkstreamSummary[]>([]);
  const [todos, setTodos] = useState<Todo[]>([]);
  const [activity, setActivity] = useState<ActivityItem[]>([]);
  const [dailyDays, setDailyDays] = useState<DailyDaySummary[] | null>(null);
  const [graph, setGraph] = useState<GraphOverviewResponse | null>(null);
  const [assets, setAssets] = useState<AssetRecord[]>([]);
  const [agentsExpanded, setAgentsExpanded] = useState(false);

  const [wsFilter, setWsFilter] = useState<'active' | 'blocked' | 'done' | 'all'>('active');
  const [wsQuery, setWsQuery] = useState('');
  const [todoFilter, setTodoFilter] = useState<'open' | 'blocked' | 'done' | 'all'>('open');
  const [todoSort, setTodoSort] = useState<TodoSortMode>('recent');
  const [todoGroupMode, setTodoGroupMode] = useState<TodoGroupMode>('flat');
  const [collapsedTodoGroups, setCollapsedTodoGroups] = useState<Record<string, boolean>>({});
  const [todoSearch, setTodoSearch] = useState('');
  const [copiedTodoId, setCopiedTodoId] = useState<string | null>(null);
  const [activityFilter, setActivityFilter] = useState<'all' | 'timeline' | 'learning' | 'memory'>('all');

  const [newTodoTitle, setNewTodoTitle] = useState('');
  const [newTodoWs, setNewTodoWs] = useState('');
  const [newTodoPrio, setNewTodoPrio] = useState(2);
  const [newTodoAttachments, setNewTodoAttachments] = useState<TodoAttachment[]>([]);
  const [todoImageErr, setTodoImageErr] = useState<string | null>(null);

  const [modalTodo, setModalTodo] = useState<{ id: string; mode: TodoModalMode } | null>(null);
  const [expandedTodoIds, setExpandedTodoIds] = useState<Record<string, boolean>>({});

  const [newMilestone, setNewMilestone] = useState('');
  const [newMilestoneWs, setNewMilestoneWs] = useState('');
  const [confirmDoneSlug, setConfirmDoneSlug] = useState<string | null>(null);

  const loadExecution = async () => {
    const [wsRes, todoRes] = await Promise.all([
      api.listWorkstreams(),
      api.listTodos({ limit: 200 }),
    ]);
    setWorkstreams(wsRes.workstreams);
    setTodos(todoRes.todos);
  };

  useEffect(() => {
    const controller = new AbortController();
    const init = { signal: controller.signal };
    const settle = <T,>(promise: Promise<T>, apply: (val: T) => void) => {
      promise.then(
        (val) => {
          if (!controller.signal.aborted) {
            apply(val);
          }
        },
        () => {
          /* aborted on space/tick switch or transient background fetch failure */
        }
      );
    };
    settle(api.listWorkstreams(undefined, init), (r) => setWorkstreams(r.workstreams));
    settle(api.listTodos({ limit: 200 }, init), (r) => setTodos(r.todos));
    settle(api.activity(80, init), (r) => setActivity(r.items));
    settle(api.listDaily({ days: 14 }, init), (r) => setDailyDays(r.days));
    settle(api.graphOverview(init), (r) => setGraph(r));
    settle(api.listAssets({ limit: 100, exclude_skills: true }, init), (r) =>
      setAssets(r.assets)
    );
    return () => {
      controller.abort();
    };
  }, [refreshTick]);

  const appendTodoAttachments = (added: TodoAttachment[]) => {
    setNewTodoAttachments((prev) => {
      const seen = new Set(prev.map((a) => a.blob_file));
      return [...prev, ...added.filter((a) => !seen.has(a.blob_file))];
    });
  };

  const handleAddTodo = async () => {
    const title = newTodoTitle.trim() || newTodoAttachments[0]?.filename || '';
    if (!title) return;
    await api.manageTodo({
      action: 'create',
      title,
      priority: newTodoPrio,
      ...(newTodoWs ? { workstream_id: newTodoWs } : { clear_workstream: true }),
      source: 'user',
      status: 'next',
      ...(newTodoAttachments.length > 0 ? { attachments: newTodoAttachments } : {}),
    });
    setNewTodoTitle('');
    setNewTodoAttachments([]);
    setTodoImageErr(null);
    await loadExecution();
  };

  const handleCycleTodo = async (t: Todo) => {
    const next = TODO_NEXT_STATUS[t.status] || 'next';
    await api.manageTodo({
      action: 'update',
      id: t.id,
      status: next,
      expected_revision: t.revision,
    });
    await loadExecution();
  };

  const startEditTodo = (t: Todo) => {
    setModalTodo({ id: t.id, mode: 'edit' });
  };

  const handleSaveEditTodo = async (todo: Todo, payload: TodoEditPayload) => {
    const includeAttachments =
      payload.attachments.length > 0 || (todo.attachments ?? []).length > 0;
    await api.manageTodo({
      action: 'update',
      id: todo.id,
      title: payload.title,
      description: payload.description,
      priority: payload.priority,
      expected_revision: payload.expected_revision,
      ...(includeAttachments ? { attachments: payload.attachments } : {}),
    });
    setModalTodo(null);
    await loadExecution();
  };

  const handleDeleteTodo = async (todoId: string) => {
    await api.manageTodo({ action: 'delete', id: todoId });
    await loadExecution();
  };

  const toggleTodoExpand = (todoId: string) => {
    setExpandedTodoIds((prev) => ({ ...prev, [todoId]: !prev[todoId] }));
  };

  const handleLogMilestone = async () => {
    if (!newMilestone.trim()) return;
    await api.createTimeline({
      kind: 'milestone',
      summary: newMilestone.trim(),
      workstream_id: newMilestoneWs || undefined,
    });
    setNewMilestone('');
    await Promise.all([
      loadExecution(),
      api.activity(80).then((actRes) => setActivity(actRes.items)),
    ]);
  };

  const commitWorkstreamStatus = async (
    slug: string,
    nextStatus: 'active' | 'done',
    todoCascade: 'none' | 'complete' | 'cancel' = 'none'
  ) => {
    await api.manageWorkstream({
      action: 'update',
      slug,
      status: nextStatus,
      ...(todoCascade === 'complete'
        ? { complete_open_todos: true }
        : todoCascade === 'cancel'
          ? { cancel_open_todos: true }
          : {}),
    });
    setConfirmDoneSlug(null);
    await loadExecution();
  };

  const handleToggleWorkstreamPin = async (ws: WorkstreamSummary) => {
    await api.manageWorkstream({
      action: ws.pinned ? 'unpin' : 'pin',
      slug: ws.slug,
    });
    setConfirmDoneSlug(null);
    await loadExecution();
  };

  const handleClearWorkstreamBlockers = async (ws: WorkstreamSummary) => {
    await api.manageWorkstream({
      action: 'update',
      slug: ws.slug,
      blockers: [],
      ...(ws.status === 'blocked' ? { status: 'active' } : {}),
    });
    await loadExecution();
  };

  const handleRequestMarkDone = (ws: WorkstreamSummary) => {
    if (ws.open_todos_count > 0) {
      setConfirmDoneSlug(ws.slug);
      return;
    }
    void commitWorkstreamStatus(ws.slug, 'done', 'none');
  };

  const counts = status?.counts ?? {};
  const wsById = new Map(workstreams.map((w) => [w.id, w]));
  const todoHandlersById = buildTodoHandlerMap(workstreams);

  const openTodos = todos.filter((t) => t.status !== 'done' && t.status !== 'cancelled');
  const blockedTodos = todos.filter((t) => t.status === 'blocked');
  const blockedWorkstreams = workstreams.filter(isWorkstreamBlocked);
  const activeWorkstreams = workstreams.filter((w) => !isWorkstreamDone(w));
  const failedAssets = assets.filter((a) => a.verification_status === 'failed');
  const attentionCount =
    blockedTodos.length + blockedWorkstreams.length + failedAssets.length;

  const trimmedWsQuery = wsQuery.trim().toLowerCase();
  const filteredWorkstreams = workstreams
    .filter((ws) => {
      const isTuckedChild = Boolean(ws.parent_workstream_id && wsById.has(ws.parent_workstream_id));
      if (wsFilter === 'active') {
        if (isWorkstreamDone(ws)) return false;
        if (!trimmedWsQuery && isTuckedChild) return false;
      }
      if (wsFilter === 'blocked' && !isWorkstreamBlocked(ws)) return false;
      if (wsFilter === 'done' && !isWorkstreamDone(ws)) return false;
      if (!trimmedWsQuery) return true;
      const hay = `${ws.title} ${ws.slug} ${ws.goal} ${ws.stage_preview} ${ws.next_step_preview} ${ws.blocker_preview}`.toLowerCase();
      return hay.includes(trimmedWsQuery);
    })
    .sort((a, b) => Number(Boolean(b.pinned)) - Number(Boolean(a.pinned)));

  const filteredTodos = sortTodos(
    todos.filter((t) => {
      if (todoFilter === 'open' && (t.status === 'done' || t.status === 'cancelled')) return false;
      if (todoFilter === 'blocked' && t.status !== 'blocked') return false;
      if (todoFilter === 'done' && t.status !== 'done') return false;
      const wsSlug = t.workstream_id ? wsById.get(t.workstream_id)?.slug : undefined;
      return matchesTodoSearch(t, todoSearch, wsSlug);
    }),
    todoSort
  );
  const groupedTodos = groupTodosByWorkstream(filteredTodos, wsById);
  const toggleTodoGroup = (key: string) => {
    setCollapsedTodoGroups((prev) => ({ ...prev, [key]: !prev[key] }));
  };

  const filteredActivity =
    activityFilter === 'all'
      ? activity
      : activity.filter((a) => a.source_type === activityFilter);

  const heatmap = build14DayHeatmap(dailyDays, activity);
  const total14d = heatmap.reduce((acc, b) => acc + b.count, 0);
  const activeDays14d = heatmap.filter((b) => b.count > 0).length;
  const maxDayCount = heatmap.reduce((max, b) => Math.max(max, b.count), 0);

  const sortedActiveSessions = [...(status?.active_sessions ?? [])].sort(
    (a, b) =>
      b.touched_files.length - a.touched_files.length ||
      b.last_seen_at.localeCompare(a.last_seen_at)
  );
  const hiddenAgentsCount = Math.max(
    0,
    sortedActiveSessions.length - ACTIVE_AGENTS_COLLAPSED_LIMIT
  );
  const visibleActiveSessions = agentsExpanded
    ? sortedActiveSessions
    : sortedActiveSessions.slice(0, ACTIVE_AGENTS_COLLAPSED_LIMIT);

  const describedAssetsCount = assets.filter((a) => a.descriptor.catalog_status === 'described').length;
  const domainEntries = Object.entries(graph?.domain_counts ?? {}).sort((a, b) => b[1] - a[1]);
  const topDomains = domainEntries.slice(0, 5);
  const otherCount = domainEntries.slice(5).reduce((sum, [, c]) => sum + c, 0);
  const domainBars = otherCount > 0 ? [...topDomains, ['other', otherCount] as [string, number]] : topDomains;
  const totalGraphNodes = graph?.nodes.length ?? 0;

  return (
    <div className="mx-auto max-w-7xl space-y-5 p-3.5 sm:p-6">
      {/* Compact Header */}
      <div className="flex flex-wrap items-end justify-between gap-4">
        <div>
          <div className="inline-flex items-center gap-1.5 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--ink-secondary)]">
            <Sparkles className="h-3 w-3 text-indigo-500" />
            Execution Cockpit · Agent Memory on Autopilot
          </div>
          <h1 className="mt-1.5 text-2xl font-bold tracking-tight">Today / Now</h1>
          <p className="mt-0.5 text-xs text-[var(--ink-secondary)]">
            {activeWorkstreams.length} active workstreams · {openTodos.length} open todos ·{' '}
            <code className="font-mono-code">{status?.home || `~/${HOME_DIR_NAME}`}</code>
          </p>
        </div>
        <div className="flex items-center gap-2 text-xs text-[var(--ink-muted)]">
          <Cpu className="h-3.5 w-3.5" />
          <span>{status?.replica.device_label}</span>
          <span>·</span>
          <span className="font-mono-code">{status?.replica.replica_id.slice(0, 14)}…</span>
        </div>
      </div>

      {/* Tier 1: Human-Only Blockers & Assertion Failures Strip (Zero P1/Memory/Reflection Spam) */}
      {attentionCount === 0 ? (
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-2xl border border-emerald-500/30 bg-emerald-500/8 px-4 py-3 text-xs">
          <div className="flex items-center gap-2 font-semibold text-emerald-800 dark:text-emerald-300">
            <CheckCircle2 className="h-4 w-4 text-emerald-500" />
            All clear — no blocked workstreams, blocked todos, or assertion failures.
          </div>
          <span className="text-[11px] text-emerald-700/80 dark:text-emerald-300/80">
            Memory curation & reflection handled autonomously by agents
          </span>
        </div>
      ) : (
        <section className="rounded-2xl border border-rose-500/30 bg-rose-500/6 p-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <ShieldAlert className="h-4 w-4 text-rose-600 dark:text-rose-400" />
              <h2 className="text-sm font-semibold text-rose-950 dark:text-rose-100">
                Needs Your Decision ({attentionCount})
              </h2>
            </div>
            <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
              {blockedTodos.length > 0 && (
                <button
                  onClick={() => setTodoFilter('blocked')}
                  className="rounded-full bg-rose-500/15 px-2.5 py-0.5 font-medium text-rose-700 hover:bg-rose-500/25 dark:text-rose-300"
                >
                  {blockedTodos.length} blocked todo{blockedTodos.length > 1 ? 's' : ''}
                </button>
              )}
              {blockedWorkstreams.length > 0 && (
                <button
                  onClick={() => setWsFilter('blocked')}
                  className="rounded-full bg-amber-500/15 px-2.5 py-0.5 font-medium text-amber-800 hover:bg-amber-500/25 dark:text-amber-300"
                >
                  {blockedWorkstreams.length} blocked workstream{blockedWorkstreams.length > 1 ? 's' : ''}
                </button>
              )}
              {failedAssets.length > 0 && (
                <button
                  onClick={() => onNavigateTab('assets')}
                  className="rounded-full bg-rose-600/15 px-2.5 py-0.5 font-medium text-rose-700 hover:bg-rose-600/25 dark:text-rose-300"
                >
                  {failedAssets.length} assertion failure{failedAssets.length > 1 ? 's' : ''}
                </button>
              )}
            </div>
          </div>

          <div className="mt-3 grid gap-2 md:grid-cols-2">
            {blockedTodos.slice(0, 2).map((t) => (
              <div
                key={t.id}
                className="flex items-center justify-between gap-2 rounded-xl border border-rose-500/25 bg-[var(--bg-surface)] px-3 py-2 text-xs"
              >
                <div className="min-w-0">
                  <div className="flex items-center gap-1.5">
                    <span className="rounded bg-rose-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-rose-700 dark:text-rose-300">
                      blocked todo
                    </span>
                    <span className="truncate font-semibold">{t.title}</span>
                  </div>
                  <div className="mt-0.5 truncate text-[10px] text-[var(--ink-muted)]">
                    {t.blocker_reason || `P${t.priority} · ${t.source}`}
                  </div>
                </div>
                <button
                  onClick={() => void handleCycleTodo(t)}
                  className="shrink-0 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[11px] font-medium hover:border-emerald-500 hover:text-emerald-600"
                >
                  Unblock
                </button>
              </div>
            ))}

            {blockedWorkstreams.slice(0, 2).map((ws) => {
              const canClearBlocker = ws.status === 'blocked' || ws.blockers_count > 0;
              return (
                <div
                  key={ws.id}
                  className="flex items-center justify-between gap-2 rounded-xl border border-amber-500/30 bg-[var(--bg-surface)] px-3 py-2 text-xs hover:border-amber-400"
                >
                  <button
                    type="button"
                    onClick={() => onOpenWorkstream(ws.slug, 'overview')}
                    className="flex min-w-0 flex-1 items-center gap-2 text-left"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-amber-800 dark:text-amber-300">
                          workstream blocker
                        </span>
                        <span className="truncate font-semibold">{ws.title}</span>
                      </div>
                      <div className="mt-0.5 truncate text-[10px] text-[var(--ink-muted)]">
                        {ws.blocker_preview ||
                          (ws.blocked_todos_count > 0
                            ? `${ws.blocked_todos_count} blocked todo(s)`
                            : 'Workstream marked blocked')}
                      </div>
                    </div>
                    <ArrowUpRight className="h-3.5 w-3.5 shrink-0 text-amber-600" />
                  </button>
                  {canClearBlocker && (
                    <button
                      type="button"
                      onClick={() => void handleClearWorkstreamBlockers(ws)}
                      title="Clear blockers and resume active status"
                      aria-label={`Clear blockers for ${ws.title}`}
                      className="shrink-0 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[11px] font-medium hover:border-emerald-500 hover:text-emerald-600"
                    >
                      Clear
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        </section>
      )}

      {/* Tier 2 (HERO): Workstreams Stage Progress Board + My Todo List */}
      <div className="grid gap-6 lg:h-[760px] lg:grid-cols-12">
        {/* Left 7 Cols: Workstreams & Stage Progress */}
        <section className="flex min-h-0 flex-col rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 lg:col-span-7">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <FolderKanban className="h-4 w-4 text-emerald-600 dark:text-emerald-400" />
              <h2 className="text-sm font-semibold">Workstreams & Stage Progress</h2>
            </div>
            <div className="flex items-center gap-2">
              <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[11px]">
                {(['active', 'blocked', 'done', 'all'] as const).map((f) => (
                  <button
                    key={f}
                    onClick={() => setWsFilter(f)}
                    className={`rounded-md px-2 py-0.5 capitalize transition ${
                      wsFilter === f
                        ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                        : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                    }`}
                  >
                    {f}
                  </button>
                ))}
              </div>
              <button
                onClick={() => onNavigateTab('workstreams')}
                className="text-xs font-medium text-indigo-600 hover:underline dark:text-indigo-400"
              >
                View all {workstreams.length} →
              </button>
            </div>
          </div>

          <div className="relative mt-3">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
            <input
              value={wsQuery}
              onChange={(e) => setWsQuery(e.target.value)}
              placeholder="Filter workstreams by title, slug, stage, or next step…"
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-3 text-xs"
            />
          </div>

          <div className="mt-3 max-h-[600px] min-h-0 flex-1 space-y-2.5 overflow-y-auto pb-1 pr-1 lg:max-h-none">
            {filteredWorkstreams.length === 0 ? (
              <div className="rounded-xl border border-dashed border-[var(--border-hairline)] px-4 py-10 text-center text-xs text-[var(--ink-muted)]">
                No workstreams match this filter.
              </div>
            ) : (
              filteredWorkstreams.map((ws) => {
                const pill = workstreamStagePill(ws);
                const totalTodos = ws.open_todos_count + ws.done_todos_count;
                const pct = totalTodos > 0 ? Math.round((ws.done_todos_count / totalTodos) * 100) : 0;
                const stageLine = ws.latest_milestone || ws.stage_preview || ws.goal || ws.slug;
                return (
                  <div
                    key={ws.id}
                    className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-3.5 transition hover:border-indigo-400/50"
                  >
                    {/* Row 1: Title + Stage Badge + Last Updated */}
                    <div className="flex items-start justify-between gap-2">
                      <div className="flex min-w-0 items-center gap-2">
                        <span className={`shrink-0 rounded-full px-2 py-0.5 text-[10px] font-semibold ${pill.cls}`}>
                          {pill.label}
                        </span>
                        {ws.pinned && (
                          <span className="inline-flex shrink-0 items-center gap-0.5 rounded-full bg-amber-500/15 px-2 py-0.5 text-[10px] font-semibold text-amber-700 dark:text-amber-300">
                            <Pin className="h-2.5 w-2.5" /> Pinned
                          </span>
                        )}
                        <button
                          onClick={() => onOpenWorkstream(ws.slug, 'overview')}
                          className="truncate text-left text-sm font-semibold leading-snug hover:text-indigo-600 dark:hover:text-indigo-400"
                        >
                          {ws.title}
                        </button>
                      </div>
                      <span
                        title={formatUpdatedMeta(ws.updated_at).full}
                        className="inline-flex shrink-0 items-center gap-1 text-[11px] text-[var(--ink-muted)]"
                      >
                        <Clock className="h-3 w-3" />
                        Updated {formatUpdatedMeta(ws.updated_at).short}
                      </span>
                    </div>

                    {/* Row 2: Current Stage / Blocker / Next Step */}
                    <div className="mt-2 space-y-1 text-xs">
                      <div className="flex items-start gap-1.5 text-[var(--ink-secondary)]">
                        <Flag className="mt-0.5 h-3.5 w-3.5 shrink-0 text-indigo-500" />
                        <span className="line-clamp-2">{stageLine}</span>
                      </div>
                      {ws.blocker_preview && !isWorkstreamDone(ws) && (
                        <div className="flex items-start gap-1.5 rounded-lg bg-rose-500/10 px-2 py-1 text-[11px] text-rose-700 dark:text-rose-300">
                          <AlertOctagon className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                          <span className="line-clamp-1">Blocker: {ws.blocker_preview}</span>
                        </div>
                      )}
                      {ws.next_step_preview && (
                        <div className="flex items-start gap-1.5 text-[11px] text-[var(--ink-muted)]">
                          <ArrowRight className="mt-0.5 h-3 w-3 shrink-0 text-emerald-600" />
                          <span className="line-clamp-1">Next: {ws.next_step_preview}</span>
                        </div>
                      )}
                    </div>

                    {/* Row 3: Visual Todo Progress Bar + Refs + Actions */}
                    <div className="mt-3 flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-hairline)]/70 pt-2 text-[11px]">
                      <div className="flex flex-1 items-center gap-3 min-w-[160px]">
                        {totalTodos > 0 && (
                          <div className="flex items-center gap-2">
                            <div className="h-1.5 w-20 overflow-hidden rounded-full bg-[var(--bg-subtle)]">
                              <div
                                style={{ width: `${pct}%` }}
                                className="h-full rounded-full bg-emerald-500 transition-all"
                              />
                            </div>
                            <span className="tabular-nums text-[var(--ink-secondary)]">
                              {ws.done_todos_count}/{totalTodos} todos
                            </span>
                          </div>
                        )}
                        {ws.blocked_todos_count > 0 && (
                          <span className="rounded bg-rose-500/15 px-1.5 py-0.5 font-medium text-rose-700 dark:text-rose-300">
                            {ws.blocked_todos_count} blocked
                          </span>
                        )}
                        {(ws.child_workstreams_count ?? 0) > 0 && (
                          <button
                            type="button"
                            onClick={() => onOpenWorkstream(ws.slug, 'overview')}
                            className="rounded bg-indigo-500/12 px-1.5 py-0.5 font-medium text-indigo-700 hover:bg-indigo-500/20 dark:text-indigo-300"
                          >
                            {ws.child_workstreams_count} sub-streams
                          </button>
                        )}
                        <span className="inline-flex items-center gap-1 text-[var(--ink-muted)]">
                          <FileText className="h-3 w-3" /> {ws.refs_count} refs
                        </span>
                      </div>
                      <div className="flex items-center gap-1.5">
                        {!ws.parent_workstream_id && (
                          <button
                            type="button"
                            onClick={() => void handleToggleWorkstreamPin(ws)}
                            title={
                              ws.pinned
                                ? 'Pinned as standing active stream — click to unpin'
                                : 'Pin as standing active stream (stays active until unpinned)'
                            }
                            className={`inline-flex items-center gap-1 rounded-md border px-2 py-0.5 font-medium transition ${
                              ws.pinned
                                ? 'border-amber-500/45 bg-amber-500/15 text-amber-800 hover:bg-amber-500/25 dark:text-amber-300'
                                : 'border-[var(--border-hairline)] bg-[var(--bg-surface)] text-[var(--ink-secondary)] hover:border-amber-500/50 hover:text-amber-700'
                            }`}
                          >
                            <Pin className="h-3 w-3" /> {ws.pinned ? 'Unpin' : 'Pin'}
                          </button>
                        )}
                        {isWorkstreamDone(ws) ? (
                          <button
                            type="button"
                            onClick={() => void commitWorkstreamStatus(ws.slug, 'active', 'none')}
                            className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 font-medium text-[var(--ink-secondary)] hover:border-indigo-400 hover:text-indigo-600"
                          >
                            <RotateCcw className="h-3 w-3" /> Reopen
                          </button>
                        ) : (
                          <>
                            {ws.status === 'planned' && (
                              <button
                                type="button"
                                onClick={() => void commitWorkstreamStatus(ws.slug, 'active', 'none')}
                                className="inline-flex items-center gap-1 rounded-md border border-violet-500/45 bg-violet-500/12 px-2 py-0.5 font-medium text-violet-700 hover:bg-violet-500/20 dark:text-violet-300"
                              >
                                <Play className="h-3 w-3" /> Start
                              </button>
                            )}
                            <button
                              type="button"
                              disabled={Boolean(ws.pinned)}
                              title={ws.pinned ? 'Unpin first to mark done' : undefined}
                              onClick={() => handleRequestMarkDone(ws)}
                              className={`inline-flex items-center gap-1 rounded-md border px-2 py-0.5 font-medium transition ${
                                ws.pinned
                                  ? 'cursor-not-allowed border-[var(--border-hairline)] bg-[var(--bg-subtle)] text-[var(--ink-muted)] opacity-55'
                                  : ws.open_todos_count === 0 && ws.done_todos_count > 0 && !isWorkstreamBlocked(ws)
                                    ? 'border-emerald-500/45 bg-emerald-500/12 text-emerald-700 hover:bg-emerald-500/20 dark:text-emerald-300'
                                    : 'border-[var(--border-hairline)] bg-[var(--bg-surface)] text-[var(--ink-secondary)] hover:border-emerald-500/50 hover:text-emerald-600'
                              }`}
                            >
                              <CheckCircle2 className="h-3 w-3" /> Mark Done
                            </button>
                          </>
                        )}
                        <button
                          onClick={() => onOpenWorkstream(ws.slug, 'overview')}
                          className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 font-medium text-[var(--ink-secondary)] hover:border-indigo-400 hover:text-indigo-600"
                        >
                          <Compass className="h-3 w-3" /> Timeline
                        </button>
                      </div>
                    </div>
                    {!isWorkstreamDone(ws) && confirmDoneSlug === ws.slug && (
                      <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-[11px]">
                        <span className="font-medium text-amber-900 dark:text-amber-200">
                          {ws.open_todos_count} open todo(s) unfinished — complete, cancel, or keep them?
                        </span>
                        <div className="flex flex-wrap items-center gap-1.5">
                          <button
                            type="button"
                            onClick={() => void commitWorkstreamStatus(ws.slug, 'done', 'complete')}
                            className="rounded-md bg-emerald-600 px-2.5 py-1 font-medium text-white hover:bg-emerald-500"
                          >
                            Done + Complete Todos
                          </button>
                          <button
                            type="button"
                            onClick={() => void commitWorkstreamStatus(ws.slug, 'done', 'cancel')}
                            className="rounded-md border border-amber-500/50 bg-[var(--bg-surface)] px-2.5 py-1 font-medium text-amber-800 hover:border-amber-500 dark:text-amber-200"
                          >
                            Done + Cancel Todos
                          </button>
                          <button
                            type="button"
                            onClick={() => void commitWorkstreamStatus(ws.slug, 'done', 'none')}
                            className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1 font-medium text-[var(--ink-primary)] hover:border-emerald-500"
                          >
                            Done Only
                          </button>
                          <button
                            type="button"
                            onClick={() => setConfirmDoneSlug(null)}
                            className="rounded-md px-2 py-1 text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]"
                          >
                            Keep Active
                          </button>
                        </div>
                      </div>
                    )}
                  </div>
                );
              })
            )}
          </div>
        </section>

        {/* Right 5 Cols: My Todo & Blocker List */}
        <section className="flex min-h-0 flex-col rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 lg:col-span-5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <CheckCircle2 className="h-4 w-4 text-amber-600 dark:text-amber-400" />
              <h2 className="text-sm font-semibold">Todo & Blocker List</h2>
            </div>
            <div className="flex items-center gap-1.5 text-[11px]">
              <span className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 font-medium">
                {openTodos.length} open
              </span>
              {blockedTodos.length > 0 && (
                <span className="inline-flex items-center gap-1 rounded-full bg-rose-500/15 px-2 py-0.5 font-medium text-rose-700 dark:text-rose-300">
                  <AlertOctagon className="h-3 w-3" /> {blockedTodos.length} blocked
                </span>
              )}
            </div>
          </div>

          {/* Quick Add Todo Composer */}
          <div className="mt-3 space-y-2 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-2.5">
            <div className="flex items-center justify-between text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
              <span>New Todo</span>
              <span>Sets properties for the created item</span>
            </div>
            <input
              value={newTodoTitle}
              onChange={(e) => setNewTodoTitle(e.target.value)}
              onPaste={(e) =>
                void handlePasteTodoImages(e, appendTodoAttachments, setTodoImageErr)
              }
              placeholder="Add an actionable next step or blocker…"
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs"
            />
            <TodoPendingAttachments
              attachments={newTodoAttachments}
              error={todoImageErr}
              onRemove={(bf) =>
                setNewTodoAttachments((prev) => prev.filter((a) => a.blob_file !== bf))
              }
            />
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-1.5">
                <select
                  aria-label="New todo priority"
                  value={newTodoPrio}
                  onChange={(e) => setNewTodoPrio(Number(e.target.value))}
                  className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-[11px]"
                >
                  <option value={1}>Priority: P1 Urgent</option>
                  <option value={2}>Priority: P2 Normal</option>
                  <option value={3}>Priority: P3 Low</option>
                </select>
                <select
                  aria-label="New todo workstream"
                  value={newTodoWs}
                  onChange={(e) => setNewTodoWs(e.target.value)}
                  className="max-w-[165px] rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-[11px]"
                >
                  <option value="">No workstream (optional)</option>
                  {activeWorkstreams.slice(0, 20).map((w) => (
                    <option key={w.id} value={w.id}>
                      {w.slug}
                    </option>
                  ))}
                </select>
                <TodoImageUploadButton
                  onUploaded={appendTodoAttachments}
                  onError={setTodoImageErr}
                />
              </div>
              <button
                onClick={() => void handleAddTodo()}
                className="inline-flex items-center gap-1 rounded-md bg-[var(--ink-primary)] px-2.5 py-1 text-xs font-medium text-[var(--bg-surface)] hover:opacity-90"
              >
                <Plus className="h-3.5 w-3.5" /> Add Todo
              </button>
            </div>
          </div>

          {/* Todo Search + Status Filter Tabs + Sort Mode Toggle */}
          <div className="mt-3 relative">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
            <input
              aria-label="Filter todos"
              value={todoSearch}
              onChange={(e) => setTodoSearch(e.target.value)}
              placeholder="Filter todos by title, detail, or tod_… ID"
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-3 text-xs focus:border-indigo-400 focus:outline-none"
            />
          </div>
          <div className="mt-2 flex flex-wrap items-center gap-2">
            <div
              role="tablist"
              aria-label="Filter todos by status"
              className="flex min-w-0 flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[11px]"
            >
              {(['open', 'blocked', 'done', 'all'] as const).map((f) => (
                <button
                  key={f}
                  onClick={() => setTodoFilter(f)}
                  className={`flex-1 rounded-md px-2 py-0.5 capitalize transition ${
                    todoFilter === f
                      ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                      : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                  }`}
                >
                  {f}
                </button>
              ))}
            </div>
            <div
              role="group"
              aria-label="Sort todos"
              className="flex shrink-0 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[11px]"
            >
              <button
                type="button"
                aria-pressed={todoSort === 'recent'}
                onClick={() => setTodoSort('recent')}
                className={`rounded-md px-2 py-0.5 transition ${
                  todoSort === 'recent'
                    ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                    : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                }`}
              >
                Recent
              </button>
              <button
                type="button"
                aria-pressed={todoSort === 'priority'}
                onClick={() => setTodoSort('priority')}
                className={`rounded-md px-2 py-0.5 transition ${
                  todoSort === 'priority'
                    ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                    : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                }`}
              >
                Priority
              </button>
            </div>
            <div
              role="group"
              aria-label="Group todos"
              className="flex shrink-0 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[11px]"
            >
              <button
                type="button"
                aria-pressed={todoGroupMode === 'flat'}
                onClick={() => setTodoGroupMode('flat')}
                className={`rounded-md px-2 py-0.5 transition ${
                  todoGroupMode === 'flat'
                    ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                    : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                }`}
              >
                Flat
              </button>
              <button
                type="button"
                aria-pressed={todoGroupMode === 'stream'}
                onClick={() => setTodoGroupMode('stream')}
                className={`rounded-md px-2 py-0.5 transition ${
                  todoGroupMode === 'stream'
                    ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                    : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                }`}
              >
                By Stream
              </button>
            </div>
          </div>

          {/* Todo List */}
          <div className="mt-2.5 max-h-[560px] min-h-0 flex-1 space-y-2 overflow-y-auto pb-1 pr-1 lg:max-h-none">
            {(() => {
              const renderTodoCard = (t: Todo) => {
                const done = t.status === 'done';
                const linkedWs = t.workstream_id ? wsById.get(t.workstream_id) : undefined;
                return (
                  <div
                    key={t.id}
                    className={`rounded-xl border border-[var(--border-hairline)] px-3 py-2.5 text-xs transition ${
                      done ? 'bg-[var(--bg-canvas)]/30 opacity-55' : 'bg-[var(--bg-canvas)]/70'
                    }`}
                  >
                    <div className="flex items-start gap-2.5">
                      <button
                        onClick={() => void handleCycleTodo(t)}
                        title={`Status: ${t.status} (click to advance)`}
                        className="mt-0.5 text-[var(--ink-muted)] hover:text-emerald-600"
                      >
                        {done ? (
                          <CheckCircle2 className="h-4 w-4 text-emerald-500" />
                        ) : (
                          <Circle className="h-4 w-4" />
                        )}
                      </button>
                      <div className="min-w-0 flex-1">
                        {t.description ? (
                          <div>
                            <button
                              type="button"
                              aria-expanded={Boolean(expandedTodoIds[t.id])}
                              onClick={() => toggleTodoExpand(t.id)}
                              className={`flex w-full items-start gap-1 text-left font-medium leading-snug ${
                                done
                                  ? 'line-through'
                                  : 'hover:text-indigo-600 dark:hover:text-indigo-400'
                              }`}
                            >
                              <span className="line-clamp-2 flex-1">{t.title}</span>
                              {expandedTodoIds[t.id] ? (
                                <ChevronDown className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
                              ) : (
                                <ChevronRight className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
                              )}
                            </button>
                            {expandedTodoIds[t.id] && (
                              <TodoDescriptionPreview
                                todo={t}
                                onOpenDoc={(item) =>
                                  setModalTodo({ id: item.id, mode: 'view' })
                                }
                              />
                            )}
                          </div>
                        ) : (
                          <div className={`line-clamp-2 font-medium leading-snug ${done ? 'line-through' : ''}`}>
                            {t.title}
                          </div>
                        )}
                        {t.blocker_reason && (
                          <div className="mt-0.5 text-[11px] text-rose-600 dark:text-rose-400">
                            {t.blocker_reason}
                          </div>
                        )}
                        <TodoAttachmentGallery attachments={t.attachments} />
                        <div className="mt-1 flex flex-wrap items-center gap-1.5 text-[10px]">
                          <span
                            className={`rounded px-1.5 py-0.5 font-semibold ${todoPriorityBadgeClass(t.priority)}`}
                          >
                            P{t.priority}
                          </span>
                          <span
                            className={`rounded px-1.5 py-0.5 font-medium ${
                              t.status === 'blocked'
                                ? 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
                                : t.status === 'in_progress'
                                  ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                                  : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]'
                            }`}
                          >
                            {t.status}
                          </span>
                          {linkedWs && (
                            <button
                              onClick={() => onOpenWorkstream(linkedWs.slug, 'overview')}
                              className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[var(--ink-secondary)] hover:text-indigo-600"
                            >
                              {linkedWs.slug}
                            </button>
                          )}
                          {(() => {
                            const handlers = todoHandlersById.get(t.id) ?? [];
                            const unassigned = resolveTodoUnassignedInfo(
                              t.status,
                              handlers.length,
                              linkedWs
                                ? { hasChildren: (linkedWs.child_workstreams_count ?? 0) > 0 }
                                : null
                            );
                            return (
                              <TodoWorkstreamBadges
                                handlers={handlers}
                                unassignedLabel={unassigned?.label}
                                unassignedTitle={unassigned?.title}
                                onOpenWorkstream={(slug) => onOpenWorkstream(slug, 'overview')}
                              />
                            );
                          })()}
                          <span className="text-[var(--ink-muted)]">{t.source}</span>
                          <span
                            title={formatUpdatedMeta(t.updated_at).full}
                            className="inline-flex items-center gap-1 text-[var(--ink-muted)]"
                          >
                            <Clock className="h-3 w-3" />
                            Updated {formatUpdatedMeta(t.updated_at).short}
                          </span>
                          <button
                            type="button"
                            aria-label={`Copy todo ID ${t.id}`}
                            title="Click to copy todo ID"
                            onClick={() => {
                              copyTextToClipboard(t.id);
                              setCopiedTodoId(t.id);
                            }}
                            className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-muted)] hover:text-indigo-600"
                          >
                            {copiedTodoId === t.id ? `${t.id} · copied` : t.id}
                          </button>
                        </div>
                      </div>
                      <div className="flex shrink-0 items-center gap-0.5">
                        <button
                          type="button"
                          aria-label={`Edit todo ${t.title}`}
                          onClick={() => startEditTodo(t)}
                          className="rounded p-1 text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)] hover:text-indigo-600"
                          title="Edit todo"
                        >
                          <Edit3 className="h-3.5 w-3.5" />
                        </button>
                        <button
                          type="button"
                          aria-label={`Delete todo ${t.title}`}
                          onClick={() => void handleDeleteTodo(t.id)}
                          className="rounded p-1 text-[var(--ink-muted)] hover:bg-rose-500/10 hover:text-rose-600"
                          title="Delete todo"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </div>
                  </div>
                );
              };
              if (filteredTodos.length === 0) {
                return (
                  <div className="rounded-xl border border-dashed border-[var(--border-hairline)] px-4 py-10 text-center text-xs text-[var(--ink-muted)]">
                    <p className="font-medium text-[var(--ink-secondary)]">No Todos in this view</p>
                    <p className="mt-1">
                      Add a next step above or let Agents push blockers via <code className="font-mono-code">{CLI_BIN} todo create</code>.
                    </p>
                  </div>
                );
              }
              if (todoGroupMode === 'flat') {
                return filteredTodos.map(renderTodoCard);
              }
              return groupedTodos.map((group) => {
                const collapsed = Boolean(collapsedTodoGroups[group.key]);
                return (
                  <div
                    key={group.key}
                    className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/45 p-2"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <button
                        type="button"
                        aria-expanded={!collapsed}
                        onClick={() => toggleTodoGroup(group.key)}
                        className="flex min-w-0 flex-1 items-center gap-1.5 text-left text-xs font-semibold hover:text-indigo-600 dark:hover:text-indigo-400"
                      >
                        {collapsed ? (
                          <ChevronRight className="h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
                        ) : (
                          <ChevronDown className="h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
                        )}
                        <FolderKanban className="h-3.5 w-3.5 shrink-0 text-emerald-500" />
                        <span className="truncate">{group.label}</span>
                        <span className="rounded-full bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--ink-muted)]">
                          {group.todos.length}
                        </span>
                      </button>
                      {group.slug && (
                        <button
                          type="button"
                          onClick={() => onOpenWorkstream(group.slug!, 'overview')}
                          className="font-mono-code shrink-0 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 text-[10px] text-[var(--ink-secondary)] hover:border-indigo-400 hover:text-indigo-600"
                        >
                          {group.slug} →
                        </button>
                      )}
                    </div>
                    {!collapsed && (
                      <div className="mt-2 space-y-1.5 pl-1">
                        {group.todos.map(renderTodoCard)}
                      </div>
                    )}
                  </div>
                );
              });
            })()}
          </div>
        </section>
      </div>

      {/* Tier 3: Recent Milestones & Activity */}
      <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Activity className="h-4 w-4 text-indigo-600 dark:text-indigo-400" />
            <h2 className="text-sm font-semibold">Recent Milestones & Activity</h2>
          </div>
          <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[11px]">
            {(['all', 'timeline', 'learning', 'memory'] as const).map((f) => (
              <button
                key={f}
                onClick={() => setActivityFilter(f)}
                className={`rounded-md px-2 py-0.5 capitalize transition ${
                  activityFilter === f
                    ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                    : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                }`}
              >
                {f}
              </button>
            ))}
          </div>
        </div>

        {/* Quick Milestone Composer */}
        <div className="mt-3 flex gap-2">
          <input
            value={newMilestone}
            onChange={(e) => setNewMilestone(e.target.value)}
            onKeyDown={(e) => e.key === 'Enter' && void handleLogMilestone()}
            placeholder="Log a milestone or decision to the immutable Timeline…"
            className="flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
          />
          <select
            value={newMilestoneWs}
            onChange={(e) => setNewMilestoneWs(e.target.value)}
            className="max-w-[160px] rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1.5 text-xs"
          >
            <option value="">No workstream</option>
            {activeWorkstreams.slice(0, 20).map((w) => (
              <option key={w.id} value={w.id}>
                {w.slug}
              </option>
            ))}
          </select>
          <button
            onClick={() => void handleLogMilestone()}
            className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-indigo-500"
          >
            <Milestone className="h-3.5 w-3.5" /> Log
          </button>
        </div>

        {/* Feed */}
        <div className="mt-3 max-h-[260px] space-y-1.5 overflow-y-auto pr-1">
          {filteredActivity.slice(0, 20).map((item) => (
            <div
              key={`${item.source_type}:${item.id}`}
              className="flex items-start gap-3 rounded-xl border border-[var(--border-hairline)]/80 bg-[var(--bg-canvas)]/50 px-3 py-2 text-xs"
            >
              <span
                className={`mt-0.5 shrink-0 rounded-md px-1.5 py-0.5 text-[10px] font-semibold uppercase ${
                  item.source_type === 'timeline'
                    ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                    : item.source_type === 'learning'
                      ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                      : 'bg-indigo-500/15 text-indigo-700 dark:text-indigo-300'
                }`}
              >
                {item.source_type === 'learning' ? item.kind : item.source_type}
              </span>
              <div className="min-w-0 flex-1">
                {item.source_type === 'memory' ? (
                  <button
                    onClick={() => onOpenMemory(item.entity_ref)}
                    className="text-left font-medium hover:text-indigo-600 dark:hover:text-indigo-400"
                  >
                    {item.title}
                  </button>
                ) : (
                  <div className="font-medium leading-snug">{item.title}</div>
                )}
                <div className="mt-0.5 flex flex-wrap items-center gap-2 text-[11px] text-[var(--ink-muted)]">
                  <span className="inline-flex items-center gap-1">
                    <Clock className="h-3 w-3" /> {formatShortDate(item.timestamp)}
                  </span>
                  {item.workstream_slug && (
                    <button
                      onClick={() => onOpenWorkstream(item.workstream_slug, 'overview')}
                      className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 hover:text-indigo-600"
                    >
                      {item.workstream_slug}
                    </button>
                  )}
                  {item.source_type === 'memory' && (
                    <span className="font-mono-code truncate max-w-[220px]">{item.entity_ref}</span>
                  )}
                </div>
              </div>
            </div>
          ))}
        </div>
      </section>

      {/* Quiet Below-the-Fold Footer: Agent Autopilot & System Telemetry */}
      <div className="grid gap-4 lg:grid-cols-12">
        <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 lg:col-span-7">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2 text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
              <Brain className="h-3.5 w-3.5 text-indigo-500" />
              Agent Memory & Catalog Autopilot
            </div>
            <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
              <button
                onClick={() => onNavigateTab('memory')}
                className="inline-flex items-center gap-1 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 hover:border-indigo-400"
              >
                <Brain className="h-3 w-3 text-indigo-500" />
                {counts.memories ?? 0} memories
              </button>
              <button
                onClick={() => onNavigateTab('assets')}
                className="inline-flex items-center gap-1 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 hover:border-sky-400"
              >
                <Database className="h-3 w-3 text-sky-500" />
                {describedAssetsCount}/{assets.length} Data Cards
              </button>
              <button
                onClick={() => onNavigateTab('inbox')}
                className="inline-flex items-center gap-1 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 hover:border-amber-400"
              >
                <Inbox className="h-3 w-3 text-amber-500" />
                {counts.learnings ?? 0} learnings · {counts.eval_cases ?? 0} evals
              </button>
            </div>
          </div>

          {domainBars.length > 0 ? (
            <div className="mt-3 space-y-1.5">
              <div className="flex h-2 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
                {domainBars.map(([domain, count], idx) => (
                  <button
                    key={domain}
                    onClick={() => onNavigateTab('memory')}
                    title={`${domain}: ${count} memories`}
                    style={{ width: `${Math.max(4, (count / Math.max(1, totalGraphNodes)) * 100)}%` }}
                    className={`${DOMAIN_PALETTE[idx % DOMAIN_PALETTE.length]} transition-opacity hover:opacity-85`}
                  />
                ))}
              </div>
              <div className="flex flex-wrap gap-2 text-[10px]">
                {domainBars.map(([domain, count], idx) => (
                  <button
                    key={domain}
                    onClick={() => onNavigateTab('memory')}
                    className="inline-flex items-center gap-1 text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]"
                  >
                    <span className={`h-2 w-2 rounded-full ${DOMAIN_PALETTE[idx % DOMAIN_PALETTE.length]}`} />
                    <span className="font-mono-code">{domain}</span>
                    <span className="font-semibold tabular-nums">{count}</span>
                  </button>
                ))}
              </div>
            </div>
          ) : (
            <div className="mt-2.5 text-xs text-[var(--ink-muted)]">No memory domains indexed yet.</div>
          )}

          {/* Live CLI Sessions (Auto-Collapsed) */}
          <div className="mt-3 border-t border-[var(--border-hairline)]/70 pt-2.5 text-[11px]">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-1.5 font-medium text-[var(--ink-secondary)]">
                <Terminal className="h-3.5 w-3.5 text-emerald-500" />
                Active Agents ({sortedActiveSessions.length})
              </div>
              {hiddenAgentsCount > 0 ? (
                <button
                  type="button"
                  aria-expanded={agentsExpanded}
                  aria-label={agentsExpanded ? 'Collapse active agents' : 'Show all active agents'}
                  onClick={() => setAgentsExpanded((prev) => !prev)}
                  className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px] font-medium text-[var(--ink-secondary)] transition hover:border-indigo-400 hover:text-indigo-600 dark:hover:text-indigo-400"
                >
                  {agentsExpanded ? 'Show fewer' : `Show all (${sortedActiveSessions.length})`}
                </button>
              ) : (
                sortedActiveSessions.length === 0 && (
                  <code className="font-mono-code text-[10px] text-[var(--ink-muted)]">
                    {CLI_BIN} install --claude --codex --antigravity --cursor
                  </code>
                )
              )}
            </div>
            {sortedActiveSessions.length > 0 && (
              <div className="mt-2 flex flex-wrap gap-1.5">
                {visibleActiveSessions.map((s) => {
                  const location = s.cwd || s.repo_root || 'no project';
                  return (
                    <span
                      key={s.session_id}
                      title={`${s.client_name} · ${location} · ${s.touched_files.length} edits`}
                      className="inline-flex max-w-full items-center gap-1.5 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px]"
                    >
                      <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-emerald-500" />
                      <span className="shrink-0 font-medium">{s.client_name}</span>
                      <span className="font-mono-code truncate text-[var(--ink-muted)]">
                        {location} · {s.touched_files.length} edits
                      </span>
                    </span>
                  );
                })}
                {!agentsExpanded && hiddenAgentsCount > 0 && (
                  <button
                    type="button"
                    onClick={() => setAgentsExpanded(true)}
                    className="inline-flex items-center rounded-full border border-dashed border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px] font-medium text-[var(--ink-secondary)] transition hover:border-indigo-400 hover:text-indigo-600 dark:hover:text-indigo-400"
                  >
                    +{hiddenAgentsCount} more
                  </button>
                )}
              </div>
            )}
          </div>
        </section>

        {/* 14-Day Activity Rhythm (Compact Footer Card) */}
        <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 lg:col-span-5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2 text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
              <Activity className="h-3.5 w-3.5 text-indigo-500" />
              14-Day Cadence
            </div>
            <span className="text-xs font-semibold tabular-nums text-indigo-600 dark:text-indigo-400">
              {total14d} events · {activeDays14d}/14d
            </span>
          </div>
          <p className="mt-1 text-[10px] text-[var(--ink-muted)]">
            Daily milestones, sessions, memories &amp; updates · click a day to inspect
          </p>
          <div className="mt-2.5 grid grid-cols-7 gap-1.5 sm:grid-cols-14">
            {heatmap.map((bucket) => (
              <button
                key={bucket.date}
                type="button"
                aria-label={`Inspect ${bucket.date} (${bucket.count} events)`}
                title={formatCadenceTooltip(bucket)}
                onClick={() =>
                  onOpenDailyDate ? onOpenDailyDate(bucket.date) : onNavigateTab('daily')
                }
                className={`h-7 rounded-md border transition hover:ring-2 hover:ring-indigo-400/60 ${heatTileClass(bucket.count, maxDayCount)}`}
              />
            ))}
          </div>
          <div className="mt-2 flex items-center justify-between text-[10px] text-[var(--ink-muted)]">
            <span>{heatmap[0].date.slice(5)}</span>
            <div className="flex items-center gap-1">
              <span>Quiet</span>
              <span className="h-2 w-2 rounded-xs border border-[var(--border-hairline)] bg-[var(--bg-subtle)]" />
              <span className="h-2 w-2 rounded-xs bg-indigo-300/75" />
              <span className="h-2 w-2 rounded-xs bg-indigo-500/80" />
              <span className="h-2 w-2 rounded-xs bg-indigo-600" />
              <span>Active</span>
            </div>
            <span>Today</span>
          </div>
        </section>
      </div>
      {(() => {
        const activeTodo = todos.find((item) => item.id === modalTodo?.id) ?? null;
        const linkedWs = activeTodo?.workstream_id
          ? workstreams.find((w) => w.id === activeTodo.workstream_id)
          : undefined;
        const handlers = activeTodo ? (todoHandlersById.get(activeTodo.id) ?? []) : [];
        const unassigned = activeTodo
          ? resolveTodoUnassignedInfo(
              activeTodo.status,
              handlers.length,
              linkedWs
                ? { hasChildren: (linkedWs.child_workstreams_count ?? 0) > 0 }
                : null
            )
          : null;
        return (
          <TodoDetailModal
            todo={activeTodo}
            mode={modalTodo?.mode}
            workstreamSlug={linkedWs?.slug}
            handlers={handlers}
            unassignedLabel={unassigned?.label}
            unassignedTitle={unassigned?.title}
            onModeChange={(nextMode) =>
              setModalTodo({ id: modalTodo!.id, mode: nextMode })
            }
            onClose={() => setModalTodo(null)}
            onSave={handleSaveEditTodo}
            onConflictReload={() => loadExecution()}
            onOpenWorkstream={(slug) => onOpenWorkstream(slug, 'overview')}
          />
        );
      })()}
    </div>
  );
}
