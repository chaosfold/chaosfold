import { AlertTriangle, Clock, Eye, GitBranch, Search, Sparkles } from 'lucide-react';
import { formatShortDate } from '../../lib/api';
import { domainColor } from '../../lib/searchSuggestions';
import type { GraphOverviewNode, GraphOverviewResponse } from '../../types';
import { RECENT_PAGE_SIZE, type RecentBucketLabel, type RecentLayerFilter } from './studioGraph';

interface RecentToolbarProps {
  overview: GraphOverviewResponse | null;
  recentSort: 'updated' | 'recalled';
  recentDomain: string;
  recentLayer: RecentLayerFilter;
  recentStatus: 'active' | 'superseded' | 'all';
  recentSearch: string;
  recentShowAll: boolean;
  filteredCount: number;
  onSortChange: (sort: 'updated' | 'recalled') => void;
  onDomainChange: (dom: string) => void;
  onLayerChange: (layer: RecentLayerFilter) => void;
  onStatusChange: (status: 'active' | 'superseded' | 'all') => void;
  onSearchChange: (q: string) => void;
}

function RecentToolbar({
  overview,
  recentSort,
  recentDomain,
  recentLayer,
  recentStatus,
  recentSearch,
  recentShowAll,
  filteredCount,
  onSortChange,
  onDomainChange,
  onLayerChange,
  onStatusChange,
  onSearchChange,
}: RecentToolbarProps) {
  return (
    <div className="space-y-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
      <div className="flex flex-wrap items-center justify-between gap-2.5">
        <div className="inline-flex items-center gap-1 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-1 text-xs">
          <button
            onClick={() => onSortChange('updated')}
            className={`rounded-lg px-2.5 py-1 font-medium transition ${
              recentSort === 'updated'
                ? 'bg-indigo-600 text-white'
                : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
            }`}
          >
            Updated (Newest)
          </button>
          <button
            onClick={() => onSortChange('recalled')}
            className={`rounded-lg px-2.5 py-1 font-medium transition ${
              recentSort === 'recalled'
                ? 'bg-indigo-600 text-white'
                : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
            }`}
          >
            Recalled (Cited)
          </button>
        </div>

        <div className="flex flex-wrap items-center gap-2 text-xs">
          <select
            aria-label="Filter recent memories by layer"
            value={recentLayer}
            onChange={(e) => onLayerChange(e.target.value as typeof recentLayer)}
            className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
          >
            <option value="all">Layer: All</option>
            <option value="abstract">Layer: abstract</option>
            <option value="detailed">Layer: detailed</option>
            <option value="procedural">Layer: procedural</option>
            <option value="summary">Layer: summary</option>
          </select>

          <select
            aria-label="Filter recent memories by status"
            value={recentStatus}
            onChange={(e) => onStatusChange(e.target.value as typeof recentStatus)}
            className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
          >
            <option value="active">Status: Active</option>
            <option value="superseded">Status: Superseded</option>
            <option value="all">Status: All</option>
          </select>

          <div className="relative min-w-[220px]">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
            <input
              value={recentSearch}
              onChange={(e) => onSearchChange(e.target.value)}
              placeholder="Filter recent memories by key, title, or summary…"
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs"
            />
          </div>
        </div>
      </div>

      <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
        <div className="flex flex-wrap items-center gap-1.5">
          <button
            onClick={() => onDomainChange('all')}
            className={`rounded-full px-2.5 py-0.5 font-medium ${
              recentDomain === 'all'
                ? 'bg-[var(--ink-primary)] text-[var(--bg-surface)]'
                : 'bg-[var(--bg-subtle)]'
            }`}
          >
            All ({overview?.nodes.length ?? 0})
          </button>
          {Object.entries(overview?.domain_counts ?? {})
            .sort((a, b) => b[1] - a[1])
            .map(([dom, cnt]) => (
              <button
                key={dom}
                onClick={() => onDomainChange(dom)}
                className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 font-medium ${
                  recentDomain === dom
                    ? 'bg-[var(--ink-primary)] text-[var(--bg-surface)]'
                    : 'bg-[var(--bg-subtle)] hover:opacity-80'
                }`}
              >
                <span className="h-2 w-2 rounded-full" style={{ background: domainColor(dom) }} />
                {dom} ({cnt})
              </button>
            ))}
        </div>
        <span className="font-mono-code text-[11px] text-[var(--ink-muted)]">
          Showing {Math.min(filteredCount, recentShowAll ? filteredCount : RECENT_PAGE_SIZE)} of{' '}
          {filteredCount}
        </span>
      </div>
    </div>
  );
}

function RecentNodeCard({
  node: n,
  onWalkNode,
  onOpenMemory,
}: {
  node: GraphOverviewNode;
  onWalkNode: (key: string) => void;
  onOpenMemory: (key: string) => void;
}) {
  const actScore = n.activation_score ?? 0;
  const citeDays = n.citation_days ?? 0;
  const updDate = n.last_updated_at ? n.last_updated_at.slice(0, 10) : '';

  return (
    <div
      data-recent-key={n.key}
      className="flex flex-col justify-between rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 transition hover:border-indigo-400/60 hover:shadow-sm"
    >
      <div>
        <div className="flex flex-wrap items-center justify-between gap-1.5 text-[11px]">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="inline-flex items-center gap-1 rounded-full bg-indigo-500/10 px-2 py-0.5 font-medium text-indigo-700 dark:text-indigo-300">
              <Clock className="h-3 w-3" />
              Updated {formatShortDate(n.last_updated_at)}
              {updDate ? ` · ${updDate}` : ''}
            </span>
            {n.last_touched_at && (
              <span className="rounded-full bg-emerald-500/10 px-2 py-0.5 text-[10px] font-medium text-emerald-700 dark:text-emerald-300">
                Recalled {formatShortDate(n.last_touched_at)}
              </span>
            )}
          </div>
          <span className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] text-[var(--ink-muted)]">
            {n.layer} · {n.freshness_profile}
          </span>
        </div>

        <div className="mt-2 flex flex-wrap items-center gap-1.5 text-[11px]">
          <span className="font-mono-code rounded bg-[var(--bg-subtle)] px-2 py-0.5 text-[var(--ink-secondary)]">
            {n.key}
          </span>
          <span className="inline-flex items-center gap-1 rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] text-[var(--ink-secondary)]">
            <span className="h-1.5 w-1.5 rounded-full" style={{ background: domainColor(n.domain) }} />
            {n.domain}
          </span>
          {n.is_init && (
            <span className="inline-flex items-center gap-0.5 rounded-full bg-indigo-500/15 px-2 py-0.5 text-[10px] font-medium text-indigo-700 dark:text-indigo-300">
              <Sparkles className="h-2.5 w-2.5" /> root
            </span>
          )}
          {actScore > 0 && (
            <span className="font-mono-code rounded-full bg-amber-500/12 px-2 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
              act:{actScore.toFixed(2)} · {citeDays}d
            </span>
          )}
          {n.status === 'active' && n.reachable_from_init === false && (
            <span className="inline-flex items-center gap-0.5 rounded-full bg-amber-500/15 px-2 py-0.5 text-[10px] font-medium text-amber-800 dark:text-amber-300">
              <AlertTriangle className="h-2.5 w-2.5" /> island
            </span>
          )}
          {n.superseded_by && n.superseded_by.length > 0 && (
            <span className="font-mono-code rounded-full bg-rose-500/15 px-2 py-0.5 text-[10px] font-medium text-rose-700 dark:text-rose-300">
              superseded → {n.superseded_by[0]}
            </span>
          )}
        </div>

        <h3 className="mt-2 text-sm font-semibold leading-snug">{n.title}</h3>
        <p className="mt-1 line-clamp-2 text-xs leading-relaxed text-[var(--ink-secondary)]">
          {n.description}
        </p>
      </div>

      <div className="mt-3 flex items-center justify-between border-t border-[var(--border-hairline)]/70 pt-2.5 text-xs">
        <span className="text-[11px] text-[var(--ink-muted)]">
          {n.load_next_count} load_next · {n.related_count} related
          {n.linked_skills_count > 0 ? ` · ${n.linked_skills_count} skills` : ''}
          {n.linked_assets_count > 0 ? ` · ${n.linked_assets_count} assets` : ''}
        </span>
        <div className="flex items-center gap-1.5">
          <button
            onClick={() => onWalkNode(n.key)}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[11px] font-medium hover:border-indigo-400"
          >
            <GitBranch className="h-3 w-3" /> Walk
          </button>
          <button
            onClick={() => onOpenMemory(n.key)}
            className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-indigo-500"
          >
            <Eye className="h-3 w-3" /> Inspect
          </button>
        </div>
      </div>
    </div>
  );
}

interface RecentUpdatesPanelProps {
  overview: GraphOverviewResponse | null;
  overviewError?: string | null;
  onRetryOverview?: () => void;
  recentSort: 'updated' | 'recalled';
  recentDomain: string;
  recentLayer: RecentLayerFilter;
  recentStatus: 'active' | 'superseded' | 'all';
  recentSearch: string;
  recentShowAll: boolean;
  recentFiltered: GraphOverviewNode[];
  recentBuckets: { label: RecentBucketLabel; items: GraphOverviewNode[] }[];
  onSortChange: (sort: 'updated' | 'recalled') => void;
  onDomainChange: (dom: string) => void;
  onLayerChange: (layer: RecentLayerFilter) => void;
  onStatusChange: (status: 'active' | 'superseded' | 'all') => void;
  onSearchChange: (q: string) => void;
  onShowAll: () => void;
  onWalkNode: (key: string) => void;
  onOpenMemory: (key: string) => void;
}

export function RecentUpdatesPanel(props: RecentUpdatesPanelProps) {
  return (
    <div className="flex-1 overflow-y-auto p-6">
      <div className="mx-auto max-w-6xl space-y-4">
        <RecentToolbar
          overview={props.overview}
          recentSort={props.recentSort}
          recentDomain={props.recentDomain}
          recentLayer={props.recentLayer}
          recentStatus={props.recentStatus}
          recentSearch={props.recentSearch}
          recentShowAll={props.recentShowAll}
          filteredCount={props.recentFiltered.length}
          onSortChange={props.onSortChange}
          onDomainChange={props.onDomainChange}
          onLayerChange={props.onLayerChange}
          onStatusChange={props.onStatusChange}
          onSearchChange={props.onSearchChange}
        />

        {!props.overview && props.overviewError ? (
          <div
            role="alert"
            className="flex items-center justify-between gap-3 rounded-2xl border border-rose-500/35 bg-rose-500/10 px-4 py-3 text-xs text-rose-700 dark:text-rose-300"
          >
            <span>{props.overviewError}</span>
            {props.onRetryOverview && (
              <button
                type="button"
                onClick={props.onRetryOverview}
                className="rounded-md border border-rose-500/40 bg-[var(--bg-surface)] px-2.5 py-1 font-medium hover:bg-rose-500/15"
              >
                Retry
              </button>
            )}
          </div>
        ) : !props.overview ? (
          <div className="py-12 text-center text-sm text-[var(--ink-muted)]">
            Loading memory timeline…
          </div>
        ) : props.recentFiltered.length === 0 ? (
          <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] py-12 text-center text-xs text-[var(--ink-muted)]">
            No memories match the current recent filters.
          </div>
        ) : (
          <div className="space-y-5">
            {props.recentBuckets.map((bucket) => (
              <div key={bucket.label} className="space-y-2.5">
                <div className="flex items-center gap-2 px-1">
                  <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
                    {bucket.label}
                  </h2>
                  <span className="font-mono-code rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] text-[var(--ink-muted)]">
                    {bucket.items.length}
                  </span>
                </div>
                <div className="grid gap-3 md:grid-cols-2">
                  {bucket.items.map((n) => (
                    <RecentNodeCard
                      key={n.key}
                      node={n}
                      onWalkNode={props.onWalkNode}
                      onOpenMemory={props.onOpenMemory}
                    />
                  ))}
                </div>
              </div>
            ))}

            {!props.recentShowAll && props.recentFiltered.length > RECENT_PAGE_SIZE && (
              <div className="flex justify-center pt-1">
                <button
                  onClick={props.onShowAll}
                  className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-4 py-2 text-xs font-medium hover:border-indigo-400"
                >
                  Show all ({props.recentFiltered.length})
                </button>
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
