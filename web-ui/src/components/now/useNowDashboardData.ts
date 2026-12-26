import { useCallback, useEffect, useState } from 'react';
import { api, getActiveSpace } from '../../lib/api';
import { useLatestRequest } from '../../lib/useLatestRequest';
import type {
  ActivityItem,
  AssetRecord,
  DailyDaySummary,
  GraphOverviewResponse,
  Todo,
  TodoAttachment,
  WorkstreamSummary,
} from '../../types';
import type { TodoEditPayload } from '../TodoDetailModal';
import { TODO_NEXT_STATUS } from './nowSelectors';

export function useNowDashboardData(refreshTick: number) {
  const [workstreams, setWorkstreams] = useState<WorkstreamSummary[]>([]);
  const [todos, setTodos] = useState<Todo[]>([]);
  const [activity, setActivity] = useState<ActivityItem[]>([]);
  const [dailyDays, setDailyDays] = useState<DailyDaySummary[] | null>(null);
  const [graph, setGraph] = useState<GraphOverviewResponse | null>(null);
  const [assets, setAssets] = useState<AssetRecord[]>([]);
  const executionReq = useLatestRequest();
  const activityReq = useLatestRequest();

  const loadExecution = useCallback(async () => {
    const ticket = executionReq.begin();
    const originSpace = getActiveSpace();
    const [wsRes, todoRes] = await Promise.all([
      api.listWorkstreams(),
      api.listTodos({ limit: 200 }),
    ]);
    if (!executionReq.isCurrent(ticket) || getActiveSpace() !== originSpace) return;
    setWorkstreams(wsRes.workstreams);
    setTodos(todoRes.todos);
  }, [executionReq]);

  const reloadActivity = useCallback(async () => {
    const ticket = activityReq.begin();
    const originSpace = getActiveSpace();
    const actRes = await api.activity(80);
    if (!activityReq.isCurrent(ticket) || getActiveSpace() !== originSpace) return;
    setActivity(actRes.items);
  }, [activityReq]);

  useEffect(() => {
    const controller = new AbortController();
    const init = { signal: controller.signal };
    const originSpace = getActiveSpace();
    const execTicket = executionReq.begin();
    const actTicket = activityReq.begin();
    const settle = <T,>(promise: Promise<T>, apply: (val: T) => void, guard?: () => boolean) => {
      promise.then(
        (val) => {
          if (controller.signal.aborted || getActiveSpace() !== originSpace) return;
          if (guard && !guard()) return;
          apply(val);
        },
        () => {
          /* aborted on space/tick switch or transient background fetch failure */
        }
      );
    };
    const isExecCurrent = () => executionReq.isCurrent(execTicket);
    const isActCurrent = () => activityReq.isCurrent(actTicket);
    settle(api.listWorkstreams(undefined, init), (r) => setWorkstreams(r.workstreams), isExecCurrent);
    settle(api.listTodos({ limit: 200 }, init), (r) => setTodos(r.todos), isExecCurrent);
    settle(api.activity(80, init), (r) => setActivity(r.items), isActCurrent);
    settle(api.listDaily({ days: 14 }, init), (r) => setDailyDays(r.days));
    settle(api.graphOverview(init), (r) => setGraph(r));
    settle(api.listAssets({ limit: 100, exclude_skills: true }, init), (r) =>
      setAssets(r.assets)
    );
    return () => {
      controller.abort();
      executionReq.invalidate();
      activityReq.invalidate();
    };
  }, [refreshTick, executionReq, activityReq]);

  return { workstreams, todos, activity, dailyDays, graph, assets, loadExecution, reloadActivity };
}

export async function createNowTodo(args: {
  title: string;
  priority: number;
  workstreamId: string;
  attachments: TodoAttachment[];
}): Promise<void> {
  await api.manageTodo({
    action: 'create',
    title: args.title,
    priority: args.priority,
    ...(args.workstreamId ? { workstream_id: args.workstreamId } : { clear_workstream: true }),
    source: 'user',
    status: 'next',
    ...(args.attachments.length > 0 ? { attachments: args.attachments } : {}),
  });
}

export async function cycleNowTodo(t: Todo): Promise<void> {
  const next = TODO_NEXT_STATUS[t.status] || 'next';
  await api.manageTodo({
    action: 'update',
    id: t.id,
    status: next,
    expected_revision: t.revision,
  });
}

export async function saveEditedNowTodo(todo: Todo, payload: TodoEditPayload): Promise<Todo> {
  const includeAttachments =
    payload.attachments.length > 0 || (todo.attachments ?? []).length > 0;
  const res = await api.manageTodo({
    action: 'update',
    id: todo.id,
    title: payload.title,
    description: payload.description,
    priority: payload.priority,
    expected_revision: payload.expected_revision,
    ...(includeAttachments ? { attachments: payload.attachments } : {}),
  });
  return res.todo;
}

export async function updateNowWorkstreamStatus(
  slug: string,
  nextStatus: 'active' | 'done',
  todoCascade: 'none' | 'complete' | 'cancel' = 'none'
): Promise<void> {
  await api.manageWorkstream({
    action: 'update',
    slug,
    status: nextStatus,
    ...(todoCascade === 'complete'
      ? { complete_open_todos: true }
      : todoCascade === 'cancel'
        ? { cancel_open_todos: true }
        : {}),
  });
}

export async function toggleNowWorkstreamPin(ws: WorkstreamSummary): Promise<void> {
  await api.manageWorkstream({
    action: ws.pinned ? 'unpin' : 'pin',
    slug: ws.slug,
  });
}

export async function clearNowWorkstreamBlockers(ws: WorkstreamSummary): Promise<void> {
  await api.manageWorkstream({
    action: 'update',
    slug: ws.slug,
    blockers: [],
    ...(ws.status === 'blocked' ? { status: 'active' } : {}),
  });
}

export async function deleteNowTodo(todo: Todo): Promise<void> {
  await api.manageTodo({
    action: 'delete',
    id: todo.id,
    expected_revision: todo.revision,
  });
}

export async function createNowMilestone(summary: string, workstreamId?: string): Promise<void> {
  await api.createTimeline({
    kind: 'milestone',
    summary,
    workstream_id: workstreamId || undefined,
  });
}
