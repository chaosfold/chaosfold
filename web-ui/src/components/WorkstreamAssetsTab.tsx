import { useEffect, useMemo, useState } from 'react';
import {
  Database,
  ExternalLink,
  FolderOpen,
  Link2,
  Plus,
  Search,
  Unlink,
  X,
} from 'lucide-react';
import { MIME_TYPES } from '../branding';
import { api, formatBytes, formatUpdatedMeta } from '../lib/api';
import type {
  AssetRecord,
  WorkstreamAssetRelation,
  WorkstreamLinkedAsset,
} from '../types';
import { DataTableExplorer } from './DataTableExplorer';
import { MarkdownView } from './MarkdownView';

export interface WorkstreamAssetsTabProps {
  workstreamSlug: string;
  linkedAssets: WorkstreamLinkedAsset[];
  onChanged: () => Promise<void> | void;
  onOpenInAssets?: (assetId: string) => void;
}

const RELATION_META: Record<WorkstreamAssetRelation, { label: string; cls: string }> = {
  linked: {
    label: 'Linked',
    cls: 'border-indigo-500/30 bg-indigo-500/10 text-indigo-700 dark:text-indigo-300',
  },
  workstream_data: {
    label: 'WS Data',
    cls: 'border-teal-500/30 bg-teal-500/10 text-teal-700 dark:text-teal-300',
  },
  view_input: {
    label: 'View Input',
    cls: 'border-violet-500/30 bg-violet-500/10 text-violet-700 dark:text-violet-300',
  },
  upstream: {
    label: 'Upstream',
    cls: 'border-amber-500/30 bg-amber-500/10 text-amber-800 dark:text-amber-300',
  },
};

const RELATION_FILTERS: { id: 'all' | WorkstreamAssetRelation; label: string }[] = [
  { id: 'all', label: 'All' },
  { id: 'linked', label: 'Linked' },
  { id: 'workstream_data', label: 'WS Data' },
  { id: 'view_input', label: 'View Input' },
  { id: 'upstream', label: 'Upstream' },
];

export function isCollectionAsset(asset: AssetRecord): boolean {
  return (
    asset.kind === 'external_prefix' ||
    asset.source_url.endsWith('/') ||
    asset.remote_prefix.endsWith('/')
  );
}

interface TablePreviewPayload {
  format: string;
  total_rows: number;
  columns: string[];
  rows: Record<string, unknown>[];
  truncated: boolean;
}

interface BinaryPreviewPayload {
  mime_type: string;
  byte_size: number;
}

export function parseAssetTablePreview(text: string): TablePreviewPayload | null {
  try {
    const p = JSON.parse(text) as Record<string, unknown>;
    if (p && p.preview_kind === 'table' && Array.isArray(p.columns) && Array.isArray(p.rows)) {
      return {
        format: typeof p.format === 'string' ? p.format : 'table',
        total_rows: typeof p.total_rows === 'number' ? p.total_rows : p.rows.length,
        columns: p.columns as string[],
        rows: p.rows as Record<string, unknown>[],
        truncated: Boolean(p.truncated),
      };
    }
    return null;
  } catch {
    return null;
  }
}

export function parseAssetBinaryPreview(text: string): BinaryPreviewPayload | null {
  try {
    const p = JSON.parse(text) as Record<string, unknown>;
    if (p && p.preview_kind === 'binary') {
      return {
        mime_type: typeof p.mime_type === 'string' ? p.mime_type : 'application/octet-stream',
        byte_size: typeof p.byte_size === 'number' ? p.byte_size : 0,
      };
    }
    return null;
  } catch {
    return null;
  }
}

function healthDotClass(status: string): string {
  if (status === 'ready') return 'bg-emerald-500';
  if (status === 'cloud_ready') return 'bg-sky-500';
  return 'bg-amber-500';
}

export function WorkstreamAssetsTab({
  workstreamSlug,
  linkedAssets,
  onChanged,
  onOpenInAssets,
}: WorkstreamAssetsTabProps) {
  const [selectedAssetId, setSelectedAssetId] = useState<string | null>(null);
  const [search, setSearch] = useState('');
  const [relationFilter, setRelationFilter] = useState<'all' | WorkstreamAssetRelation>('all');
  const [pickerOpen, setPickerOpen] = useState(false);
  const [pickerQuery, setPickerQuery] = useState('');
  const [catalogAssets, setCatalogAssets] = useState<AssetRecord[]>([]);
  const [pickerBusy, setPickerBusy] = useState(false);
  const [actionBusy, setActionBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [preview, setPreview] = useState<{ contentType: string; text: string } | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewError, setPreviewError] = useState<string | null>(null);

  // Reset interactive state ONLY on explicit workstream switch, NEVER on SSE `linkedAssets` refresh!
  useEffect(() => {
    setSelectedAssetId(null);
    setSearch('');
    setRelationFilter('all');
    setPickerOpen(false);
    setPickerQuery('');
    setActionError(null);
    setPreview(null);
    setPreviewError(null);
  }, [workstreamSlug]);

  const filteredAssets = useMemo(() => {
    const needle = search.trim().toLowerCase();
    return linkedAssets.filter((item) => {
      if (relationFilter !== 'all' && !item.relations.includes(relationFilter)) {
        return false;
      }
      if (!needle) return true;
      const hay = `${item.asset.title} ${item.asset.uri} ${item.asset.description} ${item.asset.descriptor.virtual_path ?? ''}`.toLowerCase();
      return hay.includes(needle);
    });
  }, [linkedAssets, search, relationFilter]);

  const selectedItem =
    linkedAssets.find((item) => item.asset.id === selectedAssetId) ?? filteredAssets[0] ?? null;
  const selectedAsset = selectedItem?.asset ?? null;
  const selectedAssetIsCollection = selectedAsset ? isCollectionAsset(selectedAsset) : false;

  useEffect(() => {
    if (!selectedAsset || selectedAssetIsCollection) {
      setPreview(null);
      setPreviewError(null);
      setPreviewLoading(false);
      return;
    }
    let cancelled = false;
    setPreviewLoading(true);
    setPreviewError(null);
    api
      .fetchAssetText(selectedAsset.id)
      .then((res) => {
        if (!cancelled) {
          setPreview(res);
          setPreviewLoading(false);
        }
      })
      .catch((e: unknown) => {
        if (!cancelled) {
          setPreview(null);
          setPreviewError(e instanceof Error ? e.message : 'Preview unavailable');
          setPreviewLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [selectedAsset?.id, selectedAsset?.revision, selectedAssetIsCollection]);

  const explicitUris = useMemo(
    () => new Set(linkedAssets.filter((item) => item.explicit).map((item) => item.asset.uri)),
    [linkedAssets]
  );

  const openLinkPicker = async () => {
    setPickerOpen(true);
    setActionError(null);
    setPickerBusy(true);
    try {
      const res = await api.listAssets({ exclude_skills: true, limit: 100 });
      setCatalogAssets(res.assets);
    } catch (e: unknown) {
      setActionError(e instanceof Error ? e.message : 'Failed to load asset catalog');
    } finally {
      setPickerBusy(false);
    }
  };

  const pickerCandidates = useMemo(() => {
    const needle = pickerQuery.trim().toLowerCase();
    return catalogAssets.filter((a) => {
      if (explicitUris.has(a.uri)) return false;
      if (!needle) return true;
      return `${a.title} ${a.uri} ${a.descriptor.virtual_path ?? ''}`
        .toLowerCase()
        .includes(needle);
    });
  }, [catalogAssets, explicitUris, pickerQuery]);

  const handleLinkAsset = async (asset: AssetRecord) => {
    setActionBusy(true);
    setActionError(null);
    try {
      await api.manageWorkstream({
        action: 'update',
        slug: workstreamSlug,
        add_assets: [asset.uri],
      });
      setSelectedAssetId(asset.id);
      setPickerOpen(false);
      setPickerQuery('');
      await onChanged();
    } catch (e: unknown) {
      setActionError(e instanceof Error ? e.message : 'Failed to link asset');
    } finally {
      setActionBusy(false);
    }
  };

  const handleUnlinkAsset = async (asset: AssetRecord) => {
    setActionBusy(true);
    setActionError(null);
    try {
      await api.manageWorkstream({
        action: 'update',
        slug: workstreamSlug,
        remove_assets: [asset.uri],
      });
      await onChanged();
    } catch (e: unknown) {
      setActionError(e instanceof Error ? e.message : 'Failed to unlink asset');
    } finally {
      setActionBusy(false);
    }
  };

  const renderPreview = (asset: AssetRecord, item: WorkstreamLinkedAsset) => {
    if (selectedAssetIsCollection) {
      return (
        <div className="rounded-xl border border-dashed border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-4 text-xs text-[var(--ink-secondary)]">
          <div className="flex items-center gap-2 font-medium text-[var(--ink-primary)]">
            <FolderOpen className="h-4 w-4 text-teal-600 dark:text-teal-400" />
            Directory / cloud prefix collection ({asset.object_count} objects)
          </div>
          <p className="mt-1 text-[var(--ink-muted)]">
            Open in Assets &amp; SQL to browse individual files or query partitions with SQL.
          </p>
        </div>
      );
    }
    if (previewLoading) {
      return <div className="text-xs text-[var(--ink-muted)]">Loading preview…</div>;
    }
    if (previewError) {
      return (
        <div className="rounded-xl border border-amber-500/30 bg-amber-500/8 p-3 text-xs text-amber-800 dark:text-amber-300">
          {previewError}
        </div>
      );
    }
    if (!preview) return null;

    if (preview.contentType.includes(MIME_TYPES.tablePreview)) {
      const tbl = parseAssetTablePreview(preview.text);
      if (tbl) {
        return (
          <DataTableExplorer
            datasetKey={asset.id}
            title={asset.title}
            formatLabel={tbl.format.toUpperCase()}
            columns={tbl.columns}
            rows={tbl.rows}
            totalRows={tbl.total_rows}
            truncated={tbl.truncated}
            sqlTable={item.sql_table ?? undefined}
          />
        );
      }
    }
    if (preview.contentType.includes(MIME_TYPES.binaryPreview)) {
      const bin = parseAssetBinaryPreview(preview.text);
      if (bin) {
        return (
          <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-4 text-xs text-[var(--ink-secondary)]">
            Binary content ({bin.mime_type}, {formatBytes(bin.byte_size)}) — cannot be rendered as
            plain text.
          </div>
        );
      }
    }
    const isMd =
      preview.contentType.includes('markdown') ||
      asset.remote_prefix.toLowerCase().endsWith('.md') ||
      asset.source_url.toLowerCase().endsWith('.md');
    if (isMd) {
      return <MarkdownView content={preview.text} />;
    }
    return (
      <pre className="max-h-[420px] overflow-auto rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3 font-mono-code text-[11px] text-[var(--ink-primary)]">
        {preview.text.slice(0, 40000)}
      </pre>
    );
  };

  return (
    <div className="flex flex-1 flex-col overflow-hidden md:flex-row">
      {/* Left List & Link Picker */}
      <div className="flex w-full shrink-0 flex-col border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] md:w-84 md:border-b-0 md:border-r">
        <div className="space-y-2 border-b border-[var(--border-hairline)] p-3">
          <div className="flex items-center gap-2">
            <div className="relative flex-1">
              <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
              <input
                aria-label="Filter workstream assets"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                placeholder={`Filter ${linkedAssets.length} linked assets…`}
                className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs"
              />
            </div>
            <button
              type="button"
              onClick={() => void openLinkPicker()}
              className="inline-flex shrink-0 items-center gap-1 rounded-lg bg-indigo-600 px-2.5 py-1.5 text-xs font-medium text-white hover:bg-indigo-500"
            >
              <Plus className="h-3.5 w-3.5" /> Link Asset
            </button>
          </div>

          <div className="flex flex-wrap gap-1">
            {RELATION_FILTERS.map((flt) => (
              <button
                key={flt.id}
                type="button"
                aria-pressed={relationFilter === flt.id}
                onClick={() => setRelationFilter(flt.id)}
                className={`rounded-full px-2 py-0.5 text-[10px] font-medium transition ${
                  relationFilter === flt.id
                    ? 'bg-indigo-600 text-white'
                    : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
                }`}
              >
                {flt.label}
              </button>
            ))}
          </div>

          {actionError && (
            <div className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-2.5 py-1.5 text-[11px] text-rose-700 dark:text-rose-300">
              {actionError}
            </div>
          )}

          {pickerOpen && (
            <div className="space-y-2 rounded-xl border border-indigo-500/30 bg-[var(--bg-canvas)] p-2.5">
              <div className="flex items-center justify-between text-[11px] font-semibold">
                <span className="inline-flex items-center gap-1 text-indigo-700 dark:text-indigo-300">
                  <Link2 className="h-3.5 w-3.5" /> Link Catalog Asset
                </span>
                <button
                  type="button"
                  aria-label="Close asset picker"
                  onClick={() => setPickerOpen(false)}
                  className="rounded p-0.5 text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)]"
                >
                  <X className="h-3.5 w-3.5" />
                </button>
              </div>
              <input
                aria-label="Search catalog assets to link"
                value={pickerQuery}
                onChange={(e) => setPickerQuery(e.target.value)}
                placeholder="Search catalog by title, URI, or folder…"
                className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs"
              />
              <div className="max-h-44 space-y-1 overflow-y-auto">
                {pickerBusy ? (
                  <div className="py-2 text-center text-[11px] text-[var(--ink-muted)]">
                    Loading catalog…
                  </div>
                ) : pickerCandidates.length === 0 ? (
                  <div className="py-2 text-center text-[11px] text-[var(--ink-muted)]">
                    No linkable catalog assets found.
                  </div>
                ) : (
                  pickerCandidates.map((cand) => (
                    <div
                      key={cand.id}
                      className="flex items-center justify-between gap-2 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1.5 text-[11px]"
                    >
                      <div className="min-w-0">
                        <div className="truncate font-medium">{cand.title}</div>
                        <div className="truncate font-mono-code text-[10px] text-[var(--ink-muted)]">
                          {cand.uri}
                        </div>
                      </div>
                      <button
                        type="button"
                        disabled={actionBusy}
                        aria-label={`Bind ${cand.title}`}
                        onClick={() => void handleLinkAsset(cand)}
                        className="shrink-0 rounded-md bg-indigo-600 px-2 py-0.5 text-[10px] font-medium text-white hover:bg-indigo-500 disabled:opacity-40"
                      >
                        Bind
                      </button>
                    </div>
                  ))
                )}
              </div>
            </div>
          )}
        </div>

        <div className="flex-1 space-y-1 overflow-y-auto p-2">
          {filteredAssets.length === 0 ? (
            <div className="rounded-xl border border-dashed border-[var(--border-hairline)] p-5 text-center text-xs text-[var(--ink-muted)]">
              {linkedAssets.length === 0
                ? 'No assets linked to this workstream yet. Click Link Asset above or publish @ws/<name> datasets.'
                : 'No linked assets match the current filter.'}
            </div>
          ) : (
            filteredAssets.map((item) => {
              const active = selectedAsset?.id === item.asset.id;
              return (
                <button
                  key={item.asset.id}
                  type="button"
                  onClick={() => setSelectedAssetId(item.asset.id)}
                  className={`w-full rounded-xl border px-3 py-2 text-left text-xs transition ${
                    active
                      ? 'border-indigo-500/40 bg-indigo-500/10'
                      : 'border-transparent hover:border-[var(--border-hairline)] hover:bg-[var(--bg-canvas)]'
                  }`}
                >
                  <div className="flex items-center gap-1.5">
                    <span
                      className={`h-2 w-2 shrink-0 rounded-full ${healthDotClass(item.health.status)}`}
                    />
                    <span className="truncate font-semibold">{item.asset.title}</span>
                  </div>
                  <div className="mt-0.5 truncate font-mono-code text-[10px] text-[var(--ink-muted)]">
                    {item.asset.uri}
                  </div>
                  <div className="mt-1.5 flex flex-wrap items-center gap-1">
                    {item.relations.map((rel) => (
                      <span
                        key={rel}
                        className={`rounded-full border px-1.5 py-0.5 text-[9px] font-medium ${RELATION_META[rel].cls}`}
                      >
                        {RELATION_META[rel].label}
                      </span>
                    ))}
                    <span className="ml-auto text-[10px] text-[var(--ink-muted)]">
                      {formatBytes(item.asset.byte_size)}
                    </span>
                  </div>
                </button>
              );
            })
          )}
        </div>
      </div>

      {/* Right Inspector & Preview */}
      <div className="flex-1 overflow-y-auto p-3.5 sm:p-5">
        {selectedAsset && selectedItem ? (
          <div className="mx-auto max-w-5xl space-y-4">
            <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
              <div className="flex flex-wrap items-start justify-between gap-3">
                <div className="min-w-0 space-y-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <Database className="h-4 w-4 shrink-0 text-teal-600 dark:text-teal-400" />
                    <h3 className="text-sm font-bold">{selectedAsset.title}</h3>
                    <span className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 font-mono-code text-[10px] text-[var(--ink-secondary)]">
                      {selectedAsset.kind}
                    </span>
                    <span className="inline-flex items-center gap-1 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px] text-[var(--ink-secondary)]">
                      <span
                        className={`h-1.5 w-1.5 rounded-full ${healthDotClass(selectedItem.health.status)}`}
                      />
                      {selectedItem.health.status}
                    </span>
                  </div>
                  <div className="break-all font-mono-code text-[11px] text-[var(--ink-muted)]">
                    {selectedAsset.uri}
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5 pt-1 text-[11px] text-[var(--ink-muted)]">
                    {selectedItem.relations.map((rel) => (
                      <span
                        key={rel}
                        className={`rounded-full border px-2 py-0.5 text-[10px] font-medium ${RELATION_META[rel].cls}`}
                      >
                        {RELATION_META[rel].label}
                      </span>
                    ))}
                    {selectedItem.sql_table && (
                      <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 font-mono-code text-[10px] text-[var(--ink-secondary)]">
                        sql: {selectedItem.sql_table}
                      </span>
                    )}
                    <span title={formatUpdatedMeta(selectedAsset.updated_at).full}>
                      {formatUpdatedMeta(selectedAsset.updated_at).short}
                    </span>
                  </div>
                </div>

                <div className="flex flex-wrap items-center gap-2">
                  {onOpenInAssets && (
                    <button
                      type="button"
                      onClick={() => onOpenInAssets(selectedAsset.id)}
                      className="inline-flex items-center gap-1.5 rounded-xl border border-teal-500/35 bg-teal-500/10 px-3 py-1.5 text-xs font-medium text-teal-700 hover:bg-teal-500/20 dark:text-teal-300"
                    >
                      <ExternalLink className="h-3.5 w-3.5" /> Open in Assets &amp; SQL
                    </button>
                  )}
                  {selectedItem.explicit && (
                    <button
                      type="button"
                      disabled={actionBusy}
                      onClick={() => void handleUnlinkAsset(selectedAsset)}
                      className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs font-medium text-[var(--ink-secondary)] hover:border-rose-400 hover:text-rose-600 disabled:opacity-40"
                    >
                      <Unlink className="h-3.5 w-3.5" /> Unlink
                    </button>
                  )}
                </div>
              </div>

              {(selectedAsset.description ||
                selectedAsset.descriptor.when_to_use ||
                selectedAsset.descriptor.virtual_path) && (
                <div className="mt-3 space-y-1 border-t border-[var(--border-hairline)] pt-3 text-xs text-[var(--ink-secondary)]">
                  {selectedAsset.description && <p>{selectedAsset.description}</p>}
                  {selectedAsset.descriptor.when_to_use && (
                    <p>
                      <span className="font-semibold text-[var(--ink-primary)]">When to use: </span>
                      {selectedAsset.descriptor.when_to_use}
                    </p>
                  )}
                  {selectedAsset.descriptor.virtual_path && (
                    <p className="font-mono-code text-[11px] text-[var(--ink-muted)]">
                      Folder: {selectedAsset.descriptor.virtual_path}
                    </p>
                  )}
                </div>
              )}
            </div>

            <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
              <div className="mb-3 text-xs font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
                Live Asset Preview
              </div>
              {renderPreview(selectedAsset, selectedItem)}
            </div>
          </div>
        ) : (
          <div className="flex h-full items-center justify-center text-xs text-[var(--ink-muted)]">
            Select a linked asset on the left or click Link Asset to attach catalog datasets to this
            workstream.
          </div>
        )}
      </div>
    </div>
  );
}
