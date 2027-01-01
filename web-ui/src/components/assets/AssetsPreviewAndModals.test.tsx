import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, within } from '@testing-library/react';
import { AssetsSqlView } from '../AssetsSqlView';
import { api } from '../../lib/api';
import { makeAsset } from '../../test/dataViews/assetsFixtures';

describe('AssetsSqlView (Previews, Registration Modal & Multi-Part Datasets)', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, 'listRecipes').mockResolvedValue({ recipes: [] });
    vi.spyOn(api, 'queryCatalog').mockResolvedValue({ catalog: [] });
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
      aliases: undefined,
      entities: undefined,
      link_memory_ids: undefined,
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

  it('resets busy state when Register External URL modal is closed mid-flight and reopened (P2-02)', async () => {
    vi.spyOn(api, 'listAssets').mockResolvedValue({ assets: [] });
    let resolveFirst!: (v: Record<string, unknown>) => void;
    const regSpy = vi
      .spyOn(api, 'registerAsset')
      .mockImplementationOnce(
        () => new Promise((res) => { resolveFirst = res; })
      )
      .mockResolvedValueOnce({ status: 'ok', uri: 'asset://local/second-url' });

    render(<AssetsSqlView refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Register External URL/ })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Register External URL/ }));
    fireEvent.change(screen.getByPlaceholderText(/s3:\/\/bucket\/path\.parquet/), {
      target: { value: 'file:///demo/first.parquet' },
    });
    fireEvent.click(screen.getByRole('button', { name: /Register Zero-Copy/ }));
    expect(screen.getByRole('button', { name: /Probing…/ })).toBeDisabled();

    // Close mid-flight and reopen -> button MUST be re-enabled immediately!
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    fireEvent.click(screen.getByRole('button', { name: /Register External URL/ }));
    const submitBtn = screen.getByRole('button', { name: /Register Zero-Copy/ });
    expect(submitBtn).not.toBeDisabled();

    // Settling the superseded first request MUST NOT corrupt the reopened modal
    resolveFirst({ status: 'ok', uri: 'asset://local/first-url' });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.queryByText(/first-url/)).not.toBeInTheDocument();

    fireEvent.change(screen.getByPlaceholderText(/s3:\/\/bucket\/path\.parquet/), {
      target: { value: 'file:///demo/second.parquet' },
    });
    fireEvent.click(submitBtn);
    await waitFor(() => {
      expect(screen.getByText(/second-url/)).toBeInTheDocument();
    });
    expect(regSpy).toHaveBeenCalledTimes(2);
  });
});
