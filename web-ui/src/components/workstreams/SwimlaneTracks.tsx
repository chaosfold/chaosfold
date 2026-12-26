import { CheckSquare, Flame, GitBranch, X } from 'lucide-react';
import { useMemo } from 'react';
import { formatShortDate } from '../../lib/api';
import type {
  SwimlaneActivitySegment,
  SwimlaneLane,
  SwimlaneMarker,
  SwimlaneSpan,
} from '../../types';
import {
  clipActivityToSpan,
  formatDurationMs,
  formatPercent,
  spanGeometry,
  statusToneClasses,
} from './swimlaneFormat';

export interface SelectedSpanInfo {
  lane: SwimlaneLane;
  span: SwimlaneSpan;
  stageIndex: number;
}

export const BLOCKED_HATCH_STYLE = {
  backgroundImage:
    'repeating-linear-gradient(-45deg, rgba(244,63,94,0.16), rgba(244,63,94,0.16) 6px, transparent 6px, transparent 12px)',
};

function GridLinesOverlay({ ticks }: { ticks: { pct: number; label: string }[] }) {
  return (
    <>
      {ticks.slice(1, -1).map((tk, i) => (
        <span
          key={i}
          style={{ left: `${tk.pct}%` }}
          className="pointer-events-none absolute inset-y-0 border-l border-dashed border-[var(--border-hairline)]/80"
        />
      ))}
    </>
  );
}

function DurationMetricsColumn({
  wallMs,
  activeMs,
  blockedMs,
}: {
  wallMs: number;
  activeMs: number;
  blockedMs: number;
}) {
  return (
    <div className="flex shrink-0 items-center justify-end gap-1.5 text-right font-mono-code text-[10px] sm:w-28 sm:flex-col sm:items-end sm:gap-0">
      <span className="font-semibold text-[var(--ink-primary)]">{formatDurationMs(wallMs)}</span>
      {blockedMs > 0 ? (
        <span className="text-rose-600 dark:text-rose-300">{formatDurationMs(blockedMs)} blk</span>
      ) : activeMs > 0 ? (
        <span className="text-indigo-600 dark:text-indigo-300">{formatDurationMs(activeMs)} act</span>
      ) : (
        <span className="text-[var(--ink-muted)]">idle</span>
      )}
    </div>
  );
}

export function WaterfallStageRow({
  span,
  stageIndex,
  isBottleneck,
  activitySegments,
  markers,
  winStart,
  winEnd,
  ticks,
  isSelected,
  isDimmed,
  onSelect,
}: {
  span: SwimlaneSpan;
  stageIndex: number;
  isBottleneck: boolean;
  activitySegments: SwimlaneActivitySegment[];
  markers: SwimlaneMarker[];
  winStart: number;
  winEnd: number;
  ticks: { pct: number; label: string }[];
  isSelected: boolean;
  isDimmed: boolean;
  onSelect: () => void;
}) {
  const tone = statusToneClasses(span.status, stageIndex);
  const { leftPct, widthPct } = spanGeometry(span.started_ms, span.ended_ms, winStart, winEnd);
  const activeSlices = useMemo(
    () => clipActivityToSpan(activitySegments, span.started_ms, span.ended_ms),
    [activitySegments, span.started_ms, span.ended_ms]
  );
  const rowMarkers = useMemo(
    () =>
      markers.filter(
        (mk) => mk.timestamp_ms >= span.started_ms && mk.timestamp_ms <= span.ended_ms
      ),
    [markers, span.started_ms, span.ended_ms]
  );

  return (
    <div
      data-lane-kind="stage_row"
      className={`flex flex-col gap-1.5 rounded-xl border px-2.5 py-1.5 transition sm:flex-row sm:items-center sm:gap-3 ${
        isSelected
          ? 'border-indigo-500/50 bg-indigo-500/6'
          : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)]/55'
      } ${isDimmed ? 'opacity-45' : 'opacity-100'}`}
    >
      <div className="flex min-w-0 items-center justify-between gap-2 sm:w-48 sm:shrink-0">
        <button
          type="button"
          onClick={onSelect}
          className="flex min-w-0 flex-1 items-center gap-1.5 text-left"
          title={`${span.stage} · ${span.event_count} event(s)`}
        >
          <span
            className={`inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-full text-[9px] font-bold ${tone.badge}`}
          >
            {stageIndex + 1}
          </span>
          <span className="truncate text-xs font-medium text-[var(--ink-primary)]">
            {span.stage}
          </span>
          {isBottleneck && <Flame className="h-3 w-3 shrink-0 text-amber-500" />}
        </button>
        <div className="sm:hidden">
          <DurationMetricsColumn
            wallMs={span.wall_ms}
            activeMs={span.active_ms}
            blockedMs={span.blocked_ms}
          />
        </div>
      </div>

      <div className="relative h-7 min-w-0 flex-1 overflow-hidden rounded-lg bg-[var(--bg-surface)] ring-1 ring-[var(--border-hairline)]">
        <GridLinesOverlay ticks={ticks} />

        <button
          type="button"
          onClick={onSelect}
          style={{
            left: `${leftPct}%`,
            width: `${widthPct}%`,
            ...(tone.isBlocked ? BLOCKED_HATCH_STYLE : {}),
          }}
          title={`${span.stage} (${span.status}) · Wall ${formatDurationMs(span.wall_ms)} · Active ${formatDurationMs(span.active_ms)}`}
          className={`absolute inset-y-1 flex items-center overflow-hidden rounded-md border px-1 text-left transition ${tone.bar} ${
            isSelected ? tone.barSelected : ''
          } ${span.ongoing ? 'border-dashed' : ''}`}
        >
          {activeSlices.map((sl, i) => (
            <span
              key={i}
              style={{ left: `${sl.leftPct}%`, width: `${sl.widthPct}%` }}
              className={`pointer-events-none absolute inset-y-0 ${tone.activeFill}`}
            />
          ))}
          {widthPct >= 10 && (
            <span className="relative z-10 max-w-full truncate rounded bg-[var(--bg-surface)]/85 px-1.5 py-0.2 font-mono-code text-[10px] font-medium text-[var(--ink-primary)]">
              {formatDurationMs(span.wall_ms)}
            </span>
          )}
        </button>

        {rowMarkers.map((mk) => {
          const { leftPct: mkLeft } = spanGeometry(mk.timestamp_ms, mk.timestamp_ms, winStart, winEnd);
          return (
            <span
              key={mk.id}
              style={{ left: `${mkLeft}%` }}
              title={`${mk.kind}: ${mk.summary} (${formatShortDate(mk.timestamp)})`}
              className="pointer-events-none absolute top-0.5 z-20 h-1.5 w-1.5 -translate-x-1/2 rotate-45 bg-amber-500 shadow-xs"
            />
          );
        })}
      </div>

      <div className="hidden sm:block">
        <DurationMetricsColumn
          wallMs={span.wall_ms}
          activeMs={span.active_ms}
          blockedMs={span.blocked_ms}
        />
      </div>
    </div>
  );
}

export function ParallelLaneRow({
  lane,
  winStart,
  winEnd,
  ticks,
  selectedSpanId,
  onSelectSpan,
  onOpenSubWorkstream,
}: {
  lane: SwimlaneLane;
  winStart: number;
  winEnd: number;
  ticks: { pct: number; label: string }[];
  selectedSpanId: string | null;
  onSelectSpan: (spanId: string) => void;
  onOpenSubWorkstream?: (slug: string) => void;
}) {
  const icon =
    lane.lane_kind === 'child_workstream' ? (
      <GitBranch className="h-3.5 w-3.5 shrink-0 text-sky-500" />
    ) : (
      <CheckSquare className="h-3.5 w-3.5 shrink-0 text-emerald-500" />
    );

  return (
    <div
      data-lane-kind={lane.lane_kind}
      className="flex flex-col gap-1.5 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/45 px-2.5 py-1.5 sm:flex-row sm:items-center sm:gap-3"
    >
      <div className="flex min-w-0 items-center justify-between gap-2 sm:w-48 sm:shrink-0">
        <div className="flex min-w-0 flex-1 items-center gap-1.5">
          {icon}
          {lane.lane_kind === 'child_workstream' && lane.slug && onOpenSubWorkstream ? (
            <button
              type="button"
              onClick={() => onOpenSubWorkstream(lane.slug!)}
              className="truncate text-left text-xs font-medium text-indigo-700 hover:underline dark:text-indigo-300"
              title={`Open sub-workstream ${lane.slug}`}
            >
              {lane.label}
            </button>
          ) : (
            <span className="truncate text-xs font-medium text-[var(--ink-primary)]" title={lane.label}>
              {lane.label}
            </span>
          )}
        </div>
        <div className="sm:hidden">
          <DurationMetricsColumn
            wallMs={lane.wall_ms}
            activeMs={lane.active_ms}
            blockedMs={lane.blocked_ms}
          />
        </div>
      </div>

      <div className="relative h-7 min-w-0 flex-1 overflow-hidden rounded-lg bg-[var(--bg-surface)] ring-1 ring-[var(--border-hairline)]">
        <GridLinesOverlay ticks={ticks} />
        {lane.spans.map((sp, idx) => {
          const { leftPct, widthPct } = spanGeometry(sp.started_ms, sp.ended_ms, winStart, winEnd);
          const tone = statusToneClasses(sp.status, idx);
          const isSelected = selectedSpanId === sp.id;
          return (
            <button
              key={sp.id}
              type="button"
              onClick={() => onSelectSpan(sp.id)}
              style={{
                left: `${leftPct}%`,
                width: `${widthPct}%`,
                ...(tone.isBlocked ? BLOCKED_HATCH_STYLE : {}),
              }}
              title={`${sp.stage} (${sp.status}) · Wall ${formatDurationMs(sp.wall_ms)} · Active ${formatDurationMs(sp.active_ms)}`}
              className={`absolute inset-y-1 flex items-center overflow-hidden rounded-md border px-1 text-left transition ${tone.bar} ${
                isSelected ? tone.barSelected : ''
              } ${sp.ongoing ? 'border-dashed' : ''}`}
            >
              {widthPct >= 11 && (
                <span className="max-w-full truncate rounded bg-[var(--bg-surface)]/85 px-1.5 py-0.2 text-[10px] font-medium text-[var(--ink-primary)]">
                  {sp.stage}
                </span>
              )}
            </button>
          );
        })}
      </div>

      <div className="hidden sm:block">
        <DurationMetricsColumn
          wallMs={lane.wall_ms}
          activeMs={lane.active_ms}
          blockedMs={lane.blocked_ms}
        />
      </div>
    </div>
  );
}

export function SelectedSpanInspector({
  selected,
  onClose,
  onOpenSubWorkstream,
}: {
  selected: SelectedSpanInfo;
  onClose: () => void;
  onOpenSubWorkstream?: (slug: string) => void;
}) {
  const { lane, span } = selected;
  const util = span.wall_ms > 0 ? span.active_ms / span.wall_ms : 0;
  return (
    <div
      role="region"
      aria-label="Selected swimlane span details"
      className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-indigo-500/30 bg-indigo-500/8 px-3 py-2 text-xs"
    >
      <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
        <span className="truncate font-semibold text-[var(--ink-primary)]">
          {lane.label} · {span.stage}
        </span>
        <span className="rounded bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px] font-medium uppercase text-[var(--ink-secondary)]">
          {span.status}
          {span.ongoing ? ' (ongoing)' : ''}
        </span>
        <span className="text-[11px] text-[var(--ink-secondary)]">
          {formatShortDate(span.started_at)} → {span.ongoing ? 'Now' : formatShortDate(span.ended_at)}
        </span>
        <span className="font-mono-code text-[11px] text-[var(--ink-primary)]">
          Wall {formatDurationMs(span.wall_ms)} · Active {formatDurationMs(span.active_ms)} (
          {formatPercent(util)})
          {span.blocked_ms > 0 ? ` · Blocked ${formatDurationMs(span.blocked_ms)}` : ''}
        </span>
      </div>
      <div className="flex items-center gap-2">
        {lane.lane_kind === 'child_workstream' && lane.slug && onOpenSubWorkstream && (
          <button
            type="button"
            onClick={() => onOpenSubWorkstream(lane.slug!)}
            className="rounded-md bg-indigo-600 px-2 py-0.5 text-[11px] font-medium text-white hover:bg-indigo-500"
          >
            Open Sub-Workstream →
          </button>
        )}
        <button
          type="button"
          onClick={onClose}
          aria-label="Close span details"
          className="rounded p-0.5 text-[var(--ink-muted)] hover:bg-[var(--bg-surface)] hover:text-[var(--ink-primary)]"
        >
          <X className="h-3.5 w-3.5" />
        </button>
      </div>
    </div>
  );
}
