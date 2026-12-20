import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, act } from '@testing-library/react';
import { MemoryInspector } from './MemoryInspector';
import { api, ApiError } from '../lib/api';
import type { MemoryRecord } from '../types';

function makeMemory(overrides: Partial<MemoryRecord> = {}): MemoryRecord {
  return {
    id: 'mem_1',
    scope_id: 'default',
    key: 'telemetry.series.norm',
    name: 'norm',
    title: 'Normalized Telemetry Window Rule',
    layer: 'detailed',
    status: 'active',
    is_init: true,
    freshness_profile: 'workflow',
    description: 'Always normalize rolling windows for latency telemetry series.',
    body: '# Telemetry Rule\n\nUse `window="norm"` for rolling latency metrics.',
    pattern_key: 'analytics.demo.norm',
    component: 'telemetry',
    kind: 'rule',
    stage: 'verified',
    actionability: 'high',
    recurrence_count: 2,
    last_updated_at: '2026-01-16T10:00:00Z',
    last_confirmed_at: '2026-01-16T10:00:00Z',
    verification_status: 'verified',
    provenance: {},
    revision: 'rev1234567890abcdef',
    aliases: ['cache-rule', 'norm-rule'],
    tags: ['telemetry'],
    related_files: ['src/telemetry/loader.py'],
    related_symbols: ['fetch_spans'],
    source_learning_ids: ['DL-1'],
    edges: [
      { src_id: 'telemetry.series.norm', kind: 'load_next', dst_id: 'telemetry.collector.index' },
      { src_id: 'telemetry.series.norm', kind: 'related', dst_id: 'telemetry.archive.eu' },
      { src_id: 'telemetry.series.norm', kind: 'supersedes', dst_id: 'telemetry.series.legacy' },
      { src_id: 'telemetry.series.norm', kind: 'governs_asset', dst_id: 'asset://eu-1min' },
    ],
    ...overrides,
  };
}

function makeGetResponse(
  memory: MemoryRecord,
  extra: Partial<Awaited<ReturnType<typeof api.getMemory>>> = {}
): Awaited<ReturnType<typeof api.getMemory>> {
  return {
    memory,
    revision: memory.revision,
    linked_assets: ['asset://eu-1min'],
    linked_skills: ['alpha-service'],
    ...extra,
  };
}

function makeUpsertResponse(memory: MemoryRecord) {
  return {
    id: memory.id,
    key: memory.key,
    revision: memory.revision,
    memory,
  };
}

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
    // Clicking linked skill when onOpenSkill is omitted is a safe no-op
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

    // Clicking edges invokes onOpenMemory for each edge group
    fireEvent.click(screen.getByRole('button', { name: /telemetry\.collector\.index/ }));
    fireEvent.click(screen.getByRole('button', { name: /telemetry\.archive\.eu/ }));
    fireEvent.click(screen.getByRole('button', { name: /telemetry\.series\.legacy/ }));
    expect(onOpenMemory).toHaveBeenNthCalledWith(1, 'telemetry.collector.index');
    expect(onOpenMemory).toHaveBeenNthCalledWith(2, 'telemetry.archive.eu');
    expect(onOpenMemory).toHaveBeenNthCalledWith(3, 'telemetry.series.legacy');

    // Clicking Linked Skills chip strips skill://workspace/ prefix and invokes onOpenSkill
    expect(screen.getByText('Linked Skills (1)')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /quality-audit/ }));
    expect(onOpenSkill).toHaveBeenCalledWith('quality-audit');

    // Clicking inside the drawer must not close it
    fireEvent.click(screen.getByText('Normalized Telemetry Window Rule'));
    expect(onClose).not.toHaveBeenCalled();

    // Clicking backdrop closes it
    const backdrop = screen.getByText('Normalized Telemetry Window Rule').closest('.fixed')!;
    fireEvent.click(backdrop);
    expect(onClose).toHaveBeenCalledTimes(1);

    // Clicking header close button closes it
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
    expect(screen.getByText(/No search aliases yet/)).toBeInTheDocument();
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
      freshness_profile: 'volatile',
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

    // Open edit mode and cancel
    fireEvent.click(screen.getByRole('button', { name: /Edit/i }));
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByRole('button', { name: 'Cancel' })).not.toBeInTheDocument();

    // Open edit mode again and edit every control
    fireEvent.click(screen.getByRole('button', { name: /Edit/i }));
    const titleInput = screen.getByDisplayValue('Normalized Telemetry Window Rule');
    fireEvent.change(titleInput, { target: { value: 'Updated Title' } });

    const selects = container.querySelectorAll('select');
    fireEvent.change(selects[0], { target: { value: 'abstract' } });
    fireEvent.change(selects[1], { target: { value: 'archived' } });
    fireEvent.change(selects[2], { target: { value: 'volatile' } });

    const initCheckbox = screen.getByRole('checkbox');
    fireEvent.click(initCheckbox);

    const textareas = container.querySelectorAll('textarea');
    fireEvent.change(textareas[0], { target: { value: 'Updated description' } });
    fireEvent.change(textareas[1], { target: { value: 'Updated markdown body' } });

    // Save using footer "Save Changes" button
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
      freshness_profile: 'volatile',
      is_init: false,
      expected_revision: initial.revision,
    });

    // Save again using header "Save" button without onUpdated prop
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

    // Edit and trigger 409 conflict -> draft stays intact, alert shown with Reload Latest & Overwrite with My Draft!
    fireEvent.click(screen.getByRole('button', { name: /Edit/i }));
    fireEvent.change(screen.getByDisplayValue('Initial Title'), {
      target: { value: 'My Local Draft' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/409 Conflict/i);
      expect(getSpy).toHaveBeenCalledTimes(2);
    });
    // Local draft MUST survive 409!
    expect(screen.getByDisplayValue('My Local Draft')).toBeInTheDocument();

    // Reload Latest refreshes drafts from remote reloaded memory & clears conflict
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    expect(screen.getByDisplayValue('Remote Updated')).toBeInTheDocument();
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();

    // Trigger another 409, then Overwrite with My Draft using latest remote revision
    getSpy.mockResolvedValueOnce(makeGetResponse(reloaded));
    upsertSpy.mockRejectedValueOnce(new ApiError(409, 'Conflict again'));
    // Re-queue calls: 409 then success then 500, Error, string
    upsertSpy.mockReset();
    upsertSpy
      .mockRejectedValueOnce(new ApiError(409, 'Conflict again'))
      .mockResolvedValueOnce(makeUpsertResponse(overwritten))
      .mockRejectedValueOnce(new ApiError(500, 'Internal error'))
      .mockRejectedValueOnce(new Error('Disk full'))
      .mockRejectedValueOnce('unknown failure');
    fireEvent.change(screen.getByDisplayValue('Remote Updated'), {
      target: { value: 'My Local Draft' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite with My Draft' }));
    await waitFor(() => {
      expect(screen.getByText('Saved to OpLog')).toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenNthCalledWith(
      2,
      initial.key,
      expect.objectContaining({ title: 'My Local Draft', expected_revision: 'rev_new' })
    );

    // Non-409 ApiError
    fireEvent.click(screen.getByRole('button', { name: /Edit/i }));
    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
    await waitFor(() => {
      expect(screen.getByText('Internal error')).toBeInTheDocument();
    });

    // Generic Error
    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
    await waitFor(() => {
      expect(screen.getByText('Disk full')).toBeInTheDocument();
    });

    // Non-Error rejection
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

    // Start saving A, then switch key before save resolves -> old save resolves silently without closing/clobbering new key!
    fireEvent.click(screen.getByRole('button', { name: /Edit/i }));
    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
    rerender(<MemoryInspector memoryKey="mem.pending1" onClose={vi.fn()} onOpenMemory={vi.fn()} onUpdated={onUpdated} />);
    expect(screen.queryByText('Alpha Memory')).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /^Save$/ })).not.toBeInTheDocument();
    resolveSaveA(makeUpsertResponse(memA));
    await Promise.resolve();
    expect(onUpdated).toHaveBeenCalledTimes(1);

    // Switch again so pending1 resolve & pending2 reject are both out-of-order and ignored!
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

    // Start saving B then click Cancel before save rejects -> delayed rejection ignored cleanly!
    fireEvent.click(screen.getByRole('button', { name: /Edit/i }));
    fireEvent.click(screen.getByRole('button', { name: 'Save Changes' }));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    rejectSaveA(new Error('Stale save failure'));
    await Promise.resolve();
    expect(screen.queryByText('Stale save failure')).not.toBeInTheDocument();
    expect(upsertSpy).toHaveBeenCalledTimes(2);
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

    // Whitespace-only ignored
    fireEvent.change(aliasInput, { target: { value: '   ' } });
    fireEvent.click(screen.getByRole('button', { name: /Add$/ }));
    expect(upsertSpy).not.toHaveBeenCalled();

    // Non-Enter key ignored
    fireEvent.change(aliasInput, { target: { value: 'beta' } });
    fireEvent.keyDown(aliasInput, { key: 'Escape' });
    expect(upsertSpy).not.toHaveBeenCalled();

    // Add via button click
    fireEvent.click(screen.getByRole('button', { name: /Add$/ }));
    await waitFor(() => {
      expect(screen.getByText('Alias "beta" added')).toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenCalledWith(base.key, { add_aliases: ['beta'] });
    expect(onUpdated).toHaveBeenCalledTimes(1);

    // Add via Enter key (without onUpdated prop)
    rerender(<MemoryInspector memoryKey={base.key} onClose={vi.fn()} onOpenMemory={vi.fn()} />);
    fireEvent.change(aliasInput, { target: { value: 'gamma' } });
    fireEvent.keyDown(aliasInput, { key: 'Enter' });
    await waitFor(() => {
      expect(screen.getByText('Alias "gamma" added')).toBeInTheDocument();
    });

    // Add alias Error & non-Error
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

    // Remove alias with onUpdated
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

    // Remove alias without onUpdated
    rerender(<MemoryInspector memoryKey={base.key} onClose={vi.fn()} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getAllByTitle('Remove alias')[0]);
    await waitFor(() => {
      expect(screen.getByText('Removed alias "beta"')).toBeInTheDocument();
    });

    // Remove alias Error & non-Error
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

    // Whitespace dst ignored
    fireEvent.change(dstInput, { target: { value: '   ' } });
    fireEvent.click(screen.getByRole('button', { name: 'Link' }));
    expect(upsertSpy).not.toHaveBeenCalled();

    // Non-Enter key ignored
    fireEvent.change(dstInput, { target: { value: 'asset://samples' } });
    fireEvent.keyDown(dstInput, { key: 'Tab' });
    expect(upsertSpy).not.toHaveBeenCalled();

    // Add via button with changed kind
    fireEvent.change(edgeSelect, { target: { value: 'governs_asset' } });
    fireEvent.click(screen.getByRole('button', { name: 'Link' }));
    await waitFor(() => {
      expect(screen.getByText('Edge governs_asset → asset://samples added')).toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenCalledWith(base.key, {
      add_edges: [{ kind: 'governs_asset', dst: 'asset://samples' }],
    });
    expect(onUpdated).toHaveBeenCalledTimes(1);

    // Add via Enter key without onUpdated
    rerender(<MemoryInspector memoryKey={base.key} onClose={vi.fn()} onOpenMemory={vi.fn()} />);
    fireEvent.change(edgeSelect, { target: { value: 'routes_skill' } });
    fireEvent.change(dstInput, { target: { value: 'skill://telemetry' } });
    fireEvent.keyDown(dstInput, { key: 'Enter' });
    await waitFor(() => {
      expect(screen.getByText('Edge routes_skill → skill://telemetry added')).toBeInTheDocument();
    });

    // Error & non-Error failures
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

    render(
      <MemoryInspector memoryKey={base.key} onClose={vi.fn()} onOpenMemory={vi.fn()} />
    );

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

    // Reload a project-scoped memory without onUpdated and test Error, non-Error, and success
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

    render(
      <MemoryInspector
        memoryKey={conflictMem.key}
        onClose={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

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

    // Reload an island with no suggested init roots (renders free-text input) and exercise error + fallback paths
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

    // Clicking parent chip opens that parent router in inspector
    fireEvent.click(screen.getByRole('button', { name: /^personal\.router-a$/ }));
    expect(onOpenMemory).toHaveBeenCalledWith('personal.router-a');

    // Attach additional parent via Link bar (with graph_connectivity.parents returned)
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

    // Attach parent via Link bar when graph_connectivity is omitted (fallback branch)
    fireEvent.change(dstInput, { target: { value: 'personal.router-d' } });
    fireEvent.click(screen.getByRole('button', { name: 'Link' }));
    await waitFor(() => {
      expect(screen.getByText('Parent personal.router-d attached')).toBeInTheDocument();
    });
    expect(screen.getByText('parents (4)')).toBeInTheDocument();

    // Detach parent with onUpdated prop
    fireEvent.click(screen.getByTitle('Detach parent personal.router-b'));
    await waitFor(() => {
      expect(screen.getByText('Detached parent personal.router-b')).toBeInTheDocument();
    });
    expect(upsertSpy).toHaveBeenCalledWith('personal.router-b', {
      remove_edges: [{ kind: 'load_next', dst: childMem.key }],
    });
    expect(onUpdated).toHaveBeenCalledTimes(3);

    // Detach parent Error & non-Error rejections, then final detach without onUpdated revealing Island banner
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
});
