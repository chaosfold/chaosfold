import { useState } from 'react';
import { Activity, Clock, Milestone } from 'lucide-react';
import { formatShortDate } from '../../lib/api';
import { useAsyncSubmit } from '../../lib/useAsyncSubmit';
import type { ActivityItem, WorkstreamSummary } from '../../types';
import type { ActivityFilterMode } from './nowSelectors';

const ACTIVITY_FILTERS: readonly ActivityFilterMode[] = ['all', 'timeline', 'learning', 'memory'];

function ActivityFeedItem({
  item,
  onOpenMemory,
  onOpenWorkstream,
}: {
  item: ActivityItem;
  onOpenMemory: (key: string) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
}) {
  return (
    <div className="flex items-start gap-3 rounded-xl border border-[var(--border-hairline)]/80 bg-[var(--bg-canvas)]/50 px-3 py-2 text-xs">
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
  );
}

export function RecentActivitySection({
  activity,
  activeWorkstreams,
  onLogMilestone,
  onOpenMemory,
  onOpenWorkstream,
}: {
  activity: ActivityItem[];
  activeWorkstreams: WorkstreamSummary[];
  onLogMilestone: (summary: string, workstreamId: string) => Promise<void>;
  onOpenMemory: (key: string) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
}) {
  const [activityFilter, setActivityFilter] = useState<ActivityFilterMode>('all');
  const [newMilestone, setNewMilestone] = useState('');
  const [newMilestoneWs, setNewMilestoneWs] = useState('');
  const [submitError, setSubmitError] = useState<string | null>(null);
  const submitGuard = useAsyncSubmit();

  const filteredActivity =
    activityFilter === 'all' ? activity : activity.filter((a) => a.source_type === activityFilter);

  const handleSubmit = async () => {
    const submitted = newMilestone;
    const trimmed = submitted.trim();
    if (!trimmed) return;
    await submitGuard.run(async () => {
      setSubmitError(null);
      try {
        await onLogMilestone(trimmed, newMilestoneWs);
        setNewMilestone((cur) => (cur === submitted ? '' : cur));
      } catch (err: unknown) {
        setSubmitError(err instanceof Error ? err.message : 'Failed to log milestone');
      }
    });
  };

  return (
    <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <Activity className="h-4 w-4 text-indigo-600 dark:text-indigo-400" />
          <h2 className="text-sm font-semibold">Recent Milestones &amp; Activity</h2>
        </div>
        <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[11px]">
          {ACTIVITY_FILTERS.map((f) => (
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

      <div className="mt-3 flex gap-2">
        <input
          value={newMilestone}
          onChange={(e) => setNewMilestone(e.target.value)}
          onKeyDown={(e) => e.key === 'Enter' && void handleSubmit()}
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
          onClick={() => void handleSubmit()}
          disabled={submitGuard.submitting}
          className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-indigo-500 disabled:cursor-not-allowed disabled:opacity-50"
        >
          <Milestone className="h-3.5 w-3.5" /> {submitGuard.submitting ? 'Logging…' : 'Log'}
        </button>
      </div>
      {submitError && (
        <div role="alert" className="mt-1.5 text-[11px] text-rose-600 dark:text-rose-400">
          {submitError}
        </div>
      )}

      <div className="mt-3 max-h-[260px] space-y-1.5 overflow-y-auto pr-1">
        {filteredActivity.slice(0, 20).map((item) => (
          <ActivityFeedItem
            key={`${item.source_type}:${item.id}`}
            item={item}
            onOpenMemory={onOpenMemory}
            onOpenWorkstream={onOpenWorkstream}
          />
        ))}
      </div>
    </section>
  );
}
