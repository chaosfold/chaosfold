import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, act } from '@testing-library/react';
import { MemoryInspector } from '../MemoryInspector';
import { api, ApiError } from '../../lib/api';
import {
  makeGetResponse,
  makeMemory,
  makeUpsertResponse,
} from '../../test/appMemory/memoryFixtures';

describe('MemoryInspector aliases, edges, conflicts, and parent governance', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('renders read-only search aliases and clickable graph edges without manual CRUD forms', async () => {
    const mem = makeMemory({
      key: 'personal.multi-parent-leaf',
      title: 'Multi Parent Leaf',
      is_init: false,
      aliases: ['alpha-trigger', 'beta-synonym'],
      edges: [
        { src_id: 'personal.multi-parent-leaf', kind: 'load_next', dst_id: 'personal.next-node' },
        { src_id: 'personal.multi-parent-leaf', kind: 'related', dst_id: 'personal.rel-node' },
        { src_id: 'personal.multi-parent-leaf', kind: 'supersedes', dst_id: 'personal.old-node' },
        { src_id: 'personal.multi-parent-leaf', kind: 'governs_asset', dst_id: 'asset://samples' },
        { src_id: 'personal.multi-parent-leaf', kind: 'routes_skill', dst_id: 'skill://telemetry' },
      ],
    });

    vi.spyOn(api, 'getMemory').mockResolvedValueOnce({
      ...makeGetResponse(mem, { linked_skills: [] }),
      parents: ['personal.router-a', 'personal.router-b'],
      reachable_from_init: true,
    });

    const onOpenMemory = vi.fn();
    const onOpenSkill = vi.fn();
    render(
      <MemoryInspector
        memoryKey={mem.key}
        onClose={vi.fn()}
        onOpenMemory={onOpenMemory}
        onOpenSkill={onOpenSkill}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('White-Box Search Aliases (2)')).toBeInTheDocument();
    });
    expect(screen.getByText('alpha-trigger')).toBeInTheDocument();
    expect(screen.getByText('beta-synonym')).toBeInTheDocument();
    expect(screen.queryByPlaceholderText(/Add search alias/)).not.toBeInTheDocument();
    expect(screen.queryByTitle('Remove alias')).not.toBeInTheDocument();
    expect(screen.queryByPlaceholderText(/Target memory key or asset URI/)).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Link' })).not.toBeInTheDocument();
    expect(screen.queryByTitle(/Detach parent/)).not.toBeInTheDocument();

    expect(screen.getByText('Graph Edges (7)')).toBeInTheDocument();
    expect(screen.getByText('parents (2)')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /personal\.router-a/ }));
    expect(onOpenMemory).toHaveBeenCalledWith('personal.router-a');
    fireEvent.click(screen.getByRole('button', { name: /personal\.next-node/ }));
    expect(onOpenMemory).toHaveBeenCalledWith('personal.next-node');
    fireEvent.click(screen.getByRole('button', { name: /personal\.rel-node/ }));
    expect(onOpenMemory).toHaveBeenCalledWith('personal.rel-node');
    fireEvent.click(screen.getByRole('button', { name: /personal\.old-node/ }));
    expect(onOpenMemory).toHaveBeenCalledWith('personal.old-node');
    fireEvent.click(screen.getByRole('button', { name: /routes_skill:.*skill:\/\/telemetry/ }));
    expect(onOpenSkill).toHaveBeenCalledWith('skill://telemetry');
    expect(screen.getByText('asset://samples')).toBeInTheDocument();
  });

  it('auto-dismisses flash toast after 2400ms', async () => {
    vi.useFakeTimers();
    const projMem = makeMemory({ scope_id: 'project:demo/app', revision: 'rev_toast' });
    const personalMem = makeMemory({ scope_id: 'personal', revision: 'rev_toast_2' });

    vi.spyOn(api, 'getMemory').mockResolvedValueOnce(makeGetResponse(projMem));
    vi.spyOn(api, 'upsertMemory').mockResolvedValueOnce(makeUpsertResponse(personalMem));

    render(<MemoryInspector memoryKey={projMem.key} onClose={vi.fn()} onOpenMemory={vi.fn()} />);

    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Promote → personal' }));
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(screen.getByText('Promoted to personal scope')).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(2400);
    });

    expect(screen.queryByText('Promoted to personal scope')).not.toBeInTheDocument();
  });

  it('displays scope badge, promotes project memory to personal, hides button for personal scope, and handles promote errors', async () => {
    const projMem = makeMemory({ scope_id: 'project:demo/app', revision: 'rev_proj' });
    const personalMem = makeMemory({ scope_id: 'personal', revision: 'rev_pers' });

    vi.spyOn(api, 'getMemory')
      .mockResolvedValueOnce(makeGetResponse(projMem))
      .mockResolvedValueOnce(makeGetResponse(projMem));

    const upsertSpy = vi
      .spyOn(api, 'upsertMemory')
      .mockResolvedValueOnce(makeUpsertResponse(personalMem))
      .mockRejectedValueOnce(new Error('Scope locked'))
      .mockRejectedValueOnce('raw promote failure')
      .mockResolvedValueOnce(makeUpsertResponse(personalMem));

    const onUpdated = vi.fn();
    const { rerender } = render(
      <MemoryInspector
        memoryKey={projMem.key}
        onClose={vi.fn()}
        onOpenMemory={vi.fn()}
        onUpdated={onUpdated}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('project:demo/app')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Promote → personal' }));
    await waitFor(() => {
      expect(screen.getByText('Promoted to personal scope')).toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenCalledWith(projMem.key, {
      scope_id: 'personal',
      expected_revision: 'rev_proj',
    });
    expect(onUpdated).toHaveBeenCalledTimes(1);
    expect(screen.getByText('personal')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Promote → personal' })).not.toBeInTheDocument();

    rerender(
      <MemoryInspector memoryKey="telemetry.other" onClose={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Promote → personal' })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Promote → personal' }));
    await waitFor(() => {
      expect(screen.getByText('Scope locked')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Promote → personal' }));
    await waitFor(() => {
      expect(screen.getByText('Failed to promote scope')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Promote → personal' }));
    await waitFor(() => {
      expect(screen.getByText('Promoted to personal scope')).toBeInTheDocument();
    });
  });

  it('renders concurrent offline conflict branches and appends branch content to editor', async () => {
    const conflictMem = makeMemory({
      conflict_branches: [
        {
          op_id: 'op_branch_1',
          replica_id: 'rep_mac2',
          hlc_sort: '0001-0001-rep_mac2',
          base_op_id: 'rev_base',
          description: 'Competing description',
          body: 'Competing branch body from Mac 2',
          updated_at: '2026-01-17T08:00:00Z',
        },
      ],
    });
    vi.spyOn(api, 'getMemory').mockResolvedValueOnce(makeGetResponse(conflictMem));

    render(<MemoryInspector memoryKey={conflictMem.key} onClose={vi.fn()} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText(/Concurrent Offline Edit Conflict \(1\)/)).toBeInTheDocument();
    });
    expect(screen.getByText('Competing branch body from Mac 2')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Append to Editor' }));
    const textareas = screen.getAllByRole('textbox') as HTMLTextAreaElement[];
    const bodyArea = textareas.find((el) => el.value.includes('Conflict Branch (rep_mac2)'));
    expect(bodyArea).toBeDefined();
    expect(bodyArea!.value).toContain('Competing branch body from Mac 2');
  });

  it('displays unreachable island banner, attaches to selected or typed parent router, and handles attach errors', async () => {
    const islandMem = makeMemory({ key: 'personal.floating-idea', title: 'Floating Idea', is_init: false });
    const islandNoRoots = makeMemory({ key: 'personal.no-roots', title: 'No Suggested Roots', is_init: false });

    vi.spyOn(api, 'getMemory')
      .mockResolvedValueOnce({
        ...makeGetResponse(islandMem),
        reachable_from_init: false,
        suggested_init_roots: ['personal.router', 'workspace.root'],
      })
      .mockResolvedValueOnce({
        ...makeGetResponse(islandNoRoots),
        reachable_from_init: false,
        suggested_init_roots: [],
      });

    const upsertSpy = vi
      .spyOn(api, 'upsertMemory')
      .mockResolvedValueOnce({
        ...makeUpsertResponse(islandMem),
        graph_connectivity: {
          reachable_from_init: true,
          warning: null,
          suggested_init_roots: ['personal.router', 'workspace.root'],
          parents: ['workspace.root'],
        },
      })
      .mockRejectedValueOnce(new Error('parent memory not found'))
      .mockRejectedValueOnce('raw attach failure')
      .mockResolvedValueOnce(makeUpsertResponse(islandNoRoots));

    const onUpdated = vi.fn();
    const { rerender } = render(
      <MemoryInspector
        memoryKey={islandMem.key}
        onClose={vi.fn()}
        onOpenMemory={vi.fn()}
        onUpdated={onUpdated}
      />
    );

    await waitFor(() => {
      expect(screen.getByText(/Unreachable Graph Island/)).toBeInTheDocument();
    });

    const select = screen.getByLabelText('Attach parent router') as HTMLSelectElement;
    expect(select.value).toBe('personal.router');
    fireEvent.change(select, { target: { value: 'workspace.root' } });
    fireEvent.click(screen.getByRole('button', { name: 'Attach Parent' }));

    await waitFor(() => {
      expect(screen.getByText('Attached to workspace.root')).toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenCalledWith(islandMem.key, { add_parents: ['workspace.root'] });
    expect(onUpdated).toHaveBeenCalledTimes(1);
    expect(screen.queryByText(/Unreachable Graph Island/)).not.toBeInTheDocument();

    rerender(
      <MemoryInspector memoryKey={islandNoRoots.key} onClose={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByText(/Unreachable Graph Island/)).toBeInTheDocument();
    });

    const input = screen.getByLabelText('Attach parent router') as HTMLInputElement;
    expect(screen.getByRole('button', { name: 'Attach Parent' })).toBeDisabled();
    fireEvent.change(input, { target: { value: 'personal.custom-root' } });

    fireEvent.click(screen.getByRole('button', { name: 'Attach Parent' }));
    await waitFor(() => {
      expect(screen.getByText('parent memory not found')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Attach Parent' }));
    await waitFor(() => {
      expect(screen.getByText('Failed to attach parent')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Attach Parent' }));
    await waitFor(() => {
      expect(screen.getByText('Attached to personal.custom-root')).toBeInTheDocument();
    });
    expect(screen.queryByText(/Unreachable Graph Island/)).not.toBeInTheDocument();
  });

  it('Promote to personal refreshes revision on 409 preserving ID-addressed loadedKey, then succeeds on deliberate retry', async () => {
    const memV1 = makeMemory({
      id: 'mem_id_promote',
      key: 'demo.proj-rule',
      title: 'Project Rule',
      scope_id: 'project:demo-lab',
      revision: 'rev-1',
      body: 'Initial body',
    });
    const memV2 = makeMemory({
      ...memV1,
      revision: 'rev-2',
      body: 'Remote updated body',
    });
    const memPromoted = makeMemory({
      ...memV2,
      scope_id: 'personal',
      revision: 'rev-3',
    });

    const getSpy = vi
      .spyOn(api, 'getMemory')
      .mockResolvedValueOnce(makeGetResponse(memV1))
      .mockResolvedValueOnce(makeGetResponse(memV2));
    const upsertSpy = vi
      .spyOn(api, 'upsertMemory')
      .mockRejectedValueOnce(
        new ApiError(409, 'revision_conflict', { error: 'revision_conflict', actual: 'rev-2' })
      )
      .mockResolvedValueOnce(makeUpsertResponse(memPromoted));

    render(
      <MemoryInspector
        memoryKey="mem_id_promote"
        onClose={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Promote → personal' })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Promote → personal' }));
    await waitFor(() => {
      expect(getSpy).toHaveBeenCalledTimes(2);
    });
    // Reload MUST use preserved ID handle `mem_id_promote` (not `demo.proj-rule`) so inspector stays visible.
    expect(getSpy).toHaveBeenNthCalledWith(2, 'mem_id_promote');
    expect(upsertSpy).toHaveBeenCalledTimes(1);
    expect(screen.getByText(/revision_conflict/)).toBeInTheDocument();
    expect(screen.queryByText('Promoted to personal scope')).not.toBeInTheDocument();
    expect(screen.getByText('Remote updated body')).toBeInTheDocument();

    // Deliberate retry sends refreshed revision `rev-2` and succeeds!
    fireEvent.click(screen.getByRole('button', { name: 'Promote → personal' }));
    await waitFor(() => {
      expect(screen.getByText('Promoted to personal scope')).toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenNthCalledWith(2, 'demo.proj-rule', {
      scope_id: 'personal',
      expected_revision: 'rev-2',
    });
  });

  it('stale 409 promote reload failure is ignored after navigating to another memory', async () => {
    let rejectReload!: (err: Error) => void;
    const memA = makeMemory({
      id: 'mem_a',
      key: 'demo.mem-a',
      title: 'Memory A',
      scope_id: 'project:demo-lab',
      revision: 'rev-1',
    });
    const memB = makeMemory({
      id: 'mem_b',
      key: 'demo.mem-b',
      title: 'Memory B',
      scope_id: 'personal',
      revision: 'rev-9',
    });

    vi.spyOn(api, 'getMemory')
      .mockResolvedValueOnce(makeGetResponse(memA))
      .mockImplementationOnce(
        () =>
          new Promise((_, reject) => {
            rejectReload = reject;
          })
      )
      .mockResolvedValueOnce(makeGetResponse(memB));
    vi.spyOn(api, 'upsertMemory').mockRejectedValueOnce(
      new ApiError(409, 'revision_conflict', { error: 'revision_conflict' })
    );

    const { rerender } = render(
      <MemoryInspector memoryKey="mem_a" onClose={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Promote → personal' })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Promote → personal' }));
    await waitFor(() => {
      expect(screen.getByText(/revision_conflict/)).toBeInTheDocument();
    });

    // Navigate to Memory B while A's conflict reload is still in flight
    rerender(<MemoryInspector memoryKey="mem_b" onClose={vi.fn()} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('Memory B')).toBeInTheDocument();
    });

    // Late rejection from A's superseded reload must NOT pollute Memory B!
    rejectReload(new Error('stale reload failure'));
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.queryByText('stale reload failure')).not.toBeInTheDocument();
    expect(screen.getByText('Memory B')).toBeInTheDocument();
  });

  it('save-conflict reload preserves ID-addressed loadedKey without blanking inspector', async () => {
    const memV1 = makeMemory({
      id: 'mem_id_conflict',
      key: 'demo.conflict-rule',
      title: 'Conflict Rule',
      scope_id: 'project:demo-lab',
      revision: 'rev-1',
      body: 'Body v1',
    });
    const memV2 = makeMemory({ ...memV1, revision: 'rev-2', body: 'Remote body v2' });

    const getSpy = vi
      .spyOn(api, 'getMemory')
      .mockResolvedValueOnce(makeGetResponse(memV1))
      .mockResolvedValueOnce(makeGetResponse(memV2));
    vi.spyOn(api, 'upsertMemory').mockRejectedValueOnce(
      new ApiError(409, 'revision_conflict', { error: 'revision_conflict', actual: 'rev-2' })
    );

    render(<MemoryInspector memoryKey="mem_id_conflict" onClose={vi.fn()} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByText('Conflict Rule')).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: 'Edit' }));
    const bodyInput = screen.getByDisplayValue('Body v1') as HTMLTextAreaElement;
    fireEvent.change(bodyInput, { target: { value: 'Edited local draft' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));

    await waitFor(() => expect(getSpy).toHaveBeenCalledTimes(2));
    expect(getSpy).toHaveBeenNthCalledWith(2, 'mem_id_conflict');
    expect(screen.getByText('Conflict Rule')).toBeInTheDocument();
    expect(screen.getByDisplayValue('Edited local draft')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeInTheDocument();
  });

  it('same-handle mutation superseding an in-flight getMemory rejection suppresses stale load error via snapshotGen guard', async () => {
    let rejectRefresh!: (err: Error) => void;
    const memV1 = makeMemory({
      id: 'mem_snap_guard',
      key: 'demo.snap-guard',
      title: 'Snap Guard Rule',
      scope_id: 'project:demo-lab',
      revision: 'rev-1',
      body: 'Body snap',
    });
    const memPromoted = makeMemory({ ...memV1, scope_id: 'personal', revision: 'rev-2' });

    vi.spyOn(api, 'getMemory')
      .mockResolvedValueOnce(makeGetResponse(memV1))
      .mockImplementationOnce(
        () =>
          new Promise((_, reject) => {
            rejectRefresh = reject;
          })
      );
    vi.spyOn(api, 'upsertMemory')
      .mockRejectedValueOnce(
        new ApiError(409, 'revision_conflict', { error: 'revision_conflict', actual: 'rev-1b' })
      )
      .mockResolvedValueOnce(makeUpsertResponse(memPromoted));

    render(
      <MemoryInspector memoryKey="mem_snap_guard" onClose={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Promote → personal' })).toBeInTheDocument();
    });

    // Trigger 409 promote -> starts conflict refresh (still pending on same memory handle!).
    fireEvent.click(screen.getByRole('button', { name: 'Promote → personal' }));
    await waitFor(() => expect(screen.getByText(/revision_conflict/)).toBeInTheDocument());

    // Enter edit mode & save on the SAME handle (bumps snapshotGenRef without bumping loadReqSeqRef!).
    fireEvent.click(screen.getByRole('button', { name: 'Edit' }));
    const bodyInput = screen.getByDisplayValue('Body snap') as HTMLTextAreaElement;
    fireEvent.change(bodyInput, { target: { value: 'Newer same-handle save' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
    await waitFor(() => expect(screen.getByText('Saved to OpLog')).toBeInTheDocument());

    // Now reject the earlier conflict refresh -> snapshotGen guard must suppress its stale error!
    await act(async () => {
      rejectRefresh(new Error('superseded same-handle reload error'));
      await Promise.resolve();
    });
    expect(screen.queryByText('superseded same-handle reload error')).not.toBeInTheDocument();
  });

  it('superseded promote refresh rejecting before a newer save completes does not release save busy state', async () => {
    let rejectRefresh!: (err: Error) => void;
    let resolveSave!: (v: ReturnType<typeof makeUpsertResponse>) => void;
    const memV1 = makeMemory({
      id: 'mem_busy_order',
      key: 'demo.busy-order',
      title: 'Busy Order Rule',
      scope_id: 'project:demo-lab',
      revision: 'rev-1',
      body: 'Body busy',
    });
    const memSaved = makeMemory({ ...memV1, revision: 'rev-2', body: 'Updated body' });

    vi.spyOn(api, 'getMemory')
      .mockResolvedValueOnce(makeGetResponse(memV1))
      .mockImplementationOnce(
        () =>
          new Promise((_, reject) => {
            rejectRefresh = reject;
          })
      );
    vi.spyOn(api, 'upsertMemory')
      .mockRejectedValueOnce(
        new ApiError(409, 'revision_conflict', { error: 'revision_conflict', actual: 'rev-1b' })
      )
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveSave = resolve;
          })
      );

    render(
      <MemoryInspector memoryKey="mem_busy_order" onClose={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Promote → personal' })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Promote → personal' }));
    await waitFor(() => expect(screen.getByText(/revision_conflict/)).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: 'Edit' }));
    fireEvent.change(screen.getByDisplayValue('Body busy'), { target: { value: 'Updated body' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));

    // Save is in flight: Save button must be disabled.
    const saveBtn = screen.getByRole('button', { name: 'Save Changes' });
    expect(saveBtn).toBeDisabled();

    // Earlier promote refresh rejects BEFORE save completes -> Save must stay disabled!
    await act(async () => {
      rejectRefresh(new Error('older promote reload failed'));
      await Promise.resolve();
    });
    expect(screen.getByRole('button', { name: 'Save Changes' })).toBeDisabled();

    await act(async () => {
      resolveSave(makeUpsertResponse(memSaved));
      await Promise.resolve();
    });
    await waitFor(() => expect(screen.getByText('Saved to OpLog')).toBeInTheDocument());
  });

  it('Promote 409 falls back to inline conflict current record when automatic reload fails, then succeeds on retry', async () => {
    const memV1 = makeMemory({
      id: 'mem_promote_inline_cur',
      key: 'demo.promote-inline',
      title: 'Promote Inline Current',
      scope_id: 'project:demo-lab',
      revision: 'rev-1',
      body: 'Body v1',
    });
    const memV2 = makeMemory({ ...memV1, revision: 'rev-2', body: 'Inline current body v2' });
    const memV3 = makeMemory({ ...memV2, scope_id: 'personal', revision: 'rev-3' });

    vi.spyOn(api, 'getMemory')
      .mockResolvedValueOnce(makeGetResponse(memV1))
      .mockRejectedValueOnce(new Error('transient get failure'));
    const upsertSpy = vi
      .spyOn(api, 'upsertMemory')
      .mockRejectedValueOnce(
        new ApiError(409, 'revision_conflict', {
          error: 'revision_conflict',
          actual: 'rev-2',
          current: memV2,
        })
      )
      .mockResolvedValueOnce(makeUpsertResponse(memV3));

    render(
      <MemoryInspector
        memoryKey="mem_promote_inline_cur"
        onClose={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Promote → personal' })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Promote → personal' }));
    await waitFor(() => {
      expect(screen.getByText('Inline current body v2')).toBeInTheDocument();
    });
    expect(screen.getByText(/revision_conflict/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Promote → personal' }));
    await waitFor(() => {
      expect(screen.getByText('Promoted to personal scope')).toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenNthCalledWith(2, 'demo.promote-inline', {
      scope_id: 'personal',
      expected_revision: 'rev-2',
    });
  });

  it('Promote 409 without inline current never resends a known-rejected revision when reload fails', async () => {
    const memV1 = makeMemory({
      id: 'mem_promote_guard',
      key: 'demo.promote-guard',
      title: 'Promote Guard',
      scope_id: 'project:demo-lab',
      revision: 'rev-1',
      body: 'Body v1',
    });
    const memV2 = makeMemory({ ...memV1, revision: 'rev-2', body: 'Remote body v2' });

    const getSpy = vi
      .spyOn(api, 'getMemory')
      .mockResolvedValueOnce(makeGetResponse(memV1))
      .mockRejectedValueOnce(new Error('transient get failure'))
      .mockResolvedValueOnce(makeGetResponse(memV2));
    const upsertSpy = vi
      .spyOn(api, 'upsertMemory')
      .mockRejectedValueOnce(
        new ApiError(409, 'revision_conflict', { error: 'revision_conflict', actual: 'rev-2' })
      );

    render(
      <MemoryInspector memoryKey="mem_promote_guard" onClose={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Promote → personal' })).toBeInTheDocument();
    });

    // 1. Promote hits 409 with no inline `current` AND automatic GET fails -> stays guarded on rev-1.
    fireEvent.click(screen.getByRole('button', { name: 'Promote → personal' }));
    await waitFor(() => {
      expect(screen.getByText(/latest revision could not be loaded/i)).toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenCalledTimes(1);

    // 2. Clicking Promote again while still on rejected `rev-1` reloads instead of resending stale POST!
    fireEvent.click(screen.getByRole('button', { name: 'Promote → personal' }));
    await waitFor(() => {
      expect(getSpy).toHaveBeenCalledTimes(3);
      expect(screen.getByText('Remote body v2')).toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenCalledTimes(1);
    expect(screen.getByText(/Loaded latest memory revision/)).toBeInTheDocument();
  });
});
