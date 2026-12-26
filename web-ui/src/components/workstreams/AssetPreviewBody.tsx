import { FolderOpen } from 'lucide-react';
import { MIME_TYPES } from '../../branding';
import { formatBytes } from '../../lib/api';
import type { AssetRecord, WorkstreamLinkedAsset } from '../../types';
import { DataTableExplorer } from '../DataTableExplorer';
import { MarkdownView } from '../MarkdownView';
import { parseAssetBinaryPreview, parseAssetTablePreview } from './linkedAssets';
import type { AssetPreviewData } from './useWorkstreamAssets';

interface AssetPreviewBodyProps {
  asset: AssetRecord;
  item: WorkstreamLinkedAsset;
  isCollection: boolean;
  preview: AssetPreviewData | null;
  previewLoading: boolean;
  previewError: string | null;
}

export function AssetPreviewBody({
  asset,
  item,
  isCollection,
  preview,
  previewLoading,
  previewError,
}: AssetPreviewBodyProps) {
  if (isCollection) {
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
}
