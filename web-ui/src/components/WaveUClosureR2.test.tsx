import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, renderHook, act } from '@testing-library/react';
import {
  ApiError,
  api,
  extractConflictActualRevision,
  isRevisionConflictError,
  setActiveScopeFilter,
} from '../lib/api';
import { compareCells, formatCellValue } from './views/viewFormatters';
import { compareExplorerCells } from './views/useDataTableState';
import { DynamicView } from './DynamicView';
import { useNowDashboardData } from './now/useNowDashboardData';
import { AssetsSqlView } from './AssetsSqlView';
import { WorkstreamCanvas } from './WorkstreamCanvas';
import { TodoDetailModal } from './TodoDetailModal';
import { makeSummary, makeWorkstream } from '../test/workstreams/workstreamsFixtures';
import type { AssetRecord, RecipeRecord, Todo, ViewSummary, WorkstreamSummary } from '../types';

function makeAsset(overrides: Partial<AssetRecord> = {}): AssetRecord {
  return {
    id: 'ast_scope_a',
    scope_id: 'project:demo-lab',
    uri: 'asset://demo-lab/metrics',
    title: 'Scope A Metrics',
    description: 'Service metrics dataset',
    kind: 'data',
    storage_mode: 'managed',
    source_url: '',
    mount_name: 'default',
    remote_prefix: 'metrics.parquet',
    local_blob_sha256: '',
    mime_type: 'application/octet-stream',
    byte_size: 128,
    object_count: 1,
    etag: 'etag_1',
    schema: null,
    current_version: 'v1',
    tags: [],
    derived_from: [],
    provenance: {},
    verification_status: 'verified',
    revision: 'rev_a1',
    created_at: '2026-01-20T00:00:00Z',
    updated_at: '2026-01-20T00:00:00Z',
    descriptor: {
      catalog_status: 'described',
      granularity: 'artifact',
      virtual_path: 'reports',
      when_to_use: 'latency analysis',
      not_for: '',
      aliases: [],
      entities: [],
      access_recipe: '',
      coverage: '',
    },
    ...overrides,
  };
}

function makeRecipe(overrides: Partial<RecipeRecord> = {}): RecipeRecord {
  return {
    id: 'rec_1',
    uri: 'recipe://local/latency-summary',
    title: 'Latency Summary',
    description: 'Latency query recipe',
    tier: 'sql_view',
    version: 1,
    body: 'SELECT p99_ms FROM service_metrics LIMIT 10',
    input_assets: [],
    output_asset: '',
    verification_status: 'verified',
    revision: 'rev_r1',
    updated_at: '2026-01-20T00:00:00Z',
    ...overrides,
  };
}

function makeTodo(overrides: Partial<Todo> = {}): Todo {
  return {
    id: 'tod_r2_1',
    title: 'Audit Latency',
    description: 'Check p99_ms baseline',
    priority: 1,
    status: 'next',
    workstream_id: null,
    blocker_reason: '',
    due_at: null,
    source: 'ui',
    tags: [],
    attachments: [],
    created_at: '2026-01-20T00:00:00Z',
    updated_at: '2026-01-20T00:00:00Z',
    revision: 'rev_1',
    scope_id: 'project:demo-lab',
    ...overrides,
  };
}

describe('Wave U R2 Closure Regressions', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    setActiveScopeFilter('all');
  });

  it('rejects generic state-transition 409 payloads and non-string expected/actual fields', () => {
    const stateConflict = new ApiError(409, 'Invalid transition', {
      expected: 'pending',
      actual: 'closed',
    });
    expect(isRevisionConflictError(stateConflict)).toBe(false);
    expect(extractConflictActualRevision(stateConflict)).toBeNull();

    const numericConflict = new ApiError(409, 'Count mismatch', {
      expected: 1,
      actual: 2,
    });
    expect(isRevisionConflictError(numericConflict)).toBe(false);
    expect(extractConflictActualRevision(numericConflict)).toBeNull();

    const realConflict = new ApiError(409, 'Revision mismatch', {
      error: 'revision_conflict',
      actual: 'rev_2',
    });
    expect(isRevisionConflictError(realConflict)).toBe(true);
    expect(extractConflictActualRevision(realConflict)).toBe('rev_2');
  });

  it('maintains strict comparator transitivity across full finite JS numbers and Decimal256 scales', () => {
    const samples: unknown[] = [-1e308, -1e200, -1e-101, 0, '0', 1e-101, 2, '3', 1e200, 1e308, 'alpha'];
    for (const cmp of [compareCells, compareExplorerCells]) {
      for (let i = 0; i < samples.length; i++) {
        for (let j = 0; j < samples.length; j++) {
          const ab = Math.sign(cmp(samples[i], samples[j], 'asc'));
          const ba = Math.sign(cmp(samples[j], samples[i], 'asc'));
          expect(ab + ba).toBe(0);
          for (let k = 0; k < samples.length; k++) {
            const bc = Math.sign(cmp(samples[j], samples[k], 'asc'));
            const ac = Math.sign(cmp(samples[i], samples[k], 'asc'));
            if (ab <= 0 && bc <= 0) {
              expect(ac).toBeLessThanOrEqual(0);
              if (ab < 0 || bc < 0) expect(ac).toBeLessThan(0);
            }
          }
        }
      }
    }
    expect(formatCellValue('1e-76', 'number:76')).toBe(`0.${'0'.repeat(75)}1`);
    expect(formatCellValue('1e-76', 'number:99')).toBe('1e-76');
  });

  it('prevents child DynamicViewCanvas from running Scope A view URI on scopeGen switch', async () => {
    const viewA: ViewSummary = {
      id: 'view_a1',
      uri: 'view://demo-lab/latency',
      shorthand: 'latency',
      name: 'latency',
      title: 'Latency View A',
      description: 'Scope A view',
      mount: 'nav',
      version: 1,
      verification_status: 'verified',
      health_status: 'ready',
      fingerprint: 'fp_1',
      last_run_at: '2026-01-20T00:00:00Z',
      last_run_status: 'ok',
      input_assets: [],
      scope_id: 'project:demo-lab',
      revision: 'v_a1',
      updated_at: '2026-01-20T00:00:00Z',
    };
    const listSpy = vi
      .spyOn(api, 'listViews')
      .mockResolvedValueOnce({ status: 'ok', total: 1, items: [viewA] })
      .mockImplementationOnce(() => new Promise(() => {}));
    const runSpy = vi.spyOn(api, 'runView').mockResolvedValue({
      uri: viewA.uri,
      title: viewA.title,
      description: viewA.description,
      version: 1,
      revision: viewA.revision,
      fingerprint: viewA.fingerprint,
      passed: true,
      error_failures: 0,
      warn_failures: 0,
      input_versions: {},
      spec: { schema_v: 1, title: viewA.title, mount: 'nav', inputs: {}, blocks: [] },
      queries: {},
      block_kpis: {},
      generated_at: '2026-01-20T00:00:00Z',
    });

    const { rerender } = render(
      <DynamicView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(runSpy).toHaveBeenCalledWith(viewA.uri, undefined, expect.anything()));
    expect(runSpy).toHaveBeenCalledTimes(1);

    setActiveScopeFilter('project:team-alpha');
    rerender(<DynamicView refreshTick={1} scopeGen={1} onOpenMemory={vi.fn()} />);

    await waitFor(() => expect(listSpy).toHaveBeenCalledTimes(2));
    expect(runSpy).toHaveBeenCalledTimes(1);
  });

  it('preserves NowDashboard todos error when sibling listWorkstreams succeeds later and surfaces distinct retry failure', async () => {
    let resolveWs!: (v: { workstreams: WorkstreamSummary[] }) => void;
    vi.spyOn(api, 'listWorkstreams')
      .mockImplementationOnce(() => new Promise((r) => { resolveWs = r; }))
      .mockResolvedValue({ workstreams: [] });
    vi.spyOn(api, 'listTodos')
      .mockRejectedValueOnce(new Error('Todos initial 500'))
      .mockRejectedValueOnce(new Error('Todos retry 503'));
    vi.spyOn(api, 'activity').mockResolvedValue({ items: [] });
    vi.spyOn(api, 'listDaily').mockResolvedValue({
      from_date: '2026-01-01',
      to_date: '2026-01-14',
      tz_offset_minutes: 0,
      days: [],
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [],
      nodes: [],
      edges: [],
      domain_counts: {},
      unreachable_count: 0,
    });
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });

    const { result } = renderHook(() => useNowDashboardData(0, 0));
    await waitFor(() => expect(result.current.todosFailed).toBe(true));

    resolveWs({
      workstreams: [
        makeSummary({
          id: 'ws_demo_1',
          slug: 'demo-stream',
          title: 'Demo Stream',
          scope_id: 'project:demo-lab',
        }),
      ],
    });
    await waitFor(() => expect(result.current.workstreams).toHaveLength(1));
    expect(result.current.workstreamsFailed).toBe(false);
    expect(result.current.todosFailed).toBe(true);
    expect(result.current.loadError).toContain('Todos initial 500');

    await expect(result.current.loadExecution({ surfaceError: true })).rejects.toThrow(
      'Todos retry 503'
    );
    await waitFor(() => expect(result.current.loadError).toContain('Todos retry 503'));
  });

  it('clears Assets selection on SSE-interrupted scope switch and clears SQL recipes on scope switch with code+actual recipe conflict recovery', async () => {
    const assetA = makeAsset();
    const assetB1 = makeAsset({
      id: 'ast_scope_b1',
      scope_id: 'project:team-alpha',
      uri: 'asset://team-alpha/b1',
      title: 'Scope B1 Stale',
      revision: 'rev_b1',
    });
    const assetB2 = makeAsset({
      id: 'ast_scope_b2',
      scope_id: 'project:team-alpha',
      uri: 'asset://team-alpha/b2',
      title: 'Scope B2 Winner',
      revision: 'rev_b2',
    });
    const recipeA = makeRecipe();
    let resolveScopeBFirst!: (v: { assets: AssetRecord[] }) => void;
    let phase: 'scopeA' | 'scopeBAssets' | 'sqlConflict' | 'scopeCFail' = 'scopeA';

    vi.spyOn(api, 'listAssets').mockImplementation(() => {
      if (phase === 'scopeA') return Promise.resolve({ assets: [assetA] });
      if (phase === 'scopeBAssets') {
        phase = 'sqlConflict';
        return new Promise((r) => { resolveScopeBFirst = r; });
      }
      return Promise.resolve({ assets: [assetB2] });
    });
    vi.spyOn(api, 'listRecipes').mockImplementation(() => {
      if (phase === 'scopeCFail') return Promise.resolve({ recipes: [] });
      return Promise.resolve({ recipes: [recipeA] });
    });
    vi.spyOn(api, 'accessAsset').mockImplementation(async (id) => ({
      asset: id === assetB2.id ? assetB2 : id === assetB1.id ? assetB1 : assetA,
      local_path: null,
      linked_memories: [],
    }));
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({ contentType: 'text/plain', text: 'ok' });
    const catalogSpy = vi.spyOn(api, 'queryCatalog').mockImplementation(() => {
      if (phase === 'scopeCFail') {
        return Promise.reject(new Error('Scope C catalog unavailable'));
      }
      return Promise.resolve({ catalog: [] });
    });
    const saveRecipeSpy = vi
      .spyOn(api, 'queryOrRecipe')
      .mockRejectedValueOnce(
        new ApiError(409, 'Revision mismatch', { error: 'revision_conflict', actual: 'rev_r2' })
      )
      .mockResolvedValueOnce({ ok: true, uri: recipeA.uri, revision: 'rev_r3' });

    const { rerender } = render(
      <AssetsSqlView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(screen.getAllByText('Scope A Metrics').length).toBeGreaterThan(0));

    // Switch scope and immediately supersede with SSE refreshTick before first scope B load finishes
    phase = 'scopeBAssets';
    setActiveScopeFilter('project:team-alpha');
    rerender(<AssetsSqlView refreshTick={1} scopeGen={1} onOpenMemory={vi.fn()} />);
    rerender(<AssetsSqlView refreshTick={2} scopeGen={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.queryByText('Scope A Metrics')).not.toBeInTheDocument();
      expect(screen.getAllByText('Scope B2 Winner').length).toBeGreaterThan(0);
    });
    await act(async () => {
      resolveScopeBFirst({ assets: [assetB1] });
    });
    expect(screen.getAllByText('Scope B2 Winner').length).toBeGreaterThan(0);
    expect(screen.queryByText('Scope B1 Stale')).not.toBeInTheDocument();

    // Switch to SQL & Recipes, load recipe, then trigger code+actual conflict without current.recipe
    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/i }));
    await waitFor(() => expect(screen.getByText('Latency Summary')).toBeInTheDocument());

    fireEvent.click(screen.getByText('Latency Summary'));
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/i }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Reload latest' })).toBeInTheDocument();
      expect(screen.getByRole('button', { name: 'Overwrite' })).toBeEnabled();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite' }));
    await waitFor(() => {
      expect(saveRecipeSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ expected_revision: 'rev_r2' })
      );
    });

    // Scope switch on SQL subtab with failing queryCatalog must clear prior recipes and show error
    phase = 'scopeCFail';
    const callsBeforeScopeC = catalogSpy.mock.calls.length;
    rerender(<AssetsSqlView refreshTick={3} scopeGen={2} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(catalogSpy.mock.calls.length).toBeGreaterThan(callsBeforeScopeC);
      expect(screen.queryByText('Latency Summary')).not.toBeInTheDocument();
      expect(screen.getByText('Scope C catalog unavailable')).toBeInTheDocument();
    });
  });

  it('requires authoritative post-reload revision on Canvas 409 Overwrite and clears conflict on non-conflict error', async () => {
    const wsV1 = makeWorkstream({
      id: 'ws_canvas_1',
      slug: 'canvas-r2',
      revision: 'rev_1',
      canvas_layout: {
        cards: [{ id: 'c1', kind: 'note', x: 10, y: 10, w: 200, h: 120, title: 'A', body: 'a' }],
        edges: [],
      },
    });
    let resolveReload!: (v: { detail: typeof wsV1 }) => void;
    const onReloadLatest = vi
      .fn()
      .mockImplementationOnce(() => new Promise((r) => { resolveReload = r; }));
    const onSaveLayout = vi
      .fn()
      .mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict' }))
      .mockRejectedValueOnce(new Error('Backend 500'));

    render(
      <WorkstreamCanvas
        workstream={wsV1}
        refsPreview={[]}
        todos={[]}
        onSaveLayout={onSaveLayout}
        onReloadLatest={onReloadLatest}
        onOpenMemory={vi.fn()}
        onOpenRef={vi.fn()}
      />
    );
    fireEvent.click(screen.getByRole('button', { name: /Sticky Note/i }));
    fireEvent.click(screen.getByRole('button', { name: /Save Canvas\*/i }));

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Overwrite' })).toBeDisabled();
    });

    resolveReload({ detail: { ...wsV1, revision: 'rev_2' } });
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Overwrite' })).not.toBeDisabled();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Overwrite' }));
    await waitFor(() => {
      expect(onSaveLayout).toHaveBeenLastCalledWith(expect.anything(), 'rev_2');
      expect(screen.getByText('Backend 500')).toBeInTheDocument();
      expect(screen.queryByRole('button', { name: 'Overwrite' })).not.toBeInTheDocument();
    });
  });

  it('rejects superseded Todo reload and obsolete fallback revisions after advancing base revision', async () => {
    const todoR1 = makeTodo({ revision: 'rev_1', title: 'Initial Title' });
    let resolveFirstSave!: (v: Todo) => void;
    const deferredSave = vi
      .fn()
      .mockImplementationOnce(() => new Promise<Todo>((r) => { resolveFirstSave = r; }))
      .mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict' }));
    const onConflictReload = vi.fn().mockResolvedValue(false);

    render(
      <TodoDetailModal
        todo={todoR1}
        mode="edit"
        onClose={vi.fn()}
        onSave={deferredSave}
        onConflictReload={onConflictReload}
      />
    );

    const titleInput = screen.getByLabelText('Edit todo title');
    fireEvent.change(titleInput, { target: { value: 'Draft V2' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    fireEvent.change(titleInput, { target: { value: 'Draft V3 newer edit' } });
    resolveFirstSave({ ...todoR1, revision: 'rev_2', title: 'Draft V2' });
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Save todo changes' })).not.toBeDisabled();
    });

    // Second save hits code-only 409; superseded reload returns false -> Overwrite MUST stay disabled
    // even though prop todo.revision ('rev_1') !== draftBaseRevision ('rev_2') because rev_1 is obsolete!
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).toBeDisabled();
    });

    // Manual Reload Latest receiving false (superseded) must NOT discard local draft
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() => {
      expect(screen.getByText(/superseded/i)).toBeInTheDocument();
    });
    expect(titleInput).toHaveValue('Draft V3 newer edit');
  });
});
