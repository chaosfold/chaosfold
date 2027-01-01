import { useEffect, useMemo, useState } from 'react';
import {
  Activity,
  ArrowDownUp,
  Calendar,
  ChevronDown,
  ChevronRight,
  Clock,
  GitCommitHorizontal,
  Maximize2,
  Sparkles,
} from 'lucide-react';
import { formatShortDate, getActiveSpace } from '../../lib/api';
import type { WorkstreamActivitySummary } from '../../types';
import { MarkdownView } from '../MarkdownView';
import { ExpandablePanelModal } from './ExpandablePanelModal';
import {
  DATE_ONLY_PATTERN,
  parseValidDateOnly,
  type TimelineFilter,
  type UnifiedTimelineEntry,
} from './workstreamModel';

const TIMELINE_FILTERS: readonly (readonly [TimelineFilter, string])[] = [
  ['all', 'All'],
  ['milestone', 'Milestones'],
  ['doc', 'Docs'],
  ['learning', 'Learnings'],
];

export function formatActiveDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '< 1m';
  const totalMins = Math.floor(ms / 60_000);
  if (totalMins < 1) return '< 1m';
  const days = Math.floor(totalMins / (24 * 60));
  const hours = Math.floor((totalMins % (24 * 60)) / 60);
  const mins = totalMins % 60;
  if (days > 0) return hours > 0 ? `${days}d ${hours}h` : `${days}d`;
  if (hours > 0) return mins > 0 ? `${hours}h ${mins}m` : `${hours}h`;
  return `${mins}m`;
}

function dateToLocalDayKey(d: Date): string {
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, '0');
  const day = String(d.getDate()).padStart(2, '0');
  return `${y}-${m}-${day}`;
}

function localDayKey(timestamp: string): string {
  const trimmed = timestamp.trim();
  if (!trimmed) return 'Undated';
  if (DATE_ONLY_PATTERN.test(trimmed)) {
    return parseValidDateOnly(trimmed)?.key ?? 'Undated';
  }
  const parsed = Date.parse(trimmed);
  if (Number.isFinite(parsed)) {
    return dateToLocalDayKey(new Date(parsed));
  }
  return 'Undated';
}

function formatDayHeading(dayKey: string, todayKey: string, yesterdayKey: string): string {
  if (dayKey === 'Undated') return 'Undated';
  if (dayKey === todayKey) return `Today · ${dayKey}`;
  if (dayKey === yesterdayKey) return `Yesterday · ${dayKey}`;
  return dayKey;
}

interface DayGroup {
  dayKey: string;
  label: string;
  items: UnifiedTimelineEntry[];
}

function groupTimelineByDay(
  items: UnifiedTimelineEntry[],
  todayKey: string,
  yesterdayKey: string
): DayGroup[] {
  const byKey = new Map<string, DayGroup>();
  for (const item of items) {
    const key = localDayKey(item.timestamp);
    const existing = byKey.get(key);
    if (existing) {
      existing.items.push(item);
    } else {
      byKey.set(key, {
        dayKey: key,
        label: formatDayHeading(key, todayKey, yesterdayKey),
        items: [item],
      });
    }
  }
  return [...byKey.values()];
}

function formatActiveLabel(summary: WorkstreamActivitySummary): { value: string; hint: string } {
  if (summary.active_source === 'unhydrated_chunks') {
    return {
      value: 'Unhydrated',
      hint: `${summary.unhydrated_chunk_count} chunk(s) not hydrated locally`,
    };
  }
  if (summary.active_source === 'none') {
    return { value: '—', hint: 'No recorded activity yet' };
  }
  if (summary.active_source === 'timeline_pulse') {
    return {
      value: formatActiveDuration(summary.active_ms),
      hint: 'Burst-clustered timeline activity (15m gap, zero padding)',
    };
  }
  if (summary.active_source === 'transcript_turns') {
    return {
      value: formatActiveDuration(summary.active_ms),
      hint: 'Burst-clustered transcript turn activity (20m gap, zero wall-clock inflation)',
    };
  }
  return { value: '—', hint: 'Unavailable activity source' };
}

function ActivitySummaryStrip({ summary }: { summary: WorkstreamActivitySummary }) {
  const active = formatActiveLabel(summary);
  const hasCounts = summary.event_count > 0 || summary.milestone_count > 0 || summary.decision_count > 0;
  const firstFmt = summary.first_event_at ? formatShortDate(summary.first_event_at) : null;
  const lastFmt = summary.last_event_at ? formatShortDate(summary.last_event_at) : null;
  const spanText =
    firstFmt && lastFmt ? (firstFmt === lastFmt ? firstFmt : `${firstFmt} → ${lastFmt}`) : null;

  return (
    <div
      aria-label="Workstream activity summary"
      className="mt-3 flex flex-wrap items-center gap-2 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 px-3 py-2 text-[11px]"
    >
      <span
        title={active.hint}
        className="inline-flex items-center gap-1.5 rounded-md bg-indigo-500/10 px-2 py-0.5 font-semibold text-indigo-700 dark:text-indigo-300"
      >
        <Activity className="h-3 w-3" />
        Active {active.value}
      </span>
      {summary.session_count > 0 && (
        <span className="rounded-md bg-[var(--bg-surface)] px-2 py-0.5 text-[var(--ink-secondary)]">
          {summary.session_count} {summary.session_count === 1 ? 'session' : 'sessions'}
        </span>
      )}
      {summary.unhydrated_chunk_count > 0 && (
        <span className="rounded-md bg-amber-500/12 px-2 py-0.5 text-amber-800 dark:text-amber-300">
          {summary.unhydrated_chunk_count} unhydrated{' '}
          {summary.unhydrated_chunk_count === 1 ? 'chunk' : 'chunks'}
        </span>
      )}
      {hasCounts && (
        <span className="rounded-md bg-[var(--bg-surface)] px-2 py-0.5 text-[var(--ink-secondary)]">
          {summary.milestone_count} {summary.milestone_count === 1 ? 'milestone' : 'milestones'} ·{' '}
          {summary.decision_count} {summary.decision_count === 1 ? 'decision' : 'decisions'}
          {summary.event_count > summary.milestone_count + summary.decision_count
            ? ` · ${summary.event_count} events`
            : ''}
        </span>
      )}
      {spanText && (
        <span className="ml-auto inline-flex items-center gap-1 text-[10px] text-[var(--ink-muted)]">
          <Calendar className="h-3 w-3" />
          {spanText}
        </span>
      )}
    </div>
  );
}

function TimelineEntryCard({
  item,
  isExpanded,
  onToggleExpand,
  onOpenRef,
  onOpenMemory,
}: {
  item: UnifiedTimelineEntry;
  isExpanded: boolean;
  onToggleExpand: (id: string) => void;
  onOpenRef: (refId: string) => void;
  onOpenMemory: (key: string) => void;
}) {
  const hasExpandable =
    Boolean(item.details) ||
    item.files.length > 0 ||
    item.targets.length > 0 ||
    Boolean(item.whyReusable);
  const dotClass =
    item.category === 'milestone'
      ? 'bg-indigo-500'
      : item.category === 'doc'
        ? 'bg-sky-500'
        : 'bg-amber-500';
  const badgeClass =
    item.category === 'milestone'
      ? 'bg-indigo-500/12 text-indigo-700 dark:text-indigo-300'
      : item.category === 'doc'
        ? 'bg-sky-500/12 text-sky-700 dark:text-sky-300'
        : 'bg-amber-500/15 text-amber-700 dark:text-amber-300';

  return (
    <div className="relative rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-3 text-xs">
      <span
        className={`absolute -left-[27px] top-4 h-2.5 w-2.5 rounded-full ring-4 ring-[var(--bg-surface)] ${dotClass}`}
      />
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-1.5">
          <span className={`rounded-md px-1.5 py-0.5 text-[10px] font-semibold uppercase ${badgeClass}`}>
            {item.badge}
          </span>
          {item.commitSha && (
            <span className="font-mono-code inline-flex items-center gap-0.5 rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-secondary)]">
              <GitCommitHorizontal className="h-3 w-3" />
              {item.commitSha.slice(0, 7)}
            </span>
          )}
          <span className="text-[11px] text-[var(--ink-muted)]">
            {formatShortDate(item.timestamp)}
          </span>
        </div>

        <div className="flex items-center gap-1.5">
          {item.refId && (
            <button
              type="button"
              onClick={() => onOpenRef(item.refId!)}
              className="rounded-md bg-sky-500/12 px-2 py-0.5 text-[11px] font-medium text-sky-700 hover:bg-sky-500/20 dark:text-sky-300"
            >
              Read Document →
            </button>
          )}
          {hasExpandable && (
            <button
              type="button"
              onClick={() => onToggleExpand(item.id)}
              className="inline-flex items-center gap-0.5 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]"
            >
              {isExpanded ? (
                <>
                  <ChevronDown className="h-3 w-3" /> Hide
                </>
              ) : (
                <>
                  <ChevronRight className="h-3 w-3" /> Details
                </>
              )}
            </button>
          )}
        </div>
      </div>

      <div className="mt-1.5 font-medium leading-snug text-[var(--ink-primary)]">{item.title}</div>
      {item.subtitle && (
        <p className="mt-0.5 line-clamp-2 text-[11px] text-[var(--ink-secondary)]">
          {item.subtitle}
        </p>
      )}

      {isExpanded && (
        <div className="mt-2.5 space-y-2 border-t border-[var(--border-hairline)] pt-2.5 text-[11px]">
          {item.details && <MarkdownView content={item.details} />}
          {item.whyReusable && (
            <div className="flex items-start gap-1.5 rounded-lg bg-amber-500/10 p-2 text-amber-800 dark:text-amber-200">
              <Sparkles className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              <span>{item.whyReusable}</span>
            </div>
          )}
          {item.files.length > 0 && (
            <div className="flex flex-wrap gap-1">
              {item.files.map((f, i) => (
                <span
                  key={i}
                  className="font-mono-code rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px]"
                >
                  {f}
                </span>
              ))}
            </div>
          )}
          {item.targets.length > 0 && (
            <div className="flex flex-wrap items-center gap-1">
              {item.targets.map((target) => (
                <button
                  key={target}
                  type="button"
                  onClick={() => onOpenMemory(target)}
                  className="font-mono-code rounded bg-indigo-500/10 px-1.5 py-0.5 text-[10px] text-indigo-700 hover:underline dark:text-indigo-300"
                >
                  {target}
                </button>
              ))}
            </div>
          )}
        </div>
      )}
    </div>
  );
}

interface WorkstreamTimelineSectionProps {
  workstreamId?: string;
  workstreamSlug?: string;
  scopeGen?: number;
  visibleTimeline: UnifiedTimelineEntry[];
  activitySummary?: WorkstreamActivitySummary | null;
  tlFilter: TimelineFilter;
  tlSort: 'desc' | 'asc';
  expandedIds: Record<string, boolean>;
  onFilterChange: (f: TimelineFilter) => void;
  onToggleSort: () => void;
  onToggleExpand: (id: string) => void;
  onOpenRef: (refId: string) => void;
  onOpenMemory: (key: string) => void;
}

function TimelineSectionHeader({
  totalCount,
  collapsed,
  tlFilter,
  tlSort,
  onToggleCollapse,
  onExpandModal,
  onFilterChange,
  onToggleSort,
}: {
  totalCount: number;
  collapsed: boolean;
  tlFilter: TimelineFilter;
  tlSort: 'desc' | 'asc';
  onToggleCollapse: () => void;
  onExpandModal: () => void;
  onFilterChange: (f: TimelineFilter) => void;
  onToggleSort: () => void;
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-hairline)] pb-3">
      <button
        type="button"
        onClick={onToggleCollapse}
        className="flex items-center gap-1.5 text-left hover:opacity-85"
      >
        {collapsed ? (
          <ChevronRight className="h-3.5 w-3.5 text-[var(--ink-muted)]" />
        ) : (
          <ChevronDown className="h-3.5 w-3.5 text-[var(--ink-muted)]" />
        )}
        <Clock className="h-4 w-4 text-indigo-500" />
        <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
          Iteration Timeline ({totalCount})
        </h2>
      </button>
      <div className="flex flex-wrap items-center gap-2 text-[11px]">
        {!collapsed && (
          <>
            <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5">
              {TIMELINE_FILTERS.map(([key, label]) => (
                <button
                  key={key}
                  type="button"
                  onClick={() => onFilterChange(key)}
                  className={`rounded-md px-2 py-0.5 transition ${
                    tlFilter === key
                      ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                      : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>

            <button
              type="button"
              onClick={onToggleSort}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 font-medium text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]"
            >
              <ArrowDownUp className="h-3 w-3" />
              {tlSort === 'desc' ? 'Latest First' : 'Oldest → Latest'}
            </button>
          </>
        )}

        <button
          type="button"
          onClick={onExpandModal}
          aria-label="Expand Iteration Timeline"
          title="Expand Iteration Timeline to full view"
          className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1 text-[10px] font-medium text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]"
        >
          <Maximize2 className="h-3 w-3" /> Expand
        </button>
      </div>
    </div>
  );
}

function TimelineFeedList({
  dayGroups,
  expandedIds,
  bounded,
  onToggleExpand,
  onOpenRef,
  onOpenMemory,
}: {
  dayGroups: DayGroup[];
  expandedIds: Record<string, boolean>;
  bounded: boolean;
  onToggleExpand: (id: string) => void;
  onOpenRef: (refId: string) => void;
  onOpenMemory: (key: string) => void;
}) {
  if (dayGroups.length === 0) {
    return (
      <div className="py-10 text-center text-xs text-[var(--ink-muted)]">
        No iteration events match this filter yet.
      </div>
    );
  }
  return (
    <div className={`mt-4 space-y-4 ${bounded ? 'max-h-[420px] overflow-y-auto pr-1.5' : ''}`}>
      {dayGroups.map((group) => (
        <div key={group.dayKey}>
          <div className="mb-2 flex items-center gap-2 text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
            <span>{group.label}</span>
            <span className="rounded bg-[var(--bg-canvas)] px-1.5 py-0.5 text-[10px] font-medium">
              {group.items.length}
            </span>
            <span className="h-px flex-1 bg-[var(--border-hairline)]" />
          </div>
          <div className="ml-2 space-y-3 border-l-2 border-[var(--border-hairline)] pl-5">
            {group.items.map((item) => (
              <TimelineEntryCard
                key={item.id}
                item={item}
                isExpanded={Boolean(expandedIds[item.id])}
                onToggleExpand={onToggleExpand}
                onOpenRef={onOpenRef}
                onOpenMemory={onOpenMemory}
              />
            ))}
          </div>
        </div>
      ))}
    </div>
  );
}

export function WorkstreamTimelineSection({
  workstreamId,
  workstreamSlug,
  scopeGen = 0,
  visibleTimeline,
  activitySummary,
  tlFilter,
  tlSort,
  expandedIds,
  onFilterChange,
  onToggleSort,
  onToggleExpand,
  onOpenRef,
  onOpenMemory,
}: WorkstreamTimelineSectionProps) {
  const [collapsed, setCollapsed] = useState(false);
  const [modalOpen, setModalOpen] = useState(false);
  const [todayKey, setTodayKey] = useState(() => dateToLocalDayKey(new Date()));
  const activeSpace = getActiveSpace();
  const resetKey = `${activeSpace}:${scopeGen}:${workstreamId ?? activitySummary?.workstream_id ?? ''}:${workstreamSlug ?? activitySummary?.workstream_slug ?? ''}`;

  useEffect(() => {
    setModalOpen(false);
    setCollapsed(false);
  }, [resetKey]);

  useEffect(() => {
    const syncDate = () => setTodayKey(dateToLocalDayKey(new Date()));
    const onVis = () => {
      if (document.visibilityState === 'visible') syncDate();
    };
    window.addEventListener('focus', syncDate);
    document.addEventListener('visibilitychange', onVis);
    return () => {
      window.removeEventListener('focus', syncDate);
      document.removeEventListener('visibilitychange', onVis);
    };
  }, []);

  const dayGroups = useMemo(() => {
    const t = parseValidDateOnly(todayKey);
    const yestKey = t ? dateToLocalDayKey(new Date(t.year, t.month - 1, t.day - 1)) : '';
    return groupTimelineByDay(visibleTimeline, todayKey, yestKey);
  }, [visibleTimeline, todayKey]);
  const loadedTimelineEvents = useMemo(
    () => visibleTimeline.filter((e) => e.category === 'milestone').length,
    [visibleTimeline]
  );
  const slugLabel = workstreamSlug ?? activitySummary?.workstream_slug;
  const isTruncated =
    (tlFilter === 'all' || tlFilter === 'milestone') &&
    Boolean(activitySummary && activitySummary.event_count > loadedTimelineEvents);
  const modalSuffix = isTruncated
    ? `recent loaded timeline events (${loadedTimelineEvents} of ${activitySummary!.event_count})`
    : 'chronological view';
  const modalSubtitle = slugLabel ? `${slugLabel} · ${modalSuffix}` : modalSuffix;

  return (
    <>
      <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5">
        <TimelineSectionHeader
          totalCount={visibleTimeline.length}
          collapsed={collapsed}
          tlFilter={tlFilter}
          tlSort={tlSort}
          onToggleCollapse={() => setCollapsed((v) => !v)}
          onExpandModal={() => setModalOpen(true)}
          onFilterChange={onFilterChange}
          onToggleSort={onToggleSort}
        />

        {!collapsed && activitySummary && <ActivitySummaryStrip summary={activitySummary} />}

        {!collapsed && (
          <TimelineFeedList
            dayGroups={dayGroups}
            expandedIds={expandedIds}
            bounded
            onToggleExpand={onToggleExpand}
            onOpenRef={onOpenRef}
            onOpenMemory={onOpenMemory}
          />
        )}
      </section>

      <ExpandablePanelModal
        open={modalOpen}
        title={`Iteration Timeline (${visibleTimeline.length})`}
        subtitle={modalSubtitle}
        onClose={() => setModalOpen(false)}
      >
        {activitySummary && <ActivitySummaryStrip summary={activitySummary} />}
        <TimelineFeedList
          dayGroups={dayGroups}
          expandedIds={expandedIds}
          bounded={false}
          onToggleExpand={onToggleExpand}
          onOpenRef={(refId) => {
            setModalOpen(false);
            onOpenRef(refId);
          }}
          onOpenMemory={(key) => {
            setModalOpen(false);
            onOpenMemory(key);
          }}
        />
      </ExpandablePanelModal>
    </>
  );
}
