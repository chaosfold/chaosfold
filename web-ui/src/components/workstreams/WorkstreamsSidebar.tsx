import { ChevronDown, ChevronRight, GitBranch, Pin, Search } from 'lucide-react';
import { formatUpdatedMeta } from '../../lib/api';
import type { GuardedCopyState } from '../useGuardedCopy';
import { isClosedWsStatus, type SidebarWorkstreamRow } from '../../lib/workstreamDag';
import { WorkstreamsAgentOnboardingCard } from '../WorkstreamsAgentOnboardingCard';
import type { WorkstreamStatusFilter } from './workstreamModel';

interface SidebarWorkstreamItemProps {
  group: SidebarWorkstreamRow;
  selectedSlug: string | null;
  expandedParents: Record<string, boolean>;
  onSelectParent: (slug: string) => void;
  onToggleExpandParent: (id: string, nextExpanded: boolean) => void;
  onOpenSubWorkstream: (slug: string) => void;
}

function SidebarWorkstreamItem({
  group: { workstream: w, children, parentSlug },
  selectedSlug,
  expandedParents,
  onSelectParent,
  onToggleExpandParent,
  onOpenSubWorkstream,
}: SidebarWorkstreamItemProps) {
  const active = w.slug === selectedSlug;
  const hasSelectedChild = children.some((c) => c.slug === selectedSlug);
  const childrenExpanded = expandedParents[w.id] ?? hasSelectedChild;

  return (
    <div className="space-y-1">
      <button
        onClick={() => onSelectParent(w.slug)}
        className={`w-full rounded-xl p-2.5 text-left transition ${
          active
            ? 'border border-indigo-500/35 bg-indigo-500/12'
            : 'border border-transparent hover:bg-[var(--bg-canvas)]'
        }`}
      >
        <div className="flex items-center justify-between gap-2">
          <span className="truncate text-xs font-semibold">{w.title}</span>
          <span
            title={formatUpdatedMeta(w.updated_at).full}
            className="shrink-0 text-[10px] text-[var(--ink-muted)]"
          >
            {formatUpdatedMeta(w.updated_at).short}
          </span>
        </div>
        <p className="mt-0.5 line-clamp-2 text-[11px] text-[var(--ink-secondary)]">
          {w.goal || w.slug}
        </p>
        <div className="mt-1.5 flex flex-wrap items-center gap-1.5 text-[10px] text-[var(--ink-muted)]">
          {w.pinned && (
            <span className="inline-flex items-center gap-0.5 rounded bg-amber-500/15 px-1.5 py-0.5 font-medium text-amber-700 dark:text-amber-300">
              <Pin className="h-2.5 w-2.5" /> pinned
            </span>
          )}
          {parentSlug && (
            <span className="font-mono-code rounded bg-indigo-500/10 px-1.5 py-0.5 text-indigo-700 dark:text-indigo-300">
              ↑ {parentSlug}
            </span>
          )}
          {isClosedWsStatus(w.status) && (
            <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 text-emerald-700 dark:text-emerald-300">
              {w.status === 'archived' ? 'archived' : 'done'}
            </span>
          )}
          {w.status === 'blocked' && (
            <span className="rounded bg-rose-500/15 px-1.5 py-0.5 text-rose-700 dark:text-rose-300">
              blocked
            </span>
          )}
          {w.status === 'planned' && (
            <span className="rounded bg-violet-500/15 px-1.5 py-0.5 text-violet-700 dark:text-violet-300">
              planned
            </span>
          )}
          <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5">{w.refs_count} refs</span>
          {w.has_canvas && (
            <span className="rounded bg-indigo-500/12 px-1.5 py-0.5 text-indigo-700 dark:text-indigo-300">
              board
            </span>
          )}
          {w.open_todos_count > 0 && (
            <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-amber-700 dark:text-amber-300">
              {w.open_todos_count} todo
            </span>
          )}
          {(w.cautions_count ?? 0) > 0 && (
            <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-amber-800 dark:text-amber-300">
              {w.cautions_count} caution
            </span>
          )}
        </div>
      </button>
      {children.length > 0 && (
        <div className="pl-2.5">
          <button
            type="button"
            aria-expanded={childrenExpanded}
            aria-label={`Toggle sub-workstreams for ${w.title}`}
            onClick={() => onToggleExpandParent(w.id, !childrenExpanded)}
            className="flex w-full items-center justify-between gap-1.5 rounded-lg px-2 py-1 text-[10px] font-medium text-[var(--ink-secondary)] hover:bg-[var(--bg-canvas)] hover:text-indigo-600"
          >
            <span className="inline-flex items-center gap-1">
              {childrenExpanded ? <ChevronDown className="h-3 w-3" /> : <ChevronRight className="h-3 w-3" />}
              <GitBranch className="h-3 w-3 text-indigo-500" />
              {children.length} sub-streams
            </span>
            <span className="tabular-nums text-[9px] text-[var(--ink-muted)]">
              {w.active_children_count ?? 0} run · {w.ready_children_count ?? 0} ready ·{' '}
              {w.done_children_count ?? 0} done
            </span>
          </button>
          {childrenExpanded && (
            <div className="mt-0.5 space-y-0.5 border-l border-[var(--border-hairline)] pl-2">
              {children.map((child) => {
                const childActive = child.slug === selectedSlug;
                return (
                  <button
                    key={child.id}
                    type="button"
                    onClick={() => onOpenSubWorkstream(child.slug)}
                    className={`w-full rounded-lg px-2 py-1.5 text-left transition ${
                      childActive
                        ? 'border border-indigo-500/35 bg-indigo-500/12'
                        : 'border border-transparent hover:bg-[var(--bg-canvas)]'
                    }`}
                  >
                    <div className="flex items-center justify-between gap-1.5">
                      <span className="truncate text-[11px] font-medium">{child.title}</span>
                      <span
                        className={`shrink-0 rounded px-1 py-0.5 text-[9px] font-semibold ${
                          isClosedWsStatus(child.status)
                            ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                            : child.status === 'blocked'
                              ? 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
                              : child.status === 'planned'
                                ? 'bg-violet-500/15 text-violet-700 dark:text-violet-300'
                                : 'bg-indigo-500/12 text-indigo-700 dark:text-indigo-300'
                        }`}
                      >
                        {isClosedWsStatus(child.status)
                          ? 'done'
                          : child.status === 'blocked'
                            ? 'blocked'
                            : child.status === 'planned'
                              ? 'planned'
                              : 'active'}
                      </span>
                    </div>
                    <div className="mt-0.5 flex items-center justify-between gap-1 text-[9px] text-[var(--ink-muted)]">
                      <span className="truncate font-mono-code">{child.slug}</span>
                      <span title={formatUpdatedMeta(child.updated_at).full}>
                        {formatUpdatedMeta(child.updated_at).short}
                      </span>
                    </div>
                  </button>
                );
              })}
            </div>
          )}
        </div>
      )}
    </div>
  );
}

interface WorkstreamsSidebarProps {
  mobileShowDetail: boolean;
  sidebarGroups: SidebarWorkstreamRow[];
  selectedSlug: string | null;
  search: string;
  onSearchChange: (value: string) => void;
  wsStatusFilter: WorkstreamStatusFilter;
  onStatusFilterChange: (value: WorkstreamStatusFilter) => void;
  sortBy: 'recent' | 'refs';
  onSortByChange: (value: 'recent' | 'refs') => void;
  expandedParents: Record<string, boolean>;
  onToggleExpandParent: (id: string, nextExpanded: boolean) => void;
  onSelectParent: (slug: string) => void;
  onOpenSubWorkstream: (slug: string) => void;
  listLoaded?: boolean;
  totalWorkstreamsCount?: number;
  scopeGen?: number;
  showInstallHint?: boolean;
  onboardingCopy?: GuardedCopyState;
  listError?: string | null;
  retryingList?: boolean;
  onRetryList?: () => void;
}

export function WorkstreamsSidebar({
  mobileShowDetail,
  sidebarGroups,
  selectedSlug,
  search,
  onSearchChange,
  wsStatusFilter,
  onStatusFilterChange,
  sortBy,
  onSortByChange,
  expandedParents,
  onToggleExpandParent,
  onSelectParent,
  onOpenSubWorkstream,
  listLoaded = true,
  totalWorkstreamsCount = sidebarGroups.length,
  scopeGen = 0,
  showInstallHint = false,
  onboardingCopy,
  listError = null,
  retryingList = false,
  onRetryList,
}: WorkstreamsSidebarProps) {
  return (
    <aside
      className={`${
        mobileShowDetail ? 'hidden md:flex' : 'flex'
      } w-full shrink-0 flex-col border-r border-[var(--border-hairline)] bg-[var(--bg-surface)] md:w-76`}
    >
      <div className="space-y-2 border-b border-[var(--border-hairline)] p-3">
        <div className="flex items-center justify-between">
          <span className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
            Workstreams ({sidebarGroups.length})
          </span>
        </div>
        <div className="relative">
          <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
          <input
            value={search}
            onChange={(e) => onSearchChange(e.target.value)}
            placeholder="Filter workstreams…"
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs"
          />
        </div>
        <select
          aria-label="Filter workstreams by status"
          value={wsStatusFilter}
          onChange={(e) => onStatusFilterChange(e.target.value as WorkstreamStatusFilter)}
          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[11px]"
        >
          <option value="active">Status: Active</option>
          <option value="done">Status: Done</option>
          <option value="all">Status: All</option>
        </select>
        <div className="flex gap-1 text-[11px]">
          <button
            onClick={() => onSortByChange('recent')}
            className={`flex-1 rounded-md py-1 ${
              sortBy === 'recent'
                ? 'bg-[var(--bg-subtle)] font-medium'
                : 'text-[var(--ink-muted)] hover:bg-[var(--bg-canvas)]'
            }`}
          >
            Recently updated
          </button>
          <button
            onClick={() => onSortByChange('refs')}
            className={`flex-1 rounded-md py-1 ${
              sortBy === 'refs'
                ? 'bg-[var(--bg-subtle)] font-medium'
                : 'text-[var(--ink-muted)] hover:bg-[var(--bg-canvas)]'
            }`}
          >
            Most references
          </button>
        </div>
      </div>

      <div className="flex-1 space-y-1 overflow-y-auto p-2">
        {listError && (
          <div
            role="alert"
            className="mb-2 flex items-center justify-between gap-2 rounded-lg border border-rose-500/35 bg-rose-500/10 px-2.5 py-2 text-[11px] text-rose-700 dark:text-rose-300"
          >
            <span>{listError}</span>
            {onRetryList && (
              <button
                type="button"
                disabled={retryingList}
                onClick={onRetryList}
                className="shrink-0 rounded border border-rose-500/40 bg-[var(--bg-surface)] px-2 py-0.5 text-[10px] font-medium disabled:cursor-not-allowed disabled:opacity-50"
              >
                {retryingList ? 'Retrying…' : 'Retry'}
              </button>
            )}
          </div>
        )}
        {sidebarGroups.length === 0 && !listError ? (
          <div className="px-2 py-4 text-center text-[11px] text-[var(--ink-muted)]">
            {!listLoaded || retryingList ? (
              'Loading workstreams…'
            ) : totalWorkstreamsCount === 0 ? (
              <>
                <span className="hidden md:inline">No workstreams yet.</span>
                <div className="md:hidden">
                  <WorkstreamsAgentOnboardingCard
                    scopeGen={scopeGen}
                    showInstallHint={showInstallHint}
                    copyState={onboardingCopy}
                  />
                </div>
              </>
            ) : (
              'No workstreams match this filter.'
            )}
          </div>
        ) : (
          sidebarGroups.map((group) => (
            <SidebarWorkstreamItem
              key={group.workstream.id}
              group={group}
              selectedSlug={selectedSlug}
              expandedParents={expandedParents}
              onSelectParent={onSelectParent}
              onToggleExpandParent={onToggleExpandParent}
              onOpenSubWorkstream={onOpenSubWorkstream}
            />
          ))
        )}
      </div>
    </aside>
  );
}
