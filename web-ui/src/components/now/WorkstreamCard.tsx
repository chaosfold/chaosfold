import {
  AlertOctagon,
  ArrowRight,
  CheckCircle2,
  Clock,
  Compass,
  FileText,
  Flag,
  Pin,
  Play,
  RotateCcw,
} from 'lucide-react';
import { formatUpdatedMeta } from '../../lib/api';
import type { WorkstreamSummary } from '../../types';
import { isWorkstreamBlocked, isWorkstreamDone, workstreamStagePill } from './nowSelectors';

function WorkstreamDoneConfirmBanner({
  openTodosCount,
  onCommit,
  onDismiss,
}: {
  openTodosCount: number;
  onCommit: (cascade: 'none' | 'complete' | 'cancel') => void;
  onDismiss: () => void;
}) {
  return (
    <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-[11px]">
      <span className="font-medium text-amber-900 dark:text-amber-200">
        {openTodosCount} open todo(s) unfinished — complete, cancel, or keep them?
      </span>
      <div className="flex flex-wrap items-center gap-1.5">
        <button
          type="button"
          onClick={() => onCommit('complete')}
          className="rounded-md bg-emerald-600 px-2.5 py-1 font-medium text-white hover:bg-emerald-500"
        >
          Done + Complete Todos
        </button>
        <button
          type="button"
          onClick={() => onCommit('cancel')}
          className="rounded-md border border-amber-500/50 bg-[var(--bg-surface)] px-2.5 py-1 font-medium text-amber-800 hover:border-amber-500 dark:text-amber-200"
        >
          Done + Cancel Todos
        </button>
        <button
          type="button"
          onClick={() => onCommit('none')}
          className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1 font-medium text-[var(--ink-primary)] hover:border-emerald-500"
        >
          Done Only
        </button>
        <button
          type="button"
          onClick={onDismiss}
          className="rounded-md px-2 py-1 text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]"
        >
          Keep Active
        </button>
      </div>
    </div>
  );
}

function WorkstreamCardFooter({
  ws,
  onOpenWorkstream,
  onTogglePin,
  onCommitStatus,
  onRequestMarkDone,
}: {
  ws: WorkstreamSummary;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onTogglePin: (ws: WorkstreamSummary) => void;
  onCommitStatus: (
    slug: string,
    nextStatus: 'active' | 'done',
    todoCascade?: 'none' | 'complete' | 'cancel'
  ) => void;
  onRequestMarkDone: (ws: WorkstreamSummary) => void;
}) {
  const totalTodos = ws.open_todos_count + ws.done_todos_count;
  const pct = totalTodos > 0 ? Math.round((ws.done_todos_count / totalTodos) * 100) : 0;

  return (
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
            onClick={() => onTogglePin(ws)}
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
            onClick={() => onCommitStatus(ws.slug, 'active', 'none')}
            className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 font-medium text-[var(--ink-secondary)] hover:border-indigo-400 hover:text-indigo-600"
          >
            <RotateCcw className="h-3 w-3" /> Reopen
          </button>
        ) : (
          <>
            {ws.status === 'planned' && (
              <button
                type="button"
                onClick={() => onCommitStatus(ws.slug, 'active', 'none')}
                className="inline-flex items-center gap-1 rounded-md border border-violet-500/45 bg-violet-500/12 px-2 py-0.5 font-medium text-violet-700 hover:bg-violet-500/20 dark:text-violet-300"
              >
                <Play className="h-3 w-3" /> Start
              </button>
            )}
            <button
              type="button"
              disabled={Boolean(ws.pinned)}
              title={ws.pinned ? 'Unpin first to mark done' : undefined}
              onClick={() => onRequestMarkDone(ws)}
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
  );
}

export function WorkstreamCard({
  ws,
  confirmDoneSlug,
  onOpenWorkstream,
  onTogglePin,
  onCommitStatus,
  onRequestMarkDone,
  onDismissConfirmDone,
}: {
  ws: WorkstreamSummary;
  confirmDoneSlug: string | null;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onTogglePin: (ws: WorkstreamSummary) => void;
  onCommitStatus: (
    slug: string,
    nextStatus: 'active' | 'done',
    todoCascade?: 'none' | 'complete' | 'cancel'
  ) => void;
  onRequestMarkDone: (ws: WorkstreamSummary) => void;
  onDismissConfirmDone: () => void;
}) {
  const pill = workstreamStagePill(ws);
  const stageLine = ws.latest_milestone || ws.stage_preview || ws.goal || ws.slug;
  const updated = formatUpdatedMeta(ws.updated_at);

  return (
    <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-3.5 transition hover:border-indigo-400/50">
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
          title={updated.full}
          className="inline-flex shrink-0 items-center gap-1 text-[11px] text-[var(--ink-muted)]"
        >
          <Clock className="h-3 w-3" />
          {updated.short}
        </span>
      </div>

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

      <WorkstreamCardFooter
        ws={ws}
        onOpenWorkstream={onOpenWorkstream}
        onTogglePin={onTogglePin}
        onCommitStatus={onCommitStatus}
        onRequestMarkDone={onRequestMarkDone}
      />

      {!isWorkstreamDone(ws) && confirmDoneSlug === ws.slug && (
        <WorkstreamDoneConfirmBanner
          openTodosCount={ws.open_todos_count}
          onCommit={(cascade) => onCommitStatus(ws.slug, 'done', cascade)}
          onDismiss={onDismissConfirmDone}
        />
      )}
    </div>
  );
}
