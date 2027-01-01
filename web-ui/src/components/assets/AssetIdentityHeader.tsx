import { Clock, Edit3, Folder, RefreshCw } from 'lucide-react';
import { formatBytes, formatUpdatedMeta } from '../../lib/api';
import type { AssetHealth, AssetRecord } from '../../types';
import { effectiveVirtualPath, healthBadgeStyle } from './assetTree';

function VirtualFolderBar({
  asset,
  movingFolder,
  moveTargetPath,
  moveBusy,
  onStartMove,
  onMoveTargetChange,
  onSaveMove,
  onCancelMove,
}: {
  asset: AssetRecord;
  movingFolder: boolean;
  moveTargetPath: string;
  moveBusy?: boolean;
  onStartMove: () => void;
  onMoveTargetChange: (val: string) => void;
  onSaveMove: () => void;
  onCancelMove: () => void;
}) {
  return (
    <div className="mt-3 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-indigo-500/20 bg-indigo-500/6 px-3 py-2 text-xs">
      <div className="flex min-w-0 items-center gap-1.5">
        <Folder className="h-3.5 w-3.5 shrink-0 text-indigo-500" />
        <span className="text-[var(--ink-muted)]">Virtual Folder:</span>
        <span className="truncate font-semibold text-indigo-700 dark:text-indigo-300">
          {effectiveVirtualPath(asset)}
        </span>
        <span className="text-[10px] text-[var(--ink-muted)]">
          (logical only · physical path unchanged)
        </span>
      </div>
      {movingFolder ? (
        <div className="flex items-center gap-1.5">
          <input
            list="wb-virtual-folders"
            aria-label="Move virtual folder path"
            value={moveTargetPath}
            onChange={(e) => onMoveTargetChange(e.target.value)}
            placeholder="e.g. Engineering/Benchmarks/Latency"
            className="w-52 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
          />
          <button
            disabled={moveBusy}
            onClick={onSaveMove}
            className="rounded-lg bg-indigo-600 px-2.5 py-1 text-xs font-medium text-white hover:bg-indigo-500 disabled:opacity-50"
          >
            {moveBusy ? 'Saving…' : 'Save Move'}
          </button>
          <button
            onClick={onCancelMove}
            className="rounded-lg border border-[var(--border-hairline)] px-2 py-1 text-xs"
          >
            Cancel
          </button>
        </div>
      ) : (
        <button
          onClick={onStartMove}
          className="shrink-0 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] font-medium hover:border-indigo-400"
        >
          Move Folder
        </button>
      )}
    </div>
  );
}

export interface AssetIdentityHeaderProps {
  asset: AssetRecord;
  health?: AssetHealth;
  refreshingAsset: boolean;
  lifecycleBusy?: boolean;
  moveBusy?: boolean;
  actionError?: string | null;
  movingFolder: boolean;
  moveTargetPath: string;
  onRefresh: () => void;
  onEditCard: () => void;
  onLifecycle: (action: 'disable' | 'enable' | 'deprecate') => void;
  onStartMove: () => void;
  onMoveTargetChange: (val: string) => void;
  onSaveMove: () => void;
  onCancelMove: () => void;
}

export function AssetIdentityHeader({
  asset,
  health,
  refreshingAsset,
  lifecycleBusy,
  moveBusy,
  actionError,
  movingFolder,
  moveTargetPath,
  onRefresh,
  onEditCard,
  onLifecycle,
  onStartMove,
  onMoveTargetChange,
  onSaveMove,
  onCancelMove,
}: AssetIdentityHeaderProps) {
  return (
    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5">
      <div className="flex items-start justify-between gap-2">
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2 text-xs">
          <span className="rounded-full bg-sky-500/15 px-2.5 py-0.5 font-medium text-sky-700 dark:text-sky-300">
            {asset.kind}
          </span>
          <span className="rounded-full bg-indigo-500/12 px-2.5 py-0.5 font-medium text-indigo-700 dark:text-indigo-300">
            {asset.descriptor.granularity}
          </span>
          <span
            className={`rounded-full px-2.5 py-0.5 font-medium ${
              asset.descriptor.catalog_status === 'described'
                ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                : 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
            }`}
          >
            {asset.descriptor.catalog_status === 'described'
              ? 'Data Card Ready'
              : 'Auto-Indexed · Needs Data Card'}
          </span>
          {health && (
            <span
              title={health.detail}
              className={`rounded-full px-2.5 py-0.5 font-medium ${healthBadgeStyle(health.status).cls}`}
            >
              {healthBadgeStyle(health.status).label}
            </span>
          )}
          <span className="truncate font-mono-code text-[var(--ink-muted)]">{asset.uri}</span>
          <span
            title={formatUpdatedMeta(asset.updated_at).full}
            className="inline-flex shrink-0 items-center gap-1 rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[11px] font-medium text-[var(--ink-muted)]"
          >
            <Clock className="h-3 w-3 shrink-0" />
            {formatUpdatedMeta(asset.updated_at).short}
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {asset.source_url && (
            <button
              disabled={refreshingAsset}
              onClick={onRefresh}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium hover:border-indigo-400"
            >
              <RefreshCw className="h-3.5 w-3.5" /> Refresh
            </button>
          )}
          <button
            onClick={onEditCard}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium hover:border-indigo-400 hover:text-indigo-600"
          >
            <Edit3 className="h-3.5 w-3.5" /> Edit Data Card
          </button>
          {asset.verification_status === 'disabled' || asset.verification_status === 'deprecated' ? (
            <button
              disabled={lifecycleBusy}
              onClick={() => onLifecycle('enable')}
              className="rounded-lg bg-emerald-600 px-2.5 py-1 text-xs font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
            >
              Enable
            </button>
          ) : (
            <>
              <button
                disabled={lifecycleBusy}
                onClick={() => onLifecycle('disable')}
                className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium hover:border-amber-400 disabled:opacity-50"
              >
                Disable
              </button>
              <button
                disabled={lifecycleBusy}
                onClick={() => onLifecycle('deprecate')}
                className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium text-rose-600 hover:border-rose-400 disabled:opacity-50 dark:text-rose-400"
              >
                Deprecate
              </button>
            </>
          )}
        </div>
      </div>

      <h2 className="mt-2 text-lg font-bold">{asset.title}</h2>
      {asset.description && (
        <p className="mt-1 text-xs text-[var(--ink-secondary)]">{asset.description}</p>
      )}

      {actionError && (
        <div
          role="alert"
          className="mt-3 rounded-xl border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-xs text-rose-700 dark:text-rose-300"
        >
          {actionError}
        </div>
      )}

      <VirtualFolderBar
        asset={asset}
        movingFolder={movingFolder}
        moveTargetPath={moveTargetPath}
        moveBusy={moveBusy}
        onStartMove={onStartMove}
        onMoveTargetChange={onMoveTargetChange}
        onSaveMove={onSaveMove}
        onCancelMove={onCancelMove}
      />

      <div className="mt-3 grid gap-2 rounded-xl bg-[var(--bg-canvas)] p-3 text-[11px] sm:grid-cols-3">
        <div>
          <span className="text-[var(--ink-muted)]">Original Physical Path / URL</span>
          <div className="font-mono-code mt-0.5 truncate">
            {asset.source_url || asset.remote_prefix}
          </div>
        </div>
        <div>
          <span className="text-[var(--ink-muted)]">Size / Objects</span>
          <div className="mt-0.5 font-medium">
            {formatBytes(asset.byte_size)} · {asset.object_count} obj
          </div>
        </div>
        <div>
          <span className="text-[var(--ink-muted)]">MIME / Status</span>
          <div className="mt-0.5 font-medium">
            {asset.mime_type || 'unknown'} · {asset.verification_status}
          </div>
        </div>
      </div>
    </div>
  );
}
