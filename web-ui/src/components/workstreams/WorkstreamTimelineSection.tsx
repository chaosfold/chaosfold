import { useCallback, useEffect, useMemo, useState } from 'react';
import {
  ArrowDownUp,
  ChevronDown,
  ChevronRight,
  Clock,
  GitCommitHorizontal,
  Maximize2,
  Sparkles,
  X,
} from 'lucide-react';
import { formatShortDate } from '../../lib/api';
import type { WorkstreamSwimlane } from '../../types';
import { MarkdownView } from '../MarkdownView';
import { ExpandablePanelModal } from './ExpandablePanelModal';
import { type SelectedStageRange, WorkstreamSwimlaneView } from './WorkstreamSwimlane';
import type { TimelineFilter, UnifiedTimelineEntry } from './workstreamModel';

const TIMELINE_FILTERS: readonly (readonly [TimelineFilter, string])[] = [
  ['all', 'All'],
  ['milestone', 'Milestones'],
  ['doc', 'Docs'],
  ['learning', 'Learnings'],
];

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
              onClick={() => onOpenRef(item.refId!)}
              className="rounded-md bg-sky-500/12 px-2 py-0.5 text-[11px] font-medium text-sky-700 hover:bg-sky-500/20 dark:text-sky-300"
            >
              Read Document →
            </button>
          )}
          {hasExpandable && (
            <button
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
  visibleTimeline: UnifiedTimelineEntry[];
  swimlane?: WorkstreamSwimlane | null;
  tlFilter: TimelineFilter;
  tlSort: 'desc' | 'asc';
  expandedIds: Record<string, boolean>;
  onFilterChange: (f: TimelineFilter) => void;
  onToggleSort: () => void;
  onToggleExpand: (id: string) => void;
  onOpenRef: (refId: string) => void;
  onOpenMemory: (key: string) => void;
  onOpenSubWorkstream?: (slug: string) => void;
}

function TimelineSectionHeader({
  totalCount,
  hasSwimlane,
  showFeed,
  collapsed,
  viewMode,
  tlFilter,
  tlSort,
  onToggleCollapse,
  onExpandModal,
  onViewModeChange,
  onFilterChange,
  onToggleSort,
}: {
  totalCount: number;
  hasSwimlane: boolean;
  showFeed: boolean;
  collapsed: boolean;
  viewMode: 'both' | 'swimlane' | 'feed';
  tlFilter: TimelineFilter;
  tlSort: 'desc' | 'asc';
  onToggleCollapse: () => void;
  onExpandModal: () => void;
  onViewModeChange: (m: 'both' | 'swimlane' | 'feed') => void;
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
        {hasSwimlane && !collapsed && (
          <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5">
            {(
              [
                ['both', 'Swimlane + Feed'],
                ['swimlane', 'Swimlane'],
                ['feed', 'Feed'],
              ] as const
            ).map(([mode, label]) => (
              <button
                key={mode}
                type="button"
                onClick={() => onViewModeChange(mode)}
                className={`rounded-md px-2 py-0.5 transition ${
                  viewMode === mode
                    ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                    : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                }`}
              >
                {label}
              </button>
            ))}
          </div>
        )}

        {showFeed && !collapsed && (
          <>
            <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5">
              {TIMELINE_FILTERS.map(([key, label]) => (
                <button
                  key={key}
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
  feedItems,
  totalCount,
  stageRange,
  expandedIds,
  bounded,
  onClearStage,
  onToggleExpand,
  onOpenRef,
  onOpenMemory,
}: {
  feedItems: UnifiedTimelineEntry[];
  totalCount: number;
  stageRange: SelectedStageRange | null;
  expandedIds: Record<string, boolean>;
  bounded: boolean;
  onClearStage: () => void;
  onToggleExpand: (id: string) => void;
  onOpenRef: (refId: string) => void;
  onOpenMemory: (key: string) => void;
}) {
  return (
    <>
      {stageRange && (
        <div className="mt-3 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-indigo-500/30 bg-indigo-500/8 px-3 py-1.5 text-[11px]">
          <span className="text-[var(--ink-secondary)]">
            Showing <strong className="text-[var(--ink-primary)]">{feedItems.length}</strong> of{' '}
            {totalCount} feed events in stage{' '}
            <strong className="text-[var(--ink-primary)]">{stageRange.stage}</strong>
          </span>
          <button
            type="button"
            onClick={onClearStage}
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-indigo-700 hover:bg-indigo-500/15 dark:text-indigo-300"
          >
            <X className="h-3 w-3" /> Show all events
          </button>
        </div>
      )}

      {feedItems.length === 0 ? (
        <div className="py-10 text-center text-xs text-[var(--ink-muted)]">
          No iteration events match this filter yet.
        </div>
      ) : (
        <div
          className={`mt-4 ${
            bounded ? 'max-h-[360px] overflow-y-auto pr-1.5' : ''
          }`}
        >
          <div className="ml-2 space-y-3 border-l-2 border-[var(--border-hairline)] pl-5">
            {feedItems.map((item) => (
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
      )}
    </>
  );
}

export function WorkstreamTimelineSection({
  visibleTimeline,
  swimlane,
  tlFilter,
  tlSort,
  expandedIds,
  onFilterChange,
  onToggleSort,
  onToggleExpand,
  onOpenRef,
  onOpenMemory,
  onOpenSubWorkstream,
}: WorkstreamTimelineSectionProps) {
  const [viewMode, setViewMode] = useState<'both' | 'swimlane' | 'feed'>('both');
  const [collapsed, setCollapsed] = useState(false);
  const [modalMode, setModalMode] = useState<null | 'swimlane' | 'timeline'>(null);
  const [stageRange, setStageRange] = useState<SelectedStageRange | null>(null);
  const [resetSelectionSignal, setResetSelectionSignal] = useState(0);
  const hasSwimlane = Boolean(swimlane && swimlane.lanes.length > 0);
  const showSwimlane = hasSwimlane && viewMode !== 'feed';
  const showFeed = !hasSwimlane || viewMode !== 'swimlane';

  useEffect(() => {
    setStageRange(null);
    setModalMode(null);
    setCollapsed(false);
  }, [swimlane?.workstream_id]);

  const handleStageRangeChange = useCallback((range: SelectedStageRange | null) => {
    setStageRange(range);
  }, []);

  const clearStageFilter = useCallback(() => {
    setStageRange(null);
    setResetSelectionSignal((n) => n + 1);
  }, []);

  const feedItems = useMemo(() => {
    if (!stageRange) return visibleTimeline;
    const minTs = stageRange.startedMs - 1000;
    const maxTs = stageRange.endedMs + 1000;
    return visibleTimeline.filter((item) => {
      const ts = Date.parse(item.timestamp);
      return Number.isFinite(ts) && ts >= minTs && ts <= maxTs;
    });
  }, [visibleTimeline, stageRange]);

  return (
    <>
      <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5">
        <TimelineSectionHeader
          totalCount={visibleTimeline.length}
          hasSwimlane={hasSwimlane}
          showFeed={showFeed}
          collapsed={collapsed}
          viewMode={viewMode}
          tlFilter={tlFilter}
          tlSort={tlSort}
          onToggleCollapse={() => setCollapsed((v) => !v)}
          onExpandModal={() => setModalMode('timeline')}
          onViewModeChange={setViewMode}
          onFilterChange={onFilterChange}
          onToggleSort={onToggleSort}
        />

        {!collapsed && showSwimlane && swimlane && (
          <WorkstreamSwimlaneView
            swimlane={swimlane}
            onRequestExpand={() => setModalMode('swimlane')}
            onOpenSubWorkstream={onOpenSubWorkstream}
            onStageRangeChange={handleStageRangeChange}
            resetSelectionSignal={resetSelectionSignal}
          />
        )}

        {!collapsed && showFeed && (
          <TimelineFeedList
            feedItems={feedItems}
            totalCount={visibleTimeline.length}
            stageRange={stageRange}
            expandedIds={expandedIds}
            bounded
            onClearStage={clearStageFilter}
            onToggleExpand={onToggleExpand}
            onOpenRef={onOpenRef}
            onOpenMemory={onOpenMemory}
          />
        )}
      </section>

      <ExpandablePanelModal
        open={modalMode !== null}
        title={
          modalMode === 'swimlane'
            ? 'Workstream Stage Swimlane'
            : `Iteration Timeline (${visibleTimeline.length})`
        }
        subtitle={
          swimlane ? `${swimlane.workstream_slug} · full scrollable view` : 'Full scrollable timeline'
        }
        onClose={() => setModalMode(null)}
      >
        {swimlane && (modalMode === 'swimlane' || showSwimlane) && (
          <WorkstreamSwimlaneView
            swimlane={swimlane}
            expanded
            onOpenSubWorkstream={(slug) => {
              setModalMode(null);
              onOpenSubWorkstream?.(slug);
            }}
            onStageRangeChange={handleStageRangeChange}
            resetSelectionSignal={resetSelectionSignal}
          />
        )}
        {modalMode === 'timeline' && (
          <TimelineFeedList
            feedItems={feedItems}
            totalCount={visibleTimeline.length}
            stageRange={stageRange}
            expandedIds={expandedIds}
            bounded={false}
            onClearStage={clearStageFilter}
            onToggleExpand={onToggleExpand}
            onOpenRef={onOpenRef}
            onOpenMemory={onOpenMemory}
          />
        )}
      </ExpandablePanelModal>
    </>
  );
}
