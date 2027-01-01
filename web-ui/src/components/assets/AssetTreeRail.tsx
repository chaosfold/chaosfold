import {
  ChevronDown,
  ChevronRight,
  Edit3,
  Folder,
  FolderOpen,
  Search,
  X,
} from 'lucide-react';
import { formatBytes, formatUpdatedMeta } from '../../lib/api';
import type { AssetHealth, AssetRecord, VirtualTreeNode } from '../../types';
import type { FlatAssetGroup, GroupByMode } from './assetTree';

function AssetRowButton({
  asset,
  selected,
  govCount,
  health,
  onSelect,
}: {
  asset: AssetRecord;
  selected: boolean;
  govCount: number;
  health?: AssetHealth;
  onSelect: (a: AssetRecord) => void;
}) {
  const described = asset.descriptor.catalog_status === 'described';
  const warnHealth = health && health.status !== 'ready' && health.status !== 'cloud_ready';

  return (
    <button
      onClick={() => onSelect(asset)}
      className={`w-full rounded-xl p-2 text-left text-xs transition ${
        selected ? 'border border-indigo-500/35 bg-indigo-500/12' : 'hover:bg-[var(--bg-canvas)]'
      }`}
    >
      <div className="flex items-center justify-between gap-1.5">
        <div className="flex min-w-0 items-center gap-1.5">
          <span
            title={described ? 'Data Card described' : 'Auto-indexed (needs Data Card)'}
            className={`h-2 w-2 shrink-0 rounded-full ${
              described ? 'bg-emerald-500' : 'bg-amber-500'
            }`}
          />
          <span className="truncate font-semibold">{asset.title}</span>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {warnHealth && <span title={health.detail} className="h-1.5 w-1.5 rounded-full bg-rose-500" />}
          {(asset.verification_status === 'disabled' || asset.verification_status === 'deprecated') && (
            <span
              className={`rounded px-1.5 py-0.5 text-[9px] font-semibold uppercase ${
                asset.verification_status === 'deprecated'
                  ? 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
                  : 'bg-amber-500/15 text-amber-800 dark:text-amber-300'
              }`}
            >
              {asset.verification_status}
            </span>
          )}
          <span className="rounded bg-sky-500/15 px-1.5 py-0.5 text-[9px] font-semibold uppercase text-sky-700 dark:text-sky-300">
            {asset.descriptor.granularity === 'collection' ? 'col' : 'art'}
          </span>
        </div>
      </div>
      <div className="mt-0.5 truncate font-mono-code text-[10px] text-[var(--ink-muted)]">
        {asset.uri}
      </div>
      <div className="mt-1 flex items-center justify-between text-[10px] text-[var(--ink-muted)]">
        <span>
          {asset.kind} · {formatBytes(asset.byte_size)}
          {govCount > 0 ? ` · ${govCount} rule${govCount > 1 ? 's' : ''}` : ''}
        </span>
        <span title={formatUpdatedMeta(asset.updated_at).full}>
          {formatUpdatedMeta(asset.updated_at).short}
        </span>
      </div>
    </button>
  );
}

function AssetTreeBranch({
  node,
  depth,
  collapsedGroups,
  activeGroupFilter,
  selectedAssetId,
  linkedMemoriesByUri,
  healthById,
  onToggleGroup,
  onStartRename,
  onToggleFilter,
  onSelectAsset,
}: {
  node: VirtualTreeNode;
  depth: number;
  collapsedGroups: Record<string, boolean>;
  activeGroupFilter: string | null;
  selectedAssetId?: string;
  linkedMemoriesByUri: Record<string, string[]>;
  healthById: Record<string, AssetHealth>;
  onToggleGroup: (key: string) => void;
  onStartRename: (path: string) => void;
  onToggleFilter: (path: string) => void;
  onSelectAsset: (a: AssetRecord) => void;
}) {
  const collapsed = Boolean(collapsedGroups[node.path]);
  const isFiltered = activeGroupFilter === node.path;

  return (
    <div className="space-y-1">
      <div
        style={{ paddingLeft: depth * 12 }}
        className="group flex items-center justify-between gap-1 rounded-lg px-1.5 py-1 text-[11px] hover:bg-[var(--bg-canvas)]"
      >
        <button
          onClick={() => onToggleGroup(node.path)}
          className="flex min-w-0 flex-1 items-center gap-1.5 text-left font-semibold text-[var(--ink-secondary)]"
        >
          {collapsed ? <ChevronRight className="h-3.5 w-3.5 shrink-0" /> : <ChevronDown className="h-3.5 w-3.5 shrink-0" />}
          {collapsed ? (
            <Folder className="h-3.5 w-3.5 shrink-0 text-indigo-500" />
          ) : (
            <FolderOpen className="h-3.5 w-3.5 shrink-0 text-indigo-500" />
          )}
          <span className="truncate">{node.name}</span>
        </button>
        <div className="flex shrink-0 items-center gap-1">
          <button
            onClick={() => onStartRename(node.path)}
            title={`Rename virtual folder ${node.path}`}
            className="rounded p-0.5 text-[var(--ink-muted)] opacity-70 hover:bg-[var(--bg-subtle)] hover:text-indigo-600 hover:opacity-100"
          >
            <Edit3 className="h-3 w-3" />
          </button>
          <button
            onClick={() => onToggleFilter(node.path)}
            title={`Filter main view to ${node.path}`}
            className={`rounded-full px-1.5 py-0.5 text-[10px] tabular-nums transition ${
              isFiltered
                ? 'bg-indigo-600 text-white'
                : 'bg-[var(--bg-subtle)] text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
            }`}
          >
            {node.asset_count}
          </button>
        </div>
      </div>
      {!collapsed && (
        <div className="space-y-1">
          {node.children.map((ch) => (
            <AssetTreeBranch
              key={ch.path}
              node={ch}
              depth={depth + 1}
              collapsedGroups={collapsedGroups}
              activeGroupFilter={activeGroupFilter}
              selectedAssetId={selectedAssetId}
              linkedMemoriesByUri={linkedMemoriesByUri}
              healthById={healthById}
              onToggleGroup={onToggleGroup}
              onStartRename={onStartRename}
              onToggleFilter={onToggleFilter}
              onSelectAsset={onSelectAsset}
            />
          ))}
          {node.assets.length > 0 && (
            <div style={{ paddingLeft: (depth + 1) * 12 }} className="space-y-1">
              {node.assets.map((a) => (
                <AssetRowButton
                  key={a.id}
                  asset={a}
                  selected={selectedAssetId === a.id}
                  govCount={(linkedMemoriesByUri[a.uri] ?? []).length}
                  health={healthById[a.id]}
                  onSelect={onSelectAsset}
                />
              ))}
            </div>
          )}
        </div>
      )}
    </div>
  );
}

export interface AssetTreeRailProps {
  aQuery: string;
  aKind: string;
  includeInactive: boolean;
  groupBy: GroupByMode;
  collapsedGroups: Record<string, boolean>;
  activeGroupFilter: string | null;
  renameFrom: string | null;
  renameTo: string;
  renameBusy?: boolean;
  renameError?: string | null;
  loadError?: string | null;
  smartTreeRoot: VirtualTreeNode;
  flatGroups: FlatAssetGroup[];
  selectedAssetId?: string;
  linkedMemoriesByUri: Record<string, string[]>;
  healthById: Record<string, AssetHealth>;
  onQueryChange: (val: string) => void;
  onKindChange: (kind: string) => void;
  onToggleInactive: () => void;
  onGroupByChange: (mode: GroupByMode) => void;
  onToggleGroup: (key: string) => void;
  onToggleFilter: (key: string) => void;
  onStartRename: (path: string) => void;
  onCancelRename: () => void;
  onRenameToChange: (val: string) => void;
  onSubmitRename: () => void;
  onRetryLoad?: () => void;
  onSelectAsset: (a: AssetRecord) => void;
}

function FlatAssetGroupList({
  flatGroups,
  collapsedGroups,
  activeGroupFilter,
  selectedAssetId,
  linkedMemoriesByUri,
  healthById,
  onToggleGroup,
  onToggleFilter,
  onSelectAsset,
}: {
  flatGroups: FlatAssetGroup[];
  collapsedGroups: Record<string, boolean>;
  activeGroupFilter: string | null;
  selectedAssetId?: string;
  linkedMemoriesByUri: Record<string, string[]>;
  healthById: Record<string, AssetHealth>;
  onToggleGroup: (key: string) => void;
  onToggleFilter: (key: string) => void;
  onSelectAsset: (a: AssetRecord) => void;
}) {
  return (
    <>
      {flatGroups.map((group) => {
        const collapsed = Boolean(collapsedGroups[group.key]);
        const isFiltered = activeGroupFilter === group.key;
        return (
          <div key={group.key} className="space-y-1">
            <div className="flex items-center justify-between gap-1 rounded-lg px-1.5 py-1 text-[11px] hover:bg-[var(--bg-canvas)]">
              <button
                onClick={() => onToggleGroup(group.key)}
                className="flex min-w-0 flex-1 items-center gap-1.5 text-left font-semibold text-[var(--ink-secondary)]"
              >
                {collapsed ? <ChevronRight className="h-3.5 w-3.5 shrink-0" /> : <ChevronDown className="h-3.5 w-3.5 shrink-0" />}
                {collapsed ? (
                  <Folder className="h-3.5 w-3.5 shrink-0 text-indigo-500" />
                ) : (
                  <FolderOpen className="h-3.5 w-3.5 shrink-0 text-indigo-500" />
                )}
                <span className="truncate">{group.label}</span>
              </button>
              <button
                onClick={() => onToggleFilter(group.key)}
                title={`Filter main view to ${group.label}`}
                className={`shrink-0 rounded-full px-1.5 py-0.5 text-[10px] tabular-nums transition ${
                  isFiltered
                    ? 'bg-indigo-600 text-white'
                    : 'bg-[var(--bg-subtle)] text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                }`}
              >
                {group.items.length}
              </button>
            </div>
            {!collapsed && (
              <div className="space-y-1 pl-3">
                {group.items.map((a) => (
                  <AssetRowButton
                    key={a.id}
                    asset={a}
                    selected={selectedAssetId === a.id}
                    govCount={(linkedMemoriesByUri[a.uri] ?? []).length}
                    health={healthById[a.id]}
                    onSelect={onSelectAsset}
                  />
                ))}
              </div>
            )}
          </div>
        );
      })}
    </>
  );
}

function RenameFolderBanner({
  renameFrom,
  renameTo,
  renameBusy,
  renameError,
  onCancelRename,
  onRenameToChange,
  onSubmitRename,
}: {
  renameFrom: string;
  renameTo: string;
  renameBusy?: boolean;
  renameError?: string | null;
  onCancelRename: () => void;
  onRenameToChange: (val: string) => void;
  onSubmitRename: () => void;
}) {
  return (
    <div className="space-y-1.5 border-b border-indigo-500/25 bg-indigo-500/8 p-2.5 text-[11px]">
      <div className="flex items-center justify-between">
        <span className="font-semibold text-indigo-700 dark:text-indigo-300">
          Rename Virtual Folder (logical only)
        </span>
        <button onClick={onCancelRename} className="rounded p-0.5 hover:bg-[var(--bg-subtle)]">
          <X className="h-3 w-3" />
        </button>
      </div>
      <div className="truncate font-mono-code text-[10px] text-[var(--ink-muted)]">
        From: {renameFrom}
      </div>
      <div className="flex gap-1.5">
        <input
          aria-label="New virtual folder path"
          value={renameTo}
          onChange={(e) => onRenameToChange(e.target.value)}
          placeholder="New folder path (e.g. Engineering/Benchmarks)"
          className="min-w-0 flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
        />
        <button
          disabled={renameBusy}
          onClick={onSubmitRename}
          className="rounded-lg bg-indigo-600 px-2.5 py-1 text-xs font-medium text-white hover:bg-indigo-500 disabled:opacity-50"
        >
          {renameBusy ? 'Renaming…' : 'Rename'}
        </button>
      </div>
      {renameError && (
        <div
          role="alert"
          className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-2 py-1 text-[11px] text-rose-700 dark:text-rose-300"
        >
          {renameError}
        </div>
      )}
    </div>
  );
}

export function AssetTreeRail(props: AssetTreeRailProps) {
  return (
    <aside className="flex max-h-64 w-full shrink-0 flex-col border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] md:max-h-none md:w-84 md:border-b-0 md:border-r">
      <div className="space-y-2 border-b border-[var(--border-hairline)] p-3">
        <div className="relative">
          <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
          <input
            value={props.aQuery}
            onChange={(e) => props.onQueryChange(e.target.value)}
            placeholder="Search assets, URIs, aliases…"
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs"
          />
        </div>

        <div className="flex items-center justify-between gap-1 text-[10px]">
          <span className="font-semibold uppercase tracking-wider text-[var(--ink-muted)]">Group</span>
          <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5">
            {(['tree', 'kind', 'tag', 'status'] as const).map((m) => (
              <button
                key={m}
                onClick={() => props.onGroupByChange(m)}
                className={`rounded-md px-2 py-0.5 capitalize transition ${
                  props.groupBy === m
                    ? 'bg-[var(--bg-surface)] font-semibold shadow-xs'
                    : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                }`}
              >
                {m}
              </button>
            ))}
          </div>
        </div>

        <div className="flex flex-wrap gap-1 text-[10px]">
          {[
            '',
            'structured_dataset',
            'structured_json',
            'raw_blob',
            'sqlite_table',
            'parquet_dataset',
            'external_prefix',
          ].map((k) => (
            <button
              key={k || 'all'}
              onClick={() => props.onKindChange(k)}
              className={`rounded-full px-2 py-0.5 ${
                props.aKind === k ? 'bg-[var(--ink-primary)] text-[var(--bg-surface)]' : 'bg-[var(--bg-subtle)]'
              }`}
            >
              {k || 'all'}
            </button>
          ))}
        </div>

        <div className="flex items-center justify-between pt-0.5 text-[10px]">
          <span className="font-semibold uppercase tracking-wider text-[var(--ink-muted)]">Lifecycle</span>
          <button
            type="button"
            aria-pressed={props.includeInactive}
            onClick={props.onToggleInactive}
            className={`rounded-full px-2 py-0.5 font-medium transition ${
              props.includeInactive
                ? 'bg-indigo-600 text-white'
                : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
            }`}
          >
            {props.includeInactive ? 'Showing inactive' : 'Show inactive'}
          </button>
        </div>
      </div>

      {props.renameFrom && (
        <RenameFolderBanner
          renameFrom={props.renameFrom}
          renameTo={props.renameTo}
          renameBusy={props.renameBusy}
          renameError={props.renameError}
          onCancelRename={props.onCancelRename}
          onRenameToChange={props.onRenameToChange}
          onSubmitRename={props.onSubmitRename}
        />
      )}

      {props.loadError && (
        <div
          role="alert"
          className="m-2 flex items-center justify-between gap-2 rounded-xl border border-rose-500/35 bg-rose-500/10 px-2.5 py-2 text-[11px] text-rose-700 dark:text-rose-300"
        >
          <span className="min-w-0 break-words">{props.loadError}</span>
          {props.onRetryLoad && (
            <button
              type="button"
              onClick={props.onRetryLoad}
              className="shrink-0 rounded-md border border-rose-500/40 px-2 py-0.5 font-medium hover:bg-rose-500/15"
            >
              Retry
            </button>
          )}
        </div>
      )}

      <div className="flex-1 space-y-1.5 overflow-y-auto p-2">
        {props.groupBy === 'tree' ? (
          props.smartTreeRoot.children.map((child) => (
            <AssetTreeBranch
              key={child.path}
              node={child}
              depth={0}
              collapsedGroups={props.collapsedGroups}
              activeGroupFilter={props.activeGroupFilter}
              selectedAssetId={props.selectedAssetId}
              linkedMemoriesByUri={props.linkedMemoriesByUri}
              healthById={props.healthById}
              onToggleGroup={props.onToggleGroup}
              onStartRename={props.onStartRename}
              onToggleFilter={props.onToggleFilter}
              onSelectAsset={props.onSelectAsset}
            />
          ))
        ) : (
          <FlatAssetGroupList
            flatGroups={props.flatGroups}
            collapsedGroups={props.collapsedGroups}
            activeGroupFilter={props.activeGroupFilter}
            selectedAssetId={props.selectedAssetId}
            linkedMemoriesByUri={props.linkedMemoriesByUri}
            healthById={props.healthById}
            onToggleGroup={props.onToggleGroup}
            onToggleFilter={props.onToggleFilter}
            onSelectAsset={props.onSelectAsset}
          />
        )}
      </div>
    </aside>
  );
}
