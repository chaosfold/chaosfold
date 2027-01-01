import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { WorkstreamsView } from '../WorkstreamsView';
import { api } from '../../lib/api';
import { makeSummary, makeWorkstream } from '../../test/workstreams/workstreamsFixtures';
import type { GraphOverviewNode, WorkstreamSummary } from '../../types';

describe('WorkstreamsView list/graph race protection (P2-05)', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it('discards stale listWorkstreams responses and stale graphOverview errors across refreshTick (P2-05)', async () => {
    const wsLatest = makeWorkstream({
      id: 'ws_latest',
      slug: 'ws-latest',
      title: 'Fresh Stream',
      goal: 'Fresh goal',
      revision: 'rev-latest',
    });

    let resolveList1!: (val: { workstreams: WorkstreamSummary[] }) => void;
    let resolveList2!: (val: { workstreams: WorkstreamSummary[] }) => void;
    let listCalls = 0;
    vi.spyOn(api, 'listWorkstreams').mockImplementation(() => {
      listCalls += 1;
      if (listCalls === 1) {
        return new Promise((res) => {
          resolveList1 = res;
        });
      }
      return new Promise((res) => {
        resolveList2 = res;
      });
    });

    let rejectGraph1!: (err: Error) => void;
    let resolveGraph2!: (val: {
      nodes: GraphOverviewNode[];
      edges: [];
      init_keys: string[];
      domain_counts: Record<string, number>;
    }) => void;
    let graphCalls = 0;
    vi.spyOn(api, 'graphOverview').mockImplementation(() => {
      graphCalls += 1;
      if (graphCalls === 1) {
        return new Promise((_res, rej) => {
          rejectGraph1 = rej;
        });
      }
      return new Promise((res) => {
        resolveGraph2 = res;
      });
    });

    vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
      workstream: wsLatest,
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });

    const { rerender } = render(
      <WorkstreamsView initialSlug="ws-latest" refreshTick={0} onOpenMemory={vi.fn()} />
    );

    // Bump refreshTick while request #1 for list and graph are still pending
    rerender(<WorkstreamsView initialSlug="ws-latest" refreshTick={1} onOpenMemory={vi.fn()} />);

    // Request #2 finishes FIRST with fresh list + fresh graph node matching ws-latest
    resolveList2({
      workstreams: [
        makeSummary({ id: 'ws_latest', slug: 'ws-latest', title: 'Fresh Stream', status: 'active' }),
      ],
    });
    resolveGraph2({
      nodes: [
        {
          id: 'mem_fresh',
          key: 'demo.ws-latest.rule',
          title: 'Fresh Linked Memory Rule',
          domain: 'demo',
          layer: 'detailed',
          status: 'active',
          is_init: false,
          freshness_profile: 'conceptual',
          description: 'Matches ws-latest',
          pattern_key: 'ws-latest',
          last_updated_at: '2026-02-12T10:00:00Z',
          load_next_count: 0,
          related_count: 0,
          degree: 0,
          linked_assets_count: 0,
          linked_skills_count: 0,
          aliases: ['ws-latest'],
          activation_score: 1.0,
          citation_days: 1,
        },
      ],
      edges: [],
      init_keys: [],
      domain_counts: {},
    });

    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Fresh Stream' })).toBeInTheDocument();
      expect(screen.getByText('Fresh Linked Memory Rule')).toBeInTheDocument();
    });

    // Now release stale request #1 (stale list + rejected graph) -> MUST NOT overwrite or wipe fresh state!
    resolveList1({
      workstreams: [
        makeSummary({ id: 'ws_stale', slug: 'ws-stale', title: 'Stale Stream', status: 'active' }),
      ],
    });
    rejectGraph1(new Error('stale transient network failure'));

    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Fresh Stream' })).toBeInTheDocument();
      expect(screen.queryByText('Stale Stream')).not.toBeInTheDocument();
      expect(screen.getByText('Fresh Linked Memory Rule')).toBeInTheDocument();
    });
  });

  it('preserves newly typed caution draft when an earlier Add Caution submit resolves (M11)', async () => {
    const ws = makeWorkstream({
      id: 'ws_caut_race',
      slug: 'caution-race',
      title: 'Caution Race Stream',
      goal: 'Protect caution drafts',
      revision: 'rev-caut',
    });

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({ id: 'ws_caut_race', slug: 'caution-race', title: 'Caution Race Stream', status: 'active' }),
      ],
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
      workstream: ws,
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });

    let resolveCaution!: (val: { workstream: typeof ws }) => void;
    const manageWsSpy = vi.spyOn(api, 'manageWorkstream').mockImplementationOnce(
      () => new Promise((res) => { resolveCaution = res; })
    );

    render(<WorkstreamsView initialSlug="caution-race" refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole('heading', { name: 'Caution Race Stream' })).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: /Cautions/i }));
    const cautionInput = screen.getByPlaceholderText(/Add workstream caution/i);
    fireEvent.change(cautionInput, { target: { value: 'Caution A submitted' } });
    fireEvent.click(screen.getByRole('button', { name: /^Add Caution$/ }));
    expect(manageWsSpy).toHaveBeenCalledTimes(1);

    // Type Caution B while Caution A is still in flight -> Caution B MUST survive A's completion!
    fireEvent.change(cautionInput, { target: { value: 'Caution B still typing' } });
    resolveCaution({ workstream: { ...ws, cautions: ['Caution A submitted'] } });

    await waitFor(() => {
      expect(screen.getByPlaceholderText(/Add workstream caution/i)).toHaveValue(
        'Caution B still typing'
      );
    });
  });
});
