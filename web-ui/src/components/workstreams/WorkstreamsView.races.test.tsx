import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { WorkstreamsView } from '../WorkstreamsView';
import { api, ApiError } from '../../lib/api';
import type { Todo, Workstream, WorkstreamRef, WorkstreamRefMeta } from '../../types';
import { makeSummary, makeWorkstream, makeTodo } from '../../test/workstreams/workstreamsFixtures';

describe('WorkstreamsView async races & OCC', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [],
      domain_counts: {},
      nodes: [],
      edges: [],
    });
  });

  it('preserves editor base revision across SSE updates, surfaces 409 conflicts with Reload/Overwrite, and handles archived status', async () => {
    let remoteRev = 'rev-base-1';
    let remoteState = '# Base state';
    let remoteGoal = 'Base goal';
    let remotePinned = false;

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({
          id: 'ws_conc',
          slug: 'conc-stream',
          title: 'Concurrent Stream',
          status: 'active',
          revision: remoteRev,
        }),
        makeSummary({
          id: 'ws_arch',
          slug: 'arch-stream',
          title: 'Archived Stream',
          status: 'archived',
          blockers_count: 1,
          revision: 'rev-arch',
        }),
      ],
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => {
      if (slug === 'arch-stream') {
        return {
          workstream: makeWorkstream({
            id: 'ws_arch',
            slug: 'arch-stream',
            title: 'Archived Stream',
            status: 'archived',
            blockers: ['Old archived blocker'],
            revision: 'rev-arch',
          }),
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
          id: 'ws_conc',
          slug: 'conc-stream',
          title: 'Concurrent Stream',
          goal: remoteGoal,
          current_state: remoteState,
          pinned: remotePinned,
          revision: remoteRev,
        }),
        refs_total: 0,
        refs_preview: [],
        todos: [],
        learnings: [],
        learnings_total: 0,
        timeline: [],
      };
    });

    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockImplementation(async (body) => {
      if (body.expected_revision && body.expected_revision !== remoteRev) {
        throw new ApiError(409, 'revision mismatch');
      }
      remoteGoal = String(body.goal ?? remoteGoal);
      remoteState = String(body.current_state ?? remoteState);
      remoteRev = 'rev-saved-3';
      return { workstream: makeWorkstream({ slug: 'conc-stream', revision: remoteRev }) };
    });

    const { rerender } = render(
      <WorkstreamsView initialSlug="conc-stream" refreshTick={0} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Edit Doc/i })).toBeInTheDocument();
    });

    // 1. Open Edit Doc on rev-base-1 and edit only goal
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    const goalInput = screen.getByPlaceholderText('Workstream goal');
    fireEvent.change(goalInput, { target: { value: 'Local edited goal' } });

    // 2. Concurrent remote mutation advances revision -> SSE refreshTick arrives
    remoteRev = 'rev-remote-2';
    remoteState = '## Status\n- Remote agent update';
    remotePinned = true;
    rerender(
      <WorkstreamsView initialSlug="conc-stream" refreshTick={1} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(
        /Updated remotely while you were editing/
      );
    });
    // Local draft is preserved while live pin state updated
    expect(screen.getByPlaceholderText('Workstream goal')).toHaveValue('Local edited goal');
    expect(screen.getByRole('button', { name: /^Pinned$/ })).toBeInTheDocument();

    // 3. Clicking normal Save MUST send original base revision rev-base-1 -> rejected with 409!
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          slug: 'conc-stream',
          expected_revision: 'rev-base-1',
        })
      );
      expect(screen.getByRole('alert')).toHaveTextContent(/409 Conflict/);
    });
    expect(remoteState).toBe('## Status\n- Remote agent update');

    // 4. Explicit Reload Latest discards stale draft and loads remote state
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() => {
      expect(screen.queryByPlaceholderText('Workstream goal')).not.toBeInTheDocument();
      expect(screen.getByText('Remote agent update')).toBeInTheDocument();
    });

    // 5. Re-enter edit mode, simulate non-409 Error & non-Error save failures, then explicit Overwrite with My Draft
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), {
      target: { value: 'Forced overwrite goal' },
    });
    manageSpy.mockRejectedValueOnce(new Error('network blip'));
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('network blip');
    });
    manageSpy.mockRejectedValueOnce('raw string failure');
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Failed to save workstream');
    });

    // Trigger remote update again, then explicitly click Overwrite with My Draft -> sends latest rev
    remoteRev = 'rev-remote-3';
    rerender(
      <WorkstreamsView initialSlug="conc-stream" refreshTick={2} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite with My Draft' }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          slug: 'conc-stream',
          goal: 'Forced overwrite goal',
          expected_revision: 'rev-remote-3',
        })
      );
      expect(screen.queryByPlaceholderText('Workstream goal')).not.toBeInTheDocument();
    });

    // 6. Archived workstream shows Archived badge, Reopen button, and hides Active Blockers
    fireEvent.change(screen.getByLabelText('Filter workstreams by status'), {
      target: { value: 'done' },
    });
    fireEvent.click(screen.getByText('Archived Stream').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Archived Stream' })).toBeInTheDocument();
    });
    expect(screen.getByText('Archived')).toBeInTheDocument();
    expect(screen.getAllByText('archived').length).toBeGreaterThanOrEqual(1);
    expect(screen.getByRole('button', { name: /Reopen/ })).toBeInTheDocument();
    expect(screen.queryByText(/Active Blockers/)).not.toBeInTheDocument();
  });

  it('preserves a draft opened while an SSE detail fetch is already in flight and ignores stale out-of-order responses', async () => {
    type DetailRes = Awaited<ReturnType<typeof api.getWorkstreamDetail>>;
    let resolveInFlight!: (val: DetailRes) => void;
    let resolveStale!: (val: DetailRes) => void;
    let resolveFresh!: (val: DetailRes) => void;

    const makeDetailRes = (overrides: Partial<Workstream>): DetailRes => ({
      workstream: makeWorkstream({
        id: 'ws_inflight',
        slug: 'inflight-stream',
        title: 'InFlight Stream',
        goal: 'Initial goal',
        current_state: '## Status\n- Initial state',
        revision: 'rev-1',
        ...overrides,
      }),
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({
          id: 'ws_inflight',
          slug: 'inflight-stream',
          title: 'InFlight Stream',
          status: 'active',
        }),
      ],
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
    });

    let detailCall = 0;
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(() => {
      detailCall += 1;
      if (detailCall === 1) {
        return Promise.resolve(makeDetailRes({ revision: 'rev-1' }));
      }
      if (detailCall === 2) {
        return new Promise((res) => {
          resolveInFlight = res;
        });
      }
      if (detailCall === 3) {
        return new Promise((res) => {
          resolveStale = res;
        });
      }
      return new Promise((res) => {
        resolveFresh = res;
      });
    });

    const { rerender } = render(
      <WorkstreamsView initialSlug="inflight-stream" refreshTick={0} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Edit Doc/i })).toBeInTheDocument();
    });

    // 1. Background SSE fetch starts while in view mode (not editing yet)
    rerender(
      <WorkstreamsView initialSlug="inflight-stream" refreshTick={1} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(detailCall).toBe(2);
    });

    // 2. While that SSE fetch is STILL in flight, user opens Edit Doc and types a new draft
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), {
      target: { value: 'Unsaved in-flight draft' },
    });

    // 3. Delayed SSE fetch resolves -> MUST NOT close editor or wipe user's draft; surfaces conflict alert
    resolveInFlight(
      makeDetailRes({
        revision: 'rev-2',
        goal: 'Remote goal update',
        current_state: '## Status\n- Remote update arrived mid-edit',
      })
    );
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(
        /Updated remotely while you were editing/
      );
    });
    expect(screen.getByPlaceholderText('Workstream goal')).toHaveValue('Unsaved in-flight draft');

    // 4. Out-of-order responses: older slow response resolving AFTER newer response is ignored
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    rerender(
      <WorkstreamsView initialSlug="inflight-stream" refreshTick={2} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(detailCall).toBe(3);
    });
    rerender(
      <WorkstreamsView initialSlug="inflight-stream" refreshTick={3} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(detailCall).toBe(4);
    });
    resolveFresh(makeDetailRes({ revision: 'rev-fresh', title: 'Fresh Stream Title' }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Fresh Stream Title' })).toBeInTheDocument();
    });
    resolveStale(makeDetailRes({ revision: 'rev-stale', title: 'Stale Stream Title' }));
    await Promise.resolve();
    expect(screen.getByRole('heading', { name: 'Fresh Stream Title' })).toBeInTheDocument();
    expect(screen.queryByRole('heading', { name: 'Stale Stream Title' })).not.toBeInTheDocument();
  });

  it('ignores delayed mutation callbacks and refs responses after navigating to another workstream', async () => {
    let pinA = false;
    let resolvePinA!: (val: { workstream: Workstream }) => void;
    let resolveSaveA!: (val: { workstream: Workstream }) => void;
    let rejectSaveA!: (err: unknown) => void;
    let resolveRefsA!: (val: { refs: WorkstreamRefMeta[]; total: number }) => void;

    const wsA = makeWorkstream({
      id: 'ws_a',
      slug: 'stream-a',
      title: 'Stream Alpha',
      goal: 'Alpha goal',
      revision: 'rev-a-1',
    });
    const wsB = makeWorkstream({
      id: 'ws_b',
      slug: 'stream-b',
      title: 'Stream Beta',
      goal: 'Beta goal',
      revision: 'rev-b-1',
    });

    vi.spyOn(api, 'listWorkstreams').mockImplementation(async () => ({
      workstreams: [
        makeSummary({
          id: 'ws_a',
          slug: 'stream-a',
          title: 'Stream Alpha',
          pinned: pinA,
          status: 'active',
        }),
        makeSummary({
          id: 'ws_b',
          slug: 'stream-b',
          title: 'Stream Beta',
          status: 'active',
        }),
      ],
    }));
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
    });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: slug === 'stream-a' ? { ...wsA, pinned: pinA } : wsB,
      refs_total: 1,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    }));
    vi.spyOn(api, 'listWorkstreamRefs').mockImplementation((slug) => {
      if (slug === 'stream-a') {
        return new Promise((res) => {
          resolveRefsA = res;
        });
      }
      return Promise.resolve({
        refs: [
          {
            id: 'ref_b1',
            workstream_id: 'ws_b',
            name: 'beta-spec.md',
            description: 'Beta ref',
            kind: 'reference',
            content_bytes: 120,
            created_at: '2026-02-05T00:00:00Z',
            updated_at: '2026-02-05T00:00:00Z',
          },
        ],
        total: 1,
      });
    });

    let manageCall = 0;
    vi.spyOn(api, 'manageWorkstream').mockImplementation((body) => {
      manageCall += 1;
      if (body.action === 'pin') {
        return new Promise((res) => {
          resolvePinA = res;
        });
      }
      if (manageCall === 2) {
        return new Promise((res) => {
          resolveSaveA = res;
        });
      }
      return new Promise((_, rej) => {
        rejectSaveA = rej;
      });
    });

    render(<WorkstreamsView initialSlug="stream-a" refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Stream Alpha' })).toBeInTheDocument();
    });

    // 1. Trigger Pin on Stream Alpha (delayed POST), then switch to Stream Beta before POST resolves
    fireEvent.click(screen.getByRole('button', { name: /^Pin$/ }));
    fireEvent.click(screen.getByText('Stream Beta').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Stream Beta' })).toBeInTheDocument();
    });
    const detailCallsBeforePinResolve = detailSpy.mock.calls.length;
    pinA = true;
    resolvePinA({ workstream: { ...wsA, pinned: true } });
    await waitFor(() => {
      expect(screen.getByText('pinned')).toBeInTheDocument();
    });
    // Must NOT have reloaded Stream Alpha's detail or replaced Stream Beta!
    expect(detailSpy.mock.calls.length).toBe(detailCallsBeforePinResolve);
    expect(screen.getByRole('heading', { name: 'Stream Beta' })).toBeInTheDocument();

    // 2. Switch back to Stream Alpha, trigger Save (delayed POST), switch to Stream Beta & open Edit Doc,
    //    then resolve Stream Alpha's Save -> Beta's editor & heading MUST survive!
    fireEvent.click(screen.getByText('Stream Alpha').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Stream Alpha' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));

    fireEvent.click(screen.getByText('Stream Beta').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Stream Beta' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), {
      target: { value: 'Beta local draft' },
    });
    resolveSaveA({ workstream: wsA });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByRole('heading', { name: 'Stream Beta' })).toBeInTheDocument();
    expect(screen.getByPlaceholderText('Workstream goal')).toHaveValue('Beta local draft');

    // 3. Switch to Stream Alpha, trigger Save that rejects after switching to Stream Beta -> no alert leaks into Beta
    fireEvent.click(screen.getByText('Stream Alpha').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Stream Alpha' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));
    fireEvent.click(screen.getByText('Stream Beta').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Stream Beta' })).toBeInTheDocument();
    });
    rejectSaveA(new ApiError(409, 'stale alpha conflict'));
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();

    // 4. Switch to Stream Alpha, open References tab (delayed listWorkstreamRefs), switch to Stream Beta ->
    //    resolving Alpha's refs late MUST NOT overwrite Beta's refs!
    fireEvent.click(screen.getByText('Stream Alpha').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Stream Alpha' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /^References\b/i }));
    await waitFor(() => {
      expect(resolveRefsA).toBeTypeOf('function');
    });
    fireEvent.click(screen.getByText('Stream Beta').closest('button')!);
    await waitFor(() => {
      expect(screen.getByText('beta-spec.md')).toBeInTheDocument();
    });
    resolveRefsA({
      refs: [
        {
          id: 'ref_a1',
          workstream_id: 'ws_a',
          name: 'alpha-stale-ref.md',
          description: 'Alpha stale ref',
          kind: 'reference',
          content_bytes: 99,
          created_at: '2026-02-05T00:00:00Z',
          updated_at: '2026-02-05T00:00:00Z',
        },
      ],
      total: 1,
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByText('beta-spec.md')).toBeInTheDocument();
    expect(screen.queryByText('alpha-stale-ref.md')).not.toBeInTheDocument();
  });

  it('guards fresh editors across A->B->A and Cancel->Edit against old saves, ignores stale openRefById, and keeps pending refs alive on same-slug reselect', async () => {
    let resolveSave1!: (val: { workstream: Workstream }) => void;
    let resolveSave2!: (val: { workstream: Workstream }) => void;
    let resolveRefs!: (val: { refs: WorkstreamRefMeta[]; total: number }) => void;
    let resolveRefDoc!: (val: { ref: WorkstreamRef }) => void;
    let revA = 'rev-gen-1';

    const makeWsA = () =>
      makeWorkstream({
        id: 'ws_gen_a',
        slug: 'gen-a',
        title: 'Gen Alpha',
        goal: 'Alpha goal',
        revision: revA,
      });
    const wsB = makeWorkstream({
      id: 'ws_gen_b',
      slug: 'gen-b',
      title: 'Gen Beta',
      goal: 'Beta goal',
      revision: 'rev-gen-b',
    });

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({ id: 'ws_gen_a', slug: 'gen-a', title: 'Gen Alpha', status: 'active' }),
        makeSummary({ id: 'ws_gen_b', slug: 'gen-b', title: 'Gen Beta', status: 'active' }),
      ],
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
    });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: slug === 'gen-a' ? makeWsA() : wsB,
      refs_total: 1,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    }));
    let saveCalls = 0;
    vi.spyOn(api, 'manageWorkstream').mockImplementation(() => {
      saveCalls += 1;
      if (saveCalls === 1) {
        return new Promise((res) => {
          resolveSave1 = res;
        });
      }
      return new Promise((res) => {
        resolveSave2 = res;
      });
    });
    const refsSpy = vi.spyOn(api, 'listWorkstreamRefs').mockImplementation(
      () =>
        new Promise((res) => {
          resolveRefs = res;
        })
    );
    vi.spyOn(api, 'getWorkstreamRef').mockImplementation(
      () =>
        new Promise((res) => {
          resolveRefDoc = res;
        })
    );

    render(<WorkstreamsView initialSlug="gen-a" refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      const heading = screen.getByRole('heading', { name: 'Gen Alpha' });
      expect(heading).toBeInTheDocument();
      // Header title container enforces sm:min-w-[320px] so wide tab bars wrap instead of crushing the title
      expect(heading.closest('div.flex-1')?.className).toContain('sm:min-w-[320px]');
    });

    // 1. A -> Save (delayed) -> B -> A -> fresh Edit Doc -> release old Save -> fresh draft survives!
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), {
      target: { value: 'First save goal' },
    });
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));

    fireEvent.click(screen.getByText('Gen Beta').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Gen Beta' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getAllByText('Gen Alpha')[0].closest('button')!);
    await waitFor(() => {
      const heading = screen.getByRole('heading', { name: 'Gen Alpha' });
      expect(heading).toBeInTheDocument();
      // Header title container enforces sm:min-w-[320px] so wide tab bars wrap instead of crushing the title
      expect(heading.closest('div.flex-1')?.className).toContain('sm:min-w-[320px]');
    });
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), {
      target: { value: 'Second fresh draft must survive' },
    });

    revA = 'rev-gen-2';
    resolveSave1({ workstream: makeWsA() });
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(
        /Updated remotely while you were editing/
      );
    });
    expect(screen.getByPlaceholderText('Workstream goal')).toHaveValue(
      'Second fresh draft must survive'
    );

    // 2. Same workstream: Save (delayed) -> Cancel -> reopen Edit Doc -> release old Save -> new draft survives!
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), {
      target: { value: 'New editor draft after cancel' },
    });

    revA = 'rev-gen-3';
    resolveSave2({ workstream: makeWsA() });
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(
        /Updated remotely while you were editing/
      );
    });
    expect(screen.getByPlaceholderText('Workstream goal')).toHaveValue(
      'New editor draft after cancel'
    );

    // 3. Pending refs GET -> click ALREADY-SELECTED Gen Alpha in sidebar -> release refs -> must NOT strand!
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.click(screen.getByRole('button', { name: /^References\b/i }));
    await waitFor(() => {
      expect(refsSpy).toHaveBeenCalledTimes(1);
    });
    fireEvent.click(screen.getAllByText('Gen Alpha')[0].closest('button')!);
    resolveRefs({
      refs: [
        {
          id: 'ref_same_1',
          workstream_id: 'ws_gen_a',
          name: 'same-selection-ref.md',
          description: 'Must not be stranded',
          kind: 'reference',
          content_bytes: 64,
          created_at: '2026-02-05T00:00:00Z',
          updated_at: '2026-02-05T00:00:00Z',
        },
      ],
      total: 1,
    });
    await waitFor(() => {
      expect(screen.getByText('same-selection-ref.md')).toBeInTheDocument();
      expect(screen.getByText('Showing 1 of 1')).toBeInTheDocument();
    });

    // 4. Delayed openRefById -> switch to Gen Beta -> resolve old ref doc -> ignored on Gen Beta!
    fireEvent.click(screen.getByText('same-selection-ref.md').closest('button')!);
    fireEvent.click(screen.getByText('Gen Beta').closest('button')!);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Gen Beta' })).toBeInTheDocument();
    });
    resolveRefDoc({
      ref: {
        id: 'ref_same_1',
        workstream_id: 'ws_gen_a',
        name: 'same-selection-ref.md',
        description: 'Stale ref doc',
        kind: 'reference',
        content_md: 'STALE REF BODY MUST NOT APPEAR',
        content_bytes: 32,
        metadata: {},
        created_at: '2026-02-05T00:00:00Z',
        updated_at: '2026-02-05T00:00:00Z',
      },
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.queryByText('STALE REF BODY MUST NOT APPEAR')).not.toBeInTheDocument();

    // 5. Switching to a pending workstream hides stale detail ("Loading workstream…") and Todo 409 triggers onConflictReload
    let resolveAlphaAgain!: (v: Awaited<ReturnType<typeof api.getWorkstreamDetail>>) => void;
    detailSpy.mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveAlphaAgain = res;
        })
    );
    fireEvent.click(screen.getAllByText('Gen Alpha')[0].closest('button')!);
    expect(screen.getByText('Loading workstream…')).toBeInTheDocument();
    expect(screen.queryByRole('heading', { name: 'Gen Beta' })).not.toBeInTheDocument();
    const alphaTodo = makeTodo({
      id: 'tod_ws_occ',
      workstream_id: 'ws_gen_a',
      title: 'WS OCC Todo',
      revision: 'rev_ws_t1',
    });
    resolveAlphaAgain({
      workstream: makeWorkstream({ id: 'ws_gen_a', slug: 'gen-a', title: 'Gen Alpha' }),
      refs_total: 0,
      refs_preview: [],
      todos: [alphaTodo],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });
    await waitFor(() => {
      const heading = screen.getByRole('heading', { name: 'Gen Alpha' });
      expect(heading).toBeInTheDocument();
      // Header title container enforces sm:min-w-[320px] so wide tab bars wrap instead of crushing the title
      expect(heading.closest('div.flex-1')?.className).toContain('sm:min-w-[320px]');
    });
    fireEvent.click(screen.getByRole('button', { name: /Overview & Timeline/ }));
    await waitFor(() => {
      expect(screen.getByText('WS OCC Todo')).toBeInTheDocument();
    });
    const alphaTodoV2 = { ...alphaTodo, revision: 'rev_ws_t2', title: 'WS OCC Todo Remote' };
    detailSpy.mockResolvedValueOnce({
      workstream: makeWorkstream({ id: 'ws_gen_a', slug: 'gen-a', title: 'Gen Alpha' }),
      refs_total: 0,
      refs_preview: [],
      todos: [alphaTodoV2],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });
    vi.spyOn(api, 'manageTodo').mockRejectedValueOnce(new ApiError(409, 'Todo OCC conflict'));
    fireEvent.click(screen.getByRole('button', { name: 'Edit todo WS OCC Todo' }));
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/409 Conflict/i);
    });
  });

  it('does not clear a reopened create-workstream draft or hijack navigation when an earlier create finishes late', async () => {
    let resolveCreate!: (v: unknown) => void;
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: [] });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
    });
    vi.spyOn(api, 'manageWorkstream').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveCreate = res;
        }) as never
    );

    const onSelect = vi.fn();
    render(
      <WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} onSelectWorkstream={onSelect} />
    );

    const openBtn = await screen.findByRole('button', { name: /New/i });
    fireEvent.click(openBtn);
    fireEvent.change(screen.getByPlaceholderText(/Slug/i), { target: { value: 'alpha' } });
    fireEvent.change(screen.getByPlaceholderText(/Primary goal/i), { target: { value: 'First' } });
    fireEvent.click(screen.getByRole('button', { name: /^Create$/i }));

    // Close modal, reopen, and start authoring a new 'beta' draft before 'alpha' returns
    fireEvent.click(screen.getByRole('button', { name: /Cancel/i }));
    fireEvent.click(openBtn);
    fireEvent.change(screen.getByPlaceholderText(/Slug/i), { target: { value: 'beta' } });
    fireEvent.change(screen.getByPlaceholderText(/Primary goal/i), { target: { value: 'Unsaved' } });

    resolveCreate({ workstream: makeWorkstream({ slug: 'alpha', title: 'alpha' }) });
    await new Promise((r) => setTimeout(r, 10));

    expect(screen.getByPlaceholderText(/Slug/i)).toHaveValue('beta');
    expect(screen.getByPlaceholderText(/Primary goal/i)).toHaveValue('Unsaved');
    expect(onSelect).not.toHaveBeenCalledWith('alpha');
  });
});
