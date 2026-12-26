import {
  Activity,
  AlertOctagon,
  ChevronDown,
  ChevronRight,
  Clock,
  Flame,
  Layers,
  Maximize2,
} from 'lucide-react';
import { Fragment, useEffect, useMemo, useState } from 'react';
import type {
  SwimlaneSpan,
  SwimlaneSummary,
  WorkstreamSwimlane,
} from '../../types';
import {
  computeAxisTicks,
  findBottleneckSpanId,
  formatDurationMs,
  formatPercent,
  statusToneClasses,
} from './swimlaneFormat';
import {
  BLOCKED_HATCH_STYLE,
  ParallelLaneRow,
  type SelectedSpanInfo,
  SelectedSpanInspector,
  WaterfallStageRow,
} from './SwimlaneTracks';

type LaneFilter = 'all' | 'stages' | 'child_workstream' | 'todo';

export interface SelectedStageRange {
  id: string;
  stage: string;
  startedMs: number;
  endedMs: number;
  startedAt: string;
  endedAt: string;
}

function SwimlaneKpiStrip({ summary }: { summary: SwimlaneSummary }) {
  const activeLabel =
    summary.active_source === 'transcript_session'
      ? `${summary.session_count} session${summary.session_count === 1 ? '' : 's'} · bursts`
      : summary.active_source === 'timeline_pulse'
        ? 'timeline pulses'
        : 'no activity yet';
  return (
    <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
      <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 px-3 py-2">
        <div className="flex items-center gap-1 text-[10px] font-medium uppercase tracking-wider text-[var(--ink-muted)]">
          <Clock className="h-3 w-3 text-indigo-500" /> Wall Time
        </div>
        <div className="mt-0.5 text-sm font-semibold text-[var(--ink-primary)]">
          {formatDurationMs(summary.total_wall_ms)}
        </div>
        <div className="text-[10px] text-[var(--ink-muted)]">
          {summary.stage_count} stage{summary.stage_count === 1 ? '' : 's'}
        </div>
      </div>

      <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 px-3 py-2">
        <div className="flex items-center gap-1 text-[10px] font-medium uppercase tracking-wider text-[var(--ink-muted)]">
          <Activity className="h-3 w-3 text-sky-500" /> Active Work
        </div>
        <div className="mt-0.5 flex items-baseline gap-1.5">
          <span className="text-sm font-semibold text-[var(--ink-primary)]">
            {formatDurationMs(summary.total_active_ms)}
          </span>
          <span className="rounded bg-indigo-500/12 px-1 py-0.2 text-[10px] font-medium text-indigo-700 dark:text-indigo-300">
            {formatPercent(summary.efficiency_ratio)}
          </span>
        </div>
        <div className="text-[10px] text-[var(--ink-muted)]">{activeLabel}</div>
      </div>

      <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 px-3 py-2">
        <div className="flex items-center gap-1 text-[10px] font-medium uppercase tracking-wider text-[var(--ink-muted)]">
          <AlertOctagon className="h-3 w-3 text-rose-500" /> Blocked Time
        </div>
        <div
          className={`mt-0.5 text-sm font-semibold ${
            summary.total_blocked_ms > 0
              ? 'text-rose-600 dark:text-rose-300'
              : 'text-[var(--ink-primary)]'
          }`}
        >
          {formatDurationMs(summary.total_blocked_ms)}
        </div>
        <div className="text-[10px] text-[var(--ink-muted)]">
          {summary.total_blocked_ms > 0 ? 'blocker wait' : 'unblocked'}
        </div>
      </div>

      <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 px-3 py-2">
        <div className="flex items-center gap-1 text-[10px] font-medium uppercase tracking-wider text-[var(--ink-muted)]">
          <Layers className="h-3 w-3 text-emerald-500" /> Stage Source
        </div>
        <div className="mt-0.5 text-sm font-semibold text-[var(--ink-primary)]">
          {summary.has_explicit_transitions ? 'Stage Events' : 'Phase Grouping'}
        </div>
        <div className="text-[10px] text-[var(--ink-muted)]">
          {summary.transition_count} transition{summary.transition_count === 1 ? '' : 's'}
        </div>
      </div>
    </div>
  );
}

function StagePipelineStepper({
  spans,
  totalWallMs,
  bottleneckId,
  selectedSpanId,
  onToggleSpan,
}: {
  spans: SwimlaneSpan[];
  totalWallMs: number;
  bottleneckId: string | null;
  selectedSpanId: string | null;
  onToggleSpan: (spanId: string) => void;
}) {
  if (spans.length === 0) return null;
  return (
    <div aria-label="Stage pipeline progression" className="space-y-1.5">
      <div className="flex items-center justify-between text-[10px] font-medium uppercase tracking-wider text-[var(--ink-muted)]">
        <span>Stage Pipeline (click a stage to inspect &amp; filter feed)</span>
        <span>
          {spans.length} stage{spans.length === 1 ? '' : 's'}
        </span>
      </div>
      <div className="flex items-stretch gap-1 overflow-x-auto pb-1">
        {spans.map((sp, idx) => {
          const tone = statusToneClasses(sp.status, idx);
          const share = totalWallMs > 0 ? sp.wall_ms / totalWallMs : 0;
          const isSelected = selectedSpanId === sp.id;
          const isBottleneck = bottleneckId === sp.id;
          return (
            <Fragment key={sp.id}>
              {idx > 0 && (
                <div className="flex shrink-0 items-center text-[var(--ink-muted)]/60">
                  <ChevronRight className="h-3.5 w-3.5" />
                </div>
              )}
              <button
                type="button"
                onClick={() => onToggleSpan(sp.id)}
                title={`${sp.stage} (${sp.status}): Wall ${formatDurationMs(sp.wall_ms)} (${formatPercent(share)}) · Active ${formatDurationMs(sp.active_ms)}`}
                className={`relative flex w-[172px] shrink-0 flex-col gap-1 overflow-hidden rounded-xl border px-2.5 py-2 text-left transition ${tone.chip} ${
                  isSelected ? 'ring-2 ring-indigo-500 shadow-xs' : 'opacity-92 hover:opacity-100'
                }`}
              >
                <div className="flex min-w-0 items-center justify-between gap-1">
                  <span className="flex min-w-0 items-center gap-1.5">
                    <span
                      className={`inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-full text-[9px] font-bold ${tone.badge}`}
                    >
                      {idx + 1}
                    </span>
                    <span className="truncate text-[11px] font-semibold text-[var(--ink-primary)]">
                      {sp.stage}
                    </span>
                  </span>
                  {isBottleneck && (
                    <span className="inline-flex shrink-0 items-center gap-0.5 rounded bg-amber-500/20 px-1 py-0.2 text-[9px] font-semibold text-amber-700 dark:text-amber-300">
                      <Flame className="h-2.5 w-2.5" /> Slowest
                    </span>
                  )}
                </div>

                <div className="flex items-baseline justify-between gap-2 text-[11px]">
                  <span className="font-mono-code font-semibold text-[var(--ink-primary)]">
                    {formatDurationMs(sp.wall_ms)}
                  </span>
                  <span className="font-mono-code text-[10px] text-[var(--ink-muted)]">
                    {formatPercent(share)}
                  </span>
                </div>

                <div className="truncate text-[10px] text-[var(--ink-muted)]">
                  {sp.blocked_ms > 0
                    ? `${formatDurationMs(sp.blocked_ms)} blocked`
                    : `${formatDurationMs(sp.active_ms)} active`}
                </div>

                <span
                  style={{ width: `${Math.max(4, Math.min(100, share * 100))}%` }}
                  className={`absolute bottom-0 left-0 h-0.5 ${tone.dot}`}
                />
              </button>
            </Fragment>
          );
        })}
      </div>
    </div>
  );
}

function SwimlaneToolbarAndAxis({
  laneFilter,
  stageCount,
  childCount,
  todoCount,
  ticks,
  expanded,
  onFilterChange,
  onRequestExpand,
}: {
  laneFilter: LaneFilter;
  stageCount: number;
  childCount: number;
  todoCount: number;
  ticks: { pct: number; label: string }[];
  expanded: boolean;
  onFilterChange: (f: LaneFilter) => void;
  onRequestExpand?: () => void;
}) {
  const buttons: { key: LaneFilter; label: string; show: boolean }[] = [
    { key: 'all', label: `All (${stageCount + childCount + todoCount})`, show: true },
    { key: 'stages', label: `Stages (${stageCount})`, show: true },
    { key: 'child_workstream', label: `Sub-Workstreams (${childCount})`, show: childCount > 0 },
    { key: 'todo', label: `Todos (${todoCount})`, show: todoCount > 0 },
  ];
  return (
    <>
      <div className="flex flex-wrap items-center justify-between gap-2 text-[11px]">
        <div className="flex flex-wrap items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5">
          {buttons
            .filter((b) => b.show)
            .map((b) => (
              <button
                key={b.key}
                type="button"
                onClick={() => onFilterChange(b.key)}
                className={`rounded-md px-2 py-0.5 transition ${
                  laneFilter === b.key
                    ? 'bg-[var(--bg-surface)] font-medium text-[var(--ink-primary)] shadow-xs'
                    : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                }`}
              >
                {b.label}
              </button>
            ))}
        </div>

        <div className="flex flex-wrap items-center gap-2.5 text-[10px] text-[var(--ink-muted)]">
          <span className="inline-flex items-center gap-1">
            <span className="h-2.5 w-3.5 rounded-xs border border-indigo-500/50 bg-indigo-500/15" /> Wall (idle)
          </span>
          <span className="inline-flex items-center gap-1">
            <span className="h-2.5 w-3.5 rounded-xs bg-indigo-500/70" /> Active
          </span>
          <span className="inline-flex items-center gap-1">
            <span
              style={BLOCKED_HATCH_STYLE}
              className="h-2.5 w-3.5 rounded-xs border border-rose-500/60 bg-rose-500/20"
            />
            Blocked
          </span>
          <span className="inline-flex items-center gap-1">
            <span className="h-1.5 w-1.5 rotate-45 bg-amber-500" /> Milestone
          </span>
          {!expanded && onRequestExpand && (
            <button
              type="button"
              onClick={onRequestExpand}
              aria-label="Expand swimlane modal"
              title="Expand swimlane to full view"
              className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px] font-medium text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]"
            >
              <Maximize2 className="h-3 w-3" /> Expand
            </button>
          )}
        </div>
      </div>

      <div className="hidden items-center gap-3 px-2.5 text-[10px] text-[var(--ink-muted)] sm:flex">
        <div className="w-48 shrink-0 font-medium uppercase tracking-wider">Stage / Lane</div>
        <div className="flex min-w-0 flex-1 items-center justify-between gap-2 overflow-hidden font-mono-code">
          {ticks.map((tk, i) => (
            <span key={i} className="truncate whitespace-nowrap">
              {tk.label}
            </span>
          ))}
        </div>
        <div className="w-28 shrink-0 text-right font-medium uppercase tracking-wider">
          Wall / Active
        </div>
      </div>
    </>
  );
}

function findSpanInfo(
  lanes: WorkstreamSwimlane['lanes'],
  spanId: string | null
): SelectedSpanInfo | null {
  if (!spanId) return null;
  for (const lane of lanes) {
    const idx = lane.spans.findIndex((sp) => sp.id === spanId);
    if (idx >= 0) return { lane, span: lane.spans[idx], stageIndex: idx };
  }
  return null;
}

function findStageRange(
  lanes: WorkstreamSwimlane['lanes'],
  spanId: string | null
): SelectedStageRange | null {
  const found = findSpanInfo(lanes, spanId);
  if (!found) return null;
  const sp = found.span;
  return {
    id: sp.id,
    stage: sp.stage,
    startedMs: sp.started_ms,
    endedMs: sp.ended_ms,
    startedAt: sp.started_at,
    endedAt: sp.ended_at,
  };
}

function ParallelLanesSection({
  lanes,
  showHeader,
  open,
  expanded,
  winStart,
  winEnd,
  ticks,
  selectedSpanId,
  onToggleOpen,
  onSelectSpan,
  onOpenSubWorkstream,
}: {
  lanes: WorkstreamSwimlane['lanes'];
  showHeader: boolean;
  open: boolean;
  expanded: boolean;
  winStart: number;
  winEnd: number;
  ticks: { pct: number; label: string }[];
  selectedSpanId: string | null;
  onToggleOpen: () => void;
  onSelectSpan: (spanId: string) => void;
  onOpenSubWorkstream?: (slug: string) => void;
}) {
  if (lanes.length === 0) return null;
  return (
    <div className="space-y-1.5">
      {showHeader && (
        <button
          type="button"
          onClick={onToggleOpen}
          className="flex items-center gap-1 pt-1 text-[10px] font-medium uppercase tracking-wider text-[var(--ink-muted)] hover:text-[var(--ink-primary)]"
        >
          {open ? <ChevronDown className="h-3 w-3" /> : <ChevronRight className="h-3 w-3" />}
          Parallel Sub-Workstreams &amp; Todos ({lanes.length})
        </button>
      )}
      {(!showHeader || open) && (
        <div className={`space-y-1.5 ${expanded ? '' : 'max-h-[190px] overflow-y-auto pr-1'}`}>
          {lanes.map((lane) => (
            <ParallelLaneRow
              key={lane.id}
              lane={lane}
              winStart={winStart}
              winEnd={winEnd}
              ticks={ticks}
              selectedSpanId={selectedSpanId}
              onSelectSpan={onSelectSpan}
              onOpenSubWorkstream={onOpenSubWorkstream}
            />
          ))}
        </div>
      )}
    </div>
  );
}

export interface WorkstreamSwimlaneProps {
  swimlane: WorkstreamSwimlane;
  expanded?: boolean;
  onRequestExpand?: () => void;
  onOpenSubWorkstream?: (slug: string) => void;
  onStageRangeChange?: (range: SelectedStageRange | null) => void;
  resetSelectionSignal?: number;
}

export function WorkstreamSwimlaneView({
  swimlane,
  expanded = false,
  onRequestExpand,
  onOpenSubWorkstream,
  onStageRangeChange,
  resetSelectionSignal,
}: WorkstreamSwimlaneProps) {
  const [laneFilter, setLaneFilter] = useState<LaneFilter>('all');
  const [selectedSpanId, setSelectedSpanId] = useState<string | null>(null);
  const [parallelOpen, setParallelOpen] = useState(true);

  useEffect(() => {
    setLaneFilter('all');
    setSelectedSpanId(null);
    setParallelOpen(true);
    onStageRangeChange?.(null);
  }, [swimlane.workstream_id, onStageRangeChange]);

  useEffect(() => {
    if (resetSelectionSignal && resetSelectionSignal > 0) setSelectedSpanId(null);
  }, [resetSelectionSignal]);

  const primaryLane = useMemo(
    () => swimlane.lanes.find((l) => l.lane_kind === 'workstream') ?? swimlane.lanes[0] ?? null,
    [swimlane.lanes]
  );
  const childLanes = useMemo(
    () => swimlane.lanes.filter((l) => l.lane_kind === 'child_workstream'),
    [swimlane.lanes]
  );
  const todoLanes = useMemo(
    () => swimlane.lanes.filter((l) => l.lane_kind === 'todo'),
    [swimlane.lanes]
  );
  const primarySpans = useMemo(() => primaryLane?.spans ?? [], [primaryLane]);
  const bottleneckId = useMemo(() => findBottleneckSpanId(primarySpans), [primarySpans]);
  const axisTicks = useMemo(
    () => computeAxisTicks(swimlane.window_start_ms, swimlane.window_end_ms, 4),
    [swimlane.window_start_ms, swimlane.window_end_ms]
  );
  const selected = useMemo(
    () => findSpanInfo(swimlane.lanes, selectedSpanId),
    [swimlane.lanes, selectedSpanId]
  );

  const toggleSpan = (spanId: string) => {
    const nextId = selectedSpanId === spanId ? null : spanId;
    setSelectedSpanId(nextId);
    onStageRangeChange?.(findStageRange(swimlane.lanes, nextId));
  };

  const showStages = laneFilter === 'all' || laneFilter === 'stages';
  const visibleParallel =
    laneFilter === 'all'
      ? [...childLanes, ...todoLanes]
      : laneFilter === 'child_workstream'
        ? childLanes
        : laneFilter === 'todo'
          ? todoLanes
          : [];

  return (
    <div aria-label="Workstream stage duration swimlane" className="mt-4 space-y-3">
      <SwimlaneKpiStrip summary={swimlane.summary} />

      <StagePipelineStepper
        spans={primarySpans}
        totalWallMs={swimlane.summary.total_wall_ms}
        bottleneckId={bottleneckId}
        selectedSpanId={selectedSpanId}
        onToggleSpan={toggleSpan}
      />

      <SwimlaneToolbarAndAxis
        laneFilter={laneFilter}
        stageCount={primarySpans.length}
        childCount={childLanes.length}
        todoCount={todoLanes.length}
        ticks={axisTicks}
        expanded={expanded}
        onFilterChange={setLaneFilter}
        onRequestExpand={onRequestExpand}
      />

      {showStages && primaryLane && (
        <div
          aria-label="Stage waterfall rows"
          className={`space-y-1.5 ${expanded ? '' : 'max-h-[260px] overflow-y-auto pr-1'}`}
        >
          {primarySpans.map((sp, idx) => (
            <WaterfallStageRow
              key={sp.id}
              span={sp}
              stageIndex={idx}
              isBottleneck={bottleneckId === sp.id}
              activitySegments={primaryLane.activity_segments}
              markers={swimlane.markers}
              winStart={swimlane.window_start_ms}
              winEnd={swimlane.window_end_ms}
              ticks={axisTicks}
              isSelected={selectedSpanId === sp.id}
              isDimmed={selectedSpanId !== null && selectedSpanId !== sp.id}
              onSelect={() => toggleSpan(sp.id)}
            />
          ))}
        </div>
      )}

      <ParallelLanesSection
        lanes={visibleParallel}
        showHeader={showStages}
        open={parallelOpen}
        expanded={expanded}
        winStart={swimlane.window_start_ms}
        winEnd={swimlane.window_end_ms}
        ticks={axisTicks}
        selectedSpanId={selectedSpanId}
        onToggleOpen={() => setParallelOpen((v) => !v)}
        onSelectSpan={toggleSpan}
        onOpenSubWorkstream={onOpenSubWorkstream}
      />

      {swimlane.summary.truncated_todo_count > 0 && (
        <div className="text-[10px] text-[var(--ink-muted)]">
          Showing top {todoLanes.length} prioritized todo lanes ({swimlane.summary.truncated_todo_count} older
          inbox/low-priority todos omitted).
        </div>
      )}

      {selected && (
        <SelectedSpanInspector
          selected={selected}
          onClose={() => toggleSpan(selected.span.id)}
          onOpenSubWorkstream={onOpenSubWorkstream}
        />
      )}
    </div>
  );
}
