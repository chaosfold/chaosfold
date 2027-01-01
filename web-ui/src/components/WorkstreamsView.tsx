import { useEffect, useMemo, useRef } from 'react';
import { useGuardedCopy, type GuardedCopyState } from './useGuardedCopy';
import {
  buildSidebarWorkstreamGroups,
  buildTodoHandlerMap,
  resolveTodoUnassignedInfo,
} from '../lib/workstreamDag';
import type { Todo } from '../types';
import { TodoDetailModal } from './TodoDetailModal';
import { WorkstreamsAgentOnboardingCard } from './WorkstreamsAgentOnboardingCard';
import {
  useWorkstreamDetailLoader,
  useWorkstreamEditor,
  useWorkstreamRefsLoader,
} from './workstreams/useWorkstreamData';
import { useWorkstreamDeepLink } from './workstreams/useWorkstreamDeepLink';
import { useWorkstreamsListNav } from './workstreams/useWorkstreamsListNav';
import {
  useWorkstreamOverviewUi,
  useWorkstreamTodosUi,
} from './workstreams/useWorkstreamUiState';
import { saveEditTodoAction } from './workstreams/workstreamActions';
import { WorkstreamActivePane } from './workstreams/WorkstreamActivePane';
import type { WorkstreamDetailBundle, WorkstreamStatusFilter, WorkstreamTabMode } from './workstreams/workstreamModel';
import { WorkstreamsSidebar } from './workstreams/WorkstreamsSidebar';

interface WorkstreamsViewProps {
  initialSlug?: string | null;
  initialMode?: WorkstreamTabMode;
  initialStatusFilter?: WorkstreamStatusFilter;
  initialRefId?: string | null;
  initialTodoId?: string | null;
  highlightQuery?: string | null;
  showInstallHint?: boolean;
  refreshTick: number;
  scopeGen?: number;
  navVisitGen?: number;
  onSelectWorkstream?: (slug: string | null, mode: WorkstreamTabMode) => void;
  onSelectRef?: (slug: string, refId: string | null) => void;
  onSelectTodo?: (todoId: string | null) => void;
  onClearHighlight?: () => void;
  onStatusFilterChange?: (status: WorkstreamStatusFilter) => void;
  onOpenMemory: (key: string) => void;
  onOpenAsset?: (assetId: string) => void;
}

function useRetainedWorkstreamTodo(
  activeDetailId: string | null,
  todos: Todo[],
  modalTodo: { id: string; mode: 'view' | 'edit' } | null,
  scopeGen: number
) {
  const retainedRef = useRef<{ wsId: string; todo: Todo } | null>(null);
  const prevScopeGenRef = useRef(scopeGen);
  if (prevScopeGenRef.current !== scopeGen) {
    prevScopeGenRef.current = scopeGen;
    retainedRef.current = null;
  }
  const liveTodo =
    activeDetailId && modalTodo ? (todos.find((i) => i.id === modalTodo.id) ?? null) : null;
  if (!modalTodo || !activeDetailId) {
    retainedRef.current = null;
  } else if (liveTodo) {
    retainedRef.current = { wsId: activeDetailId, todo: liveTodo };
  } else if (
    retainedRef.current &&
    (retainedRef.current.wsId !== activeDetailId || retainedRef.current.todo.id !== modalTodo.id)
  ) {
    retainedRef.current = null;
  }
  const missingFromLiveList = Boolean(
    activeDetailId &&
      modalTodo?.mode === 'edit' &&
      !liveTodo &&
      retainedRef.current?.todo.id === modalTodo.id
  );
  return {
    activeTodo: liveTodo ?? (missingFromLiveList ? (retainedRef.current?.todo ?? null) : null),
    missingFromLiveList,
  };
}

function WorkstreamPlaceholderPane({
  selectedSlug,
  detailError,
  listLoaded,
  listError,
  retryingList,
  totalWorkstreamsCount,
  scopeGen,
  showInstallHint,
  onboardingCopy,
  onRetry,
  onRetryList,
}: {
  selectedSlug: string | null;
  detailError: string | null;
  listLoaded: boolean;
  listError: string | null;
  retryingList: boolean;
  totalWorkstreamsCount: number;
  scopeGen: number;
  showInstallHint: boolean;
  onboardingCopy: GuardedCopyState;
  onRetry: (slug: string) => void;
  onRetryList: () => void;
}) {
  if (selectedSlug && detailError) {
    return (
      <div className="flex flex-1 items-start justify-center overflow-y-auto p-6">
        <div
          role="alert"
          className="my-auto flex max-w-md flex-col items-center gap-3 rounded-2xl border border-rose-500/35 bg-rose-500/10 px-5 py-4 text-center text-xs text-rose-700 dark:text-rose-300"
        >
          <span>{detailError}</span>
          <button
            type="button"
            onClick={() => onRetry(selectedSlug)}
            className="rounded-lg border border-rose-500/40 bg-[var(--bg-surface)] px-3 py-1 font-medium hover:bg-rose-500/10"
          >
            Retry
          </button>
        </div>
      </div>
    );
  }
  if (!selectedSlug && listError) {
    return (
      <div className="flex flex-1 items-start justify-center overflow-y-auto p-6">
        <div
          role="alert"
          className="my-auto flex max-w-md flex-col items-center gap-3 rounded-2xl border border-rose-500/35 bg-rose-500/10 px-5 py-4 text-center text-xs text-rose-700 dark:text-rose-300"
        >
          <span>{listError}</span>
          <button
            type="button"
            disabled={retryingList}
            onClick={onRetryList}
            className="rounded-lg border border-rose-500/40 bg-[var(--bg-surface)] px-3 py-1 font-medium hover:bg-rose-500/10 disabled:cursor-not-allowed disabled:opacity-50"
          >
            {retryingList ? 'Retrying…' : 'Retry'}
          </button>
        </div>
      </div>
    );
  }
  if (selectedSlug) {
    return (
      <div className="flex flex-1 items-center justify-center text-sm text-[var(--ink-muted)]">
        Loading workstream…
      </div>
    );
  }
  if (!listLoaded || retryingList) {
    return (
      <div className="flex flex-1 items-center justify-center text-sm text-[var(--ink-muted)]">
        Loading workstreams…
      </div>
    );
  }
  if (totalWorkstreamsCount === 0) {
    return (
      <div className="flex flex-1 items-start justify-center overflow-y-auto p-6">
        <div className="my-auto w-full max-w-xl">
          <WorkstreamsAgentOnboardingCard
            scopeGen={scopeGen}
            showInstallHint={showInstallHint}
            copyState={onboardingCopy}
          />
        </div>
      </div>
    );
  }
  return (
    <div className="flex flex-1 items-center justify-center text-sm text-[var(--ink-muted)]">
      Select a workstream to explore its goal, iteration timeline, board, and reference tree.
    </div>
  );
}

function WorkstreamModalsHost({
  activeDetail,
  todosUi,
  activeTodo,
  missingFromLiveList,
  activeTodoHandlers,
  activeTodoUnassigned,
  highlightQuery,
  guards,
  loadDetail,
  onClearHighlight,
  onSelectTodo,
  onSelectWorkstreamTab,
}: {
  activeDetail: WorkstreamDetailBundle['detail'];
  todosUi: ReturnType<typeof useWorkstreamTodosUi>;
  activeTodo: Todo | null;
  missingFromLiveList: boolean;
  activeTodoHandlers: ReturnType<typeof buildTodoHandlerMap> extends Map<string, infer V> ? V : never;
  activeTodoUnassigned: ReturnType<typeof resolveTodoUnassignedInfo>;
  highlightQuery: string | null;
  guards: ReturnType<typeof useWorkstreamsListNav>['guards'];
  loadDetail: (slug: string, opts?: { throwOnError?: boolean }) => Promise<WorkstreamDetailBundle | null>;
  onClearHighlight?: () => void;
  onSelectTodo?: (todoId: string | null) => void;
  onSelectWorkstreamTab: (slug: string) => void;
}) {
  return (
    <TodoDetailModal
      todo={activeTodo} mode={todosUi.modalTodo?.mode} missingFromLiveList={missingFromLiveList}
      handlers={activeTodoHandlers}
      unassignedLabel={activeTodoUnassigned?.label} unassignedTitle={activeTodoUnassigned?.title}
      highlightQuery={highlightQuery}
      onClearHighlight={onClearHighlight}
      onModeChange={(m) =>
        missingFromLiveList && m === 'view'
          ? (todosUi.setModalTodo(null), onSelectTodo?.(null))
          : todosUi.setModalTodo({ id: todosUi.modalTodo!.id, mode: m })
      }
      onClose={() => {
        todosUi.setModalTodo(null);
        onSelectTodo?.(null);
      }}
      onSave={(item, payload) => saveEditTodoAction(activeDetail!.slug, item, payload, guards, loadDetail)}
      onConflictReload={async () => {
        const reloaded = await loadDetail(activeDetail!.slug, { throwOnError: true });
        if (!reloaded) return false;
        return reloaded.todos.find((t) => t.id === todosUi.modalTodo?.id) ?? null;
      }}
      onOpenWorkstream={onSelectWorkstreamTab}
    />
  );
}

function useWorkstreamResetAndFetch({
  nav,
  scopeGen,
  refreshTick,
  refs,
  overviewUi,
  todosUi,
  editor,
  clearBundle,
  setDetailError,
  loadDetail,
}: {
  nav: ReturnType<typeof useWorkstreamsListNav>;
  scopeGen: number;
  refreshTick: number;
  refs: ReturnType<typeof useWorkstreamRefsLoader>;
  overviewUi: ReturnType<typeof useWorkstreamOverviewUi>;
  todosUi: ReturnType<typeof useWorkstreamTodosUi>;
  editor: ReturnType<typeof useWorkstreamEditor>;
  clearBundle: () => void;
  setDetailError: (err: string | null) => void;
  loadDetail: (slug: string) => Promise<WorkstreamDetailBundle | null>;
}) {
  const prevScopeGenRef = useRef(scopeGen);

  useEffect(() => {
    const scopeChanged = prevScopeGenRef.current !== scopeGen;
    prevScopeGenRef.current = scopeGen;
    if (scopeChanged) clearBundle();
    setDetailError(null);
    refs.resetRefs();
    overviewUi.resetOverviewUi();
    todosUi.resetTodosUi();
    editor.resetEditor();
    nav.guards.bumpResetSeqs();
  }, [nav.selectedSlug, scopeGen]);

  useEffect(() => {
    if (nav.selectedSlug && !nav.scopeReconciling) {
      void loadDetail(nav.selectedSlug);
    }
  }, [nav.selectedSlug, refreshTick, nav.scopeReconciling, nav.scopeSettledNonce]);

  useEffect(() => {
    if (nav.selectedSlug && !nav.scopeReconciling && nav.tab === 'refs') {
      void refs.loadRefs(nav.selectedSlug, refs.refQuery, refs.refPage);
    }
  }, [nav.selectedSlug, nav.tab, refs.refQuery, refs.refPage, refreshTick, nav.scopeReconciling, nav.scopeSettledNonce]);
}

function GraphOverviewErrorBanner({
  error,
  onRetry,
}: {
  error: string | null;
  onRetry: () => void;
}) {
  if (!error) return null;
  return (
    <div
      role="alert"
      className="flex items-center justify-between gap-3 border-b border-rose-500/35 bg-rose-500/10 px-4 py-2 text-xs text-rose-700 dark:text-rose-300"
    >
      <span>{error}</span>
      <button
        type="button"
        onClick={onRetry}
        className="rounded-md border border-rose-500/40 bg-[var(--bg-surface)] px-2.5 py-0.5 font-medium"
      >
        Retry
      </button>
    </div>
  );
}

export function WorkstreamsView({
  initialSlug,
  initialMode = 'overview',
  initialStatusFilter = 'active',
  initialRefId = null,
  initialTodoId = null,
  highlightQuery = null,
  showInstallHint = false,
  refreshTick,
  scopeGen = 0,
  navVisitGen = 0,
  onSelectWorkstream,
  onSelectRef,
  onSelectTodo,
  onClearHighlight,
  onStatusFilterChange,
  onOpenMemory,
  onOpenAsset,
}: WorkstreamsViewProps) {
  const nav = useWorkstreamsListNav({
    initialSlug, initialMode, initialStatusFilter, refreshTick, scopeGen, onSelectWorkstream,
  });
  const onboardingCopy = useGuardedCopy(scopeGen);
  const loadDetailRef = useRef<
    (slug: string, opts?: { throwOnError?: boolean }) => Promise<WorkstreamDetailBundle | null>
  >(async () => null);
  const editor = useWorkstreamEditor(nav.guards, nav.loadList, loadDetailRef);
  const { bundle, detailError, setDetailError, loadDetail, clearBundle } =
    useWorkstreamDetailLoader(nav.guards, editor.syncDraftsFromWorkstream);
  loadDetailRef.current = loadDetail;
  const refs = useWorkstreamRefsLoader(nav.guards, nav.setTab);
  const overviewUi = useWorkstreamOverviewUi(nav.guards);
  const todosUi = useWorkstreamTodosUi();
  useWorkstreamResetAndFetch({
    nav, scopeGen, refreshTick, refs, overviewUi, todosUi, editor, clearBundle, setDetailError, loadDetail,
  });

  const activeDetail =
    !nav.scopeReconciling && bundle.detail && bundle.detail.slug === nav.selectedSlug
      ? bundle.detail
      : null;

  const {
    missingTodoAlert,
    dismissMissingTodoAlert,
    markManualRefSelection,
    cancelPendingTodoDeepLink,
  } = useWorkstreamDeepLink({
    initialSlug,
    initialRefId,
    initialTodoId,
    highlightQuery,
    selectedSlug: nav.selectedSlug,
    tab: nav.tab,
    scopeGen,
    navVisitGen,
    scopeReconciling: nav.scopeReconciling,
    activeDetail,
    activeRef: refs.activeRef,
    todos: bundle.todos,
    openRefById: refs.openRefById,
    setShowFullDoc: overviewUi.setShowFullDoc,
    setModalTodo: todosUi.setModalTodo,
  });
  const sidebarGroups = useMemo(
    () => buildSidebarWorkstreamGroups(nav.list, nav.wsStatusFilter, nav.search, nav.sortBy, nav.selectedSlug),
    [nav.list, nav.wsStatusFilter, nav.search, nav.sortBy, nav.selectedSlug]
  );
  const todoHandlersById = useMemo(
    () => buildTodoHandlerMap(nav.list, bundle.subDag),
    [nav.list, bundle.subDag]
  );
  const hasSubWorkstreams = (bundle.subDag?.nodes.length ?? 0) > 0;
  const { activeTodo, missingFromLiveList } = useRetainedWorkstreamTodo(
    activeDetail?.id ?? null,
    bundle.todos,
    todosUi.modalTodo,
    scopeGen
  );
  const activeTodoHandlers = activeTodo ? (todoHandlersById.get(activeTodo.id) ?? []) : [];
  const activeTodoUnassigned = activeTodo
    ? resolveTodoUnassignedInfo(activeTodo.status, activeTodoHandlers.length, { hasChildren: hasSubWorkstreams })
    : null;

  return (
    <div className="flex h-full overflow-hidden">
      <WorkstreamsSidebar
        mobileShowDetail={nav.mobileShowDetail} sidebarGroups={sidebarGroups}
        selectedSlug={nav.selectedSlug} search={nav.search} onSearchChange={nav.setSearch}
        wsStatusFilter={nav.wsStatusFilter} sortBy={nav.sortBy} onSortByChange={nav.setSortBy}
        expandedParents={nav.expandedParents} onOpenSubWorkstream={nav.openSubWorkstream}
        listLoaded={!nav.scopeReconciling && nav.listLoaded} totalWorkstreamsCount={nav.list.length}
        scopeGen={scopeGen} showInstallHint={showInstallHint} onboardingCopy={onboardingCopy}
        listError={nav.listError} retryingList={nav.listRetrying} onRetryList={() => void nav.retryList()}
        onStatusFilterChange={(next) => { nav.setWsStatusFilter(next); onStatusFilterChange?.(next); }}
        onToggleExpandParent={(id, exp) => nav.setExpandedParents((prev) => ({ ...prev, [id]: exp }))}
        onSelectParent={(slug) => { nav.guards.selectWorkstream(slug); nav.setMobileShowDetail(true); }}
      />
      <div className={`${nav.mobileShowDetail ? 'flex' : 'hidden md:flex'} min-w-0 flex-1 flex-col overflow-hidden`}>
        <GraphOverviewErrorBanner error={nav.graphError} onRetry={() => void nav.loadGraph()} />
        {activeDetail ? (
          <WorkstreamActivePane
            activeDetail={activeDetail} bundle={bundle} graphNodes={nav.graphNodes}
            tab={nav.tab} refreshTick={refreshTick} scopeGen={scopeGen} guards={nav.guards}
            highlightQuery={highlightQuery} onClearHighlight={onClearHighlight}
            onSelectRef={(refId) => { markManualRefSelection(activeDetail.slug, refId); onSelectRef?.(activeDetail.slug, refId); }}
            detailError={detailError ?? missingTodoAlert}
            onDismissDetailError={() => { setDetailError(null); dismissMissingTodoAlert(); }}
            editor={editor} refs={refs} overviewUi={overviewUi}
            todosUi={{ ...todosUi, setModalTodo: (next) => { if (next) cancelPendingTodoDeepLink(); todosUi.setModalTodo(next); } }}
            todoHandlersById={todoHandlersById}
            onBackMobile={() => nav.setMobileShowDetail(false)} onOpenSubWorkstream={nav.openSubWorkstream}
            onTabChange={nav.setTab} onOpenMemory={onOpenMemory} onOpenAsset={onOpenAsset}
            loadList={nav.loadList} loadDetail={loadDetail}
          />
        ) : (
          <WorkstreamPlaceholderPane
            selectedSlug={nav.scopeReconciling ? null : nav.selectedSlug}
            detailError={nav.scopeReconciling ? null : detailError}
            listLoaded={!nav.scopeReconciling && nav.listLoaded} listError={nav.listError}
            retryingList={nav.listRetrying} totalWorkstreamsCount={nav.list.length}
            scopeGen={scopeGen} showInstallHint={showInstallHint} onboardingCopy={onboardingCopy}
            onRetry={(slug) => void loadDetail(slug)} onRetryList={() => void nav.retryList()}
          />
        )}
      </div>
      <WorkstreamModalsHost
        activeDetail={activeDetail}
        todosUi={todosUi}
        activeTodo={activeTodo}
        missingFromLiveList={missingFromLiveList}
        activeTodoHandlers={activeTodoHandlers}
        activeTodoUnassigned={activeTodoUnassigned}
        highlightQuery={highlightQuery}
        guards={nav.guards}
        loadDetail={loadDetail}
        onClearHighlight={onClearHighlight}
        onSelectTodo={onSelectTodo}
        onSelectWorkstreamTab={(slug) => { nav.guards.selectWorkstream(slug); nav.setTab('overview'); }}
      />
    </div>
  );
}
