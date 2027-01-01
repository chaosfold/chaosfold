import { useEffect, useRef, useState } from 'react';
import {
  groupTodosByWorkstream,
  type TodoGroupMode,
  type TodoSortMode,
} from '../../lib/todoSort';
import { buildTodoHandlerMap } from '../../lib/workstreamDag';
import type { AssetRecord, Todo, WorkstreamSummary } from '../../types';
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

function useResetNowOverlays(args: {
  scopeGen: number;
  todos: Todo[];
  todosLoaded: boolean;
  todosFailed: boolean;
  modalTodoId: string | null;
  onResetScope: () => void;
  setModalTodoId: (id: string | null) => void;
}) {
  const prevScopeGenRef = useRef(args.scopeGen);
  const onResetScopeRef = useRef(args.onResetScope);
  onResetScopeRef.current = args.onResetScope;
  useEffect(() => {
    if (prevScopeGenRef.current === args.scopeGen) return;
    prevScopeGenRef.current = args.scopeGen;
    onResetScopeRef.current();
  }, [args.scopeGen]);

  useEffect(() => {
    if (
      args.modalTodoId &&
      args.todosLoaded &&
      !args.todosFailed &&
      !args.todos.some((t) => t.id === args.modalTodoId)
    ) {
      args.setModalTodoId(null);
    }
  }, [args.modalTodoId, args.todos, args.todosLoaded, args.todosFailed, args.setModalTodoId]);
}

function useNowFilterState() {
  const [wsFilter, setWsFilter] = useState<WsFilterMode>('active');
  const [wsQuery, setWsQuery] = useState('');
  const [todoFilter, setTodoFilter] = useState<TodoFilterMode>('open');
  const [todoSort, setTodoSort] = useState<TodoSortMode>('recent');
  const [todoGroupMode, setTodoGroupMode] = useState<TodoGroupMode>('flat');
  const [collapsedTodoGroups, setCollapsedTodoGroups] = useState<Record<string, boolean>>({});
  const [todoSearch, setTodoSearch] = useState('');
  const [expandedTodoIds, setExpandedTodoIds] = useState<Record<string, boolean>>({});

  const toggleTodoGroup = (key: string) =>
    setCollapsedTodoGroups((prev) => ({ ...prev, [key]: !prev[key] }));
  const toggleTodoExpand = (id: string) =>
    setExpandedTodoIds((prev) => ({ ...prev, [id]: !prev[id] }));
  const resetForScope = () => {
    setWsQuery('');
    setTodoSearch('');
    setExpandedTodoIds({});
    setCollapsedTodoGroups({});
  };

  return {
    wsFilter, setWsFilter, wsQuery, setWsQuery, todoFilter, setTodoFilter,
    todoSort, setTodoSort, todoGroupMode, setTodoGroupMode, collapsedTodoGroups,
    toggleTodoGroup, todoSearch, setTodoSearch, expandedTodoIds, toggleTodoExpand,
    resetForScope,
  };
}

export function useNowDashboardModel(
  workstreams: WorkstreamSummary[],
  todos: Todo[],
  assets: AssetRecord[],
  scopeGen = 0,
  todosLoaded = false,
  todosFailed = false
) {
  const filters = useNowFilterState();
  const [modalTodoId, setModalTodoId] = useState<string | null>(null);
  const [confirmDoneSlug, setConfirmDoneSlug] = useState<string | null>(null);

  useResetNowOverlays({
    scopeGen,
    todos,
    todosLoaded,
    todosFailed,
    modalTodoId,
    setModalTodoId,
    onResetScope: () => {
      setModalTodoId(null);
      setConfirmDoneSlug(null);
      filters.resetForScope();
    },
  });

  const derived = deriveNowCollections({
    workstreams,
    todos,
    assets,
    wsFilter: filters.wsFilter,
    wsQuery: filters.wsQuery,
    todoFilter: filters.todoFilter,
    todoSearch: filters.todoSearch,
    todoSort: filters.todoSort,
  });

  return {
    wsFilter: filters.wsFilter, setWsFilter: filters.setWsFilter,
    wsQuery: filters.wsQuery, setWsQuery: filters.setWsQuery,
    todoFilter: filters.todoFilter, setTodoFilter: filters.setTodoFilter,
    todoSort: filters.todoSort, setTodoSort: filters.setTodoSort,
    todoGroupMode: filters.todoGroupMode, setTodoGroupMode: filters.setTodoGroupMode,
    collapsedTodoGroups: filters.collapsedTodoGroups, toggleTodoGroup: filters.toggleTodoGroup,
    todoSearch: filters.todoSearch, setTodoSearch: filters.setTodoSearch,
    modalTodoId, setModalTodoId,
    expandedTodoIds: filters.expandedTodoIds, toggleTodoExpand: filters.toggleTodoExpand,
    confirmDoneSlug, setConfirmDoneSlug,
    ...derived,
  };
}
