import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, within } from '@testing-library/react';
import { AssetsSqlView } from '../AssetsSqlView';
import { api, ApiError, setActiveSpace } from '../../lib/api';
import type { AssetRecord, SqlQueryResult } from '../../types';
import { makeAsset, makeRecipe } from '../../test/dataViews/assetsFixtures';

describe('AssetsSqlView (SQL Studio, Folder Ops, Candidates & Object Browser)', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });
  });

  it('handles SQL & Recipes studio: empty catalog, catalog/recipe selection, query execution, errors, and recipe saving', async () => {
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    const catalogEntry = {
      table_name: 'latency_daily',
      title: 'Latency Daily',
      format: 'parquet',
      source_kind: 'managed_blob',
      asset_id: 'ast_lat',
      asset_uri: 'data://shared/demo/latency_daily',
      source_url: '',
      sample_sql: 'SELECT * FROM latency_daily LIMIT 50',
    };
    const queryCatalogSpy = vi
      .spyOn(api, 'queryCatalog')
      .mockResolvedValueOnce({ catalog: [] })
      .mockResolvedValue({ catalog: [catalogEntry] });
    const listRecipesSpy = vi
      .spyOn(api, 'listRecipes')
      .mockResolvedValueOnce({ recipes: [] })
      .mockResolvedValueOnce({ recipes: [] })
      .mockResolvedValue({ recipes: [makeRecipe()] });
    const runSqlSpy = vi.spyOn(api, 'runSql');
    const saveRecipeSpy = vi.spyOn(api, 'queryOrRecipe').mockResolvedValue({ ok: true });

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);

    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/ }));
    await waitFor(() => {
      expect(screen.getByText(/No queryable Parquet\/CSV\/JSONL datasets yet/)).toBeInTheDocument();
    });
    const sqlBox = document.querySelector('textarea') as HTMLTextAreaElement;
    expect(sqlBox.value).toBe('SELECT 1 AS ok');

    fireEvent.click(screen.getByRole('button', { name: /Catalog/ }));
    await waitFor(() => {
      expect(screen.getByPlaceholderText(/Search assets, URIs, aliases/)).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/ }));

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /latency_daily/ })).toBeInTheDocument();
    });

    const textarea = document.querySelector('textarea') as HTMLTextAreaElement;
    expect(textarea.value).toBe('SELECT * FROM latency_daily LIMIT 50');

    fireEvent.click(screen.getByRole('button', { name: /latency_daily/ }));
    expect(textarea.value).toBe('SELECT * FROM latency_daily LIMIT 50');

    fireEvent.click(screen.getByRole('button', { name: /Top Services/ }));
    expect(textarea.value).toBe(
      'SELECT service, p99_ms FROM latency_daily ORDER BY p99_ms DESC LIMIT 10'
    );

    const result: SqlQueryResult = {
      columns: ['service', 'p99_ms', 'note'],
      rows: [
        { service: 'SVC.2002', p99_ms: 1500, note: null },
        { service: 'SVC-001', p99_ms: undefined, note: 'ok' },
      ],
      row_count: 2,
      truncated: false,
    };
    runSqlSpy.mockResolvedValueOnce(result);
    fireEvent.click(screen.getByRole('button', { name: /Run SELECT/ }));

    await waitFor(() => {
      expect(screen.getByText('SVC.2002')).toBeInTheDocument();
    });
    expect(screen.getAllByText('NULL')).toHaveLength(2);

    runSqlSpy.mockRejectedValueOnce(new Error('PRAGMA blocked by authorizer'));
    fireEvent.click(screen.getByRole('button', { name: /Run SELECT/ }));
    await waitFor(() => {
      expect(screen.getByText('PRAGMA blocked by authorizer')).toBeInTheDocument();
    });

    runSqlSpy.mockRejectedValueOnce('bad sql');
    fireEvent.click(screen.getByRole('button', { name: /Run SELECT/ }));
    await waitFor(() => {
      expect(screen.getByText('Query failed')).toBeInTheDocument();
    });

    // Clicking `Top Services` binds editing mode to its URI/revision; click `Save as new` to test new-recipe creation guards
    fireEvent.click(screen.getByRole('button', { name: /Save as new/i }));
    const recipeInput = screen.getByPlaceholderText(/Save query as Recipe title/);
    fireEvent.change(recipeInput, { target: { value: '' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/ }));
    expect(saveRecipeSpy).not.toHaveBeenCalled();

    fireEvent.change(recipeInput, { target: { value: 'Daily Summary' } });
    fireEvent.change(textarea, { target: { value: '   ' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/ }));
    expect(saveRecipeSpy).not.toHaveBeenCalled();

    fireEvent.change(textarea, { target: { value: 'SELECT COUNT(*) FROM latency_daily' } });
    fireEvent.change(recipeInput, { target: { value: '  Daily Summary!  ' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/ }));

    await waitFor(() => {
      expect(saveRecipeSpy).toHaveBeenCalledWith({
        action: 'save_recipe',
        uri: 'recipe://local/daily-summary',
        title: 'Daily Summary!',
        tier: 'sql_view',
        body: 'SELECT COUNT(*) FROM latency_daily',
        expected_revision: '',
      });
    });

    const nowSpy = vi.spyOn(Date, 'now').mockReturnValue(1700000000000);
    fireEvent.change(recipeInput, { target: { value: '!!!' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/ }));

    await waitFor(() => {
      expect(saveRecipeSpy).toHaveBeenCalledWith({
        action: 'save_recipe',
        uri: 'recipe://local/1700000000000',
        title: '!!!',
        tier: 'sql_view',
        body: 'SELECT COUNT(*) FROM latency_daily',
        expected_revision: '',
      });
    });
    nowSpy.mockRestore();
    expect(queryCatalogSpy).toHaveBeenCalled();
    expect(listRecipesSpy).toHaveBeenCalled();
  });

  it('supports inline Move Folder, Rename Virtual Folder, Health badges & Refresh, Candidates drawer, and Zero-Copy Object Browser', async () => {
    const dirAsset = makeAsset({
      id: 'ast_dir',
      uri: 'dataset://fs/core-events',
      title: 'Core Event Folder',
      kind: 'external_prefix',
      mime_type: 'inode/directory',
      mount_name: 'local_fs',
      source_url: 'file:///Users/alice/Analytics/core',
      remote_prefix: '/Users/alice/Analytics/core',
      descriptor: {
        ...makeAsset().descriptor,
        granularity: 'collection',
        virtual_path: 'Analytics/Core',
      },
    });
    const healthAssets = [
      dirAsset,
      makeAsset({
        id: 'ast_h_cloud',
        title: 'Cloud Asset',
        kind: 'external_prefix',
        mime_type: 'text/plain',
        descriptor: { ...makeAsset().descriptor, virtual_path: 'Analytics/Health' },
      }),
      makeAsset({
        id: 'ast_h_mod',
        title: 'Mod Asset',
        kind: 'raw_blob',
        mime_type: 'text/plain',
        source_url: 's3://bucket/prefix/',
        descriptor: { ...makeAsset().descriptor, virtual_path: 'Analytics/Health' },
      }),
      makeAsset({ id: 'ast_h_dev', title: 'Other Dev Asset', descriptor: { ...makeAsset().descriptor, virtual_path: 'Analytics/Health' } }),
      makeAsset({ id: 'ast_h_cred', title: 'Creds Asset', descriptor: { ...makeAsset().descriptor, virtual_path: 'Analytics/Health' } }),
      makeAsset({ id: 'ast_h_miss', title: 'Missing Asset', descriptor: { ...makeAsset().descriptor, virtual_path: 'Analytics/Health' } }),
    ];

    vi.spyOn(api, 'listAssets').mockResolvedValue({
      assets: healthAssets,
      linked_memories_by_uri: {},
      pending_candidates_count: 2,
      health_by_id: {
        ast_dir: { status: 'ready', detail: 'OK', source_device: 'mac1' },
        ast_h_cloud: { status: 'cloud_ready', detail: 'S3 OK', source_device: 'mac1' },
        ast_h_mod: { status: 'modified', detail: 'File modified', source_device: 'mac1' },
        ast_h_dev: { status: 'other_device', detail: 'On mac2', source_device: 'mac2' },
        ast_h_cred: { status: 'credentials_required', detail: 'No creds', source_device: '' },
        ast_h_miss: { status: 'missing', detail: 'Missing', source_device: 'mac1' },
      },
    });
    vi.spyOn(api, 'accessAsset').mockImplementation(async (id) => ({
      asset: healthAssets.find((a) => a.id === id) ?? dirAsset,
      local_path: '/Users/alice/Analytics/core',
      health:
        id === 'ast_dir'
          ? { status: 'ready', detail: 'OK', source_device: 'mac1' }
          : undefined,
      linked_memories: [],
    }));
    const fetchSpy = vi
      .spyOn(api, 'fetchAssetText')
      .mockResolvedValue({ text: 'dir preview', contentType: 'text/plain' });
    const classifySpy = vi
      .spyOn(api, 'classifyAssets')
      .mockResolvedValue({ status: 'ok', updated_count: 1, updated_ids: ['ast_dir'] });
    const refreshSpy = vi.spyOn(api, 'refreshAsset').mockResolvedValue({
      status: 'ok',
      asset: dirAsset,
      refreshed: true,
      health: { status: 'ready', detail: 'Refreshed', source_device: 'mac1' },
    });
    const listObjsSpy = vi.spyOn(api, 'listAssetObjects');
    const candsSpy = vi.spyOn(api, 'listAssetCandidates');
    const regSpy = vi.spyOn(api, 'registerAsset').mockResolvedValue({ status: 'ok' });
    const dismissSpy = vi
      .spyOn(api, 'dismissAssetCandidate')
      .mockResolvedValue({ status: 'ok', dismissed: true });

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText('Local Ready')).toBeInTheDocument();
    });
    // Collection asset must NOT fire bare fetchAssetText on selection; instead it shows Browse Files guidance prompt
    expect(fetchSpy).not.toHaveBeenCalled();
    expect(
      screen.getByText(/This asset is a directory \/ cloud prefix collection/)
    ).toBeInTheDocument();

    // Cycle health badges for all 6 statuses
    for (const [title, badge] of [
      ['Cloud Asset', 'Cloud Ready'],
      ['Mod Asset', 'Modified'],
      ['Other Dev Asset', 'Other Device'],
      ['Creds Asset', 'Creds Needed'],
      ['Missing Asset', 'Missing'],
      ['Core Event Folder', 'Local Ready'],
    ] as const) {
      fireEvent.click(screen.getByRole('button', { name: new RegExp(title) }));
      await waitFor(() => expect(screen.getByText(badge)).toBeInTheDocument());
    }

    // Refresh button (with and without health returned)
    fireEvent.click(screen.getByRole('button', { name: /Refresh/ }));
    await waitFor(() => expect(refreshSpy).toHaveBeenCalledWith('ast_dir'));
    refreshSpy.mockResolvedValueOnce({ status: 'ok', asset: undefined as unknown as AssetRecord, refreshed: false });
    fireEvent.click(screen.getByRole('button', { name: /Refresh/ }));
    await waitFor(() => expect(refreshSpy).toHaveBeenCalledTimes(2));

    // Inline Move Folder (cancel, then edit & save)
    fireEvent.click(screen.getByRole('button', { name: 'Move Folder' }));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.click(screen.getByRole('button', { name: 'Move Folder' }));
    fireEvent.change(screen.getByLabelText('Move virtual folder path'), {
      target: { value: 'Research/Telemetry/Core' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Save Move' }));
    await waitFor(() => {
      expect(classifySpy).toHaveBeenCalledWith({
        asset_id: 'ast_dir',
        virtual_path: 'Research/Telemetry/Core',
      });
    });

    // Inline Rename Virtual Folder (blank guard, cancel X, and valid submit)
    fireEvent.click(screen.getByTitle('Rename virtual folder Analytics'));
    fireEvent.change(screen.getByLabelText('New virtual folder path'), { target: { value: '   ' } });
    fireEvent.click(screen.getByRole('button', { name: 'Rename' }));
    expect(classifySpy).toHaveBeenCalledTimes(1);
    const renameBar = screen.getByText('Rename Virtual Folder (logical only)').parentElement!;
    fireEvent.click(within(renameBar).getByRole('button'));
    expect(screen.queryByText('Rename Virtual Folder (logical only)')).not.toBeInTheDocument();

    fireEvent.click(screen.getByTitle('Rename virtual folder Analytics'));
    fireEvent.change(screen.getByLabelText('New virtual folder path'), { target: { value: 'OpsDesk' } });
    fireEvent.click(screen.getByRole('button', { name: 'Rename' }));
    await waitFor(() => {
      expect(classifySpy).toHaveBeenCalledWith({
        rename_folder: { from: 'Analytics', to: 'OpsDesk' },
      });
    });

    // Zero-Copy Object Browser: Error, non-Error, empty, dir drilldown, file preview (.md + plain + Error/non-Error)
    listObjsSpy.mockRejectedValueOnce(new Error('S3 access denied'));
    fireEvent.click(screen.getByRole('button', { name: 'Browse Files' }));
    await waitFor(() => expect(screen.getByText('S3 access denied')).toBeInTheDocument());

    listObjsSpy.mockRejectedValueOnce('raw list err');
    fireEvent.click(screen.getByRole('button', { name: 'Browse Files' }));
    await waitFor(() => expect(screen.getByText('Failed to list objects')).toBeInTheDocument());

    listObjsSpy.mockResolvedValueOnce({ asset_id: 'ast_dir', uri: dirAsset.uri, count: 0, objects: [] });
    fireEvent.click(screen.getByRole('button', { name: 'Browse Files' }));
    await waitFor(() => expect(screen.getByText('No objects found under this prefix.')).toBeInTheDocument());

    listObjsSpy.mockResolvedValueOnce({
      asset_id: 'ast_dir',
      uri: dirAsset.uri,
      count: 3,
      objects: [
        { path: 'date=2026-01', is_dir: true, byte_size: 0, etag: '' },
        { path: 'notes.md', is_dir: false, byte_size: 256, etag: 'e1' },
        { path: 'bad.csv', is_dir: false, byte_size: 128, etag: 'e2' },
      ],
    });
    fireEvent.click(screen.getByRole('button', { name: 'Browse Files' }));
    await waitFor(() => expect(screen.getByText(/notes\.md/)).toBeInTheDocument());

    // Click subfolder -> calls listAssetObjects with sub-prefix
    listObjsSpy.mockResolvedValueOnce({
      asset_id: 'ast_dir',
      uri: dirAsset.uri,
      count: 1,
      objects: [{ path: 'date=2026-01/notes.md', is_dir: false, byte_size: 256, etag: 'e1' }],
    });
    fireEvent.click(screen.getByRole('button', { name: /date=2026-01/ }));
    await waitFor(() => expect(listObjsSpy).toHaveBeenLastCalledWith('ast_dir', 'date=2026-01', 100));

    // Click file -> previews markdown subpath, then test subpath Error & non-Error failures
    fetchSpy.mockResolvedValueOnce({ text: '# Subpath Doc', contentType: 'text/plain' });
    fireEvent.click(screen.getByRole('button', { name: /date=2026-01\/notes\.md/ }));
    await waitFor(() => expect(screen.getByRole('heading', { name: 'Subpath Doc' })).toBeInTheDocument());
    expect(screen.getByText('(date=2026-01/notes.md)')).toBeInTheDocument();

    fetchSpy.mockRejectedValueOnce(new Error('Too large (>5MiB)'));
    fireEvent.click(screen.getByRole('button', { name: /date=2026-01\/notes\.md/ }));
    await waitFor(() => expect(screen.getByText('Too large (>5MiB)')).toBeInTheDocument());

    fetchSpy.mockRejectedValueOnce('raw preview fail');
    fireEvent.click(screen.getByRole('button', { name: /date=2026-01\/notes\.md/ }));
    await waitFor(() => expect(screen.getByText('Preview unavailable')).toBeInTheDocument());

    // Hook Candidates Drawer: loading, empty, list + edit virtual path + Index Zero-Copy + Dismiss + close controls
    let resolveCands!: (v: { candidates: never[]; total: number; existing_folders: string[] }) => void;
    candsSpy.mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveCands = res;
        })
    );
    fireEvent.click(screen.getByRole('button', { name: /Candidates/ }));
    expect(screen.getByText('Loading candidates…')).toBeInTheDocument();
    resolveCands({ candidates: [], total: 0, existing_folders: [] });
    await waitFor(() => {
      expect(screen.getByText('No pending unindexed data candidates.')).toBeInTheDocument();
    });

    // Close via X button and backdrop
    const candsTitleRow = screen.getByText('Discovered Data Candidates (Zero-Copy)').parentElement!;
    fireEvent.click(within(candsTitleRow).getByRole('button'));
    expect(screen.queryByText('Discovered Data Candidates (Zero-Copy)')).not.toBeInTheDocument();

    candsSpy.mockResolvedValue({
      candidates: [
        {
          path: '/Users/alice/Downloads/core_events.parquet',
          kind_hint: 'file',
          ext: 'parquet',
          byte_size: 4096,
          first_seen_at: '2026-01-18T00:00:00Z',
          last_seen_at: '2026-01-18T01:00:00Z',
          seen_count: 3,
          session_id: 'ses_1',
          cwd: '/Users/alice',
          suggested_virtual_path: 'Analytics/Core',
          status: 'pending',
        },
        {
          path: 's3://demo-bkt/raw/sample.csv',
          kind_hint: 'cloud_ref',
          ext: 'csv',
          byte_size: 0,
          first_seen_at: '2026-01-18T00:00:00Z',
          last_seen_at: '2026-01-18T01:00:00Z',
          seen_count: 1,
          session_id: 'ses_1',
          cwd: '/Users/alice',
          suggested_virtual_path: '',
          status: 'pending',
        },
      ],
      total: 2,
      existing_folders: ['Analytics/Core'],
    });
    fireEvent.click(screen.getByRole('button', { name: /Candidates/ }));
    await waitFor(() => {
      expect(screen.getByText('/Users/alice/Downloads/core_events.parquet')).toBeInTheDocument();
    });
    // Click inside modal (stopPropagation)
    fireEvent.click(screen.getByText('Discovered Data Candidates (Zero-Copy)'));
    // Edit virtual path & Index Zero-Copy on first candidate
    fireEvent.change(screen.getByLabelText('Virtual path for /Users/alice/Downloads/core_events.parquet'), {
      target: { value: 'Analytics/Events' },
    });
    fireEvent.click(screen.getAllByRole('button', { name: 'Index Zero-Copy' })[0]);
    await waitFor(() => {
      expect(regSpy).toHaveBeenCalledWith({
        source_url: '/Users/alice/Downloads/core_events.parquet',
        virtual_path: 'Analytics/Events',
      });
    });
    // Index second candidate with empty virtual_path -> undefined
    fireEvent.click(screen.getAllByRole('button', { name: 'Index Zero-Copy' })[1]);
    await waitFor(() => {
      expect(regSpy).toHaveBeenCalledWith({
        source_url: 's3://demo-bkt/raw/sample.csv',
        virtual_path: undefined,
      });
    });
    // Dismiss candidate
    fireEvent.click(screen.getAllByRole('button', { name: 'Dismiss' })[0]);
    await waitFor(() => {
      expect(dismissSpy).toHaveBeenCalledWith('/Users/alice/Downloads/core_events.parquet');
    });
    // Close via backdrop click
    const candBackdrop = screen.getByText('Discovered Data Candidates (Zero-Copy)').closest('.fixed')!;
    fireEvent.click(candBackdrop);
    expect(screen.queryByText('Discovered Data Candidates (Zero-Copy)')).not.toBeInTheDocument();
  });

  it('supports DataFusion catalog, Parquet materialization with assertions, and zero-token ui_spec Live Charts', async () => {
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({
      catalog: [
        {
          table_name: 'latency_daily',
          title: 'latency_daily',
          format: 'parquet',
          source_kind: 'managed_blob',
          asset_id: 'ast_lat_1',
          asset_uri: 'data://shared/demo/latency_daily',
          source_url: '',
          sample_sql: 'SELECT * FROM latency_daily LIMIT 50',
        },
        {
          table_name: 's3_release_schedule',
          title: 'Release Calendar',
          format: 'csv',
          source_kind: 'cloud_s3',
          asset_id: 'ast_s3_1',
          asset_uri: 's3://telemetry/release_schedule.csv',
          source_url: 's3://telemetry/release_schedule.csv',
          sample_sql: 'SELECT * FROM s3_release_schedule LIMIT 50',
        },
      ],
    });
    const chartRecipe = makeRecipe({
      id: 'rcp_chart',
      uri: 'recipe://charts/top-latency',
      title: 'Top Latency Chart',
      tier: 'ui_spec',
      body: JSON.stringify({
        chart_type: 'bar',
        title: 'Top Latency Bar',
        sql: 'SELECT service, p99_ms FROM s3_release_schedule',
        x_field: 'service',
        y_field: 'p99_ms',
      }),
    });
    const badChartRecipe = makeRecipe({
      id: 'rcp_bad_chart',
      uri: 'recipe://charts/bad',
      title: 'Malformed Chart Spec',
      tier: 'ui_spec',
      body: '{invalid json',
    });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({
      recipes: [chartRecipe, badChartRecipe],
    });
    const runSqlSpy = vi.spyOn(api, 'runSql').mockResolvedValue({
      columns: ['service', 'p99_ms'],
      rows: [
        { service: 'SVC-A', p99_ms: 142.5 },
        { service: 'SVC-B', p99_ms: 195.0 },
      ],
      row_count: 2,
      truncated: false,
      engine: 'datafusion',
    });

    let resolveMat!: (val: {
      ok: boolean;
      asset_id: string;
      asset_uri: string;
      storage_location: string;
      row_count: number;
      byte_size: number;
      blake3_hash: string;
      columns: string[];
      verification_status: string;
      assertions: {
        passed: boolean;
        total: number;
        passed_count: number;
        failed_count: number;
        checks: [];
      };
    }) => void;
    const matSpy = vi.spyOn(api, 'materializeQuery').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveMat = res;
        })
    );

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/ }));

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /s3_release_schedule/ })).toBeInTheDocument();
    });

    // Clicking a DataFusion catalog source populates its SQL
    fireEvent.click(screen.getByRole('button', { name: /s3_release_schedule/ }));
    const textarea = document.querySelector('textarea') as HTMLTextAreaElement;
    expect(textarea.value).toBe('SELECT * FROM s3_release_schedule LIMIT 50');

    // Clicking a valid ui_spec recipe runs SQL zero-token and renders LiveChartView
    fireEvent.click(screen.getByRole('button', { name: /Top Latency Chart/ }));
    await waitFor(() => {
      expect(screen.getByText('Top Latency Bar')).toBeInTheDocument();
    });
    expect(runSqlSpy).toHaveBeenCalledWith('SELECT service, p99_ms FROM s3_release_schedule', 200);

    // Malformed ui_spec recipe falls back to raw body in editor and clears active chart
    fireEvent.click(screen.getByRole('button', { name: /Malformed Chart Spec/ }));
    expect(textarea.value).toBe('{invalid json');
    expect(screen.queryByText('Top Latency Bar')).not.toBeInTheDocument();

    // Empty SQL materialization is a no-op
    fireEvent.change(textarea, { target: { value: '   ' } });
    fireEvent.click(screen.getByRole('button', { name: /Materialize Parquet/ }));
    expect(matSpy).not.toHaveBeenCalled();

    // Valid Materialize Parquet (verified)
    fireEvent.change(textarea, { target: { value: 'SELECT service, p99_ms FROM s3_release_schedule' } });
    fireEvent.change(screen.getByPlaceholderText(/Save query as Recipe title/), {
      target: { value: 'Top Latency Parquet' },
    });
    fireEvent.click(screen.getByRole('button', { name: /Materialize Parquet/ }));
    expect(screen.getByRole('button', { name: /Materializing/ })).toBeDisabled();

    resolveMat({
      ok: true,
      asset_id: 'ast_mat_1',
      asset_uri: 'dataset://crystallized/top_latency_parquet',
      storage_location: 's3://demo-storage/crystallized/top_latency_parquet/v1-abc.parquet',
      row_count: 2,
      byte_size: 2048,
      blake3_hash: 'abcdef1234567890',
      columns: ['service', 'p99_ms'],
      verification_status: 'verified',
      assertions: { passed: true, total: 1, passed_count: 1, failed_count: 0, checks: [] },
    });
    await waitFor(() => {
      expect(
        screen.getByText(/Materialized dataset:\/\/crystallized\/top_latency_parquet \(verified\)/)
      ).toBeInTheDocument();
    });

    // Materialize Parquet failed assertion outcome
    matSpy.mockResolvedValueOnce({
      ok: false,
      asset_id: 'ast_mat_2',
      asset_uri: 'dataset://crystallized/empty_out',
      storage_location: '/tmp/empty.parquet',
      row_count: 0,
      byte_size: 512,
      blake3_hash: '0000',
      columns: ['service'],
      verification_status: 'failed',
      assertions: { passed: false, total: 1, passed_count: 0, failed_count: 1, checks: [] },
    });
    fireEvent.change(screen.getByPlaceholderText(/Save query as Recipe title/), {
      target: { value: '' },
    });
    fireEvent.click(screen.getByRole('button', { name: /Materialize Parquet/ }));
    await waitFor(() => {
      expect(screen.getByText(/\(failed\)/)).toBeInTheDocument();
    });

    // Materialize Parquet Error and non-Error rejection paths
    matSpy.mockRejectedValueOnce(new Error('S3 upload rejected'));
    fireEvent.click(screen.getByRole('button', { name: /Materialize Parquet/ }));
    await waitFor(() => {
      expect(screen.getByText('S3 upload rejected')).toBeInTheDocument();
    });

    matSpy.mockRejectedValueOnce('raw error');
    fireEvent.click(screen.getByRole('button', { name: /Materialize Parquet/ }));
    await waitFor(() => {
      expect(screen.getByText('Materialize failed')).toBeInTheDocument();
    });
  });

  it('ignores stale slow SQL query results and errors after a newer query runs (P2-20)', async () => {
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });

    let resolveSlow!: (v: SqlQueryResult) => void;
    let rejectSlowErr!: (e: Error) => void;
    const runSqlSpy = vi
      .spyOn(api, 'runSql')
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveSlow = resolve;
          })
      )
      .mockResolvedValueOnce({
        columns: ['service'],
        rows: [{ service: 'fresh-fast-row' }],
        row_count: 1,
        truncated: false,
      })
      .mockImplementationOnce(
        () =>
          new Promise((_, reject) => {
            rejectSlowErr = reject;
          })
      )
      .mockResolvedValueOnce({
        columns: ['service'],
        rows: [{ service: 'fresh-after-err' }],
        row_count: 1,
        truncated: false,
      });

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/ }));
    const runBtn = await screen.findByRole('button', { name: /Run SELECT/i });

    // Start slow query A, then edit SQL & immediately run fast query B
    const textarea = document.querySelector('textarea') as HTMLTextAreaElement;
    fireEvent.click(runBtn);
    expect(screen.getByRole('button', { name: /Running…/i })).toBeDisabled();
    fireEvent.change(textarea, { target: { value: 'SELECT 2 AS fast_b' } });
    fireEvent.click(screen.getByRole('button', { name: /Run SELECT/i }));
    await waitFor(() => {
      expect(screen.getByText('fresh-fast-row')).toBeInTheDocument();
    });

    // Stale slow query A resolves late -> MUST NOT overwrite B's result!
    resolveSlow({
      columns: ['service'],
      rows: [{ service: 'stale-slow-row' }],
      row_count: 1,
      truncated: false,
    });
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.getByText('fresh-fast-row')).toBeInTheDocument();
    expect(screen.queryByText('stale-slow-row')).not.toBeInTheDocument();

    // Start slow failing query C, then edit SQL & immediately run fast succeeding query D
    fireEvent.change(textarea, { target: { value: 'SELECT 3 AS slow_c' } });
    fireEvent.click(screen.getByRole('button', { name: /Run SELECT/i }));
    fireEvent.change(textarea, { target: { value: 'SELECT 4 AS fast_d' } });
    fireEvent.click(screen.getByRole('button', { name: /Run SELECT/i }));
    await waitFor(() => {
      expect(screen.getByText('fresh-after-err')).toBeInTheDocument();
    });

    // Stale query C rejects late -> MUST NOT clear D's result or show stale error!
    rejectSlowErr(new Error('stale query failed'));
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.getByText('fresh-after-err')).toBeInTheDocument();
    expect(screen.queryByText('stale query failed')).not.toBeInTheDocument();
    expect(runSqlSpy).toHaveBeenCalledTimes(4);
  });

  it('preserves newer SQL recipe title edits and drops post-space-switch reload when save resolves late (R13-P2-04)', async () => {
    setActiveSpace('default');
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    const queryCatalogSpy = vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });

    let resolveSave1!: (v: { ok: boolean }) => void;
    let resolveSave2!: (v: { ok: boolean }) => void;
    vi.spyOn(api, 'queryOrRecipe')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveSave1 = res;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveSave2 = res;
          })
      );

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/ }));
    const titleInput = await screen.findByPlaceholderText(/Save query as Recipe title/);

    // Start saving Recipe 1, then immediately type Recipe 2 draft before save 1 settles
    fireEvent.change(titleInput, { target: { value: 'Recipe One' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/ }));
    fireEvent.change(titleInput, { target: { value: 'Recipe Two Draft' } });

    resolveSave1({ ok: true });
    await new Promise((r) => setTimeout(r, 25));
    expect(titleInput).toHaveValue('Recipe Two Draft');

    // Start saving Recipe 2, then switch space before it settles -> title & reload guarded
    const callsBefore = queryCatalogSpy.mock.calls.length;
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/ }));
    setActiveSpace('team-alpha');
    resolveSave2({ ok: true });
    await new Promise((r) => setTimeout(r, 25));
    expect(titleInput).toHaveValue('Recipe Two Draft');
    expect(queryCatalogSpy.mock.calls.length).toBe(callsBefore);
    setActiveSpace('default');
  });

  it('binds SQL Recipe edits to original URI + revision with 409 conflict Reload/Overwrite and invalidates in-flight SQL on Catalog switch (P1-07, P2-06)', async () => {
    const existing = makeRecipe({
      id: 'rcp_edit',
      uri: 'recipe://custom/latency-top',
      title: 'Latency Top',
      body: 'SELECT 1 AS v1',
      revision: 'rev_r1',
    });
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [existing] });
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({
      catalog: [
        {
          table_name: 'service_metrics',
          title: 'Service Metrics',
          format: 'parquet',
          source_kind: 'managed_blob',
          asset_id: 'ast_sm',
          asset_uri: 'data://shared/demo-lab/service_metrics',
          source_url: '',
          sample_sql: 'SELECT * FROM service_metrics LIMIT 20',
        },
      ],
    });

    let resolveSlowQuery!: (v: SqlQueryResult) => void;
    vi.spyOn(api, 'runSql').mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveSlowQuery = resolve;
        })
    );
    const saveSpy = vi
      .spyOn(api, 'queryOrRecipe')
      .mockRejectedValueOnce(
        new ApiError(409, 'Revision conflict', {
          error: 'revision_conflict',
          current: {
            recipe: {
              ...existing,
              body: 'SELECT 2 AS server_latest',
              revision: 'rev_r2',
            },
          },
        })
      )
      .mockResolvedValueOnce({
        ok: true,
        id: 'rcp_edit',
        uri: 'recipe://custom/latency-top',
        version: 3,
        revision: 'rev_r3',
        changed: true,
      });

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/ }));

    // P2-06: Run slow query A, switch Catalog to `service_metrics` BEFORE A resolves -> A's stale rows MUST NOT appear!
    const runBtn = await screen.findByRole('button', { name: /Run SELECT/i });
    fireEvent.click(runBtn);
    fireEvent.click(screen.getByRole('button', { name: /service_metrics/ }));
    resolveSlowQuery({
      columns: ['stale_col'],
      rows: [{ stale_col: 'stale-query-A-row' }],
      row_count: 1,
      truncated: false,
    });
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.queryByText('stale-query-A-row')).not.toBeInTheDocument();

    // P1-07: Select existing recipe -> binds original URI + revision 'rev_r1'
    fireEvent.click(screen.getByRole('button', { name: /Latency Top/ }));
    expect(screen.getByText(/Editing recipe:\/\/custom\/latency-top/)).toBeInTheDocument();
    const textarea = document.querySelector('textarea') as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: 'SELECT 3 AS local_draft' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/ }));

    await waitFor(() => {
      expect(saveSpy).toHaveBeenNthCalledWith(1, {
        action: 'save_recipe',
        uri: 'recipe://custom/latency-top',
        title: 'Latency Top',
        tier: 'sql_view',
        body: 'SELECT 3 AS local_draft',
        expected_revision: 'rev_r1',
      });
    });
    expect(await screen.findByText(/409 Conflict/)).toBeInTheDocument();

    // Explicit Overwrite uses latest server revision 'rev_r2' from 409 payload
    fireEvent.click(screen.getByRole('button', { name: /^Overwrite$/ }));
    await waitFor(() => {
      expect(saveSpy).toHaveBeenNthCalledWith(2, {
        action: 'save_recipe',
        uri: 'recipe://custom/latency-top',
        title: 'Latency Top',
        tier: 'sql_view',
        body: 'SELECT 3 AS local_draft',
        expected_revision: 'rev_r2',
      });
    });
    await waitFor(() => {
      expect(screen.queryByText(/409 Conflict/)).not.toBeInTheDocument();
    });

    // Test Reload latest on conflict + non-409 error branch
    saveSpy
      .mockRejectedValueOnce(
        new ApiError(409, 'Revision conflict', {
          error: 'revision_conflict',
          current: {
            recipe: { ...existing, body: 'SELECT 4 AS reloaded_sql', revision: 'rev_r4' },
          },
        })
      )
      .mockRejectedValueOnce(new Error('SQL recipe save failed'));
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/ }));
    expect(await screen.findByText(/409 Conflict/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /^Reload latest$/ }));
    expect(textarea.value).toBe('SELECT 4 AS reloaded_sql');
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/ }));
    expect(await screen.findByText('SQL recipe save failed')).toBeInTheDocument();
  });

  it('sends expected_revision on Asset Data Card saves and supports 409 conflict Overwrite/Reload', async () => {
    const asset = makeAsset({ id: 'ast_cas_1', revision: 'ast_rev_1', title: 'Metrics Table' });
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [asset] });
    const descSpy = vi
      .spyOn(api, 'describeAsset')
      .mockRejectedValueOnce(
        new ApiError(409, 'Revision conflict', {
          error: 'revision_conflict',
          current: { ...asset, title: 'Server Updated Title', revision: 'ast_rev_2' },
        })
      )
      .mockResolvedValueOnce({
        status: 'ok',
        asset: { ...asset, title: 'My Draft Title', revision: 'ast_rev_3' },
        linked_memories: [],
      });

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Edit Data Card/i })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Edit Data Card/i }));
    fireEvent.change(screen.getByPlaceholderText('Display title'), {
      target: { value: 'My Draft Title' },
    });
    fireEvent.click(screen.getByRole('button', { name: /Save Data Card/i }));

    await waitFor(() => {
      expect(descSpy).toHaveBeenNthCalledWith(
        1,
        expect.objectContaining({ asset_id: 'ast_cas_1', expected_revision: 'ast_rev_1' })
      );
    });
    expect(await screen.findByText(/409 Conflict/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /^Overwrite$/ }));
    await waitFor(() => {
      expect(descSpy).toHaveBeenNthCalledWith(
        2,
        expect.objectContaining({ asset_id: 'ast_cas_1', expected_revision: 'ast_rev_2' })
      );
    });

    // Also cover Reload latest on Data Card 409 conflict
    descSpy.mockRejectedValueOnce(
      new ApiError(409, 'Revision conflict', {
        error: 'revision_conflict',
        current: { ...asset, title: 'Reloaded Remote Title', revision: 'ast_rev_4' },
      })
    );
    fireEvent.click(screen.getByRole('button', { name: /Edit Data Card/i }));
    fireEvent.click(screen.getByRole('button', { name: /Save Data Card/i }));
    expect(await screen.findByText(/409 Conflict/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /^Reload latest$/ }));
    expect(screen.getByPlaceholderText('Display title')).toHaveValue('Reloaded Remote Title');
  });

  it('prevents duplicate Save Recipe requests while a save is in flight (P2-05 submit mutex)', async () => {
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });

    let resolveSave!: (v: unknown) => void;
    const saveSpy = vi.spyOn(api, 'queryOrRecipe').mockImplementation(
      () => new Promise((resolve) => { resolveSave = resolve; })
    );

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/i }));
    await waitFor(() =>
      expect(screen.getByPlaceholderText(/Save query as Recipe title/i)).toBeInTheDocument()
    );

    fireEvent.change(screen.getByPlaceholderText(/Save query as Recipe title/i), {
      target: { value: 'Double Click Guard' },
    });
    const saveBtn = screen.getByRole('button', { name: /Save Recipe/i });
    fireEvent.click(saveBtn);
    fireEvent.click(saveBtn);

    expect(saveSpy).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('button', { name: /Saving/i })).toBeDisabled();

    resolveSave({
      ok: true,
      id: 'rcp_mutex_1',
      uri: 'recipe://local/double-click-guard',
      version: 1,
      revision: 'rev_mutex_1',
      changed: true,
    });
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Save Recipe/i })).toBeInTheDocument();
      expect(screen.getByPlaceholderText(/Save query as Recipe title/i)).toHaveValue('');
    });
    // Blank title keeps Save Recipe disabled; typing a new title re-enables it
    expect(screen.getByRole('button', { name: /Save Recipe/i })).toBeDisabled();
    fireEvent.change(screen.getByPlaceholderText(/Save query as Recipe title/i), {
      target: { value: 'Next Recipe' },
    });
    expect(screen.getByRole('button', { name: /Save Recipe/i })).not.toBeDisabled();
  });

  it('drops stale in-flight Materialize Parquet result when switching recipes (P2-08)', async () => {
    const rA = makeRecipe({ id: 'rcp_a', uri: 'recipe://demo/a', title: 'Recipe Alpha', body: 'SELECT 1 AS a' });
    const rB = makeRecipe({ id: 'rcp_b', uri: 'recipe://demo/b', title: 'Recipe Beta', body: 'SELECT 2 AS b' });
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [rA, rB] });
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });

    let resolveMatA!: (val: {
      ok: boolean;
      asset_id: string;
      asset_uri: string;
      storage_location: string;
      row_count: number;
      byte_size: number;
      blake3_hash: string;
      columns: string[];
      verification_status: string;
      assertions: { passed: boolean; total: number; passed_count: number; failed_count: number; checks: [] };
    }) => void;
    vi.spyOn(api, 'materializeQuery').mockImplementationOnce(
      () => new Promise((res) => { resolveMatA = res; })
    );

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/i }));
    fireEvent.click(await screen.findByRole('button', { name: /Recipe Alpha/i }));
    fireEvent.click(screen.getByRole('button', { name: /Materialize Parquet/i }));
    expect(screen.getByRole('button', { name: /Materializing/i })).toBeDisabled();

    // Switch to Recipe Beta before Alpha's materialize resolves -> busy clears and stale report is ignored
    fireEvent.click(screen.getByRole('button', { name: /Recipe Beta/i }));
    expect(screen.getByRole('button', { name: /Materialize Parquet/i })).not.toBeDisabled();

    resolveMatA({
      ok: true,
      asset_id: 'ast_stale_alpha',
      asset_uri: 'dataset://crystallized/stale_alpha',
      storage_location: '/tmp/stale_alpha.parquet',
      row_count: 1,
      byte_size: 256,
      blake3_hash: 'deadbeef',
      columns: ['a'],
      verification_status: 'verified',
      assertions: { passed: true, total: 1, passed_count: 1, failed_count: 0, checks: [] },
    });
    await new Promise((r) => setTimeout(r, 25));
    expect(screen.queryByText(/dataset:\/\/crystallized\/stale_alpha/)).not.toBeInTheDocument();
  });

  it('preserves committed Save Recipe and Materialize success when post-commit refresh fails (P2-09)', async () => {
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });
    const catalogSpy = vi
      .spyOn(api, 'queryCatalog')
      .mockResolvedValueOnce({ catalog: [] })
      .mockRejectedValueOnce(new Error('catalog refresh timeout'))
      .mockRejectedValueOnce(new Error('catalog down after mat'));
    vi.spyOn(api, 'queryOrRecipe').mockResolvedValueOnce({
      ok: true,
      id: 'rcp_saved_ok',
      uri: 'recipe://local/saved-ok',
      version: 1,
      revision: 'rev_saved_ok',
      changed: true,
    });
    vi.spyOn(api, 'materializeQuery').mockResolvedValueOnce({
      ok: true,
      asset_id: 'ast_mat_ok',
      asset_uri: 'dataset://crystallized/mat_ok',
      storage_location: '/tmp/mat_ok.parquet',
      row_count: 3,
      byte_size: 1024,
      blake3_hash: 'abc123',
      columns: ['ok'],
      verification_status: 'verified',
      assertions: { passed: true, total: 1, passed_count: 1, failed_count: 0, checks: [] },
    });

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/i }));
    const titleInput = await screen.findByPlaceholderText(/Save query as Recipe title/i);

    // 1. Save Recipe succeeds, refresh rejects -> title cleared (committed), non-fatal refresh warning shown (NOT save failure)
    fireEvent.change(titleInput, { target: { value: 'Saved OK' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Recipe/i }));
    await waitFor(() => {
      expect(
        screen.getByText(/Recipe saved, but catalog refresh failed: catalog refresh timeout/)
      ).toBeInTheDocument();
    });
    expect(titleInput).toHaveValue('');
    expect(screen.queryByText(/Failed to save recipe/)).not.toBeInTheDocument();

    // 2. Materialize succeeds, refresh rejects -> report stays visible with non-fatal warning (NOT Materialize failed)
    fireEvent.click(screen.getByRole('button', { name: /Materialize Parquet/i }));
    await waitFor(() => {
      expect(
        screen.getByText(/Materialized dataset:\/\/crystallized\/mat_ok \(verified\)/)
      ).toBeInTheDocument();
    });
    expect(
      screen.getByText(/Materialized, but catalog refresh failed: catalog down after mat/)
    ).toBeInTheDocument();
    expect(screen.queryByText(/^Materialize failed$/)).not.toBeInTheDocument();
    expect(catalogSpy).toHaveBeenCalledTimes(3);
  });

  it('AssetTreeRail exposes structured_dataset and structured_json kind filter pills and omits legacy crystallized_parquet', async () => {
    const listSpy = vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'structured_dataset' })).toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: 'structured_json' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'parquet_dataset' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'crystallized_parquet' })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'structured_dataset' }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(
        expect.objectContaining({ kind: 'structured_dataset' })
      );
    });

    fireEvent.click(screen.getByRole('button', { name: 'structured_json' }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(
        expect.objectContaining({ kind: 'structured_json' })
      );
    });
  });
});
