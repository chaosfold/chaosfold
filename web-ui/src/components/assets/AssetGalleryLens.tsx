import { ArrowUpRight, Clock, LayoutGrid, List } from 'lucide-react';
import { formatBytes, formatUpdatedMeta } from '../../lib/api';
import type { AssetRecord } from '../../types';
import { effectiveVirtualPath } from './assetTree';

function AssetGalleryCards({
  visibleAssets,
  linkedMemoriesByUri,
  onOpenMemory,
  onInspectAsset,
}: {
  visibleAssets: AssetRecord[];
  linkedMemoriesByUri: Record<string, string[]>;
  onOpenMemory: (key: string) => void;
  onInspectAsset: (a: AssetRecord) => void;
}) {
  return (
    <div className="grid gap-3 md:grid-cols-2">
      {visibleAssets.map((a) => {
        const described = a.descriptor.catalog_status === 'described';
        const rules = linkedMemoriesByUri[a.uri] ?? [];
        return (
          <div
            key={a.id}
            className="flex flex-col justify-between rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 transition hover:border-indigo-400/60"
          >
            <div>
              <div className="flex items-center justify-between gap-2 text-[10px]">
                <div className="flex items-center gap-1.5">
                  <span className={`h-2 w-2 rounded-full ${described ? 'bg-emerald-500' : 'bg-amber-500'}`} />
                  <span className="rounded bg-sky-500/15 px-1.5 py-0.5 font-semibold text-sky-700 dark:text-sky-300">
                    {a.kind}
                  </span>
                  <span className="rounded bg-indigo-500/12 px-1.5 py-0.5 font-medium text-indigo-700 dark:text-indigo-300">
                    {a.descriptor.granularity}
                  </span>
                </div>
                <span className="text-[var(--ink-muted)]">{formatBytes(a.byte_size)}</span>
              </div>
              <h3 className="mt-2 text-sm font-bold">{a.title}</h3>
              <div className="mt-0.5 truncate font-mono-code text-[10px] text-indigo-600 dark:text-indigo-400">
                {effectiveVirtualPath(a)}
              </div>
              <div className="mt-0.5 truncate font-mono-code text-[10px] text-[var(--ink-muted)]">
                {a.uri}
              </div>
              <p className="mt-2 line-clamp-2 text-xs text-[var(--ink-secondary)]">
                {a.descriptor.when_to_use || a.description || 'No semantic description yet.'}
              </p>
              {(a.descriptor.entities.length > 0 || rules.length > 0) && (
                <div className="mt-2.5 flex flex-wrap gap-1">
                  {a.descriptor.entities.slice(0, 3).map((en) => (
                    <span
                      key={en}
                      className="rounded-full bg-[var(--bg-canvas)] px-2 py-0.5 font-mono-code text-[10px] text-[var(--ink-secondary)]"
                    >
                      {en}
                    </span>
                  ))}
                  {rules.map((mk) => (
                    <button
                      key={mk}
                      onClick={() => onOpenMemory(mk)}
                      className="rounded-full bg-amber-500/15 px-2 py-0.5 font-mono-code text-[10px] text-amber-800 hover:underline dark:text-amber-300"
                    >
                      rule: {mk}
                    </button>
                  ))}
                </div>
              )}
            </div>
            <div className="mt-3 flex items-center justify-between border-t border-[var(--border-hairline)]/70 pt-2.5 text-[11px]">
              <span
                title={formatUpdatedMeta(a.updated_at).full}
                className="inline-flex items-center gap-1 text-[var(--ink-muted)]"
              >
                <Clock className="h-3 w-3 shrink-0" />
                {formatUpdatedMeta(a.updated_at).short}
              </span>
              <button
                onClick={() => onInspectAsset(a)}
                className="inline-flex items-center gap-1 font-medium text-indigo-600 hover:underline dark:text-indigo-400"
              >
                Inspect Data Card <ArrowUpRight className="h-3 w-3" />
              </button>
            </div>
          </div>
        );
      })}
    </div>
  );
}

function AssetGalleryTable({
  visibleAssets,
  linkedMemoriesByUri,
  onInspectAsset,
}: {
  visibleAssets: AssetRecord[];
  linkedMemoriesByUri: Record<string, string[]>;
  onInspectAsset: (a: AssetRecord) => void;
}) {
  return (
    <div className="overflow-auto rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)]">
      <table className="w-full text-left text-xs">
        <thead className="bg-[var(--bg-subtle)] text-[11px] text-[var(--ink-secondary)]">
          <tr>
            <th className="px-3 py-2 font-semibold">Asset & URI</th>
            <th className="px-3 py-2 font-semibold">Virtual Folder</th>
            <th className="px-3 py-2 font-semibold">Catalog Status</th>
            <th className="px-3 py-2 font-semibold">Kind / Size</th>
            <th className="px-3 py-2 font-semibold">When to Use</th>
            <th className="px-3 py-2 font-semibold">Updated</th>
            <th className="px-3 py-2 font-semibold">Rules</th>
          </tr>
        </thead>
        <tbody>
          {visibleAssets.map((a) => {
            const rules = linkedMemoriesByUri[a.uri] ?? [];
            return (
              <tr
                key={a.id}
                onClick={() => onInspectAsset(a)}
                className="cursor-pointer border-t border-[var(--border-hairline)]/70 hover:bg-[var(--bg-canvas)]"
              >
                <td className="px-3 py-2">
                  <div className="font-semibold">{a.title}</div>
                  <div className="font-mono-code text-[10px] text-[var(--ink-muted)]">{a.uri}</div>
                </td>
                <td className="px-3 py-2 font-mono-code text-[10px] text-indigo-600 dark:text-indigo-400">
                  {effectiveVirtualPath(a)}
                </td>
                <td className="px-3 py-2">
                  <span
                    className={`rounded-full px-2 py-0.5 text-[10px] font-medium ${
                      a.descriptor.catalog_status === 'described'
                        ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                        : 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                    }`}
                  >
                    {a.descriptor.catalog_status}
                  </span>
                </td>
                <td className="px-3 py-2">
                  {a.kind} · {formatBytes(a.byte_size)}
                </td>
                <td className="max-w-xs truncate px-3 py-2 text-[var(--ink-secondary)]">
                  {a.descriptor.when_to_use || a.description || '—'}
                </td>
                <td
                  title={formatUpdatedMeta(a.updated_at).full}
                  className="whitespace-nowrap px-3 py-2 text-[var(--ink-muted)]"
                >
                  {formatUpdatedMeta(a.updated_at).short}
                </td>
                <td className="px-3 py-2 tabular-nums">{rules.length}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

export function AssetGalleryLens({
  visibleAssets,
  galleryFormat,
  linkedMemoriesByUri,
  onFormatChange,
  onOpenMemory,
  onInspectAsset,
}: {
  visibleAssets: AssetRecord[];
  galleryFormat: 'cards' | 'table';
  linkedMemoriesByUri: Record<string, string[]>;
  onFormatChange: (fmt: 'cards' | 'table') => void;
  onOpenMemory: (key: string) => void;
  onInspectAsset: (a: AssetRecord) => void;
}) {
  return (
    <div className="flex-1 overflow-y-auto p-5">
      <div className="mx-auto max-w-5xl space-y-4">
        <div className="flex items-center justify-between">
          <span className="text-xs font-semibold text-[var(--ink-secondary)]">
            Showing {visibleAssets.length} asset{visibleAssets.length === 1 ? '' : 's'}
          </span>
          <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-xs">
            <button
              onClick={() => onFormatChange('cards')}
              className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 ${
                galleryFormat === 'cards' ? 'bg-[var(--bg-surface)] font-medium shadow-xs' : 'text-[var(--ink-muted)]'
              }`}
            >
              <LayoutGrid className="h-3.5 w-3.5" /> Cards
            </button>
            <button
              onClick={() => onFormatChange('table')}
              className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 ${
                galleryFormat === 'table' ? 'bg-[var(--bg-surface)] font-medium shadow-xs' : 'text-[var(--ink-muted)]'
              }`}
            >
              <List className="h-3.5 w-3.5" /> Table
            </button>
          </div>
        </div>

        {galleryFormat === 'cards' ? (
          <AssetGalleryCards
            visibleAssets={visibleAssets}
            linkedMemoriesByUri={linkedMemoriesByUri}
            onOpenMemory={onOpenMemory}
            onInspectAsset={onInspectAsset}
          />
        ) : (
          <AssetGalleryTable
            visibleAssets={visibleAssets}
            linkedMemoriesByUri={linkedMemoriesByUri}
            onInspectAsset={onInspectAsset}
          />
        )}
      </div>
    </div>
  );
}
