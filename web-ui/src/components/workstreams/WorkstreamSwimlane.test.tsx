import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { WorkstreamSwimlane } from '../../types';
import {
  clipActivityToSpan,
  computeAxisTicks,
  findBottleneckSpanId,
  formatDurationMs,
  formatPercent,
  spanGeometry,
  statusToneClasses,
} from './swimlaneFormat';
import { WorkstreamArtifactsSection } from './WorkstreamArtifactsSection';
import { WorkstreamSwimlaneView } from './WorkstreamSwimlane';
import { WorkstreamTimelineSection } from './WorkstreamTimelineSection';

const BASE_MS = Date.parse('2026-03-01T00:00:00.000Z');
const HOUR = 3_600_000;

function sampleSwimlane(overrides: Partial<WorkstreamSwimlane> = {}): WorkstreamSwimlane {
  return {
    workstream_id: 'ws_01SWIMUI',
    workstream_slug: 'alpha-swim',
    window_start: '2026-03-01T00:00:00.000Z',
    window_end: '2026-03-01T08:00:00.000Z',
    window_start_ms: BASE_MS,
    window_end_ms: BASE_MS + 8 * HOUR,
    summary: {
      total_wall_ms: 8 * HOUR,
      total_active_ms: 2 * HOUR,
      total_blocked_ms: HOUR,
      efficiency_ratio: 0.25,
      stage_count: 3,
      session_count: 2,
      transition_count: 4,
      active_source: 'transcript_session',
      has_explicit_transitions: true,
      truncated_todo_count: 2,
    },
    stage_totals: [
      {
        stage: 'Design',
        status: 'planned',
        wall_ms: 2 * HOUR,
        active_ms: 0,
        blocked_ms: 0,
        span_count: 1,
        share_of_wall: 0.25,
      },
      {
        stage: 'Implementation',
        status: 'active',
        wall_ms: 5 * HOUR,
        active_ms: 2 * HOUR,
        blocked_ms: 0,
        span_count: 1,
        share_of_wall: 0.625,
      },
      {
        stage: 'Blocked',
        status: 'blocked',
        wall_ms: HOUR,
        active_ms: 0,
        blocked_ms: HOUR,
        span_count: 1,
        share_of_wall: 0.125,
      },
    ],
    lanes: [
      {
        id: 'ws_01SWIMUI',
        lane_kind: 'workstream',
        label: 'Alpha Swimlane',
        slug: 'alpha-swim',
        status: 'active',
        wall_ms: 8 * HOUR,
        active_ms: 2 * HOUR,
        blocked_ms: HOUR,
        spans: [
          {
            id: 'sp_design',
            stage: 'Design',
            status: 'planned',
            started_at: '2026-03-01T00:00:00.000Z',
            ended_at: '2026-03-01T02:00:00.000Z',
            started_ms: BASE_MS,
            ended_ms: BASE_MS + 2 * HOUR,
            wall_ms: 2 * HOUR,
            active_ms: 0,
            blocked_ms: 0,
            ongoing: false,
            event_count: 1,
          },
          {
            id: 'sp_impl',
            stage: 'Implementation',
            status: 'active',
            started_at: '2026-03-01T02:00:00.000Z',
            ended_at: '2026-03-01T07:00:00.000Z',
            started_ms: BASE_MS + 2 * HOUR,
            ended_ms: BASE_MS + 7 * HOUR,
            wall_ms: 5 * HOUR,
            active_ms: 2 * HOUR,
            blocked_ms: 0,
            ongoing: false,
            event_count: 3,
          },
          {
            id: 'sp_blocked',
            stage: 'Blocked',
            status: 'blocked',
            started_at: '2026-03-01T07:00:00.000Z',
            ended_at: '2026-03-01T08:00:00.000Z',
            started_ms: BASE_MS + 7 * HOUR,
            ended_ms: BASE_MS + 8 * HOUR,
            wall_ms: HOUR,
            active_ms: 0,
            blocked_ms: HOUR,
            ongoing: true,
            event_count: 1,
          },
        ],
        activity_segments: [
          {
            started_at: '2026-03-01T02:30:00.000Z',
            ended_at: '2026-03-01T04:30:00.000Z',
            started_ms: BASE_MS + 2.5 * HOUR,
            ended_ms: BASE_MS + 4.5 * HOUR,
            duration_ms: 2 * HOUR,
            source: 'transcript_session',
          },
        ],
      },
      {
        id: 'ws_01CHILD1',
        lane_kind: 'child_workstream',
        label: 'Child Backend',
        slug: 'child-backend',
        status: 'done',
        wall_ms: 3 * HOUR,
        active_ms: HOUR,
        blocked_ms: 0,
        spans: [
          {
            id: 'sp_child',
            stage: 'Done',
            status: 'done',
            started_at: '2026-03-01T02:00:00.000Z',
            ended_at: '2026-03-01T05:00:00.000Z',
            started_ms: BASE_MS + 2 * HOUR,
            ended_ms: BASE_MS + 5 * HOUR,
            wall_ms: 3 * HOUR,
            active_ms: HOUR,
            blocked_ms: 0,
            ongoing: false,
            event_count: 2,
          },
        ],
        activity_segments: [],
      },
      {
        id: 'tod_01TASK',
        lane_kind: 'todo',
        label: 'Ship swimlane UI',
        status: 'in_progress',
        wall_ms: 4 * HOUR,
        active_ms: HOUR,
        blocked_ms: 0,
        spans: [
          {
            id: 'sp_todo',
            stage: 'In Progress',
            status: 'in_progress',
            started_at: '2026-03-01T03:00:00.000Z',
            ended_at: '2026-03-01T07:00:00.000Z',
            started_ms: BASE_MS + 3 * HOUR,
            ended_ms: BASE_MS + 7 * HOUR,
            wall_ms: 4 * HOUR,
            active_ms: HOUR,
            blocked_ms: 0,
            ongoing: true,
            event_count: 1,
          },
        ],
        activity_segments: [],
      },
    ],
    markers: [
      {
        id: 'tml_1',
        timestamp: '2026-03-01T02:00:00.000Z',
        timestamp_ms: BASE_MS + 2 * HOUR,
        kind: 'milestone',
        stage: 'Implementation',
        summary: 'Started implementation',
        lane_id: 'ws_01SWIMUI',
      },
    ],
    ...overrides,
  };
}

describe('swimlaneFormat helpers', () => {
  it('formats durations, percents, axis ticks, and clamped span geometry', () => {
    expect(formatDurationMs(0)).toBe('0m');
    expect(formatDurationMs(25_000)).toBe('25s');
    expect(formatDurationMs(14 * 60_000)).toBe('14m');
    expect(formatDurationMs(2 * HOUR + 15 * 60_000)).toBe('2h 15m');
    expect(formatDurationMs(3 * 24 * HOUR + 4 * HOUR)).toBe('3d 4h');
    expect(formatPercent(0.256)).toBe('26%');
    expect(formatPercent(Number.NaN)).toBe('0%');

    const ticks = computeAxisTicks(BASE_MS, BASE_MS + 8 * HOUR, 5);
    expect(ticks).toHaveLength(5);
    expect(ticks[0].pct).toBe(0);
    expect(ticks[4].pct).toBe(100);

    const geom = spanGeometry(BASE_MS + 2 * HOUR, BASE_MS + 6 * HOUR, BASE_MS, BASE_MS + 8 * HOUR);
    expect(geom.leftPct).toBeCloseTo(25, 2);
    expect(geom.widthPct).toBeCloseTo(50, 2);

    const sw = sampleSwimlane();
    const clipped = clipActivityToSpan(
      sw.lanes[0].activity_segments,
      BASE_MS + 2 * HOUR,
      BASE_MS + 7 * HOUR
    );
    expect(clipped).toHaveLength(1);
    expect(clipped[0].leftPct).toBeCloseTo(10, 1);
    expect(clipped[0].widthPct).toBeCloseTo(40, 1);
    expect(findBottleneckSpanId(sw.lanes[0].spans)).toBe('sp_impl');
    expect(statusToneClasses('active', 0).dot).not.toBe(statusToneClasses('active', 1).dot);
    expect(statusToneClasses('blocked', 0).isBlocked).toBe(true);
  });
});

describe('WorkstreamSwimlaneView', () => {
  it('renders KPIs, Stage Pipeline with bottleneck, per-stage waterfall rows, parallel lanes, and inspector', () => {
    const onOpenSub = vi.fn();
    const onRange = vi.fn();
    const sw = sampleSwimlane();
    render(
      <WorkstreamSwimlaneView
        swimlane={sw}
        onOpenSubWorkstream={onOpenSub}
        onStageRangeChange={onRange}
      />
    );

    // KPI summary
    expect(screen.getByText('Wall Time')).toBeInTheDocument();
    expect(screen.getAllByText('8h').length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText('25%').length).toBeGreaterThanOrEqual(2);
    expect(screen.getByText('2 sessions · bursts')).toBeInTheDocument();
    expect(screen.getByText('Stage Events')).toBeInTheDocument();
    expect(screen.getByText(/2 older inbox\/low-priority todos omitted/i)).toBeInTheDocument();

    // Stage Pipeline Stepper highlights slowest stage + renders 3 distinct waterfall stage rows
    expect(screen.getByText('Slowest')).toBeInTheDocument();
    expect(document.querySelectorAll('[data-lane-kind="stage_row"]')).toHaveLength(3);
    expect(screen.getByText('Child Backend')).toBeInTheDocument();
    expect(screen.getByText('Ship swimlane UI')).toBeInTheDocument();

    // Click a stage card in the pipeline -> selects stage & emits range for Feed filtering
    fireEvent.click(screen.getByTitle(/Implementation \(active\): Wall 5h/i));
    expect(onRange).toHaveBeenLastCalledWith(
      expect.objectContaining({ id: 'sp_impl', stage: 'Implementation' })
    );
    expect(
      screen.getByRole('region', { name: 'Selected swimlane span details' })
    ).toHaveTextContent('Alpha Swimlane · Implementation');

    // Filter to Todos only
    fireEvent.click(screen.getByRole('button', { name: 'Todos (1)' }));
    expect(screen.getByText('Ship swimlane UI')).toBeInTheDocument();
    expect(screen.queryByText('Child Backend')).not.toBeInTheDocument();
    expect(document.querySelectorAll('[data-lane-kind="stage_row"]')).toHaveLength(0);

    // Back to All and inspect child span -> click Open Sub-Workstream
    fireEvent.click(screen.getByRole('button', { name: 'All (5)' }));
    fireEvent.click(screen.getByTitle(/Done \(done\) · Wall 3h/i));
    const inspector = screen.getByRole('region', { name: 'Selected swimlane span details' });
    expect(inspector).toHaveTextContent('Child Backend · Done');
    expect(inspector).toHaveTextContent('Wall 3h · Active 1h (33%)');

    fireEvent.click(screen.getByRole('button', { name: /Open Sub-Workstream/i }));
    expect(onOpenSub).toHaveBeenCalledWith('child-backend');

    // Close inspector clears selection & notifies parent
    fireEvent.click(screen.getByRole('button', { name: 'Close span details' }));
    expect(
      screen.queryByRole('region', { name: 'Selected swimlane span details' })
    ).not.toBeInTheDocument();
    expect(onRange).toHaveBeenLastCalledWith(null);

    // Parallel Sub-Workstreams & Todos collapsible header hides/shows parallel lanes
    fireEvent.click(screen.getByRole('button', { name: /Parallel Sub-Workstreams & Todos \(2\)/i }));
    expect(screen.queryByText('Child Backend')).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Parallel Sub-Workstreams & Todos \(2\)/i }));
    expect(screen.getByText('Child Backend')).toBeInTheDocument();
  });

  it('resets local filter when switching workstream_id while preserving filter on same-id refresh', () => {
    const sw1 = sampleSwimlane();
    const { rerender } = render(<WorkstreamSwimlaneView swimlane={sw1} />);

    fireEvent.click(screen.getByRole('button', { name: 'Todos (1)' }));
    expect(document.querySelectorAll('[data-lane-kind="stage_row"]')).toHaveLength(0);
    // Open a span inspector on the todo lane and verify live SSE refresh updates its metrics in place
    fireEvent.click(screen.getByTitle(/In Progress \(in_progress\) · Wall 4h/i));
    expect(
      screen.getByRole('region', { name: 'Selected swimlane span details' })
    ).toHaveTextContent('Wall 4h');

    // Same workstream refresh (e.g. SSE refreshTick) MUST preserve user lane filter AND refresh inspector metrics
    const refreshedLanes = sw1.lanes.map((l) =>
      l.id === 'tod_01TASK'
        ? {
            ...l,
            wall_ms: 6 * HOUR,
            spans: l.spans.map((sp) => (sp.id === 'sp_todo' ? { ...sp, wall_ms: 6 * HOUR } : sp)),
          }
        : l
    );
    rerender(
      <WorkstreamSwimlaneView
        swimlane={sampleSwimlane({
          summary: { ...sw1.summary, total_wall_ms: 9 * HOUR },
          lanes: refreshedLanes,
        })}
      />
    );
    expect(document.querySelectorAll('[data-lane-kind="stage_row"]')).toHaveLength(0);
    expect(
      screen.getByRole('region', { name: 'Selected swimlane span details' })
    ).toHaveTextContent('Wall 6h');

    // Switching to another workstream resets lane filter & selected inspector cleanly
    rerender(
      <WorkstreamSwimlaneView
        swimlane={sampleSwimlane({
          workstream_id: 'ws_02OTHER',
          workstream_slug: 'other-stream',
        })}
      />
    );
    expect(document.querySelectorAll('[data-lane-kind="stage_row"]')).toHaveLength(3);
    expect(
      screen.queryByRole('region', { name: 'Selected swimlane span details' })
    ).not.toBeInTheDocument();
  });

  it('filters WorkstreamTimelineSection feed when clicking a stage in Swimlane and clears cleanly', () => {
    const sw = sampleSwimlane();
    render(
      <WorkstreamTimelineSection
        swimlane={sw}
        visibleTimeline={[
          {
            id: 'ev_disc',
            category: 'milestone',
            badge: 'milestone',
            timestamp: '2026-03-01T01:00:00.000Z',
            title: 'Discovery Event',
            subtitle: '',
            details: '',
            commitSha: '',
            files: [],
            refId: null,
            targets: [],
            whyReusable: '',
          },
          {
            id: 'ev_impl',
            category: 'milestone',
            badge: 'milestone',
            timestamp: '2026-03-01T04:00:00.000Z',
            title: 'Implementation Event',
            subtitle: '',
            details: '',
            commitSha: '',
            files: [],
            refId: null,
            targets: [],
            whyReusable: '',
          },
        ]}
        tlFilter="all"
        tlSort="desc"
        expandedIds={{}}
        onFilterChange={vi.fn()}
        onToggleSort={vi.fn()}
        onToggleExpand={vi.fn()}
        onOpenRef={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    expect(screen.getByText('Discovery Event')).toBeInTheDocument();
    expect(screen.getByText('Implementation Event')).toBeInTheDocument();

    fireEvent.click(screen.getByTitle(/Implementation \(active\): Wall 5h/i));
    expect(screen.getByText('Implementation Event')).toBeInTheDocument();
    expect(screen.queryByText('Discovery Event')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Show all events/i }));
    expect(screen.getByText('Discovery Event')).toBeInTheDocument();
    expect(screen.getByText('Implementation Event')).toBeInTheDocument();

    // Expand swimlane modal & close with Escape, and expand full timeline modal
    fireEvent.click(screen.getByRole('button', { name: 'Expand swimlane modal' }));
    expect(screen.getByRole('dialog', { name: 'Workstream Stage Swimlane' })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(
      screen.queryByRole('dialog', { name: 'Workstream Stage Swimlane' })
    ).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Expand Iteration Timeline' }));
    expect(screen.getByRole('dialog', { name: 'Iteration Timeline (2)' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Close Iteration Timeline (2)' }));
    expect(
      screen.queryByRole('dialog', { name: 'Iteration Timeline (2)' })
    ).not.toBeInTheDocument();
  });

  it('supports collapse and full-screen expand modal on WorkstreamArtifactsSection', () => {
    render(
      <WorkstreamArtifactsSection
        workstreamId="ws_01SWIMUI"
        structuredArtifacts={[
          {
            asset_id: 'ast_1',
            uri: 'data://ws/alpha/metrics',
            shorthand: '@ws/metrics',
            name: 'metrics',
            title: 'Metrics',
            description: 'Latency metrics',
            kind: 'structured_dataset',
            version: 'v1',
            sql_table: 'ws_metrics',
            row_count: 10,
            byte_size: 1024,
            columns: ['p99_ms'],
            pk_columns: [],
            versions: [{ version: 'v1' }],
            derived_from: [],
            scope_id: 'project:demo-lab',
            updated_at: '2026-03-01T01:00:00.000Z',
          },
        ]}
        artifactState={{ uri: null, version: '', preview: null }}
        onTogglePreview={vi.fn()}
      />
    );

    expect(screen.getByText('@ws/metrics')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Structured Artifacts \(1\)/i }));
    expect(screen.queryByText('@ws/metrics')).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Structured Artifacts \(1\)/i }));
    expect(screen.getByText('@ws/metrics')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Expand Structured Artifacts' }));
    expect(screen.getByRole('dialog', { name: 'Structured Artifacts (1)' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Close Structured Artifacts (1)' }));
    expect(
      screen.queryByRole('dialog', { name: 'Structured Artifacts (1)' })
    ).not.toBeInTheDocument();
  });
});
