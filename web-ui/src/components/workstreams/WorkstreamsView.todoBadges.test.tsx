import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { WorkstreamsView } from '../WorkstreamsView';
import { api } from '../../lib/api';
import type { Todo } from '../../types';
import { makeSummary, makeWorkstream, makeTodo } from '../../test/workstreams/workstreamsFixtures';

describe('WorkstreamsView todo modals, badges & pin/blockers', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [],
      domain_counts: {},
      nodes: [],
      edges: [],
    });
  });

  it('shows compact todo summary preview, opens full Markdown modal, preserves it across SSE, and resets on workstream switch', async () => {
    const longMd =
      '# Associative Recall Spec\n\n' +
      'Detailed design notes covering activation thresholds, latency budgets, and non-intrusive context injection. '.repeat(
        3
      );
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({ slug: 'ws-alpha', title: 'Alpha Stream' }),
        makeSummary({ slug: 'ws-beta', title: 'Beta Stream' }),
      ],
    });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: makeWorkstream({
        id: slug === 'ws-alpha' ? 'ws_a' : 'ws_b',
        slug,
        title: slug === 'ws-alpha' ? 'Alpha Stream' : 'Beta Stream',
      }),
      refs_total: 0,
      refs_preview: [],
      todos:
        slug === 'ws-alpha'
          ? [
              makeTodo({
                id: 'tod_md_ws',
                workstream_id: 'ws_a',
                title: 'Long Markdown Spec Todo',
                description: longMd,
              }),
            ]
          : [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    }));

    const { rerender } = render(
      <WorkstreamsView initialSlug="ws-alpha" refreshTick={0} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(screen.getByText('Long Markdown Spec Todo')).toBeInTheDocument();
    });

    // Expand inline -> shows compact Summary preview + View Markdown Doc link
    fireEvent.click(screen.getByRole('button', { name: 'Long Markdown Spec Todo' }));
    expect(screen.getByText('Summary preview')).toBeInTheDocument();

    // Open full Markdown modal
    fireEvent.click(
      screen.getByRole('button', { name: 'View markdown document for Long Markdown Spec Todo' })
    );
    expect(
      screen.getByRole('dialog', { name: 'Todo document: Long Markdown Spec Todo' })
    ).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: 'Associative Recall Spec' })).toBeInTheDocument();

    // Background SSE refreshTick MUST preserve open Markdown modal
    rerender(<WorkstreamsView initialSlug="ws-alpha" refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(detailSpy.mock.calls.length).toBeGreaterThanOrEqual(2);
    });
    expect(
      screen.getByRole('dialog', { name: 'Todo document: Long Markdown Spec Todo' })
    ).toBeInTheDocument();

    // Clicking Edit inside document modal flips smoothly into spacious Split editor
    fireEvent.click(screen.getByRole('button', { name: 'Edit todo from document modal' }));
    expect(
      screen.getByRole('dialog', { name: 'Edit todo: Long Markdown Spec Todo' })
    ).toBeInTheDocument();
    expect(screen.getByText('Live Preview')).toBeInTheDocument();

    // Close modal via Close button, reopen, then switch workstream -> explicit switch resets modal
    fireEvent.click(screen.getByRole('button', { name: 'Close todo document' }));
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    fireEvent.click(
      screen.getByRole('button', { name: 'View markdown document for Long Markdown Spec Todo' })
    );
    expect(screen.getByRole('dialog')).toBeInTheDocument();
    fireEvent.click(screen.getByText('Beta Stream'));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Beta Stream' })).toBeInTheDocument();
    });
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('displays handling workstream badges, unassigned sub-stream indicator, and master claim counts on todos and modal', async () => {
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({
          id: 'ws_master',
          slug: 'master-dag',
          title: 'Master DAG Campaign',
          child_workstreams_count: 1,
        }),
        makeSummary({
          id: 'ws_sub1',
          slug: 'sub-w1',
          title: 'Sub Stream W1',
          status: 'active',
          parent_workstream_id: 'ws_master',
          parent_todo_id: 'tod_claimed',
        }),
      ],
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => {
      if (slug === 'master-dag') {
        return {
          workstream: makeWorkstream({
            id: 'ws_master',
            slug: 'master-dag',
            title: 'Master DAG Campaign',
          }),
          sub_workstreams_dag: {
            master_id: 'ws_master',
            master_slug: 'master-dag',
            master_title: 'Master DAG Campaign',
            waves: [['sub-w1']],
            nodes: [
              {
                id: 'ws_sub1',
                slug: 'sub-w1',
                title: 'Sub Stream W1',
                status: 'active',
                readiness: 'running' as const,
                wave: 0,
                goal: 'Execute claimed task',
                depends_on: [],
                depends_on_slugs: [],
                waiting_on: [],
                waiting_on_slugs: [],
                upstream_incomplete: false,
                parent_todo_id: 'tod_claimed',
                blockers: [],
                open_todos_count: 1,
                done_todos_count: 0,
                blocked_todos_count: 0,
                latest_milestone: 'Active',
                updated_at: '2026-01-30T09:00:00Z',
                revision: 'r1',
              },
            ],
            edges: [],
            ready_to_launch: [],
            counts: { total: 1, done: 0, running: 1, ready: 0, waiting: 0 },
          },
          refs_total: 0,
          refs_preview: [],
          todos: [
            makeTodo({
              id: 'tod_claimed',
              workstream_id: 'ws_master',
              title: 'Claimed Master Task',
              description: '## Claimed Spec\nHandled by sub-w1',
              status: 'next',
            }),
            makeTodo({
              id: 'tod_unclaimed',
              workstream_id: 'ws_master',
              title: 'Unassigned Master Task',
              status: 'next',
            }),
            makeTodo({
              id: 'tod_done',
              workstream_id: 'ws_master',
              title: 'Completed Master Task',
              status: 'done',
            }),
          ],
          learnings: [],
          learnings_total: 0,
          timeline: [],
        };
      }
      return {
        workstream: makeWorkstream({
          id: 'ws_sub1',
          slug: 'sub-w1',
          title: 'Sub Stream W1',
          parent_workstream_id: 'ws_master',
        }),
        sub_workstreams_dag: null,
        refs_total: 0,
        refs_preview: [],
        todos: [
          makeTodo({
            id: 'tod_child_open',
            workstream_id: 'ws_sub1',
            title: 'Leaf Child Todo',
            status: 'next',
          }),
        ],
        learnings: [],
        learnings_total: 0,
        timeline: [],
      };
    });

    render(<WorkstreamsView initialSlug="master-dag" refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText(/1\/3 done/)).toBeInTheDocument();
      expect(screen.getByText(/1 claimed/)).toBeInTheDocument();
      expect(screen.getByText(/1 unassigned/)).toBeInTheDocument();
    });
    expect(screen.getByText('No sub-stream')).toBeInTheDocument();

    // Open Claimed Master Task markdown modal -> click handling workstream pill inside modal -> jumps to sub-w1
    fireEvent.click(screen.getByRole('button', { name: 'Claimed Master Task' }));
    fireEvent.click(
      screen.getByRole('button', { name: 'View markdown document for Claimed Master Task' })
    );
    const dialog = screen.getByRole('dialog', { name: 'Todo document: Claimed Master Task' });
    const modalHandlerBtn = Array.from(dialog.querySelectorAll('button')).find((b) =>
      b.getAttribute('aria-label')?.includes('Open handling workstream sub-w1')
    )!;
    fireEvent.click(modalHandlerBtn);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Sub Stream W1' })).toBeInTheDocument();
    });
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    // Leaf workstream with no child DAG does NOT show noisy "No sub-stream" badge
    expect(screen.queryByText('No sub-stream')).not.toBeInTheDocument();

    // Return to Master -> open Edit modal on Unassigned Master Task (shows No sub-stream badge in modal) -> close -> click card handler pill
    fireEvent.click(screen.getByText('Master DAG Campaign').closest('button')!);
    await waitFor(() => {
      expect(
        screen.getByRole('button', { name: 'Open handling workstream sub-w1' })
      ).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Edit todo Unassigned Master Task' }));
    const unassignedDialog = screen.getByRole('dialog', {
      name: 'Edit todo: Unassigned Master Task',
    });
    expect(unassignedDialog).toHaveTextContent('No sub-stream');
    fireEvent.click(screen.getByRole('button', { name: 'Close todo document' }));
    fireEvent.click(screen.getByRole('button', { name: 'Open handling workstream sub-w1' }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Sub Stream W1' })).toBeInTheDocument();
    });
  });

  it('pins and unpins top-level workstreams, disables Mark Done while pinned, and hides Pin on child workstreams', async () => {
    let pinnedState = false;
    const standingSummary = () =>
      makeSummary({
        id: 'ws_standing',
        slug: 'standing-stream',
        title: 'Standing Stream',
        status: 'active',
        pinned: pinnedState,
        updated_at: '2026-01-27T00:00:00Z',
      });
    const childSummary = makeSummary({
      id: 'ws_child_pin',
      slug: 'child-stream',
      title: 'Child Stream',
      status: 'active',
      parent_workstream_id: 'ws_standing',
      updated_at: '2026-01-28T00:00:00Z',
    });

    vi.spyOn(api, 'listWorkstreams').mockImplementation(async () => ({
      workstreams: [standingSummary(), childSummary],
    }));
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream:
        slug === 'child-stream'
          ? makeWorkstream({
              id: 'ws_child_pin',
              slug: 'child-stream',
              title: 'Child Stream',
              parent_workstream_id: 'ws_standing',
            })
          : makeWorkstream({
              id: 'ws_standing',
              slug: 'standing-stream',
              title: 'Standing Stream',
              pinned: pinnedState,
            }),
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    }));
    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockImplementation(async (body) => {
      if (body.action === 'pin') pinnedState = true;
      if (body.action === 'unpin') pinnedState = false;
      return {
        workstream: makeWorkstream({
          id: 'ws_standing',
          slug: 'standing-stream',
          title: 'Standing Stream',
          pinned: pinnedState,
        }),
      };
    });

    render(
      <WorkstreamsView
        initialSlug="standing-stream"
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /^Pin$/ })).toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: /Mark Done/ })).not.toBeDisabled();

    // Pin top-level stream -> shows sidebar pinned badge, switches button to Pinned, disables Mark Done
    fireEvent.click(screen.getByRole('button', { name: /^Pin$/ }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({ action: 'pin', slug: 'standing-stream' });
      expect(screen.getByRole('button', { name: /^Pinned$/ })).toBeInTheDocument();
    });
    expect(screen.getByText('pinned')).toBeInTheDocument();
    const disabledDone = screen.getByRole('button', { name: /Mark Done/ });
    expect(disabledDone).toBeDisabled();
    expect(disabledDone).toHaveAttribute('title', 'Unpin first to mark done');

    // Unpin top-level stream -> re-enables Mark Done
    fireEvent.click(screen.getByRole('button', { name: /^Pinned$/ }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({ action: 'unpin', slug: 'standing-stream' });
      expect(screen.getByRole('button', { name: /^Pin$/ })).toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: /Mark Done/ })).not.toBeDisabled();

    // Switch to child workstream -> Pin toggle is NOT shown
    fireEvent.click(screen.getByRole('button', { name: /Toggle sub-workstreams for Standing Stream/ }));
    fireEvent.click(screen.getByRole('button', { name: /Child Stream/ }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Child Stream' })).toBeInTheDocument();
    });
    expect(screen.queryByRole('button', { name: /^Pin$/ })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /^Pinned$/ })).not.toBeInTheDocument();
  });

  it('clears active/blocked workstream blockers inline and hides Active Blockers on done workstreams', async () => {
    let activeBlockers = ['Repo-wide CI outage'];
    let blockedStatus: 'blocked' | 'active' = 'blocked';

    vi.spyOn(api, 'listWorkstreams').mockImplementation(async () => ({
      workstreams: [
        makeSummary({
          id: 'ws_blk_note',
          slug: 'blk-note',
          title: 'Blocker Note Stream',
          status: 'active',
          blockers_count: activeBlockers.length,
        }),
        makeSummary({
          id: 'ws_blk_status',
          slug: 'blk-status',
          title: 'Status Blocked Stream',
          status: blockedStatus,
          blockers_count: 0,
        }),
        makeSummary({
          id: 'ws_blk_done',
          slug: 'blk-done',
          title: 'Done With Stale Blocker',
          status: 'done',
          blockers_count: 1,
        }),
      ],
    }));
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => {
      const ws =
        slug === 'blk-status'
          ? makeWorkstream({
              id: 'ws_blk_status',
              slug: 'blk-status',
              title: 'Status Blocked Stream',
              status: blockedStatus,
              blockers: [],
              revision: 'r-status',
            })
          : slug === 'blk-done'
            ? makeWorkstream({
                id: 'ws_blk_done',
                slug: 'blk-done',
                title: 'Done With Stale Blocker',
                status: 'done',
                blockers: ['Historical outage'],
                revision: 'r-done',
              })
            : makeWorkstream({
                id: 'ws_blk_note',
                slug: 'blk-note',
                title: 'Blocker Note Stream',
                status: 'active',
                blockers: activeBlockers,
                revision: 'r-note',
              });
      return {
        workstream: ws,
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        timeline: [],
      };
    });
    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockImplementation(async (body) => {
      if (body.slug === 'blk-note') activeBlockers = [];
      if (body.slug === 'blk-status') blockedStatus = 'active';
      return { workstream: makeWorkstream({ slug: String(body.slug) }) };
    });

    render(<WorkstreamsView initialSlug="blk-note" refreshTick={0} onOpenMemory={vi.fn()} />);

    // 1. Active stream with blocker note -> Clear clears blockers without status override
    await waitFor(() => {
      expect(screen.getByText('Active Blockers (1)')).toBeInTheDocument();
      expect(screen.getByText('Repo-wide CI outage')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Clear workstream blockers' }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'blk-note',
        blockers: [],
        expected_revision: 'r-note',
      });
      expect(screen.queryByText(/Active Blockers/)).not.toBeInTheDocument();
    });

    // 2. Status=blocked stream with empty blockers[] -> shows Active Blockers (0) and Clear resumes active
    fireEvent.click(screen.getByText('Status Blocked Stream').closest('button')!);
    await waitFor(() => {
      expect(screen.getByText('Active Blockers (0)')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Clear workstream blockers' }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'blk-status',
        blockers: [],
        status: 'active',
        expected_revision: 'r-status',
      });
      expect(screen.queryByText(/Active Blockers/)).not.toBeInTheDocument();
    });

    // 3. Done stream with historical blockers[] -> hides Active Blockers alert box
    fireEvent.change(screen.getByLabelText('Filter workstreams by status'), {
      target: { value: 'done' },
    });
    fireEvent.click(screen.getByText('Done With Stale Blocker').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Done With Stale Blocker' })).toBeInTheDocument();
    });
    expect(screen.queryByText(/Active Blockers/)).not.toBeInTheDocument();
  });
});
