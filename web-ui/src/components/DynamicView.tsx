import { useEffect, useRef, useState, type MutableRefObject } from 'react';
import { Archive } from 'lucide-react';
import { ApiError, getActiveSpace } from '../lib/api';
import { useLatestRequest } from '../lib/useLatestRequest';
import { DynamicViewBlockList } from './views/DynamicViewBlocks';
import { DynamicViewDetailDrawer } from './views/DynamicViewDetailDrawer';
import { DynamicViewHeader } from './views/DynamicViewHeader';
import { DynamicViewEmptyState, DynamicViewSidebar } from './views/DynamicViewSidebar';
import {
  archiveBrokenDynamicView,
  type BrokenViewValidation,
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

function DynamicViewErrorPanel({
  targetUri,
  error,
  brokenValidation,
  archiving,
  archiveError,
  onArchiveBroken,
}: {
  targetUri: string;
  error: string;
  brokenValidation: BrokenViewValidation | null;
  archiving: boolean;
  archiveError: string | null;
  onArchiveBroken: (uri: string, revision: string) => void;
}) {
  return (
    <div className="p-6">
      <div
        role="alert"
        className="space-y-3 rounded-2xl border border-rose-500/35 bg-rose-500/8 p-4 text-xs text-rose-700 dark:text-rose-300"
      >
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="min-w-0">
            <div className="font-semibold">Failed to evaluate view ({targetUri})</div>
            <div className="mt-1 font-mono-code">{error}</div>
          </div>
          {brokenValidation?.archivable && (
            <button
              type="button"
              disabled={archiving}
              onClick={() => onArchiveBroken(brokenValidation.uri, brokenValidation.revision)}
              className="inline-flex shrink-0 items-center gap-1.5 rounded-xl border border-rose-500/35 bg-rose-500/12 px-3 py-1.5 text-xs font-semibold text-rose-700 hover:bg-rose-500/20 disabled:cursor-not-allowed disabled:opacity-50 dark:text-rose-300"
            >
              <Archive className="h-3.5 w-3.5" />
              {archiving ? 'Archiving…' : 'Archive Broken View'}
            </button>
          )}
        </div>
        {brokenValidation && brokenValidation.diagnostics.length > 0 && (
          <ul className="space-y-1.5 border-t border-rose-500/20 pt-2.5">
            {brokenValidation.diagnostics.map((d, idx) => (
              <li
                key={`${d.code}-${d.path}-${idx}`}
                className="rounded-lg border border-rose-500/20 bg-[var(--bg-surface)]/70 px-3 py-2"
              >
                <div className="flex flex-wrap items-center gap-2 font-mono-code text-[11px]">
                  <span className="font-semibold">{d.code}</span>
                  {d.path && <span className="opacity-75">{d.path}</span>}
                </div>
                <div className="mt-0.5 text-[11px]">{d.message}</div>
                {d.fix_hint && <div className="mt-0.5 text-[11px] opacity-80">Hint: {d.fix_hint}</div>}
              </li>
            ))}
          </ul>
        )}
        {archiveError && (
          <div className="rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-amber-900 dark:text-amber-200">
            {archiveError}
          </div>
        )}
      </div>
    </div>
  );
}

interface DynamicViewCanvasProps {
  targetUri: string;
  workstreamSlug?: string;
  refreshTick: number;
  scopeGen?: number;
  onOpenMemory: (key: string) => void;
  onArchived?: (uri: string) => void;
}

function addSuppressedToken(map: Map<string, Set<symbol>>, uri: string, token: symbol) {
  let set = map.get(uri);
  if (!set) {
    set = new Set();
    map.set(uri, set);
  }
  set.add(token);
}

function removeSuppressedToken(map: Map<string, Set<symbol>>, uri: string, token: symbol) {
  const set = map.get(uri);
  if (!set) return;
  set.delete(token);
  if (set.size === 0) map.delete(uri);
}

function useArchiveBrokenAction(
  targetUri: string,
  scopeGen: number,
  suppressedUrisRef: MutableRefObject<Map<string, Set<symbol>>>,
  onArchived?: (uri: string) => void,
  onConflictReload?: () => void
) {
  const [archiving, setArchiving] = useState(false);
  const [archiveError, setArchiveError] = useState<string | null>(null);
  const archiveGuard = useLatestRequest();
  const archiveTokenRef = useRef<symbol | null>(null);
  const sessionEntriesRef = useRef<Array<{ uri: string; token: symbol }>>([]);
  const activeUriRef = useRef(targetUri);
  activeUriRef.current = targetUri;
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;

  useEffect(() => {
    archiveGuard.invalidate();
    archiveTokenRef.current = null;
    const visitEntries: Array<{ uri: string; token: symbol }> = [];
    sessionEntriesRef.current = visitEntries;
    setArchiving(false);
    setArchiveError(null);
    return () => {
      for (const entry of visitEntries) {
        removeSuppressedToken(suppressedUrisRef.current, entry.uri, entry.token);
      }
    };
  }, [targetUri, scopeGen, archiveGuard, suppressedUrisRef]);

  const handleArchiveBroken = async (uri: string, expectedRevision?: string) => {
    if (archiveTokenRef.current !== null) return;
    const token = Symbol('archive');
    const originSpace = getActiveSpace();
    const originScopeGen = scopeGenRef.current;
    const originTargetUri = activeUriRef.current;
    const ticket = archiveGuard.begin();
    const isAlive = () =>
      archiveTokenRef.current === token &&
      archiveGuard.isCurrent(ticket) &&
      getActiveSpace() === originSpace &&
      scopeGenRef.current === originScopeGen &&
      activeUriRef.current === originTargetUri;
    archiveTokenRef.current = token;
    sessionEntriesRef.current.push({ uri: originTargetUri, token }, { uri, token });
    addSuppressedToken(suppressedUrisRef.current, originTargetUri, token);
    addSuppressedToken(suppressedUrisRef.current, uri, token);
    setArchiving(true);
    setArchiveError(null);
    try {
      await archiveBrokenDynamicView(uri, expectedRevision);
      if (!isAlive()) return;
      onArchived?.(uri);
    } catch (err) {
      removeSuppressedToken(suppressedUrisRef.current, originTargetUri, token);
      removeSuppressedToken(suppressedUrisRef.current, uri, token);
      if (!isAlive()) return;
      setArchiveError(err instanceof Error ? err.message : 'Failed to archive broken view');
      if (err instanceof ApiError && err.status === 409) onConflictReload?.();
    } finally {
      if (
        activeUriRef.current !== originTargetUri ||
        scopeGenRef.current !== originScopeGen ||
        getActiveSpace() !== originSpace
      ) {
        removeSuppressedToken(suppressedUrisRef.current, originTargetUri, token);
        removeSuppressedToken(suppressedUrisRef.current, uri, token);
      }
      if (archiveTokenRef.current === token) {
        archiveTokenRef.current = null;
        if (
          archiveGuard.isCurrent(ticket) &&
          getActiveSpace() === originSpace &&
          scopeGenRef.current === originScopeGen &&
          activeUriRef.current === originTargetUri
        ) {
          setArchiving(false);
        }
      }
    }
  };

  return { archiving, archiveError, setArchiveError, handleArchiveBroken };
}

export function DynamicViewCanvas({
  targetUri,
  workstreamSlug,
  refreshTick,
  scopeGen = 0,
  onOpenMemory,
  onArchived,
}: DynamicViewCanvasProps) {
  const [reloadNonce, setReloadNonce] = useState(0);
  const suppressedUrisRef = useRef<Map<string, Set<symbol>>>(new Map());
  const state = useDynamicViewCanvas(
    targetUri,
    workstreamSlug,
    refreshTick,
    reloadNonce,
    suppressedUrisRef,
    scopeGen
  );
  const { archiving, archiveError, setArchiveError, handleArchiveBroken } = useArchiveBrokenAction(
    targetUri,
    scopeGen,
    suppressedUrisRef,
    onArchived,
    () => setReloadNonce((n) => n + 1)
  );

  useEffect(() => {
    if (state.snapshot?.passed) {
      setArchiveError(null);
    }
  }, [state.snapshot, setArchiveError]);

  if (state.error) {
    return (
      <DynamicViewErrorPanel
        targetUri={targetUri}
        error={state.error}
        brokenValidation={state.brokenValidation}
        archiving={archiving}
        archiveError={archiveError}
        onArchiveBroken={(uri, rev) => void handleArchiveBroken(uri, rev)}
      />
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
          archiving={archiving}
          onArchiveBroken={(uri, rev) => void handleArchiveBroken(uri, rev)}
        />
        {archiveError && (
          <div role="alert" className="rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-2 text-xs text-rose-700 dark:text-rose-300">
            {archiveError}
          </div>
        )}
        <DynamicViewBlockList
          targetUri={targetUri}
          snapshot={state.snapshot}
          filterValues={state.filterValues}
          sortOverrides={state.sortOverrides}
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
          drawerRefState={state.drawerRefState}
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
  scopeGen?: number;
  onSelectView?: (uri: string | null) => void;
  onOpenMemory: (key: string) => void;
}

export function DynamicView({
  initialViewUri,
  refreshTick,
  scopeGen = 0,
  onSelectView,
  onOpenMemory,
}: DynamicViewProps) {
  const hub = useDynamicViewHub(initialViewUri, refreshTick, onSelectView, scopeGen);

  if (hub.listError && hub.views.length === 0) {
    return (
      <div className="flex h-full items-center justify-center p-8">
        <div
          role="alert"
          className="max-w-lg space-y-3 rounded-2xl border border-rose-500/35 bg-rose-500/10 p-6 text-center text-xs text-rose-700 dark:text-rose-300"
        >
          <div className="font-semibold">Failed to load Dynamic Views</div>
          <div className="font-mono-code">{hub.listError}</div>
          <button
            type="button"
            onClick={() => void hub.loadViews()}
            className="rounded-lg border border-rose-500/40 bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium hover:bg-rose-500/15"
          >
            Retry
          </button>
        </div>
      </div>
    );
  }

  if (hub.loading && hub.views.length === 0) {
    return (
      <div className="flex h-full items-center justify-center p-8 text-xs text-[var(--ink-muted)]">
        Loading dynamic views…
      </div>
    );
  }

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
          {hub.listError && (
            <div
              role="alert"
              className="mx-5 mt-3 flex items-center justify-between gap-2 rounded-xl border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-xs text-rose-700 dark:text-rose-300"
            >
              <span>{hub.listError}</span>
              <button
                type="button"
                onClick={() => void hub.loadViews()}
                className="shrink-0 rounded border border-rose-500/40 px-2 py-0.5 text-[11px] font-medium hover:bg-rose-500/15"
              >
                Retry
              </button>
            </div>
          )}
          {!hub.scopeReconciling && hub.selectedUri && (
            <DynamicViewCanvas
              targetUri={hub.selectedUri}
              refreshTick={refreshTick}
              scopeGen={scopeGen}
              onOpenMemory={onOpenMemory}
              onArchived={(uri) => hub.handleViewArchived(uri)}
            />
          )}
        </div>
      </div>
    </div>
  );
}
