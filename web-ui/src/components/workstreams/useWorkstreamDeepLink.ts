import { useEffect, useRef, useState } from 'react';
import { normalizeHighlightQuery, resolveEffectiveHighlightRegex } from '../../lib/textHighlight';
import type { Todo, Workstream, WorkstreamRef } from '../../types';
import type { WorkstreamTabMode } from './workstreamModel';

interface UseWorkstreamDeepLinkArgs {
  initialSlug?: string | null;
  initialRefId?: string | null;
  initialTodoId?: string | null;
  highlightQuery?: string | null;
  selectedSlug: string | null;
  tab: WorkstreamTabMode;
  scopeGen: number;
  navVisitGen: number;
  scopeReconciling: boolean;
  activeDetail: Workstream | null;
  activeRef: WorkstreamRef | null;
  todos: Todo[];
  openRefById: (slug: string, refId: string) => Promise<void>;
  setShowFullDoc: (show: boolean) => void;
  setModalTodo: (modal: { id: string; mode: 'view' | 'edit' } | null) => void;
}

function useConsumeRefDeepLink(args: {
  initialSlug?: string | null;
  initialRefId?: string | null;
  selectedSlug: string | null;
  tab: WorkstreamTabMode;
  scopeGen: number;
  navVisitGen: number;
  scopeReconciling: boolean;
  activeRefId: string | null;
  openRefById: (slug: string, refId: string) => Promise<void>;
}) {
  const consumedRefKeyRef = useRef<string | null>(null);
  const activeRefIdRef = useRef<string | null>(args.activeRefId);
  activeRefIdRef.current = args.activeRefId;
  const openRefByIdRef = useRef(args.openRefById);
  openRefByIdRef.current = args.openRefById;
  const { initialSlug, initialRefId, selectedSlug, tab, scopeGen, navVisitGen, scopeReconciling } = args;

  // StrictMode-safe consume-once: cleanup re-arms if ref did not finish loading;
  // navVisitGen re-arms on pushNav/popstate; SSE refreshTick never re-triggers.
  useEffect(() => {
    if (!initialRefId || !selectedSlug || scopeReconciling || tab !== 'refs') {
      if (!initialRefId) consumedRefKeyRef.current = null;
      return;
    }
    if (initialSlug && selectedSlug !== initialSlug) return;
    const key = `${navVisitGen}\0${scopeGen}\0${selectedSlug}\0${initialRefId}`;
    if (consumedRefKeyRef.current === key) return;
    consumedRefKeyRef.current = key;
    void openRefByIdRef.current(selectedSlug, initialRefId);
    return () => {
      if (consumedRefKeyRef.current === key && activeRefIdRef.current !== initialRefId) {
        consumedRefKeyRef.current = null;
      }
    };
  }, [initialRefId, initialSlug, selectedSlug, tab, scopeGen, navVisitGen, scopeReconciling]);

  return (slug: string | null, refId: string | null) => {
    consumedRefKeyRef.current =
      slug && refId ? `${navVisitGen}\0${scopeGen}\0${slug}\0${refId}` : null;
  };
}

function useConsumeTodoDeepLink(args: {
  initialSlug?: string | null;
  initialTodoId?: string | null;
  selectedSlug: string | null;
  scopeGen: number;
  navVisitGen: number;
  scopeReconciling: boolean;
  activeDetail: Workstream | null;
  todos: Todo[];
  setModalTodo: (modal: { id: string; mode: 'view' | 'edit' } | null) => void;
}) {
  const [missingTodoAlert, setMissingTodoAlert] = useState<string | null>(null);
  const consumedTodoKeyRef = useRef<string | null>(null);
  const setModalTodoRef = useRef(args.setModalTodo);
  setModalTodoRef.current = args.setModalTodo;
  const { initialSlug, initialTodoId, selectedSlug, scopeGen, navVisitGen, scopeReconciling, activeDetail, todos } = args;

  useEffect(() => {
    setMissingTodoAlert(null);
  }, [selectedSlug, scopeGen, navVisitGen]);

  useEffect(() => {
    if (!initialTodoId) {
      consumedTodoKeyRef.current = null;
      return;
    }
    if (!activeDetail || scopeReconciling) return;
    if (initialSlug && activeDetail.slug !== initialSlug) return;
    const key = `${navVisitGen}\0${scopeGen}\0${activeDetail.slug}\0${initialTodoId}`;
    if (consumedTodoKeyRef.current === key) return;
    consumedTodoKeyRef.current = key;
    if (todos.some((t) => t.id === initialTodoId)) {
      setMissingTodoAlert(null);
      setModalTodoRef.current({ id: initialTodoId, mode: 'view' });
    } else {
      setMissingTodoAlert(`Todo "${initialTodoId}" was not found in workstream "${activeDetail.slug}".`);
    }
  }, [initialTodoId, initialSlug, activeDetail, todos, scopeGen, navVisitGen, scopeReconciling]);

  const cancelPendingTodoDeepLink = () => {
    setMissingTodoAlert(null);
    const targetSlug = activeDetail?.slug ?? selectedSlug ?? initialSlug;
    if (targetSlug && initialTodoId) {
      consumedTodoKeyRef.current = `${navVisitGen}\0${scopeGen}\0${targetSlug}\0${initialTodoId}`;
    }
  };

  return {
    missingTodoAlert,
    dismissMissingTodoAlert: () => setMissingTodoAlert(null),
    cancelPendingTodoDeepLink,
  };
}

function useAutoExpandOverviewDoc(args: {
  trimmedHighlight: string;
  initialSlug?: string | null;
  initialTodoId?: string | null;
  tab: WorkstreamTabMode;
  scopeGen: number;
  navVisitGen: number;
  scopeReconciling: boolean;
  activeDetail: Workstream | null;
  setShowFullDoc: (show: boolean) => void;
}) {
  const consumedOverviewHlRef = useRef<string | null>(null);
  const setShowFullDocRef = useRef(args.setShowFullDoc);
  setShowFullDocRef.current = args.setShowFullDoc;
  const { trimmedHighlight, initialSlug, initialTodoId, tab, scopeGen, navVisitGen, scopeReconciling, activeDetail } = args;

  useEffect(() => {
    if (!trimmedHighlight) {
      consumedOverviewHlRef.current = null;
      return;
    }
    if (!activeDetail || scopeReconciling || tab !== 'overview' || initialTodoId) return;
    if (initialSlug && activeDetail.slug !== initialSlug) return;
    const key = `${navVisitGen}\0${scopeGen}\0${activeDetail.slug}\0${trimmedHighlight}`;
    if (consumedOverviewHlRef.current === key) return;
    consumedOverviewHlRef.current = key;
    if (resolveEffectiveHighlightRegex(trimmedHighlight, activeDetail.current_state).matchCount > 0) {
      setShowFullDocRef.current(true);
    }
  }, [trimmedHighlight, initialSlug, initialTodoId, activeDetail, tab, scopeGen, navVisitGen, scopeReconciling]);
}

export function useWorkstreamDeepLink(args: UseWorkstreamDeepLinkArgs) {
  const trimmedHighlight = normalizeHighlightQuery(args.highlightQuery);
  const markManualRefSelection = useConsumeRefDeepLink({
    initialSlug: args.initialSlug,
    initialRefId: args.initialRefId,
    selectedSlug: args.selectedSlug,
    tab: args.tab,
    scopeGen: args.scopeGen,
    navVisitGen: args.navVisitGen,
    scopeReconciling: args.scopeReconciling,
    activeRefId: args.activeRef?.id ?? null,
    openRefById: args.openRefById,
  });
  const todoDeepLink = useConsumeTodoDeepLink({
    initialSlug: args.initialSlug,
    initialTodoId: args.initialTodoId,
    selectedSlug: args.selectedSlug,
    scopeGen: args.scopeGen,
    navVisitGen: args.navVisitGen,
    scopeReconciling: args.scopeReconciling,
    activeDetail: args.activeDetail,
    todos: args.todos,
    setModalTodo: args.setModalTodo,
  });
  useAutoExpandOverviewDoc({
    trimmedHighlight,
    initialSlug: args.initialSlug,
    initialTodoId: args.initialTodoId,
    tab: args.tab,
    scopeGen: args.scopeGen,
    navVisitGen: args.navVisitGen,
    scopeReconciling: args.scopeReconciling,
    activeDetail: args.activeDetail,
    setShowFullDoc: args.setShowFullDoc,
  });

  return {
    ...todoDeepLink,
    markManualRefSelection,
  };
}
