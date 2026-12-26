import { Database, ExternalLink, Unlink } from 'lucide-react';
import { formatUpdatedMeta } from '../../lib/api';
import type { AssetRecord, WorkstreamLinkedAsset } from '../../types';
import { AssetPreviewBody } from './AssetPreviewBody';
import { healthDotClass, RELATION_META } from './linkedAssets';
import type { AssetPreviewData } from './useWorkstreamAssets';

interface AssetInspectorPaneProps {
  selectedAsset: AssetRecord | null;
  selectedItem: WorkstreamLinkedAsset | null;
  isCollection: boolean;
  actionBusy: boolean;
  preview: AssetPreviewData | null;
  previewLoading: boolean;
  previewError: string | null;
  onOpenInAssets?: (assetId: string) => void;
  onUnlink: (asset: AssetRecord) => void;
}

export function AssetInspectorPane({
  selectedAsset,
  selectedItem,
  isCollection,
  actionBusy,
  preview,
  previewLoading,
  previewError,
  onOpenInAssets,
  onUnlink,
}: AssetInspectorPaneProps) {
  return (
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
                    onClick={() => onUnlink(selectedAsset)}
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
            <AssetPreviewBody
              asset={selectedAsset}
              item={selectedItem}
              isCollection={isCollection}
              preview={preview}
              previewLoading={previewLoading}
              previewError={previewError}
            />
          </div>
        </div>
      ) : (
        <div className="flex h-full items-center justify-center text-xs text-[var(--ink-muted)]">
          Select a linked asset on the left or click Link Asset to attach catalog datasets to this
          workstream.
        </div>
      )}
    </div>
  );
}
