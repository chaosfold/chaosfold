import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { WorkstreamActivitySummary } from '../../types';
import { formatActiveDuration, WorkstreamTimelineSection } from './WorkstreamTimelineSection';
import {
  buildUnifiedTimeline,
  filterAndSortTimeline,
  type UnifiedTimelineEntry,
} from './workstreamModel';

function sampleSummary(overrides: Partial<WorkstreamActivitySummary> = {}): WorkstreamActivitySummary {
  return {
    workstream_id: 'ws_alpha',
    workstream_slug: 'alpha-stream',
    active_ms: 4_500_000, // 1h 15m
    active_source: 'transcript_turns',
    session_count: 3,
    unhydrated_chunk_count: 0,
    event_count: 14,
    milestone_count: 9,
    decision_count: 3,
    first_event_at: '2026-03-01T09:00:00Z',
    last_event_at: '2026-03-02T14:30:00Z',
    ...overrides,
  };
}

function sampleEntries(): UnifiedTimelineEntry[] {
  return [
    {
      id: 'tl:ev_2',
      category: 'milestone',
      badge: 'milestone',
      timestamp: '2026-03-02',
      title: 'Shipped day-grouped timeline',
      subtitle: '',
      details: 'Removed heuristic swimlane and verified turn attribution.',
      commitSha: 'abcdef123456',
      files: ['crates/app/src/workstream/activity_summary.rs'],
      refId: null,
      targets: ['arch.workstream'],
      whyReusable: '',
    },
    {
      id: 'ref:ref_1',
      category: 'doc',
      badge: 'doc',
      timestamp: '2026-03-01',
      title: 'design-spec',
      subtitle: 'Option A specification',
      details: '',
      commitSha: '',
      files: [],
      refId: 'ref_1',
      targets: [],
      whyReusable: '',
    },
    {
      id: 'lrn:lrn_1',
      category: 'learning',
      badge: 'pitfall',
      timestamp: '2026-03-01',
      title: 'Never attribute mixed session span to one workstream',
      subtitle: '',
      details: '',
      commitSha: '',
      files: [],
      refId: null,
      targets: [],
      whyReusable: 'Use chunk raw_workstream_id ranges instead.',
    },
  ];
}

describe('WorkstreamTimelineSection', () => {
  it('formats active burst durations cleanly without zero-padding distortion', () => {
    expect(formatActiveDuration(0)).toBe('< 1m');
    expect(formatActiveDuration(30_000)).toBe('< 1m');
    expect(formatActiveDuration(15 * 60_000)).toBe('15m');
    expect(formatActiveDuration(90 * 60_000)).toBe('1h 30m');
    expect(formatActiveDuration(26 * 3_600_000)).toBe('1d 2h');
  });

  it('filters out legacy stage_transition events and sorts mixed offsets & undated entries chronologically', () => {
    const entries = buildUnifiedTimeline(
      [
        {
          id: 'ev_real',
          scope_id: 'project:demo-lab',
          timestamp: '2026-03-01T10:00:00Z',
          workstream_id: 'ws_1',
          todo_id: null,
          kind: 'milestone',
          summary: 'Real milestone',
          details: '',
          files: [],
          commit_sha: '',
          metadata: {},
        },
        {
          id: 'ev_legacy',
          scope_id: 'project:demo-lab',
          timestamp: '2026-03-01T10:05:00Z',
          workstream_id: 'ws_1',
          todo_id: null,
          kind: 'stage_transition',
          summary: 'Legacy stage noise',
          details: '',
          files: [],
          commit_sha: '',
          metadata: {},
        },
      ],
      [],
      []
    );
    expect(entries).toHaveLength(1);
    expect(entries[0].title).toBe('Real milestone');

    const mixed: UnifiedTimelineEntry[] = [
      { ...sampleEntries()[0], id: 'e_na', timestamp: 'N/A' },
      { ...sampleEntries()[0], id: 'e_offset_early', timestamp: '2026-03-02T01:00:00+02:00' }, // Mar 1 23:00Z
      { ...sampleEntries()[0], id: 'e_utc_late', timestamp: '2026-03-02T00:30:00Z' },
      { ...sampleEntries()[0], id: 'e_frac', timestamp: '2026-03-02T00:30:00.500Z' },
      { ...sampleEntries()[0], id: 'e_bogus', timestamp: '2026-99-99' },
      { ...sampleEntries()[0], id: 'e_feb30', timestamp: '2026-02-30' },
      { ...sampleEntries()[0], id: 'e_empty', timestamp: '' },
    ];
    const desc = filterAndSortTimeline(mixed, 'all', 'desc');
    expect(desc.map((e) => e.id)).toEqual([
      'e_frac',
      'e_utc_late',
      'e_offset_early',
      'e_bogus',
      'e_empty',
      'e_feb30',
      'e_na',
    ]);
    const asc = filterAndSortTimeline(mixed, 'all', 'asc');
    expect(asc.map((e) => e.id)).toEqual([
      'e_offset_early',
      'e_utc_late',
      'e_frac',
      'e_bogus',
      'e_empty',
      'e_feb30',
      'e_na',
    ]);

    // Grouping undated/bogus/feb30/empty entries never emits duplicate Undated headers or rolled-over dates
    render(
      <WorkstreamTimelineSection
        workstreamId="ws_edge"
        workstreamSlug="edge-stream"
        visibleTimeline={desc}
        activitySummary={sampleSummary({
          active_source: 'none',
          first_event_at: '2026-03-01T10:00:01Z',
          last_event_at: '2026-03-01T10:00:45Z',
        })}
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
    const undatedLabels = screen.getAllByText('Undated');
    expect(undatedLabels).toHaveLength(1);
    expect(undatedLabels[0].parentElement).toHaveTextContent('Undated4');
  });

  it('renders Active Stats strip, day-grouped feed, closes modal on nav/Escape/scope switch', () => {
    const onFilterChange = vi.fn();
    const onToggleSort = vi.fn();
    const onToggleExpand = vi.fn();
    const onOpenRef = vi.fn();
    const onOpenMemory = vi.fn();

    const { rerender } = render(
      <WorkstreamTimelineSection
        workstreamId="ws_alpha"
        workstreamSlug="alpha-stream"
        scopeGen={1}
        visibleTimeline={sampleEntries()}
        activitySummary={sampleSummary()}
        tlFilter="all"
        tlSort="desc"
        expandedIds={{ 'tl:ev_2': true }}
        onFilterChange={onFilterChange}
        onToggleSort={onToggleSort}
        onToggleExpand={onToggleExpand}
        onOpenRef={onOpenRef}
        onOpenMemory={onOpenMemory}
      />
    );

    const stats = screen.getByLabelText('Workstream activity summary');
    expect(stats).toHaveTextContent('Active 1h 15m');
    expect(stats).toHaveTextContent('3 sessions');
    expect(stats).toHaveTextContent('9 milestones · 3 decisions · 14 events');
    expect(screen.getByText('Shipped day-grouped timeline')).toBeInTheDocument();
    expect(screen.getAllByText('2026-03-02').length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText('2026-03-01').length).toBeGreaterThanOrEqual(1);

    fireEvent.click(screen.getByRole('button', { name: 'Milestones' }));
    expect(onFilterChange).toHaveBeenCalledWith('milestone');
    fireEvent.click(screen.getByRole('button', { name: /Latest First/ }));
    expect(onToggleSort).toHaveBeenCalledTimes(1);

    // Expand modal opens, Escape closes cleanly, and subtitle reflects loaded timeline events (1 of 14)
    fireEvent.click(screen.getByRole('button', { name: 'Expand Iteration Timeline' }));
    const escDialog = screen.getByRole('dialog', { name: 'Iteration Timeline (3)' });
    expect(escDialog).toHaveTextContent('recent loaded timeline events (1 of 14)');
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    // Expand modal again, clicking Read Document inside modal closes modal and forwards refId!
    fireEvent.click(screen.getByRole('button', { name: 'Expand Iteration Timeline' }));
    const dialog = screen.getByRole('dialog', { name: 'Iteration Timeline (3)' });
    expect(dialog).toBeInTheDocument();
    const modalDocBtns = screen.getAllByRole('button', { name: 'Read Document →' });
    fireEvent.click(modalDocBtns[modalDocBtns.length - 1]);
    expect(onOpenRef).toHaveBeenCalledWith('ref_1');
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    // Expand modal again, clicking memory chip closes modal and forwards key!
    fireEvent.click(screen.getByRole('button', { name: 'Expand Iteration Timeline' }));
    const memBtns = screen.getAllByRole('button', { name: 'arch.workstream' });
    fireEvent.click(memBtns[memBtns.length - 1]);
    expect(onOpenMemory).toHaveBeenCalledWith('arch.workstream');
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    // Open modal again, then switch scopeGen with SAME workstreamId -> modal resets cleanly!
    fireEvent.click(screen.getByRole('button', { name: 'Expand Iteration Timeline' }));
    expect(screen.getByRole('dialog', { name: 'Iteration Timeline (3)' })).toBeInTheDocument();
    rerender(
      <WorkstreamTimelineSection
        workstreamId="ws_alpha"
        workstreamSlug="alpha-stream"
        scopeGen={2}
        visibleTimeline={[]}
        activitySummary={sampleSummary({
          workstream_id: 'ws_alpha',
          workstream_slug: 'alpha-stream',
          active_ms: 0,
          active_source: 'unhydrated_chunks',
          session_count: 1,
          unhydrated_chunk_count: 2,
          event_count: 0,
          milestone_count: 0,
          decision_count: 0,
          first_event_at: null,
          last_event_at: null,
        })}
        tlFilter="all"
        tlSort="asc"
        expandedIds={{}}
        onFilterChange={onFilterChange}
        onToggleSort={onToggleSort}
        onToggleExpand={onToggleExpand}
        onOpenRef={onOpenRef}
        onOpenMemory={onOpenMemory}
      />
    );
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    const betaStats = screen.getByLabelText('Workstream activity summary');
    expect(betaStats).toHaveTextContent('Active Unhydrated');
    expect(betaStats).toHaveTextContent('2 unhydrated chunks');
    expect(screen.getByText('No iteration events match this filter yet.')).toBeInTheDocument();
  });
});
