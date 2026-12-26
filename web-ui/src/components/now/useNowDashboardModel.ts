import { useState } from 'react';
import {
  groupTodosByWorkstream,
  type TodoGroupMode,
  type TodoSortMode,
} from '../../lib/todoSort';
import { buildTodoHandlerMap } from '../../lib/workstreamDag';
import type { AssetRecord, Todo, WorkstreamSummary } from '../../types';
import type { TodoModalMode } from '../TodoDetailModal';
import {
  filterAndSortTodos,
  filterAndSortWorkstreams,
  isWorkstreamBlocked,
  isWorkstreamDone,
  type TodoFilterMode,
  type WsFilterMode,
} from './nowSelectors';

function deriveNowCollections(args: {
  workstreams: WorkstreamSummary[];
  todos: Todo[];
  assets: AssetRecord[];
  wsFilter: WsFilterMode;
  wsQuery: string;
  todoFilter: TodoFilterMode;
  todoSearch: string;
  todoSort: TodoSortMode;
}) {
  const wsById = new Map(args.workstreams.map((w) => [w.id, w]));
  const todoHandlersById = buildTodoHandlerMap(args.workstreams);
  const openTodos = args.todos.filter((t) => t.status !== 'done' && t.status !== 'cancelled');
  const blockedTodos = args.todos.filter((t) => t.status === 'blocked');
  const blockedWorkstreams = args.workstreams.filter(isWorkstreamBlocked);
  const activeWorkstreams = args.workstreams.filter((w) => !isWorkstreamDone(w));
  const failedAssets = args.assets.filter((a) => a.verification_status === 'failed');
  const filteredWorkstreams = filterAndSortWorkstreams(
    args.workstreams,
    wsById,
    args.wsFilter,
    args.wsQuery
  );
  const filteredTodos = filterAndSortTodos(
    args.todos,
    wsById,
    args.todoFilter,
    args.todoSearch,
    args.todoSort
  );
  const groupedTodos = groupTodosByWorkstream(filteredTodos, wsById);

  return {
    wsById,
    todoHandlersById,
    openTodos,
    blockedTodos,
    blockedWorkstreams,
    activeWorkstreams,
    failedAssets,
    filteredWorkstreams,
    filteredTodos,
    groupedTodos,
  };
}

export function useNowDashboardModel(
  workstreams: WorkstreamSummary[],
  todos: Todo[],
  assets: AssetRecord[]
) {
  const [wsFilter, setWsFilter] = useState<WsFilterMode>('active');
  const [wsQuery, setWsQuery] = useState('');
  const [todoFilter, setTodoFilter] = useState<TodoFilterMode>('open');
  const [todoSort, setTodoSort] = useState<TodoSortMode>('recent');
  const [todoGroupMode, setTodoGroupMode] = useState<TodoGroupMode>('flat');
  const [collapsedTodoGroups, setCollapsedTodoGroups] = useState<Record<string, boolean>>({});
  const [todoSearch, setTodoSearch] = useState('');
  const [modalTodo, setModalTodo] = useState<{ id: string; mode: TodoModalMode } | null>(null);
  const [expandedTodoIds, setExpandedTodoIds] = useState<Record<string, boolean>>({});
  const [confirmDoneSlug, setConfirmDoneSlug] = useState<string | null>(null);

  const toggleTodoGroup = (key: string) =>
    setCollapsedTodoGroups((prev) => ({ ...prev, [key]: !prev[key] }));
  const toggleTodoExpand = (id: string) =>
    setExpandedTodoIds((prev) => ({ ...prev, [id]: !prev[id] }));

  const derived = deriveNowCollections({
    workstreams,
    todos,
    assets,
    wsFilter,
    wsQuery,
    todoFilter,
    todoSearch,
    todoSort,
  });

  return {
    wsFilter,
    setWsFilter,
    wsQuery,
    setWsQuery,
    todoFilter,
    setTodoFilter,
    todoSort,
    setTodoSort,
    todoGroupMode,
    setTodoGroupMode,
    collapsedTodoGroups,
    toggleTodoGroup,
    todoSearch,
    setTodoSearch,
    modalTodo,
    setModalTodo,
    expandedTodoIds,
    toggleTodoExpand,
    confirmDoneSlug,
    setConfirmDoneSlug,
    ...derived,
  };
}
