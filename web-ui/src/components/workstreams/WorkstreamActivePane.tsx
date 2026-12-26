import { useMemo } from 'react';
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
  addWorkstreamTodoAction,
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

export interface WorkstreamActivePaneProps {
  activeDetail: Workstream;
  bundle: WorkstreamDetailBundle;
  graphNodes: GraphOverviewNode[];
  tab: WorkstreamTabMode;
  refreshTick: number;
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
  loadDetail: (slug: string) => Promise<void>;
}

export function WorkstreamActivePane(p: WorkstreamActivePaneProps) {
  const { activeDetail, bundle, tab, guards, editor, refs, overviewUi, todosUi, loadList, loadDetail } = p;
  const linkedMemories = useMemo(
    () => matchRelatedMemories(activeDetail, p.graphNodes),
    [activeDetail, p.graphNodes]
  );
  const sortedTodos = useMemo(
    () => sortTodos(bundle.todos, todosUi.wsTodoSort),
    [bundle.todos, todosUi.wsTodoSort]
  );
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
  const clearConfirm = () => overviewUi.setConfirmMarkDone(false);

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
        onTogglePin={() => void toggleWorkstreamPinAction(activeDetail.slug, Boolean(activeDetail.pinned), guards, clearConfirm, loadList, loadDetail)}
        onSetStatus={(st, cascade = 'none') => void setWorkstreamStatusAction(activeDetail.slug, st, cascade, guards, clearConfirm, loadList, loadDetail)}
      />
      {tab === 'dag' ? (
        <WorkstreamDagTabBody subDag={bundle.subDag} onOpenWorkstream={p.onOpenSubWorkstream} />
      ) : tab === 'assets' ? (
        <WorkstreamAssetsTab
          workstreamSlug={activeDetail.slug} linkedAssets={bundle.linkedAssets}
          onChanged={() => loadDetail(activeDetail.slug)} onOpenInAssets={p.onOpenAsset}
        />
      ) : tab === 'views' ? (
        <WorkstreamViewsTab
          workstreamSlug={activeDetail.slug} activeViews={bundle.activeViews}
          selectedWsViewUri={overviewUi.selectedWsViewUri} refreshTick={p.refreshTick}
          onSelectViewUri={overviewUi.setSelectedWsViewUri} onOpenMemory={p.onOpenMemory}
          onArchived={() => void loadDetail(activeDetail.slug)}
        />
      ) : tab === 'canvas' ? (
        <div className="flex-1 overflow-hidden">
          <WorkstreamCanvas
            workstream={activeDetail} refsPreview={bundle.refsPreview} todos={sortedTodos}
            onSaveLayout={(layout, rev) => saveCanvasLayoutAction(activeDetail.slug, layout, rev, loadDetail)}
            onOpenMemory={p.onOpenMemory} onOpenRef={(id) => void refs.openRefById(activeDetail.slug, id)}
          />
        </div>
      ) : tab === 'refs' ? (
        <WorkstreamRefsTab
          refsTotal={bundle.refsTotal} refQuery={refs.refQuery} refPage={refs.refPage}
          refsList={refs.refsList} refsListTotal={refs.refsListTotal} activeRef={refs.activeRef}
          onQueryChange={(q) => { refs.setRefQuery(q); refs.setRefPage(0); }}
          onPageChange={refs.setRefPage} onClearActiveRef={() => refs.setActiveRef(null)}
          onOpenRef={(id) => void refs.openRefById(activeDetail.slug, id)}
        />
      ) : editor.editing ? (
        <WorkstreamEditorPane
          detail={activeDetail} draft={editor.draft} saveConflict={editor.saveConflict}
          onPatchDraft={editor.patchDraft} onCancel={editor.closeEditor}
          onSave={(force) => void editor.handleSaveOverview(activeDetail, force)}
          onReloadLatest={() => { editor.closeEditor(); void loadDetail(activeDetail.slug); }}
        />
      ) : (
        <WorkstreamOverviewTab
          detail={activeDetail} bundle={bundle} goalRefs={goalRefs} linkedMemories={linkedMemories}
          visibleTodos={visibleWsTodos} doneCount={doneTodos.length} openCount={openTodos.length}
          inProgressTodos={inProgressTodos} openClaimedCount={openClaimedCount}
          hasSubWorkstreams={hasSubWorkstreams} todoHandlersById={p.todoHandlersById}
          visibleTimeline={visibleTimeline} cautionsOpen={overviewUi.cautionsOpen}
          newCaution={overviewUi.newCaution} showFullDoc={overviewUi.showFullDoc}
          expandedIds={overviewUi.expandedIds} tlFilter={overviewUi.tlFilter}
          tlSort={overviewUi.tlSort} artifactState={overviewUi.artifactState}
          quickTodo={todosUi.quickTodo} quickTodoAttachments={todosUi.quickTodoAttachments}
          quickTodoErr={todosUi.quickTodoErr} wsTodoFilter={todosUi.wsTodoFilter}
          wsTodoSort={todosUi.wsTodoSort} wsTodoSearch={todosUi.wsTodoSearch}
          onToggleCautions={() => overviewUi.setCautionsOpen((o) => !o)}
          onNewCautionChange={overviewUi.setNewCaution}
          onAddCaution={() => {
            const ticket = overviewUi.beginCautionSave();
            void addWorkstreamCautionAction(
              activeDetail.slug,
              overviewUi.newCaution,
              guards,
              () => overviewUi.clearNewCautionIfUnchanged(ticket),
              loadDetail
            );
          }}
          onRemoveCaution={(c) => void removeWorkstreamCautionAction(activeDetail.slug, c, loadDetail)}
          onOpenSubWorkstream={p.onOpenSubWorkstream} onExpandFullDag={() => p.onTabChange('dag')}
          onOpenRef={(id) => void refs.openRefById(activeDetail.slug, id)} onOpenMemory={p.onOpenMemory}
          onQuickTodoChange={todosUi.setQuickTodo} onAppendAttachments={todosUi.appendAttachments}
          onRemoveAttachment={(bf) => todosUi.setQuickTodoAttachments((prev) => prev.filter((a) => a.blob_file !== bf))}
          onQuickTodoErr={todosUi.setQuickTodoErr}
          onAddTodo={() =>
            void addWorkstreamTodoAction(
              activeDetail,
              todosUi.quickTodo,
              todosUi.quickTodoAttachments,
              guards,
              todosUi.clearQuickTodo,
              loadDetail,
              loadList,
              todosUi.quickTodoDraftGenRef.current
            )
          }
          onTodoFilterChange={todosUi.setWsTodoFilter} onTodoSortChange={todosUi.setWsTodoSort}
          onTodoSearchChange={todosUi.setWsTodoSearch}
          onClearBlockers={() => void clearWorkstreamBlockersAction(activeDetail, guards, clearConfirm, loadList, loadDetail)}
          onToggleTodoStatus={(t: Todo) => void toggleWorkstreamTodoAction(activeDetail.slug, t, loadDetail, loadList)}
          onToggleExpand={overviewUi.toggleExpand}
          onViewTodo={(t) => todosUi.setModalTodo({ id: t.id, mode: 'view' })}
          onEditTodo={(t) => todosUi.setModalTodo({ id: t.id, mode: 'edit' })}
          onDeleteTodo={(t: Todo) => void deleteWorkstreamTodoAction(activeDetail.slug, t, loadDetail)}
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
