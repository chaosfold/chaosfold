import { ArrowUpRight, FileCode, FolderOpen, Sparkles } from 'lucide-react';
import { MIME_TYPES } from '../../branding';
import { formatBytes } from '../../lib/api';
import type { AssetObjectEntry, AssetRecord } from '../../types';
import { DataTableExplorer } from '../DataTableExplorer';
import { MarkdownView } from '../MarkdownView';
import {
  isBrowsableCollection,
  isDirectoryOrPrefixCollection,
  parseBinaryPreview,
  parseTablePreview,
  type ContentPreviewState,
  type LinkedMemorySummary,
} from './assetTree';

export function AssetLinkedMemoriesCard({
  linkedMemories,
  onOpenMemory,
}: {
  linkedMemories: LinkedMemorySummary[];
  onOpenMemory: (key: string) => void;
}) {
  if (linkedMemories.length === 0) return null;
  return (
    <div className="rounded-2xl border border-amber-500/35 bg-amber-500/10 p-4">
      <div className="flex items-center gap-1.5 text-xs font-semibold text-amber-800 dark:text-amber-200">
        <Sparkles className="h-3.5 w-3.5" /> Governing Memories Auto-Attached ({linkedMemories.length})
      </div>
      <div className="mt-2 space-y-1.5">
        {linkedMemories.map((m) => (
          <button
            key={m.key}
            onClick={() => onOpenMemory(m.key)}
            className="flex w-full items-center justify-between rounded-xl bg-[var(--bg-surface)] px-3 py-2 text-left text-xs hover:border-indigo-400"
          >
            <div>
              <div className="font-semibold">{m.title}</div>
              <div className="text-[11px] text-[var(--ink-secondary)]">{m.description}</div>
            </div>
            <ArrowUpRight className="h-3.5 w-3.5 shrink-0 text-indigo-500" />
          </button>
        ))}
      </div>
    </div>
  );
}

export function AssetObjectBrowser({
  asset,
  objectsOpen,
  objectsBusy,
  objectsList,
  objectsError,
  onBrowseObjects,
  onPreviewSubpath,
}: {
  asset: AssetRecord;
  objectsOpen: boolean;
  objectsBusy: boolean;
  objectsList: AssetObjectEntry[];
  objectsError: string | null;
  onBrowseObjects: (prefix?: string) => void;
  onPreviewSubpath: (subpath: string) => void;
}) {
  if (!isBrowsableCollection(asset)) return null;
  return (
    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5">
      <div className="flex items-center justify-between gap-2">
        <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-[var(--ink-secondary)]">
          <FolderOpen className="h-3.5 w-3.5 text-indigo-500" /> Browse Directory / Cloud Prefix Objects (Zero-Copy)
        </span>
        <button
          disabled={objectsBusy}
          onClick={() => onBrowseObjects()}
          className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium hover:border-indigo-400"
        >
          {objectsBusy ? 'Listing…' : 'Browse Files'}
        </button>
      </div>
      {objectsOpen && (
        <div className="mt-3 space-y-1 text-xs">
          {objectsError ? (
            <div className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-rose-700 dark:text-rose-300">
              {objectsError}
            </div>
          ) : objectsList.length === 0 ? (
            <div className="text-[var(--ink-muted)]">No objects found under this prefix.</div>
          ) : (
            objectsList.map((obj) => (
              <button
                key={obj.path}
                onClick={() =>
                  obj.is_dir ? onBrowseObjects(obj.path) : onPreviewSubpath(obj.path)
                }
                className="flex w-full items-center justify-between rounded-lg bg-[var(--bg-canvas)] px-3 py-1.5 text-left hover:border-indigo-400"
              >
                <span className="truncate font-mono-code">
                  {obj.is_dir ? '📁 ' : '📄 '}
                  {obj.path}
                </span>
                <span className="shrink-0 text-[10px] text-[var(--ink-muted)]">
                  {obj.is_dir ? 'folder' : formatBytes(obj.byte_size)}
                </span>
              </button>
            ))
          )}
        </div>
      )}
    </div>
  );
}

function PreviewBody({
  asset,
  contentPreview,
}: {
  asset: AssetRecord;
  contentPreview: ContentPreviewState;
}) {
  const tablePreview = contentPreview.contentType.includes(MIME_TYPES.tablePreview)
    ? parseTablePreview(contentPreview.text)
    : null;
  if (tablePreview) {
    return (
      <DataTableExplorer
        datasetKey={`${asset.id}:${contentPreview.subpath || ''}`}
        title={contentPreview.subpath || asset.title}
        formatLabel={tablePreview.format.toUpperCase()}
        columns={tablePreview.columns}
        rows={tablePreview.rows}
        totalRows={tablePreview.total_rows}
        truncated={tablePreview.truncated}
      />
    );
  }
  const binPreview = contentPreview.contentType.includes(MIME_TYPES.binaryPreview)
    ? parseBinaryPreview(contentPreview.text)
    : null;
  if (binPreview) {
    return (
      <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-4 text-xs text-[var(--ink-secondary)]">
        Binary content ({binPreview.mime_type}, {formatBytes(binPreview.byte_size)}) cannot be rendered as plain text. Query via SQL Studio or download raw bytes.
      </div>
    );
  }
  if (
    contentPreview.contentType.includes('markdown') ||
    (contentPreview.subpath || asset.remote_prefix).endsWith('.md')
  ) {
    return <MarkdownView content={contentPreview.text} />;
  }
  return (
    <pre className="font-mono-code max-h-[520px] overflow-auto rounded-xl bg-[#14171f] p-4 text-xs text-slate-200">
      {contentPreview.text.slice(0, 40000)}
    </pre>
  );
}

export function AssetContentPreview({
  asset,
  contentPreview,
  contentError,
}: {
  asset: AssetRecord;
  contentPreview: ContentPreviewState | null;
  contentError: string | null;
}) {
  return (
    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5">
      <div className="mb-3 flex items-center justify-between border-b border-[var(--border-hairline)] pb-2 text-xs">
        <span className="inline-flex items-center gap-1.5 font-semibold text-[var(--ink-secondary)]">
          <FileCode className="h-3.5 w-3.5" /> Live Content Preview
          {contentPreview?.subpath && (
            <span className="font-mono-code text-[10px] text-indigo-600 dark:text-indigo-400">
              ({contentPreview.subpath})
            </span>
          )}
        </span>
        <span className="font-mono-code text-[11px] text-[var(--ink-muted)]">
          {contentPreview?.contentType || asset.mime_type}
        </span>
      </div>
      {contentPreview ? (
        <PreviewBody asset={asset} contentPreview={contentPreview} />
      ) : contentError ? (
        <div className="rounded-xl bg-[var(--bg-canvas)] p-4 text-xs text-[var(--ink-muted)]">
          {contentError}
        </div>
      ) : isDirectoryOrPrefixCollection(asset) ? (
        <div className="rounded-xl border border-dashed border-[var(--border-hairline)] bg-[var(--bg-canvas)]/60 px-4 py-6 text-center text-xs text-[var(--ink-secondary)]">
          This asset is a directory / cloud prefix collection ({asset.object_count} object(s)). Click <strong>Browse Files</strong> above and select a file to preview its content.
        </div>
      ) : (
        <div className="py-8 text-center text-xs text-[var(--ink-muted)]">Loading content…</div>
      )}
    </div>
  );
}
