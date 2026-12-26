import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { WorkstreamsView } from '../WorkstreamsView';
import { api } from '../../lib/api';
import type { Workstream } from '../../types';
import { makeSummary, makeWorkstream } from '../../test/workstreams/workstreamsFixtures';

describe('WorkstreamsView DAG', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [],
      domain_counts: {},
      nodes: [],
      edges: [],
    });
  });

  it('renders Master Execution DAG, collapsible sidebar sub-streams, roadmap breadcrumbs, inherited cautions, and preserves sidebar expansion under SSE', async () => {
    const masterSummary = makeSummary({
      id: 'ws_master',
      slug: 'master-dag',
      title: 'Master DAG Campaign',
      child_workstreams_count: 3,
      active_children_count: 1,
      ready_children_count: 1,
      waiting_children_count: 1,
      done_children_count: 0,
    });
    const childRun = makeSummary({
      id: 'ws_c1',
      slug: 'sub-w1',
      title: 'Sub Stream W1',
      status: 'active',
      parent_workstream_id: 'ws_master',
    });
    const childDone = makeSummary({
      id: 'ws_c2',
      slug: 'sub-w2',
      title: 'Sub Stream W2',
      status: 'completed',
      parent_workstream_id: 'ws_master',
    });
    const childPlanned = makeSummary({
      id: 'ws_c3',
      slug: 'sub-w3',
      title: 'Sub Stream W3',
      status: 'planned',
      parent_workstream_id: 'ws_master',
      depends_on: ['ws_c1', 'ws_c2'],
    });
    const standalone = makeSummary({
      id: 'ws_solo',
      slug: 'solo-ws',
      title: 'Solo Stream',
      status: 'active',
    });

    const dagPayload = {
      master_id: 'ws_master',
      master_slug: 'master-dag',
      master_title: 'Master DAG Campaign',
      waves: [['sub-w1', 'sub-w2'], ['sub-w3']],
      nodes: [
        {
          id: 'ws_c1',
          slug: 'sub-w1',
          title: 'Sub Stream W1',
          status: 'active',
          readiness: 'running' as const,
          wave: 0,
          goal: 'Execute part 1',
          depends_on: [],
          depends_on_slugs: [],
          waiting_on: [],
          waiting_on_slugs: [],
          upstream_incomplete: false,
          blockers: [],
          open_todos_count: 1,
          done_todos_count: 1,
          blocked_todos_count: 0,
          latest_milestone: 'Tests running',
          updated_at: '2026-01-29T11:00:00Z',
          revision: 'r1',
        },
        {
          id: 'ws_c2',
          slug: 'sub-w2',
          title: 'Sub Stream W2',
          status: 'completed',
          readiness: 'done' as const,
          wave: 0,
          goal: 'Execute part 2',
          depends_on: [],
          depends_on_slugs: [],
          waiting_on: [],
          waiting_on_slugs: [],
          upstream_incomplete: false,
          blockers: [],
          open_todos_count: 0,
          done_todos_count: 2,
          blocked_todos_count: 0,
          latest_milestone: 'Merged',
          updated_at: '2026-01-29T10:30:00Z',
          revision: 'r2',
        },
        {
          id: 'ws_c3',
          slug: 'sub-w3',
          title: 'Sub Stream W3',
          status: 'planned',
          readiness: 'waiting' as const,
          wave: 1,
          goal: 'Merge W1 and W2',
          depends_on: ['ws_c1', 'ws_c2'],
          depends_on_slugs: ['sub-w1', 'sub-w2'],
          waiting_on: ['ws_c1'],
          waiting_on_slugs: ['sub-w1'],
          upstream_incomplete: false,
          blockers: [],
          open_todos_count: 0,
          done_todos_count: 0,
          blocked_todos_count: 0,
          latest_milestone: '',
          updated_at: '2026-01-29T10:00:00Z',
          revision: 'r3',
        },
      ],
      edges: [
        { from_id: 'ws_c1', from_slug: 'sub-w1', to_id: 'ws_c3', to_slug: 'sub-w3', satisfied: false },
        { from_id: 'ws_c2', from_slug: 'sub-w2', to_id: 'ws_c3', to_slug: 'sub-w3', satisfied: true },
      ],
      ready_to_launch: ['sub-w1'],
      counts: { total: 3, done: 1, running: 1, ready: 1, waiting: 1 },
    };

    const masterSummary2 = makeSummary({
      id: 'ws_master_2',
      slug: 'master-2',
      title: 'Master Without Counts',
    });
    const childOfMaster2 = makeSummary({
      id: 'ws_m2_c1',
      slug: 'm2-child',
      title: 'M2 Child',
      status: 'active',
      parent_workstream_id: 'ws_master_2',
    });

    const listSpy = vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        masterSummary,
        childRun,
        childDone,
        childPlanned,
        standalone,
        masterSummary2,
        childOfMaster2,
      ],
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => {
      if (slug === 'master-dag') {
        return {
          workstream: makeWorkstream({
            id: 'ws_master',
            slug: 'master-dag',
            title: 'Master DAG Campaign',
            cautions: ['Never edit shared storage directly'],
          }),
          sub_workstreams_dag: dagPayload,
          refs_total: 0,
          refs_preview: [],
          todos: [],
          learnings: [],
          learnings_total: 0,
          timeline: [],
        };
      }
      if (slug === 'sub-w3') {
        return {
          workstream: makeWorkstream({
            id: 'ws_c3',
            slug: 'sub-w3',
            title: 'Sub Stream W3',
            status: 'planned',
            cautions: [],
            parent_workstream_id: 'ws_master',
            depends_on: ['ws_c1', 'ws_c2'],
          }),
          parent_workstream: {
            id: 'ws_master',
            slug: 'master-dag',
            title: 'Master DAG Campaign',
            status: 'active',
            goal: 'Master goal',
            updated_at: '2026-01-29T11:00:00Z',
          },
          inherited_cautions: ['Never edit shared storage directly'],
          upstream_dependencies: [
            {
              id: 'ws_c1',
              slug: 'sub-w1',
              title: 'Sub Stream W1',
              status: 'active',
              readiness: 'running',
              decisions: [],
              current_state_preview: '',
              updated_at: '2026-01-29T11:00:00Z',
            },
            {
              id: 'ws_c2',
              slug: 'sub-w2',
              title: 'Sub Stream W2',
              status: 'completed',
              readiness: 'done',
              decisions: [],
              current_state_preview: '',
              updated_at: '2026-01-29T10:30:00Z',
            },
          ],
          downstream_dependents: [
            {
              id: 'ws_solo',
              slug: 'solo-ws',
              title: 'Solo Stream',
              status: 'planned',
              readiness: 'waiting',
              waiting_on_slugs: ['sub-w3'],
              updated_at: '2026-01-29T10:00:00Z',
            },
          ],
          refs_total: 0,
          refs_preview: [],
          todos: [],
          learnings: [],
          learnings_total: 0,
          timeline: [],
        };
      }
      return {
        workstream: makeWorkstream({
          id: `id_${slug}`,
          slug,
          title: slug,
          cautions: [],
        }),
        inherited_cautions: slug === 'solo-ws' ? ['Orphan inherited caution'] : [],
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        timeline: [],
      };
    });

    const { rerender } = render(
      <WorkstreamsView initialSlug="master-dag" refreshTick={0} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(screen.getByLabelText('Workstream Execution DAG')).toBeInTheDocument();
    });
    expect(screen.getByText('Execution DAG (3)')).toBeInTheDocument();
    expect(screen.getByText('Wave 1')).toBeInTheDocument();
    expect(screen.getByText('Wave 2')).toBeInTheDocument();
    expect(screen.getByText('Wait: sub-w1')).toBeInTheDocument();

    // Tucked children in sidebar: collapsed initially, toggle expands all 3 children (active/planned/done)
    const subToggle = screen.getByRole('button', {
      name: 'Toggle sub-workstreams for Master DAG Campaign',
    });
    expect(subToggle).toHaveAttribute('aria-expanded', 'false');
    fireEvent.click(subToggle);
    expect(subToggle).toHaveAttribute('aria-expanded', 'true');

    // Hover & unhover W1 (which dims unrelated W2 & W2->W3 edge) to cover both highlighted and dimmed path branches
    const dagW1Btn = screen.getByRole('button', { name: 'Open sub-workstream Sub Stream W1' });
    fireEvent.mouseEnter(dagW1Btn);
    fireEvent.mouseLeave(dagW1Btn);

    // Live SSE refreshTick preserves sidebar sub-streams expansion
    rerender(<WorkstreamsView initialSlug="master-dag" refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(listSpy.mock.calls.length).toBeGreaterThanOrEqual(2);
    });
    expect(subToggle).toHaveAttribute('aria-expanded', 'true');

    // Open Full DAG tab from compact panel button
    fireEvent.click(screen.getByRole('button', { name: /Full DAG/i }));
    await waitFor(() => {
      expect(screen.getByText('Merge W1 and W2')).toBeInTheDocument();
    });
    // Also exercise the top DAG tab button directly
    fireEvent.click(screen.getByRole('button', { name: /DAG \(3\)/i }));

    // Click node W3 in DAG -> jumps to sub-w3 (Planned), shows breadcrumbs, Start action & inherited cautions
    const manageStartSpy = vi.spyOn(api, 'manageWorkstream').mockResolvedValue({
      workstream: makeWorkstream({ slug: 'sub-w3', status: 'active' }),
    });
    fireEvent.click(screen.getByRole('button', { name: 'Open sub-workstream Sub Stream W3' }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Sub Stream W3' })).toBeInTheDocument();
    });
    expect(screen.getByText('Planned')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Start' }));
    await waitFor(() => {
      expect(manageStartSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'sub-w3',
        status: 'active',
      });
    });
    expect(screen.getByText('+1 inherited')).toBeInTheDocument();
    expect(screen.getByLabelText('Workstream roadmap links')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Toggle workstream cautions' }));
    expect(screen.getByText('Never edit shared storage directly')).toBeInTheDocument();
    expect(screen.getByText('inherited: master-dag')).toBeInTheDocument();

    // Click upstream & downstream & parent breadcrumb buttons
    fireEvent.click(screen.getByRole('button', { name: 'sub-w2 ✓' }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'sub-w2' })).toBeInTheDocument();
    });

    // Search sidebar directly for a tucked planned child -> renders `↑ master-dag` and `planned` pill
    fireEvent.change(screen.getByPlaceholderText('Filter workstreams…'), {
      target: { value: 'sub-w3' },
    });
    expect(screen.getByText('↑ master-dag')).toBeInTheDocument();
    fireEvent.change(screen.getByPlaceholderText('Filter workstreams…'), {
      target: { value: '' },
    });

    // Click sidebar child directly -> open sub-w3 -> click Unblocks -> solo-ws -> verify empty DAG tab fallback & parentless inherited caution branch
    fireEvent.click(screen.getByText('Sub Stream W3'));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Sub Stream W3' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'solo-ws' }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'solo-ws' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Toggle workstream cautions' }));
    expect(screen.getByText('Orphan inherited caution')).toBeInTheDocument();

    // Jump back to master via parent breadcrumb on sub-w3
    fireEvent.click(screen.getByText('Sub Stream W3'));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: '↑ Parent: master-dag' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: '↑ Parent: master-dag' }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Master DAG Campaign' })).toBeInTheDocument();
    });
  });

  it('renders empty DAG tab fallback cleanly when opened directly on a workstream with no children', async () => {
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [makeSummary({ slug: 'solo', title: 'Solo Stream' })],
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
      workstream: makeWorkstream({ slug: 'solo', title: 'Solo Stream' }),
      sub_workstreams_dag: null,
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });

    render(
      <WorkstreamsView
        initialSlug="solo"
        initialMode="dag"
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(
        screen.getByText('No sub-workstreams attached to this workstream yet.')
      ).toBeInTheDocument();
    });
  });
});
