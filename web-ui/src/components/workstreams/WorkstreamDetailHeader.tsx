import {
  ArrowLeft,
  BarChart3,
  CheckCircle2,
  Clock,
  Compass,
  Database,
  Edit3,
  FileText,
  FolderKanban,
  GitBranch,
  LayoutGrid,
  Pin,
  Play,
  RotateCcw,
} from 'lucide-react';
import { formatUpdatedMeta } from '../../lib/api';
import { isClosedWsStatus } from '../../lib/workstreamDag';
import type {
  Workstream,
  WorkstreamDownstreamDep,
  WorkstreamParentRef,
  WorkstreamSubDag,
  WorkstreamUpstreamDep,
} from '../../types';
import type { WorkstreamTabMode } from './workstreamModel';

function WorkstreamRoadmapLinks({
  parentWorkstream,
  upstreamDeps,
  downstreamDeps,
  onOpenWorkstream,
}: {
  parentWorkstream: WorkstreamParentRef | null;
  upstreamDeps: WorkstreamUpstreamDep[];
  downstreamDeps: WorkstreamDownstreamDep[];
  onOpenWorkstream: (slug: string) => void;
}) {
  if (!parentWorkstream && upstreamDeps.length === 0 && downstreamDeps.length === 0) return null;
  return (
    <div aria-label="Workstream roadmap links" className="mt-1 flex flex-wrap items-center gap-1.5 text-[11px]">
      {parentWorkstream && (
        <button
          type="button"
          onClick={() => onOpenWorkstream(parentWorkstream.slug)}
          className="inline-flex items-center gap-1 rounded-md border border-indigo-500/30 bg-indigo-500/10 px-2 py-0.5 font-mono-code text-[10px] font-medium text-indigo-700 hover:bg-indigo-500/20 dark:text-indigo-300"
        >
          ↑ Parent: {parentWorkstream.slug}
        </button>
      )}
      {upstreamDeps.length > 0 && (
        <div className="flex flex-wrap items-center gap-1">
          <span className="text-[10px] text-[var(--ink-muted)]">Depends on:</span>
          {upstreamDeps.map((u) => (
            <button
              key={u.id}
              type="button"
              onClick={() => onOpenWorkstream(u.slug)}
              className={`rounded-md border px-1.5 py-0.5 font-mono-code text-[10px] transition hover:border-indigo-400 ${
                u.readiness === 'done'
                  ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
                  : 'border-amber-500/30 bg-amber-500/10 text-amber-800 dark:text-amber-300'
              }`}
            >
              {u.slug}
              {u.readiness === 'done' ? ' ✓' : ''}
            </button>
          ))}
        </div>
      )}
      {downstreamDeps.length > 0 && (
        <div className="flex flex-wrap items-center gap-1">
          <span className="text-[10px] text-[var(--ink-muted)]">Unblocks:</span>
          {downstreamDeps.map((d) => (
            <button
              key={d.id}
              type="button"
              onClick={() => onOpenWorkstream(d.slug)}
              className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-1.5 py-0.5 font-mono-code text-[10px] text-[var(--ink-secondary)] hover:border-indigo-400 hover:text-indigo-600"
            >
              {d.slug}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

function WorkstreamTabBar({
  tab,
  onTabChange,
  subDag,
  refsTotal,
  linkedAssetsCount,
  activeViewsCount,
}: {
  tab: WorkstreamTabMode;
  onTabChange: (tab: WorkstreamTabMode) => void;
  subDag: WorkstreamSubDag | null;
  refsTotal: number;
  linkedAssetsCount: number;
  activeViewsCount: number;
}) {
  const inactiveCls = 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]';
  const surfaceActiveCls = 'bg-[var(--bg-surface)] shadow-xs';
  const btnBase = 'inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium transition sm:px-3';

  return (
    <div className="no-scrollbar flex max-w-full items-center gap-1 overflow-x-auto rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-1 text-xs">
      <button
        onClick={() => onTabChange('overview')}
        className={`${btnBase} ${tab === 'overview' ? 'bg-indigo-600 text-white shadow-xs' : inactiveCls}`}
      >
        <Compass className="h-3.5 w-3.5 shrink-0" /> Overview & Timeline
      </button>
      {((subDag && subDag.nodes.length > 0) || tab === 'dag') && (
        <button
          onClick={() => onTabChange('dag')}
          className={`${btnBase} ${tab === 'dag' ? surfaceActiveCls : inactiveCls}`}
        >
          <GitBranch className="h-3.5 w-3.5 shrink-0" /> DAG ({subDag?.counts.total ?? 0})
        </button>
      )}
      <button
        onClick={() => onTabChange('canvas')}
        className={`${btnBase} ${tab === 'canvas' ? surfaceActiveCls : inactiveCls}`}
      >
        <LayoutGrid className="h-3.5 w-3.5 shrink-0" /> Spatial Board
      </button>
      <button
        onClick={() => onTabChange('refs')}
        className={`${btnBase} ${tab === 'refs' ? surfaceActiveCls : inactiveCls}`}
      >
        <FileText className="h-3.5 w-3.5 shrink-0" /> References ({refsTotal})
      </button>
      <button
        onClick={() => onTabChange('assets')}
        className={`${btnBase} ${tab === 'assets' ? surfaceActiveCls : inactiveCls}`}
      >
        <Database className="h-3.5 w-3.5 shrink-0" /> Assets ({linkedAssetsCount})
      </button>
      {(activeViewsCount > 0 || tab === 'views') && (
        <button
          onClick={() => onTabChange('views')}
          className={`${btnBase} ${tab === 'views' ? surfaceActiveCls : inactiveCls}`}
        >
          <BarChart3 className="h-3.5 w-3.5 shrink-0" /> Views ({activeViewsCount})
        </button>
      )}
    </div>
  );
}

function WorkstreamStatusActions({
  detail,
  tab,
  editing,
  openTodosCount,
  onTogglePin,
  onSetStatus,
  onRequestConfirmMarkDone,
  onBeginEdit,
}: {
  detail: Workstream;
  tab: WorkstreamTabMode;
  editing: boolean;
  openTodosCount: number;
  onTogglePin: () => void;
  onSetStatus: (nextStatus: 'active' | 'done', todoCascade?: 'none' | 'complete' | 'cancel') => void;
  onRequestConfirmMarkDone: () => void;
  onBeginEdit: () => void;
}) {
  return (
    <>
      {!detail.parent_workstream_id && (
        <button
          type="button"
          onClick={onTogglePin}
          title={
            detail.pinned
              ? 'Pinned as standing active stream — click to unpin'
              : 'Pin as standing active stream (stays active until unpinned)'
          }
          className={`inline-flex items-center gap-1.5 rounded-xl border px-3 py-1.5 text-xs font-medium transition ${
            detail.pinned
              ? 'border-amber-500/45 bg-amber-500/15 text-amber-800 hover:bg-amber-500/25 dark:text-amber-300'
              : 'border-[var(--border-hairline)] bg-[var(--bg-surface)] text-[var(--ink-secondary)] hover:border-amber-500/50 hover:text-amber-700'
          }`}
        >
          <Pin className="h-3.5 w-3.5" /> {detail.pinned ? 'Pinned' : 'Pin'}
        </button>
      )}

      {isClosedWsStatus(detail.status) ? (
        <button
          type="button"
          onClick={() => onSetStatus('active', 'none')}
          className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium hover:border-indigo-400 hover:text-indigo-600"
        >
          <RotateCcw className="h-3.5 w-3.5" /> Reopen
        </button>
      ) : (
        <>
          {detail.status === 'planned' && (
            <button
              type="button"
              onClick={() => onSetStatus('active', 'none')}
              className="inline-flex items-center gap-1.5 rounded-xl border border-violet-500/40 bg-violet-500/10 px-3 py-1.5 text-xs font-medium text-violet-700 hover:bg-violet-500/20 dark:text-violet-300"
            >
              <Play className="h-3.5 w-3.5" /> Start
            </button>
          )}
          <button
            type="button"
            disabled={Boolean(detail.pinned)}
            title={detail.pinned ? 'Unpin first to mark done' : undefined}
            onClick={() => {
              if (openTodosCount > 0) onRequestConfirmMarkDone();
              else onSetStatus('done', 'none');
            }}
            className={`inline-flex items-center gap-1.5 rounded-xl border px-3 py-1.5 text-xs font-medium ${
              detail.pinned
                ? 'cursor-not-allowed border-[var(--border-hairline)] bg-[var(--bg-subtle)] text-[var(--ink-muted)] opacity-55'
                : 'border-emerald-500/40 bg-emerald-500/10 text-emerald-700 hover:bg-emerald-500/20 dark:text-emerald-300'
            }`}
          >
            <CheckCircle2 className="h-3.5 w-3.5" /> Mark Done
          </button>
        </>
      )}

      {tab === 'overview' && !editing && (
        <button
          onClick={onBeginEdit}
          className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium hover:bg-[var(--bg-subtle)]"
        >
          <Edit3 className="h-3.5 w-3.5" /> Edit Doc
        </button>
      )}
    </>
  );
}

interface WorkstreamDetailHeaderProps {
  detail: Workstream;
  parentWorkstream: WorkstreamParentRef | null;
  upstreamDeps: WorkstreamUpstreamDep[];
  downstreamDeps: WorkstreamDownstreamDep[];
  subDag: WorkstreamSubDag | null;
  refsTotal: number;
  linkedAssetsCount: number;
  activeViewsCount: number;
  openTodosCount: number;
  tab: WorkstreamTabMode;
  editing: boolean;
  confirmMarkDone: boolean;
  onBackMobile: () => void;
  onOpenWorkstream: (slug: string) => void;
  onTabChange: (tab: WorkstreamTabMode) => void;
  onTogglePin: () => void;
  onSetStatus: (nextStatus: 'active' | 'done', todoCascade?: 'none' | 'complete' | 'cancel') => void;
  onSetConfirmMarkDone: (open: boolean) => void;
  onBeginEdit: () => void;
}

export function WorkstreamDetailHeader({
  detail,
  parentWorkstream,
  upstreamDeps,
  downstreamDeps,
  subDag,
  refsTotal,
  linkedAssetsCount,
  activeViewsCount,
  openTodosCount,
  tab,
  editing,
  confirmMarkDone,
  onBackMobile,
  onOpenWorkstream,
  onTabChange,
  onTogglePin,
  onSetStatus,
  onSetConfirmMarkDone,
  onBeginEdit,
}: WorkstreamDetailHeaderProps) {
  return (
    <>
      <div className="flex flex-wrap items-center justify-between gap-2.5 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3.5 py-2.5 sm:gap-3 sm:px-5 sm:py-3">
        <div className="min-w-0 flex-1 sm:min-w-[320px]">
          <div className="flex flex-wrap items-center gap-1.5 sm:gap-2">
            <button
              type="button"
              aria-label="Back to workstreams list"
              onClick={onBackMobile}
              className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1 text-xs font-medium text-[var(--ink-secondary)] md:hidden"
            >
              <ArrowLeft className="h-3.5 w-3.5" /> All
            </button>
            <FolderKanban className="h-4 w-4 shrink-0 text-emerald-500" />
            <h1 className="truncate text-base font-bold tracking-tight">{detail.title}</h1>
            <span className="font-mono-code max-w-full truncate rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[11px] text-[var(--ink-muted)]">
              {detail.slug}
            </span>
            <span
              className={`shrink-0 rounded-full px-2 py-0.5 text-[10px] font-semibold ${
                isClosedWsStatus(detail.status)
                  ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                  : detail.status === 'blocked'
                    ? 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
                    : detail.status === 'planned'
                      ? 'bg-violet-500/15 text-violet-700 dark:text-violet-300'
                      : 'bg-indigo-500/12 text-indigo-700 dark:text-indigo-300'
              }`}
            >
              {isClosedWsStatus(detail.status)
                ? detail.status === 'archived'
                  ? 'Archived'
                  : 'Done'
                : detail.status === 'blocked'
                  ? 'Blocked'
                  : detail.status === 'planned'
                    ? 'Planned'
                    : 'Active'}
            </span>
            <span
              title={formatUpdatedMeta(detail.updated_at).full}
              className="inline-flex shrink-0 items-center gap-1 rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] font-medium text-[var(--ink-muted)]"
            >
              <Clock className="h-3 w-3 shrink-0" />
              {formatUpdatedMeta(detail.updated_at).short}
            </span>
          </div>
          <WorkstreamRoadmapLinks
            parentWorkstream={parentWorkstream}
            upstreamDeps={upstreamDeps}
            downstreamDeps={downstreamDeps}
            onOpenWorkstream={onOpenWorkstream}
          />
          {detail.goal && (
            <p className="mt-0.5 line-clamp-1 text-xs text-[var(--ink-secondary)]">{detail.goal}</p>
          )}
        </div>

        <div className="flex max-w-full flex-wrap items-center gap-2">
          <WorkstreamTabBar
            tab={tab}
            onTabChange={onTabChange}
            subDag={subDag}
            refsTotal={refsTotal}
            linkedAssetsCount={linkedAssetsCount}
            activeViewsCount={activeViewsCount}
          />
          <WorkstreamStatusActions
            detail={detail}
            tab={tab}
            editing={editing}
            openTodosCount={openTodosCount}
            onTogglePin={onTogglePin}
            onSetStatus={onSetStatus}
            onRequestConfirmMarkDone={() => onSetConfirmMarkDone(true)}
            onBeginEdit={onBeginEdit}
          />
        </div>
      </div>

      {confirmMarkDone && !isClosedWsStatus(detail.status) && (
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-amber-500/30 bg-amber-500/10 px-5 py-2.5 text-xs">
          <span className="font-medium text-amber-900 dark:text-amber-200">
            {openTodosCount} open todo(s) unfinished in this workstream — complete, cancel, or keep them?
          </span>
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              onClick={() => onSetStatus('done', 'complete')}
              className="rounded-lg bg-emerald-600 px-3 py-1 font-medium text-white hover:bg-emerald-500"
            >
              Done + Complete Todos
            </button>
            <button
              type="button"
              onClick={() => onSetStatus('done', 'cancel')}
              className="rounded-lg border border-amber-500/50 bg-[var(--bg-surface)] px-3 py-1 font-medium text-amber-800 hover:border-amber-500 dark:text-amber-200"
            >
              Done + Cancel Todos
            </button>
            <button
              type="button"
              onClick={() => onSetStatus('done', 'none')}
              className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1 font-medium text-[var(--ink-primary)] hover:border-emerald-500"
            >
              Done Only
            </button>
            <button
              type="button"
              onClick={() => onSetConfirmMarkDone(false)}
              className="rounded-lg px-2.5 py-1 text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]"
            >
              Keep Active
            </button>
          </div>
        </div>
      )}
    </>
  );
}
