import { useEffect, useRef, useState } from 'react';
import { Activity, Clock, Milestone, Plus, X } from 'lucide-react';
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

function ActivityMilestoneComposer({
  inputRef,
  newMilestone,
  effectiveMilestoneWs,
  selectableWorkstreams,
  submitting,
  submitError,
  onChangeMilestone,
  onChangeWorkstream,
  onSubmit,
  onClose,
}: {
  inputRef: React.RefObject<HTMLInputElement | null>;
  newMilestone: string;
  effectiveMilestoneWs: string;
  selectableWorkstreams: WorkstreamSummary[];
  submitting: boolean;
  submitError: string | null;
  onChangeMilestone: (val: string) => void;
  onChangeWorkstream: (val: string) => void;
  onSubmit: () => void;
  onClose: (restoreFocus?: boolean) => void;
}) {
  return (
    <div
      onKeyDown={(e) => {
        if (e.key !== 'Escape') return;
        e.stopPropagation();
        if (!e.nativeEvent.isComposing && !submitting) {
          onClose(true);
        }
      }}
    >
      <div className="mt-3 flex flex-wrap items-center gap-2">
        <input
          ref={inputRef}
          value={newMilestone}
          onChange={(e) => onChangeMilestone(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !e.nativeEvent.isComposing) onSubmit();
          }}
          placeholder="Log a milestone or decision to the immutable Timeline…"
          className="min-w-[180px] flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
        />
        <select
          aria-label="Milestone workstream"
          value={effectiveMilestoneWs}
          onChange={(e) => onChangeWorkstream(e.target.value)}
          className="max-w-[160px] rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1.5 text-xs"
        >
          <option value="">No workstream</option>
          {selectableWorkstreams.map((w) => (
            <option key={w.id} value={w.id}>
              {w.slug}
            </option>
          ))}
        </select>
        <button
          type="button"
          onClick={onSubmit}
          disabled={submitting || !newMilestone.trim()}
          className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-indigo-500 disabled:cursor-not-allowed disabled:opacity-50"
        >
          <Milestone className="h-3.5 w-3.5" /> {submitting ? 'Logging…' : 'Log'}
        </button>
      </div>
      {submitError && (
        <div role="alert" className="mt-1.5 text-[11px] text-rose-600 dark:text-rose-400">
          {submitError}
        </div>
      )}
    </div>
  );
}

function RecentActivityHeader({
  toggleBtnRef,
  composerOpen,
  submitting,
  activityFilter,
  onToggleComposer,
  onSelectFilter,
}: {
  toggleBtnRef: React.RefObject<HTMLButtonElement | null>;
  composerOpen: boolean;
  submitting: boolean;
  activityFilter: ActivityFilterMode;
  onToggleComposer: () => void;
  onSelectFilter: (mode: ActivityFilterMode) => void;
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-2">
      <div className="flex items-center gap-2">
        <Activity className="h-4 w-4 text-indigo-600 dark:text-indigo-400" />
        <h2 className="text-sm font-semibold">Recent Milestones &amp; Activity</h2>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <button
          ref={toggleBtnRef}
          type="button"
          aria-expanded={composerOpen}
          disabled={composerOpen && submitting}
          onClick={onToggleComposer}
          className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[11px] font-medium text-[var(--ink-secondary)] transition hover:border-indigo-400 hover:text-[var(--ink-primary)] disabled:cursor-not-allowed disabled:opacity-50"
        >
          {composerOpen ? (
            <>
              <X className="h-3 w-3" /> Cancel
            </>
          ) : (
            <>
              <Plus className="h-3 w-3" /> Log note
            </>
          )}
        </button>
        <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[11px]">
          {ACTIVITY_FILTERS.map((f) => (
            <button
              key={f}
              type="button"
              onClick={() => onSelectFilter(f)}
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
    </div>
  );
}

function RecentActivityListBody({
  activityCount,
  filteredActivity,
  loaded,
  loadError,
  retrying,
  onRetry,
  onOpenMemory,
  onOpenWorkstream,
}: {
  activityCount: number;
  filteredActivity: ActivityItem[];
  loaded: boolean;
  loadError: string | null;
  retrying: boolean;
  onRetry?: () => void;
  onOpenMemory: (key: string) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
}) {
  return (
    <div className="mt-3 max-h-[260px] space-y-1.5 overflow-y-auto pr-1">
      {filteredActivity.length === 0 ? (
        loadError ? (
          <div
            role="alert"
            className="flex flex-wrap items-center justify-center gap-2 rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-4 text-center text-xs text-rose-700 dark:text-rose-300"
          >
            <span>{loadError}</span>
            {onRetry && (
              <button
                type="button"
                disabled={retrying}
                onClick={onRetry}
                className="rounded-md border border-rose-500/40 bg-[var(--bg-surface)] px-2.5 py-0.5 font-medium hover:bg-rose-500/10 disabled:cursor-not-allowed disabled:opacity-50"
              >
                {retrying ? 'Retrying…' : 'Retry'}
              </button>
            )}
          </div>
        ) : !loaded || retrying ? (
          <div className="rounded-xl border border-dashed border-[var(--border-hairline)] bg-[var(--bg-canvas)]/40 px-4 py-4 text-center text-xs text-[var(--ink-muted)]">
            Loading activity…
          </div>
        ) : (
          <div className="rounded-xl border border-dashed border-[var(--border-hairline)] bg-[var(--bg-canvas)]/40 px-4 py-4 text-center text-xs text-[var(--ink-muted)]">
            {activityCount === 0
              ? 'No milestones or activity yet — updates from connected agents appear here automatically.'
              : 'No activity matches this filter.'}
          </div>
        )
      ) : (
        filteredActivity.slice(0, 20).map((item) => (
          <ActivityFeedItem
            key={`${item.source_type}:${item.id}`}
            item={item}
            onOpenMemory={onOpenMemory}
            onOpenWorkstream={onOpenWorkstream}
          />
        ))
      )}
    </div>
  );
}

export function RecentActivitySection({
  activity,
  loaded = true,
  loadError = null,
  retrying = false,
  onRetry,
  activeWorkstreams,
  onLogMilestone,
  onOpenMemory,
  onOpenWorkstream,
}: {
  activity: ActivityItem[];
  loaded?: boolean;
  loadError?: string | null;
  retrying?: boolean;
  onRetry?: () => void;
  activeWorkstreams: WorkstreamSummary[];
  onLogMilestone: (summary: string, workstreamId: string) => Promise<void>;
  onOpenMemory: (key: string) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
}) {
  const [activityFilter, setActivityFilter] = useState<ActivityFilterMode>('all');
  const [composerOpen, setComposerOpen] = useState(false);
  const [newMilestone, setNewMilestone] = useState('');
  const [newMilestoneWs, setNewMilestoneWs] = useState('');
  const [submitError, setSubmitError] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const toggleBtnRef = useRef<HTMLButtonElement | null>(null);
  const submitGuard = useAsyncSubmit();

  const selectedActiveWs = newMilestoneWs
    ? activeWorkstreams.find((w) => w.id === newMilestoneWs)
    : undefined;
  const effectiveMilestoneWs = selectedActiveWs ? selectedActiveWs.id : '';
  const topWorkstreams = activeWorkstreams.slice(0, 20);
  const selectableWorkstreams =
    selectedActiveWs && !topWorkstreams.some((w) => w.id === selectedActiveWs.id)
      ? [...topWorkstreams, selectedActiveWs]
      : topWorkstreams;

  useEffect(() => {
    if (newMilestoneWs && !effectiveMilestoneWs) setNewMilestoneWs('');
  }, [newMilestoneWs, effectiveMilestoneWs]);

  useEffect(() => {
    if (composerOpen) inputRef.current?.focus();
  }, [composerOpen]);

  const closeComposer = (restoreFocus = false) => {
    if (submitGuard.submitting) return;
    setComposerOpen(false);
    setSubmitError(null);
    if (restoreFocus) toggleBtnRef.current?.focus();
  };

  const filteredActivity =
    activityFilter === 'all' ? activity : activity.filter((a) => a.source_type === activityFilter);

  const handleSubmit = async () => {
    const submitted = newMilestone;
    const trimmed = submitted.trim();
    if (!trimmed) return;
    await submitGuard.run(async () => {
      setSubmitError(null);
      try {
        await onLogMilestone(trimmed, effectiveMilestoneWs);
        setNewMilestone((cur) => (cur === submitted ? '' : cur));
      } catch (err: unknown) {
        const msg = err instanceof Error ? err.message.trim() : '';
        setSubmitError(msg || 'Failed to log milestone');
      }
    });
  };

  return (
    <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
      <RecentActivityHeader
        toggleBtnRef={toggleBtnRef}
        composerOpen={composerOpen}
        submitting={submitGuard.submitting}
        activityFilter={activityFilter}
        onToggleComposer={() => (composerOpen ? closeComposer() : setComposerOpen(true))}
        onSelectFilter={setActivityFilter}
      />

      {composerOpen && (
        <ActivityMilestoneComposer
          inputRef={inputRef}
          newMilestone={newMilestone}
          effectiveMilestoneWs={effectiveMilestoneWs}
          selectableWorkstreams={selectableWorkstreams}
          submitting={submitGuard.submitting}
          submitError={submitError}
          onChangeMilestone={setNewMilestone}
          onChangeWorkstream={setNewMilestoneWs}
          onSubmit={() => void handleSubmit()}
          onClose={closeComposer}
        />
      )}

      {loadError && filteredActivity.length > 0 && (
        <div
          role="alert"
          className="mt-3 flex items-center justify-between gap-2 rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-1.5 text-[11px] text-rose-700 dark:text-rose-300"
        >
          <span>{loadError}</span>
          {onRetry && (
            <button
              type="button"
              disabled={retrying}
              onClick={onRetry}
              className="shrink-0 font-semibold underline hover:opacity-80 disabled:cursor-not-allowed disabled:opacity-50"
            >
              {retrying ? 'Retrying…' : 'Retry'}
            </button>
          )}
        </div>
      )}

      <RecentActivityListBody
        activityCount={activity.length}
        filteredActivity={filteredActivity}
        loaded={loaded}
        loadError={loadError}
        retrying={retrying}
        onRetry={onRetry}
        onOpenMemory={onOpenMemory}
        onOpenWorkstream={onOpenWorkstream}
      />
    </section>
  );
}
