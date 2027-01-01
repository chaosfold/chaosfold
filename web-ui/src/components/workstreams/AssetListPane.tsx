import { Plus, Search } from 'lucide-react';
import { formatBytes } from '../../lib/api';
import type {
  AssetRecord,
  WorkstreamAssetRelation,
  WorkstreamLinkedAsset,
} from '../../types';
import { AssetLinkPicker } from './AssetLinkPicker';
import { healthDotClass, RELATION_FILTERS, RELATION_META } from './linkedAssets';

interface AssetListPaneProps {
  totalLinkedCount: number;
  filteredAssets: WorkstreamLinkedAsset[];
  selectedAssetId: string | null;
  search: string;
  onSearchChange: (value: string) => void;
  relationFilter: 'all' | WorkstreamAssetRelation;
  onRelationFilterChange: (value: 'all' | WorkstreamAssetRelation) => void;
  pickerOpen: boolean;
  pickerQuery: string;
  onPickerQueryChange: (value: string) => void;
  pickerBusy: boolean;
  pickerError?: string | null;
  pickerCandidates: AssetRecord[];
  actionBusy: boolean;
  actionError: string | null;
  onOpenLinkPicker: () => void;
  onClosePicker: () => void;
  onBindAsset: (asset: AssetRecord) => void;
  onSelectAsset: (assetId: string) => void;
}

export function AssetListPane({
  totalLinkedCount,
  filteredAssets,
  selectedAssetId,
  search,
  onSearchChange,
  relationFilter,
  onRelationFilterChange,
  pickerOpen,
  pickerQuery,
  onPickerQueryChange,
  pickerBusy,
  pickerError = null,
  pickerCandidates,
  actionBusy,
  actionError,
  onOpenLinkPicker,
  onClosePicker,
  onBindAsset,
  onSelectAsset,
}: AssetListPaneProps) {
  return (
    <div className="flex w-full shrink-0 flex-col border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] md:w-84 md:border-b-0 md:border-r">
      <div className="space-y-2 border-b border-[var(--border-hairline)] p-3">
        <div className="flex items-center gap-2">
          <div className="relative flex-1">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
            <input
              aria-label="Filter workstream assets"
              value={search}
              onChange={(e) => onSearchChange(e.target.value)}
              placeholder={`Filter ${totalLinkedCount} linked assets…`}
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs"
            />
          </div>
          <button
            type="button"
            onClick={onOpenLinkPicker}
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
              onClick={() => onRelationFilterChange(flt.id)}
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
          <AssetLinkPicker
            query={pickerQuery}
            onQueryChange={onPickerQueryChange}
            busy={pickerBusy}
            error={pickerError}
            actionBusy={actionBusy}
            candidates={pickerCandidates}
            onBind={onBindAsset}
            onClose={onClosePicker}
          />
        )}
      </div>

      <div className="flex-1 space-y-1 overflow-y-auto p-2">
        {filteredAssets.length === 0 ? (
          <div className="rounded-xl border border-dashed border-[var(--border-hairline)] p-5 text-center text-xs text-[var(--ink-muted)]">
            {totalLinkedCount === 0
              ? 'No assets linked to this workstream yet. Click Link Asset above or publish @ws/<name> datasets.'
              : 'No linked assets match the current filter.'}
          </div>
        ) : (
          filteredAssets.map((item) => {
            const active = selectedAssetId === item.asset.id;
            return (
              <button
                key={item.asset.id}
                type="button"
                onClick={() => onSelectAsset(item.asset.id)}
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
  );
}
