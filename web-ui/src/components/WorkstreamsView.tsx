import { useEffect, useMemo, useRef } from 'react';
import {
  buildSidebarWorkstreamGroups,
  buildTodoHandlerMap,
  resolveTodoUnassignedInfo,
} from '../lib/workstreamDag';
import { TodoDetailModal } from './TodoDetailModal';
import { CreateWorkstreamModal } from './workstreams/CreateWorkstreamModal';
import {
  useWorkstreamDetailLoader,
  useWorkstreamEditor,
  useWorkstreamRefsLoader,
} from './workstreams/useWorkstreamData';
import { useWorkstreamsListNav } from './workstreams/useWorkstreamsListNav';
import {
  useCreateWorkstreamModal,
  useWorkstreamOverviewUi,
  useWorkstreamTodosUi,
} from './workstreams/useWorkstreamUiState';
import { saveEditTodoAction } from './workstreams/workstreamActions';
import { WorkstreamActivePane } from './workstreams/WorkstreamActivePane';
import type { WorkstreamStatusFilter, WorkstreamTabMode } from './workstreams/workstreamModel';
import { WorkstreamsSidebar } from './workstreams/WorkstreamsSidebar';

interface WorkstreamsViewProps {
  initialSlug?: string | null;
  initialMode?: WorkstreamTabMode;
  initialStatusFilter?: WorkstreamStatusFilter;
  refreshTick: number;
  onSelectWorkstream?: (slug: string, mode: WorkstreamTabMode) => void;
  onStatusFilterChange?: (status: WorkstreamStatusFilter) => void;
  onOpenMemory: (key: string) => void;
  onOpenAsset?: (assetId: string) => void;
}

export function WorkstreamsView({
  initialSlug,
  initialMode = 'overview',
  initialStatusFilter = 'active',
  refreshTick,
  onSelectWorkstream,
  onStatusFilterChange,
  onOpenMemory,
  onOpenAsset,
}: WorkstreamsViewProps) {
  const nav = useWorkstreamsListNav({
    initialSlug, initialMode, initialStatusFilter, refreshTick, onSelectWorkstream,
  });
  const loadDetailRef = useRef<(slug: string) => Promise<void>>(async () => {});
  const editor = useWorkstreamEditor(nav.guards, nav.loadList, loadDetailRef);
  const { bundle, loadDetail } = useWorkstreamDetailLoader(nav.guards, editor.syncDraftsFromWorkstream);
  loadDetailRef.current = loadDetail;
  const refs = useWorkstreamRefsLoader(nav.guards, nav.setTab);
  const overviewUi = useWorkstreamOverviewUi(nav.guards);
  const todosUi = useWorkstreamTodosUi();
  const createModal = useCreateWorkstreamModal(nav.loadList, nav.openSubWorkstream);

  // Reset per-workstream interactive UI state ONLY when the selected workstream changes,
  // never on background SSE `refreshTick` revalidations.
  useEffect(() => {
    refs.resetRefs();
    overviewUi.resetOverviewUi();
    todosUi.resetTodosUi();
    editor.resetEditor();
    nav.guards.bumpResetSeqs();
  }, [nav.selectedSlug]);

  // Background SSE revalidation refreshes live data while preserving activeRef, search/page,
  // expanded timeline/doc panels, and in-progress Edit Doc drafts (even if Edit Doc opened
  // while an SSE fetch was already in flight).
  useEffect(() => {
    if (nav.selectedSlug) void loadDetail(nav.selectedSlug);
  }, [nav.selectedSlug, refreshTick]);

  useEffect(() => {
    if (nav.selectedSlug && nav.tab === 'refs') {
      void refs.loadRefs(nav.selectedSlug, refs.refQuery, refs.refPage);
    }
  }, [nav.selectedSlug, nav.tab, refs.refQuery, refs.refPage, refreshTick]);

  const activeDetail = bundle.detail && bundle.detail.slug === nav.selectedSlug ? bundle.detail : null;
  const sidebarGroups = useMemo(
    () => buildSidebarWorkstreamGroups(nav.list, nav.wsStatusFilter, nav.search, nav.sortBy, nav.selectedSlug),
    [nav.list, nav.wsStatusFilter, nav.search, nav.sortBy, nav.selectedSlug]
  );
  const todoHandlersById = useMemo(
    () => buildTodoHandlerMap(nav.list, bundle.subDag),
    [nav.list, bundle.subDag]
  );
  const hasSubWorkstreams = (bundle.subDag?.nodes.length ?? 0) > 0;
  const activeTodo = activeDetail ? (bundle.todos.find((i) => i.id === todosUi.modalTodo?.id) ?? null) : null;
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
        onOpenCreateModal={() => createModal.setOpen(true)}
        onStatusFilterChange={(next) => { nav.setWsStatusFilter(next); onStatusFilterChange?.(next); }}
        onToggleExpandParent={(id, exp) => nav.setExpandedParents((prev) => ({ ...prev, [id]: exp }))}
        onSelectParent={(slug) => { nav.guards.selectWorkstream(slug); nav.setMobileShowDetail(true); }}
      />
      <div className={`${nav.mobileShowDetail ? 'flex' : 'hidden md:flex'} min-w-0 flex-1 flex-col overflow-hidden`}>
        {activeDetail ? (
          <WorkstreamActivePane
            activeDetail={activeDetail} bundle={bundle} graphNodes={nav.graphNodes}
            tab={nav.tab} refreshTick={refreshTick} guards={nav.guards} editor={editor} refs={refs}
            overviewUi={overviewUi} todosUi={todosUi} todoHandlersById={todoHandlersById}
            onBackMobile={() => nav.setMobileShowDetail(false)} onOpenSubWorkstream={nav.openSubWorkstream}
            onTabChange={nav.setTab} onOpenMemory={onOpenMemory} onOpenAsset={onOpenAsset}
            loadList={nav.loadList} loadDetail={loadDetail}
          />
        ) : (
          <div className="flex flex-1 items-center justify-center text-sm text-[var(--ink-muted)]">
            {nav.selectedSlug
              ? 'Loading workstream…'
              : 'Select a workstream to explore its goal, iteration timeline, board, and reference tree.'}
          </div>
        )}
      </div>
      {createModal.open && (
        <CreateWorkstreamModal
          slug={createModal.slug} title={createModal.title} goal={createModal.goal}
          onSlugChange={createModal.setSlug} onTitleChange={createModal.setTitle}
          onGoalChange={createModal.setGoal} onClose={() => createModal.setOpen(false)}
          onCreate={() => void createModal.handleCreate()}
        />
      )}
      <TodoDetailModal
        todo={activeTodo} mode={todosUi.modalTodo?.mode} handlers={activeTodoHandlers}
        unassignedLabel={activeTodoUnassigned?.label} unassignedTitle={activeTodoUnassigned?.title}
        onModeChange={(m) => todosUi.setModalTodo({ id: todosUi.modalTodo!.id, mode: m })}
        onClose={() => todosUi.setModalTodo(null)}
        onSave={(item, payload) => saveEditTodoAction(activeDetail!.slug, item, payload, loadDetail)}
        onConflictReload={() => loadDetail(activeDetail!.slug)}
        onOpenWorkstream={(slug) => { nav.guards.selectWorkstream(slug); nav.setTab('overview'); }}
      />
    </div>
  );
}
