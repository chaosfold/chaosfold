import { FolderKanban } from 'lucide-react';
import type { DailyDetailResponse, DailyEventItem } from '../../types';
import { SOURCE_BADGE, SOURCE_LABELS } from './dailyActivity';

export function DailyWorkstreamGroupsSection({
  groups,
  onOpenWorkstream,
}: {
  groups: DailyDetailResponse['workstream_groups'];
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
}) {
  return (
    <section className="space-y-2.5">
      <div className="flex items-center gap-2 text-xs font-semibold text-[var(--ink-secondary)]">
        <FolderKanban className="h-4 w-4 text-emerald-600 dark:text-emerald-400" />
        <span>Progress by Workstream ({groups.length})</span>
      </div>
      <div className="grid gap-3 md:grid-cols-2">
        {groups.map((grp) => (
          <div
            key={grp.workstream_id}
            className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3.5"
          >
            <div className="flex items-center justify-between gap-2">
              <button
                onClick={() => onOpenWorkstream(grp.workstream_slug, 'overview')}
                className="truncate text-left text-xs font-semibold text-indigo-600 hover:underline dark:text-indigo-400"
              >
                {grp.workstream_title}
              </button>
              <span className="shrink-0 rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] text-[var(--ink-muted)]">
                {grp.item_count} item{grp.item_count > 1 ? 's' : ''}
              </span>
            </div>
            <div className="mt-2 space-y-1.5">
              {grp.items.slice(0, 5).map((item) => (
                <div key={item.id} className="flex items-start gap-2 text-[11px]">
                  <span className="font-mono-code shrink-0 text-[10px] text-[var(--ink-muted)]">
                    {item.local_time}
                  </span>
                  <span
                    className={`shrink-0 rounded px-1.5 py-0.2 text-[10px] font-medium ${
                      SOURCE_BADGE[item.source_type] ?? 'bg-[var(--bg-subtle)]'
                    }`}
                  >
                    {SOURCE_LABELS[item.source_type] ?? item.source_type}
                  </span>
                  <span className="truncate text-[var(--ink-primary)]">{item.title}</span>
                </div>
              ))}
            </div>
          </div>
        ))}
      </div>
    </section>
  );
}

export function DailyChronologicalFeedSection({
  selectedDate,
  sourceFilter,
  filteredItems,
  detailLoading = false,
  detailError = null,
  onSelectSourceFilter,
  onOpenItem,
}: {
  selectedDate: string;
  sourceFilter: string;
  filteredItems: DailyEventItem[];
  detailLoading?: boolean;
  detailError?: string | null;
  onSelectSourceFilter: (source: string) => void;
  onOpenItem: (item: DailyEventItem) => void;
}) {
  return (
    <section className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-xs font-semibold text-[var(--ink-secondary)]">
          Chronological Log ({filteredItems.length})
        </h2>
        <div className="flex flex-wrap gap-1 text-[10px]">
          {Object.keys(SOURCE_LABELS).map((k) => (
            <button
              key={k}
              onClick={() => onSelectSourceFilter(k)}
              className={`rounded-full px-2 py-0.5 font-medium transition ${
                sourceFilter === k
                  ? 'bg-indigo-600 text-white'
                  : 'bg-[var(--bg-surface)] text-[var(--ink-secondary)] hover:bg-[var(--bg-subtle)]'
              }`}
            >
              {SOURCE_LABELS[k]}
            </button>
          ))}
        </div>
      </div>

      {filteredItems.length === 0 ? (
        detailLoading || detailError ? null : (
          <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] bg-[var(--bg-surface)] p-8 text-center text-xs text-[var(--ink-muted)]">
            No events matching this filter for {selectedDate}.
          </div>
        )
      ) : (
        <div className="space-y-2">
          {filteredItems.map((item) => {
            const clickable = item.source_type === 'memory' || Boolean(item.workstream_slug);
            return (
              <div
                key={item.id}
                className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3 text-xs"
              >
                <div className="flex items-start justify-between gap-2">
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="font-mono-code text-[10px] text-[var(--ink-muted)]">
                        {item.local_time}
                      </span>
                      <span
                        className={`rounded px-1.5 py-0.5 text-[10px] font-semibold ${
                          SOURCE_BADGE[item.source_type] ?? 'bg-[var(--bg-subtle)]'
                        }`}
                      >
                        {SOURCE_LABELS[item.source_type] ?? item.source_type}
                      </span>
                      {item.workstream_slug && (
                        <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-secondary)]">
                          {item.workstream_slug}
                        </span>
                      )}
                      {item.is_imported && (
                        <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] text-amber-700 dark:text-amber-300">
                          imported
                        </span>
                      )}
                    </div>
                    {clickable ? (
                      <button
                        onClick={() => onOpenItem(item)}
                        className="mt-1 text-left font-semibold text-indigo-600 hover:underline dark:text-indigo-400"
                      >
                        {item.title}
                      </button>
                    ) : (
                      <div className="mt-1 font-semibold text-[var(--ink-primary)]">
                        {item.title}
                      </div>
                    )}
                    {item.summary && (
                      <p className="mt-0.5 line-clamp-2 text-[11px] text-[var(--ink-secondary)]">
                        {item.summary}
                      </p>
                    )}
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
}
