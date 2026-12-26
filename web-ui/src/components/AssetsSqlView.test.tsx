import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import {
  AssetsSqlView,
  effectiveVirtualPath,
  normalizeVirtualPath,
} from './AssetsSqlView';
import { api } from '../lib/api';
import type { AssetRecord } from '../types';
import { makeAsset, makeRecipe } from '../test/dataViews/assetsFixtures';

describe('AssetsSqlView (Virtual Tree, Multi-Lens, Data Card & Path Normalization)', () => {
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
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });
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
      expected_revision: 'rev-1',
    });
    expect(screen.getByText(/Governing Memories Auto-Attached \(1\)/)).toBeInTheDocument();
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
});
