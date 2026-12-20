import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, within } from '@testing-library/react';
import {
  AssetsSqlView,
  effectiveVirtualPath,
  normalizeVirtualPath,
} from './AssetsSqlView';
import { api } from '../lib/api';
import type { AssetRecord, RecipeRecord, SqlQueryResult, TableInfo } from '../types';

function makeAsset(overrides: Partial<AssetRecord> = {}): AssetRecord {
  return {
    id: 'asset_1',
    scope_id: 'scope_default',
    uri: 'asset://local/demo',
    title: 'Demo Asset',
    description: 'Asset description',
    kind: 'raw_blob',
    storage_mode: 'external_ref',
    source_url: 's3://bucket/demo.txt',
    mount_name: 's3-main',
    remote_prefix: 'bucket/demo.txt',
    local_blob_sha256: '',
    mime_type: 'text/plain',
    byte_size: 2048,
    object_count: 1,
    etag: 'etag-1',
    schema: null,
    descriptor: {
      granularity: 'artifact',
      catalog_status: 'auto_indexed',
      when_to_use: '',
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
    revision: 'rev-1',
    created_at: '2026-01-16T00:00:00Z',
    updated_at: '2026-01-16T12:00:00Z',
    ...overrides,
  };
}

function makeTable(overrides: Partial<TableInfo> = {}): TableInfo {
  return {
    name: 'latency_daily',
    columns: [
      { name: 'service', col_type: 'TEXT' },
      { name: 'p99_ms', col_type: 'REAL' },
    ],
    row_count: 120,
    ...overrides,
  };
}

function makeRecipe(overrides: Partial<RecipeRecord> = {}): RecipeRecord {
  return {
    id: 'rec_1',
    uri: 'recipe://local/top-services',
    title: 'Top Services',
    description: 'Highest latency services',
    tier: 'sql_view',
    version: 1,
    body: 'SELECT service, p99_ms FROM latency_daily ORDER BY p99_ms DESC LIMIT 10',
    input_assets: [],
    output_asset: '',
    verification_status: 'verified',
    updated_at: '2026-01-16T12:00:00Z',
    ...overrides,
  };
}

describe('AssetsSqlView (Multi-Lens Data Plane & Data Card Studio)', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });
  });

  it('renders empty catalog state when no assets are returned', async () => {
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(
        screen.getByText('Select an asset or register an external S3 / cloud / file:// URL.')
      ).toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: /Catalog \(0\)/ })).toBeInTheDocument();
  });

  it('supports Smart Multi-Level Virtual Tree grouping (tree/kind/tag/status), collapse, subtree filter, Gallery cards/table, and Lineage DAG', async () => {
    const describedCollection = makeAsset({
      id: 'asset_metrics',
      uri: 'dataset://telemetry/svc-1m-metrics',
      title: 'Service 1m Metrics Collection',
      description: 'Partitioned service minute metrics',
      kind: 'parquet_dataset',
      tags: ['telemetry'],
      derived_from: ['s3://raw/metrics-1m/'],
      descriptor: {
        granularity: 'collection',
        catalog_status: 'described',
        virtual_path: 'Analytics/Telemetry',
        when_to_use: 'Use for 1m latency replays',
        not_for: 'Do not use for staging traffic',
        aliases: ['svc-1m', 'metrics-1m'],
        entities: ['SVC.1001', 'SVC.2002'],
        access_recipe: "SELECT * FROM read_parquet('metrics/*.parquet')",
        coverage: '2025..2026',
      },
    });
    const secondInSameFolder = makeAsset({
      id: 'asset_metrics_2',
      uri: 'dataset://ops/metrics-5m',
      title: 'Service 5m Rollups',
      description: '',
      kind: 'raw_blob',
      tags: [],
      descriptor: {
        granularity: 'artifact',
        catalog_status: 'auto_indexed',
        virtual_path: 'Analytics/Telemetry',
        when_to_use: '',
        not_for: '',
        aliases: [],
        entities: ['SVC-A'],
        access_recipe: '',
        coverage: '',
      },
    });
    const plainNoScheme = makeAsset({
      id: 'asset_plain',
      uri: 'bare-uri-without-scheme',
      title: 'Bare URI Artifact',
      description: '',
      kind: 'raw_blob',
      source_url: 'https://example.com/bare',
      mount_name: 'http',
      remote_prefix: '',
      tags: [],
      descriptor: {
        granularity: 'artifact',
        catalog_status: 'auto_indexed',
        when_to_use: '',
        not_for: '',
        aliases: [],
        entities: [],
        access_recipe: '',
        coverage: '',
      },
    });

    vi.spyOn(api, 'listAssets').mockResolvedValue({
      assets: [describedCollection, secondInSameFolder, plainNoScheme],
      linked_memories_by_uri: {
        'dataset://telemetry/svc-1m-metrics': ['telemetry.ingest.rule', 'telemetry.rollup.rule'],
        'dataset://ops/metrics-5m': ['ops.rollup.rule'],
      },
    });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [makeRecipe()] });
    vi.spyOn(api, 'listTables').mockResolvedValue({ tables: [makeTable()] });
    vi.spyOn(api, 'accessAsset').mockResolvedValue({
      asset: describedCollection,
      local_path: null,
      linked_memories: [],
    });
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({ text: 'preview', contentType: 'text/plain' });

    const onOpenMemory = vi.fn();
    render(<AssetsSqlView refreshTick={0} onOpenMemory={onOpenMemory} />);

    await waitFor(() => {
      expect(screen.getByText('1/3 Data Cards ready')).toBeInTheDocument();
    });

    // Multi-level virtual tree renders parent ('Analytics'), child ('Telemetry'), and fallback ('Uncategorized')
    expect(screen.getByText('Analytics')).toBeInTheDocument();
    expect(screen.getByText('Telemetry')).toBeInTheDocument();
    expect(screen.getByText('Uncategorized')).toBeInTheDocument();
    expect(screen.getByText(/2 rules/)).toBeInTheDocument();
    expect(screen.getByText(/1 rule/)).toBeInTheDocument();

    // Read-mode semantic Data Card fields rendered for describedCollection
    expect(screen.getByText('Coverage: 2025..2026')).toBeInTheDocument();
    expect(screen.getByText('Use for 1m latency replays')).toBeInTheDocument();
    expect(screen.getByText('Do not use for staging traffic')).toBeInTheDocument();
    expect(screen.getByText('alias: svc-1m')).toBeInTheDocument();
    expect(screen.getByText('#telemetry')).toBeInTheDocument();

    // Collapse & expand a virtual tree node
    fireEvent.click(screen.getByRole('button', { name: /^Analytics$/ }));
    fireEvent.click(screen.getByRole('button', { name: /^Analytics$/ }));

    // Filter main view to parent subtree 'Analytics' via count pill, then switch to Gallery
    fireEvent.click(screen.getByTitle('Filter main view to Analytics'));
    expect(screen.getByText(/Folder: Analytics/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Gallery \/ Table/ }));
    expect(screen.getByText('Showing 2 assets')).toBeInTheDocument();

    // Click governing memory pill in Gallery Card
    fireEvent.click(screen.getByRole('button', { name: 'rule: telemetry.ingest.rule' }));
    expect(onOpenMemory).toHaveBeenCalledWith('telemetry.ingest.rule');

    // Filter to single-item folder 'Uncategorized' -> tests singular '1 asset'
    fireEvent.click(screen.getByTitle('Filter main view to Uncategorized'));
    expect(screen.getByText('Showing 1 asset')).toBeInTheDocument();

    // Toggle filter off by clicking active folder count pill again
    fireEvent.click(screen.getByTitle('Filter main view to Uncategorized'));
    expect(screen.getByText('Showing 3 assets')).toBeInTheDocument();
    expect(screen.getAllByText('No semantic description yet.').length).toBe(2);

    // Filter again & clear via toolbar chip
    fireEvent.click(screen.getByTitle('Filter main view to Analytics/Telemetry'));
    fireEvent.click(screen.getByText(/Folder: Analytics\/Telemetry/));
    expect(screen.getByText('Showing 3 assets')).toBeInTheDocument();

    // Filter to a tree folder that disappears when search updates -> exercises tree visibleAssets fallback
    fireEvent.click(screen.getByTitle('Filter main view to Analytics'));
    vi.spyOn(api, 'listAssets').mockResolvedValueOnce({ assets: [plainNoScheme], linked_memories_by_uri: {} });
    fireEvent.change(screen.getByPlaceholderText(/Search assets, URIs, aliases/), {
      target: { value: 'bare' },
    });
    await waitFor(() => {
      expect(screen.getByText('0/1 Data Cards ready')).toBeInTheDocument();
    });

    // Restore 3 assets and test Gallery Table + flat Group By modes (kind -> tag -> status -> tree)
    vi.spyOn(api, 'listAssets').mockResolvedValueOnce({
      assets: [describedCollection, secondInSameFolder, plainNoScheme],
      linked_memories_by_uri: { 'dataset://telemetry/svc-1m-metrics': ['telemetry.ingest.rule'] },
    });
    fireEvent.change(screen.getByPlaceholderText(/Search assets, URIs, aliases/), {
      target: { value: '' },
    });
    await waitFor(() => expect(screen.getByText('1/3 Data Cards ready')).toBeInTheDocument());
    fireEvent.click(screen.getByText(/Folder: Analytics/));

    // Switch Gallery to Table format and click a row -> opens Inspector
    fireEvent.click(screen.getByRole('button', { name: /^Table$/ }));
    expect(screen.getByText('Catalog Status')).toBeInTheDocument();
    expect(screen.getAllByText('—').length).toBeGreaterThanOrEqual(1);
    fireEvent.click(screen.getAllByText('Bare URI Artifact')[1]);
    await waitFor(() => {
      expect(screen.getByText(/No semantic Data Card yet/)).toBeInTheDocument();
    });

    // Switch back to Gallery Cards and click Inspect Data Card
    fireEvent.click(screen.getByRole('button', { name: /Gallery \/ Table/ }));
    fireEvent.click(screen.getByRole('button', { name: /Cards/ }));
    fireEvent.click(screen.getAllByRole('button', { name: /Inspect Data Card/ })[0]);
    await waitFor(() => {
      expect(screen.getByText('Semantic Data Card (Agent Routing Contract)')).toBeInTheDocument();
    });

    // Switch Group By: kind (collapse/expand + filter) -> tag -> status (disappearing flat folder fallback) -> tree
    fireEvent.click(screen.getByRole('button', { name: 'kind' }));
    expect(screen.getByTitle('Filter main view to parquet_dataset')).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole('button', { name: 'parquet_dataset' })[1]);
    fireEvent.click(screen.getAllByRole('button', { name: 'parquet_dataset' })[1]);
    fireEvent.click(screen.getByTitle('Filter main view to parquet_dataset'));
    fireEvent.click(screen.getByTitle('Filter main view to parquet_dataset'));

    fireEvent.click(screen.getByRole('button', { name: 'tag' }));
    expect(screen.getByTitle('Filter main view to telemetry')).toBeInTheDocument();
    expect(screen.getByTitle('Filter main view to SVC-A')).toBeInTheDocument();
    expect(screen.getByTitle('Filter main view to untagged')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'status' }));
    expect(screen.getByTitle('Filter main view to Described (Data Card Ready)')).toBeInTheDocument();
    expect(screen.getByTitle('Filter main view to Auto-Indexed (Needs Data Card)')).toBeInTheDocument();
    fireEvent.click(screen.getByTitle('Filter main view to Described (Data Card Ready)'));
    vi.spyOn(api, 'listAssets').mockResolvedValueOnce({ assets: [plainNoScheme], linked_memories_by_uri: {} });
    fireEvent.change(screen.getByPlaceholderText(/Search assets, URIs, aliases/), {
      target: { value: 'bare2' },
    });
    await waitFor(() => {
      expect(screen.getByText('0/1 Data Cards ready')).toBeInTheDocument();
    });

    // Reset search & restore 3 assets for Lineage DAG
    fireEvent.click(screen.getByRole('button', { name: 'tree' }));
    vi.spyOn(api, 'listAssets').mockResolvedValueOnce({
      assets: [describedCollection, secondInSameFolder, plainNoScheme],
      linked_memories_by_uri: { 'dataset://telemetry/svc-1m-metrics': ['telemetry.ingest.rule'] },
    });
    fireEvent.change(screen.getByPlaceholderText(/Search assets, URIs, aliases/), {
      target: { value: '' },
    });
    await waitFor(() => expect(screen.getByText('1/3 Data Cards ready')).toBeInTheDocument());

    // Lens 3: Lineage DAG (populated upstream, assets + governing memory click, SQL recipe click -> SQL tab)
    fireEvent.click(screen.getByRole('button', { name: /Lineage DAG/ }));
    expect(screen.getByText('Upstream Sources (1)')).toBeInTheDocument();
    expect(screen.getByText('s3://raw/metrics-1m/')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /telemetry\.ingest\.rule/ }));
    expect(onOpenMemory).toHaveBeenCalledWith('telemetry.ingest.rule');

    // Click asset in Lineage -> jumps to Inspector
    fireEvent.click(screen.getAllByRole('button', { name: /Service 1m Metrics Collection/ })[1]);
    await waitFor(() => {
      expect(screen.getByText('Live Content Preview')).toBeInTheDocument();
    });

    // Back to Lineage -> click SQL recipe -> opens SQL Studio with recipe SQL loaded
    fireEvent.click(screen.getByRole('button', { name: /Lineage DAG/ }));
    fireEvent.click(screen.getByRole('button', { name: /Top Services/ }));
    await waitFor(() => {
      const textarea = document.querySelector('textarea') as HTMLTextAreaElement;
      expect(textarea.value).toContain('ORDER BY p99_ms DESC');
    });
  });

  it('edits and saves a Semantic Data Card inline (success, cancel, Error & non-Error failures) and renders empty Lineage states', async () => {
    const bareAsset = makeAsset({
      id: 'asset_edit',
      uri: 'asset://local/raw',
      title: 'Raw Asset',
      description: '',
    });
    const updatedAsset = makeAsset({
      ...bareAsset,
      title: 'Raw Asset',
      description: 'Updated description',
      tags: ['ops'],
      derived_from: ['s3://src/a'],
      descriptor: {
        granularity: 'collection',
        catalog_status: 'described',
        when_to_use: 'Use for quarterly capacity reviews',
        not_for: 'No sub-minute bursts',
        aliases: ['capacity-q'],
        entities: ['ACME'],
        access_recipe: 'SELECT 1',
        coverage: '2025..2026',
      },
    });

    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [bareAsset] });
    vi.spyOn(api, 'accessAsset').mockResolvedValue({
      asset: bareAsset,
      local_path: null,
      linked_memories: [],
    });
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({ text: 'hello', contentType: 'text/plain' });
    const describeSpy = vi.spyOn(api, 'describeAsset');

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: '+ Add Data Card' })).toBeInTheDocument();
    });

    // Empty Lineage DAG states (0 upstream sources, 0 recipes)
    fireEvent.click(screen.getByRole('button', { name: /Lineage DAG/ }));
    expect(screen.getByText('Upstream Sources (0)')).toBeInTheDocument();
    expect(screen.getByText('No saved SQL recipes yet.')).toBeInTheDocument();

    // Back to Inspector -> open Data Card editor via '+ Add Data Card', then Cancel
    fireEvent.click(screen.getByRole('button', { name: /Inspector & Data Card/ }));
    fireEvent.click(screen.getByRole('button', { name: '+ Add Data Card' }));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByRole('button', { name: /Save Data Card/ })).not.toBeInTheDocument();

    // Re-open via header 'Edit Data Card', fill every field, test Error, non-Error, and successful save with blank title fallback
    fireEvent.click(screen.getByRole('button', { name: /Edit Data Card/ }));
    fireEvent.change(screen.getByPlaceholderText('Display title'), { target: { value: '   ' } });
    fireEvent.change(screen.getByLabelText('Granularity'), { target: { value: 'collection' } });
    fireEvent.change(screen.getByPlaceholderText(/Virtual folder path \(logical only/), {
      target: { value: 'Ops/Capacity' },
    });
    fireEvent.change(screen.getByPlaceholderText('Short description'), { target: { value: 'Updated description' } });
    fireEvent.change(screen.getByPlaceholderText(/When should an Agent cite/), { target: { value: 'Use for quarterly capacity reviews' } });
    fireEvent.change(screen.getByPlaceholderText(/Not for \/ boundaries/), { target: { value: 'No sub-minute bursts' } });
    fireEvent.change(screen.getByPlaceholderText(/Search aliases/), { target: { value: 'capacity-q' } });
    fireEvent.change(screen.getByPlaceholderText(/Key entities/), { target: { value: 'ACME' } });
    fireEvent.change(screen.getByPlaceholderText(/Access recipe/), { target: { value: 'SELECT 1' } });
    fireEvent.change(screen.getByPlaceholderText(/Coverage window/), { target: { value: '2025..2026' } });
    fireEvent.change(screen.getByPlaceholderText(/Tags \(comma-separated\)/), { target: { value: 'ops' } });
    fireEvent.change(screen.getByPlaceholderText(/Derived from URIs/), { target: { value: 's3://src/a' } });
    fireEvent.change(screen.getByPlaceholderText(/Link memory keys/), { target: { value: 'ops.rule' } });

    // Error instance failure
    describeSpy.mockRejectedValueOnce(new Error('Secret detected in when_to_use'));
    fireEvent.click(screen.getByRole('button', { name: /Save Data Card/ }));
    await waitFor(() => {
      expect(screen.getByText('Secret detected in when_to_use')).toBeInTheDocument();
    });

    // Non-Error failure
    describeSpy.mockRejectedValueOnce('raw error');
    fireEvent.click(screen.getByRole('button', { name: /Save Data Card/ }));
    await waitFor(() => {
      expect(screen.getByText('Failed to save Data Card')).toBeInTheDocument();
    });

    // Successful save
    let resolveSave!: (v: {
      status: string;
      asset: AssetRecord;
      linked_memories: { key: string; title: string; description: string }[];
    }) => void;
    describeSpy.mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveSave = res;
        })
    );
    fireEvent.click(screen.getByRole('button', { name: /Save Data Card/ }));
    expect(screen.getByRole('button', { name: /Saving…/ })).toBeDisabled();

    resolveSave({
      status: 'ok',
      asset: updatedAsset,
      linked_memories: [{ key: 'ops.rule', title: 'Ops Rule', description: 'Check unit scale' }],
    });

    await waitFor(() => {
      expect(screen.getByText('Use for quarterly capacity reviews')).toBeInTheDocument();
    });
    expect(describeSpy).toHaveBeenLastCalledWith({
      asset_id: 'asset_edit',
      title: 'Raw Asset',
      description: 'Updated description',
      granularity: 'collection',
      virtual_path: 'Ops/Capacity',
      when_to_use: 'Use for quarterly capacity reviews',
      not_for: 'No sub-minute bursts',
      aliases: ['capacity-q'],
      entities: ['ACME'],
      access_recipe: 'SELECT 1',
      coverage: '2025..2026',
      tags: ['ops'],
      derived_from: ['s3://src/a'],
      link_memory_ids: ['ops.rule'],
    });
    expect(screen.getByText(/Governing Memories Auto-Attached \(1\)/)).toBeInTheDocument();
  });

  it('loads assets, auto-selects first, renders linked memories and previews, and handles filters and refresh', async () => {
    const docAsset = makeAsset({
      id: 'asset_doc',
      uri: 'asset://local/triage-doc',
      title: 'Triage Runbook',
      description: 'Automated triage playbook',
      kind: 'raw_blob',
      source_url: 'file:///docs/triage/README.md',
      remote_prefix: 'docs/triage/README.md',
      mime_type: 'text/plain',
      descriptor: {
        granularity: 'artifact',
        catalog_status: 'described',
        when_to_use: '',
        not_for: '',
        aliases: [],
        entities: [],
        access_recipe: '',
        coverage: '',
      },
    });
    const plainAsset = makeAsset({
      id: 'asset_blob',
      uri: 'asset://local/raw-log',
      title: 'Raw Log Blob',
      description: '',
      kind: 'raw_blob',
      source_url: '',
      remote_prefix: 'logs/output.txt',
      mime_type: '',
    });

    const listSpy = vi.spyOn(api, 'listAssets').mockResolvedValue({
      assets: [docAsset, plainAsset],
    });
    const accessSpy = vi.spyOn(api, 'accessAsset').mockResolvedValueOnce({
      asset: docAsset,
      local_path: null,
      linked_memories: [
        {
          key: 'ops.triage.rule',
          title: 'Triage Rule',
          description: 'Always check logs first',
        },
      ],
    });

    let resolveDocText!: (v: { text: string; contentType: string }) => void;
    const fetchTextSpy = vi.spyOn(api, 'fetchAssetText').mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveDocText = res;
        })
    );

    const onOpenMemory = vi.fn();
    const { rerender } = render(<AssetsSqlView refreshTick={0} onOpenMemory={onOpenMemory} />);

    await waitFor(() => {
      expect(screen.getByText('Loading content…')).toBeInTheDocument();
    });
    expect(screen.getAllByText('Automated triage playbook').length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText('Routing Summary')).toBeInTheDocument();
    expect(screen.getByText('file:///docs/triage/README.md')).toBeInTheDocument();

    await waitFor(() => {
      expect(screen.getByText(/Governing Memories Auto-Attached \(1\)/)).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Triage Rule/ }));
    expect(onOpenMemory).toHaveBeenCalledWith('ops.triage.rule');

    resolveDocText({ text: '# Runbook Heading\n\nBody text.', contentType: 'text/plain' });
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Runbook Heading' })).toBeInTheDocument();
    });

    accessSpy.mockRejectedValueOnce(new Error('access denied'));
    const longText = `PLAIN_LOG_LINE_1_${'x'.repeat(40050)}`;
    fetchTextSpy.mockResolvedValueOnce({ text: longText, contentType: 'text/plain' });

    fireEvent.click(screen.getByRole('button', { name: /Raw Log Blob/ }));
    await waitFor(() => {
      const pre = document.querySelector('pre');
      expect(pre).not.toBeNull();
      expect(pre!.textContent!.length).toBe(40000);
      expect(pre!.textContent!.startsWith('PLAIN_LOG_LINE_1_')).toBe(true);
    });
    expect(screen.queryByText(/Governing Memories Auto-Attached/)).not.toBeInTheDocument();
    expect(screen.getByText('logs/output.txt')).toBeInTheDocument();
    expect(screen.getByText(/unknown · verified/)).toBeInTheDocument();

    fireEvent.change(screen.getByPlaceholderText(/Search assets, URIs, aliases/), {
      target: { value: 'triage' },
    });
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith({
        q: 'triage',
        kind: undefined,
        exclude_skills: true,
        limit: 100,
      });
    });

    fireEvent.click(screen.getByRole('button', { name: 'raw_blob' }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith({
        q: 'triage',
        kind: 'raw_blob',
        exclude_skills: true,
        limit: 100,
      });
    });

    fireEvent.click(screen.getByRole('button', { name: 'all' }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith({
        q: 'triage',
        kind: undefined,
        exclude_skills: true,
        limit: 100,
      });
    });

    const callsBeforeRefresh = accessSpy.mock.calls.length;
    rerender(<AssetsSqlView refreshTick={1} onOpenMemory={onOpenMemory} />);
    await waitFor(() => {
      expect(listSpy.mock.calls.length).toBeGreaterThanOrEqual(5);
    });
    expect(accessSpy.mock.calls.length).toBe(callsBeforeRefresh);
  });

  it('handles markdown content-type, .md remote_prefix, and Error/non-Error preview failures', async () => {
    const mdContentTypeAsset = makeAsset({
      id: 'asset_md_ct',
      title: 'Markdown CT Asset',
      kind: 'raw_blob',
      remote_prefix: 'notes/file.txt',
      mime_type: 'text/markdown',
    });
    const mdSuffixAsset = makeAsset({
      id: 'asset_md_ext',
      title: 'Markdown Suffix Asset',
      kind: 'raw_blob',
      remote_prefix: 'notes/readme.md',
      mime_type: 'text/plain',
    });
    const errAsset = makeAsset({
      id: 'asset_err',
      title: 'Broken Asset',
      kind: 'raw_blob',
      remote_prefix: 'bin/data.bin',
    });
    const nonErrAsset = makeAsset({
      id: 'asset_non_err',
      title: 'Non-Error Asset',
      kind: 'raw_blob',
      remote_prefix: 'bin/other.bin',
    });

    vi.spyOn(api, 'listAssets').mockResolvedValue({
      assets: [mdContentTypeAsset, mdSuffixAsset, errAsset, nonErrAsset],
    });
    vi.spyOn(api, 'accessAsset').mockResolvedValue({
      asset: mdContentTypeAsset,
      local_path: null,
      linked_memories: [],
    });

    const fetchTextSpy = vi
      .spyOn(api, 'fetchAssetText')
      .mockResolvedValueOnce({ text: '## Content Type MD', contentType: 'text/markdown; charset=utf-8' })
      .mockResolvedValueOnce({ text: '## Suffix MD', contentType: 'text/plain' })
      .mockRejectedValueOnce(new Error('Binary preview disabled'))
      .mockRejectedValueOnce('non-error-failure');

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Content Type MD' })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Markdown Suffix Asset/ }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Suffix MD' })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Broken Asset/ }));
    await waitFor(() => {
      expect(screen.getByText('Binary preview disabled')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Non-Error Asset/ }));
    await waitFor(() => {
      expect(screen.getByText('Preview unavailable')).toBeInTheDocument();
    });
    expect(fetchTextSpy).toHaveBeenCalledTimes(4);
  });

  it('handles Register External URL modal flows including Data Card fields, errors, and close controls', async () => {
    const listSpy = vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    const regSpy = vi.spyOn(api, 'registerAsset');

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(listSpy).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByRole('button', { name: /Register External URL/ }));
    expect(screen.getByText('Zero-Copy External Asset Registration')).toBeInTheDocument();

    fireEvent.click(screen.getByText('Zero-Copy External Asset Registration'));
    expect(screen.getByText('Zero-Copy External Asset Registration')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Register Zero-Copy/ }));
    expect(regSpy).not.toHaveBeenCalled();

    let resolveReg!: (v: Record<string, unknown>) => void;
    regSpy.mockImplementationOnce(
      () =>
        new Promise((res) => {
          resolveReg = res;
        })
    );
    const urlInput = screen.getByPlaceholderText(/s3:\/\/bucket\/path\.parquet/);
    const titleInput = screen.getByPlaceholderText(/Display title/);
    const granSelect = screen.getByLabelText('Registration granularity');
    const descInput = screen.getByPlaceholderText(/Description \/ schema notes/);
    const whenInput = screen.getByPlaceholderText(/When to use this asset/);
    const aliasesInput = screen.getByPlaceholderText(/Aliases \(comma-separated\)/);
    const entitiesInput = screen.getByPlaceholderText(/Entities \/ symbols/);
    const memInput = screen.getByPlaceholderText(/Link governing Memory keys/);

    fireEvent.change(urlInput, { target: { value: '  file:///tmp/data.parquet  ' } });
    fireEvent.click(screen.getByRole('button', { name: /Register Zero-Copy/ }));

    expect(screen.getByRole('button', { name: /Probing…/ })).toBeDisabled();

    resolveReg({
      status: 'ok',
      uri: 'asset://local/data-parquet',
      hint: 'Probed 4.2 MB',
    });

    await waitFor(() => {
      expect(screen.getByText('Status: ok')).toBeInTheDocument();
    });
    expect(regSpy).toHaveBeenLastCalledWith({
      source_url: 'file:///tmp/data.parquet',
      title: undefined,
      description: undefined,
      virtual_path: undefined,
      granularity: undefined,
      when_to_use: undefined,
      aliases: [],
      entities: [],
      link_memory_ids: [],
    });
    expect(listSpy).toHaveBeenCalledTimes(2);

    regSpy.mockResolvedValueOnce({
      status: 'credentials_required',
      hint: 'Set AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY',
    });
    const vpInput = screen.getByPlaceholderText(/Virtual folder path \(optional/);
    fireEvent.change(urlInput, { target: { value: 's3://analytics/samples.parquet' } });
    fireEvent.change(titleInput, { target: { value: ' Analytics Samples ' } });
    fireEvent.change(granSelect, { target: { value: 'collection' } });
    fireEvent.change(vpInput, { target: { value: ' Analytics / Samples ' } });
    fireEvent.change(descInput, { target: { value: ' 5m Series ' } });
    fireEvent.change(whenInput, { target: { value: ' Run latency replay ' } });
    fireEvent.change(aliasesInput, { target: { value: 'metrics-series, rollup' } });
    fireEvent.change(entitiesInput, { target: { value: 'SVC.2002' } });
    fireEvent.change(memInput, { target: { value: 'mem.a, , mem.b ' } });
    fireEvent.click(screen.getByRole('button', { name: /Register Zero-Copy/ }));

    await waitFor(() => {
      expect(screen.getByText('Status: credentials_required')).toBeInTheDocument();
    });
    expect(regSpy).toHaveBeenLastCalledWith({
      source_url: 's3://analytics/samples.parquet',
      title: 'Analytics Samples',
      description: '5m Series',
      virtual_path: 'Analytics/Samples',
      granularity: 'collection',
      when_to_use: 'Run latency replay',
      aliases: ['metrics-series', 'rollup'],
      entities: ['SVC.2002'],
      link_memory_ids: ['mem.a', 'mem.b'],
    });

    regSpy.mockResolvedValueOnce({ status: 'failed', error: 'Unsupported scheme' });
    fireEvent.click(screen.getByRole('button', { name: /Register Zero-Copy/ }));
    await waitFor(() => {
      expect(screen.getByText('Unsupported scheme')).toBeInTheDocument();
    });

    regSpy.mockRejectedValueOnce(new Error('Network timeout'));
    fireEvent.click(screen.getByRole('button', { name: /Register Zero-Copy/ }));
    await waitFor(() => {
      expect(screen.getByText('Network timeout')).toBeInTheDocument();
    });

    regSpy.mockRejectedValueOnce('raw socket failure');
    fireEvent.click(screen.getByRole('button', { name: /Register Zero-Copy/ }));
    await waitFor(() => {
      expect(screen.getByText('raw socket failure')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(screen.queryByText('Zero-Copy External Asset Registration')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Register External URL/ }));
    expect(screen.queryByText('raw socket failure')).not.toBeInTheDocument();
    const modalHeadingRow = screen.getByText('Zero-Copy External Asset Registration').parentElement!;
    fireEvent.click(within(modalHeadingRow).getByRole('button'));
    expect(screen.queryByText('Zero-Copy External Asset Registration')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Register External URL/ }));
    const backdrop = screen.getByText('Zero-Copy External Asset Registration').closest('.fixed')!;
    fireEvent.click(backdrop);
    expect(screen.queryByText('Zero-Copy External Asset Registration')).not.toBeInTheDocument();
  });

  it('handles SQL & Recipes studio: empty tables, table/recipe selection, query execution, errors, and recipe saving', async () => {
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    const listTablesSpy = vi
      .spyOn(api, 'listTables')
      .mockResolvedValueOnce({ tables: [] })
      .mockResolvedValue({ tables: [makeTable()] });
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
      expect(screen.getByText(/No crystallized tables in/)).toBeInTheDocument();
    });
    const sqlBox = document.querySelector('textarea') as HTMLTextAreaElement;
    expect(sqlBox.value).toContain('sqlite_master');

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
    expect(textarea.value).toBe('SELECT * FROM latency_daily LIMIT 100');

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

    const recipeInput = screen.getByPlaceholderText(/Save query as Recipe title/);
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
      });
    });
    nowSpy.mockRestore();
    expect(listTablesSpy).toHaveBeenCalled();
    expect(listRecipesSpy).toHaveBeenCalled();
  });

  it('normalizes virtual paths and derives clean fallbacks for every storage/source type', () => {
    expect(normalizeVirtualPath(undefined)).toBe('');
    expect(normalizeVirtualPath(' / Analytics // . / .. / Core \\ Events ')).toBe('Analytics/Core/Events');

    expect(
      effectiveVirtualPath(
        makeAsset({ descriptor: { ...makeAsset().descriptor, virtual_path: 'Custom/Path' } })
      )
    ).toBe('Custom/Path');
    expect(effectiveVirtualPath(makeAsset({ kind: 'skill', uri: 'skill://workspace/cf' }))).toBe(
      'Skills/workspace'
    );
    expect(effectiveVirtualPath(makeAsset({ kind: 'skill', uri: 'skill://' }))).toBe('Skills');
    expect(effectiveVirtualPath(makeAsset({ kind: 'sqlite_table' }))).toBe('Crystallized Tables');
    expect(effectiveVirtualPath(makeAsset({ tags: ['ops'] }))).toBe('Tagged/ops');
    expect(
      effectiveVirtualPath(makeAsset({ descriptor: { ...makeAsset().descriptor, entities: ['SVC-A'] } }))
    ).toBe('Entities/SVC-A');
    expect(
      effectiveVirtualPath(
        makeAsset({ source_url: 's3://bkt/telemetry/events/', remote_prefix: 'telemetry/events/' })
      )
    ).toBe('Cloud S3/telemetry');
    expect(
      effectiveVirtualPath(makeAsset({ source_url: 's3://bkt/raw/', remote_prefix: 'raw/' }))
    ).toBe('Cloud S3/raw');
    expect(
      effectiveVirtualPath(makeAsset({ source_url: 'https://bkt.s3.amazonaws.com/', remote_prefix: '' }))
    ).toBe('Cloud S3');
    expect(
      effectiveVirtualPath(
        makeAsset({
          mount_name: 'local_fs',
          source_url: 'file:///Users/alice/Documents/Reports/q1.pdf',
          remote_prefix: '/Users/alice/Documents/Reports/q1.pdf',
        })
      )
    ).toBe('Uncategorized/Local/Documents/Reports');
    expect(
      effectiveVirtualPath(
        makeAsset({
          mount_name: 'local_fs',
          source_url: 'file:///home/bob/data/',
          remote_prefix: '',
        })
      )
    ).toBe('Uncategorized/Local/data');
    expect(
      effectiveVirtualPath(
        makeAsset({
          mount_name: 'local_fs',
          source_url: 'file:///',
          remote_prefix: '',
        })
      )
    ).toBe('Uncategorized/Local');
    expect(
      effectiveVirtualPath(
        makeAsset({
          mount_name: 'http',
          source_url: 'https://example.com/a.pdf',
          remote_prefix: '',
        })
      )
    ).toBe('Uncategorized');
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
    vi.spyOn(api, 'listTables').mockResolvedValue({ tables: [makeTable()] });
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({
      catalog: [
        {
          table_name: 'latency_daily',
          title: 'latency_daily',
          format: 'sqlite_table',
          source_kind: 'tables_db',
          asset_id: null,
          asset_uri: null,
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

  it('renders Parquet table preview and binary fallback cards without garbled text', async () => {
    const pqAsset = makeAsset({
      id: 'ast_pq',
      uri: 'dataset://crystallized/demo_summary',
      title: 'Demo Parquet Summary',
      kind: 'parquet_dataset',
      mime_type: 'application/vnd.apache.parquet',
      remote_prefix: 'crystallized/demo_summary.parquet',
    });
    const binAsset = makeAsset({
      id: 'ast_bin',
      uri: 'file:///archive.bin',
      title: 'Binary Blob',
      kind: 'raw_blob',
      mime_type: 'application/octet-stream',
      remote_prefix: '/archive.bin',
    });
    const badTableAsset = makeAsset({
      id: 'ast_bad_tbl',
      uri: 'file:///bad.parquet',
      title: 'Bad Table JSON',
      kind: 'raw_blob',
      remote_prefix: '/bad.parquet',
    });
    const badBinAsset = makeAsset({
      id: 'ast_bad_bin',
      uri: 'file:///bad.bin',
      title: 'Bad Bin JSON',
      kind: 'raw_blob',
      remote_prefix: '/bad.bin',
    });
    const fallbackTableAsset = makeAsset({
      id: 'ast_fb_tbl',
      uri: 'file:///fb.parquet',
      title: 'Fallback Table Preview',
      kind: 'raw_blob',
      remote_prefix: '/fb.parquet',
    });
    const fallbackBinAsset = makeAsset({
      id: 'ast_fb_bin',
      uri: 'file:///fb.bin',
      title: 'Fallback Bin Preview',
      kind: 'raw_blob',
      remote_prefix: '/fb.bin',
    });
    const wrongKindTable = makeAsset({
      id: 'ast_wrong_tbl',
      uri: 'file:///wrong_tbl.parquet',
      title: 'Wrong Table Kind',
      kind: 'raw_blob',
      remote_prefix: '/wrong_tbl.parquet',
    });
    const wrongKindBin = makeAsset({
      id: 'ast_wrong_bin',
      uri: 'file:///wrong_bin.bin',
      title: 'Wrong Bin Kind',
      kind: 'raw_blob',
      remote_prefix: '/wrong_bin.bin',
    });
    const all = [
      pqAsset,
      binAsset,
      badTableAsset,
      badBinAsset,
      fallbackTableAsset,
      fallbackBinAsset,
      wrongKindTable,
      wrongKindBin,
    ];

    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: all });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });
    vi.spyOn(api, 'accessAsset').mockImplementation(async (id) => ({
      asset: all.find((a) => a.id === id) ?? pqAsset,
      local_path: null,
      linked_memories: [],
    }));
    vi.spyOn(api, 'fetchAssetText')
      .mockResolvedValueOnce({
        contentType: 'application/vnd.kernel.table+json',
        text: JSON.stringify({
          preview_kind: 'table',
          format: 'parquet',
          total_rows: 100,
          columns: ['channel', 'event_count'],
          rows: [
            { channel: 'INGRESS', event_count: 12168 },
            { channel: null, event_count: 1 },
          ],
          truncated: true,
        }),
      })
      .mockResolvedValueOnce({
        contentType: 'application/vnd.kernel.binary+json',
        text: JSON.stringify({
          preview_kind: 'binary',
          mime_type: 'application/zip',
          byte_size: 4096,
        }),
      })
      .mockResolvedValueOnce({
        contentType: 'application/vnd.kernel.table+json',
        text: 'not-json',
      })
      .mockResolvedValueOnce({
        contentType: 'application/vnd.kernel.binary+json',
        text: '{invalid',
      })
      .mockResolvedValueOnce({
        contentType: 'application/vnd.kernel.table+json',
        text: JSON.stringify({
          preview_kind: 'table',
          columns: ['k'],
          rows: [{ k: 'only' }],
        }),
      })
      .mockResolvedValueOnce({
        contentType: 'application/vnd.kernel.binary+json',
        text: JSON.stringify({
          preview_kind: 'binary',
        }),
      })
      .mockResolvedValueOnce({
        contentType: 'application/vnd.kernel.table+json',
        text: JSON.stringify({ preview_kind: 'other' }),
      })
      .mockResolvedValueOnce({
        contentType: 'application/vnd.kernel.binary+json',
        text: JSON.stringify({ preview_kind: 'other' }),
      });

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);

    // 1. Truncated Parquet table preview with null cell rendered via DataTableExplorer
    await waitFor(() => {
      expect(screen.getByText(/PARQUET · 2 loaded \(100 total\) · 2 cols/)).toBeInTheDocument();
    });
    expect(screen.getByText('INGRESS')).toBeInTheDocument();
    expect(screen.getByText('12168')).toBeInTheDocument();

    // 2. Binary preview summary card
    fireEvent.click(screen.getByRole('button', { name: /Binary Blob/ }));
    await waitFor(() => {
      expect(screen.getByText(/Binary content \(application\/zip, 4\.0 KB\)/)).toBeInTheDocument();
    });

    // 3. Invalid JSON on table/binary MIME falls back cleanly to <pre>
    fireEvent.click(screen.getByRole('button', { name: /Bad Table JSON/ }));
    await waitFor(() => {
      expect(screen.getByText('not-json')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Bad Bin JSON/ }));
    await waitFor(() => {
      expect(screen.getByText('{invalid')).toBeInTheDocument();
    });

    // 4. Optional fallback fields on table (1 row, default format) & binary (default mime/size)
    fireEvent.click(screen.getByRole('button', { name: /Fallback Table Preview/ }));
    await waitFor(() => {
      expect(screen.getByText(/TABLE · 1 loaded · 1 cols/)).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Fallback Bin Preview/ }));
    await waitFor(() => {
      expect(screen.getByText(/Binary content \(application\/octet-stream, 0 B\)/)).toBeInTheDocument();
    });

    // 5. Valid JSON with mismatched preview_kind falls back to <pre>
    fireEvent.click(screen.getByRole('button', { name: /Wrong Table Kind/ }));
    await waitFor(() => {
      expect(screen.getByText('{"preview_kind":"other"}')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Wrong Bin Kind/ }));
    await waitFor(() => {
      expect(screen.getByText('{"preview_kind":"other"}')).toBeInTheDocument();
    });
  });

  it('browses companion files inside multi-part parquet_dataset assets', async () => {
    const datasetBundle = makeAsset({
      id: 'ast_parquet_ds',
      uri: 'dataset://ops/partitioned-series',
      title: 'Partitioned Samples Dataset',
      kind: 'parquet_dataset',
      mime_type: 'text/markdown',
      source_url: 'file:///datasets/partitioned-samples',
      remote_prefix: '/datasets/partitioned-samples',
      object_count: 2,
    });
    vi.spyOn(api, 'listAssets').mockResolvedValue({
      assets: [datasetBundle],
      linked_memories_by_uri: {},
      health_by_id: {
        ast_parquet_ds: { status: 'ready', detail: 'Local dataset ready', source_device: '' },
      },
      pending_candidates_count: 0,
    });
    vi.spyOn(api, 'accessAsset').mockResolvedValue({
      asset: datasetBundle,
      local_path: null,
      health: { status: 'ready', detail: 'Local dataset ready', source_device: '' },
      linked_memories: [],
    });
    vi.spyOn(api, 'listAssetObjects').mockResolvedValue({
      asset_id: 'ast_parquet_ds',
      uri: datasetBundle.uri,
      count: 2,
      objects: [
        { path: 'scripts/validate.sh', is_dir: false, byte_size: 24, etag: 'e1' },
        { path: 'README.md', is_dir: false, byte_size: 40, etag: 'e2' },
      ],
    });
    vi.spyOn(api, 'fetchAssetText')
      .mockResolvedValueOnce({
        contentType: 'text/markdown',
        text: '# Partitioned Samples Overview\nDataset manifest.',
      })
      .mockResolvedValueOnce({
        contentType: 'text/x-shellscript',
        text: '#!/bin/sh\necho validating-samples',
      });

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText('Partitioned Samples Overview')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Browse Files' }));
    await waitFor(() => {
      expect(screen.getByText(/scripts\/validate\.sh/)).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /scripts\/validate\.sh/ }));
    await waitFor(() => {
      expect(screen.getByText(/echo validating-samples/)).toBeInTheDocument();
    });
  });

  it('supports Show inactive toggle, Disable / Deprecate / Enable asset actions, and preserves lifecycle filter across SSE refreshTick', async () => {
    const activeAsset = makeAsset({
      id: 'ast_live',
      uri: 'dataset://ops/live-feed',
      title: 'Live Feed Asset',
      verification_status: 'verified',
    });
    const disabledAsset = makeAsset({
      id: 'ast_paused',
      uri: 'dataset://ops/paused-feed',
      title: 'Paused Feed Asset',
      verification_status: 'disabled',
    });
    const deprecatedAsset = makeAsset({
      id: 'ast_retired',
      uri: 'dataset://ops/retired-feed',
      title: 'Retired Feed Asset',
      verification_status: 'deprecated',
    });

    let liveStatus = 'verified';
    const listSpy = vi.spyOn(api, 'listAssets').mockImplementation(async (params) => {
      const currentLive = { ...activeAsset, verification_status: liveStatus };
      return {
        assets: params?.include_inactive
          ? [currentLive, disabledAsset, deprecatedAsset]
          : liveStatus === 'verified'
            ? [currentLive]
            : [],
      };
    });
    vi.spyOn(api, 'accessAsset').mockImplementation(async (id) => ({
      asset:
        [
          { ...activeAsset, verification_status: liveStatus },
          disabledAsset,
          deprecatedAsset,
        ].find((a) => a.id === id) ?? activeAsset,
      local_path: null,
      linked_memories: [],
    }));
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({ text: 'ok', contentType: 'text/plain' });
    const lifecycleSpy = vi
      .spyOn(api, 'setAssetLifecycle')
      .mockImplementation(async (action, assetId) => {
        const nextStatus =
          action === 'disable' ? 'disabled' : action === 'deprecate' ? 'deprecated' : 'verified';
        liveStatus = nextStatus;
        return {
          status: 'ok',
          asset: makeAsset({ id: assetId, title: 'Live Feed Asset', verification_status: nextStatus }),
          lifecycle_status: nextStatus,
          cache_purged: false,
        };
      });

    const { rerender } = render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Catalog \(1\)/ })).toBeInTheDocument();
    });

    // Toggle Show inactive -> passes include_inactive: true and displays disabled/deprecated badges
    fireEvent.click(screen.getByRole('button', { name: 'Show inactive' }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith({
        q: undefined,
        kind: undefined,
        exclude_skills: true,
        include_inactive: true,
        limit: 100,
      });
      expect(screen.getByRole('button', { name: /Catalog \(3\)/ })).toBeInTheDocument();
    });

    // Bump refreshTick -> `includeInactive` MUST survive SSE revalidation!
    rerender(<AssetsSqlView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Showing inactive' })).toHaveAttribute(
        'aria-pressed',
        'true'
      );
    });

    // Disable -> Enable -> Deprecate -> Enable transitions in Asset Identity Header
    fireEvent.click(screen.getByRole('button', { name: 'Disable' }));
    await waitFor(() => {
      expect(lifecycleSpy).toHaveBeenCalledWith('disable', 'ast_live');
      expect(screen.getByRole('button', { name: 'Enable' })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Enable' }));
    await waitFor(() => {
      expect(lifecycleSpy).toHaveBeenCalledWith('enable', 'ast_live');
      expect(screen.getByRole('button', { name: 'Deprecate' })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Deprecate' }));
    await waitFor(() => {
      expect(lifecycleSpy).toHaveBeenCalledWith('deprecate', 'ast_live');
      expect(screen.getByRole('button', { name: 'Enable' })).toBeInTheDocument();
    });

    // Toggle Show inactive off
    fireEvent.click(screen.getByRole('button', { name: 'Showing inactive' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Show inactive' })).toHaveAttribute(
        'aria-pressed',
        'false'
      );
    });
  });

  it('deep-links directly to initialAssetId (including assets beyond top-100 list) and falls back cleanly when truly absent', async () => {
    const a1 = makeAsset({ id: 'ast_first', uri: 'asset://local/first', title: 'First Asset' });
    const a2 = makeAsset({ id: 'ast_second', uri: 'asset://local/second', title: 'Second Asset' });
    const aOld = makeAsset({
      id: 'ast_beyond_100',
      uri: 'asset://local/older-101',
      title: 'Older Beyond-100 Asset',
    });
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [a1, a2] });
    vi.spyOn(api, 'accessAsset').mockImplementation(async (id) => {
      if (id === 'ast_missing') {
        throw new Error('404 asset not found');
      }
      const asset = id === 'ast_second' ? a2 : id === 'ast_beyond_100' ? aOld : a1;
      return {
        asset,
        local_path: null,
        linked_memories: [],
      };
    });
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({
      contentType: 'text/plain',
      text: 'deep-linked content',
    });

    const onSelectAsset = vi.fn();
    const { unmount } = render(
      <AssetsSqlView
        initialAssetId="ast_second"
        refreshTick={0}
        onSelectAsset={onSelectAsset}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(onSelectAsset).toHaveBeenCalledWith('ast_second');
      expect(screen.getByText('deep-linked content')).toBeInTheDocument();
    });
    unmount();

    // Asset outside initial top-100 list is resolved via accessAsset instead of jumping to first item
    const onSelectOlder = vi.fn();
    const { unmount: unmountOlder } = render(
      <AssetsSqlView
        initialAssetId="ast_beyond_100"
        refreshTick={0}
        onSelectAsset={onSelectOlder}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(onSelectOlder).toHaveBeenCalledWith('ast_beyond_100');
      expect(
        screen.getByRole('heading', { level: 2, name: 'Older Beyond-100 Asset' })
      ).toBeInTheDocument();
    });
    unmountOlder();

    // Stale deep-link accessAsset resolution after a newer refreshTick is ignored cleanly
    let resolveStaleDeepLink!: (v: Awaited<ReturnType<typeof api.accessAsset>>) => void;
    vi.spyOn(api, 'accessAsset')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveStaleDeepLink = res;
          })
      )
      .mockResolvedValue({
        asset: aOld,
        local_path: null,
        linked_memories: [],
      });
    const onSelectRace = vi.fn();
    const { rerender: rerenderRace, unmount: unmountRace } = render(
      <AssetsSqlView
        initialAssetId="ast_beyond_100"
        refreshTick={0}
        onSelectAsset={onSelectRace}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(resolveStaleDeepLink).toBeDefined();
    });
    rerenderRace(
      <AssetsSqlView
        initialAssetId="ast_beyond_100"
        refreshTick={1}
        onSelectAsset={onSelectRace}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(onSelectRace).toHaveBeenCalledWith('ast_beyond_100');
    });
    resolveStaleDeepLink({ asset: a2, local_path: null, linked_memories: [] });
    await Promise.resolve();
    expect(
      screen.getByRole('heading', { level: 2, name: 'Older Beyond-100 Asset' })
    ).toBeInTheDocument();
    unmountRace();

    // Truly missing initialAssetId falls back cleanly to first asset
    vi.spyOn(api, 'accessAsset').mockImplementation(async (id) => {
      if (id === 'ast_missing') throw new Error('404 asset not found');
      return { asset: a1, local_path: null, linked_memories: [] };
    });
    const onSelectFallback = vi.fn();
    render(
      <AssetsSqlView
        initialAssetId="ast_missing"
        refreshTick={0}
        onSelectAsset={onSelectFallback}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(onSelectFallback).toHaveBeenCalledWith('ast_first');
    });
  });

  it('reconciles selectedAsset metadata and preview on SSE refreshTick while preserving Data Card draft and dropping stale fetches', async () => {
    const a1v1 = makeAsset({
      id: 'ast_live_1',
      uri: 'asset://local/live-1',
      title: 'Live Asset v1',
      description: 'Original description',
      revision: 'rev-1',
      updated_at: '2026-02-05T01:00:00Z',
    });
    const a1v2 = makeAsset({
      id: 'ast_live_1',
      uri: 'asset://local/live-1',
      title: 'Live Asset v2',
      description: 'Updated via CLI',
      revision: 'rev-2',
      updated_at: '2026-02-05T02:00:00Z',
    });
    const a2 = makeAsset({
      id: 'ast_live_2',
      uri: 'asset://local/live-2',
      title: 'Second Live Asset',
      revision: 'rev-a2',
      updated_at: '2026-02-05T01:30:00Z',
    });

    const listSpy = vi
      .spyOn(api, 'listAssets')
      .mockResolvedValueOnce({ assets: [a1v1, a2] })
      .mockResolvedValueOnce({ assets: [a1v2, a2] })
      .mockResolvedValueOnce({ assets: [a2] });

    let resolveStaleAcc!: (v: Awaited<ReturnType<typeof api.accessAsset>>) => void;
    let rejectStaleAcc!: (e: unknown) => void;
    let resolveStalePreview!: (v: { text: string; contentType: string }) => void;
    let rejectStalePreview!: (e: unknown) => void;

    const accessSpy = vi
      .spyOn(api, 'accessAsset')
      .mockResolvedValueOnce({ asset: a1v1, local_path: null, linked_memories: [] })
      .mockResolvedValueOnce({
        asset: a1v2,
        local_path: null,
        linked_memories: [{ key: 'mem.updated', title: 'Updated', description: '' }],
      })
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveStaleAcc = res;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise((_, rej) => {
            rejectStaleAcc = rej;
          })
      )
      .mockResolvedValue({ asset: a2, local_path: null, linked_memories: [] });

    const textSpy = vi
      .spyOn(api, 'fetchAssetText')
      .mockResolvedValueOnce({ text: 'preview-v1', contentType: 'text/plain' })
      .mockResolvedValueOnce({ text: 'preview-v2', contentType: 'text/plain' })
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveStalePreview = res;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise((_, rej) => {
            rejectStalePreview = rej;
          })
      )
      .mockResolvedValue({ text: 'preview-a2-final', contentType: 'text/plain' });

    const { rerender } = render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText('preview-v1')).toBeInTheDocument();
    });

    // Open Data Card editor with unsaved draft, then receive SSE bump updating asset revision -> metadata & preview refresh while draft survives!
    fireEvent.click(screen.getByRole('button', { name: /Edit Data Card/i }));
    const titleInput = screen.getByDisplayValue('Live Asset v1');
    fireEvent.change(titleInput, { target: { value: 'Unsaved Card Draft' } });

    rerender(<AssetsSqlView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('preview-v2')).toBeInTheDocument();
      expect(screen.getAllByText('Live Asset v2').length).toBeGreaterThanOrEqual(1);
    });
    expect(screen.getByDisplayValue('Unsaved Card Draft')).toBeInTheDocument();

    // Cancel editor, switch rapidly to exercise stale accessAsset resolve/reject guards
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.click(screen.getByRole('button', { name: /Second Live Asset/ }));
    fireEvent.click(screen.getByRole('button', { name: /Live Asset v2/ }));
    // Switch again so both pending accessAsset calls are stale, and this 5th call resolves accessAsset -> queues stale fetchAssetText #3!
    fireEvent.click(screen.getByRole('button', { name: /Second Live Asset/ }));
    resolveStaleAcc({
      asset: a2,
      local_path: null,
      linked_memories: [{ key: 'stale.mem', title: 'Stale', description: '' }],
    });
    rejectStaleAcc(new Error('stale acc fail'));
    await waitFor(() => {
      expect(textSpy).toHaveBeenCalledTimes(3);
    });
    // Switch again so fetchAssetText #3 is stale and #4 queues rejectStalePreview
    fireEvent.click(screen.getByRole('button', { name: /Live Asset v2/ }));
    await waitFor(() => {
      expect(textSpy).toHaveBeenCalledTimes(4);
    });
    // Final switch resolves preview-a2-final while #3 resolves and #4 rejects out-of-order!
    fireEvent.click(screen.getByRole('button', { name: /Second Live Asset/ }));
    await waitFor(() => {
      expect(screen.getByText('preview-a2-final')).toBeInTheDocument();
    });
    resolveStalePreview({ text: 'STALE PREVIEW', contentType: 'text/plain' });
    rejectStalePreview(new Error('STALE PREVIEW ERR'));
    await Promise.resolve();
    expect(screen.queryByText('STALE PREVIEW')).not.toBeInTheDocument();
    expect(screen.queryByText('STALE PREVIEW ERR')).not.toBeInTheDocument();

    // SSE list refresh when selected asset is absent from filtered list safely preserves current selection
    rerender(<AssetsSqlView refreshTick={2} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(3);
    });
    expect(accessSpy).toHaveBeenCalled();
  });

  it('ignores out-of-order stale listAssets responses under concurrent SSE refreshTick updates', async () => {
    const staleAsset = makeAsset({
      id: 'ast_race_1',
      title: 'Stale Race Asset Title',
      description: 'Older response resolving late',
      revision: 'rev-1',
    });
    const freshAsset = makeAsset({
      id: 'ast_race_1',
      title: 'Fresh SSE Asset Title',
      description: 'Newer response winning race',
      revision: 'rev-2',
    });

    let resolveStaleList!: (v: Awaited<ReturnType<typeof api.listAssets>>) => void;
    vi.spyOn(api, 'listAssets')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveStaleList = res;
          })
      )
      .mockResolvedValueOnce({
        assets: [freshAsset],
        linked_memories_by_uri: {},
        health_by_id: {},
        pending_candidates_count: 0,
      });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });
    vi.spyOn(api, 'accessAsset').mockResolvedValue({
      asset: freshAsset,
      local_path: null,
      linked_memories: [],
    });
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({
      text: 'fresh-race-preview',
      contentType: 'text/plain',
    });

    const { rerender } = render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    // SSE refresh fires while initial listAssets request is still in-flight
    rerender(<AssetsSqlView refreshTick={1} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByRole('heading', { level: 2, name: 'Fresh SSE Asset Title' })).toBeInTheDocument();
    });

    // Late resolution of the initial stale request must not overwrite newer SSE state
    resolveStaleList({
      assets: [staleAsset],
      linked_memories_by_uri: {},
      health_by_id: {},
      pending_candidates_count: 0,
    });
    await Promise.resolve();
    await Promise.resolve();

    expect(screen.getByRole('heading', { level: 2, name: 'Fresh SSE Asset Title' })).toBeInTheDocument();
    expect(screen.queryByText('Stale Race Asset Title')).not.toBeInTheDocument();
  });

  it('ignores out-of-order stale browse objects, subpath preview, and SQL studio responses', async () => {
    const dirAsset = makeAsset({
      id: 'ast_dir_race',
      uri: 'dataset://fs/race-dir',
      title: 'Race Dir One',
      kind: 'external_prefix',
      mime_type: 'inode/directory',
      mount_name: 'local_fs',
      source_url: 'file:///tmp/race-dir',
      remote_prefix: '/tmp/race-dir',
      descriptor: {
        ...makeAsset().descriptor,
        granularity: 'collection',
        virtual_path: 'Race/Dir',
      },
    });
    const dirAsset2 = makeAsset({
      id: 'ast_dir_race_2',
      uri: 'dataset://fs/race-dir-2',
      title: 'Race Dir Two',
      kind: 'external_prefix',
      mime_type: 'inode/directory',
      mount_name: 'local_fs',
      source_url: 'file:///tmp/race-dir-2',
      remote_prefix: '/tmp/race-dir-2',
      descriptor: {
        ...makeAsset().descriptor,
        granularity: 'collection',
        virtual_path: 'Race/Dir',
      },
    });
    vi.spyOn(api, 'listAssets').mockResolvedValue({
      assets: [dirAsset, dirAsset2],
      linked_memories_by_uri: {},
      health_by_id: {},
      pending_candidates_count: 0,
    });
    vi.spyOn(api, 'accessAsset').mockImplementation(async (id) => ({
      asset: id === dirAsset2.id ? dirAsset2 : dirAsset,
      local_path: id === dirAsset2.id ? '/tmp/race-dir-2' : '/tmp/race-dir',
      linked_memories: [],
    }));

    let resolveObj1!: (v: { asset_id: string; uri: string; count: number; objects: { path: string; is_dir: boolean; byte_size: number; etag: string }[] }) => void;
    let rejectObj2!: (e: Error) => void;
    vi.spyOn(api, 'listAssetObjects')
      .mockImplementationOnce(() => new Promise((res) => { resolveObj1 = res; }))
      .mockImplementationOnce(() => new Promise((_, rej) => { rejectObj2 = rej; }))
      .mockResolvedValueOnce({
        asset_id: dirAsset.id,
        uri: dirAsset.uri,
        count: 1,
        objects: [{ path: 'fresh_file.txt', is_dir: false, byte_size: 10, etag: 'e1' }],
      });

    let resolvePrev1!: (v: { text: string; contentType: string }) => void;
    let rejectPrev2!: (e: Error) => void;
    vi.spyOn(api, 'fetchAssetText')
      .mockImplementationOnce(() => new Promise((res) => { resolvePrev1 = res; }))
      .mockImplementationOnce(() => new Promise((_, rej) => { rejectPrev2 = rej; }))
      .mockResolvedValueOnce({ text: 'Fresh Subpath Content', contentType: 'text/plain' });

    let resolveTables1!: (v: Awaited<ReturnType<typeof api.listTables>>) => void;
    vi.spyOn(api, 'listTables')
      .mockImplementationOnce(() => new Promise((res) => { resolveTables1 = res; }))
      .mockResolvedValueOnce({
        tables: [{ name: 'fresh_sql_tbl', row_count: 1, columns: [{ name: 'id', col_type: 'INTEGER' }] }],
      });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });

    const { rerender } = render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole('button', { name: 'Browse Files' })).toBeInTheDocument());

    // Overlapping Browse Files calls across asset switches: 1st resolves stale, 2nd rejects stale, 3rd wins
    fireEvent.click(screen.getByRole('button', { name: 'Browse Files' }));
    fireEvent.click(screen.getByRole('button', { name: /Race Dir Two/ }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Browse Files' })).not.toBeDisabled());
    fireEvent.click(screen.getByRole('button', { name: 'Browse Files' }));
    fireEvent.click(screen.getByRole('button', { name: /Race Dir One/ }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Browse Files' })).not.toBeDisabled());
    fireEvent.click(screen.getByRole('button', { name: 'Browse Files' }));
    await waitFor(() => expect(screen.getByText(/fresh_file\.txt/)).toBeInTheDocument());
    resolveObj1({
      asset_id: dirAsset.id,
      uri: dirAsset.uri,
      count: 1,
      objects: [{ path: 'stale_file.txt', is_dir: false, byte_size: 5, etag: 'e0' }],
    });
    rejectObj2(new Error('stale list err'));
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.queryByText(/stale_file\.txt/)).not.toBeInTheDocument();
    expect(screen.queryByText('stale list err')).not.toBeInTheDocument();

    // Overlapping subpath preview calls: 1st resolves stale, 2nd rejects stale, 3rd wins
    const fileBtn = screen.getByRole('button', { name: /fresh_file\.txt/ });
    fireEvent.click(fileBtn);
    fireEvent.click(fileBtn);
    fireEvent.click(fileBtn);
    await waitFor(() => expect(screen.getByText('Fresh Subpath Content')).toBeInTheDocument());
    resolvePrev1({ text: 'Stale Subpath Content', contentType: 'text/plain' });
    rejectPrev2(new Error('stale preview err'));
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.queryByText('Stale Subpath Content')).not.toBeInTheDocument();
    expect(screen.queryByText('stale preview err')).not.toBeInTheDocument();

    // Overlapping SQL Studio loads: 1st resolves stale after SSE refresh
    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/i }));
    rerender(<AssetsSqlView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByText('fresh_sql_tbl')).toBeInTheDocument());
    resolveTables1({
      tables: [{ name: 'stale_sql_tbl', row_count: 1, columns: [{ name: 'id', col_type: 'INTEGER' }] }],
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.queryByText('stale_sql_tbl')).not.toBeInTheDocument();
  });
});
