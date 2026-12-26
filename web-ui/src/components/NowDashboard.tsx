import { HOME_DIR_NAME } from '../branding';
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
  createNowTodo,
  cycleNowTodo,
  deleteNowTodo,
  saveEditedNowTodo,
  toggleNowWorkstreamPin,
  updateNowWorkstreamStatus,
  useNowDashboardData,
} from './now/useNowDashboardData';
import { useNowDashboardModel } from './now/useNowDashboardModel';
import { WorkstreamsBoard } from './now/WorkstreamsBoard';
import {
  TodoDetailModal,
  type TodoEditPayload,
  type TodoModalMode,
} from './TodoDetailModal';

interface NowDashboardProps {
  status: StatusResponse | null;
  refreshTick: number;
  onNavigateTab: (tab: string) => void;
  onOpenDailyDate?: (date: string) => void;
  onOpenWorkstream: (slug: string, mode?: 'overview' | 'canvas' | 'refs') => void;
  onOpenMemory: (key: string) => void;
}

function NowHeader({
  status,
  activeWorkstreamsCount,
  openTodosCount,
}: {
  status: StatusResponse | null;
  activeWorkstreamsCount: number;
  openTodosCount: number;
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
          {activeWorkstreamsCount} active workstreams · {openTodosCount} open todos ·{' '}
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
  modalTodo,
  todos,
  workstreams,
  todoHandlersById,
  onModeChange,
  onClose,
  onSave,
  onConflictReload,
  onOpenWorkstream,
}: {
  modalTodo: { id: string; mode: TodoModalMode } | null;
  todos: Todo[];
  workstreams: WorkstreamSummary[];
  todoHandlersById: Map<string, TodoHandlerWorkstream[]>;
  onModeChange: (nextMode: TodoModalMode) => void;
  onClose: () => void;
  onSave: (todo: Todo, payload: TodoEditPayload) => Promise<Todo | void>;
  onConflictReload: () => Promise<void>;
  onOpenWorkstream: (slug: string) => void;
}) {
  const activeTodo = todos.find((item) => item.id === modalTodo?.id) ?? null;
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
      mode={modalTodo?.mode}
      workstreamSlug={linkedWs?.slug}
      handlers={handlers}
      unassignedLabel={unassigned?.label}
      unassignedTitle={unassigned?.title}
      onModeChange={onModeChange}
      onClose={onClose}
      onSave={onSave}
      onConflictReload={onConflictReload}
      onOpenWorkstream={onOpenWorkstream}
    />
  );
}

export function NowDashboard({
  status,
  refreshTick,
  onNavigateTab,
  onOpenDailyDate,
  onOpenWorkstream,
  onOpenMemory,
}: NowDashboardProps) {
  const data = useNowDashboardData(refreshTick);
  const model = useNowDashboardModel(data.workstreams, data.todos, data.assets);

  const commitWorkstreamStatus = async (
    slug: string,
    nextStatus: 'active' | 'done',
    todoCascade: 'none' | 'complete' | 'cancel' = 'none'
  ) => {
    await updateNowWorkstreamStatus(slug, nextStatus, todoCascade);
    model.setConfirmDoneSlug(null);
    await data.loadExecution();
  };

  return (
    <div className="mx-auto max-w-7xl space-y-5 p-3.5 sm:p-6">
      <NowHeader
        status={status}
        activeWorkstreamsCount={model.activeWorkstreams.length}
        openTodosCount={model.openTodos.length}
      />

      <AttentionStrip
        blockedTodos={model.blockedTodos}
        blockedWorkstreams={model.blockedWorkstreams}
        failedAssets={model.failedAssets}
        onSelectBlockedTodos={() => model.setTodoFilter('blocked')}
        onSelectBlockedWorkstreams={() => model.setWsFilter('blocked')}
        onNavigateAssets={() => onNavigateTab('assets')}
        onUnblockTodo={(t) => void cycleNowTodo(t).then(() => data.loadExecution())}
        onOpenWorkstream={onOpenWorkstream}
        onClearWorkstreamBlockers={(ws) =>
          void clearNowWorkstreamBlockers(ws).then(() => data.loadExecution())
        }
      />

      <div className="grid gap-6 lg:h-[760px] lg:grid-cols-12">
        <WorkstreamsBoard
          totalWorkstreamsCount={data.workstreams.length}
          filteredWorkstreams={model.filteredWorkstreams}
          wsFilter={model.wsFilter}
          wsQuery={model.wsQuery}
          confirmDoneSlug={model.confirmDoneSlug}
          onSelectWsFilter={model.setWsFilter}
          onChangeWsQuery={model.setWsQuery}
          onViewAllWorkstreams={() => onNavigateTab('workstreams')}
          onOpenWorkstream={onOpenWorkstream}
          onTogglePin={(ws) =>
            void toggleNowWorkstreamPin(ws).then(() => {
              model.setConfirmDoneSlug(null);
              return data.loadExecution();
            })
          }
          onCommitStatus={(slug, nextStatus, cascade) =>
            void commitWorkstreamStatus(slug, nextStatus, cascade)
          }
          onRequestMarkDone={(ws) =>
            ws.open_todos_count > 0
              ? model.setConfirmDoneSlug(ws.slug)
              : void commitWorkstreamStatus(ws.slug, 'done', 'none')
          }
          onDismissConfirmDone={() => model.setConfirmDoneSlug(null)}
        />

        <TodoPanel
          openTodosCount={model.openTodos.length}
          blockedTodosCount={model.blockedTodos.length}
          activeWorkstreams={model.activeWorkstreams}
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
          onSelectTodoFilter={model.setTodoFilter}
          onSelectTodoSort={model.setTodoSort}
          onSelectTodoGroupMode={model.setTodoGroupMode}
          onChangeTodoSearch={model.setTodoSearch}
          onToggleTodoGroup={model.toggleTodoGroup}
          onToggleTodoExpand={model.toggleTodoExpand}
          onCreateTodo={async (args) => {
            await createNowTodo(args);
            await data.loadExecution();
          }}
          onCycleTodo={(t) => void cycleNowTodo(t).then(() => data.loadExecution())}
          onOpenTodoDoc={(item) => model.setModalTodo({ id: item.id, mode: 'view' })}
          onEditTodo={(t) => model.setModalTodo({ id: t.id, mode: 'edit' })}
          onDeleteTodo={(t) => void deleteNowTodo(t).then(() => data.loadExecution())}
          onOpenWorkstream={onOpenWorkstream}
        />
      </div>

      <RecentActivitySection
        activity={data.activity}
        activeWorkstreams={model.activeWorkstreams}
        onLogMilestone={async (summary, workstreamId) => {
          await createNowMilestone(summary, workstreamId);
          await Promise.allSettled([data.loadExecution(), data.reloadActivity()]);
        }}
        onOpenMemory={onOpenMemory}
        onOpenWorkstream={onOpenWorkstream}
      />

      <AutopilotFooter
        status={status}
        graph={data.graph}
        assets={data.assets}
        dailyDays={data.dailyDays}
        activity={data.activity}
        onNavigateTab={onNavigateTab}
        onOpenDailyDate={onOpenDailyDate}
      />

      <NowTodoModalHost
        modalTodo={model.modalTodo}
        todos={data.todos}
        workstreams={data.workstreams}
        todoHandlersById={model.todoHandlersById}
        onModeChange={(nextMode) => model.setModalTodo({ id: model.modalTodo!.id, mode: nextMode })}
        onClose={() => model.setModalTodo(null)}
        onSave={async (todo, payload) => {
          const saved = await saveEditedNowTodo(todo, payload);
          await data.loadExecution();
          return saved;
        }}
        onConflictReload={() => data.loadExecution()}
        onOpenWorkstream={(slug) => onOpenWorkstream(slug, 'overview')}
      />
    </div>
  );
}
