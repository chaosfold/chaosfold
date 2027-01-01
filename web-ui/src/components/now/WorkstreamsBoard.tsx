import { FolderKanban, Search } from 'lucide-react';
import type { WorkstreamSummary } from '../../types';
import { WorkstreamsAgentOnboardingCard } from '../WorkstreamsAgentOnboardingCard';
import type { WsFilterMode } from './nowSelectors';
import { WorkstreamCard } from './WorkstreamCard';

const WS_FILTERS: readonly WsFilterMode[] = ['active', 'blocked', 'done', 'all'];

export function WorkstreamsBoard({
  scopeGen = 0,
  loaded = false,
  showInstallHint = false,
  totalWorkstreamsCount,
  loadFailed = false,
  filteredWorkstreams,
  wsFilter,
  wsQuery,
  confirmDoneSlug,
  onSelectWsFilter,
  onChangeWsQuery,
  onViewAllWorkstreams,
  onOpenWorkstream,
  onTogglePin,
  onCommitStatus,
  onRequestMarkDone,
  onDismissConfirmDone,
}: {
  scopeGen?: number;
  loaded?: boolean;
  showInstallHint?: boolean;
  totalWorkstreamsCount: number;
  loadFailed?: boolean;
  filteredWorkstreams: WorkstreamSummary[];
  wsFilter: WsFilterMode;
  wsQuery: string;
  confirmDoneSlug: string | null;
  onSelectWsFilter: (filter: WsFilterMode) => void;
  onChangeWsQuery: (query: string) => void;
  onViewAllWorkstreams: () => void;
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
  return (
    <section className="flex min-h-0 flex-col rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 lg:col-span-7">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <FolderKanban className="h-4 w-4 text-emerald-600 dark:text-emerald-400" />
          <h2 className="text-sm font-semibold">Workstreams &amp; Progress</h2>
        </div>
        <div className="flex items-center gap-2">
          <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[11px]">
            {WS_FILTERS.map((f) => (
              <button
                key={f}
                type="button"
                onClick={() => onSelectWsFilter(f)}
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
            type="button"
            onClick={onViewAllWorkstreams}
            className="text-xs font-medium text-indigo-600 hover:underline dark:text-indigo-400"
          >
            {loadFailed || !loaded ? 'View all — →' : `View all ${totalWorkstreamsCount} →`}
          </button>
        </div>
      </div>

      <div className="relative mt-3">
        <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
        <input
          value={wsQuery}
          onChange={(e) => onChangeWsQuery(e.target.value)}
          placeholder="Filter workstreams by title, slug, or next step…"
          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-3 text-xs"
        />
      </div>

      <div
        className={`mt-3 max-h-[600px] min-h-0 flex-1 overflow-y-auto pb-1 pr-1 lg:max-h-none ${
          filteredWorkstreams.length === 0 ? 'flex flex-col' : 'space-y-2.5'
        }`}
      >
        {filteredWorkstreams.length === 0 ? (
          <div className="my-auto">
            {loadFailed ? (
              <div className="rounded-xl border border-dashed border-[var(--border-hairline)] px-4 py-10 text-center text-xs text-[var(--ink-muted)]">
                Unable to load workstreams.
              </div>
            ) : !loaded ? (
              <div className="rounded-xl border border-dashed border-[var(--border-hairline)] px-4 py-10 text-center text-xs text-[var(--ink-muted)]">
                Loading workstreams…
              </div>
            ) : totalWorkstreamsCount === 0 ? (
              <WorkstreamsAgentOnboardingCard scopeGen={scopeGen} showInstallHint={showInstallHint} />
            ) : (
              <div className="rounded-xl border border-dashed border-[var(--border-hairline)] px-4 py-10 text-center text-xs text-[var(--ink-muted)]">
                No workstreams match this filter.
              </div>
            )}
          </div>
        ) : (
          filteredWorkstreams.map((ws) => (
            <WorkstreamCard
              key={ws.id}
              ws={ws}
              confirmDoneSlug={confirmDoneSlug}
              onOpenWorkstream={onOpenWorkstream}
              onTogglePin={onTogglePin}
              onCommitStatus={onCommitStatus}
              onRequestMarkDone={onRequestMarkDone}
              onDismissConfirmDone={onDismissConfirmDone}
            />
          ))
        )}
      </div>
    </section>
  );
}
