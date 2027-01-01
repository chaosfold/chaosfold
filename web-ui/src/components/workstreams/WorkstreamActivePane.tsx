import { useEffect, useMemo, useRef, useState } from 'react';
import { formatApiError, getActiveSpace, isRevisionConflictError } from '../../lib/api';
import { sortTodos } from '../../lib/todoSort';
import type { TodoHandlerWorkstream } from '../../lib/workstreamDag';
import type { GraphOverviewNode, Todo, Workstream } from '../../types';
import { WorkstreamAssetsTab } from '../WorkstreamAssetsTab';
import { WorkstreamCanvas } from '../WorkstreamCanvas';
import { WorkstreamDagPanel } from '../WorkstreamDagPanel';
import type {
  useWorkstreamEditor,
  useWorkstreamRefsLoader,
  WorkstreamGuards,
} from './useWorkstreamData';
import type { useWorkstreamOverviewUi, useWorkstreamTodosUi } from './useWorkstreamUiState';
import {
  addWorkstreamCautionAction,
  clearWorkstreamBlockersAction,
  deleteWorkstreamTodoAction,
  removeWorkstreamCautionAction,
  saveCanvasLayoutAction,
  setWorkstreamStatusAction,
  toggleWorkstreamPinAction,
  toggleWorkstreamTodoAction,
} from './workstreamActions';
import { WorkstreamDetailHeader } from './WorkstreamDetailHeader';
import { WorkstreamEditorPane } from './WorkstreamEditorPane';
import {
  buildUnifiedTimeline,
  filterAndSortTimeline,
  filterWorkstreamTodos,
  matchRelatedMemories,
  pickGoalRefs,
  type WorkstreamDetailBundle,
  type WorkstreamTabMode,
} from './workstreamModel';
import { WorkstreamOverviewTab } from './WorkstreamOverviewTab';
import { WorkstreamRefsTab } from './WorkstreamRefsTab';
import { WorkstreamViewsTab } from './WorkstreamViewsTab';

function WorkstreamDagTabBody({
  subDag,
  onOpenWorkstream,
}: {
  subDag: WorkstreamDetailBundle['subDag'];
  onOpenWorkstream: (slug: string) => void;
}) {
  return (
    <div className="flex-1 overflow-y-auto p-3.5 sm:p-6">
      <div className="mx-auto max-w-6xl">
        {subDag && subDag.nodes.length > 0 ? (
          <WorkstreamDagPanel dag={subDag} onOpenWorkstream={onOpenWorkstream} />
        ) : (
          <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] p-8 text-center text-xs text-[var(--ink-muted)]">
            No sub-workstreams attached to this workstream yet.
          </div>
        )}
      </div>
    </div>
  );
}

function useWorkstreamPaneActions(args: {
  activeDetail: Workstream;
  scopeGen: number;
  guards: WorkstreamGuards;
  overviewUi: ReturnType<typeof useWorkstreamOverviewUi>;
  loadList: () => Promise<void>;
  loadDetail: (slug: string, opts?: { throwOnError?: boolean }) => Promise<WorkstreamDetailBundle | null>;
}) {
  const { activeDetail, scopeGen, guards, overviewUi, loadList, loadDetail } = args;
  const [actionAlert, setActionAlert] = useState<string | null>(null);
  const [addingCaution, setAddingCaution] = useState(false);
  const busyKeysRef = useRef<Map<string, symbol>>(new Map());
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;

  useEffect(() => {
    setActionAlert(null);
    setAddingCaution(false);
    busyKeysRef.current.clear();
  }, [activeDetail.slug, scopeGen]);

  const runAction = async (
    key: string,
    fallback: string,
    op: () => Promise<void>,
    opts?: { clearConfirmOnError?: boolean }
  ) => {
    if (busyKeysRef.current.has(key)) return;
    const token = Symbol(key);
    const originSpace = getActiveSpace();
    const originSlug = activeDetail.slug;
    const originNavGen = guards.navGenRef.current;
    const originScopeGen = scopeGenRef.current;
    const isSameContext = () =>
      getActiveSpace() === originSpace &&
      guards.selectedSlugRef.current === originSlug &&
      guards.navGenRef.current === originNavGen &&
      scopeGenRef.current === originScopeGen;

    busyKeysRef.current.set(key, token);
    if (key === 'add-caution') setAddingCaution(true);
    setActionAlert(null);
    try {
      await op();
    } catch (err) {
      if (!isSameContext()) return;
      if (opts?.clearConfirmOnError) overviewUi.setConfirmMarkDone(false);
      let refreshed = false;
      try {
        refreshed = Boolean(await loadDetail(originSlug));
      } catch {
        refreshed = false;
      }
      if (!isSameContext()) return;
      const msg = isRevisionConflictError(err)
        ? refreshed
          ? `${fallback} changed concurrently (409 Conflict). Refreshed latest state — review and retry.`
          : `${fallback} changed concurrently (409 Conflict), and refreshing latest state failed.`
        : formatApiError(err, `Failed to ${fallback}`);
      setActionAlert(msg);
    } finally {
      if (busyKeysRef.current.get(key) === token) {
        busyKeysRef.current.delete(key);
        if (key === 'add-caution') setAddingCaution(false);
      }
    }
  };

  const clearConfirm = () => overviewUi.setConfirmMarkDone(false);

  return {
    actionAlert,
    addingCaution,
    dismissAlert: () => setActionAlert(null),
    onTogglePin: () =>
      void runAction('pin', 'update pin status', () =>
        toggleWorkstreamPinAction(activeDetail.slug, Boolean(activeDetail.pinned), guards, clearConfirm, loadList, loadDetail)
      ),
    onSetStatus: (st: 'active' | 'done', cascade: 'none' | 'complete' | 'cancel' = 'none') =>
      void runAction(
        'status',
        'update workstream status',
        () => setWorkstreamStatusAction(activeDetail.slug, st, cascade, guards, clearConfirm, loadList, loadDetail),
        { clearConfirmOnError: true }
      ),
    onAddCaution: () => {
      if (!overviewUi.newCaution.trim()) return;
      const ticket = overviewUi.beginCautionSave();
      void runAction('add-caution', 'add caution', () =>
        addWorkstreamCautionAction(activeDetail.slug, overviewUi.newCaution, guards, () => overviewUi.clearNewCautionIfUnchanged(ticket), loadDetail)
      );
    },
    onRemoveCaution: (_c: string, idx: number) =>
      void runAction(`rm-caution:${idx}`, 'remove caution', () =>
        removeWorkstreamCautionAction(activeDetail, idx, guards, loadDetail)
      ),
    onClearBlockers: () =>
      void runAction('clear-blockers', 'clear workstream blockers', () =>
        clearWorkstreamBlockersAction(activeDetail, guards, clearConfirm, loadList, loadDetail)
      ),
    onToggleTodoStatus: (t: Todo) =>
      void runAction(`todo:${t.id}`, `update todo "${t.title}"`, () =>
        toggleWorkstreamTodoAction(activeDetail.slug, t, guards, loadDetail, loadList)
      ),
    onDeleteTodo: (t: Todo) =>
      void runAction(`todo:${t.id}`, `delete todo "${t.title}"`, () =>
        deleteWorkstreamTodoAction(activeDetail.slug, t, guards, loadDetail)
      ),
  };
}

export interface WorkstreamActivePaneProps {
  activeDetail: Workstream;
  bundle: WorkstreamDetailBundle;
  graphNodes: GraphOverviewNode[];
  tab: WorkstreamTabMode;
  refreshTick: number;
  scopeGen?: number;
  highlightQuery?: string | null;
  onClearHighlight?: () => void;
  onSelectRef?: (refId: string | null) => void;
  detailError?: string | null;
  onDismissDetailError?: () => void;
  guards: WorkstreamGuards;
  editor: ReturnType<typeof useWorkstreamEditor>;
  refs: ReturnType<typeof useWorkstreamRefsLoader>;
  overviewUi: ReturnType<typeof useWorkstreamOverviewUi>;
  todosUi: ReturnType<typeof useWorkstreamTodosUi>;
  todoHandlersById: Map<string, TodoHandlerWorkstream[]>;
  onBackMobile: () => void;
  onOpenSubWorkstream: (slug: string) => void;
  onTabChange: (tab: WorkstreamTabMode) => void;
  onOpenMemory: (key: string) => void;
  onOpenAsset?: (assetId: string) => void;
  loadList: () => Promise<void>;
  loadDetail: (slug: string, opts?: { throwOnError?: boolean }) => Promise<WorkstreamDetailBundle | null>;
}

function WorkstreamPaneBanners({
  detailError,
  actionAlert,
  onRetryDetail,
  onDismissDetailError,
  onDismissActionAlert,
}: {
  detailError?: string | null;
  actionAlert: string | null;
  onRetryDetail: () => void;
  onDismissDetailError?: () => void;
  onDismissActionAlert: () => void;
}) {
  return (
    <>
      {detailError && (
        <div
          role="alert"
          className="flex items-center justify-between gap-3 border-b border-rose-500/35 bg-rose-500/10 px-5 py-2 text-xs text-rose-700 dark:text-rose-300"
        >
          <span>{detailError}</span>
          <div className="flex shrink-0 items-center gap-2">
            <button type="button" onClick={onRetryDetail} className="font-semibold underline">
              Retry
            </button>
            {onDismissDetailError && (
              <button type="button" onClick={onDismissDetailError} className="font-semibold underline">
                Dismiss
              </button>
            )}
          </div>
        </div>
      )}
      {actionAlert && (
        <div
          role="alert"
          className="flex items-center justify-between gap-3 border-b border-amber-500/35 bg-amber-500/10 px-5 py-2 text-xs text-amber-900 dark:text-amber-200"
        >
          <span>{actionAlert}</span>
          <button type="button" onClick={onDismissActionAlert} className="shrink-0 font-semibold underline">
            Dismiss
          </button>
        </div>
      )}
    </>
  );
}

function WorkstreamSecondaryTabBody({
  p,
  sortedTodos,
}: {
  p: WorkstreamActivePaneProps;
  sortedTodos: Todo[];
}) {
  const { activeDetail, bundle, tab, guards, refs, overviewUi, loadDetail } = p;
  if (tab === 'dag') {
    return <WorkstreamDagTabBody subDag={bundle.subDag} onOpenWorkstream={p.onOpenSubWorkstream} />;
  }
  if (tab === 'assets') {
    return (
      <WorkstreamAssetsTab
        workstreamSlug={activeDetail.slug} linkedAssets={bundle.linkedAssets}
        onChanged={async () => { await loadDetail(activeDetail.slug); }} onOpenInAssets={p.onOpenAsset}
      />
    );
  }
  if (tab === 'views') {
    return (
      <WorkstreamViewsTab
        workstreamSlug={activeDetail.slug} activeViews={bundle.activeViews}
        selectedWsViewUri={overviewUi.selectedWsViewUri} refreshTick={p.refreshTick}
        scopeGen={p.scopeGen}
        onSelectViewUri={overviewUi.setSelectedWsViewUri} onOpenMemory={p.onOpenMemory}
        onArchived={() => void loadDetail(activeDetail.slug)}
      />
    );
  }
  if (tab === 'canvas') {
    return (
      <div className="flex-1 overflow-hidden">
        <WorkstreamCanvas
          key={activeDetail.id} workstream={activeDetail} refsPreview={bundle.refsPreview}
          todos={sortedTodos} scopeGen={p.scopeGen}
          onSaveLayout={(layout, rev) => saveCanvasLayoutAction(activeDetail.slug, layout, rev, guards, loadDetail)}
          onReloadLatest={() => loadDetail(activeDetail.slug, { throwOnError: true })}
          onOpenMemory={p.onOpenMemory}
          onOpenRef={(id) => {
            p.onSelectRef?.(id);
            void refs.openRefById(activeDetail.slug, id);
          }}
        />
      </div>
    );
  }
  return (
    <WorkstreamRefsTab
      refsTotal={bundle.refsTotal} refQuery={refs.refQuery} refPage={refs.refPage}
      refsList={refs.refsList} refsListTotal={refs.refsListTotal} refsError={refs.refsError}
      activeRef={refs.activeRef} refDocLoading={refs.refDocLoading} refDocError={refs.refDocError}
      highlightQuery={p.highlightQuery}
      onClearHighlight={p.onClearHighlight}
      onQueryChange={(q) => { refs.setRefQuery(q); refs.setRefPage(0); }}
      onPageChange={refs.setRefPage}
      onClearActiveRef={() => {
        refs.setActiveRef(null);
        refs.setRefDocError(null);
        p.onSelectRef?.(null);
      }}
      onOpenRef={(id) => {
        p.onSelectRef?.(id);
        void refs.openRefById(activeDetail.slug, id);
      }}
      onRetryRefs={() => void refs.loadRefs(activeDetail.slug, refs.refQuery, refs.refPage)}
    />
  );
}

export function WorkstreamActivePane(p: WorkstreamActivePaneProps) {
  const { activeDetail, bundle, tab, guards, editor, refs, overviewUi, todosUi, loadList, loadDetail } = p;
  const observeDetailRevisionRef = useRef(editor.observeDetailRevision);
  observeDetailRevisionRef.current = editor.observeDetailRevision;
  useEffect(() => {
    observeDetailRevisionRef.current(activeDetail.revision);
  }, [activeDetail.revision, editor.saveConflict, editor.saving]);
  const actions = useWorkstreamPaneActions({
    activeDetail,
    scopeGen: p.scopeGen ?? 0,
    guards,
    overviewUi,
    loadList,
    loadDetail,
  });
  const linkedMemories = useMemo(
    () => matchRelatedMemories(activeDetail, p.graphNodes),
    [activeDetail, p.graphNodes]
  );
  const sortedTodos = useMemo(() => sortTodos(bundle.todos, todosUi.wsTodoSort), [bundle.todos, todosUi.wsTodoSort]);
  const visibleWsTodos = useMemo(
    () => filterWorkstreamTodos(sortedTodos, todosUi.wsTodoFilter, todosUi.wsTodoSearch, activeDetail.slug),
    [sortedTodos, todosUi.wsTodoFilter, todosUi.wsTodoSearch, activeDetail.slug]
  );
  const goalRefs = useMemo(() => pickGoalRefs(bundle.refsPreview), [bundle.refsPreview]);
  const allTimelineEntries = useMemo(
    () => buildUnifiedTimeline(bundle.timeline, bundle.refsPreview, bundle.learnings),
    [bundle.timeline, bundle.refsPreview, bundle.learnings]
  );
  const visibleTimeline = useMemo(
    () => filterAndSortTimeline(allTimelineEntries, overviewUi.tlFilter, overviewUi.tlSort),
    [allTimelineEntries, overviewUi.tlFilter, overviewUi.tlSort]
  );

  const doneTodos = bundle.todos.filter((t) => t.status === 'done');
  const inProgressTodos = bundle.todos.filter((t) => t.status === 'in_progress');
  const openTodos = bundle.todos.filter((t) => t.status !== 'done' && t.status !== 'cancelled');
  const hasSubWorkstreams = (bundle.subDag?.nodes.length ?? 0) > 0;
  const openClaimedCount = openTodos.filter((t) => (p.todoHandlersById.get(t.id)?.length ?? 0) > 0).length;

  return (
    <>
      <WorkstreamDetailHeader
        detail={activeDetail} parentWorkstream={bundle.parentWorkstream}
        upstreamDeps={bundle.upstreamDeps} downstreamDeps={bundle.downstreamDeps}
        subDag={bundle.subDag} refsTotal={bundle.refsTotal}
        linkedAssetsCount={bundle.linkedAssets.length} activeViewsCount={bundle.activeViews.length}
        openTodosCount={openTodos.length} tab={tab} editing={editor.editing}
        confirmMarkDone={overviewUi.confirmMarkDone} onBackMobile={p.onBackMobile}
        onOpenWorkstream={p.onOpenSubWorkstream} onTabChange={p.onTabChange}
        onSetConfirmMarkDone={overviewUi.setConfirmMarkDone}
        onBeginEdit={() => editor.beginEditOverview(activeDetail)}
        onTogglePin={actions.onTogglePin} onSetStatus={actions.onSetStatus}
      />
      <WorkstreamPaneBanners
        detailError={p.detailError}
        actionAlert={actions.actionAlert}
        onRetryDetail={() => void loadDetail(activeDetail.slug)}
        onDismissDetailError={p.onDismissDetailError}
        onDismissActionAlert={actions.dismissAlert}
      />
      {tab !== 'overview' ? (
        <WorkstreamSecondaryTabBody p={p} sortedTodos={sortedTodos} />
      ) : editor.editing ? (
        <WorkstreamEditorPane
          detail={activeDetail} draft={editor.draft} saving={editor.saving}
          reloadingConflict={editor.reloadingConflict}
          canOverwriteConflict={editor.canOverwriteConflict(activeDetail.revision)}
          saveConflict={editor.saveConflict}
          saveError={editor.saveError} onPatchDraft={editor.patchDraft} onCancel={editor.closeEditor}
          onSave={(force) => void editor.handleSaveOverview(activeDetail, force)}
          onReloadLatest={() => void editor.handleReloadLatest(activeDetail.slug)}
        />
      ) : (
        <WorkstreamOverviewTab
          detail={activeDetail} bundle={bundle} scopeGen={p.scopeGen} goalRefs={goalRefs} linkedMemories={linkedMemories}
          highlightQuery={p.highlightQuery} onClearHighlight={p.onClearHighlight}
          visibleTodos={visibleWsTodos} doneCount={doneTodos.length} openCount={openTodos.length}
          inProgressTodos={inProgressTodos} openClaimedCount={openClaimedCount}
          hasSubWorkstreams={hasSubWorkstreams} todoHandlersById={p.todoHandlersById}
          visibleTimeline={visibleTimeline} cautionsOpen={overviewUi.cautionsOpen}
          newCaution={overviewUi.newCaution} addingCaution={actions.addingCaution} showFullDoc={overviewUi.showFullDoc}
          expandedIds={overviewUi.expandedIds} tlFilter={overviewUi.tlFilter} tlSort={overviewUi.tlSort}
          artifactState={overviewUi.artifactState}
          wsTodoFilter={todosUi.wsTodoFilter}
          wsTodoSort={todosUi.wsTodoSort} wsTodoSearch={todosUi.wsTodoSearch}
          onToggleCautions={() => overviewUi.setCautionsOpen((o) => !o)}
          onNewCautionChange={overviewUi.setNewCaution}
          onAddCaution={actions.onAddCaution} onRemoveCaution={actions.onRemoveCaution}
          onOpenSubWorkstream={p.onOpenSubWorkstream} onExpandFullDag={() => p.onTabChange('dag')}
          onOpenRef={(id) => {
            p.onSelectRef?.(id);
            void refs.openRefById(activeDetail.slug, id);
          }}
          onOpenMemory={p.onOpenMemory}
          onTodoFilterChange={todosUi.setWsTodoFilter} onTodoSortChange={todosUi.setWsTodoSort}
          onTodoSearchChange={todosUi.setWsTodoSearch} onClearBlockers={actions.onClearBlockers}
          onToggleTodoStatus={actions.onToggleTodoStatus} onToggleExpand={overviewUi.toggleExpand}
          onViewTodo={(t) => todosUi.setModalTodo({ id: t.id, mode: 'view' })}
          onEditTodo={(t) => todosUi.setModalTodo({ id: t.id, mode: 'edit' })}
          onDeleteTodo={actions.onDeleteTodo}
          onOpenHandlerWorkstream={(slug) => { guards.selectWorkstream(slug); p.onTabChange('overview'); }}
          onToggleFullDoc={() => overviewUi.setShowFullDoc((v) => !v)}
          onToggleArtifactPreview={(uri, ver) => void overviewUi.toggleArtifactPreview(uri, ver)}
          onTimelineFilterChange={overviewUi.setTlFilter}
          onToggleTimelineSort={() => overviewUi.setTlSort((s) => (s === 'desc' ? 'asc' : 'desc'))}
        />
      )}
    </>
  );
}
