import {
  BarChart3,
  ChevronDown,
  ChevronRight,
  Clock,
  Folder,
  FolderOpen,
  FolderTree,
  Search,
} from 'lucide-react';
import { CLI_BIN } from '../../branding';
import { formatUpdatedMeta } from '../../lib/api';
import { effectiveViewCategory, type ViewCategoryNode } from '../../lib/viewTree';
import type { ViewSummary } from '../../types';

function ViewSummaryCard({
  view,
  active,
  hideCategoryPill,
  onSelect,
}: {
  view: ViewSummary;
  active: boolean;
  hideCategoryPill: boolean;
  onSelect: (uri: string) => void;
}) {
  const dotCls =
    view.health_status === 'passed'
      ? 'bg-emerald-500'
      : view.health_status === 'failed'
        ? 'bg-rose-500'
        : 'bg-slate-400';
  const cat = effectiveViewCategory(view);

  return (
    <button
      type="button"
      onClick={() => onSelect(view.uri)}
      className={`w-full rounded-xl p-2.5 text-left transition ${
        active
          ? 'border border-indigo-500/35 bg-indigo-500/12'
          : 'border border-transparent hover:bg-[var(--bg-canvas)]'
      }`}
    >
      <div className="flex items-center justify-between gap-2">
        <span className="truncate text-xs font-semibold">{view.title}</span>
        <span className={`h-2 w-2 shrink-0 rounded-full ${dotCls}`} />
      </div>
      {(!hideCategoryPill || view.mount === 'ws') && (
        <div className="mt-1 flex flex-wrap items-center gap-1">
          {view.mount === 'ws' && (
            <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[9px] font-semibold uppercase tracking-wide text-amber-800 dark:text-amber-300">
              WS
            </span>
          )}
          {!hideCategoryPill && (
            <span className="truncate rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-secondary)]">
              {cat.replace(/\//g, ' / ')}
            </span>
          )}
        </div>
      )}
      <div className="mt-1 flex items-center justify-between gap-2 font-mono-code text-[10px] text-[var(--ink-muted)]">
        <span className="truncate">
          {view.shorthand} · v{view.version}
        </span>
        <span title={formatUpdatedMeta(view.updated_at).full} className="shrink-0">
          {formatUpdatedMeta(view.updated_at).short}
        </span>
      </div>
    </button>
  );
}

function ViewCategoryBranch({
  node,
  depth,
  selectedUri,
  collapsedPaths,
  onToggleFolder,
  onSelectView,
}: {
  node: ViewCategoryNode;
  depth: number;
  selectedUri: string | null;
  collapsedPaths: Set<string>;
  onToggleFolder: (path: string) => void;
  onSelectView: (uri: string) => void;
}) {
  const collapsed = collapsedPaths.has(node.path);
  return (
    <div className="space-y-0.5">
      <button
        type="button"
        onClick={() => onToggleFolder(node.path)}
        aria-expanded={!collapsed}
        style={{ paddingLeft: `${depth * 12 + 8}px` }}
        className="flex w-full items-center justify-between gap-1.5 rounded-lg py-1.5 pr-2 text-left text-xs font-medium text-[var(--ink-secondary)] transition hover:bg-[var(--bg-canvas)] hover:text-[var(--ink-primary)]"
      >
        <span className="flex min-w-0 items-center gap-1.5">
          {collapsed ? (
            <ChevronRight className="h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
          ) : (
            <ChevronDown className="h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
          )}
          {collapsed ? (
            <Folder className="h-3.5 w-3.5 shrink-0 text-indigo-500/80" />
          ) : (
            <FolderOpen className="h-3.5 w-3.5 shrink-0 text-indigo-500" />
          )}
          <span className="truncate">{node.name}</span>
        </span>
        <span className="shrink-0 rounded-full bg-[var(--bg-subtle)] px-1.5 py-0.5 font-mono-code text-[10px] text-[var(--ink-muted)]">
          {node.totalCount}
        </span>
      </button>
      {!collapsed && (
        <div className="space-y-0.5">
          {node.children.map((child) => (
            <ViewCategoryBranch
              key={child.path}
              node={child}
              depth={depth + 1}
              selectedUri={selectedUri}
              collapsedPaths={collapsedPaths}
              onToggleFolder={onToggleFolder}
              onSelectView={onSelectView}
            />
          ))}
          {node.views.length > 0 && (
            <div style={{ paddingLeft: `${(depth + 1) * 12}px` }} className="space-y-1">
              {node.views.map((v) => (
                <ViewSummaryCard
                  key={v.id}
                  view={v}
                  active={v.uri === selectedUri}
                  hideCategoryPill={true}
                  onSelect={onSelectView}
                />
              ))}
            </div>
          )}
        </div>
      )}
    </div>
  );
}

export function DynamicViewEmptyState() {
  return (
    <div className="flex h-full items-center justify-center p-8">
      <div className="max-w-lg space-y-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-6 text-center">
        <div className="mx-auto flex h-10 w-10 items-center justify-center rounded-xl bg-indigo-500/12 text-indigo-600 dark:text-indigo-400">
          <BarChart3 className="h-5 w-5" />
        </div>
        <h2 className="text-sm font-bold">No Dynamic Views Yet</h2>
        <p className="text-xs leading-relaxed text-[var(--ink-secondary)]">
          Generate and publish assertion-guarded views over{' '}
          <code className="font-mono-code">{CLI_BIN} data</code> tables via{' '}
          <code className="font-mono-code">{CLI_BIN} view scaffold @ws/&lt;name&gt; --mount ws</code> and{' '}
          <code className="font-mono-code">
            {CLI_BIN} view put @ws/&lt;name&gt; --mount ws --category &quot;Domain/Topic&quot; --file ./view.json
          </code>.
        </p>
      </div>
    </div>
  );
}

export interface DynamicViewSidebarProps {
  viewsCount: number;
  navCount: number;
  wsCount: number;
  filtered: ViewSummary[];
  categoryTree: ViewCategoryNode[];
  search: string;
  viewMode: 'recent' | 'categories';
  mountFilter: 'all' | 'nav' | 'ws';
  collapsedPaths: Set<string>;
  selectedUri: string | null;
  mobileShowViews: boolean;
  onSearchChange: (val: string) => void;
  onViewModeChange: (mode: 'recent' | 'categories') => void;
  onMountFilterChange: (filter: 'all' | 'nav' | 'ws') => void;
  onToggleFolder: (path: string) => void;
  onSelectView: (uri: string) => void;
}

export function DynamicViewSidebar({
  viewsCount,
  navCount,
  wsCount,
  filtered,
  categoryTree,
  search,
  viewMode,
  mountFilter,
  collapsedPaths,
  selectedUri,
  mobileShowViews,
  onSearchChange,
  onViewModeChange,
  onMountFilterChange,
  onToggleFolder,
  onSelectView,
}: DynamicViewSidebarProps) {
  return (
    <aside
      className={`${
        mobileShowViews ? 'flex' : 'hidden md:flex'
      } w-full shrink-0 flex-col border-r border-[var(--border-hairline)] bg-[var(--bg-surface)] md:w-72`}
    >
      <div className="space-y-2 border-b border-[var(--border-hairline)] p-3">
        <div className="flex items-center justify-between gap-2">
          <div className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
            Views ({filtered.length})
          </div>
          <div
            role="group"
            aria-label="View list organization"
            className="inline-flex items-center rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[10px] font-medium"
          >
            <button
              type="button"
              aria-pressed={viewMode === 'recent'}
              onClick={() => onViewModeChange('recent')}
              className={`inline-flex items-center gap-1 rounded-md px-2 py-0.5 transition ${
                viewMode === 'recent'
                  ? 'bg-indigo-500/15 text-indigo-700 dark:text-indigo-300'
                  : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
              }`}
            >
              <Clock className="h-3 w-3" />
              Recent
            </button>
            <button
              type="button"
              aria-label="Smart Categories"
              aria-pressed={viewMode === 'categories'}
              onClick={() => onViewModeChange('categories')}
              className={`inline-flex items-center gap-1 rounded-md px-2 py-0.5 transition ${
                viewMode === 'categories'
                  ? 'bg-indigo-500/15 text-indigo-700 dark:text-indigo-300'
                  : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
              }`}
            >
              <FolderTree className="h-3 w-3" />
              Categories
            </button>
          </div>
        </div>

        <div className="relative">
          <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
          <input
            value={search}
            onChange={(e) => onSearchChange(e.target.value)}
            placeholder="Filter views or categories…"
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs"
          />
        </div>

        <div className="flex items-center gap-1 text-[10px]">
          {(
            [
              ['all', `All (${viewsCount})`],
              ['nav', `Nav (${navCount})`],
              ['ws', `WS (${wsCount})`],
            ] as const
          ).map(([key, label]) => (
            <button
              key={key}
              type="button"
              aria-pressed={mountFilter === key}
              onClick={() => onMountFilterChange(key)}
              className={`rounded-md px-2 py-0.5 font-medium transition ${
                mountFilter === key
                  ? 'bg-[var(--ink-primary)] text-[var(--bg-canvas)]'
                  : 'bg-[var(--bg-canvas)] text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
              }`}
            >
              {label}
            </button>
          ))}
        </div>
      </div>

      <div className="flex-1 space-y-1 overflow-y-auto p-2">
        {filtered.length === 0 ? (
          <div className="px-2 py-6 text-center text-xs text-[var(--ink-muted)]">
            No views match the current filter.
          </div>
        ) : viewMode === 'recent' ? (
          filtered.map((v) => (
            <ViewSummaryCard
              key={v.id}
              view={v}
              active={v.uri === selectedUri}
              hideCategoryPill={false}
              onSelect={onSelectView}
            />
          ))
        ) : (
          categoryTree.map((node) => (
            <ViewCategoryBranch
              key={node.path}
              node={node}
              depth={0}
              selectedUri={selectedUri}
              collapsedPaths={collapsedPaths}
              onToggleFolder={onToggleFolder}
              onSelectView={onSelectView}
            />
          ))
        )}
      </div>
    </aside>
  );
}
