import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import {
  DynamicView,
  DynamicViewCanvas,
  compareCells,
  formatCellValue,
  resolveCellTone,
} from '../DynamicView';
import { DataTableExplorer, compareExplorerCells } from '../DataTableExplorer';
import { LiveChartView } from '../LiveChartView';
import { MarkdownView } from '../MarkdownView';
import { resolveRelativeDocPath } from '../markdown/markdownPreprocess';
import { SkillsView } from '../SkillsView';
import { api, setActiveScopeFilter } from '../../lib/api';
import { makeRichSnapshot, makeViewSummary } from '../../test/dataViews/dynamicViewFixtures';
import type { SkillInspectResponse, SkillSummary } from '../../types';

const mermaidRenderMock = vi.fn();
vi.mock('mermaid', () => ({
  default: {
    initialize: vi.fn(),
    render: (...args: unknown[]) => mermaidRenderMock(...args),
  },
}));

function makeSkill(overrides: Partial<SkillSummary> = {}): SkillSummary {
  return {
    skill_id: 'ast_sk_u5',
    uri: 'skill://workspace/ops-check',
    slug: 'ops-check',
    title: 'Ops Check Skill',
    description: 'Check ops invariants',
    version: 'v1',
    file_count: 2,
    total_bytes: 512,
    inline_portable: true,
    materialized: false,
    local_dir: null,
    when_to_use: 'Use for ops audits',
    access_recipe: 'chaosfold skill use ops-check',
    scope_id: 'project:alpha',
    linked_memories: [],
    updated_at: '2026-01-22T08:00:00Z',
    ...overrides,
  };
}

function makeSkillDetail(overrides: Partial<SkillInspectResponse> = {}): SkillInspectResponse {
  return {
    status: 'ok',
    skill_id: 'ast_sk_u5',
    slug: 'ops-check',
    uri: 'skill://workspace/ops-check',
    title: 'Ops Check Skill',
    description: 'Check ops invariants',
    version: 'v1',
    inline_portable: true,
    materialized: false,
    local_dir: null,
    files: ['SKILL.md', 'references/guide.md'],
    file_sizes: { 'SKILL.md': 80, 'references/guide.md': 60 },
    selected_file: 'SKILL.md',
    content: '# Ops Check\n\nRead [Guide](references/guide.md) first.',
    descriptor: {
      granularity: 'artifact',
      catalog_status: 'described',
      when_to_use: 'Use for ops audits',
      not_for: '',
      aliases: [],
      entities: [],
      access_recipe: '',
      coverage: '',
    },
    scope_id: 'project:alpha',
    updated_at: '2026-01-22T08:00:00Z',
    linked_memories: [],
    ...overrides,
  };
}

describe('Views, DataTable, Charts, Markdown & Skills Slice U5 Closure', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    setActiveScopeFilter('all');
    mermaidRenderMock.mockReset();
    Object.assign(navigator, {
      clipboard: { writeText: vi.fn().mockResolvedValue(undefined) },
    });
  });

  it('preserves Decimal128/256 > 2^53 precision in formatCellValue, resolveCellTone, compareCells, and compareExplorerCells', () => {
    expect(formatCellValue('9007199254740993.25', 'number:2')).toBe('9007199254740993.25');
    expect(formatCellValue('0.1234', 'percent:1')).toBe('12.3%');
    expect(formatCellValue('-0.004', 'number:2')).toBe('0.00');
    expect(formatCellValue('1.005', 'number:2')).toBe('1.01');
    expect(formatCellValue('1.5e-4', 'number:5')).toBe('0.00015');
    expect(formatCellValue('1e500', 'number:2')).toBe('1e500');
    expect(formatCellValue('1.2345', 'number:24')).toBe('1.234500000000000000000000');
    expect(formatCellValue(1e-5, 'number:5')).toBe('0.00001');
    expect(formatCellValue(1e21, 'number:0')).toBe('1000000000000000000000');
    // Non-numeric IDs & zero-padded strings must NOT be mangled
    expect(formatCellValue('001', 'number:2')).toBe('001');
    expect(formatCellValue('123abc', 'number:2')).toBe('123abc');
    expect(formatCellValue('Infinity', 'number:2')).toBe('Infinity');

    expect(resolveCellTone('0.05', { lt: 0.1 })).toBe('emerald');
    expect(resolveCellTone('9007199254740993', { gt: 9007199254740992 })).toBe('rose');
    expect(resolveCellTone('001', { gt: 0 })).toBeNull();

    // Strict total-order antisymmetry + transitivity across mixed decimal, non-decimal, NaN, and number inputs
    const mixedSamples: unknown[] = [
      '2', '10', '15x', '001', '0x10', '1e-5', '09007199254740993', '9007199254740993', NaN, 21,
    ];
    for (const cmp of [
      (a: unknown, b: unknown) => compareCells(a, b, 'asc'),
      (a: unknown, b: unknown) => compareExplorerCells(a, b, 'asc'),
    ]) {
      for (const a of mixedSamples) {
        expect(Math.sign(cmp(a, a))).toBe(0);
        for (const b of mixedSamples) {
          expect(Math.sign(cmp(a, b)) + Math.sign(cmp(b, a))).toBe(0);
          for (const c of mixedSamples) {
            if (cmp(a, b) <= 0 && cmp(b, c) <= 0) {
              expect(cmp(a, c)).toBeLessThanOrEqual(0);
            }
          }
        }
      }
    }
    expect(compareCells('100.00', '20.00', 'asc')).toBeGreaterThan(0);
    expect(compareCells('9007199254740993', '9007199254740992', 'asc')).toBeGreaterThan(0);
    expect(compareCells('-5.5', '2.1', 'asc')).toBeLessThan(0);
    expect(compareExplorerCells('9007199254740993', '9007199254740992', 'asc')).toBeGreaterThan(0);
  });

  it('handles DynamicView list loading/error/retry, scopeGen refetch, independent multi-table sorting, vanished filters, and copiedIdx reset', async () => {
    let resolveList!: (v: { status: string; total: number; items: ReturnType<typeof makeViewSummary>[] }) => void;
    const listSpy = vi
      .spyOn(api, 'listViews')
      .mockImplementationOnce(() => new Promise((res) => { resolveList = res; }))
      .mockRejectedValueOnce(new Error('views db error'))
      .mockResolvedValue({ status: 'ok', total: 1, items: [makeViewSummary()] });

    const { rerender, unmount } = render(<DynamicView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);
    expect(screen.getByText('Loading dynamic views…')).toBeInTheDocument();
    resolveList({ status: 'ok', total: 0, items: [] });
    await waitFor(() => expect(screen.getByText('No Dynamic Views Yet')).toBeInTheDocument());

    // Error state on empty list triggered by scopeGen-only change (refreshTick unchanged!) shows role="alert" + Retry
    rerender(<DynamicView refreshTick={0} scopeGen={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent('views db error'));
    expect(screen.queryByText('No Dynamic Views Yet')).not.toBeInTheDocument();

    vi.spyOn(api, 'runView').mockResolvedValue(makeRichSnapshot());
    vi.spyOn(api, 'getWorkstreamRef').mockResolvedValue({
      ref: {
        id: 'ref_svca',
        workstream_id: 'ws_1',
        name: 'doc.md',
        description: '',
        kind: 'reference',
        content_bytes: 10,
        created_at: '2026-01-23T00:00:00Z',
        updated_at: '2026-01-23T00:00:00Z',
        content_md: 'Ref content',
      },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => expect(screen.getByText('Signals Grid')).toBeInTheDocument());
    expect(listSpy).toHaveBeenCalledWith();

    // Copied! resets immediately on switching to another row
    fireEvent.click(screen.getByText('Gateway Inc'));
    fireEvent.click(await screen.findByRole('button', { name: 'Copy Deep-Dive Prompt' }));
    expect(await screen.findByRole('button', { name: 'Copied!' })).toBeInTheDocument();
    fireEvent.click(screen.getByText('AuthEdge Corp'));
    expect(screen.queryByRole('button', { name: 'Copied!' })).not.toBeInTheDocument();
    unmount();

    // Multi-table independent sorting + vanished filter option recovery
    let dropEu = false;
    vi.spyOn(api, 'runView').mockImplementation(async () =>
      makeRichSnapshot({
        spec: {
          schema_v: 1,
          mount: 'nav',
          inputs: { a: 'data://shared/ops/a' },
          blocks: [
            {
              id: 'tbl_1',
              type: 'data_table',
              query: 'q1',
              title: 'Table One',
              row_key: ['id'],
              filters: [
                { column: 'region', kind: 'select', label: 'Region' },
                { column: 'tier', kind: 'pills' },
              ],
              columns: [{ key: 'id', label: 'ID One' }, { key: 'val', label: 'Val One' }],
            },
            {
              id: 'tbl_2',
              type: 'data_table',
              query: 'q2',
              title: 'Table Two',
              row_key: ['id'],
              columns: [{ key: 'id', label: 'ID Two' }, { key: 'val', label: 'Val Two' }],
            },
          ],
        },
        queries: {
          q1: {
            columns: ['id', 'region', 'tier', 'val'],
            rows: dropEu
              ? [
                  { id: 'a2', region: 'US', tier: 'T1', val: 20 },
                  { id: 'a3_post_sse', region: 'AP', tier: 'T3', val: 30 },
                ]
              : [
                  { id: 'a1', region: ' EU ', tier: 'T2', val: 10 },
                  { id: 'a2', region: 'US', tier: 'T1', val: 20 },
                ],
            total_rows: 2,
            row_count: 2,
            truncated: false,
            assertions: [],
            passed: true,
            error_failures: 0,
            warn_failures: 0,
          },
          q2: {
            columns: ['id', 'val'],
            rows: [{ id: 'b1', val: 1 }, { id: 'b2', val: 2 }],
            total_rows: 2,
            row_count: 2,
            truncated: false,
            assertions: [],
            passed: true,
            error_failures: 0,
            warn_failures: 0,
          },
        },
      })
    );

    const canvas = render(
      <DynamicViewCanvas targetUri="view://shared/ops/multi_sort" refreshTick={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(screen.getByText('Table One')).toBeInTheDocument());

    // Sort Table One desc (20 before 10), then sort Table Two desc (2 before 1) -> BOTH tables maintain independent sort order!
    fireEvent.click(screen.getByRole('button', { name: 'Val One' }));
    fireEvent.click(screen.getByRole('button', { name: 'Val One' }));
    fireEvent.click(screen.getByRole('button', { name: 'Val Two' }));
    fireEvent.click(screen.getByRole('button', { name: 'Val Two' }));
    expect(screen.getAllByText(/^a[12]$/).map((el) => el.textContent)).toEqual(['a2', 'a1']);
    expect(screen.getAllByText(/^b[12]$/).map((el) => el.textContent)).toEqual(['b2', 'b1']);

    // Select untrimmed region=" EU " and pill=T2, verify exact match displays a1, then SSE refresh drops them + adds a3_post_sse
    fireEvent.change(screen.getByRole('combobox', { name: 'Region' }), { target: { value: ' EU ' } });
    fireEvent.click(screen.getByRole('button', { name: 'T2' }));
    expect(screen.getByText('a1')).toBeInTheDocument();
    expect(screen.queryByText('a2')).not.toBeInTheDocument();
    dropEu = true;
    canvas.rerender(
      <DynamicViewCanvas targetUri="view://shared/ops/multi_sort" refreshTick={1} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(screen.queryByText('a1')).not.toBeInTheDocument());
    expect(screen.getByRole('combobox', { name: 'Region' })).toHaveValue(' EU ');
    expect(screen.getByRole('button', { name: 'T2' })).toBeInTheDocument();
    fireEvent.change(screen.getByRole('combobox', { name: 'Region' }), { target: { value: '' } });
    fireEvent.click(screen.getByRole('button', { name: 'All' }));
    expect(screen.getByText('a3_post_sse')).toBeInTheDocument();
    expect(screen.getByText('a2')).toBeInTheDocument();
  });

  it('recovers vanished categorical filters and clamps pagination after SSE shrink in DataTableExplorer', () => {
    const initialRows = Array.from({ length: 80 }, (_, idx) => ({
      id: `r_${idx + 1}`,
      env: idx === 0 ? 'staging' : 'prod',
    }));
    const { rerender } = render(
      <DataTableExplorer datasetKey="tbl:1" title="metrics" columns={['id', 'env']} rows={initialRows} />
    );

    // Go to page 4/4
    const nextBtn = screen.getByRole('button', { name: 'Next page' });
    fireEvent.click(nextBtn);
    fireEvent.click(nextBtn);
    fireEvent.click(nextBtn);
    expect(screen.getByText('4 / 4')).toBeInTheDocument();

    // SSE shrinks to 30 rows (2 pages -> displays 2 / 2); single click Previous page goes straight to 1 / 2
    rerender(
      <DataTableExplorer
        datasetKey="tbl:1"
        title="metrics"
        columns={['id', 'env']}
        rows={initialRows.slice(0, 30)}
      />
    );
    expect(screen.getByText('2 / 2')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Previous page' }));
    expect(screen.getByText('1 / 2')).toBeInTheDocument();

    // Filter env=staging, then SSE drops staging so distinct.size < 2 -> select stays visible + Reset filters recovers
    fireEvent.change(screen.getByRole('combobox', { name: 'Filter env' }), { target: { value: 'staging' } });
    rerender(
      <DataTableExplorer
        datasetKey="tbl:1"
        title="metrics"
        columns={['id', 'env']}
        rows={initialRows.slice(1, 5)}
      />
    );
    expect(screen.getByText('No matching rows.')).toBeInTheDocument();
    expect(screen.getByRole('combobox', { name: 'Filter env' })).toHaveValue('staging');
    fireEvent.click(screen.getByRole('button', { name: 'Reset filters' }));
    expect(screen.getByText('r_2')).toBeInTheDocument();
  });

  it('prevents HBar negative label overlap, clamps hoverIdx on row shrink, resolves relative Markdown links, and hides Mermaid toggle on syntax error', async () => {
    const { container, rerender } = render(
      <LiveChartView
        title="Delta HBar"
        chartType="hbar"
        xField="name"
        yField="delta"
        colorBySign
        rows={[{ name: 'ServiceAlpha', delta: -120 }, { name: 'ServiceBeta', delta: 40 }]}
      />
    );
    const negLabel = Array.from(container.querySelectorAll('text')).find((t) => t.textContent === '-120');
    expect(Number(negLabel?.getAttribute('x'))).toBeGreaterThan(140);

    // Cartesian hoverIdx safely clamped when rows shrink while hovering last bar
    rerender(
      <LiveChartView
        title="Bar Shrink"
        chartType="bar"
        xField="k"
        yField="v"
        rows={[{ k: 'A', v: 10 }, { k: 'B', v: 20 }, { k: 'C', v: 30 }]}
      />
    );
    fireEvent.mouseEnter(screen.getByTestId('chart-hit-2'));
    rerender(
      <LiveChartView
        title="Bar Shrink"
        chartType="bar"
        xField="k"
        yField="v"
        rows={[{ k: 'A', v: 10 }]}
      />
    );
    expect(screen.getByText(/BAR · 1 pts/)).toBeInTheDocument();

    // Relative Markdown path resolution & click interception
    expect(resolveRelativeDocPath('SKILL.md', 'references/guide.md#sec')).toBe('references/guide.md');
    expect(resolveRelativeDocPath('docs/a/b.md', '../c.md?raw=1')).toBe('docs/c.md');
    expect(resolveRelativeDocPath('SKILL.md', '../../escape.md')).toBeNull();
    expect(resolveRelativeDocPath('SKILL.md', 'https://example.com/a')).toBeNull();

    const onNavRel = vi.fn();
    mermaidRenderMock.mockRejectedValueOnce(new Error('bad syntax'));
    render(
      <MarkdownView
        content={'[Open Ref](references/guide.md)\n\n```mermaid\nbad >>>\n```'}
        onNavigateRelative={onNavRel}
      />
    );
    fireEvent.click(screen.getByRole('link', { name: 'Open Ref' }));
    expect(onNavRel).toHaveBeenCalledWith('references/guide.md');
    await waitFor(() => expect(screen.getByText(/Mermaid syntax error: bad syntax/)).toBeInTheDocument());
    expect(screen.queryByRole('button', { name: 'Source' })).not.toBeInTheDocument();
  });

  it('reconciles SkillsView on scopeGen switch, clears stale notices/errors, and follows relative SKILL.md links', async () => {
    const sk = makeSkill();
    const listSpy = vi.spyOn(api, 'listSkills').mockResolvedValue({
      skills: [sk],
      total: 1,
      active_scope: 'project:alpha',
    });
    const inspectSpy = vi.spyOn(api, 'inspectSkill').mockImplementation(async (_t, file) =>
      file === 'references/guide.md'
        ? makeSkillDetail({ selected_file: 'references/guide.md', content: '# Reference Guide Body' })
        : makeSkillDetail()
    );
    vi.spyOn(api, 'useSkill')
      .mockRejectedValueOnce(new Error('temp unpack fail'))
      .mockResolvedValueOnce({
        status: 'ok',
        skill_id: sk.skill_id,
        slug: sk.slug,
        uri: sk.uri,
        version: 'v1',
        local_dir: '/tmp/sk/ops-check',
        local_path: '/tmp/sk/ops-check',
        entry_path: '/tmp/sk/ops-check/SKILL.md',
        cache_hit: false,
        bundle_blake3: 'abc',
        files: ['SKILL.md', 'references/guide.md'],
        linked_memories: [],
        next_hint: 'ok',
      });
    vi.spyOn(api, 'setSkillLifecycle').mockRejectedValueOnce(new Error('disable denied'));

    const { rerender } = render(<SkillsView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole('heading', { name: 'Ops Check' })).toBeInTheDocument());

    // Relative link inside SKILL.md switches to references/guide.md in-app
    fireEvent.click(screen.getByRole('link', { name: 'Guide' }));
    await waitFor(() =>
      expect(screen.getByRole('heading', { name: 'Reference Guide Body' })).toBeInTheDocument()
    );
    expect(inspectSpy).toHaveBeenLastCalledWith('ast_sk_u5', 'references/guide.md');

    // Error -> retry success clears red error banner; next failure clears green matNotice
    fireEvent.click(screen.getByRole('button', { name: 'Materialize to Cache' }));
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent('temp unpack fail'));

    fireEvent.click(screen.getByRole('button', { name: 'Materialize to Cache' }));
    await waitFor(() => expect(screen.getByText(/Materialized to \/tmp\/sk\/ops-check/)).toBeInTheDocument());
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Disable' }));
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent('disable denied'));
    expect(screen.queryByText(/Materialized to/)).not.toBeInTheDocument();

    // Unresolved relative link inside SKILL.md surfaces visible role="alert" instead of failing silently
    inspectSpy.mockResolvedValueOnce(
      makeSkillDetail({
        selected_file: 'SKILL.md',
        content: '# Ops Check\n\nBroken [Missing Doc](references/missing.md) link.',
      })
    );
    fireEvent.click(screen.getByRole('button', { name: /SKILL\.md/ }));
    await waitFor(() => expect(screen.getByRole('link', { name: 'Missing Doc' })).toBeInTheDocument());
    fireEvent.click(screen.getByRole('link', { name: 'Missing Doc' }));
    await waitFor(() =>
      expect(screen.getByRole('alert')).toHaveTextContent(/references\/missing\.md/)
    );

    // Same-skill file switch while materialize is in flight MUST NOT deadlock actionBusy after completion
    let resolveInFlightMat!: (v: Awaited<ReturnType<typeof api.useSkill>>) => void;
    vi.spyOn(api, 'useSkill').mockImplementationOnce(
      () => new Promise((res) => { resolveInFlightMat = res; })
    );
    fireEvent.click(screen.getByRole('button', { name: 'Materialize to Cache' }));
    expect(screen.getByRole('button', { name: 'Materialize to Cache' })).toBeDisabled();
    fireEvent.click(screen.getByRole('button', { name: /guide\.md/ }));
    await waitFor(() =>
      expect(screen.getByRole('heading', { name: 'Reference Guide Body' })).toBeInTheDocument()
    );
    resolveInFlightMat({
      status: 'ok',
      skill_id: sk.skill_id,
      slug: sk.slug,
      uri: sk.uri,
      version: 'v1',
      local_dir: '/tmp/sk/ops-check',
      local_path: '/tmp/sk/ops-check',
      entry_path: '/tmp/sk/ops-check/SKILL.md',
      cache_hit: true,
      bundle_blake3: 'abc',
      files: ['SKILL.md', 'references/guide.md'],
      linked_memories: [],
      next_hint: 'ok',
    });
    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Materialize to Cache' })).not.toBeDisabled()
    );

    // Switching scopeGen ONLY (refreshTick unchanged!) to a scope without the skill clears stale detail pane
    listSpy.mockResolvedValueOnce({ skills: [], total: 0, active_scope: 'project:empty' });
    setActiveScopeFilter('project:empty');
    rerender(<SkillsView refreshTick={0} scopeGen={1} onOpenMemory={vi.fn()} />);
    await waitFor(() =>
      expect(
        screen.getByText(/Select a skill package to inspect its file hierarchy/i)
      ).toBeInTheDocument()
    );
  });
});
