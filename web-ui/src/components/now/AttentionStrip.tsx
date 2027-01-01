import { AlertTriangle, ArrowUpRight, CheckCircle2, Loader2, ShieldAlert } from 'lucide-react';
import type { AssetRecord, Todo, WorkstreamSummary } from '../../types';

function BlockedTodoAlertCard({
  todo,
  busy = false,
  onUnblock,
}: {
  todo: Todo;
  busy?: boolean;
  onUnblock: (todo: Todo) => void;
}) {
  return (
    <div className="flex items-center justify-between gap-2 rounded-xl border border-rose-500/25 bg-[var(--bg-surface)] px-3 py-2 text-xs">
      <div className="min-w-0">
        <div className="flex items-center gap-1.5">
          <span className="rounded bg-rose-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-rose-700 dark:text-rose-300">
            blocked todo
          </span>
          <span className="truncate font-semibold">{todo.title}</span>
        </div>
        <div className="mt-0.5 truncate text-[10px] text-[var(--ink-muted)]">
          {todo.blocker_reason || `P${todo.priority} · ${todo.source}`}
        </div>
      </div>
      <button
        type="button"
        disabled={busy}
        title={`Unblock ${todo.title}`}
        onClick={() => onUnblock(todo)}
        className="shrink-0 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[11px] font-medium hover:border-emerald-500 hover:text-emerald-600 disabled:cursor-not-allowed disabled:opacity-45"
      >
        Unblock
      </button>
    </div>
  );
}

function BlockedWorkstreamAlertCard({
  ws,
  onOpenWorkstream,
  onClearBlockers,
}: {
  ws: WorkstreamSummary;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onClearBlockers: (ws: WorkstreamSummary) => void;
}) {
  const canClearBlocker = ws.status === 'blocked' || ws.blockers_count > 0;
  return (
    <div className="flex items-center justify-between gap-2 rounded-xl border border-amber-500/30 bg-[var(--bg-surface)] px-3 py-2 text-xs hover:border-amber-400">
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
          onClick={() => onClearBlockers(ws)}
          title="Clear blockers and resume active status"
          aria-label={`Clear blockers for ${ws.title}`}
          className="shrink-0 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[11px] font-medium hover:border-emerald-500 hover:text-emerald-600"
        >
          Clear
        </button>
      )}
    </div>
  );
}

function AttentionEmptyStrip({ loaded, failed }: { loaded: boolean; failed: boolean }) {
  if (failed) {
    return (
      <div
        role="status"
        className="flex flex-wrap items-center justify-between gap-2 rounded-2xl border border-amber-500/35 bg-amber-500/10 px-4 py-3 text-xs"
      >
        <div className="flex items-center gap-2 font-semibold text-amber-900 dark:text-amber-200">
          <AlertTriangle className="h-4 w-4 text-amber-600 dark:text-amber-400" />
          Unable to verify all execution health signals — some dashboard data failed to load.
        </div>
        <span className="text-[11px] text-amber-800/85 dark:text-amber-300/85">
          Use Retry in the affected section to refresh workstreams, todos, or asset checks
        </span>
      </div>
    );
  }
  if (!loaded) {
    return (
      <div
        role="status"
        className="flex flex-wrap items-center justify-between gap-2 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-4 py-3 text-xs"
      >
        <div className="flex items-center gap-2 font-medium text-[var(--ink-secondary)]">
          <Loader2 className="h-4 w-4 animate-spin text-[var(--ink-muted)]" />
          Checking workstreams, todos, and data asset health…
        </div>
      </div>
    );
  }
  return (
    <div className="flex flex-wrap items-center justify-between gap-2 rounded-2xl border border-emerald-500/30 bg-emerald-500/8 px-4 py-3 text-xs">
      <div className="flex items-center gap-2 font-semibold text-emerald-800 dark:text-emerald-300">
        <CheckCircle2 className="h-4 w-4 text-emerald-500" />
        All clear — no blocked workstreams, blocked todos, or assertion failures.
      </div>
      <span className="text-[11px] text-emerald-700/80 dark:text-emerald-300/80">
        Memory curation &amp; reflection handled autonomously by agents
      </span>
    </div>
  );
}

export function AttentionStrip({
  loaded = true,
  failed = false,
  blockedTodos,
  blockedWorkstreams,
  failedAssets,
  busyTodoIds,
  onSelectBlockedTodos,
  onSelectBlockedWorkstreams,
  onNavigateAssets,
  onUnblockTodo,
  onOpenWorkstream,
  onClearWorkstreamBlockers,
}: {
  loaded?: boolean;
  failed?: boolean;
  blockedTodos: Todo[];
  blockedWorkstreams: WorkstreamSummary[];
  failedAssets: AssetRecord[];
  busyTodoIds?: Set<string>;
  onSelectBlockedTodos: () => void;
  onSelectBlockedWorkstreams: () => void;
  onNavigateAssets: () => void;
  onUnblockTodo: (todo: Todo) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onClearWorkstreamBlockers: (ws: WorkstreamSummary) => void;
}) {
  const attentionCount = blockedTodos.length + blockedWorkstreams.length + failedAssets.length;
  if (attentionCount === 0) {
    return <AttentionEmptyStrip loaded={loaded} failed={failed} />;
  }

  return (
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
              onClick={onSelectBlockedTodos}
              className="rounded-full bg-rose-500/15 px-2.5 py-0.5 font-medium text-rose-700 hover:bg-rose-500/25 dark:text-rose-300"
            >
              {blockedTodos.length} blocked todo{blockedTodos.length > 1 ? 's' : ''}
            </button>
          )}
          {blockedWorkstreams.length > 0 && (
            <button
              onClick={onSelectBlockedWorkstreams}
              className="rounded-full bg-amber-500/15 px-2.5 py-0.5 font-medium text-amber-800 hover:bg-amber-500/25 dark:text-amber-300"
            >
              {blockedWorkstreams.length} blocked workstream
              {blockedWorkstreams.length > 1 ? 's' : ''}
            </button>
          )}
          {failedAssets.length > 0 && (
            <button
              onClick={onNavigateAssets}
              className="rounded-full bg-rose-600/15 px-2.5 py-0.5 font-medium text-rose-700 hover:bg-rose-600/25 dark:text-rose-300"
            >
              {failedAssets.length} assertion failure{failedAssets.length > 1 ? 's' : ''}
            </button>
          )}
        </div>
      </div>

      <div className="mt-3 grid gap-2 md:grid-cols-2">
        {blockedTodos.slice(0, 2).map((t) => (
          <BlockedTodoAlertCard
            key={t.id}
            todo={t}
            busy={busyTodoIds?.has(t.id) ?? false}
            onUnblock={onUnblockTodo}
          />
        ))}
        {blockedWorkstreams.slice(0, 2).map((ws) => (
          <BlockedWorkstreamAlertCard
            key={ws.id}
            ws={ws}
            onOpenWorkstream={onOpenWorkstream}
            onClearBlockers={onClearWorkstreamBlockers}
          />
        ))}
      </div>
    </section>
  );
}
