import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { WorkstreamsView } from '../WorkstreamsView';
import { api } from '../../lib/api';
import type { Workstream, WorkstreamRef } from '../../types';
import { makeSummary, makeWorkstream, makeRefMeta, makeRef } from '../../test/workstreams/workstreamsFixtures';

describe('WorkstreamsView tabs & artifacts', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [],
      domain_counts: {},
      nodes: [],
      edges: [],
    });
  });

  it('explores references tab with search, pagination, reader viewer, and frontmatter chip variants', async () => {
    const ws = makeWorkstream({ slug: 'alpha' });
    const refMetas = [
      makeRefMeta({ id: 'r-fm', name: 'with-fm.md' }),
      makeRefMeta({ id: 'r-undef', name: 'no-meta.md' }),
      makeRefMeta({ id: 'r-str-meta', name: 'str-meta.md' }),
      makeRefMeta({ id: 'r-no-key', name: 'empty-meta.md' }),
      makeRefMeta({ id: 'r-null-fm', name: 'null-fm.md' }),
      makeRefMeta({ id: 'r-str-fm', name: 'str-fm.md' }),
    ];

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [makeSummary({ slug: 'alpha' })],
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
      workstream: ws,
      refs_total: 85,
      refs_preview: refMetas,
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });
    const listRefsSpy = vi.spyOn(api, 'listWorkstreamRefs').mockResolvedValue({
      refs: refMetas,
      total: 85,
    });
    const refResponses: Record<string, WorkstreamRef> = {
      'r-fm': makeRef({
        id: 'r-fm',
        name: 'with-fm.md',
        description: 'Has frontmatter',
        content_md: 'FM content body',
        metadata: {
          frontmatter: {
            description: 'Filtered out',
            owner: 'ops-team',
            tier: 'core',
          },
        },
      }),
      'r-undef': makeRef({
        id: 'r-undef',
        name: 'no-meta.md',
        content_md: 'No metadata body',
        metadata: undefined,
      }),
      'r-str-meta': makeRef({
        id: 'r-str-meta',
        name: 'str-meta.md',
        content_md: 'String metadata body',
        metadata: 'not-an-object' as unknown as Record<string, unknown>,
      }),
      'r-no-key': makeRef({
        id: 'r-no-key',
        name: 'empty-meta.md',
        content_md: 'Empty metadata body',
        metadata: {},
      }),
      'r-null-fm': makeRef({
        id: 'r-null-fm',
        name: 'null-fm.md',
        content_md: 'Null frontmatter body',
        metadata: { frontmatter: null },
      }),
      'r-str-fm': makeRef({
        id: 'r-str-fm',
        name: 'str-fm.md',
        content_md: 'String frontmatter body',
        metadata: { frontmatter: 'not-object' },
      }),
    };
    const getRefSpy = vi
      .spyOn(api, 'getWorkstreamRef')
      .mockImplementation(async (_slug, refId) => ({ ref: refResponses[refId] }));

    render(<WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /References \(85\)/i })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /References \(85\)/i }));

    await waitFor(() => {
      expect(listRefsSpy).toHaveBeenCalledWith('alpha', '', 40, 0);
    });
    expect(
      screen.getByText(/Select a reference document on the left/i)
    ).toBeInTheDocument();

    const prevBtn = screen.getByRole('button', { name: 'Prev' });
    const nextBtn = screen.getByRole('button', { name: 'Next' });
    expect(prevBtn).toBeDisabled();
    expect(nextBtn).not.toBeDisabled();

    fireEvent.click(nextBtn);
    await waitFor(() => {
      expect(listRefsSpy).toHaveBeenCalledWith('alpha', '', 40, 40);
    });
    expect(prevBtn).not.toBeDisabled();

    fireEvent.click(prevBtn);
    await waitFor(() => {
      expect(listRefsSpy).toHaveBeenCalledWith('alpha', '', 40, 0);
    });

    fireEvent.click(nextBtn);
    await waitFor(() => {
      expect(listRefsSpy).toHaveBeenCalledWith('alpha', '', 40, 40);
    });
    fireEvent.change(screen.getByPlaceholderText('Search 85 reference docs…'), {
      target: { value: 'design' },
    });
    await waitFor(() => {
      expect(listRefsSpy).toHaveBeenCalledWith('alpha', 'design', 40, 0);
    });

    fireEvent.click(screen.getByText('with-fm.md').closest('button')!);
    await waitFor(() => {
      expect(screen.getByText('FM content body')).toBeInTheDocument();
    });
    expect(screen.getByText('owner: ops-team')).toBeInTheDocument();
    expect(screen.getByText('tier: core')).toBeInTheDocument();
    expect(screen.queryByText(/Filtered out/)).not.toBeInTheDocument();

    for (const [label, body] of [
      ['no-meta.md', 'No metadata body'],
      ['str-meta.md', 'String metadata body'],
      ['empty-meta.md', 'Empty metadata body'],
      ['null-fm.md', 'Null frontmatter body'],
      ['str-fm.md', 'String frontmatter body'],
    ]) {
      fireEvent.click(screen.getByText(label).closest('button')!);
      await waitFor(() => {
        expect(screen.getByText(body)).toBeInTheDocument();
      });
    }
    expect(getRefSpy).toHaveBeenCalledTimes(6);
  });

  it('integrates Spatial Board tab: saves layout, opens memory, opens ref into Refs tab, and switches back to Overview & Timeline', async () => {
    const onOpenMemory = vi.fn();
    const ws = makeWorkstream({
      slug: 'alpha',
      canvas_layout: {
        cards: [
          {
            id: 'c-mem',
            kind: 'memory',
            x: 20,
            y: 20,
            w: 280,
            h: 140,
            title: 'Canvas Memory',
            entity_key: 'mem.canvas.key',
            color: 'emerald',
          },
          {
            id: 'c-ref',
            kind: 'ref',
            x: 340,
            y: 20,
            w: 280,
            h: 140,
            title: 'Canvas Ref',
            entity_key: 'ref-canvas',
            color: 'paper',
          },
        ],
        edges: [],
        viewport: { x: 0, y: 0, zoom: 1 },
      },
    });

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [makeSummary({ slug: 'alpha' })],
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
      workstream: ws,
      refs_total: 1,
      refs_preview: [makeRefMeta({ id: 'ref-canvas', name: 'canvas-doc.md' })],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });
    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockResolvedValue({ workstream: ws });
    vi.spyOn(api, 'listWorkstreamRefs').mockResolvedValue({
      refs: [makeRefMeta({ id: 'ref-canvas', name: 'canvas-doc.md' })],
      total: 1,
    });
    const getRefSpy = vi.spyOn(api, 'getWorkstreamRef').mockResolvedValue({
      ref: makeRef({
        id: 'ref-canvas',
        name: 'canvas-doc.md',
        content_md: 'Opened from Spatial Board!',
      }),
    });

    render(
      <WorkstreamsView
        initialSlug="alpha"
        initialMode="canvas"
        refreshTick={0}
        onOpenMemory={onOpenMemory}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Canvas Memory')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Save Canvas' }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha',
        canvas_layout: ws.canvas_layout,
        expected_revision: ws.revision,
      });
    });

    fireEvent.click(screen.getByRole('button', { name: /Inspect Memory/i }));
    expect(onOpenMemory).toHaveBeenCalledWith('mem.canvas.key');

    fireEvent.click(screen.getByRole('button', { name: /Read Document/i }));
    await waitFor(() => {
      expect(getRefSpy).toHaveBeenCalledWith('alpha', 'ref-canvas');
      expect(screen.getByText('Opened from Spatial Board!')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Spatial Board/i }));
    await waitFor(() => {
      expect(screen.getByText('Canvas Memory')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Overview & Timeline/i }));
    await waitFor(() => {
      expect(screen.getByText(/Iteration Timeline/i)).toBeInTheDocument();
    });
  });

  it('renders Structured Artifacts (@ws/*), switches versions, previews table & JSON, and preserves open preview across SSE refreshTick', async () => {
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [
        makeSummary({ id: 'ws-alpha', slug: 'alpha', title: 'Alpha Stream' }),
        makeSummary({ id: 'ws-beta', slug: 'beta', title: 'Beta Stream' }),
      ],
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [],
      domain_counts: {},
      nodes: [],
      edges: [],
    });

    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: makeWorkstream({
        id: `ws-${slug}`,
        slug,
        title: slug === 'beta' ? 'Beta Stream' : 'Alpha Stream',
      }),
      structured_artifacts:
        slug === 'alpha'
          ? [
              {
                asset_id: 'ast-sweep',
                uri: 'data://ws/alpha/param_sweep',
                shorthand: '@ws/param_sweep',
                name: 'param_sweep',
                title: 'Param Sweep',
                description: 'Grid sweep across cache ratios',
                kind: 'structured_dataset',
                version: 'v2',
                sql_table: 'ws_alpha__param_sweep',
                row_count: 128,
                byte_size: 8192,
                columns: ['service', 'score'],
                pk_columns: [],
                versions: [{ version: 'v1' }, { version: 'v2' }],
                derived_from: [],
                scope_id: 'scope-1',
                updated_at: '2026-01-22T04:00:00Z',
              },
              {
                asset_id: 'ast-json',
                uri: 'data://ws/alpha/frozen_cfg',
                shorthand: '@ws/frozen_cfg',
                name: 'frozen_cfg',
                title: 'Frozen Config',
                description: '',
                kind: 'structured_json',
                version: 'v1',
                sql_table: '',
                row_count: 1,
                byte_size: 1024,
                columns: ['threshold'],
                pk_columns: [],
                versions: [{ version: 'v1' }],
                derived_from: [],
                scope_id: 'scope-1',
                updated_at: '2026-01-22T04:05:00Z',
              },
            ]
          : [],
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      pending_corrections: [],
      timeline: [],
    }));

    const previewSpy = vi
      .spyOn(api, 'previewDataArtifact')
      .mockImplementation(async (uri, ver) => {
        if (uri === 'data://ws/alpha/frozen_cfg') {
          return {
            status: 'ok',
            uri,
            version: ver ?? 'v1',
            kind: 'structured_json',
            value: { threshold: 0.85 },
          };
        }
        return {
          status: 'ok',
          uri,
          version: ver ?? 'v2',
          columns: ['service', 'score', 'note'],
          rows: [{ service: 'SVC_A', score: ver === 'v1' ? 1.4 : 2.3, note: null }],
        };
      });

    const { rerender } = render(<WorkstreamsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText('Structured Artifacts (2)')).toBeInTheDocument();
      expect(screen.getByText('@ws/param_sweep')).toBeInTheDocument();
      expect(screen.getByText('sql: ws_alpha__param_sweep')).toBeInTheDocument();
      expect(screen.getByText('1.0 KB')).toBeInTheDocument();
    });

    // Open table preview on @ws/param_sweep (v2)
    const previewBtns = screen.getAllByRole('button', { name: 'Preview' });
    fireEvent.click(previewBtns[0]);
    await waitFor(() => {
      expect(previewSpy).toHaveBeenCalledWith('data://ws/alpha/param_sweep', 'v2', 200);
      expect(screen.getByText('2.3')).toBeInTheDocument();
    });

    // Switch version dropdown from v2 -> v1
    fireEvent.change(screen.getByRole('combobox', { name: 'Select version for @ws/param_sweep' }), {
      target: { value: 'v1' },
    });
    await waitFor(() => {
      expect(previewSpy).toHaveBeenCalledWith('data://ws/alpha/param_sweep', 'v1', 200);
      expect(screen.getByText('1.4')).toBeInTheDocument();
    });

    // SSE background refreshTick MUST preserve open v1 preview!
    rerender(<WorkstreamsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('1.4')).toBeInTheDocument();
      expect(screen.getByRole('button', { name: 'Hide Preview' })).toBeInTheDocument();
    });

    // Click Hide Preview -> closes table preview
    fireEvent.click(screen.getByRole('button', { name: 'Hide Preview' }));
    expect(screen.queryByText('1.4')).not.toBeInTheDocument();

    // Preview JSON artifact (@ws/frozen_cfg)
    fireEvent.click(screen.getAllByRole('button', { name: 'Preview' })[1]);
    await waitFor(() => {
      expect(screen.getByText(/"threshold": 0.85/)).toBeInTheDocument();
    });

    // Switching workstreams resets open artifact preview
    fireEvent.click(screen.getByText('Beta Stream').closest('button')!);
    await waitFor(() => {
      expect(screen.queryByText('Structured Artifacts (2)')).not.toBeInTheDocument();
    });
  });

  it('renders Workstream Views sub-tab, switches between multiple views, and handles empty/archived states', async () => {
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [makeSummary(), makeSummary({ id: 'ws-beta', slug: 'beta', title: 'Beta Stream' })],
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      init_keys: [],
      domain_counts: {},
      nodes: [],
      edges: [],
    });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async (slug) => ({
      workstream: makeWorkstream({ slug }),
      active_views:
        slug === 'alpha'
          ? [
              {
                id: 'rcp_ws1',
                uri: 'view://ws/alpha/bench_board',
                shorthand: '@ws/bench_board',
                name: 'bench_board',
                title: 'Benchmark Board',
                description: '',
                mount: 'ws' as const,
                version: 1,
                verification_status: 'verified',
                health_status: 'failed',
                fingerprint: 'fp1',
                last_run_at: null,
                last_run_status: 'failed#fp1',
                input_assets: ['data://ws/alpha/sweep'],
                scope_id: 'scope-1',
                revision: 'r1',
                updated_at: '2026-01-23T00:00:00Z',
              },
              {
                id: 'rcp_ws2',
                uri: 'view://ws/alpha/ablation',
                shorthand: '@ws/ablation',
                name: 'ablation',
                title: 'Ablation View',
                description: '',
                mount: 'ws' as const,
                version: 1,
                verification_status: 'verified',
                health_status: 'passed',
                fingerprint: 'fp2',
                last_run_at: null,
                last_run_status: 'passed#fp2',
                input_assets: ['data://ws/alpha/sweep'],
                scope_id: 'scope-1',
                revision: 'r2',
                updated_at: '2026-01-23T00:00:00Z',
              },
            ]
          : [],
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    }));
    vi.spyOn(api, 'runView').mockImplementation(async (target) => ({
      uri: target,
      title: target.endsWith('ablation') ? 'Ablation View' : 'Benchmark Board',
      description: '',
      version: 1,
      revision: 'r1',
      fingerprint: 'fp1',
      passed: target.endsWith('ablation'),
      error_failures: target.endsWith('ablation') ? 0 : 1,
      warn_failures: 0,
      input_versions: { s: 'v1' },
      generated_at: '2026-01-23T00:00:00Z',
      spec: {
        schema_v: 1,
        mount: 'ws',
        inputs: { s: 'data://ws/alpha/sweep' },
        blocks: [{ id: 'b', type: 'assertion_banner', query: 'main' }],
      },
      queries: {
        main: {
          columns: ['k'],
          rows: [],
          total_rows: 0,
          row_count: 0,
          truncated: false,
          assertions: [],
          passed: target.endsWith('ablation'),
          error_failures: target.endsWith('ablation') ? 0 : 1,
          warn_failures: 0,
        },
      },
      block_kpis: {},
    }));
    const archiveSpy = vi.spyOn(api, 'archiveBrokenView').mockResolvedValue({
      status: 'ok',
      id: 'rcp_ws1',
      uri: 'view://ws/alpha/bench_board',
      verification_status: 'archived',
    });

    render(<WorkstreamsView initialSlug="alpha" refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Views \(2\)/ })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Views \(2\)/ }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Archive Broken View' })).toBeInTheDocument();
    });

    // Archive callback refreshes detail
    fireEvent.click(screen.getByRole('button', { name: 'Archive Broken View' }));
    await waitFor(() => {
      expect(archiveSpy).toHaveBeenCalledWith('view://ws/alpha/bench_board', undefined, 'r1');
      expect(detailSpy).toHaveBeenCalledTimes(2);
    });

    // Switch to second view pill
    fireEvent.click(screen.getByRole('button', { name: 'Ablation View' }));
    await waitFor(() => {
      expect(screen.getByText('All Checks Green')).toBeInTheDocument();
    });

    // Switch to Beta Stream while on `views` tab -> renders empty Workstream Views hint
    fireEvent.click(screen.getByText('Beta Stream').closest('button')!);
    await waitFor(() => {
      expect(screen.getByText(/No active views bound to this workstream yet/)).toBeInTheDocument();
    });
  });

  it('S7_11: archiving the selected view when 1 active view remains immediately switches to the surviving view', async () => {
    const ws = makeWorkstream({ id: 'ws-v', slug: 'alpha', title: 'Alpha Stream' });
    const v1 = {
      id: 'rcp_v1',
      uri: 'view://ws/alpha/surviving',
      shorthand: '@ws/surviving',
      name: 'surviving',
      title: 'Surviving View',
      description: '',
      mount: 'ws' as const,
      version: 1,
      verification_status: 'verified',
      health_status: 'passed',
      fingerprint: 'fp1',
      last_run_at: null,
      last_run_status: 'passed#fp1',
      input_assets: [],
      scope_id: 'personal',
      revision: 'rev-v1',
      updated_at: '2026-01-23T00:00:00Z',
    };
    const v2 = {
      ...v1,
      id: 'rcp_v2',
      uri: 'view://ws/alpha/broken_second',
      shorthand: '@ws/broken_second',
      name: 'broken_second',
      title: 'Broken Second View',
      health_status: 'failed',
      revision: 'rev-v2',
    };
    let activeViews = [v1, v2];
    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [makeSummary({ id: 'ws-v', slug: 'alpha', title: 'Alpha Stream' })],
    });
    vi.spyOn(api, 'getWorkstreamDetail').mockImplementation(async () => ({
      workstream: ws,
      active_views: activeViews,
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    }));
    const runSpy = vi.spyOn(api, 'runView').mockImplementation(async (target) => ({
      uri: target,
      title: target.endsWith('surviving') ? 'Surviving View' : 'Broken Second View',
      description: '',
      version: 1,
      revision: target.endsWith('surviving') ? 'rev-v1' : 'rev-v2',
      fingerprint: 'fp',
      passed: target.endsWith('surviving'),
      error_failures: target.endsWith('surviving') ? 0 : 1,
      warn_failures: 0,
      input_versions: {},
      generated_at: '2026-01-23T00:00:00Z',
      spec: {
        schema_v: 1,
        mount: 'ws',
        inputs: {},
        blocks: [{ id: 'b', type: 'assertion_banner', query: 'main' }],
      },
      queries: {
        main: {
          columns: [],
          rows: [],
          total_rows: 0,
          row_count: 0,
          truncated: false,
          assertions: [],
          passed: target.endsWith('surviving'),
          error_failures: target.endsWith('surviving') ? 0 : 1,
          warn_failures: 0,
        },
      },
      block_kpis: {},
    }));
    vi.spyOn(api, 'archiveBrokenView').mockImplementation(async () => {
      activeViews = [v1];
      return {
        status: 'ok',
        id: 'rcp_v2',
        uri: v2.uri,
        verification_status: 'archived',
      };
    });

    render(<WorkstreamsView initialSlug="alpha" refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole('button', { name: /Views \(2\)/ })).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: /Views \(2\)/ }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Broken Second View' })).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: 'Broken Second View' }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Archive Broken View' })).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: 'Archive Broken View' }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Surviving View' })).toBeInTheDocument();
      expect(runSpy).toHaveBeenLastCalledWith(
        'view://ws/alpha/surviving',
        'alpha',
        expect.objectContaining({ signal: expect.any(AbortSignal) })
      );
    });
  });

  it('opens dedicated Assets tab, renders linked assets with live preview, binds/unlinks assets, and deep-links to Assets & SQL', async () => {
    const ws = makeWorkstream({ id: 'ws_assets', slug: 'alpha-assets', title: 'Alpha Assets WS' });
    const linkedAsset = {
      asset: {
        id: 'ast_linked_1',
        scope_id: 'personal',
        uri: 'data://ws/alpha-assets/scores',
        title: 'Alpha Scores Parquet',
        description: 'Simulation summary scores',
        kind: 'structured_dataset',
        storage_mode: 'managed',
        source_url: '',
        mount_name: 'local',
        remote_prefix: 'scores.parquet',
        local_blob_sha256: 'abc',
        mime_type: 'application/vnd.apache.parquet',
        byte_size: 2048,
        object_count: 1,
        etag: 'e1',
        schema: null,
        descriptor: {
          granularity: 'artifact',
          catalog_status: 'described',
          virtual_path: 'Telemetry/Metrics',
          when_to_use: 'Score comparison',
          not_for: '',
          aliases: [],
          entities: [],
          access_recipe: '',
          coverage: '',
        },
        current_version: 'v1',
        tags: [],
        derived_from: [],
        provenance: {},
        verification_status: 'verified',
        revision: 'r1',
        created_at: '2026-02-01T00:00:00Z',
        updated_at: '2026-02-01T01:00:00Z',
      },
      health: { status: 'ready' as const, detail: 'Local ready', source_device: 'local' },
      relations: ['linked' as const, 'workstream_data' as const],
      explicit: true,
      sql_table: 'ws_alpha_assets__scores',
    };

    vi.spyOn(api, 'listWorkstreams').mockResolvedValue({
      workstreams: [makeSummary({ id: ws.id, slug: ws.slug, title: ws.title })],
    });
    const detailSpy = vi.spyOn(api, 'getWorkstreamDetail').mockResolvedValue({
      workstream: ws,
      linked_assets: [linkedAsset],
      refs_total: 0,
      refs_preview: [],
      todos: [],
      learnings: [],
      learnings_total: 0,
      timeline: [],
    });
    vi.spyOn(api, 'graphOverview').mockResolvedValue({
      nodes: [],
      edges: [],
      init_keys: [],
      domain_counts: {},
    });
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({
      contentType: 'application/vnd.kernel.table+json',
      text: JSON.stringify({
        preview_kind: 'table',
        format: 'parquet',
        total_rows: 1,
        columns: ['service', 'score'],
        rows: [{ service: 'SVC-A', score: 98.5 }],
        truncated: false,
      }),
    });
    const manageSpy = vi.spyOn(api, 'manageWorkstream').mockResolvedValue({ workstream: ws });
    const onOpenAsset = vi.fn();

    render(
      <WorkstreamsView
        initialSlug="alpha-assets"
        refreshTick={0}
        onOpenMemory={vi.fn()}
        onOpenAsset={onOpenAsset}
      />
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Assets \(1\)/ })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Assets \(1\)/ }));
    await waitFor(() => {
      expect(screen.getByText('98.5')).toBeInTheDocument();
    });

    // Deep-link button jumps to Assets & SQL for this exact asset
    fireEvent.click(screen.getByRole('button', { name: /Open in Assets & SQL/ }));
    expect(onOpenAsset).toHaveBeenCalledWith('ast_linked_1');

    // Unlink triggers manageWorkstream + refreshes workstream detail
    fireEvent.click(screen.getByRole('button', { name: /Unlink/ }));
    await waitFor(() => {
      expect(manageSpy).toHaveBeenCalledWith({
        action: 'update',
        slug: 'alpha-assets',
        remove_assets: ['data://ws/alpha-assets/scores'],
      });
      expect(detailSpy.mock.calls.length).toBeGreaterThanOrEqual(2);
    });
  });
});
