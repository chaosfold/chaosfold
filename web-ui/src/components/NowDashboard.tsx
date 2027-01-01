import { useEffect, useRef, useState } from 'react';
import { HOME_DIR_NAME } from '../branding';
import { formatApiError, getActiveSpace, isRevisionConflictError } from '../lib/api';
import { Cpu, Sparkles } from 'lucide-react';
import {
  resolveTodoUnassignedInfo,
  type TodoHandlerWorkstream,
} from '../lib/workstreamDag';
import type { StatusResponse, Todo, WorkstreamSummary } from '../types';
import { AttentionStrip } from './now/AttentionStrip';
import { AutopilotFooter } from './now/AutopilotFooter';
import { RecentActivitySection } from './now/RecentActivitySection';
import { TodoPanel } from './now/TodoPanel';
import {
  clearNowWorkstreamBlockers,
  createNowMilestone,
  cycleNowTodo,
  deleteNowTodo,
  toggleNowWorkstreamPin,
  updateNowTodoPriority,
  updateNowWorkstreamStatus,
  useNowDashboardData,
} from './now/useNowDashboardData';
import { useNowDashboardModel } from './now/useNowDashboardModel';
import { WorkstreamsBoard } from './now/WorkstreamsBoard';
import { TodoDetailModal } from './TodoDetailModal';

interface NowDashboardProps {
  status: StatusResponse | null;
  refreshTick: number;
  scopeGen?: number;
  navVisitGen?: number;
  activeScope?: string;
  initialTodoId?: string | null;
  highlightQuery?: string | null;
  onClearTodo?: () => void;
  onClearHighlight?: () => void;
  onNavigateTab: (tab: string) => void;
  onOpenDailyDate?: (date: string) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onOpenMemory: (key: string) => void;
}

function NowHeader({
  status,
  activeWorkstreamsCount,
  openTodosCount,
  workstreamsLoaded,
  todosLoaded,
  workstreamsFailed,
  todosFailed,
}: {
  status: StatusResponse | null;
  activeWorkstreamsCount: number;
  openTodosCount: number;
  workstreamsLoaded?: boolean;
  todosLoaded?: boolean;
  workstreamsFailed?: boolean;
  todosFailed?: boolean;
}) {
  return (
    <div className="flex flex-wrap items-end justify-between gap-4">
      <div>
        <div className="inline-flex items-center gap-1.5 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--ink-secondary)]">
          <Sparkles className="h-3 w-3 text-indigo-500" />
          Execution Cockpit · Agent Memory on Autopilot
        </div>
        <h1 className="mt-1.5 text-2xl font-bold tracking-tight">Today / Now</h1>
        <p className="mt-0.5 text-xs text-[var(--ink-secondary)]">
          {workstreamsFailed || !workstreamsLoaded ? '—' : activeWorkstreamsCount} active
          workstreams · {todosFailed || !todosLoaded ? '—' : openTodosCount} open todos ·{' '}
          <code className="font-mono-code">{status?.home || `~/${HOME_DIR_NAME}`}</code>
        </p>
      </div>
      <div className="flex items-center gap-2 text-xs text-[var(--ink-muted)]">
        <Cpu className="h-3.5 w-3.5" />
        <span>{status?.replica.device_label}</span>
        <span>·</span>
        <span className="font-mono-code">{status?.replica.replica_id.slice(0, 14)}…</span>
      </div>
    </div>
  );
}

function NowTodoModalHost({
  modalTodoId,
  todos,
  workstreams,
  todoHandlersById,
  highlightQuery,
  onClearHighlight,
  onClose,
  onOpenWorkstream,
}: {
  modalTodoId: string | null;
  todos: Todo[];
  workstreams: WorkstreamSummary[];
  todoHandlersById: Map<string, TodoHandlerWorkstream[]>;
  highlightQuery?: string | null;
  onClearHighlight?: () => void;
  onClose: () => void;
  onOpenWorkstream: (slug: string) => void;
}) {
  const activeTodo = modalTodoId ? (todos.find((item) => item.id === modalTodoId) ?? null) : null;
  const linkedWs = activeTodo?.workstream_id
    ? workstreams.find((w) => w.id === activeTodo.workstream_id)
    : undefined;
  const handlers = activeTodo ? (todoHandlersById.get(activeTodo.id) ?? []) : [];
  const unassigned = activeTodo
    ? resolveTodoUnassignedInfo(
        activeTodo.status,
        handlers.length,
        linkedWs ? { hasChildren: (linkedWs.child_workstreams_count ?? 0) > 0 } : null
      )
    : null;

  return (
    <TodoDetailModal
      todo={activeTodo}
      mode="view"
      workstreamSlug={linkedWs?.slug}
      handlers={handlers}
      unassignedLabel={unassigned?.label}
      unassignedTitle={unassigned?.title}
      highlightQuery={highlightQuery}
      onClearHighlight={onClearHighlight}
      onClose={onClose}
      onOpenWorkstream={onOpenWorkstream}
    />
  );
}

function formatNowMutationError(err: unknown, context: string, refreshed: boolean): string {
  if (isRevisionConflictError(err)) {
    return refreshed
      ? `${context} changed concurrently (409 Conflict). Refreshed latest state — review and retry.`
      : `${context} changed concurrently (409 Conflict), and refreshing latest state failed.`;
  }
  return formatApiError(err, `Failed to update ${context}`);
}

function ActionAlertBanner({
  message,
  onRetry,
  onDismiss,
}: {
  message: string;
  onRetry?: () => void;
  onDismiss: () => void;
}) {
  return (
    <div
      role="alert"
      className="flex items-center justify-between gap-3 rounded-xl border border-amber-500/35 bg-amber-500/10 px-4 py-2.5 text-xs text-amber-900 dark:text-amber-200"
    >
      <span>{message}</span>
      <div className="flex shrink-0 items-center gap-2">
        {onRetry && (
          <button
            type="button"
            onClick={onRetry}
            className="font-semibold underline hover:opacity-80"
          >
            Retry
          </button>
        )}
        <button
          type="button"
          onClick={onDismiss}
          className="font-semibold underline hover:opacity-80"
        >
          Dismiss
        </button>
      </div>
    </div>
  );
}

function useNowActions(
  loadExecution: () => Promise<Todo[] | null>,
  setConfirmDoneSlug: (slug: string | null) => void,
  scopeGen: number
) {
  const [actionAlertState, setActionAlertState] = useState<{ gen: number; text: string | null }>({
    gen: scopeGen,
    text: null,
  });
  const setActionAlert = (text: string | null) =>
    setActionAlertState({ gen: scopeGenRef.current, text });
  const actionAlert = actionAlertState.gen === scopeGen ? actionAlertState.text : null;
  const [busyTodoIds, setBusyTodoIds] = useState<Set<string>>(() => new Set());
  const busyKeysRef = useRef<Map<string, symbol>>(new Map());
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;
  const prevScopeGenRef = useRef(scopeGen);

  const syncBusyTodoIds = () => {
    const ids = new Set<string>();
    for (const k of busyKeysRef.current.keys()) {
      if (k.startsWith('todo:')) ids.add(k.slice(5));
    }
    setBusyTodoIds(ids);
  };

  useEffect(() => {
    if (prevScopeGenRef.current === scopeGen) return;
    prevScopeGenRef.current = scopeGen;
    setActionAlert(null);
    busyKeysRef.current.clear();
    setBusyTodoIds(new Set());
  }, [scopeGen]);

  const runGuardedAction = async (
    key: string,
    context: string,
    op: () => Promise<void>,
    opts?: { onSuccessCleanup?: () => void; onErrorCleanup?: () => void }
  ) => {
    if (busyKeysRef.current.has(key)) return;
    const token = Symbol(key);
    const originSpace = getActiveSpace();
    const originScopeGen = scopeGenRef.current;
    const isSameContext = () =>
      getActiveSpace() === originSpace && scopeGenRef.current === originScopeGen;

    busyKeysRef.current.set(key, token);
    if (key.startsWith('todo:')) syncBusyTodoIds();
    setActionAlert(null);
    try {
      await op();
      if (!isSameContext()) return;
      opts?.onSuccessCleanup?.();
      try {
        await loadExecution();
      } catch (refreshErr) {
        if (isSameContext()) {
          setActionAlert(
            `Updated ${context}, but refreshing the board failed: ${formatApiError(refreshErr, 'Unknown error')}`
          );
        }
      }
    } catch (err) {
      if (!isSameContext()) return;
      opts?.onErrorCleanup?.();
      let refreshed = false;
      try {
        refreshed = (await loadExecution()) !== null;
      } catch {
        refreshed = false;
      }
      if (isSameContext()) {
        setActionAlert(formatNowMutationError(err, context, refreshed));
      }
    } finally {
      if (busyKeysRef.current.get(key) === token) {
        busyKeysRef.current.delete(key);
        if (key.startsWith('todo:')) syncBusyTodoIds();
      }
    }
  };

  return {
    actionAlert,
    busyTodoIds,
    setActionAlert,
    dismissActionAlert: () => setActionAlert(null),
    handleClearBlockers: (ws: WorkstreamSummary) =>
      runGuardedAction(`ws:clear:${ws.slug}`, `Workstream "${ws.slug}"`, () =>
        clearNowWorkstreamBlockers(ws)
      ),
    handleTogglePin: (ws: WorkstreamSummary) =>
      runGuardedAction(
        `ws:pin:${ws.slug}`,
        `Workstream "${ws.slug}"`,
        () => toggleNowWorkstreamPin(ws),
        { onSuccessCleanup: () => setConfirmDoneSlug(null) }
      ),
    commitWorkstreamStatus: (
      slug: string,
      nextStatus: 'active' | 'done',
      todoCascade: 'none' | 'complete' | 'cancel' = 'none'
    ) =>
      runGuardedAction(
        `ws:status:${slug}`,
        `Workstream "${slug}"`,
        () => updateNowWorkstreamStatus(slug, nextStatus, todoCascade),
        {
          onSuccessCleanup: () => setConfirmDoneSlug(null),
          onErrorCleanup: () => setConfirmDoneSlug(null),
        }
      ),
    handleCycleTodo: (t: Todo) =>
      runGuardedAction(`todo:${t.id}`, `Todo "${t.title}"`, () => cycleNowTodo(t)),
    handleChangeTodoPriority: (t: Todo, priority: number) =>
      runGuardedAction(`todo:${t.id}`, `Todo "${t.title}"`, () =>
        updateNowTodoPriority(t, priority)
      ),
    handleDeleteTodo: (t: Todo) =>
      runGuardedAction(`todo:${t.id}`, `Todo "${t.title}"`, () => deleteNowTodo(t)),
    handleLogMilestone: async (
      summary: string,
      workstreamId: string | undefined,
      reloadActivity: (opts?: { surfaceError?: boolean; surfaceErrorIfEmpty?: boolean }) => Promise<void>
    ) => {
      const originSpace = getActiveSpace();
      const originScopeGen = scopeGenRef.current;
      await createNowMilestone(summary, workstreamId);
      if (getActiveSpace() !== originSpace || scopeGenRef.current !== originScopeGen) return;
      await Promise.allSettled([loadExecution(), reloadActivity({ surfaceErrorIfEmpty: true })]);
    },
  };
}

function useConsumeNowTodoDeepLink(
  initialTodoId: string | null,
  todos: Todo[],
  todosLoaded: boolean,
  scopeGen: number,
  navVisitGen: number,
  setModalTodoId: (id: string | null) => void
) {
  const [missingTodoAlertState, setMissingTodoAlertState] = useState<{ gen: number; text: string | null }>({
    gen: scopeGen,
    text: null,
  });
  const missingTodoAlert = missingTodoAlertState.gen === scopeGen ? missingTodoAlertState.text : null;
  const consumedTodoKeyRef = useRef<string | null>(null);
  const setModalTodoIdRef = useRef(setModalTodoId);
  setModalTodoIdRef.current = setModalTodoId;

  useEffect(() => {
    setMissingTodoAlertState({ gen: scopeGen, text: null });
  }, [scopeGen, navVisitGen]);

  useEffect(() => {
    if (!initialTodoId) {
      consumedTodoKeyRef.current = null;
      return;
    }
    if (!todosLoaded) return;
    const key = `${navVisitGen}\0${scopeGen}\0${initialTodoId}`;
    if (consumedTodoKeyRef.current === key) return;
    consumedTodoKeyRef.current = key;
    if (todos.some((t) => t.id === initialTodoId)) {
      setMissingTodoAlertState({ gen: scopeGen, text: null });
      setModalTodoIdRef.current(initialTodoId);
    } else {
      setMissingTodoAlertState({
        gen: scopeGen,
        text: `Todo "${initialTodoId}" was not found in this scope.`,
      });
    }
  }, [initialTodoId, todos, todosLoaded, scopeGen, navVisitGen]);

  const cancelPending = () => {
    setMissingTodoAlertState({ gen: scopeGen, text: null });
    if (initialTodoId) {
      consumedTodoKeyRef.current = `${navVisitGen}\0${scopeGen}\0${initialTodoId}`;
    }
  };

  return {
    missingTodoAlert,
    dismissMissingTodoAlert: () => setMissingTodoAlertState({ gen: scopeGen, text: null }),
    cancelPending,
  };
}

function NowAlertStack({
  loadError,
  actionAlert,
  missingTodoAlert,
  onRetryLoad,
  onDismissLoad,
  onDismissAction,
}: {
  loadError: string | null;
  actionAlert: string | null;
  missingTodoAlert: string | null;
  onRetryLoad: () => void;
  onDismissLoad: () => void;
  onDismissAction: () => void;
}) {
  return (
    <>
      {loadError && (
        <ActionAlertBanner message={loadError} onRetry={onRetryLoad} onDismiss={onDismissLoad} />
      )}
      {(actionAlert || missingTodoAlert) && (
        <ActionAlertBanner message={actionAlert ?? missingTodoAlert!} onDismiss={onDismissAction} />
      )}
    </>
  );
}

export function NowDashboard({
  status, refreshTick, scopeGen = 0, navVisitGen = 0, activeScope = 'all',
  initialTodoId = null, highlightQuery = null, onClearTodo, onClearHighlight,
  onNavigateTab, onOpenDailyDate, onOpenWorkstream, onOpenMemory,
}: NowDashboardProps) {
  const data = useNowDashboardData(refreshTick, scopeGen);
  const model = useNowDashboardModel(
    data.workstreams, data.todos, data.assets, scopeGen, data.todosLoaded, data.todosFailed
  );
  const actions = useNowActions(data.loadExecution, model.setConfirmDoneSlug, scopeGen);
  const todoDeepLink = useConsumeNowTodoDeepLink(
    initialTodoId, data.todos, data.todosLoaded, scopeGen, navVisitGen, model.setModalTodoId
  );

  return (
    <div className="mx-auto max-w-7xl space-y-5 p-3.5 sm:p-6">
      <NowHeader
        status={status}
        activeWorkstreamsCount={model.activeWorkstreams.length}
        openTodosCount={model.openTodos.length}
        workstreamsLoaded={data.workstreamsLoaded}
        todosLoaded={data.todosLoaded}
        workstreamsFailed={data.workstreamsFailed}
        todosFailed={data.todosFailed}
      />

      <NowAlertStack
        loadError={data.loadError}
        actionAlert={actions.actionAlert}
        missingTodoAlert={todoDeepLink.missingTodoAlert}
        onRetryLoad={() => void data.loadExecution({ surfaceError: true }).catch(() => {})}
        onDismissLoad={data.dismissLoadError}
        onDismissAction={() => {
          actions.dismissActionAlert();
          todoDeepLink.dismissMissingTodoAlert();
        }}
      />

      <AttentionStrip
        loaded={data.workstreamsLoaded && data.todosLoaded && data.assetsLoaded}
        failed={data.workstreamsFailed || data.todosFailed || Boolean(data.assetsError)}
        blockedTodos={model.blockedTodos}
        blockedWorkstreams={model.blockedWorkstreams}
        failedAssets={model.failedAssets}
        busyTodoIds={actions.busyTodoIds}
        onSelectBlockedTodos={() => model.setTodoFilter('blocked')}
        onSelectBlockedWorkstreams={() => model.setWsFilter('blocked')}
        onNavigateAssets={() => onNavigateTab('assets')}
        onUnblockTodo={(t) => void actions.handleCycleTodo(t)}
        onOpenWorkstream={onOpenWorkstream}
        onClearWorkstreamBlockers={(ws) => void actions.handleClearBlockers(ws)}
      />

      <div className={`grid gap-6 lg:grid-cols-12 ${data.workstreamsLoaded && data.todosLoaded && !data.workstreamsFailed && !data.todosFailed && data.workstreams.length === 0 && data.todos.length === 0 ? 'lg:items-stretch' : 'lg:h-[760px]'}`}>
        <WorkstreamsBoard
          scopeGen={scopeGen}
          loaded={data.workstreamsLoaded}
          showInstallHint={status != null && (status.active_sessions?.length ?? 0) === 0}
          totalWorkstreamsCount={data.workstreams.length}
          loadFailed={data.workstreamsFailed}
          filteredWorkstreams={model.filteredWorkstreams}
          wsFilter={model.wsFilter}
          wsQuery={model.wsQuery}
          confirmDoneSlug={model.confirmDoneSlug}
          onSelectWsFilter={model.setWsFilter}
          onChangeWsQuery={model.setWsQuery}
          onViewAllWorkstreams={() => onNavigateTab('workstreams')}
          onOpenWorkstream={onOpenWorkstream}
          onTogglePin={(ws) => void actions.handleTogglePin(ws)}
          onCommitStatus={(slug, nextStatus, cascade) =>
            void actions.commitWorkstreamStatus(slug, nextStatus, cascade)
          }
          onRequestMarkDone={(ws) =>
            ws.open_todos_count > 0
              ? model.setConfirmDoneSlug(ws.slug)
              : void actions.commitWorkstreamStatus(ws.slug, 'done', 'none')
          }
          onDismissConfirmDone={() => model.setConfirmDoneSlug(null)}
        />

        <TodoPanel
          scopeGen={scopeGen}
          loaded={data.todosLoaded}
          loadFailed={data.todosFailed}
          totalTodosCount={data.todos.length}
          openTodosCount={model.openTodos.length}
          blockedTodosCount={model.blockedTodos.length}
          filteredTodos={model.filteredTodos}
          groupedTodos={model.groupedTodos}
          wsById={model.wsById}
          todoHandlersById={model.todoHandlersById}
          todoFilter={model.todoFilter}
          todoSort={model.todoSort}
          todoGroupMode={model.todoGroupMode}
          todoSearch={model.todoSearch}
          collapsedTodoGroups={model.collapsedTodoGroups}
          expandedTodoIds={model.expandedTodoIds}
          busyTodoIds={actions.busyTodoIds}
          onSelectTodoFilter={model.setTodoFilter}
          onSelectTodoSort={model.setTodoSort}
          onSelectTodoGroupMode={model.setTodoGroupMode}
          onChangeTodoSearch={model.setTodoSearch}
          onToggleTodoGroup={model.toggleTodoGroup}
          onToggleTodoExpand={model.toggleTodoExpand}
          onCycleTodo={(t) => void actions.handleCycleTodo(t)}
          onChangeTodoPriority={(t, p) => void actions.handleChangeTodoPriority(t, p)}
          onOpenTodoDoc={(item) => {
            todoDeepLink.cancelPending();
            model.setModalTodoId(item.id);
          }}
          onDeleteTodo={(t) => void actions.handleDeleteTodo(t)}
          onOpenWorkstream={onOpenWorkstream}
        />
      </div>

      <RecentActivitySection
        key={scopeGen}
        activity={data.activity}
        loaded={data.activityLoaded}
        loadError={data.activityError}
        retrying={data.retryingActivity}
        onRetry={() => void data.retryActivity()}
        activeWorkstreams={model.activeWorkstreams}
        onLogMilestone={(summary, workstreamId) =>
          actions.handleLogMilestone(summary, workstreamId, data.reloadActivity)
        }
        onOpenMemory={onOpenMemory}
        onOpenWorkstream={onOpenWorkstream}
      />

      <AutopilotFooter
        status={status} graph={data.graph} graphLoaded={data.graphLoaded} graphError={data.graphError}
        assets={data.assets} assetsLoaded={data.assetsLoaded} assetsError={data.assetsError}
        dailyDays={data.dailyDays} activity={data.activity} activeScope={activeScope}
        retryingAutopilot={data.retryingAutopilot}
        onNavigateTab={onNavigateTab} onOpenDailyDate={onOpenDailyDate}
        onRetryAutopilot={() => void data.reloadAutopilot()}
      />

      <NowTodoModalHost
        modalTodoId={model.modalTodoId} todos={data.todos} workstreams={data.workstreams}
        todoHandlersById={model.todoHandlersById}
        highlightQuery={highlightQuery} onClearHighlight={onClearHighlight}
        onClose={() => { model.setModalTodoId(null); onClearTodo?.(); }}
        onOpenWorkstream={(slug) => onOpenWorkstream(slug, 'overview')}
      />
    </div>
  );
}
