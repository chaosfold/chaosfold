import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, act } from '@testing-library/react';
import { MemoryInspector } from '../MemoryInspector';
import { api, setActiveSpace } from '../../lib/api';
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

  it('adds and removes search aliases with validation, Enter key, and error handling', async () => {
    const base = makeMemory({ aliases: ['alpha'] });
    const withBeta = makeMemory({ aliases: ['alpha', 'beta'] });
    const withGamma = makeMemory({ aliases: ['alpha', 'beta', 'gamma'] });
    const afterRemove = makeMemory({ aliases: ['beta', 'gamma'] });

    vi.spyOn(api, 'getMemory').mockResolvedValueOnce(makeGetResponse(base));
    const upsertSpy = vi
      .spyOn(api, 'upsertMemory')
      .mockResolvedValueOnce(makeUpsertResponse(withBeta))
      .mockResolvedValueOnce(makeUpsertResponse(withGamma))
      .mockRejectedValueOnce(new Error('Alias duplicate'))
      .mockRejectedValueOnce('raw alias error')
      .mockResolvedValueOnce(makeUpsertResponse(afterRemove))
      .mockResolvedValueOnce(makeUpsertResponse(afterRemove))
      .mockRejectedValueOnce(new Error('Alias locked'))
      .mockRejectedValueOnce(123);

    const onUpdated = vi.fn();
    const { rerender } = render(
      <MemoryInspector
        memoryKey={base.key}
        onClose={vi.fn()}
        onOpenMemory={vi.fn()}
        onUpdated={onUpdated}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('alpha')).toBeInTheDocument();
    });

    const aliasInput = screen.getByPlaceholderText(/Add search alias/);

    fireEvent.change(aliasInput, { target: { value: '   ' } });
    fireEvent.click(screen.getByRole('button', { name: /Add$/ }));
    expect(upsertSpy).not.toHaveBeenCalled();

    fireEvent.change(aliasInput, { target: { value: 'beta' } });
    fireEvent.keyDown(aliasInput, { key: 'Escape' });
    expect(upsertSpy).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole('button', { name: /Add$/ }));
    await waitFor(() => {
      expect(screen.getByText('Alias "beta" added')).toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenCalledWith(base.key, { add_aliases: ['beta'] });
    expect(onUpdated).toHaveBeenCalledTimes(1);

    rerender(<MemoryInspector memoryKey={base.key} onClose={vi.fn()} onOpenMemory={vi.fn()} />);
    fireEvent.change(aliasInput, { target: { value: 'gamma' } });
    fireEvent.keyDown(aliasInput, { key: 'Enter' });
    await waitFor(() => {
      expect(screen.getByText('Alias "gamma" added')).toBeInTheDocument();
    });

    fireEvent.change(aliasInput, { target: { value: 'err1' } });
    fireEvent.click(screen.getByRole('button', { name: /Add$/ }));
    await waitFor(() => {
      expect(screen.getByText('Alias duplicate')).toBeInTheDocument();
    });

    fireEvent.change(aliasInput, { target: { value: 'err2' } });
    fireEvent.click(screen.getByRole('button', { name: /Add$/ }));
    await waitFor(() => {
      expect(screen.getByText('Failed to add alias')).toBeInTheDocument();
    });

    rerender(
      <MemoryInspector
        memoryKey={base.key}
        onClose={vi.fn()}
        onOpenMemory={vi.fn()}
        onUpdated={onUpdated}
      />
    );
    const removeButtons = screen.getAllByTitle('Remove alias');
    fireEvent.click(removeButtons[0]);
    await waitFor(() => {
      expect(screen.getByText('Removed alias "alpha"')).toBeInTheDocument();
    });
    expect(onUpdated).toHaveBeenCalledTimes(2);

    rerender(<MemoryInspector memoryKey={base.key} onClose={vi.fn()} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getAllByTitle('Remove alias')[0]);
    await waitFor(() => {
      expect(screen.getByText('Removed alias "beta"')).toBeInTheDocument();
    });

    fireEvent.click(screen.getAllByTitle('Remove alias')[0]);
    await waitFor(() => {
      expect(screen.getByText('Alias locked')).toBeInTheDocument();
    });

    fireEvent.click(screen.getAllByTitle('Remove alias')[0]);
    await waitFor(() => {
      expect(screen.getByText('Failed to remove alias')).toBeInTheDocument();
    });
  });

  it('adds graph edges via Link button and Enter key, validates blank input, and handles errors', async () => {
    const base = makeMemory({ edges: [] });
    const withEdge1 = makeMemory({
      edges: [{ src_id: base.key, kind: 'governs_asset', dst_id: 'asset://samples' }],
    });
    const withEdge2 = makeMemory({
      edges: [
        { src_id: base.key, kind: 'governs_asset', dst_id: 'asset://samples' },
        { src_id: base.key, kind: 'routes_skill', dst_id: 'skill://telemetry' },
      ],
    });

    vi.spyOn(api, 'getMemory').mockResolvedValueOnce(makeGetResponse(base));
    const upsertSpy = vi
      .spyOn(api, 'upsertMemory')
      .mockResolvedValueOnce(makeUpsertResponse(withEdge1))
      .mockResolvedValueOnce(makeUpsertResponse(withEdge2))
      .mockRejectedValueOnce(new Error('Invalid edge target'))
      .mockRejectedValueOnce(null);

    const onUpdated = vi.fn();
    const { container, rerender } = render(
      <MemoryInspector
        memoryKey={base.key}
        onClose={vi.fn()}
        onOpenMemory={vi.fn()}
        onUpdated={onUpdated}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('Graph Edges (0)')).toBeInTheDocument();
    });

    const edgeSelect = container.querySelector('select')!;
    const dstInput = screen.getByPlaceholderText(/Target memory key or asset URI/);

    fireEvent.change(dstInput, { target: { value: '   ' } });
    fireEvent.click(screen.getByRole('button', { name: 'Link' }));
    expect(upsertSpy).not.toHaveBeenCalled();

    fireEvent.change(dstInput, { target: { value: 'asset://samples' } });
    fireEvent.keyDown(dstInput, { key: 'Tab' });
    expect(upsertSpy).not.toHaveBeenCalled();

    fireEvent.change(edgeSelect, { target: { value: 'governs_asset' } });
    fireEvent.click(screen.getByRole('button', { name: 'Link' }));
    await waitFor(() => {
      expect(screen.getByText('Edge governs_asset → asset://samples added')).toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenCalledWith(base.key, {
      add_edges: [{ kind: 'governs_asset', dst: 'asset://samples' }],
    });
    expect(onUpdated).toHaveBeenCalledTimes(1);

    rerender(<MemoryInspector memoryKey={base.key} onClose={vi.fn()} onOpenMemory={vi.fn()} />);
    fireEvent.change(edgeSelect, { target: { value: 'routes_skill' } });
    fireEvent.change(dstInput, { target: { value: 'skill://telemetry' } });
    fireEvent.keyDown(dstInput, { key: 'Enter' });
    await waitFor(() => {
      expect(screen.getByText('Edge routes_skill → skill://telemetry added')).toBeInTheDocument();
    });

    fireEvent.change(dstInput, { target: { value: 'bad.key' } });
    fireEvent.click(screen.getByRole('button', { name: 'Link' }));
    await waitFor(() => {
      expect(screen.getByText('Invalid edge target')).toBeInTheDocument();
    });

    fireEvent.change(dstInput, { target: { value: 'bad.key2' } });
    fireEvent.click(screen.getByRole('button', { name: 'Link' }));
    await waitFor(() => {
      expect(screen.getByText('Failed to add edge')).toBeInTheDocument();
    });
  });

  it('auto-dismisses flash toast after 2400ms', async () => {
    vi.useFakeTimers();
    const base = makeMemory({ aliases: [] });
    const updated = makeMemory({ aliases: ['timed-alias'] });

    vi.spyOn(api, 'getMemory').mockResolvedValueOnce(makeGetResponse(base));
    vi.spyOn(api, 'upsertMemory').mockResolvedValueOnce(makeUpsertResponse(updated));

    render(<MemoryInspector memoryKey={base.key} onClose={vi.fn()} onOpenMemory={vi.fn()} />);

    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    const aliasInput = screen.getByPlaceholderText(/Add search alias/);
    fireEvent.change(aliasInput, { target: { value: 'timed-alias' } });
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: /Add$/ }));
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(screen.getByText('Alias "timed-alias" added')).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(2400);
    });

    expect(screen.queryByText('Alias "timed-alias" added')).not.toBeInTheDocument();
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

  it('displays multi-parent incoming edges, jumps to parent, attaches parents via Link, and detaches parents with island refresh and error handling', async () => {
    const childMem = makeMemory({
      key: 'personal.multi-parent-leaf',
      title: 'Multi Parent Leaf',
      is_init: false,
      edges: [],
    });
    const parentRouterMem = makeMemory({ key: 'personal.router-b', is_init: true, edges: [] });

    vi.spyOn(api, 'getMemory')
      .mockResolvedValueOnce({
        ...makeGetResponse(childMem, { linked_skills: [] }),
        parents: ['personal.router-a', 'personal.router-b'],
        reachable_from_init: true,
      })
      .mockResolvedValueOnce({
        ...makeGetResponse(childMem, { linked_skills: [] }),
        parents: ['personal.router-a', 'personal.router-c', 'personal.router-d'],
        reachable_from_init: true,
      })
      .mockResolvedValueOnce({
        ...makeGetResponse(childMem, { linked_skills: [] }),
        parents: [],
        reachable_from_init: false,
        suggested_init_roots: ['personal.router-a'],
      });

    const upsertSpy = vi
      .spyOn(api, 'upsertMemory')
      .mockResolvedValueOnce({
        ...makeUpsertResponse(childMem),
        graph_connectivity: {
          reachable_from_init: true,
          warning: null,
          suggested_init_roots: [],
          parents: ['personal.router-a', 'personal.router-b', 'personal.router-c'],
        },
      })
      .mockResolvedValueOnce(makeUpsertResponse(childMem))
      .mockResolvedValueOnce(makeUpsertResponse(parentRouterMem))
      .mockRejectedValueOnce(new Error('Parent detach blocked'))
      .mockRejectedValueOnce('raw detach error')
      .mockResolvedValueOnce(makeUpsertResponse(parentRouterMem));

    const onOpenMemory = vi.fn();
    const onUpdated = vi.fn();
    const { container, rerender } = render(
      <MemoryInspector
        memoryKey={childMem.key}
        onClose={vi.fn()}
        onOpenMemory={onOpenMemory}
        onUpdated={onUpdated}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('parents (2)')).toBeInTheDocument();
    });
    expect(screen.getByText('Graph Edges (2)')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /^personal\.router-a$/ }));
    expect(onOpenMemory).toHaveBeenCalledWith('personal.router-a');

    const edgeSelect = container.querySelector('select')!;
    const dstInput = screen.getByPlaceholderText(/Target memory key or asset URI/);
    fireEvent.change(edgeSelect, { target: { value: 'parent' } });
    fireEvent.change(dstInput, { target: { value: 'personal.router-c' } });
    fireEvent.click(screen.getByRole('button', { name: 'Link' }));
    await waitFor(() => {
      expect(screen.getByText('Parent personal.router-c attached')).toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenCalledWith(childMem.key, { add_parents: ['personal.router-c'] });
    expect(screen.getByText('parents (3)')).toBeInTheDocument();
    expect(onUpdated).toHaveBeenCalledTimes(1);

    fireEvent.change(dstInput, { target: { value: 'personal.router-d' } });
    fireEvent.click(screen.getByRole('button', { name: 'Link' }));
    await waitFor(() => {
      expect(screen.getByText('Parent personal.router-d attached')).toBeInTheDocument();
    });
    expect(screen.getByText('parents (4)')).toBeInTheDocument();

    fireEvent.click(screen.getByTitle('Detach parent personal.router-b'));
    await waitFor(() => {
      expect(screen.getByText('Detached parent personal.router-b')).toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenCalledWith('personal.router-b', {
      remove_edges: [{ kind: 'load_next', dst: childMem.key }],
    });
    expect(onUpdated).toHaveBeenCalledTimes(3);

    rerender(
      <MemoryInspector memoryKey={childMem.key} onClose={vi.fn()} onOpenMemory={onOpenMemory} />
    );
    fireEvent.click(screen.getByTitle('Detach parent personal.router-a'));
    await waitFor(() => {
      expect(screen.getByText('Parent detach blocked')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTitle('Detach parent personal.router-a'));
    await waitFor(() => {
      expect(screen.getByText('Failed to detach parent')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTitle('Detach parent personal.router-a'));
    await waitFor(() => {
      expect(screen.getByText(/Unreachable Graph Island/)).toBeInTheDocument();
    });
  });

  it('preserves alias draft on error, clears error on retry, resets draft across nodes/close, and guards in-flight space/node switches', async () => {
    setActiveSpace('default');
    const memA = makeMemory({ key: 'demo.mem-a', title: 'Mem A', aliases: ['orig-a'] });
    const memAUpdated = makeMemory({
      key: 'demo.mem-a',
      title: 'Mem A',
      aliases: ['orig-a', 'keep-draft'],
    });
    const memB = makeMemory({ key: 'demo.mem-b', title: 'Mem B', aliases: ['orig-b'] });

    vi.spyOn(api, 'getMemory').mockImplementation(async (k: string) => {
      if (k === memB.key) return makeGetResponse(memB);
      return makeGetResponse(memA);
    });

    let resolveInFlight!: (val: ReturnType<typeof makeUpsertResponse>) => void;
    const inFlightPromise = new Promise<ReturnType<typeof makeUpsertResponse>>((resolve) => {
      resolveInFlight = resolve;
    });

    const upsertSpy = vi
      .spyOn(api, 'upsertMemory')
      .mockRejectedValueOnce(new Error('Transient alias error'))
      .mockResolvedValueOnce(makeUpsertResponse(memAUpdated))
      .mockReturnValueOnce(inFlightPromise);

    const onUpdated = vi.fn();
    const { rerender } = render(
      <MemoryInspector
        memoryKey={memA.key}
        onClose={vi.fn()}
        onOpenMemory={vi.fn()}
        onUpdated={onUpdated}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('orig-a')).toBeInTheDocument();
    });

    // 1. Bug A: failed Add preserves input text & shows error; retry succeeds, clears input & error
    const aliasInput = screen.getByPlaceholderText(/Add search alias/) as HTMLInputElement;
    fireEvent.change(aliasInput, { target: { value: 'keep-draft' } });
    fireEvent.click(screen.getByRole('button', { name: /Add$/ }));
    await waitFor(() => {
      expect(screen.getByText('Transient alias error')).toBeInTheDocument();
    });
    expect(aliasInput.value).toBe('keep-draft');

    fireEvent.click(screen.getByRole('button', { name: /Add$/ }));
    await waitFor(() => {
      expect(screen.getByText('Alias "keep-draft" added')).toBeInTheDocument();
    });
    expect(aliasInput.value).toBe('');
    expect(screen.queryByText('Transient alias error')).not.toBeInTheDocument();
    expect(onUpdated).toHaveBeenCalledTimes(1);

    // 2. Bug B: typing draft on Memory A and switching to Memory B resets newAlias
    fireEvent.change(aliasInput, { target: { value: 'unsaved-for-a' } });
    expect(aliasInput.value).toBe('unsaved-for-a');
    rerender(
      <MemoryInspector
        memoryKey={memB.key}
        onClose={vi.fn()}
        onOpenMemory={vi.fn()}
        onUpdated={onUpdated}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('orig-b')).toBeInTheDocument();
    });
    expect((screen.getByPlaceholderText(/Add search alias/) as HTMLInputElement).value).toBe('');

    // Closing Inspector (`memoryKey={null}`) and reopening also starts with a clean draft
    fireEvent.change(screen.getByPlaceholderText(/Add search alias/), {
      target: { value: 'closing-draft' },
    });
    rerender(
      <MemoryInspector
        memoryKey={null}
        onClose={vi.fn()}
        onOpenMemory={vi.fn()}
        onUpdated={onUpdated}
      />
    );
    rerender(
      <MemoryInspector
        memoryKey={memA.key}
        onClose={vi.fn()}
        onOpenMemory={vi.fn()}
        onUpdated={onUpdated}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('orig-a')).toBeInTheDocument();
    });
    expect((screen.getByPlaceholderText(/Add search alias/) as HTMLInputElement).value).toBe('');

    // 3. In-flight serialization + space/node switch guard drops stale response without mutating target
    const inputAfterReopen = screen.getByPlaceholderText(/Add search alias/) as HTMLInputElement;
    fireEvent.change(inputAfterReopen, { target: { value: 'stale-race' } });
    const addBtn = screen.getByRole('button', { name: /Add$/ });
    fireEvent.click(addBtn);
    fireEvent.click(addBtn); // serialized: second click ignored while in-flight
    expect(upsertSpy).toHaveBeenCalledTimes(3);

    // Switch space while request is in-flight, then resolve old request -> must NOT mutate or notify
    setActiveSpace('corp');
    await act(async () => {
      resolveInFlight(makeUpsertResponse(makeMemory({ key: memA.key, aliases: ['corrupted'] })));
      await inFlightPromise;
    });
    expect(screen.queryByText('corrupted')).not.toBeInTheDocument();
    expect(onUpdated).toHaveBeenCalledTimes(1);
    setActiveSpace('default');
  });
});
