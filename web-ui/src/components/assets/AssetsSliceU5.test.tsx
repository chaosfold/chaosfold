import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { AssetsSqlView, effectiveVirtualPath } from '../AssetsSqlView';
import { api, setActiveScopeFilter } from '../../lib/api';
import { makeAsset, makeRecipe } from '../../test/dataViews/assetsFixtures';

describe('AssetsSqlView Slice U5 Interactive Closure', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    setActiveScopeFilter('all');
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });
  });

  it('filters view_v1 recipes defensively and opens ui_spec chart recipes from Lineage DAG', async () => {
    const asset = makeAsset({ id: 'ast_lin_1', title: 'Latency Table' });
    const viewRecipe = makeRecipe({
      id: 'rcp_view_1',
      uri: 'view://shared/ops/dashboard',
      title: 'Hidden Dynamic View',
      tier: 'view_v1',
      body: '{"schema_v":1}',
    });
    const chartRecipe = makeRecipe({
      id: 'rcp_chart_1',
      uri: 'recipe://charts/p99-bar',
      title: 'P99 Bar Chart',
      tier: 'ui_spec',
      body: JSON.stringify({
        chart_type: 'bar',
        title: 'P99 Live Chart',
        sql: 'SELECT svc, p99_ms FROM service_metrics',
        x_field: 'svc',
        y_field: 'p99_ms',
      }),
    });

    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [asset] });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [viewRecipe, chartRecipe] });
    vi.spyOn(api, 'accessAsset').mockResolvedValue({ asset, local_path: null, linked_memories: [] });
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({ text: 'ok', contentType: 'text/plain' });
    vi.spyOn(api, 'runSql').mockResolvedValue({
      columns: ['svc', 'p99_ms'],
      rows: [{ svc: 'gateway', p99_ms: 42 }],
      row_count: 1,
      truncated: false,
    });

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() =>
      expect(screen.getByRole('heading', { name: 'Latency Table' })).toBeInTheDocument()
    );

    fireEvent.click(screen.getByRole('button', { name: /Lineage DAG/ }));
    expect(screen.getByText('SQL Recipes (1)')).toBeInTheDocument();
    expect(screen.queryByText('Hidden Dynamic View')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /P99 Bar Chart/ }));
    await waitFor(() => expect(screen.getByText('P99 Live Chart')).toBeInTheDocument());
    expect(screen.queryByText('Hidden Dynamic View')).not.toBeInTheDocument();
  });

  it('surfaces CandidatesModal load/index/dismiss errors and per-row busy state without fake empty state', async () => {
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    const candsSpy = vi.spyOn(api, 'listAssetCandidates').mockRejectedValueOnce(new Error('candidates 500'));

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole('button', { name: /Candidates/ })).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: /Candidates/ }));
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent('candidates 500'));
    expect(screen.queryByText('No pending unindexed data candidates.')).not.toBeInTheDocument();

    // Retry loads a cloud candidate; credentials_required surfaces hint in alert
    const cloudCand = {
      path: 's3://demo-bkt/events.parquet',
      kind_hint: 'cloud_ref',
      ext: 'parquet',
      byte_size: 1024,
      first_seen_at: '2026-01-18T00:00:00Z',
      last_seen_at: '2026-01-18T01:00:00Z',
      seen_count: 2,
      session_id: 'ses_1',
      cwd: '/demo',
      suggested_virtual_path: 'Analytics/Events',
      status: 'pending',
    };
    candsSpy.mockResolvedValue({ candidates: [cloudCand], total: 1, existing_folders: [] });
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => expect(screen.getByText('s3://demo-bkt/events.parquet')).toBeInTheDocument());

    let resolveReg!: (v: Record<string, unknown>) => void;
    const regSpy = vi.spyOn(api, 'registerAsset').mockImplementationOnce(
      () => new Promise((res) => { resolveReg = res; })
    );
    fireEvent.click(screen.getByRole('button', { name: 'Index Zero-Copy' }));
    expect(screen.getByRole('button', { name: 'Indexing…' })).toBeDisabled();
    fireEvent.click(screen.getByRole('button', { name: 'Indexing…' }));
    expect(regSpy).toHaveBeenCalledTimes(1);

    resolveReg({ status: 'credentials_required', hint: 'Set AWS credentials before indexing' });
    await waitFor(() =>
      expect(screen.getByRole('alert')).toHaveTextContent('Set AWS credentials before indexing')
    );

    vi.spyOn(api, 'dismissAssetCandidate').mockRejectedValueOnce(new Error('dismiss failed'));
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent('dismiss failed'));
  });

  it('surfaces Catalog load, Rename validation/error, Move, Refresh credentials_required, and Lifecycle errors', async () => {
    const asset = makeAsset({
      id: 'ast_err_1',
      title: 'Cloud Metrics',
      source_url: 's3://demo-bkt/metrics.parquet',
      remote_prefix: 'metrics.parquet',
      descriptor: { ...makeAsset().descriptor, virtual_path: 'Analytics/Ops' },
    });
    const listSpy = vi
      .spyOn(api, 'listAssets')
      .mockRejectedValueOnce(new Error('catalog offline'))
      .mockResolvedValue({
        assets: [asset],
        health_by_id: {
          [asset.id]: {
            status: 'cloud_ready',
            detail: 'S3 reachable',
            source_device: 'mac-demo',
          },
        },
      });
    vi.spyOn(api, 'accessAsset').mockResolvedValue({ asset, local_path: null, linked_memories: [] });
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({ text: 'ok', contentType: 'text/plain' });

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent('catalog offline'));

    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() =>
      expect(screen.getByRole('heading', { name: 'Cloud Metrics' })).toBeInTheDocument()
    );

    // Rename validation catches '/' or '..' before hitting API
    const classifySpy = vi.spyOn(api, 'classifyAssets').mockRejectedValueOnce(new Error('rename 500'));
    fireEvent.click(screen.getByTitle('Rename virtual folder Analytics'));
    fireEvent.change(screen.getByLabelText('New virtual folder path'), { target: { value: ' / .. / ' } });
    fireEvent.click(screen.getByRole('button', { name: 'Rename' }));
    expect(screen.getByRole('alert')).toHaveTextContent('Enter a valid virtual folder path.');
    expect(classifySpy).not.toHaveBeenCalled();

    fireEvent.change(screen.getByLabelText('New virtual folder path'), { target: { value: 'OpsNew' } });
    fireEvent.click(screen.getByRole('button', { name: 'Rename' }));
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent('rename 500'));
    fireEvent.click(screen.getByTitle('Rename virtual folder Analytics'));

    // Move error
    classifySpy.mockRejectedValueOnce(new Error('move failed'));
    fireEvent.click(screen.getByRole('button', { name: 'Move Folder' }));
    fireEvent.change(screen.getByLabelText('Move virtual folder path'), { target: { value: 'Dest/Path' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save Move' }));
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent('move failed'));

    // Refresh credentials_required hint clears stale green health badge & Refresh rejection surfaces alert
    expect(screen.getByText('Cloud Ready')).toBeInTheDocument();
    const refreshSpy = vi
      .spyOn(api, 'refreshAsset')
      .mockResolvedValueOnce({ status: 'credentials_required', hint: 'Export S3_SECRET_KEY' })
      .mockRejectedValueOnce(new Error('source file missing'));
    fireEvent.click(screen.getByRole('button', { name: /Refresh/ }));
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent('Export S3_SECRET_KEY'));
    expect(screen.queryByText('Cloud Ready')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Refresh/ }));
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent('source file missing'));
    expect(refreshSpy).toHaveBeenCalledTimes(2);

    // Lifecycle rejection
    vi.spyOn(api, 'setAssetLifecycle').mockRejectedValueOnce(new Error('lifecycle rejected'));
    fireEvent.click(screen.getByRole('button', { name: 'Disable' }));
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent('lifecycle rejected'));
    expect(listSpy).toHaveBeenCalled();
  });

  it('aligns effectiveVirtualPath with Rust, renders tags-only Data Cards, guards root vs subpath preview races, navigates relative collection links, and clears selection on scope switch', async () => {
    // Rust parity: non-empty remote_prefix uses Uncategorized/Local/<parent> even for http mount; empty remote_prefix non-local_fs uses Uncategorized
    expect(
      effectiveVirtualPath(
        makeAsset({
          mount_name: 'http',
          source_url: 'https://example.com/archive/report.csv',
          remote_prefix: 'archive/report.csv',
        })
      )
    ).toBe('Uncategorized/Local/archive');
    expect(
      effectiveVirtualPath(
        makeAsset({
          mount_name: 'custom_mount',
          source_url: 'file:///tmp/data.csv',
          remote_prefix: '',
        })
      )
    ).toBe('Uncategorized');

    // Tags-only Data Card + parquet_dataset root-vs-subpath preview sequencing + relative markdown link
    const tagCollection = makeAsset({
      id: 'ast_tags_col',
      title: 'Tagged Parquet Collection',
      kind: 'parquet_dataset',
      tags: ['telemetry'],
      source_url: 'file:///demo/col',
      remote_prefix: '/demo/col',
      descriptor: {
        granularity: 'collection',
        catalog_status: 'auto_indexed',
        when_to_use: '',
        not_for: '',
        aliases: [],
        entities: [],
        access_recipe: '',
        coverage: '',
      },
    });

    let resolveSlowAccess!: (v: {
      asset: typeof tagCollection;
      local_path: null;
      linked_memories: [];
    }) => void;
    const listSpy = vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [tagCollection] });
    vi.spyOn(api, 'accessAsset').mockImplementationOnce(
      () => new Promise((res) => { resolveSlowAccess = res; })
    );
    vi.spyOn(api, 'listAssetObjects').mockResolvedValue({
      asset_id: tagCollection.id,
      uri: tagCollection.uri,
      count: 1,
      objects: [{ path: 'docs/index.md', is_dir: false, byte_size: 40, etag: 'e1' }],
    });

    const fetchSpy = vi
      .spyOn(api, 'fetchAssetText')
      .mockResolvedValueOnce({
        text: '# Index Doc\n\n[See Child](sub/child.md)',
        contentType: 'text/markdown',
      })
      .mockResolvedValueOnce({
        text: '# Child Subpath Loaded',
        contentType: 'text/markdown',
      });

    const { rerender } = render(<AssetsSqlView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByText('#telemetry')).toBeInTheDocument());
    expect(screen.queryByText(/No semantic Data Card yet/)).not.toBeInTheDocument();

    // Browse & preview subpath BEFORE slow accessAsset even resolves (proves rootPreviewSeq reserved upfront)
    fireEvent.click(screen.getByRole('button', { name: 'Browse Files' }));
    fireEvent.click(await screen.findByRole('button', { name: /docs\/index\.md/ }));
    await waitFor(() => expect(screen.getByRole('heading', { name: 'Index Doc' })).toBeInTheDocument());

    // Late accessAsset settles -> MUST NOT launch root fetchAssetText or overwrite active subpath preview!
    resolveSlowAccess({ asset: tagCollection, local_path: null, linked_memories: [] });
    await new Promise((r) => setTimeout(r, 10));
    expect(fetchSpy).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('heading', { name: 'Index Doc' })).toBeInTheDocument();

    // Clicking relative link resolves against docs/index.md -> docs/sub/child.md
    fireEvent.click(screen.getByRole('link', { name: 'See Child' }));
    await waitFor(() =>
      expect(screen.getByRole('heading', { name: 'Child Subpath Loaded' })).toBeInTheDocument()
    );
    expect(fetchSpy).toHaveBeenLastCalledWith('ast_tags_col', 'docs/sub/child.md');

    // Switching scopeGen ONLY (refreshTick unchanged!) to a scope with 0 assets clears stale selection
    listSpy.mockResolvedValueOnce({ assets: [] });
    setActiveScopeFilter('project:empty');
    rerender(<AssetsSqlView refreshTick={0} scopeGen={1} onOpenMemory={vi.fn()} />);
    await waitFor(() =>
      expect(
        screen.getByText('Select an asset or register an external S3 / cloud / file:// URL.')
      ).toBeInTheDocument()
    );
  });

  it('surfaces SQL Studio catalog load errors with Retry and resets SQL Studio on scopeGen change', async () => {
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    const catalogSpy = vi
      .spyOn(api, 'queryCatalog')
      .mockRejectedValueOnce(new Error('datafusion unavailable'))
      .mockResolvedValueOnce({
        catalog: [
          {
            table_name: 'scope_a_metrics',
            title: 'Scope A Metrics',
            format: 'csv',
            source_kind: 'asset',
            asset_id: 'a1',
            asset_uri: 'data://a',
            source_url: 'file:///demo/a.csv',
            sample_sql: 'SELECT * FROM scope_a_metrics',
          },
        ],
      })
      .mockResolvedValueOnce({ catalog: [] });

    const { rerender } = render(<AssetsSqlView refreshTick={0} scopeGen={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/ }));
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent('datafusion unavailable'));

    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => expect(screen.getByText('scope_a_metrics')).toBeInTheDocument());
    expect(catalogSpy).toHaveBeenCalledTimes(2);

    // Switching scopeGen clears stale SQL Studio catalog immediately
    setActiveScopeFilter('project:empty');
    rerender(<AssetsSqlView refreshTick={0} scopeGen={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.queryByText('scope_a_metrics')).not.toBeInTheDocument());
  });
});
