import { useState } from 'react';
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { AssetsSqlView } from '../AssetsSqlView';
import { api, ApiError } from '../../lib/api';
import { makeAsset } from '../../test/dataViews/assetsFixtures';

describe('AssetsSqlView (Lifecycle, Deep-Links, SSE Reconciliation & Async Races)', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });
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

    // Transient 503 during deep-link MUST surface an error instead of silently selecting ast_first
    vi.spyOn(api, 'accessAsset').mockImplementation(async (id) => {
      if (id === 'ast_503') throw new ApiError(503, 'service unavailable');
      return { asset: a1, local_path: null, linked_memories: [] };
    });
    const onSelect503 = vi.fn();
    const { unmount: unmount503 } = render(
      <AssetsSqlView
        initialAssetId="ast_503"
        refreshTick={0}
        onSelectAsset={onSelect503}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText(/service unavailable/i)).toBeInTheDocument();
    });
    expect(onSelect503).not.toHaveBeenCalled();
    unmount503();

    // Truly missing initialAssetId (404) falls back cleanly to first asset
    vi.spyOn(api, 'accessAsset').mockImplementation(async (id) => {
      if (id === 'ast_missing') throw new ApiError(404, 'asset not found');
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

    let resolveCatalog1!: (v: Awaited<ReturnType<typeof api.queryCatalog>>) => void;
    vi.spyOn(api, 'queryCatalog')
      .mockImplementationOnce(() => new Promise((res) => { resolveCatalog1 = res; }))
      .mockResolvedValueOnce({
        catalog: [{
          table_name: 'fresh_sql_tbl',
          title: 'fresh_sql_tbl',
          format: 'parquet',
          source_kind: 'managed_blob',
          asset_id: 'ast_fresh',
          asset_uri: 'data://shared/demo/fresh_sql_tbl',
          source_url: '',
          sample_sql: 'SELECT * FROM fresh_sql_tbl LIMIT 50',
        }],
      });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });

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
    resolveCatalog1({
      catalog: [{
        table_name: 'stale_sql_tbl',
        title: 'stale_sql_tbl',
        format: 'parquet',
        source_kind: 'managed_blob',
        asset_id: 'ast_stale',
        asset_uri: 'data://shared/demo/stale_sql_tbl',
        source_url: '',
        sample_sql: 'SELECT * FROM stale_sql_tbl LIMIT 50',
      }],
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.queryByText('stale_sql_tbl')).not.toBeInTheDocument();
  });

  it('preserves a deliberate SQL draft typed while catalog refresh is in flight', async () => {
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    let resolveCatalog!: (v: Awaited<ReturnType<typeof api.queryCatalog>>) => void;
    vi.spyOn(api, 'queryCatalog').mockImplementationOnce(
      () => new Promise((res) => { resolveCatalog = res; })
    );
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/i }));

    const sqlInput = document.querySelector('textarea') as HTMLTextAreaElement;
    const customQuery = 'SELECT service, COUNT(*) FROM service_metrics GROUP BY service';
    fireEvent.change(sqlInput, { target: { value: customQuery } });

    resolveCatalog({
      catalog: [{
        table_name: 'service_metrics',
        title: 'service_metrics',
        format: 'parquet',
        source_kind: 'managed_blob',
        asset_id: 'ast_svc',
        asset_uri: 'data://shared/demo/service_metrics',
        source_url: '',
        sample_sql: 'SELECT * FROM service_metrics LIMIT 50',
      }],
    });
    await waitFor(() => expect(screen.getByText('service_metrics')).toBeInTheDocument());
    expect(sqlInput.value).toBe(customQuery);
  });

  it('ignores late refresh, move, lifecycle, and Data Card completions after switching selection and preserves newer folder rename drafts (P1-08)', async () => {
    const assetA = makeAsset({
      id: 'ast_race_a',
      uri: 'dataset://ops/race-a',
      title: 'Race Asset A',
      source_url: 'file:///demo/race-a.csv',
      descriptor: {
        granularity: 'artifact',
        catalog_status: 'described',
        virtual_path: 'Alpha',
        when_to_use: '',
        not_for: '',
        aliases: [],
        entities: [],
        access_recipe: '',
        coverage: '',
      },
    });
    const assetB = makeAsset({
      id: 'ast_race_b',
      uri: 'dataset://ops/race-b',
      title: 'Race Asset B',
      source_url: 'file:///demo/race-b.csv',
      descriptor: {
        granularity: 'artifact',
        catalog_status: 'described',
        virtual_path: 'Beta',
        when_to_use: '',
        not_for: '',
        aliases: [],
        entities: [],
        access_recipe: '',
        coverage: '',
      },
    });
    const assetARefreshed = { ...assetA, title: 'Race Asset A Refreshed', revision: 'rev-a-2' };
    const assetADisabled = { ...assetA, verification_status: 'disabled', revision: 'rev-a-3' };
    let currentCatalog = [assetA, assetB];

    vi.spyOn(api, 'listAssets').mockImplementation(async () => ({ assets: currentCatalog }));
    vi.spyOn(api, 'accessAsset').mockImplementation(async (id) => ({
      asset: currentCatalog.find((a) => a.id === id) ?? assetB,
      local_path: null,
      linked_memories: [],
    }));
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({ text: 'ok', contentType: 'text/plain' });

    let resolveRefresh!: (v: Awaited<ReturnType<typeof api.refreshAsset>>) => void;
    vi.spyOn(api, 'refreshAsset').mockImplementationOnce(
      () => new Promise((res) => { resolveRefresh = res; })
    );
    let resolveMove!: (v: Awaited<ReturnType<typeof api.classifyAssets>>) => void;
    let resolveRename!: (v: Awaited<ReturnType<typeof api.classifyAssets>>) => void;
    vi.spyOn(api, 'classifyAssets')
      .mockImplementationOnce(() => new Promise((res) => { resolveMove = res; }))
      .mockImplementationOnce(() => new Promise((res) => { resolveRename = res; }));
    let resolveLifecycle!: (v: Awaited<ReturnType<typeof api.setAssetLifecycle>>) => void;
    vi.spyOn(api, 'setAssetLifecycle').mockImplementationOnce(
      () => new Promise((res) => { resolveLifecycle = res; })
    );
    let resolveDescribe!: (v: Awaited<ReturnType<typeof api.describeAsset>>) => void;
    vi.spyOn(api, 'describeAsset').mockImplementationOnce(
      () => new Promise((res) => { resolveDescribe = res; })
    );

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByRole('heading', { level: 2, name: 'Race Asset A' })).toBeInTheDocument();
    });

    // 1. Delayed Refresh on A after user switches to B MUST keep B selected & update A in catalog.
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
    fireEvent.click(screen.getByRole('button', { name: /Race Asset B/ }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { level: 2, name: 'Race Asset B' })).toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: 'Refresh' })).not.toBeDisabled();
    currentCatalog = [assetARefreshed, assetB];
    resolveRefresh({ status: 'ok', asset: assetARefreshed, refreshed: true });
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Race Asset A Refreshed/ })).toBeInTheDocument();
    });
    expect(screen.getByRole('heading', { level: 2, name: 'Race Asset B' })).toBeInTheDocument();

    // 2. Delayed Move Folder on A after switching back to B MUST keep B selected.
    fireEvent.click(screen.getByRole('button', { name: /Race Asset A Refreshed/ }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { level: 2, name: 'Race Asset A Refreshed' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Move Folder' }));
    fireEvent.change(screen.getByLabelText('Move virtual folder path'), { target: { value: 'Gamma' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save Move' }));
    fireEvent.click(screen.getByRole('button', { name: /Race Asset B/ }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { level: 2, name: 'Race Asset B' })).toBeInTheDocument();
    });
    resolveMove({ status: 'ok', updated_count: 1, updated_ids: [assetA.id] });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByRole('heading', { level: 2, name: 'Race Asset B' })).toBeInTheDocument();

    // 3. Delayed Lifecycle Disable on A after switching to B MUST keep B selected.
    fireEvent.click(screen.getByRole('button', { name: /Race Asset A Refreshed/ }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { level: 2, name: 'Race Asset A Refreshed' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Disable' }));
    fireEvent.click(screen.getByRole('button', { name: /Race Asset B/ }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { level: 2, name: 'Race Asset B' })).toBeInTheDocument();
    });
    currentCatalog = [assetADisabled, assetB];
    resolveLifecycle({ status: 'ok', asset: assetADisabled, lifecycle_status: 'disabled', cache_purged: false });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByRole('heading', { level: 2, name: 'Race Asset B' })).toBeInTheDocument();

    // 4. Delayed Data Card Save on A after switching to B MUST keep B selected.
    fireEvent.click(screen.getByRole('button', { name: /Race Asset A/ }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { level: 2, name: 'Race Asset A' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Edit Data Card' }));
    fireEvent.click(screen.getByRole('button', { name: 'Save Data Card' }));
    fireEvent.click(screen.getByRole('button', { name: /Race Asset B/ }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { level: 2, name: 'Race Asset B' })).toBeInTheDocument();
    });
    resolveDescribe({ status: 'ok', asset: { ...assetA, title: 'Race Asset A CardSaved' }, linked_memories: [] });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByRole('heading', { level: 2, name: 'Race Asset B' })).toBeInTheDocument();

    // 5. Delayed Folder Rename completion MUST NOT wipe a newer rename draft typed while in flight.
    fireEvent.click(screen.getByTitle('Rename virtual folder Alpha'));
    const renameInput = screen.getByLabelText('New virtual folder path') as HTMLInputElement;
    fireEvent.change(renameInput, { target: { value: 'AlphaOld' } });
    fireEvent.click(screen.getByRole('button', { name: 'Rename' }));
    fireEvent.change(renameInput, { target: { value: 'AlphaNewerDraft' } });
    resolveRename({ status: 'ok', updated_count: 1, updated_ids: [assetA.id] });
    await Promise.resolve();
    await Promise.resolve();
    expect((screen.getByLabelText('New virtual folder path') as HTMLInputElement).value).toBe(
      'AlphaNewerDraft'
    );
  });

  it('preserves routed selection, URL assetId, live search filter, and closed candidates drawer across delayed refreshes and dismisses (P1-08)', async () => {
    const assetA = makeAsset({
      id: 'ast_nav_a',
      uri: 'dataset://ops/nav-a',
      title: 'Routed Asset A',
      source_url: 'file:///demo/nav-a.csv',
    });
    const assetB = makeAsset({
      id: 'ast_nav_b',
      uri: 'dataset://ops/nav-b',
      title: 'Routed Asset B Metrics',
      source_url: 'file:///demo/nav-b.csv',
    });
    const assetARefreshed = { ...assetA, title: 'Routed Asset A Refreshed', revision: 'rev-nav-a2' };
    let currentCatalog = [assetA, assetB];

    const listSpy = vi.spyOn(api, 'listAssets').mockImplementation(async (params) => {
      const q = (params?.q ?? '').toLowerCase();
      return {
        assets: q
          ? currentCatalog.filter((a) => a.title.toLowerCase().includes(q))
          : currentCatalog,
        pending_candidates_count: 1,
      };
    });
    vi.spyOn(api, 'accessAsset').mockImplementation(async (id) => ({
      asset: currentCatalog.find((a) => a.id === id) ?? assetB,
      local_path: null,
      linked_memories: [],
    }));
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({ text: 'ok', contentType: 'text/plain' });

    let resolveRefresh1!: (v: Awaited<ReturnType<typeof api.refreshAsset>>) => void;
    let resolveRefresh2!: (v: Awaited<ReturnType<typeof api.refreshAsset>>) => void;
    vi.spyOn(api, 'refreshAsset')
      .mockImplementationOnce(() => new Promise((res) => { resolveRefresh1 = res; }))
      .mockImplementationOnce(() => new Promise((res) => { resolveRefresh2 = res; }));

    vi.spyOn(api, 'listAssetCandidates').mockResolvedValue({
      candidates: [
        {
          path: '/demo/cand.csv',
          suggested_virtual_path: 'Metrics',
          kind_hint: 'csv',
          ext: 'csv',
          byte_size: 42,
          seen_count: 1,
          status: 'pending',
          session_id: 'ses_1',
          cwd: '/demo',
          last_seen_at: '2026-02-12T10:00:00Z',
          first_seen_at: '2026-02-12T10:00:00Z',
        },
      ],
      total: 1,
      existing_folders: [],
    });
    let resolveDismiss!: (v: Awaited<ReturnType<typeof api.dismissAssetCandidate>>) => void;
    vi.spyOn(api, 'dismissAssetCandidate').mockImplementationOnce(
      () => new Promise((res) => { resolveDismiss = res; })
    );

    // Mirror production navigation wiring from MainTabContent.tsx: onSelectAsset feeds back into initialAssetId!
    function RoutedHarness() {
      const [urlAssetId, setUrlAssetId] = useState<string | null>(null);
      return (
        <>
          <div data-testid="url-asset-id">{urlAssetId ?? 'none'}</div>
          <AssetsSqlView
            initialAssetId={urlAssetId}
            onSelectAsset={setUrlAssetId}
            refreshTick={0}
            onOpenMemory={vi.fn()}
          />
        </>
      );
    }

    render(<RoutedHarness />);
    await waitFor(() => {
      expect(screen.getByRole('heading', { level: 2, name: 'Routed Asset A' })).toBeInTheDocument();
      expect(screen.getByTestId('url-asset-id')).toHaveTextContent('ast_nav_a');
    });

    // 1. P1-08 routed race: start refresh on A, switch to B (updating URL), then complete refresh A.
    //    BOTH selected asset AND URL must stay on B (never snap back to A)!
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
    fireEvent.click(screen.getByRole('button', { name: /Routed Asset B Metrics/ }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { level: 2, name: 'Routed Asset B Metrics' })).toBeInTheDocument();
      expect(screen.getByTestId('url-asset-id')).toHaveTextContent('ast_nav_b');
    });
    currentCatalog = [assetARefreshed, assetB];
    resolveRefresh1({ status: 'ok', asset: assetARefreshed, refreshed: true });
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Routed Asset A Refreshed/ })).toBeInTheDocument();
    });
    expect(screen.getByRole('heading', { level: 2, name: 'Routed Asset B Metrics' })).toBeInTheDocument();
    expect(screen.getByTestId('url-asset-id')).toHaveTextContent('ast_nav_b');

    // 2. P1-08 filter race: start refresh while unfiltered, type "metrics", then complete refresh.
    //    Post-refresh reload MUST read live filter "metrics" instead of clobbering with unfiltered list!
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
    const searchInput = screen.getByPlaceholderText(/Search assets/i);
    fireEvent.change(searchInput, { target: { value: 'metrics' } });
    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith(expect.objectContaining({ q: 'metrics' }));
    });
    listSpy.mockClear();
    resolveRefresh2({ status: 'ok', asset: assetB, refreshed: true });
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(expect.objectContaining({ q: 'metrics' }));
    });
    expect(listSpy).not.toHaveBeenCalledWith(expect.objectContaining({ q: undefined }));
    expect(screen.queryByRole('button', { name: /Routed Asset A Refreshed/ })).not.toBeInTheDocument();
    expect(screen.getByRole('heading', { level: 2, name: 'Routed Asset B Metrics' })).toBeInTheDocument();

    // 3. Candidates drawer race: close drawer while dismiss is in flight -> MUST NOT reopen on resolve!
    fireEvent.click(screen.getByRole('button', { name: /Candidates 1/i }));
    await waitFor(() => {
      expect(screen.getByText('/demo/cand.csv')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    fireEvent.click(screen.getByRole('button', { name: 'Close candidates' }));
    await waitFor(() => {
      expect(screen.queryByText('/demo/cand.csv')).not.toBeInTheDocument();
    });
    resolveDismiss({ status: 'ok', dismissed: true });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.queryByText('/demo/cand.csv')).not.toBeInTheDocument();
  });

  it('guards delayed deep-link resolution after user clicks another asset and preserves switched group filter on folder rename (P1-08)', async () => {
    const assetA = makeAsset({
      id: 'ast_dl_a',
      uri: 'dataset://ops/dl-a',
      title: 'DeepLink Asset A',
      source_url: 'file:///demo/dl-a.csv',
      descriptor: {
        granularity: 'artifact',
        catalog_status: 'described',
        virtual_path: 'Alpha',
        when_to_use: '',
        not_for: '',
        aliases: [],
        entities: [],
        access_recipe: '',
        coverage: '',
      },
    });
    const assetB = makeAsset({
      id: 'ast_dl_b',
      uri: 'dataset://ops/dl-b',
      title: 'Catalog Asset B',
      source_url: 'file:///demo/dl-b.csv',
      descriptor: {
        granularity: 'artifact',
        catalog_status: 'described',
        virtual_path: 'Beta',
        when_to_use: '',
        not_for: '',
        aliases: [],
        entities: [],
        access_recipe: '',
        coverage: '',
      },
    });

    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [assetB] });
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({ text: 'ok', contentType: 'text/plain' });

    let resolveDeepLinkA!: (v: Awaited<ReturnType<typeof api.accessAsset>>) => void;
    vi.spyOn(api, 'accessAsset').mockImplementation((id) => {
      if (id === 'ast_dl_a') {
        return new Promise((res) => { resolveDeepLinkA = res; });
      }
      return Promise.resolve({ asset: assetB, local_path: null, linked_memories: [] });
    });
    let resolveRename!: (v: Awaited<ReturnType<typeof api.classifyAssets>>) => void;
    vi.spyOn(api, 'classifyAssets').mockImplementationOnce(
      () => new Promise((res) => { resolveRename = res; })
    );

    function DeepLinkHarness() {
      const [urlAssetId, setUrlAssetId] = useState<string | null>('ast_dl_a');
      return (
        <>
          <div data-testid="dl-url-id">{urlAssetId ?? 'none'}</div>
          <AssetsSqlView
            initialAssetId={urlAssetId}
            onSelectAsset={setUrlAssetId}
            refreshTick={0}
            onOpenMemory={vi.fn()}
          />
        </>
      );
    }

    render(<DeepLinkHarness />);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Catalog Asset B/ })).toBeInTheDocument();
    });

    // User clicks B BEFORE delayed deep-link fetch for A resolves -> A must NOT revert selection or URL!
    fireEvent.click(screen.getByRole('button', { name: /Catalog Asset B/ }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { level: 2, name: 'Catalog Asset B' })).toBeInTheDocument();
      expect(screen.getByTestId('dl-url-id')).toHaveTextContent('ast_dl_b');
    });
    resolveDeepLinkA({ asset: assetA, local_path: null, linked_memories: [] });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByRole('heading', { level: 2, name: 'Catalog Asset B' })).toBeInTheDocument();
    expect(screen.getByTestId('dl-url-id')).toHaveTextContent('ast_dl_b');

    // Delayed folder rename of Alpha while user selects group filter Beta -> Beta filter MUST stay active!
    vi.spyOn(api, 'refreshAsset').mockResolvedValue({ status: 'ok', asset: assetB, refreshed: true });
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [assetA, assetB] });
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
    await waitFor(() => {
      expect(screen.getByTitle('Rename virtual folder Alpha')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTitle('Rename virtual folder Alpha'));
    fireEvent.change(screen.getByLabelText('New virtual folder path'), { target: { value: 'Alpha2' } });
    fireEvent.click(screen.getByRole('button', { name: 'Rename' }));
    fireEvent.click(screen.getByTitle('Filter main view to Beta'));
    await waitFor(() => {
      expect(screen.getByText(/Folder: Beta/)).toBeInTheDocument();
    });
    resolveRename({ status: 'ok', updated_count: 1, updated_ids: [assetA.id] });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByText(/Folder: Beta/)).toBeInTheDocument();
  });

  it('clears prior chart rows while switching between ui_spec chart recipes so Chart B never renders Chart A rows (P2-08)', async () => {
    const chartA = {
      id: 'rcp_chart_a',
      scope_id: 'personal',
      uri: 'recipe://local/chart-alpha',
      title: 'Chart Alpha Recipe',
      description: '',
      tier: 'ui_spec',
      version: 1,
      body: JSON.stringify({
        title: 'Chart Alpha Live',
        chart_type: 'bar',
        x_field: 'service',
        y_field: 'p99_ms',
        sql: "SELECT 'alpha-svc' AS service, 12 AS p99_ms",
      }),
      input_assets: [],
      output_asset: '',
      assertions: [],
      last_run_status: '',
      provenance: {},
      verification_status: 'verified',
      revision: 'rev-ca',
      updated_at: '2026-02-05T01:00:00Z',
    };
    const chartB = {
      ...chartA,
      id: 'rcp_chart_b',
      uri: 'recipe://local/chart-beta',
      title: 'Chart Beta Recipe',
      revision: 'rev-cb',
      body: JSON.stringify({
        title: 'Chart Beta Live',
        chart_type: 'bar',
        x_field: 'service',
        y_field: 'p99_ms',
        sql: "SELECT 'beta-svc' AS service, 88 AS p99_ms",
      }),
    };

    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [chartA, chartB] });
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });

    let resolveChartB!: (v: Awaited<ReturnType<typeof api.runSql>>) => void;
    vi.spyOn(api, 'runSql')
      .mockResolvedValueOnce({
        columns: ['service', 'p99_ms'],
        rows: [{ service: 'alpha-svc', p99_ms: 12 }],
        row_count: 1,
        truncated: false,
      })
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveChartB = res;
          })
      );

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /SQL & Recipes/i }));
    await waitFor(() => {
      expect(screen.getByText('Chart Alpha Recipe')).toBeInTheDocument();
    });

    // 1. Select Chart A -> resolves immediately and renders Chart Alpha with alpha-svc row
    fireEvent.click(screen.getByText('Chart Alpha Recipe'));
    await waitFor(() => {
      expect(screen.getByText('Chart Alpha Live')).toBeInTheDocument();
      expect(screen.getAllByText('alpha-svc').length).toBeGreaterThanOrEqual(1);
    });

    // 2. Select Chart B while its SQL query is still in-flight -> MUST NOT render Chart Beta over alpha-svc rows!
    fireEvent.click(screen.getByText('Chart Beta Recipe'));
    await waitFor(() => {
      expect(screen.queryAllByText('alpha-svc')).toHaveLength(0);
    });
    expect(screen.queryByText('Chart Beta Live')).not.toBeInTheDocument();

    // 3. Resolve Chart B SQL -> now renders Chart Beta with beta-svc row
    resolveChartB({
      columns: ['service', 'p99_ms'],
      rows: [{ service: 'beta-svc', p99_ms: 88 }],
      row_count: 1,
      truncated: false,
    });
    await waitFor(() => {
      expect(screen.getByText('Chart Beta Live')).toBeInTheDocument();
      expect(screen.getAllByText('beta-svc').length).toBeGreaterThanOrEqual(1);
    });
  });
});
