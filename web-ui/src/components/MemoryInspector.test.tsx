import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { MemoryInspector } from './MemoryInspector';
import { api, ApiError } from '../lib/api';
import { makeGetResponse, makeMemory, makeUpsertResponse } from '../test/appMemory/memoryFixtures';

describe('MemoryInspector', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('returns null when memoryKey is null and clears state when closed', async () => {
    const getSpy = vi.spyOn(api, 'getMemory').mockResolvedValue(makeGetResponse(makeMemory()));
    const { container, rerender } = render(
      <MemoryInspector memoryKey={null} onClose={vi.fn()} onOpenMemory={vi.fn()} />
    );

    expect(container.firstChild).toBeNull();
    expect(getSpy).not.toHaveBeenCalled();

    const onBack = vi.fn();
    rerender(
      <MemoryInspector
        memoryKey="telemetry.series.norm"
        canGoBack={true}
        onBack={onBack}
        onClose={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('Normalized Telemetry Window Rule')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /alpha-service/ }));
    fireEvent.click(screen.getByRole('button', { name: 'Back to previous view' }));
    expect(onBack).toHaveBeenCalledTimes(1);

    rerender(<MemoryInspector memoryKey={null} onClose={vi.fn()} onOpenMemory={vi.fn()} />);
    expect(container.firstChild).toBeNull();
  });

  it('shows loading state, renders full details and edges, navigates edge targets, and closes via button/backdrop', async () => {
    let resolveLoad!: (val: ReturnType<typeof makeGetResponse>) => void;
    vi.spyOn(api, 'getMemory').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveLoad = res;
        })
    );

    const onClose = vi.fn();
    const onOpenMemory = vi.fn();
    const onOpenSkill = vi.fn();
    render(
      <MemoryInspector
        memoryKey="telemetry.series.norm"
        onClose={onClose}
        onOpenMemory={onOpenMemory}
        onOpenSkill={onOpenSkill}
      />
    );

    expect(screen.getByText('Loading memory…')).toBeInTheDocument();
    expect(screen.getByText('Loading node details…')).toBeInTheDocument();

    const mem = makeMemory();
    resolveLoad({
      ...makeGetResponse(mem, { linked_skills: ['skill://workspace/quality-audit'] }),
      activation_score: 1.38,
      citation_days: 4,
    });

    await waitFor(() => {
      expect(screen.getByText('Normalized Telemetry Window Rule')).toBeInTheDocument();
    });

    expect(screen.getByText('init_set')).toBeInTheDocument();
    expect(screen.getByText('detailed')).toBeInTheDocument();
    expect(screen.getByText('active')).toBeInTheDocument();
    expect(screen.getByText('freshness: workflow')).toBeInTheDocument();
    expect(screen.getByText('act:1.38 · 4d cited')).toBeInTheDocument();
    expect(screen.getByText('rev:rev12345')).toBeInTheDocument();
    expect(screen.getByText('pattern:analytics.demo.norm')).toBeInTheDocument();
    expect(
      screen.getByText('Always normalize rolling windows for latency telemetry series.')
    ).toBeInTheDocument();
    expect(screen.getByText('White-Box Search Aliases (2)')).toBeInTheDocument();
    expect(screen.getByText('cache-rule')).toBeInTheDocument();
    expect(screen.getByText('norm-rule')).toBeInTheDocument();
    expect(screen.getByText('Graph Edges (4)')).toBeInTheDocument();
    expect(screen.getByText('load_next (1)')).toBeInTheDocument();
    expect(screen.getByText('related (1)')).toBeInTheDocument();
    expect(screen.getByText('supersedes (1)')).toBeInTheDocument();
    expect(screen.getByText('src/telemetry/loader.py')).toBeInTheDocument();
    expect(screen.getByText('fetch_spans')).toBeInTheDocument();
    expect(screen.getByText('Telemetry Rule')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /telemetry\.collector\.index/ }));
    fireEvent.click(screen.getByRole('button', { name: /telemetry\.archive\.eu/ }));
    fireEvent.click(screen.getByRole('button', { name: /telemetry\.series\.legacy/ }));
    expect(onOpenMemory).toHaveBeenNthCalledWith(1, 'telemetry.collector.index');
    expect(onOpenMemory).toHaveBeenNthCalledWith(2, 'telemetry.archive.eu');
    expect(onOpenMemory).toHaveBeenNthCalledWith(3, 'telemetry.series.legacy');

    expect(screen.getByText('Linked Skills (1)')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /quality-audit/ }));
    expect(onOpenSkill).toHaveBeenCalledWith('skill://workspace/quality-audit');

    fireEvent.click(screen.getByText('Normalized Telemetry Window Rule'));
    expect(onClose).not.toHaveBeenCalled();

    const backdrop = screen.getByText('Normalized Telemetry Window Rule').closest('.fixed')!;
    fireEvent.click(backdrop);
    expect(onClose).toHaveBeenCalledTimes(1);

    const headerButtons = screen
      .getByText('Normalized Telemetry Window Rule')
      .closest('.border-b')!
      .querySelectorAll('button');
    fireEvent.click(headerButtons[headerButtons.length - 1]);
    expect(onClose).toHaveBeenCalledTimes(2);
  });

  it('renders minimal memory branches (non-init, superseded status, empty title/description/pattern/aliases/edges, partial grounding anchors)', async () => {
    const emptyMem = makeMemory({
      key: 'mem.minimal',
      title: '',
      is_init: false,
      status: 'superseded',
      description: '',
      pattern_key: '',
      aliases: [],
      edges: [],
      related_files: [],
      related_symbols: [],
    });
    const filesOnlyMem = makeMemory({
      key: 'mem.files_only',
      related_files: ['only/file.ts'],
      related_symbols: [],
    });
    const symbolsOnlyMem = makeMemory({
      key: 'mem.symbols_only',
      related_files: [],
      related_symbols: ['OnlySymbol'],
    });
    const guardedSupersededMem = makeMemory({
      key: 'mem.guarded_old',
      related_files: [],
      related_symbols: [],
    });

    const getSpy = vi
      .spyOn(api, 'getMemory')
      .mockResolvedValueOnce(makeGetResponse(emptyMem, { linked_skills: [] }))
      .mockResolvedValueOnce(makeGetResponse(filesOnlyMem))
      .mockResolvedValueOnce(makeGetResponse(symbolsOnlyMem))
      .mockResolvedValueOnce({
        ...makeGetResponse(guardedSupersededMem),
        superseded_by: ['mem.guarded_v2'],
        governing_routers: [
          {
            key: 'personal.ops-router',
            title: 'Ops Router',
            description: 'Check upstream main and worktrees before editing.',
          },
          {
            key: 'personal.silent-router',
            title: 'Silent Router',
            description: '',
          },
        ],
      });

    const onOpenMemory = vi.fn();
    const { rerender } = render(
      <MemoryInspector memoryKey="mem.minimal" onClose={vi.fn()} onOpenMemory={onOpenMemory} />
    );

    await waitFor(() => {
      expect(screen.getByText('superseded')).toBeInTheDocument();
    });
    expect(screen.queryByText('init_set')).not.toBeInTheDocument();
    expect(screen.getByRole('heading', { level: 2 })).toHaveTextContent('mem.minimal');
    expect(screen.queryByText(/Description \(Graph-First/)).not.toBeInTheDocument();
    expect(screen.queryByText(/White-Box Search Aliases/)).not.toBeInTheDocument();
    expect(screen.queryByText(/Graph Edges/)).not.toBeInTheDocument();
    expect(screen.queryByText('Grounding Anchors')).not.toBeInTheDocument();

    rerender(
      <MemoryInspector memoryKey="mem.files_only" onClose={vi.fn()} onOpenMemory={onOpenMemory} />
    );
    await waitFor(() => {
      expect(screen.getByText('only/file.ts')).toBeInTheDocument();
    });

    rerender(
      <MemoryInspector memoryKey="mem.symbols_only" onClose={vi.fn()} onOpenMemory={onOpenMemory} />
    );
    await waitFor(() => {
      expect(screen.getByText('OnlySymbol')).toBeInTheDocument();
    });

    rerender(
      <MemoryInspector memoryKey="mem.guarded_old" onClose={vi.fn()} onOpenMemory={onOpenMemory} />
    );
    await waitFor(() => {
      expect(screen.getByText('Superseded by Newer Memory')).toBeInTheDocument();
    });
    expect(screen.getByText('Governing Router Guardrail')).toBeInTheDocument();
    expect(
      screen.getByText('Check upstream main and worktrees before editing.')
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /mem\.guarded_v2/ }));
    expect(onOpenMemory).toHaveBeenCalledWith('mem.guarded_v2');
    fireEvent.click(screen.getByRole('button', { name: /personal\.ops-router — Ops Router/ }));
    expect(onOpenMemory).toHaveBeenCalledWith('personal.ops-router');
    expect(getSpy).toHaveBeenCalledTimes(4);
  });

  it('displays load errors for Error and non-Error rejections', async () => {
    vi.spyOn(api, 'getMemory')
      .mockRejectedValueOnce(new Error('Network unavailable'))
      .mockRejectedValueOnce('string error');

    const { rerender } = render(
      <MemoryInspector memoryKey="mem.err1" onClose={vi.fn()} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(screen.getByText('Network unavailable')).toBeInTheDocument();
    });
    expect(screen.getByRole('heading', { level: 2 })).toHaveTextContent('mem.err1');

    rerender(<MemoryInspector memoryKey="mem.err2" onClose={vi.fn()} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('Failed to load memory')).toBeInTheDocument();
    });
  });

  it('supports editing all fields, cancelling, saving via footer and header Save buttons, and showing saving state', async () => {
    const initial = makeMemory();
    const updated = makeMemory({
      title: 'Updated Title',
      layer: 'abstract',
      status: 'archived',
      freshness_profile: 'code-env',
      is_init: false,
      description: 'Updated description',
      body: 'Updated markdown body',
      revision: 'rev99999999',
    });

    vi.spyOn(api, 'getMemory').mockResolvedValueOnce(makeGetResponse(initial));

    let resolveSave!: (val: ReturnType<typeof makeUpsertResponse>) => void;
    const upsertSpy = vi
      .spyOn(api, 'upsertMemory')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveSave = res;
          })
      )
      .mockResolvedValueOnce(makeUpsertResponse(updated));

    const onUpdated = vi.fn();
    const { container, rerender } = render(
      <MemoryInspector
        memoryKey={initial.key}
        onClose={vi.fn()}
        onOpenMemory={vi.fn()}
        onUpdated={onUpdated}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Normalized Telemetry Window Rule')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Edit/i }));
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByRole('button', { name: 'Cancel' })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Edit/i }));
    fireEvent.change(screen.getByDisplayValue('Normalized Telemetry Window Rule'), {
      target: { value: 'Updated Title' },
    });

    const selects = container.querySelectorAll('select');
    fireEvent.change(selects[0], { target: { value: 'abstract' } });
    fireEvent.change(selects[1], { target: { value: 'archived' } });
    fireEvent.change(selects[2], { target: { value: 'code-env' } });

    fireEvent.click(screen.getByRole('checkbox'));

    const textareas = container.querySelectorAll('textarea');
    fireEvent.change(textareas[0], { target: { value: 'Updated description' } });
    fireEvent.change(textareas[1], { target: { value: 'Updated markdown body' } });

    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
    expect(screen.getByRole('button', { name: /Saving…/ })).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Save Changes' })).toBeDisabled();

    resolveSave(makeUpsertResponse(updated));

    await waitFor(() => {
      expect(screen.getByText('Saved to OpLog')).toBeInTheDocument();
    });
    expect(onUpdated).toHaveBeenCalledTimes(1);
    expect(upsertSpy).toHaveBeenCalledWith(initial.key, {
      title: 'Updated Title',
      description: 'Updated description',
      body: 'Updated markdown body',
      layer: 'abstract',
      status: 'archived',
      freshness_profile: 'code-env',
      is_init: false,
      expected_revision: initial.revision,
    });

    rerender(
      <MemoryInspector memoryKey={initial.key} onClose={vi.fn()} onOpenMemory={vi.fn()} />
    );
    fireEvent.click(screen.getByRole('button', { name: /Edit/i }));
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));
    await waitFor(() => {
      expect(screen.queryByRole('button', { name: 'Cancel' })).not.toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenCalledTimes(2);
  });

  it('preserves draft on 409 OCC conflict with Reload Latest / Overwrite with My Draft, and handles non-409 save failures', async () => {
    const initial = makeMemory({ revision: 'rev_old', title: 'Initial Title', body: 'Initial Body' });
    const reloaded = makeMemory({ title: 'Remote Updated', body: 'Remote Body', revision: 'rev_new' });
    const overwritten = makeMemory({ title: 'My Local Draft', body: 'Initial Body', revision: 'rev_final' });

    const getSpy = vi
      .spyOn(api, 'getMemory')
      .mockResolvedValueOnce(makeGetResponse(initial))
      .mockResolvedValueOnce(makeGetResponse(reloaded));

    const upsertSpy = vi
      .spyOn(api, 'upsertMemory')
      .mockRejectedValueOnce(new ApiError(409, 'Revision mismatch'))
      .mockResolvedValueOnce(makeUpsertResponse(overwritten))
      .mockRejectedValueOnce(new ApiError(500, 'Internal error'))
      .mockRejectedValueOnce(new Error('Disk full'))
      .mockRejectedValueOnce('unknown failure');

    render(
      <MemoryInspector memoryKey={initial.key} onClose={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByText('Initial Title')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Edit/i }));
    fireEvent.change(screen.getByDisplayValue('Initial Title'), {
      target: { value: 'My Local Draft' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/409 Conflict/i);
      expect(getSpy).toHaveBeenCalledTimes(2);
    });
    expect(screen.getByDisplayValue('My Local Draft')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    expect(screen.getByDisplayValue('Remote Updated')).toBeInTheDocument();
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();

    const reloadedV2 = { ...reloaded, revision: 'rev_new_2' };
    getSpy.mockResolvedValueOnce(makeGetResponse(reloadedV2));
    upsertSpy.mockReset();
    upsertSpy
      .mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict' }))
      .mockResolvedValueOnce(makeUpsertResponse(overwritten))
      .mockRejectedValueOnce(new ApiError(500, 'Internal error'))
      .mockRejectedValueOnce(new Error('Disk full'))
      .mockRejectedValueOnce('unknown failure');
    fireEvent.change(screen.getByDisplayValue('Remote Updated'), {
      target: { value: 'My Local Draft' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).not.toBeDisabled();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite with My Draft' }));
    await waitFor(() => {
      expect(screen.getByText('Saved to OpLog')).toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenNthCalledWith(
      2,
      initial.key,
      expect.objectContaining({ title: 'My Local Draft', expected_revision: 'rev_new_2' })
    );

    fireEvent.click(screen.getByRole('button', { name: /Edit/i }));
    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
    await waitFor(() => {
      expect(screen.getByText('Internal error')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
    await waitFor(() => {
      expect(screen.getByText('Disk full')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
    await waitFor(() => {
      expect(screen.getByText('Save failed')).toBeInTheDocument();
    });
  });

  it('resets editor, hides stale memory during key transitions, and drops out-of-order loads and delayed saves', async () => {
    const memA = makeMemory({ key: 'mem.alpha', title: 'Alpha Memory', revision: 'rev_a' });
    const memB = makeMemory({ key: 'mem.beta', title: 'Beta Memory', revision: 'rev_b' });

    let resolveLoadA2!: (v: ReturnType<typeof makeGetResponse>) => void;
    let rejectLoadStale!: (e: unknown) => void;
    let resolveSaveA!: (v: ReturnType<typeof makeUpsertResponse>) => void;
    let rejectSaveA!: (e: unknown) => void;

    vi.spyOn(api, 'getMemory')
      .mockResolvedValueOnce(makeGetResponse(memA))
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveLoadA2 = res;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise((_, rej) => {
            rejectLoadStale = rej;
          })
      )
      .mockResolvedValueOnce(makeGetResponse(memB));

    const upsertSpy = vi
      .spyOn(api, 'upsertMemory')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveSaveA = res;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise((_, rej) => {
            rejectSaveA = rej;
          })
      );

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
      expect(screen.getByText('Alpha Memory')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Edit/i }));
    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
    rerender(
      <MemoryInspector
        memoryKey="mem.pending1"
        onClose={vi.fn()}
        onOpenMemory={vi.fn()}
        onUpdated={onUpdated}
      />
    );
    expect(screen.queryByText('Alpha Memory')).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /^Save$/ })).not.toBeInTheDocument();
    resolveSaveA(makeUpsertResponse(memA));
    await Promise.resolve();
    expect(onUpdated).toHaveBeenCalledTimes(1);

    rerender(<MemoryInspector memoryKey="mem.pending2" onClose={vi.fn()} onOpenMemory={vi.fn()} />);
    rerender(<MemoryInspector memoryKey={memB.key} onClose={vi.fn()} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('Beta Memory')).toBeInTheDocument();
    });
    resolveLoadA2(makeGetResponse(memA));
    rejectLoadStale(new Error('Stale load error'));
    await Promise.resolve();
    expect(screen.getByText('Beta Memory')).toBeInTheDocument();
    expect(screen.queryByText('Stale load error')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Edit/i }));
    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    rejectSaveA(new Error('Stale save failure'));
    await Promise.resolve();
    expect(screen.queryByText('Stale save failure')).not.toBeInTheDocument();
    expect(upsertSpy).toHaveBeenCalledTimes(2);
  });

  it('keeps editor open and advances baseRevision when user edits draft during an in-flight save', async () => {
    const initial = makeMemory({ title: 'Title V1', revision: 'rev_1' });
    const savedV2 = makeMemory({ title: 'Title V2', revision: 'rev_2' });
    const savedV3 = makeMemory({ title: 'Title V3', revision: 'rev_3' });

    vi.spyOn(api, 'getMemory').mockResolvedValueOnce(makeGetResponse(initial));
    let resolveFirstSave!: (val: ReturnType<typeof makeUpsertResponse>) => void;
    const upsertSpy = vi
      .spyOn(api, 'upsertMemory')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveFirstSave = res;
          })
      )
      .mockResolvedValueOnce(makeUpsertResponse(savedV3));

    render(
      <MemoryInspector memoryKey={initial.key} onClose={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByText('Title V1')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Edit/i }));
    fireEvent.change(screen.getByDisplayValue('Title V1'), { target: { value: 'Title V2' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));

    // Edit again while the first save is still in flight
    fireEvent.change(screen.getByDisplayValue('Title V2'), { target: { value: 'Title V3' } });

    resolveFirstSave(makeUpsertResponse(savedV2));
    await waitFor(() => {
      expect(screen.getByText('Saved earlier draft — unsaved edits preserved')).toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeInTheDocument();
    expect(screen.getByDisplayValue('Title V3')).toBeInTheDocument();

    // Next save must use the updated rev_2 baseRevision and close cleanly
    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
    await waitFor(() => {
      expect(screen.queryByRole('button', { name: 'Cancel' })).not.toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenNthCalledWith(
      2,
      initial.key,
      expect.objectContaining({ title: 'Title V3', expected_revision: 'rev_2' })
    );
  });
});
