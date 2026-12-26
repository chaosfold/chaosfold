import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { WorkstreamsView } from '../WorkstreamsView';
import { api } from '../../lib/api';
import type { Todo, Workstream, WorkstreamSummary } from '../../types';
import { makeSummary, makeWorkstream, makeRefMeta, makeTodo, makeTimelineEvent } from '../../test/workstreams/workstreamsFixtures';

describe('WorkstreamsView SSE & lifecycle', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [],
      domain_counts: {},
      nodes: [],
      edges: [],
    });
  });

  it('preserves open Reference doc, search query, expanded panels, and unsaved Edit Doc drafts across background SSE refreshTick updates (and resets only on workstream switch)', async () => {
    const refA = makeRefMeta({ id: 'ref-a', name: 'retrieval-audit.md', description: 'Audit doc' });
    const refLive = makeRefMeta({ id: 'ref-live', name: 'live-sse-added.md', description: 'Added via SSE' });

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({ id: 'ws-a', slug: 'alpha', title: 'Alpha Stream', refs_count: 1 }),
        makeSummary({ id: 'ws-b', slug: 'beta', title: 'Beta Stream', refs_count: 0 }),
      ],
    });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: makeWorkstream({
        id: `ws-${slug}`,
        slug,
        title: slug === 'alpha' ? 'Alpha Stream' : 'Beta Stream',
        goal: `Goal for ${slug}`,
        current_state: `# State\nBody for ${slug}`,
      }),
      refs_total: slug === 'alpha' ? 1 : 0,
      refs_preview: slug === 'alpha' ? [refA] : [],
      todos:
        slug === 'alpha'
          ? [makeTodo({ id: 't-sse-edit', title: 'SSE Editable Todo', status: 'next' })]
          : [makeTodo({ id: 't-beta', title: 'Beta Todo', status: 'next' })],
      learnings: [],
      learnings_total: 0,
      timeline:
        slug === 'alpha'
          ? [
              makeTimelineEvent({
                id: 'tl-sse',
                summary: 'Milestone A',
                details: 'Expanded detail preserved across SSE',
              }),
            ]
          : [],
    }));
    const listRefsSpy = vi
      .spyOn(api, 'listWorkstreamRefs')
      .mockResolvedValueOnce({ refs: [refA], total: 1 })
      .mockResolvedValueOnce({ refs: [refA], total: 1 })
      .mockResolvedValue({ refs: [refLive, refA], total: 2 });
    vi.spyOn(api, 'getWorkstreamRef').mockResolvedValue({
      ref: {
        ...refA,
        content_md: 'Preserved Markdown Content After SSE Refresh',
      },
    });

    const { rerender } = render(<WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Alpha Stream' })).toBeInTheDocument();
    });

    // 1. Expand Full State Doc, switch Todo sort to Priority, and expand Timeline item, then trigger SSE refreshTick -> MUST all survive
    fireEvent.click(screen.getByRole('button', { name: /Read Full State Doc/i }));
    expect(screen.getByRole('button', { name: /Hide Full State Doc/i })).toBeInTheDocument();
    const sseSortGroup = screen.getByRole('group', { name: 'Sort workstream todos' });
    fireEvent.click(Array.from(sseSortGroup.querySelectorAll('button')).find((b) => b.textContent === 'Priority')!);
    fireEvent.click(screen.getByRole('button', { name: /Details/i }));
    expect(screen.getByText('Expanded detail preserved across SSE')).toBeInTheDocument();

    // 2. Open Edit Doc + inline Todo edit and type unsaved text, then trigger SSE refreshTick -> BOTH drafts MUST survive
    fireEvent.click(screen.getByRole('button', { name: 'Edit todo SSE Editable Todo' }));
    fireEvent.change(screen.getByLabelText('Edit todo title'), {
      target: { value: 'Unsaved Todo Draft Under SSE' },
    });
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    const goalInput = screen.getByDisplayValue('Goal for alpha');
    fireEvent.change(goalInput, { target: { value: 'Unsaved user draft goal' } });

    rerender(<WorkstreamsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(api.getWorkstreamDetail).toHaveBeenCalledTimes(2);
    });
    expect(screen.getByDisplayValue('Unsaved user draft goal')).toBeInTheDocument();

    // Exit Edit Doc mode and verify inline Todo edit draft + Priority sort + Full State Doc + expanded Timeline ALL survived SSE!
    fireEvent.click(screen.getAllByRole('button', { name: 'Cancel' })[0]);
    expect(screen.getByLabelText('Edit todo title')).toHaveValue('Unsaved Todo Draft Under SSE');
    expect(
      Array.from(screen.getByRole('group', { name: 'Sort workstream todos' }).querySelectorAll('button')).find(
        (b) => b.textContent === 'Priority'
      )
    ).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByRole('button', { name: /Hide Full State Doc/i })).toBeInTheDocument();
    expect(screen.getByText('Expanded detail preserved across SSE')).toBeInTheDocument();

    // 3. Open References tab, type a filter, open a Reference doc -> trigger SSE refreshTick -> MUST keep doc & filter open AND refresh list!
    fireEvent.click(screen.getByRole('button', { name: /References \(1\)/i }));
    await waitFor(() => {
      expect(screen.getByText('retrieval-audit.md')).toBeInTheDocument();
    });
    const refSearch = screen.getByPlaceholderText(/Search 1 reference docs/i);
    fireEvent.change(refSearch, { target: { value: 'audit' } });
    fireEvent.click(screen.getByText('retrieval-audit.md').closest('button')!);
    await waitFor(() => {
      expect(screen.getByText('Preserved Markdown Content After SSE Refresh')).toBeInTheDocument();
    });

    rerender(<WorkstreamsView refreshTick={2} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(listRefsSpy).toHaveBeenCalledTimes(3);
      expect(screen.getByText('live-sse-added.md')).toBeInTheDocument();
    });
    expect(screen.getByText('Preserved Markdown Content After SSE Refresh')).toBeInTheDocument();
    expect(screen.getByDisplayValue('audit')).toBeInTheDocument();
    expect(screen.queryByText(/Select a reference document on the left/i)).not.toBeInTheDocument();

    // 4. Contrast check: explicitly switching selected workstream MUST reset activeRef back to placeholder
    fireEvent.click(screen.getByText('Beta Stream').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Beta Stream' })).toBeInTheDocument();
    });
    expect(screen.getByText(/Select a reference document on the left/i)).toBeInTheDocument();
  });

  it('renders compact collapsible Workstream Cautions bar, unreviewed pending_corrections, 5-item cap, inline add/remove, and preserves open state & unsaved caution draft across SSE refreshTick', async () => {
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({
          id: 'ws-a',
          slug: 'alpha',
          title: 'Alpha Stream',
          cautions_count: 1,
          caution_preview: 'Never use zero-timeout default',
        }),
        makeSummary({
          id: 'ws-b',
          slug: 'beta',
          title: 'Beta Stream',
          cautions_count: 5,
        }),
        makeSummary({
          id: 'ws-c',
          slug: 'gamma',
          title: 'Gamma Empty Stream',
          cautions_count: 0,
        }),
      ],
    });

    const detailSpy = vi
      .spyOn(api, 'getWorkstreamDetail')
      // 1st call: 0 curated cautions + 1 pending correction (collapsed bar previews pendingCorrections[0])
      .mockResolvedValueOnce({
        workstream: makeWorkstream({ id: 'ws-a', slug: 'alpha', cautions: [] }),
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        pending_corrections: [
          {
            id: 'lrn-corr-1',
            learning_type: 'correction',
            summary: 'Apply 1% retry budget limit',
            timestamp: '2026-01-21T12:00:00Z',
          },
        ],
        timeline: [],
      })
      // 2nd call (after adding caution): 1 curated caution + 1 pending correction
      .mockResolvedValueOnce({
        workstream: makeWorkstream({
          id: 'ws-a',
          slug: 'alpha',
          cautions: ['Group overnight jobs by reporting date'],
        }),
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        pending_corrections: [
          {
            id: 'lrn-corr-1',
            learning_type: 'correction',
            summary: 'Apply 1% retry budget limit',
            timestamp: '2026-01-21T12:00:00Z',
          },
        ],
        timeline: [],
      })
      // 3rd+ calls (after removing caution, SSE refresh on alpha, beta 5/5 cap, gamma 0/0 empty)
      .mockImplementation(async (slug) => ({
        workstream: makeWorkstream({
          id: `ws-${slug}`,
          slug,
          title:
            slug === 'beta'
              ? 'Beta Stream'
              : slug === 'gamma'
                ? 'Gamma Empty Stream'
                : 'Alpha Stream',
          cautions:
            slug === 'beta'
              ? ['C1', 'C2', 'C3', 'C4', 'C5']
              : slug === 'gamma'
                ? []
                : ['Curated Caution Live'],
        }),
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        pending_corrections: [],
        timeline: [],
      }));

    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockResolvedValue({
      workstream: makeWorkstream({ slug: 'alpha' }),
    });

    const { rerender } = render(<WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText('1 caution')).toBeInTheDocument();
      expect(screen.getByText('5 caution')).toBeInTheDocument();
      expect(screen.getByText('Workstream Cautions (0/5)')).toBeInTheDocument();
    });

    // Collapsed by default: shows +1 pending dream badge & single-line preview, hides input
    const toggleBtn = screen.getByRole('button', { name: 'Toggle workstream cautions' });
    expect(toggleBtn).toHaveAttribute('aria-expanded', 'false');
    expect(screen.getByText('+1 pending dream')).toBeInTheDocument();
    expect(screen.getByText('Apply 1% retry budget limit')).toBeInTheDocument();
    expect(screen.queryByPlaceholderText('Add workstream caution (max 5)…')).not.toBeInTheDocument();

    // Expand dropdown -> shows unreviewed correction & Add Caution input
    fireEvent.click(toggleBtn);
    expect(toggleBtn).toHaveAttribute('aria-expanded', 'true');
    expect(screen.getByText('unreviewed correction')).toBeInTheDocument();

    // Empty caution guard does not call manageWorkstream
    fireEvent.click(screen.getByRole('button', { name: 'Add Caution' }));
    expect(manageSpy).not.toHaveBeenCalled();

    // Add a caution
    const cautionInput = screen.getByPlaceholderText('Add workstream caution (max 5)…');
    fireEvent.change(cautionInput, {
      target: { value: '  Group overnight jobs by reporting date  ' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Add Caution' }));

    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha',
        add_cautions: ['Group overnight jobs by reporting date'],
      });
      expect(screen.getByText('• Group overnight jobs by reporting date')).toBeInTheDocument();
    });
    expect(screen.getByText('Workstream Cautions (1/5)')).toBeInTheDocument();

    // Collapse & re-expand to verify cautions[0] single-line preview when collapsed
    fireEvent.click(toggleBtn);
    expect(toggleBtn).toHaveAttribute('aria-expanded', 'false');
    expect(screen.getByText('Group overnight jobs by reporting date')).toBeInTheDocument();
    fireEvent.click(toggleBtn);
    expect(toggleBtn).toHaveAttribute('aria-expanded', 'true');

    // Remove the caution
    fireEvent.click(
      screen.getByRole('button', { name: 'Remove caution Group overnight jobs by reporting date' })
    );
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha',
        remove_cautions: ['Group overnight jobs by reporting date'],
      });
      expect(screen.getByText('• Curated Caution Live')).toBeInTheDocument();
    });

    // Type unsaved caution draft while expanded -> bump SSE refreshTick -> open state & draft MUST survive!
    fireEvent.change(screen.getByPlaceholderText('Add workstream caution (max 5)…'), {
      target: { value: 'Unsaved caution under SSE' },
    });
    rerender(<WorkstreamsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledTimes(4);
    });
    expect(screen.getByRole('button', { name: 'Toggle workstream cautions' })).toHaveAttribute(
      'aria-expanded',
      'true'
    );
    expect(screen.getByPlaceholderText('Add workstream caution (max 5)…')).toHaveValue(
      'Unsaved caution under SSE'
    );

    // Switch to Beta Stream (5 cautions) -> resets cautionsOpen to false & newCaution to '', and disables input at 5/5 cap!
    fireEvent.click(screen.getByText('Beta Stream').closest('button')!);
    await waitFor(() => {
      expect(screen.getByText('Workstream Cautions (5/5)')).toBeInTheDocument();
    });
    const betaToggle = screen.getByRole('button', { name: 'Toggle workstream cautions' });
    expect(betaToggle).toHaveAttribute('aria-expanded', 'false');
    expect(screen.getByText('C1')).toBeInTheDocument();
    fireEvent.click(betaToggle);
    const cappedInput = screen.getByPlaceholderText(
      'Max 5 cautions reached — remove or consolidate via chaosfold dream'
    );
    expect(cappedInput).toBeDisabled();
    expect(cappedInput).toHaveValue('');
    expect(screen.getByRole('button', { name: 'Add Caution' })).toBeDisabled();

    // Switch to Gamma Empty Stream (0 cautions, 0 pending corrections) -> collapsed placeholder & expanded empty-list branch
    fireEvent.click(screen.getByText('Gamma Empty Stream').closest('button')!);
    await waitFor(() => {
      expect(
        screen.getByText('No cautions pinned — click to expand & add guardrails')
      ).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Toggle workstream cautions' }));
    expect(screen.getByPlaceholderText('Add workstream caution (max 5)…')).toBeEnabled();
  });

  it('filters sidebar by Active/Done/All status, supports Mark Done (with SSE-preserved open-todo prompt & entity-switch reset) and Reopen', async () => {
    const summaries: WorkstreamSummary[] = [
      makeSummary({ id: 'ws-a', slug: 'alpha', title: 'Alpha Active', status: 'active', open_todos_count: 2 }),
      makeSummary({ id: 'ws-b', slug: 'beta', title: 'Beta Clean', status: 'active', open_todos_count: 0 }),
      makeSummary({ id: 'ws-d', slug: 'retired', title: 'Retired Done', status: 'done', open_todos_count: 0 }),
    ];
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: summaries });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: makeWorkstream({
        id: `id-${slug}`,
        slug,
        title: slug === 'retired' ? 'Retired Done' : slug === 'beta' ? 'Beta Clean' : 'Alpha Active',
        status: slug === 'retired' ? 'done' : 'active',
      }),
      refs_total: 0,
      refs_preview: [],
      todos:
        slug === 'alpha'
          ? [
              makeTodo({ id: 't-open-1', title: 'Open Task 1', status: 'next' }),
              makeTodo({ id: 't-done-1', title: 'Closed Task 1', status: 'done' }),
            ]
          : [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    }));
    const manageWsSpy = vi.spyOn(api, 'manageWorkstream').mockResolvedValue({
      workstream: makeWorkstream({ status: 'done' }),
      cancelled_todos_count: 1,
    });

    const { rerender } = render(
      <WorkstreamsView initialSlug="alpha" refreshTick={0} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledWith('alpha');
    });

    // Default `active` filter hides unselected `done` workstreams
    expect(screen.getByText('Workstreams (2)')).toBeInTheDocument();
    expect(screen.queryByText('Retired Done')).not.toBeInTheDocument();

    // Open Mark Done prompt on `alpha` (1 open todo) and verify it survives live SSE `refreshTick`
    fireEvent.click(screen.getByRole('button', { name: 'Mark Done' }));
    expect(
      screen.getByText('1 open todo(s) unfinished in this workstream — complete, cancel, or keep them?')
    ).toBeInTheDocument();

    rerender(<WorkstreamsView initialSlug="alpha" refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledTimes(2);
    });
    expect(
      screen.getByText('1 open todo(s) unfinished in this workstream — complete, cancel, or keep them?')
    ).toBeInTheDocument();

    // Keep Active dismisses prompt; re-open and verify switching workstream resets `confirmMarkDone`
    fireEvent.click(screen.getByRole('button', { name: 'Keep Active' }));
    expect(
      screen.queryByText(/open todo\(s\) unfinished in this workstream/)
    ).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Mark Done' }));
    expect(
      screen.getByText('1 open todo(s) unfinished in this workstream — complete, cancel, or keep them?')
    ).toBeInTheDocument();

    // Contrast-assert explicit entity switch to `beta` resets `confirmMarkDone`, and 0-open-todo `Mark Done` runs in 1 click
    fireEvent.click(screen.getByText('Beta Clean').closest('button')!);
    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledWith('beta');
      expect(screen.getByRole('heading', { name: 'Beta Clean' })).toBeInTheDocument();
      expect(
        screen.queryByText(/open todo\(s\) unfinished in this workstream/)
      ).not.toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Mark Done' }));
    await waitFor(() => {
      expect(manageWsSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'beta',
        status: 'done',
      });
    });

    // Switch back to `alpha`, enter Edit Doc mode, and test `Done Only`, `Done + Complete Todos`, and `Done + Cancel Todos`
    fireEvent.click(screen.getByText('Alpha Active').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Alpha Active' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    manageWsSpy.mockClear();
    fireEvent.click(screen.getByRole('button', { name: 'Mark Done' }));
    fireEvent.click(screen.getByRole('button', { name: 'Done Only' }));
    await waitFor(() => {
      expect(manageWsSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha',
        status: 'done',
      });
    });

    manageWsSpy.mockClear();
    fireEvent.click(screen.getByRole('button', { name: 'Mark Done' }));
    fireEvent.click(screen.getByRole('button', { name: 'Done + Complete Todos' }));
    await waitFor(() => {
      expect(manageWsSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha',
        status: 'done',
        complete_open_todos: true,
      });
    });

    manageWsSpy.mockClear();
    fireEvent.click(screen.getByRole('button', { name: 'Mark Done' }));
    fireEvent.click(screen.getByRole('button', { name: 'Done + Cancel Todos' }));
    await waitFor(() => {
      expect(manageWsSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha',
        status: 'done',
        cancel_open_todos: true,
      });
    });

    // Filter by `done` -> shows `Retired Done` with `done` badge; select it, switch filter back to `active` (selected done ws stays visible!), and click `Reopen`
    const statusSelect = screen.getByLabelText('Filter workstreams by status');
    fireEvent.change(statusSelect, { target: { value: 'done' } });
    expect(screen.getByText('Workstreams (1)')).toBeInTheDocument();
    expect(screen.getByText('done')).toBeInTheDocument();

    fireEvent.click(screen.getByText('Retired Done').closest('button')!);
    await waitFor(() => {
      expect(detailSpy).toHaveBeenCalledWith('retired');
      expect(screen.getAllByText('Done').length).toBeGreaterThanOrEqual(2);
    });

    fireEvent.change(statusSelect, { target: { value: 'active' } });
    expect(screen.getByText('Workstreams (3)')).toBeInTheDocument();

    fireEvent.change(statusSelect, { target: { value: 'all' } });
    expect(screen.getByText('Workstreams (3)')).toBeInTheDocument();

    manageWsSpy.mockClear();
    fireEvent.click(screen.getByRole('button', { name: 'Reopen' }));
    await waitFor(() => {
      expect(manageWsSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'retired',
        status: 'active',
      });
    });

    // Mobile Master-Detail back button & Reference reader back button
    vi.spyOn(api, 'listWorkstreamRefs').mockResolvedValue({
      refs: [
        {
          id: 'ref-mob-1',
          workstream_id: 'ws-3',
          name: 'mobile-spec.md',
          kind: 'markdown',
          description: 'Mobile layout spec',
          content_bytes: 128,
          created_at: '2026-01-26T00:00:00Z',
          updated_at: '2026-01-26T00:00:00Z',
        },
      ],
      total: 1,
    });
    vi.spyOn(api, 'getWorkstreamRef').mockResolvedValue({
      ref: {
        id: 'ref-mob-1',
        workstream_id: 'ws-3',
        name: 'mobile-spec.md',
        kind: 'markdown',
        description: 'Mobile layout spec',
        content_md: '# Mobile Spec',
        content_bytes: 128,
        metadata: {},
        created_at: '2026-01-26T00:00:00Z',
        updated_at: '2026-01-26T00:00:00Z',
      },
    });
    fireEvent.click(screen.getByRole('button', { name: /^References \(/ }));
    await waitFor(() => {
      expect(screen.getByText('mobile-spec.md')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByText('mobile-spec.md'));
    await waitFor(() => {
      expect(screen.getByText('Mobile Spec')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByLabelText('Back to reference list'));
    expect(screen.queryByText('Mobile Spec')).not.toBeInTheDocument();

    fireEvent.click(screen.getByLabelText('Back to workstreams list'));
    expect(screen.getAllByText('Retired Done')[0].closest('aside')).not.toHaveClass('hidden');
  });

  it('keeps newer edits open when user continues typing while an overview save request is in flight', async () => {
    const wsV1 = makeWorkstream({
      id: 'ws-inflight',
      slug: 'ws-inflight',
      title: 'Inflight Stream',
      goal: 'Initial goal',
      revision: 'rev-1',
    });
    const wsV2 = makeWorkstream({
      id: 'ws-inflight',
      slug: 'ws-inflight',
      title: 'Inflight Stream',
      goal: 'Draft A saved',
      revision: 'rev-2',
    });

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [makeSummary({ id: 'ws-inflight', slug: 'ws-inflight', title: 'Inflight Stream' })],
    });
    vi.spyOn(api, 'getWorkstreamDetail')
      .mockResolvedValueOnce({
        workstream: wsV1,
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        timeline: [],
      })
      .mockResolvedValue({
        workstream: wsV2,
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        timeline: [],
      });

    let resolveSave!: (v: { workstream: typeof wsV2 }) => void;
    const wsV3 = makeWorkstream({
      id: 'ws-inflight',
      slug: 'ws-inflight',
      title: 'Inflight Stream',
      goal: 'Draft B typed during save',
      revision: 'rev-3',
    });
    const manageSpy = vi
      .spyOn(api, 'manageWorkstream')
      .mockImplementationOnce(() => new Promise((res) => { resolveSave = res; }))
      .mockResolvedValueOnce({ workstream: wsV3 });

    render(
      <WorkstreamsView
        initialSlug="ws-inflight"
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByRole('button', { name: /Edit Doc/i })).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    const goalInput = screen.getByPlaceholderText('Workstream goal') as HTMLInputElement;
    fireEvent.change(goalInput, { target: { value: 'Draft A saved' } });
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));

    // Type Draft B while Draft A save is still pending -> keeps Draft B open and advances baseRevision to rev-2
    fireEvent.change(goalInput, { target: { value: 'Draft B typed during save' } });
    resolveSave({ workstream: wsV2 });

    await waitFor(() => {
      expect(screen.getByPlaceholderText('Workstream goal')).toHaveValue('Draft B typed during save');
    });
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();

    // Next Save submits expected_revision = rev-2 (no spurious 409) and closes cleanly
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({
          goal: 'Draft B typed during save',
          expected_revision: 'rev-2',
        })
      );
      expect(screen.getByRole('button', { name: /Edit Doc/i })).toBeInTheDocument();
    });
  });
});
