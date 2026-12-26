import { DynamicViewBlockList } from './views/DynamicViewBlocks';
import { DynamicViewDetailDrawer } from './views/DynamicViewDetailDrawer';
import { DynamicViewHeader } from './views/DynamicViewHeader';
import { DynamicViewEmptyState, DynamicViewSidebar } from './views/DynamicViewSidebar';
import {
  archiveBrokenDynamicView,
  useDynamicViewCanvas,
  useDynamicViewHub,
} from './views/useDynamicViewCanvas';

export {
  compareCells,
  computeRowKey,
  copyTextWithFallback,
  formatCellValue,
  interpolatePrompt,
  resolveCellTone,
} from './views/viewFormatters';

interface DynamicViewCanvasProps {
  targetUri: string;
  workstreamSlug?: string;
  refreshTick: number;
  onOpenMemory: (key: string) => void;
  onArchived?: () => void;
}

export function DynamicViewCanvas({
  targetUri,
  workstreamSlug,
  refreshTick,
  onOpenMemory,
  onArchived,
}: DynamicViewCanvasProps) {
  const state = useDynamicViewCanvas(targetUri, workstreamSlug, refreshTick);

  const handleArchiveBroken = async (uri: string) => {
    await archiveBrokenDynamicView(uri);
    onArchived?.();
  };

  if (state.error) {
    return (
      <div className="p-6">
        <div className="rounded-2xl border border-rose-500/35 bg-rose-500/8 p-4 text-xs text-rose-700 dark:text-rose-300">
          <div className="font-semibold">Failed to evaluate view ({targetUri})</div>
          <div className="mt-1 font-mono-code">{state.error}</div>
        </div>
      </div>
    );
  }

  if (!state.snapshot) {
    return (
      <div className="flex h-full items-center justify-center p-8 text-xs text-[var(--ink-muted)]">
        Evaluating view snapshot…
      </div>
    );
  }

  return (
    <div className="relative flex h-full overflow-hidden">
      <div className="flex-1 space-y-4 overflow-y-auto p-5">
        <DynamicViewHeader
          snapshot={state.snapshot}
          onArchiveBroken={(uri) => void handleArchiveBroken(uri)}
        />
        <DynamicViewBlockList
          targetUri={targetUri}
          snapshot={state.snapshot}
          filterValues={state.filterValues}
          sortOverride={state.sortOverride}
          selectedRowState={state.selectedRowState}
          collapsedTables={state.collapsedTables}
          onFilterChange={(key, value) =>
            state.setFilterValues((prev) => ({ ...prev, [key]: value }))
          }
          onSortChange={state.setSortOverride}
          onSelectRow={state.setSelectedRowState}
          onToggleCollapse={(blockId, nextCollapsed) =>
            state.setCollapsedTables((prev) => ({ ...prev, [blockId]: nextCollapsed }))
          }
        />
      </div>

      {state.drawerSpec && state.selectedRow && (
        <DynamicViewDetailDrawer
          drawerSpec={state.drawerSpec}
          selectedRow={state.selectedRow}
          activeMemoryKey={state.activeMemoryKey}
          drawerRef={state.drawerRef}
          copiedIdx={state.copiedIdx}
          onCopiedIdx={state.setCopiedIdx}
          onOpenMemory={onOpenMemory}
          onClose={() => state.setSelectedRowState(null)}
        />
      )}
    </div>
  );
}

interface DynamicViewProps {
  initialViewUri?: string | null;
  refreshTick: number;
  onSelectView?: (uri: string) => void;
  onOpenMemory: (key: string) => void;
}

export function DynamicView({
  initialViewUri,
  refreshTick,
  onSelectView,
  onOpenMemory,
}: DynamicViewProps) {
  const hub = useDynamicViewHub(initialViewUri, refreshTick, onSelectView);

  if (hub.views.length === 0) {
    return <DynamicViewEmptyState />;
  }

  return (
    <div className="flex h-full overflow-hidden">
      <DynamicViewSidebar
        viewsCount={hub.views.length}
        navCount={hub.navCount}
        wsCount={hub.wsCount}
        filtered={hub.filtered}
        categoryTree={hub.categoryTree}
        search={hub.search}
        viewMode={hub.viewMode}
        mountFilter={hub.mountFilter}
        collapsedPaths={hub.collapsedPaths}
        selectedUri={hub.selectedUri}
        mobileShowViews={hub.mobileShowViews}
        onSearchChange={hub.setSearch}
        onViewModeChange={hub.setViewMode}
        onMountFilterChange={hub.setMountFilter}
        onToggleFolder={hub.toggleFolder}
        onSelectView={(uri) => {
          hub.setSelectedUri(uri);
          hub.setMobileShowViews(false);
        }}
      />

      <div
        className={`${
          hub.mobileShowViews ? 'hidden md:flex' : 'flex'
        } min-w-0 flex-1 flex-col overflow-hidden`}
      >
        <div className="border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3.5 py-2 md:hidden">
          <button
            type="button"
            aria-label="Browse all views"
            onClick={() => hub.setMobileShowViews(true)}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium text-[var(--ink-secondary)]"
          >
            ← All Views ({hub.filtered.length})
          </button>
        </div>
        <div className="min-w-0 flex-1 overflow-hidden">
          {hub.selectedUri && (
            <DynamicViewCanvas
              targetUri={hub.selectedUri}
              refreshTick={refreshTick}
              onOpenMemory={onOpenMemory}
              onArchived={() => void hub.loadViews()}
            />
          )}
        </div>
      </div>
    </div>
  );
}
