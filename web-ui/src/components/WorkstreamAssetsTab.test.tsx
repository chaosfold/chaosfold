import { describe, it, expect, vi, beforeEach } from 'vitest';
import { act, render, screen, fireEvent, waitFor } from '@testing-library/react';
import {
  WorkstreamAssetsTab,
  isCollectionAsset,
  parseAssetBinaryPreview,
  parseAssetTablePreview,
} from './WorkstreamAssetsTab';
import { api } from '../lib/api';
import type { AssetRecord, WorkstreamLinkedAsset } from '../types';

function makeAsset(overrides: Partial<AssetRecord> = {}): AssetRecord {
  return {
    id: 'ast_1',
    scope_id: 'personal',
    uri: 'data://ws/alpha/scores',
    title: 'Alpha Scores',
    description: 'Model evaluation scores',
    kind: 'structured_dataset',
    storage_mode: 'managed',
    source_url: '',
    mount_name: 'local',
    remote_prefix: 'scores.parquet',
    local_blob_sha256: 'abc',
    mime_type: 'application/vnd.apache.parquet',
    byte_size: 4096,
    object_count: 1,
    etag: 'e1',
    schema: null,
    descriptor: {
      granularity: 'artifact',
      catalog_status: 'described',
      virtual_path: 'Telemetry/Metrics',
      when_to_use: 'Compare experiment metrics',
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
    revision: 'rev_1',
    created_at: '2026-01-27T00:00:00Z',
    updated_at: '2026-02-01T00:00:00Z',
    ...overrides,
  };
}

function makeLinkedItem(overrides: Partial<WorkstreamLinkedAsset> = {}): WorkstreamLinkedAsset {
  return {
    asset: makeAsset(),
    health: { status: 'ready', detail: 'Local ready', source_device: 'local' },
    relations: ['workstream_data'],
    explicit: false,
    sql_table: 'ws_alpha__scores',
    ...overrides,
  };
}

describe('WorkstreamAssetsTab', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it('covers pure collection and preview parser helpers', () => {
    expect(isCollectionAsset(makeAsset({ kind: 'external_prefix' }))).toBe(true);
    expect(isCollectionAsset(makeAsset({ source_url: 's3://bkt/dir/' }))).toBe(true);
    expect(isCollectionAsset(makeAsset({ remote_prefix: 'dir/' }))).toBe(true);
    expect(isCollectionAsset(makeAsset())).toBe(false);

    expect(
      parseAssetTablePreview(
        JSON.stringify({
          preview_kind: 'table',
          format: 'parquet',
          total_rows: 10,
          columns: ['a'],
          rows: [{ a: 1 }],
          truncated: true,
        })
      )
    ).toEqual({
      format: 'parquet',
      total_rows: 10,
      columns: ['a'],
      rows: [{ a: 1 }],
      truncated: true,
    });
    expect(
      parseAssetTablePreview(JSON.stringify({ preview_kind: 'table', columns: ['a'], rows: [{ a: 1 }] }))
    ).toEqual({
      format: 'table',
      total_rows: 1,
      columns: ['a'],
      rows: [{ a: 1 }],
      truncated: false,
    });
    expect(parseAssetTablePreview(JSON.stringify({ preview_kind: 'other' }))).toBeNull();
    expect(parseAssetTablePreview('not-json')).toBeNull();

    expect(
      parseAssetBinaryPreview(
        JSON.stringify({ preview_kind: 'binary', mime_type: 'application/pdf', byte_size: 2048 })
      )
    ).toEqual({ mime_type: 'application/pdf', byte_size: 2048 });
    expect(parseAssetBinaryPreview(JSON.stringify({ preview_kind: 'binary' }))).toEqual({
      mime_type: 'application/octet-stream',
      byte_size: 0,
    });
    expect(parseAssetBinaryPreview(JSON.stringify({ preview_kind: 'other' }))).toBeNull();
    expect(parseAssetBinaryPreview('{bad')).toBeNull();
  });

  it('renders empty state, links catalog assets (including errors/close/empty), and unlinks explicit assets', async () => {
    const catalogItem = makeAsset({
      id: 'ast_cat',
      uri: 'dataset://s3/rollups',
      title: 'Service Rollups Catalog',
      descriptor: {
        ...makeAsset().descriptor,
        virtual_path: undefined,
      },
    });
    const listSpy = vi
      .spyOn(api, 'listAssets')
      .mockRejectedValueOnce(new Error('Catalog offline'))
      .mockRejectedValueOnce('raw load err')
      .mockResolvedValueOnce({ assets: [] })
      .mockResolvedValue({ assets: [catalogItem] });
    const manageSpy = vi
      .spyOn(api, 'manageWorkstream')
      .mockRejectedValueOnce(new Error('Bind rejected'))
      .mockRejectedValueOnce('raw bind err')
      .mockResolvedValueOnce({ workstream: {} as never })
      .mockRejectedValueOnce(new Error('Unlink failed'))
      .mockRejectedValueOnce('raw unlink err')
      .mockResolvedValueOnce({ workstream: {} as never });
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({
      contentType: 'text/plain',
      text: 'plain preview text',
    });

    const onChanged = vi.fn().mockResolvedValue(undefined);
    const { rerender } = render(
      <WorkstreamAssetsTab workstreamSlug="alpha" linkedAssets={[]} onChanged={onChanged} />
    );

    expect(
      screen.getByText(/No assets linked to this workstream yet/)
    ).toBeInTheDocument();

    // Error & non-Error when loading catalog picker
    fireEvent.click(screen.getByRole('button', { name: /Link Asset/ }));
    await waitFor(() => expect(screen.getByText('Catalog offline')).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: 'Close asset picker' }));

    fireEvent.click(screen.getByRole('button', { name: /Link Asset/ }));
    await waitFor(() => expect(screen.getByText('Failed to load asset catalog')).toBeInTheDocument());

    // Empty catalog candidates
    fireEvent.click(screen.getByRole('button', { name: /Link Asset/ }));
    await waitFor(() =>
      expect(screen.getByText('No linkable catalog assets found.')).toBeInTheDocument()
    );

    // Populated catalog picker + search filter + Bind errors + Bind success
    fireEvent.click(screen.getByRole('button', { name: /Link Asset/ }));
    await waitFor(() => expect(screen.getByText('Service Rollups Catalog')).toBeInTheDocument());
    fireEvent.change(screen.getByRole('textbox', { name: 'Search catalog assets to link' }), {
      target: { value: 'Service' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Bind Service Rollups Catalog' }));
    await waitFor(() => expect(screen.getByText('Bind rejected')).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: 'Bind Service Rollups Catalog' }));
    await waitFor(() => expect(screen.getByText('Failed to link asset')).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: 'Bind Service Rollups Catalog' }));
    await waitFor(() => expect(onChanged).toHaveBeenCalledTimes(1));
    expect(manageSpy).toHaveBeenCalledWith({
      action: 'update',
      slug: 'alpha',
      add_assets: ['dataset://s3/rollups'],
    });
    expect(listSpy).toHaveBeenCalled();

    // Rerender with explicit linked asset -> picker excludes already-explicit URI, and Unlink errors + succeeds
    const explicitItem = makeLinkedItem({
      asset: catalogItem,
      relations: ['linked'],
      explicit: true,
      sql_table: null,
    });
    rerender(
      <WorkstreamAssetsTab
        workstreamSlug="alpha"
        linkedAssets={[explicitItem]}
        onChanged={onChanged}
      />
    );
    await waitFor(() => expect(screen.getByText('plain preview text')).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: /Link Asset/ }));
    await waitFor(() =>
      expect(screen.getByText('No linkable catalog assets found.')).toBeInTheDocument()
    );
    fireEvent.click(screen.getByRole('button', { name: 'Close asset picker' }));

    fireEvent.click(screen.getByRole('button', { name: /Unlink/ }));
    await waitFor(() => expect(screen.getByText('Unlink failed')).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: /Unlink/ }));
    await waitFor(() => expect(screen.getByText('Failed to unlink asset')).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: /Unlink/ }));
    await waitFor(() => expect(onChanged).toHaveBeenCalledTimes(2));
  });

  it('renders all preview variants (table, binary, markdown, plain, collection, errors), filters, deep-links, and preserves state across SSE while resetting on workstream switch', async () => {
    const tblAsset = makeAsset({
      id: 'ast_tbl',
      uri: 'data://ws/alpha/scores',
      title: 'Scores Parquet',
      revision: 'r1',
    });
    const binAsset = makeAsset({
      id: 'ast_bin',
      uri: 'asset://local/archive.zip',
      title: 'Raw Binary Archive',
      kind: 'raw_blob',
      remote_prefix: 'archive.zip',
      description: '',
      descriptor: {
        ...makeAsset().descriptor,
        when_to_use: '',
        virtual_path: undefined,
      },
    });
    const mdAsset = makeAsset({
      id: 'ast_md',
      uri: 'asset://local/readme',
      title: 'Runbook Note',
      kind: 'raw_blob',
      remote_prefix: 'docs/runbook.md',
    });
    const colAsset = makeAsset({
      id: 'ast_col',
      uri: 'dataset://s3/events',
      title: 'Cloud Event Folder',
      kind: 'external_prefix',
      source_url: 's3://bkt/events/',
      object_count: 14,
    });
    const errAsset = makeAsset({
      id: 'ast_err',
      uri: 'asset://local/broken',
      title: 'Broken Asset',
      kind: 'raw_blob',
      remote_prefix: 'broken.txt',
    });
    const nonErrAsset = makeAsset({
      id: 'ast_nonerr',
      uri: 'asset://local/broken2',
      title: 'Broken NonError',
      kind: 'raw_blob',
      remote_prefix: 'broken2.txt',
    });
    const badJsonAsset = makeAsset({
      id: 'ast_badjson',
      uri: 'asset://local/badjson',
      title: 'Bad Table JSON',
      kind: 'raw_blob',
      remote_prefix: 'bad.json',
    });
    const badBinAsset = makeAsset({
      id: 'ast_badbin',
      uri: 'asset://local/badbin',
      title: 'Bad Binary JSON',
      kind: 'raw_blob',
      remote_prefix: 'badbin.json',
    });

    const items: WorkstreamLinkedAsset[] = [
      makeLinkedItem({
        asset: tblAsset,
        health: { status: 'ready', detail: 'ok', source_device: 'local' },
        relations: ['workstream_data', 'view_input'],
        explicit: false,
        sql_table: 'ws_alpha__scores',
      }),
      makeLinkedItem({
        asset: binAsset,
        health: { status: 'cloud_ready', detail: 'cloud', source_device: 'cloud' },
        relations: ['linked'],
        explicit: true,
        sql_table: null,
      }),
      makeLinkedItem({
        asset: mdAsset,
        health: { status: 'missing', detail: 'missing', source_device: 'other' },
        relations: ['upstream'],
        explicit: false,
        sql_table: null,
      }),
      makeLinkedItem({
        asset: colAsset,
        health: { status: 'cloud_ready', detail: 'cloud', source_device: 'cloud' },
        relations: ['upstream'],
        explicit: false,
        sql_table: null,
      }),
      makeLinkedItem({ asset: errAsset, relations: ['linked'], explicit: true, sql_table: null }),
      makeLinkedItem({ asset: nonErrAsset, relations: ['linked'], explicit: true, sql_table: null }),
      makeLinkedItem({ asset: badJsonAsset, relations: ['linked'], explicit: true, sql_table: null }),
      makeLinkedItem({ asset: badBinAsset, relations: ['linked'], explicit: true, sql_table: null }),
    ];

    let tableVal = 'SCORE_V1';
    vi.spyOn(api, 'fetchAssetText').mockImplementation(async (id) => {
      if (id === 'ast_tbl') {
        return {
          contentType: 'application/vnd.kernel.table+json',
          text: JSON.stringify({
            preview_kind: 'table',
            format: 'parquet',
            total_rows: 1,
            columns: ['metric', 'val'],
            rows: [{ metric: 'p99_ms', val: tableVal }],
            truncated: false,
          }),
        };
      }
      if (id === 'ast_bin') {
        return {
          contentType: 'application/vnd.kernel.binary+json',
          text: JSON.stringify({
            preview_kind: 'binary',
            mime_type: 'application/zip',
            byte_size: 4096,
          }),
        };
      }
      if (id === 'ast_md') {
        return { contentType: 'text/plain', text: '# Runbook Title\n\nMarkdown body.' };
      }
      if (id === 'ast_err') {
        throw new Error('Preview IO error');
      }
      if (id === 'ast_nonerr') {
        throw 'string error';
      }
      if (id === 'ast_badjson') {
        return { contentType: 'application/vnd.kernel.table+json', text: 'not-valid-json' };
      }
      return { contentType: 'application/vnd.kernel.binary+json', text: 'not-valid-bin' };
    });

    const onOpenInAssets = vi.fn();
    const { rerender } = render(
      <WorkstreamAssetsTab
        workstreamSlug="alpha"
        linkedAssets={items}
        onChanged={vi.fn()}
        onOpenInAssets={onOpenInAssets}
      />
    );

    // 1. Auto-selects first asset (table preview via DataTableExplorer) + deep-link button
    await waitFor(() => {
      expect(screen.getByText('SCORE_V1')).toBeInTheDocument();
      expect(screen.getByText('sql: ws_alpha__scores')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Open in Assets & SQL/ }));
    expect(onOpenInAssets).toHaveBeenCalledWith('ast_tbl');

    // 2. Preview binary, markdown, collection, errors, and invalid table/binary JSON fallbacks
    fireEvent.click(screen.getByRole('button', { name: /Raw Binary Archive/ }));
    await waitFor(() =>
      expect(screen.getByText(/Binary content \(application\/zip, 4\.0 KB\)/)).toBeInTheDocument()
    );

    fireEvent.click(screen.getByRole('button', { name: /Runbook Note/ }));
    await waitFor(() =>
      expect(screen.getByRole('heading', { name: 'Runbook Title' })).toBeInTheDocument()
    );

    fireEvent.click(screen.getByRole('button', { name: /Cloud Event Folder/ }));
    expect(screen.getByText(/Directory \/ cloud prefix collection \(14 objects\)/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /Broken Asset/ }));
    await waitFor(() => expect(screen.getByText('Preview IO error')).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: /Broken NonError/ }));
    await waitFor(() => expect(screen.getByText('Preview unavailable')).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: /Bad Table JSON/ }));
    await waitFor(() => expect(screen.getByText('not-valid-json')).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: /Bad Binary JSON/ }));
    await waitFor(() => expect(screen.getByText('not-valid-bin')).toBeInTheDocument());

    // 3. Relation pill filters + search filter + empty filter message
    fireEvent.click(screen.getByRole('button', { name: 'Upstream' }));
    expect(screen.getByRole('button', { name: /Runbook Note/ })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Scores Parquet/ })).not.toBeInTheDocument();

    const filterInput = screen.getByRole('textbox', {
      name: 'Filter workstream assets',
    }) as HTMLInputElement;
    fireEvent.change(filterInput, { target: { value: 'does-not-match' } });
    expect(screen.getByText('No linked assets match the current filter.')).toBeInTheDocument();

    // 4. SSE State Preservation: filter to 'Scores', select ast_tbl, bump linkedAssets with revision r2 -> filter & selection survive and new cell renders!
    fireEvent.click(screen.getByRole('button', { name: 'All' }));
    fireEvent.change(filterInput, { target: { value: 'Scores' } });
    fireEvent.click(screen.getByRole('button', { name: /Scores Parquet/ }));
    await waitFor(() => expect(screen.getByText('SCORE_V1')).toBeInTheDocument());

    tableVal = 'SCORE_V2';
    const refreshedItems = items.map((it) =>
      it.asset.id === 'ast_tbl' ? { ...it, asset: { ...it.asset, revision: 'r2' } } : it
    );
    rerender(
      <WorkstreamAssetsTab
        workstreamSlug="alpha"
        linkedAssets={refreshedItems}
        onChanged={vi.fn()}
        onOpenInAssets={onOpenInAssets}
      />
    );
    await waitFor(() => expect(screen.getByText('SCORE_V2')).toBeInTheDocument());
    expect(filterInput.value).toBe('Scores');

    // 5. Contrast assertion: switching workstreamSlug resets search & selection!
    rerender(
      <WorkstreamAssetsTab
        workstreamSlug="beta"
        linkedAssets={[]}
        onChanged={vi.fn()}
        onOpenInAssets={onOpenInAssets}
      />
    );
    expect(
      (screen.getByRole('textbox', { name: 'Filter workstream assets' }) as HTMLInputElement).value
    ).toBe('');
  });

  it('drops stale picker catalog loads and stale link/unlink callbacks across close and workstream switch (P2-07)', async () => {
    let resolveList1!: (val: { assets: AssetRecord[] }) => void;
    let resolveList2!: (val: { assets: AssetRecord[] }) => void;
    let resolveLink!: (val: { workstream: unknown }) => void;

    const staleAsset = makeAsset({
      id: 'ast_stale',
      uri: 'dataset://s3/stale',
      title: 'Stale Catalog Item',
    });
    const freshAsset = makeAsset({
      id: 'ast_fresh',
      uri: 'dataset://s3/fresh',
      title: 'Fresh Catalog Item',
    });

    vi.spyOn(api, 'listAssets')
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveList1 = resolve;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveList2 = resolve;
          })
      );
    vi.spyOn(api, 'manageWorkstream').mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveLink = resolve as (val: { workstream: unknown }) => void;
        }) as ReturnType<typeof api.manageWorkstream>
    );
    vi.spyOn(api, 'fetchAssetText').mockResolvedValue({ contentType: 'text/plain', text: 'ok' });

    const onChanged = vi.fn().mockResolvedValue(undefined);
    const { rerender } = render(
      <WorkstreamAssetsTab workstreamSlug="alpha" linkedAssets={[]} onChanged={onChanged} />
    );

    // 1. Open picker (#1 pending), close picker, reopen picker (#2 pending), resolve #2 then stale #1.
    fireEvent.click(screen.getByRole('button', { name: /Link Asset/ }));
    fireEvent.click(screen.getByRole('button', { name: 'Close asset picker' }));
    fireEvent.click(screen.getByRole('button', { name: /Link Asset/ }));

    await act(async () => {
      resolveList2({ assets: [freshAsset] });
      await Promise.resolve();
    });
    await waitFor(() => expect(screen.getByText('Fresh Catalog Item')).toBeInTheDocument());

    await act(async () => {
      resolveList1({ assets: [staleAsset] });
      await Promise.resolve();
    });
    expect(screen.getByText('Fresh Catalog Item')).toBeInTheDocument();
    expect(screen.queryByText('Stale Catalog Item')).not.toBeInTheDocument();

    // 2. Start binding on workstream 'alpha', switch to workstream 'beta' before manageWorkstream resolves -> stale callback dropped!
    fireEvent.click(screen.getByRole('button', { name: 'Bind Fresh Catalog Item' }));
    rerender(
      <WorkstreamAssetsTab workstreamSlug="beta" linkedAssets={[]} onChanged={onChanged} />
    );
    await act(async () => {
      resolveLink({ workstream: {} });
      await Promise.resolve();
    });
    expect(onChanged).not.toHaveBeenCalled();
  });
});
