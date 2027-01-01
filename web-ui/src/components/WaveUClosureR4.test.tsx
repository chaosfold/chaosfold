import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, renderHook, act } from '@testing-library/react';
import {
  ApiError,
  api,
  extractConflictActualRevision,
  isRevisionConflictError,
  setActiveScopeFilter,
} from '../lib/api';
import { formatCellValue } from './views/viewFormatters';
import { AssetsSqlView } from './AssetsSqlView';
import { DailyView } from './DailyView';
import { SkillsView } from './SkillsView';
import { WorkstreamCanvas } from './WorkstreamCanvas';
import { WorkstreamsView } from './WorkstreamsView';
import { TodoDetailModal } from './TodoDetailModal';
import { CanvasEdgeControlsSvg } from './workstreams/CanvasEdgesSvg';
import { useNowDashboardData } from './now/useNowDashboardData';
import * as todoAttachmentsApi from './todoAttachmentsApi';
import { makeDetailResp, makeListResp } from '../test/nowDaily/dailyFixtures';
import { makeSummary, makeWorkstream } from '../test/workstreams/workstreamsFixtures';
import type {
  AssetRecord,
  CanvasCard,
  CanvasEdge,
  DailyNote,
  RecipeRecord,
  SkillInspectResponse,
  SkillSummary,
  Todo,
  TodoAttachment,
} from '../types';

function makeTodo(overrides: Partial<Todo> = {}): Todo {
  return {
    id: 'tod_r4_1',
    title: 'Verify p99_ms budget',
    description: 'Initial notes',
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

function makeRecipe(overrides: Partial<RecipeRecord> = {}): RecipeRecord {
  return {
    id: 'rec_r4_1',
    uri: 'recipe://local/alpha',
    title: 'Alpha',
    description: 'Alpha query',
    tier: 'sql_view',
    version: 1,
    body: 'SELECT 1 AS a',
    input_assets: [],
    output_asset: '',
    verification_status: 'verified',
    revision: 'rev_r1',
    updated_at: '2026-01-20T00:00:00Z',
    ...overrides,
  };
}

describe('Wave U R4 Shared Primitives & Closure Regressions', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    setActiveScopeFilter('all');
  });

  it('hardens 409 conflict classification and formats 1e308 percent:76 exactly', () => {
    expect(
      isRevisionConflictError(
        new ApiError(409, 'Conflict', {
          error: 'Invalid transition, not a revision conflict',
          expected: 'pending',
          actual: 'closed',
        })
      )
    ).toBe(false);
    expect(
      isRevisionConflictError(
        new ApiError(409, 'Revision mismatch', { expected: 'rev_1', actual: 7 })
      )
    ).toBe(false);
    expect(
      isRevisionConflictError(
        new ApiError(409, 'Conflict', {
          code: 'invalid_transition',
          error: 'revision_conflict-disabled',
          actual: 'closed',
        })
      )
    ).toBe(false);
    const dualField = new ApiError(409, 'Conflict', {
      code: 'CONFLICT',
      error: 'revision_conflict',
      actual: 'rev_9',
    });
    expect(isRevisionConflictError(dualField)).toBe(true);
    expect(extractConflictActualRevision(dualField)).toBe('rev_9');

    const formatted = formatCellValue(1e308, 'percent:76');
    expect(formatted).toBe(`1${'0'.repeat(310)}.${'0'.repeat(76)}%`);
  });

  it('blocks consecutive rejected Overwrite (F07) and prevents stale upload release across Todo switch (F04)', async () => {
    const todoA = makeTodo({ id: 'tod_a', title: 'Todo A', revision: 'rev_1' });
    const todoB = makeTodo({ id: 'tod_b', title: 'Todo B', revision: 'rev_b1' });
    const onSave = vi
      .fn()
      .mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict' }))
      .mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict' }));
    const onReload = vi
      .fn()
      .mockResolvedValueOnce({ ...todoA, revision: 'rev_2' })
      .mockResolvedValueOnce(false);

    let resolveUploadA!: (v: TodoAttachment[] | null) => void;
    let resolveUploadB!: (v: TodoAttachment[] | null) => void;
    vi.spyOn(todoAttachmentsApi, 'uploadTodoImageFiles')
      .mockImplementationOnce(() => new Promise((r) => { resolveUploadA = r; }))
      .mockImplementationOnce(() => new Promise((r) => { resolveUploadB = r; }));

    const { rerender } = render(
      <TodoDetailModal todo={todoA} mode="edit" onClose={vi.fn()} onSave={onSave} onConflictReload={onReload} />
    );

    // 1st 409 -> reload returns rev_2 -> Overwrite enabled
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).toBeEnabled());

    // Parent prop moves to rev_2, then Overwrite submits rev_2 -> 2nd code-only 409 + superseded reload -> Overwrite MUST be disabled!
    rerender(
      <TodoDetailModal todo={{ ...todoA, revision: 'rev_2' }} mode="edit" onClose={vi.fn()} onSave={onSave} onConflictReload={onReload} />
    );
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite with My Draft' }));
    await waitFor(() => {
      expect(onSave).toHaveBeenNthCalledWith(2, expect.anything(), expect.objectContaining({ expected_revision: 'rev_2' }));
      expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).toBeDisabled();
    });

    // Now test F04 + direct A->B switch without unmounting: start upload in Todo A, switch directly to Todo B,
    // verify Todo B uploader is NOT locked, start upload in Todo B, resolve A first -> Save in B MUST stay disabled!
    const fileA = new File(['a'], 'a.png', { type: 'image/png' });
    fireEvent.change(screen.getByLabelText('Upload edited todo image'), { target: { files: [fileA] } });
    rerender(<TodoDetailModal todo={todoB} mode="edit" onClose={vi.fn()} onSave={onSave} />);
    const uploadBInput = screen.getByLabelText('Upload edited todo image');
    expect(uploadBInput).not.toBeDisabled();
    const fileB = new File(['b'], 'b.png', { type: 'image/png' });
    fireEvent.change(uploadBInput, { target: { files: [fileB] } });
    expect(screen.getByRole('button', { name: 'Save todo changes' })).toBeDisabled();

    await act(async () => {
      resolveUploadA([{ filename: 'a.png', blob_file: 'a.png', mime_type: 'image/png', byte_size: 1 }]);
    });
    expect(screen.getByRole('button', { name: 'Save todo changes' })).toBeDisabled();

    await act(async () => {
      resolveUploadB([{ filename: 'b.png', blob_file: 'b.png', mime_type: 'image/png', byte_size: 1 }]);
    });
    await waitFor(() => expect(screen.getByRole('button', { name: 'Save todo changes' })).not.toBeDisabled());
    onSave.mockResolvedValueOnce(todoB);
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() =>
      expect(onSave).toHaveBeenLastCalledWith(
        todoB,
        expect.objectContaining({
          attachments: [expect.objectContaining({ blob_file: 'b.png' })],
        })
      )
    );
  });

  it('preserves SQL edits & locks inputs during Reload latest (F02) and clears unbound URI conflict on rename (F03)', async () => {
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });
    let resolveReload!: (v: { recipes: RecipeRecord[] }) => void;
    let listCalls = 0;
    vi.spyOn(api, 'listRecipes').mockImplementation(() => {
      listCalls += 1;
      if (listCalls === 4) {
        return new Promise((r) => { resolveReload = r; });
      }
      return Promise.resolve({ recipes: [] });
    });

    vi.spyOn(api, 'queryOrRecipe').mockRejectedValueOnce(
      new ApiError(409, 'Revision mismatch', { error: 'revision_conflict', actual: 'rev_r2' })
    );

    render(<AssetsSqlView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/i }));
    const titleInput = await screen.findByPlaceholderText('Save query as Recipe title…');
    const sqlBox = document.querySelector('textarea') as HTMLTextAreaElement;

    fireEvent.change(titleInput, { target: { value: 'Alpha' } });
    fireEvent.change(sqlBox, { target: { value: 'SELECT 10 AS alpha_v1' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/i }));

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Reload latest' })).toBeInTheDocument();
      expect(screen.getByRole('button', { name: 'Overwrite' })).toBeEnabled();
    });

    // F02: Reload latest disables inputs & Save Recipe; even if draft mutates before resolution, SQL is not clobbered
    fireEvent.click(screen.getByRole('button', { name: 'Reload latest' }));
    expect(sqlBox).toBeDisabled();
    expect(titleInput).toBeDisabled();
    expect(screen.getByRole('button', { name: /Save Recipe/i })).toBeDisabled();

    fireEvent.change(sqlBox, { target: { value: 'SELECT 99 AS typed_during_reload' } });
    await act(async () => {
      resolveReload({ recipes: [makeRecipe({ revision: 'rev_r2', body: 'SELECT 2 AS remote_sql' })] });
    });
    await waitFor(() => expect(sqlBox).not.toBeDisabled());
    expect(sqlBox.value).toBe('SELECT 99 AS typed_during_reload');

    // F03: Changing title of unbound recipe from Alpha to Beta clears Alpha's conflict authority
    fireEvent.change(titleInput, { target: { value: 'Beta' } });
    expect(screen.queryByRole('button', { name: 'Overwrite' })).not.toBeInTheDocument();
    expect(screen.queryByText(/409 Conflict/)).not.toBeInTheDocument();

    // Punctuation-only unbound recipe title reuses exact conflictTargetUri on Overwrite even after timestamp advances
    let nowMs = 1700000001000;
    vi.spyOn(Date, 'now').mockImplementation(() => nowMs);
    const saveSymbolTitleSpy = vi
      .spyOn(api, 'queryOrRecipe')
      .mockRejectedValueOnce(
        new ApiError(409, 'Revision mismatch', { error: 'revision_conflict', actual: 'rev_sym_2' })
      )
      .mockResolvedValueOnce({ ok: true, uri: 'recipe://local/1700000001000', revision: 'rev_sym_3' });
    fireEvent.change(titleInput, { target: { value: '### --- ###' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/i }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Overwrite' })).toBeEnabled());
    expect(screen.getByRole('button', { name: /Save Recipe/i })).toBeDisabled();
    nowMs += 5000;
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite' }));
    await waitFor(() =>
      expect(saveSymbolTitleSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({
          uri: 'recipe://local/1700000001000',
          expected_revision: 'rev_sym_2',
        })
      )
    );
  });

  it('preserves explicit Canvas conflict rev r3 over pre-existing SSE prop r2 (F05) and separates coincident reciprocal edges (F28/F29)', async () => {
    const wsV1 = makeWorkstream({
      id: 'ws_f05',
      slug: 'canvas-f05',
      revision: 'rev_1',
      canvas_layout: { cards: [{ id: 'c1', kind: 'note', x: 10, y: 10, w: 200, h: 120, title: 'N1', body: 'b' }], edges: [] },
    });
    const onSaveLayout = vi
      .fn()
      .mockRejectedValueOnce(new ApiError(409, 'Revision mismatch', { error: 'revision_conflict', actual: 'rev_3' }))
      .mockResolvedValueOnce('rev_4');
    const onReloadLatest = vi.fn().mockRejectedValueOnce(new Error('reload offline'));

    const { rerender } = render(
      <WorkstreamCanvas workstream={wsV1} refsPreview={[]} todos={[]} onSaveLayout={onSaveLayout} onReloadLatest={onReloadLatest} onOpenMemory={vi.fn()} onOpenRef={vi.fn()} />
    );
    fireEvent.click(screen.getByRole('button', { name: /Sticky Note/i }));
    // SSE updates prop to rev_2 while draft is dirty at rev_1
    rerender(
      <WorkstreamCanvas workstream={{ ...wsV1, revision: 'rev_2' }} refsPreview={[]} todos={[]} onSaveLayout={onSaveLayout} onReloadLatest={onReloadLatest} onOpenMemory={vi.fn()} onOpenRef={vi.fn()} />
    );
    // Save hits 409 actual: rev_3 while auto-reload fails -> Overwrite MUST submit rev_3 (never downgraded to rev_2!)
    fireEvent.click(screen.getByRole('button', { name: /Save Canvas\*/i }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Overwrite' })).toBeEnabled());
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite' }));
    await waitFor(() => expect(onSaveLayout).toHaveBeenLastCalledWith(expect.anything(), 'rev_3'));

    // F28/F29: coincident reciprocal edges separate controls & ignore IME composing keys
    const cards: CanvasCard[] = [
      { id: 'card_a', kind: 'note', x: 100, y: 100, w: 200, h: 120, title: 'Card A' },
      { id: 'card_b', kind: 'note', x: 100, y: 100, w: 200, h: 120, title: 'Card B' },
    ];
    const edges: CanvasEdge[] = [
      { id: 'e_ab', from: 'card_a', to: 'card_b' },
      { id: 'e_ba', from: 'card_b', to: 'card_a' },
    ];
    const onRemoveEdge = vi.fn();
    render(
      <CanvasEdgeControlsSvg edges={edges} cardById={new Map(cards.map((c) => [c.id, c]))} onRemoveEdge={onRemoveEdge} />
    );
    const btnAB = screen.getByRole('button', { name: 'Remove link from Card A to Card B' });
    const btnBA = screen.getByRole('button', { name: 'Remove link from Card B to Card A' });
    const cAB = btnAB.querySelector('circle');
    const cBA = btnBA.querySelector('circle');
    expect(cAB).not.toBeNull();
    expect(cBA).not.toBeNull();
    const dist = Math.hypot(
      Number(cAB!.getAttribute('cx')) - Number(cBA!.getAttribute('cx')),
      Number(cAB!.getAttribute('cy')) - Number(cBA!.getAttribute('cy'))
    );
    expect(dist).toBeGreaterThanOrEqual(24);

    const composingEvt = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true });
    Object.defineProperty(composingEvt, 'isComposing', { value: true });
    btnAB.dispatchEvent(composingEvt);
    expect(onRemoveEdge).not.toHaveBeenCalled();
    fireEvent.keyDown(btnAB, { key: 'Enter' });
    expect(onRemoveEdge).toHaveBeenCalledWith('e_ab');
    fireEvent.click(btnBA);
    expect(onRemoveEdge).toHaveBeenCalledWith('e_ba');
  });

  it('gates WorkstreamsView Views tab during scope switch, retains Todo edit modal across SSE eviction, and keeps todosFailed on banner dismiss', async () => {
    const wsA = makeWorkstream({ id: 'ws_a', slug: 'stream-a', title: 'Stream A', revision: 'rev_a1' });
    const wsASummary = makeSummary({ id: 'ws_a', slug: 'stream-a', title: 'Stream A', revision: 'rev_a1' });
    const wsB = makeWorkstream({ id: 'ws_b', slug: 'stream-b', title: 'Stream B', revision: 'rev_b1' });
    const wsBSummary = makeSummary({ id: 'ws_b', slug: 'stream-b', title: 'Stream B', revision: 'rev_b1' });
    let resolveScopeBList!: (v: { workstreams: ReturnType<typeof makeSummary>[] }) => void;
    vi.spyOn(api, 'listWorkstreams')
      .mockResolvedValueOnce({ workstreams: [wsASummary] })
      .mockImplementationOnce(() => new Promise((r) => { resolveScopeBList = r; }));
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [], nodes: [], edges: [], domain_counts: {}, unreachable_count: 0,
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: slug === 'stream-b' ? wsB : wsA,
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      active_views: [
        slug === 'stream-b'
          ? {
              id: 'v_ws_2', uri: 'view://team-alpha/ws-b-view', shorthand: 'ws-b', name: 'ws-b',
              title: 'WS B View', description: 'view', mount: 'ws', version: 1,
              verification_status: 'verified', health_status: 'ready', fingerprint: 'fp',
              last_run_at: '2026-01-20T00:00:00Z', last_run_status: 'ok', input_assets: [],
              scope_id: 'project:team-alpha', revision: 'rvb1', updated_at: '2026-01-20T00:00:00Z',
            }
          : {
              id: 'v_ws_1', uri: 'view://demo-lab/ws-a-view', shorthand: 'ws-a', name: 'ws-a',
              title: 'WS A View', description: 'view', mount: 'ws', version: 1,
              verification_status: 'verified', health_status: 'ready', fingerprint: 'fp',
              last_run_at: '2026-01-20T00:00:00Z', last_run_status: 'ok', input_assets: [],
              scope_id: 'project:demo-lab', revision: 'rv1', updated_at: '2026-01-20T00:00:00Z',
            },
      ],
    }));
    const runViewSpy = vi.spyOn(api, 'runView').mockImplementation(async (uri) => ({
      uri, title: uri, description: '', version: 1, revision: 'rv1',
      fingerprint: 'fp', passed: true, error_failures: 0, warn_failures: 0, input_versions: {},
      spec: { schema_v: 1, title: uri, mount: 'ws', inputs: {}, blocks: [] },
      queries: {}, block_kpis: {}, generated_at: '2026-01-20T00:00:00Z',
    }));

    const { rerender } = render(
      <WorkstreamsView initialSlug="stream-a" initialMode="views" refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(runViewSpy).toHaveBeenCalledWith('view://demo-lab/ws-a-view', 'stream-a', expect.anything()));
    expect(runViewSpy).toHaveBeenCalledTimes(1);

    setActiveScopeFilter('project:team-alpha');
    rerender(
      <WorkstreamsView initialSlug="stream-a" initialMode="views" refreshTick={1} scopeGen={1} onOpenMemory={vi.fn()} />
    );
    await Promise.resolve();
    expect(runViewSpy).toHaveBeenCalledTimes(1);

    await act(async () => {
      resolveScopeBList({ workstreams: [wsBSummary] });
    });
    await waitFor(() =>
      expect(runViewSpy).toHaveBeenCalledWith('view://team-alpha/ws-b-view', 'stream-b', expect.anything())
    );
    expect(runViewSpy).toHaveBeenCalledTimes(2);

    // F16: dismissing NowDashboard loadError banner keeps todosFailed true
    vi.restoreAllMocks();
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: [] });
    vi.spyOn(api, 'listTodos').mockRejectedValue(new Error('Todos 500'));
    vi.spyOn(api, 'activity').mockResolvedValue({ items: [] });
    vi.spyOn(api, 'listDaily').mockResolvedValue({ from_date: '2026-01-01', to_date: '2026-01-14', tz_offset_minutes: 0, days: [] });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({ init_keys: [], nodes: [], edges: [], domain_counts: {}, unreachable_count: 0 });
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });

    const { result } = renderHook(() => useNowDashboardData(0, 0));
    await waitFor(() => expect(result.current.todosFailed).toBe(true));
    act(() => result.current.dismissLoadError());
    expect(result.current.loadError).toBeNull();
    expect(result.current.todosFailed).toBe(true);

    // F10: WorkstreamsView Todo edit modal preserves unsaved draft when SSE refresh removes todo from live list
    vi.restoreAllMocks();
    const todoEvicted = makeTodo({ id: 'tod_evict', workstream_id: 'ws_a', title: 'Boundary Todo' });
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: [wsASummary] });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [], nodes: [], edges: [], domain_counts: {}, unreachable_count: 0,
    });
    vi.spyOn(api, 'getWorkstreamDetail')
      .mockResolvedValueOnce({
        workstream: wsA, refs_total: 0, refs_preview: [], todos: [todoEvicted],
        learnings: [], learnings_total: 0, active_views: [],
      })
      .mockResolvedValueOnce({
        workstream: wsA, refs_total: 0, refs_preview: [], todos: [],
        learnings: [], learnings_total: 0, active_views: [],
      });

    const wsvEvict = render(
      <WorkstreamsView initialSlug="stream-a" initialMode="overview" refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(screen.getByText('Boundary Todo')).toBeInTheDocument());
    fireEvent.click(screen.getByTitle('Edit todo'));
    const editTitle = await screen.findByLabelText('Edit todo title');
    fireEvent.change(editTitle, { target: { value: 'Unsaved Draft Survives Eviction' } });

    wsvEvict.rerender(
      <WorkstreamsView initialSlug="stream-a" initialMode="overview" refreshTick={1} scopeGen={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByText(/no longer visible in the current live list/i)).toBeInTheDocument();
    });
    expect(screen.getByLabelText('Edit todo title')).toHaveValue('Unsaved Draft Survives Eviction');
    // Closing an evicted edit modal clears modalTodo cleanly so later re-appearance never pops it open
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    wsvEvict.unmount();
  });

  it('blocks Skills cross-scope inspectSkill after listSkills failure + SSE and recovers Data Card code-only/malformed 409', async () => {
    const baseSkill: SkillSummary = {
      skill_id: 'sk_a', uri: 'skill://demo-lab/skill-a', slug: 'skill-a', title: 'Skill A',
      description: 'Scope A skill', version: 'v1', file_count: 1, total_bytes: 64,
      inline_portable: true, materialized: false, local_dir: null, when_to_use: '',
      access_recipe: '', scope_id: 'project:demo-lab', linked_memories: [],
      updated_at: '2026-01-20T00:00:00Z',
    };
    const skillA: SkillSummary = baseSkill;
    const skillB: SkillSummary = {
      ...baseSkill, skill_id: 'sk_b', uri: 'skill://team-alpha/skill-b', slug: 'skill-b',
      title: 'Skill B', description: 'Scope B skill', scope_id: 'project:team-alpha',
    };
    vi.spyOn(api, 'listSkills')
      .mockResolvedValueOnce({ skills: [skillA], total: 1, active_scope: 'project:demo-lab' })
      .mockRejectedValueOnce(new Error('Scope B skills 503'))
      .mockResolvedValueOnce({ skills: [skillB], total: 1, active_scope: 'project:team-alpha' });
    const inspectSpy = vi.spyOn(api, 'inspectSkill').mockImplementation(
      async (target): Promise<SkillInspectResponse> => ({
        status: 'ok',
        skill_id: target === 'sk_b' ? 'sk_b' : 'sk_a',
        uri: target === 'sk_b' ? skillB.uri : skillA.uri,
        slug: target === 'sk_b' ? 'skill-b' : 'skill-a',
        title: target === 'sk_b' ? 'Skill B' : 'Skill A',
        description: '', version: 'v1', inline_portable: true, materialized: false, local_dir: null,
        scope_id: target === 'sk_b' ? 'project:team-alpha' : 'project:demo-lab',
        lifecycle_status: 'active', files: ['SKILL.md'], file_sizes: { 'SKILL.md': 12 },
        selected_file: 'SKILL.md', content: '# OK', linked_memories: [],
        descriptor: {
          granularity: 'artifact', catalog_status: 'described', when_to_use: '', not_for: '',
          aliases: [], entities: [], access_recipe: '', coverage: '', virtual_path: 'Skills',
        },
        updated_at: '2026-01-20T00:00:00Z',
      })
    );

    const sk = render(<SkillsView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(inspectSpy).toHaveBeenCalledWith('sk_a', 'SKILL.md'));
    expect(inspectSpy).toHaveBeenCalledTimes(1);

    // Switch to Scope B where listSkills fails, then SSE refreshTick arrives -> MUST NOT call inspectSkill('sk_a')
    setActiveScopeFilter('project:team-alpha');
    sk.rerender(<SkillsView refreshTick={1} scopeGen={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByText('Scope B skills 503')).toBeInTheDocument());
    expect(inspectSpy).toHaveBeenCalledTimes(1);

    // Next SSE tick succeeds for Scope B -> inspects sk_b and never sk_a
    sk.rerender(<SkillsView refreshTick={2} scopeGen={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(inspectSpy).toHaveBeenCalledWith('sk_b', 'SKILL.md'));
    expect(inspectSpy).toHaveBeenCalledTimes(2);
    sk.unmount();

    // Data Card: malformed 409 { current: { id, revision: 7 } } must not throw, disables Save Data Card, keeps Reload latest reachable
    vi.restoreAllMocks();
    const assetV1: AssetRecord = {
      id: 'ast_dc_1', scope_id: 'project:demo-lab', uri: 'asset://demo-lab/dc', title: 'DC Asset V1',
      description: 'desc', kind: 'data', storage_mode: 'managed', source_url: '', mount_name: 'default',
      remote_prefix: 'dc.csv', local_blob_sha256: '', mime_type: 'text/csv', byte_size: 10, object_count: 1,
      etag: 'e1', schema: null, current_version: 'v1', tags: [], derived_from: [], provenance: {},
      verification_status: 'verified', revision: 'rev_dc_1',
      created_at: '2026-01-20T00:00:00Z', updated_at: '2026-01-20T00:00:00Z',
      descriptor: {
        catalog_status: 'described', granularity: 'artifact', virtual_path: 'ops', when_to_use: '',
        not_for: '', aliases: [], entities: [], access_recipe: '', coverage: '',
      },
    };
    const assetV2 = { ...assetV1, title: 'DC Asset V2 Remote', revision: 'rev_dc_2' };
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [assetV1] });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({ contentType: 'text/plain', text: 'a,b\n1,2' });
    vi.spyOn(api, 'accessAsset')
      .mockResolvedValueOnce({ asset: assetV1, local_path: null, linked_memories: [] })
      .mockResolvedValueOnce({ asset: assetV2, local_path: null, linked_memories: [] });
    vi.spyOn(api, 'describeAsset')
      .mockRejectedValueOnce(
        new ApiError(409, 'Revision conflict', {
          code: 'revision_conflict',
          current: { id: 'ast_dc_1', revision: 7 },
        })
      )
      .mockRejectedValueOnce(
        new ApiError(409, 'Revision conflict', {
          code: 'revision_conflict',
          actual: 'rev_dc_3',
          current: { id: 'ast_dc_1', title: 'Malformed', description: '', revision: 'rev_dc_3', descriptor: {}, tags: [], derived_from: [] },
        })
      );

    render(<AssetsSqlView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole('button', { name: /Edit Data Card/i })).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: /Edit Data Card/i }));
    fireEvent.click(screen.getByRole('button', { name: /Save Data Card/i }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Reload latest' })).toBeEnabled();
      expect(screen.getByRole('button', { name: 'Overwrite' })).toBeDisabled();
      expect(screen.getByRole('button', { name: /Save Data Card/i })).toBeDisabled();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Reload latest' }));
    await waitFor(() => expect(screen.getByPlaceholderText('Display title')).toHaveValue('DC Asset V2 Remote'));
    // Second 409 with malformed nested descriptor:{} must NOT cache broken record or throw on Reload latest
    fireEvent.change(screen.getByPlaceholderText('Display title'), { target: { value: 'Draft V2' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Data Card/i }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Reload latest' })).toBeEnabled());
    vi.spyOn(api, 'accessAsset').mockResolvedValueOnce({
      asset: { ...assetV2, title: 'DC Asset V3 Clean', revision: 'rev_dc_3' },
      local_path: null,
      linked_memories: [],
    });
    fireEvent.click(screen.getByRole('button', { name: 'Reload latest' }));
    await waitFor(() => expect(screen.getByPlaceholderText('Display title')).toHaveValue('DC Asset V3 Clean'));
  });

  it('enforces causal conflict tracking across Canvas concurrent SSE r3 and Daily stale cache / null reload / scope-gated rollup', async () => {
    // 1. Canvas concurrent SSE r3 during save + delayed 409 actual:r2: Overwrite disabled, Reload Latest r3 succeeds
    const wsR1 = makeWorkstream({
      id: 'ws_causal', slug: 'ws-causal', revision: 'r1',
      canvas_layout: { cards: [{ id: 'c1', kind: 'note', x: 10, y: 10, w: 200, h: 120, title: 'N1', body: 'b' }], edges: [] },
    });
    const wsR3 = {
      ...wsR1,
      revision: 'r3',
      canvas_layout: { cards: [{ id: 'c3', kind: 'note' as const, x: 10, y: 10, w: 200, h: 120, title: 'Remote R3 Card', body: 'r3' }], edges: [] },
    };
    let rejectSave!: (e: unknown) => void;
    const onSaveLayout = vi
      .fn()
      .mockImplementationOnce(() => new Promise((_, rej) => { rejectSave = rej; }))
      .mockResolvedValueOnce('r4');
    const onReloadLatest = vi
      .fn()
      .mockRejectedValueOnce(new Error('auto reload offline'))
      .mockResolvedValueOnce({ detail: wsR3 });

    const canvas = render(
      <WorkstreamCanvas workstream={wsR1} refsPreview={[]} todos={[]} onSaveLayout={onSaveLayout} onReloadLatest={onReloadLatest} onOpenMemory={vi.fn()} onOpenRef={vi.fn()} />
    );
    fireEvent.click(screen.getByRole('button', { name: /Sticky Note/i }));
    fireEvent.click(screen.getByRole('button', { name: /Save Canvas\*/i }));
    // SSE delivers genuinely newer r3 while Save is in flight
    canvas.rerender(
      <WorkstreamCanvas workstream={wsR3} refsPreview={[]} todos={[]} onSaveLayout={onSaveLayout} onReloadLatest={onReloadLatest} onOpenMemory={vi.fn()} onOpenRef={vi.fn()} />
    );
    // Delayed 409 actual: r2 arrives
    await act(async () => {
      rejectSave(new ApiError(409, 'Revision mismatch', { error: 'revision_conflict', actual: 'r2' }));
    });
    await waitFor(() => expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeEnabled());
    expect(screen.getByRole('button', { name: 'Overwrite' })).toBeDisabled();
    // Explicit Reload Latest returning r3 MUST succeed, render Remote R3 Card, and use r3 on subsequent Save
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() => {
      expect(screen.getByDisplayValue('Remote R3 Card')).toBeInTheDocument();
      expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Sticky Note/i }));
    fireEvent.click(screen.getByRole('button', { name: /Save Canvas\*/i }));
    await waitFor(() => expect(onSaveLayout).toHaveBeenLastCalledWith(expect.anything(), 'r3'));
    canvas.unmount();

    // 2. Daily SSE r3 invalidates cached r2 so Reload Latest loads r3; late save does not reload Scope B
    vi.restoreAllMocks();
    const baseNote = makeDetailResp().note!;
    const noteWith = (headline: string, revision: string): DailyNote => ({
      ...baseNote, headline, revision,
    });
    const listDailySpy = vi.spyOn(api, 'listDaily').mockResolvedValue(makeListResp());
    let dailyCalls = 0;
    const getDailySpy = vi.spyOn(api, 'getDaily').mockImplementation(async () => {
      dailyCalls += 1;
      if (dailyCalls === 1) return makeDetailResp({ note: noteWith('R1 Headline', 'r1') });
      if (dailyCalls === 2) return makeDetailResp({ note: noteWith('R2 Cached', 'r2') });
      return makeDetailResp({ note: noteWith('R3 Live SSE', 'r3') });
    });
    let resolveLateSave!: (v: { ok: boolean; note: DailyNote }) => void;
    vi.spyOn(api, 'upsertDailyNote')
      .mockRejectedValueOnce(new ApiError(409, 'Revision mismatch', { error: 'revision_conflict' }))
      .mockImplementationOnce(() => new Promise((r) => { resolveLateSave = r; }));

    const dv = render(
      <DailyView initialDate="2026-01-18" refreshTick={0} scopeGen={0} onOpenWorkstream={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(screen.getByText('R1 Headline')).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: /Edit Brief \/ Note/i }));
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeInTheDocument());

    // SSE refresh delivers r3 while editor is open -> invalidates cached r2
    dv.rerender(
      <DailyView initialDate="2026-01-18" refreshTick={1} scopeGen={0} onOpenWorkstream={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(getDailySpy).toHaveBeenCalledTimes(3));
    await act(async () => { await Promise.resolve(); });
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() => expect(screen.getByDisplayValue('R3 Live SSE')).toBeInTheDocument());

    // Start save in Scope A, switch to Scope B before settlement -> late Scope A save must NOT trigger extra listDaily for Scope B
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));
    setActiveScopeFilter('project:team-alpha');
    dv.rerender(
      <DailyView initialDate="2026-01-18" refreshTick={2} scopeGen={1} onOpenWorkstream={vi.fn()} onOpenMemory={vi.fn()} />
    );
    const listCallsAfterSwitch = listDailySpy.mock.calls.length;
    await act(async () => {
      resolveLateSave({ ok: true, note: noteWith('Late A', 'r4') });
    });
    expect(listDailySpy.mock.calls.length).toBe(listCallsAfterSwitch);
    dv.unmount();

    // 2b. Brand-new Daily note (note: null, baseRevision === '') 409 + null reload preserves draft
    vi.restoreAllMocks();
    vi.spyOn(api, 'listDaily').mockResolvedValue(makeListResp());
    vi.spyOn(api, 'getDaily').mockResolvedValue(makeDetailResp({ note: null }));
    vi.spyOn(api, 'upsertDailyNote').mockRejectedValueOnce(
      new ApiError(409, 'Revision mismatch', { error: 'revision_conflict' })
    );
    const dvNew = render(
      <DailyView initialDate="2026-01-18" refreshTick={0} scopeGen={0} onOpenWorkstream={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(screen.getByRole('button', { name: /Edit Brief \/ Note/i })).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: /Edit Brief \/ Note/i }));
    fireEvent.change(screen.getByLabelText('Daily headline'), { target: { value: 'Brand New Unsaved' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeEnabled());
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() => expect(screen.getByText(/not yet available/i)).toBeInTheDocument());
    expect(screen.getByLabelText('Daily headline')).toHaveValue('Brand New Unsaved');
    dvNew.unmount();

    // 3. Workstream Overview: dirty at r1 -> observes SSE r2, then r3 -> 409 actual:r4 -> stale reload returning r2 is rejected!
    vi.restoreAllMocks();
    const wsO1 = makeWorkstream({ id: 'ws_o1', slug: 'ws-o1', title: 'WS O1', goal: 'Goal R1', revision: 'r1' });
    const wsOSum = makeSummary({ id: 'ws_o1', slug: 'ws-o1', title: 'WS O1', goal: 'Goal R1', revision: 'r1' });
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: [wsOSum] });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({ init_keys: [], nodes: [], edges: [], domain_counts: {}, unreachable_count: 0 });
    vi.spyOn(api, 'getWorkstreamDetail')
      .mockResolvedValueOnce({ workstream: wsO1, refs_total: 0, refs_preview: [], todos: [], learnings: [], learnings_total: 0 })
      .mockResolvedValueOnce({ workstream: { ...wsO1, revision: 'r2', goal: 'Goal R2' }, refs_total: 0, refs_preview: [], todos: [], learnings: [], learnings_total: 0 })
      .mockResolvedValueOnce({ workstream: { ...wsO1, revision: 'r3', goal: 'Goal R3' }, refs_total: 0, refs_preview: [], todos: [], learnings: [], learnings_total: 0 })
      .mockRejectedValueOnce(new Error('auto reload failed'))
      .mockResolvedValueOnce({ workstream: { ...wsO1, revision: 'r2', goal: 'Stale R2' }, refs_total: 0, refs_preview: [], todos: [], learnings: [], learnings_total: 0 });
    vi.spyOn(api, 'manageWorkstream').mockRejectedValueOnce(
      new ApiError(409, 'Revision mismatch', { error: 'revision_conflict', actual: 'r4' })
    );

    const wsv = render(<WorkstreamsView initialSlug="ws-o1" refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole('button', { name: /Edit Doc/i })).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), { target: { value: 'My Unsaved Draft' } });
    // Observe SSE r2, then SSE r3 while editing
    wsv.rerender(<WorkstreamsView initialSlug="ws-o1" refreshTick={1} scopeGen={0} onOpenMemory={vi.fn()} />);
    await act(async () => { await Promise.resolve(); });
    wsv.rerender(<WorkstreamsView initialSlug="ws-o1" refreshTick={2} scopeGen={0} onOpenMemory={vi.fn()} />);
    await act(async () => { await Promise.resolve(); });
    // Save hits 409 actual: r4 -> r1, r2, r3 are all causally obsolete!
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeEnabled());
    // Stale reload returning r2 MUST NOT close editor or discard draft
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() => expect(screen.getByText(/not yet available/i)).toBeInTheDocument());
    expect(screen.getByPlaceholderText('Workstream goal')).toHaveValue('My Unsaved Draft');
    wsv.unmount();
  });

  it('guards unbound SQL 409 authority, consecutive conflict history, malformed Data Card descriptor, and inherited Asset deep links across SSE', async () => {
    // 1. Unbound SQL recipe 409 when sharedRecipes holds Alpha@r3 & Alpha Beta@b1:
    // typing Alpha -> Alpha Beta -> Overwrite b1 -> Alpha MUST NOT poison rev_r3 as obsolete!
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({
      recipes: [
        makeRecipe({ id: 'rec_a', uri: 'recipe://local/alpha', title: 'Alpha', revision: 'rev_r3' }),
        makeRecipe({ id: 'rec_ab', uri: 'recipe://local/alpha-beta', title: 'Alpha Beta', revision: 'rev_b1' }),
      ],
    });
    const saveUnboundSpy = vi
      .spyOn(api, 'queryOrRecipe')
      .mockRejectedValueOnce(
        new ApiError(409, 'Revision mismatch', { error: 'revision_conflict', actual: 'rev_b1' })
      )
      .mockResolvedValueOnce({ ok: true, uri: 'recipe://local/alpha-beta', revision: 'rev_b2' })
      .mockRejectedValueOnce(
        new ApiError(409, 'Revision mismatch: expected empty, actual rev_r3', {
          error: 'revision_conflict',
          actual: 'rev_r3',
        })
      )
      .mockResolvedValueOnce({ ok: true, uri: 'recipe://local/alpha', revision: 'rev_r4' });

    const sqlView = render(<AssetsSqlView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/i }));
    await screen.findByText('Alpha');
    const titleInput = await screen.findByPlaceholderText('Save query as Recipe title…');
    fireEvent.change(titleInput, { target: { value: 'Alpha' } });
    fireEvent.change(titleInput, { target: { value: 'Alpha Beta' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/i }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Overwrite' })).toBeEnabled());
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite' }));
    await waitFor(() => expect(titleInput).toHaveValue(''));

    // Re-entering Alpha must keep rev_r3 fresh and actionable on Overwrite (fails if Alpha Beta poisoned rev_r3)
    fireEvent.change(titleInput, { target: { value: 'Alpha' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/i }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Overwrite' })).toBeEnabled());
    // Clearing SQL disables Overwrite so it cannot be a silent click
    const sqlBox = document.querySelector('textarea') as HTMLTextAreaElement;
    fireEvent.change(sqlBox, { target: { value: '   ' } });
    expect(screen.getByRole('button', { name: 'Overwrite' })).toBeDisabled();
    fireEvent.change(sqlBox, { target: { value: 'SELECT 42 AS ok' } });
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite' }));
    await waitFor(() =>
      expect(saveUnboundSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ uri: 'recipe://local/alpha', expected_revision: 'rev_r3' })
      )
    );
    sqlView.unmount();

    // 2. Consecutive conflict history & same-entity Reload Latest rebase preserving obsolete revisions:
    // (a) r1 -> 409 current:r2 -> Reload Latest rebases to r2 while keeping r1 obsolete -> edit -> code-only 409 -> r1 stays rejected!
    vi.restoreAllMocks();
    const tRebase = makeTodo({ id: 'tod_rb', title: 'Rebase Todo', revision: 'r1' });
    const onSaveRebase = vi
      .fn()
      .mockRejectedValueOnce(
        new ApiError(409, 'Revision conflict', {
          error: 'revision_conflict',
          actual: 'r2',
          current: { ...tRebase, title: 'Remote R2', revision: 'r2' },
        })
      )
      .mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict' }));
    const trb = render(
      <TodoDetailModal todo={tRebase} mode="edit" onClose={vi.fn()} onSave={onSaveRebase} />
    );
    fireEvent.change(screen.getByLabelText('Edit todo title'), { target: { value: 'Draft 1' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeEnabled());
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    expect(screen.getByLabelText('Edit todo title')).toHaveValue('Remote R2');
    fireEvent.change(screen.getByLabelText('Edit todo title'), { target: { value: 'Draft 2 on R2' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).toBeDisabled());
    // Clicking Reload Latest with stale prop r1 MUST NOT discard Draft 2 on R2!
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    expect(screen.getByText(/not yet available/i)).toBeInTheDocument();
    expect(screen.getByLabelText('Edit todo title')).toHaveValue('Draft 2 on R2');
    trb.unmount();

    // (b) r1 -> 409 r2 -> SSE r3, r4 -> Overwrite r4 -> 409 r5 -> stale reload r3 REJECTED!
    const tR1 = makeTodo({ id: 'tod_seq', title: 'Seq Todo', revision: 'r1' });
    const onSaveSeq = vi
      .fn()
      .mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict', actual: 'r2' }))
      .mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict', actual: 'r5' }));
    const onReloadSeq = vi
      .fn()
      .mockRejectedValueOnce(new Error('offline 1'))
      .mockRejectedValueOnce(new Error('offline 2'))
      .mockResolvedValueOnce({ ...tR1, revision: 'r3', title: 'Stale R3' });
    const tm = render(
      <TodoDetailModal todo={tR1} mode="edit" onClose={vi.fn()} onSave={onSaveSeq} onConflictReload={onReloadSeq} />
    );
    fireEvent.change(screen.getByLabelText('Edit todo title'), { target: { value: 'My Draft' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).toBeEnabled());
    tm.rerender(<TodoDetailModal todo={{ ...tR1, revision: 'r3' }} mode="edit" onClose={vi.fn()} onSave={onSaveSeq} onConflictReload={onReloadSeq} />);
    tm.rerender(<TodoDetailModal todo={{ ...tR1, revision: 'r4' }} mode="edit" onClose={vi.fn()} onSave={onSaveSeq} onConflictReload={onReloadSeq} />);
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite with My Draft' }));
    await waitFor(() => {
      expect(onSaveSeq).toHaveBeenNthCalledWith(2, expect.anything(), expect.objectContaining({ expected_revision: 'r4' }));
      expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeEnabled();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() => expect(screen.getByText(/not yet available/i)).toBeInTheDocument());
    expect(screen.getByLabelText('Edit todo title')).toHaveValue('My Draft');
    tm.unmount();

    // 3. Inherited Scope A initialAssetId stays suppressed across subsequent SSE refreshTicks in Scope B
    vi.restoreAllMocks();
    const assetA: AssetRecord = {
      id: 'ast_a', scope_id: 'project:demo-lab', uri: 'asset://demo-lab/a', title: 'Asset A',
      description: '', kind: 'data', storage_mode: 'managed', source_url: '', mount_name: 'default',
      remote_prefix: 'a.csv', local_blob_sha256: '', mime_type: 'text/csv', byte_size: 10, object_count: 1,
      etag: 'ea', schema: null, current_version: 'v1', tags: [], derived_from: [], provenance: {},
      verification_status: 'verified', revision: 'rev_a',
      created_at: '2026-01-20T00:00:00Z', updated_at: '2026-01-20T00:00:00Z',
      descriptor: {
        catalog_status: 'described', granularity: 'artifact', virtual_path: 'ops', when_to_use: '',
        not_for: '', aliases: [], entities: [], access_recipe: '', coverage: '',
      },
    };
    const assetB: AssetRecord = { ...assetA, id: 'ast_b', scope_id: 'project:team-alpha', uri: 'asset://team-alpha/b', title: 'Asset B', revision: 'rev_b' };
    const assetBTick2: AssetRecord = { ...assetB, title: 'Asset B Tick 2', revision: 'rev_b2' };
    let scopeBCall = 0;
    let inScopeB = false;
    vi.spyOn(api, 'listAssets').mockImplementation(async () => {
      if (!inScopeB) return { assets: [assetA] };
      scopeBCall += 1;
      return { assets: [scopeBCall >= 2 ? assetBTick2 : assetB] };
    });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({ contentType: 'text/plain', text: 'ok' });
    const accessSpy = vi.spyOn(api, 'accessAsset').mockImplementation(async (id) => ({
      asset: id === 'ast_b' ? (scopeBCall >= 2 ? assetBTick2 : assetB) : assetA,
      local_path: null,
      linked_memories: [],
    }));
    const av = render(<AssetsSqlView initialAssetId="ast_a" refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(accessSpy).toHaveBeenCalledWith('ast_a'));
    const aCallsBeforeSwitch = accessSpy.mock.calls.filter((c) => c[0] === 'ast_a').length;

    inScopeB = true;
    setActiveScopeFilter('project:team-alpha');
    av.rerender(<AssetsSqlView initialAssetId="ast_a" refreshTick={1} scopeGen={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(accessSpy).toHaveBeenCalledWith('ast_b'));
    // Subsequent SSE tick in Scope B returns distinguishable Asset B Tick 2; MUST NOT call accessAsset("ast_a")!
    av.rerender(<AssetsSqlView initialAssetId="ast_a" refreshTick={2} scopeGen={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getAllByText('Asset B Tick 2').length).toBeGreaterThan(0));
    expect(accessSpy.mock.calls.filter((c) => c[0] === 'ast_a').length).toBe(aCallsBeforeSwitch);
    // Also verify colon-delimited 409 message & foreign current.revision filtering
    expect(
      isRevisionConflictError(
        new ApiError(409, 'Revision mismatch: expected r1, actual r2', { expected: 'r1', actual: 'r2' })
      )
    ).toBe(true);
    expect(
      extractConflictActualRevision(
        new ApiError(409, 'Revision conflict', { error: 'revision_conflict', current: { id: 'other', revision: 'rev_x' } }),
        (cur) => cur.id === 'ast_b'
      )
    ).toBeNull();
  });

  it('closes multi-hop ambiguous conflicts, prior-conflict rebase history, foreign Daily records, clean Canvas recovery, unbound SQL reload rebase, and overview rebase parity', async () => {
    // 1. Multi-hop in-flight SSE (r1 -> r3 -> r2) + delayed 409 actual:r2:
    // Overwrite stays disabled, Reload Latest refuses fallback r2 and validates reload record shape!
    const tBase = makeTodo({ id: 'tod_mh', title: 'Base R1', revision: 'r1' });
    const tR2 = { ...tBase, title: 'Stale R2', revision: 'r2' };
    const tR3 = { ...tBase, title: 'Fresh R3', revision: 'r3' };
    let rejectMh!: (e: unknown) => void;
    const onSaveMh = vi.fn().mockImplementationOnce(() => new Promise((_, rej) => { rejectMh = rej; }));
    const onReloadMh = vi
      .fn()
      .mockRejectedValueOnce(new Error('auto reload offline'))
      .mockResolvedValueOnce({ id: 'tod_mh', revision: 'r3' } as unknown as Todo) // malformed (missing title)
      .mockResolvedValueOnce(tR3);
    const mh = render(
      <TodoDetailModal todo={tBase} mode="edit" onClose={vi.fn()} onSave={onSaveMh} onConflictReload={onReloadMh} />
    );
    fireEvent.change(screen.getByLabelText('Edit todo title'), { target: { value: 'User Draft' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    mh.rerender(<TodoDetailModal todo={tR3} mode="edit" onClose={vi.fn()} onSave={onSaveMh} onConflictReload={onReloadMh} />);
    mh.rerender(<TodoDetailModal todo={tR2} mode="edit" onClose={vi.fn()} onSave={onSaveMh} onConflictReload={onReloadMh} />);
    await act(async () => {
      rejectMh(new ApiError(409, 'Revision conflict', { error: 'revision_conflict', actual: 'r2', current: tR2 }));
    });
    await waitFor(() => expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeEnabled());
    expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).toBeDisabled();
    // Click Reload Latest: must skip stale fallback r2, call server, reject malformed r3, then accept valid r3
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() => expect(screen.getByText(/not yet available/i)).toBeInTheDocument());
    expect(screen.getByLabelText('Edit todo title')).toHaveValue('User Draft');
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() => expect(screen.getByLabelText('Edit todo title')).toHaveValue('Fresh R3'));
    mh.unmount();

    // 2. Prior conflict r2 -> fetched r3 -> rebase r3 -> conflict r4 -> stale fetched r2 MUST be rejected!
    const tHist = makeTodo({ id: 'tod_h2', title: 'H1', revision: 'r1' });
    const onSaveH2 = vi
      .fn()
      .mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict', actual: 'r2' }))
      .mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict', actual: 'r4' }));
    const onReloadH2 = vi
      .fn()
      .mockResolvedValueOnce({ ...tHist, title: 'Remote R3', revision: 'r3' })
      .mockResolvedValueOnce({ ...tHist, title: 'Stale R2', revision: 'r2' })
      .mockResolvedValueOnce({ ...tHist, title: 'Stale R2', revision: 'r2' });
    const h2 = render(
      <TodoDetailModal todo={tHist} mode="edit" onClose={vi.fn()} onSave={onSaveH2} onConflictReload={onReloadH2} />
    );
    fireEvent.change(screen.getByLabelText('Edit todo title'), { target: { value: 'Draft 1' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => expect(onReloadH2).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeEnabled());
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    expect(screen.getByLabelText('Edit todo title')).toHaveValue('Remote R3');
    fireEvent.change(screen.getByLabelText('Edit todo title'), { target: { value: 'Draft on R3' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save todo changes' }));
    await waitFor(() => expect(onReloadH2).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeEnabled());
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() => expect(screen.getByText(/not yet available/i)).toBeInTheDocument());
    expect(screen.getByLabelText('Edit todo title')).toHaveValue('Draft on R3');
    h2.unmount();

    // 3. Daily editor rejects complete foreign-date 409 current record when top-level actual is absent
    vi.restoreAllMocks();
    const baseNote = makeDetailResp().note!;
    vi.spyOn(api, 'listDaily').mockResolvedValue(makeListResp());
    vi.spyOn(api, 'getDaily')
      .mockResolvedValueOnce(makeDetailResp({ note: { ...baseNote, date: '2026-01-18', headline: 'Jan 18 R1', revision: 'r1' } }))
      .mockRejectedValue(new Error('reload offline'));
    vi.spyOn(api, 'upsertDailyNote').mockRejectedValueOnce(
      new ApiError(409, 'Revision conflict', {
        error: 'revision_conflict',
        current: { ...baseNote, date: '2026-01-19', headline: 'Wrong Day Jan 19', revision: 'rev_other_day' },
      })
    );
    const dvForeign = render(
      <DailyView initialDate="2026-01-18" refreshTick={0} scopeGen={0} onOpenWorkstream={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(screen.getByText('Jan 18 R1')).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: /Edit Brief \/ Note/i }));
    fireEvent.change(screen.getByLabelText('Daily headline'), { target: { value: 'My Jan 18 Draft' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));
    await waitFor(() => expect(screen.getByText(/reloading latest note failed/i)).toBeInTheDocument());
    expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).toBeDisabled();
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() => expect(screen.getByLabelText('Daily headline')).toHaveValue('My Jan 18 Draft'));
    expect(screen.queryByDisplayValue('Wrong Day Jan 19')).not.toBeInTheDocument();
    dvForeign.unmount();

    // 4. Clean Canvas 409 recovery: parent auto-reloads r2 -> clean sync clears saveConflict banner (no deadlock!)
    const cleanR1 = makeWorkstream({
      id: 'ws_clean409', slug: 'ws-clean409', revision: 'r1',
      canvas_layout: { cards: [{ id: 'c1', kind: 'note', x: 10, y: 10, w: 200, h: 120, title: 'C1', body: 'b' }], edges: [] },
    });
    const cleanR2 = {
      ...cleanR1, revision: 'r2',
      canvas_layout: { cards: [{ id: 'c2', kind: 'note' as const, x: 10, y: 10, w: 200, h: 120, title: 'Synced R2', body: 'b2' }], edges: [] },
    };
    const onSaveClean = vi.fn().mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict', actual: 'r2' }));
    let rerenderCanvas!: () => void;
    const onReloadClean = vi.fn().mockImplementation(async () => {
      rerenderCanvas();
      return { detail: cleanR2 };
    });
    const cView = render(
      <WorkstreamCanvas workstream={cleanR1} refsPreview={[]} todos={[]} onSaveLayout={onSaveClean} onReloadLatest={onReloadClean} onOpenMemory={vi.fn()} onOpenRef={vi.fn()} />
    );
    rerenderCanvas = () => cView.rerender(
      <WorkstreamCanvas workstream={cleanR2} refsPreview={[]} todos={[]} onSaveLayout={onSaveClean} onReloadLatest={onReloadClean} onOpenMemory={vi.fn()} onOpenRef={vi.fn()} />
    );
    fireEvent.click(screen.getByRole('button', { name: /Save Canvas/i }));
    await waitFor(() => {
      expect(screen.getByDisplayValue('Synced R2')).toBeInTheDocument();
      expect(screen.queryByText(/409 Conflict/i)).not.toBeInTheDocument();
      expect(screen.getByRole('button', { name: /Save Canvas/i })).toBeEnabled();
    });
    cView.unmount();

    // 5. Unbound SQL Reload Latest preserves obsolete r1 + switching punctuation titles invalidates pending save
    vi.restoreAllMocks();
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });
    const recAlphaR1 = makeRecipe({ id: 'rec_u1', uri: 'recipe://local/alpha', title: 'Alpha', body: 'SELECT 1', revision: 'r1' });
    const recAlphaR2 = makeRecipe({ id: 'rec_u1', uri: 'recipe://local/alpha', title: 'Alpha', body: 'SELECT 2', revision: 'r2' });
    let serverRecipes = [recAlphaR1];
    vi.spyOn(api, 'listRecipes').mockImplementation(async () => ({ recipes: serverRecipes }));
    let rejectPunct!: (e: unknown) => void;
    const saveSqlSpy = vi.spyOn(api, 'queryOrRecipe')
      .mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict', actual: 'r1' }))
      .mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict', actual: 'r2', current: { recipe: recAlphaR2 } }))
      .mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict' }))
      .mockImplementationOnce(() => new Promise((_, rej) => { rejectPunct = rej; }));
    const sq = render(<AssetsSqlView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/i }));
    await screen.findByText('Alpha');
    const sqTitle = await screen.findByPlaceholderText('Save query as Recipe title…');
    fireEvent.change(sqTitle, { target: { value: 'Alpha' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/i }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Overwrite' })).toBeEnabled());
    serverRecipes = [recAlphaR2];
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite' }));
    await waitFor(() => {
      expect(saveSqlSpy).toHaveBeenCalledTimes(2);
      expect(screen.getByRole('button', { name: 'Reload latest' })).toBeEnabled();
    });
    // Reload latest from unbound Alpha conflict binds Alpha@r2 while keeping rejected r1 obsolete!
    fireEvent.click(screen.getByRole('button', { name: 'Reload latest' }));
    await waitFor(() => expect(document.querySelector('textarea')).toHaveValue('SELECT 2'));
    serverRecipes = [recAlphaR1]; // stale r1 returned after second conflict!
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/i }));
    await waitFor(() => {
      expect(saveSqlSpy).toHaveBeenCalledTimes(3);
      expect(screen.getByRole('button', { name: 'Reload latest' })).toBeEnabled();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Reload latest' }));
    await waitFor(() => expect(screen.getByText(/not yet available/i)).toBeInTheDocument());
    // Switch to unbound and test punctuation title change ("### --- ###" -> "!!!") invalidating pending save
    fireEvent.click(screen.getByRole('button', { name: /Save as new/i }));
    fireEvent.change(sqTitle, { target: { value: '### --- ###' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/i }));
    fireEvent.change(sqTitle, { target: { value: '!!!' } });
    await act(async () => {
      rejectPunct(new ApiError(409, 'Revision conflict', { error: 'revision_conflict', actual: 'r9' }));
    });
    expect(screen.queryByText(/409 Conflict/i)).not.toBeInTheDocument();
    sq.unmount();

    // 6. Workstream Overview Reload Latest -> re-open Edit Doc preserves obsolete r1 against subsequent code-only 409
    vi.restoreAllMocks();
    const wsOvR1 = makeWorkstream({ id: 'ws_ov_rb', slug: 'ws-ov-rb', revision: 'r1', goal: 'G1' });
    const wsOvR2 = makeWorkstream({ id: 'ws_ov_rb', slug: 'ws-ov-rb', revision: 'r2', goal: 'G2' });
    const wsOvSum = makeSummary({ id: 'ws_ov_rb', slug: 'ws-ov-rb', revision: 'r1', goal: 'G1' });
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({ workstreams: [wsOvSum] });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({ init_keys: [], nodes: [], edges: [], domain_counts: {}, unreachable_count: 0 });
    let ovDetailCalls = 0;
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async () => {
      ovDetailCalls += 1;
      const ws = ovDetailCalls === 1 ? wsOvR1 : ovDetailCalls <= 3 ? wsOvR2 : wsOvR1;
      return { workstream: ws, refs_total: 0, refs_preview: [], todos: [], learnings: [], learnings_total: 0 };
    });
    vi.spyOn(api, 'manageWorkstream')
      .mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict', actual: 'r2' }))
      .mockRejectedValueOnce(new ApiError(409, 'Revision conflict', { error: 'revision_conflict' }));
    const ov = render(<WorkstreamsView initialSlug="ws-ov-rb" refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole('button', { name: /Edit Doc/i })).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), { target: { value: 'Draft 1' } });
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeEnabled());
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() => expect(screen.getByRole('button', { name: /Edit Doc/i })).toBeInTheDocument());
    // Re-open Edit Doc on R2 -> edit -> code-only 409 -> stale reload returning R1 MUST be rejected!
    fireEvent.click(screen.getByRole('button', { name: /Edit Doc/i }));
    fireEvent.change(screen.getByPlaceholderText('Workstream goal'), { target: { value: 'Draft on R2' } });
    fireEvent.click(screen.getByRole('button', { name: /^Save$/ }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeEnabled());
    expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).toBeDisabled();
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    await waitFor(() => expect(screen.getByText(/not yet available/i)).toBeInTheDocument());
    expect(screen.getByPlaceholderText('Workstream goal')).toHaveValue('Draft on R2');
    ov.unmount();

    // 7. Data Card Reload latest rejects wrong-ID fetched asset record
    vi.restoreAllMocks();
    const dcA: AssetRecord = {
      id: 'ast_dc_a', scope_id: 'project:demo-lab', uri: 'asset://demo-lab/dc-a', title: 'DC A',
      description: '', kind: 'data', storage_mode: 'managed', source_url: '', mount_name: 'default',
      remote_prefix: 'a.csv', local_blob_sha256: '', mime_type: 'text/csv', byte_size: 10, object_count: 1,
      etag: 'e1', schema: null, current_version: 'v1', tags: [], derived_from: [], provenance: {},
      verification_status: 'verified', revision: 'r1',
      created_at: '2026-01-20T00:00:00Z', updated_at: '2026-01-20T00:00:00Z',
      descriptor: {
        catalog_status: 'described', granularity: 'artifact', virtual_path: 'ops', when_to_use: '',
        not_for: '', aliases: [], entities: [], access_recipe: '', coverage: '',
      },
    };
    const dcWrongId: AssetRecord = { ...dcA, id: 'ast_dc_b', title: 'Wrong Asset B', revision: 'r2' };
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [dcA] });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({ contentType: 'text/plain', text: 'ok' });
    vi.spyOn(api, 'accessAsset')
      .mockResolvedValueOnce({ asset: dcA, local_path: null, linked_memories: [] })
      .mockResolvedValueOnce({ asset: dcWrongId, local_path: null, linked_memories: [] });
    vi.spyOn(api, 'describeAsset').mockRejectedValueOnce(
      new ApiError(409, 'Revision conflict', { error: 'revision_conflict' })
    );
    const dcView = render(<AssetsSqlView initialAssetId="ast_dc_a" refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole('button', { name: /Edit Data Card/i })).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: /Edit Data Card/i }));
    fireEvent.change(screen.getByPlaceholderText('Display title'), { target: { value: 'My DC Draft' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Data Card/i }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Reload latest' })).toBeEnabled());
    fireEvent.click(screen.getByRole('button', { name: 'Reload latest' }));
    await waitFor(() => expect(screen.getByText(/not yet available/i)).toBeInTheDocument());
    expect(screen.getByPlaceholderText('Display title')).toHaveValue('My DC Draft');
    dcView.unmount();
  });
});
