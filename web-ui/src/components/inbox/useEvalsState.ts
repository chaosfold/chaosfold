import { useEffect, useMemo, useRef, useState } from 'react';
import {
  api,
  ApiError,
  formatApiError,
  getActiveScopeFilter,
  getActiveSpace,
  isRevisionConflictError,
} from '../../lib/api';
import { useDraftSaveGuard } from '../../lib/useDraftSaveGuard';
import { useLatestRequest } from '../../lib/useLatestRequest';
import type { EvalCaseRecord, EvalLatestRun } from '../../types';

export type EvalLookupResult =
  | { kind: 'found'; record: EvalCaseRecord }
  | { kind: 'not_found' }
  | { kind: 'error'; message: string }
  | { kind: 'stale' };

export interface NewEvalDraft {
  caseId: string;
  question: string;
  answer: string;
  required: string;
  forbidden: string;
  sources: string;
}

const EMPTY_NEW_EVAL: NewEvalDraft = {
  caseId: '',
  question: '',
  answer: '',
  required: '',
  forbidden: '',
  sources: '',
};

function splitLines(s: string): string[] {
  return s
    .split('\n')
    .map((x) => x.trim())
    .filter(Boolean);
}

function splitSources(s: string): string[] {
  return s
    .split(/[\n,]/)
    .map((x) => x.trim())
    .filter(Boolean);
}

function formatCreateEvalError(err: unknown, caseId: string): string {
  if (isRevisionConflictError(err)) {
    return `Eval case "${caseId}" already exists (409 Conflict). Choose a different case_id to avoid overwriting the existing case.`;
  }
  return formatApiError(err, 'Failed to create eval case');
}

function isSameEvalContext(
  originSpace: string,
  originScope: string | null,
  scopeGenRef: React.MutableRefObject<number>,
  originScopeGen: number
): boolean {
  return (
    getActiveSpace() === originSpace &&
    getActiveScopeFilter() === originScope &&
    scopeGenRef.current === originScopeGen
  );
}

async function executeCreateEval(args: {
  draft: NewEvalDraft;
  scopeGenRef: React.MutableRefObject<number>;
  getSelectionGen: () => number;
  createTokenRef: React.MutableRefObject<object | null>;
  draftGuard: ReturnType<typeof useDraftSaveGuard>;
  setCreating: (v: boolean) => void;
  setCreateError: (v: string | null) => void;
  setNewEvalOpenState: (v: boolean) => void;
  setDraft: (v: NewEvalDraft) => void;
  onCreated: (ev: EvalCaseRecord, originSelectionGen: number) => void;
  reloadEvals: (isContextAlive: () => boolean) => Promise<void>;
}) {
  const trimmedCaseId = args.draft.caseId.trim();
  const trimmedQuestion = args.draft.question.trim();
  if (!trimmedCaseId || !trimmedQuestion || args.createTokenRef.current !== null) return;
  const token = {};
  const ticket = args.draftGuard.beginSave();
  const originSpace = getActiveSpace();
  const originScope = getActiveScopeFilter();
  const originScopeGen = args.scopeGenRef.current;
  const originSelectionGen = args.getSelectionGen();
  args.createTokenRef.current = token;
  args.setCreating(true);
  args.setCreateError(null);
  try {
    const res = await api.recordEval({
      case_id: trimmedCaseId,
      question: trimmedQuestion,
      answer: args.draft.answer.trim(),
      required_facts: splitLines(args.draft.required),
      forbidden_facts: splitLines(args.draft.forbidden),
      source_memory_ids: splitSources(args.draft.sources),
      tags: ['ui'],
      expected_revision: '',
    });
    if (!isSameEvalContext(originSpace, originScope, args.scopeGenRef, originScopeGen)) {
      return;
    }
    if (args.draftGuard.isSessionCurrent(ticket) && !args.draftGuard.hasNewerEdits(ticket)) {
      args.setNewEvalOpenState(false);
      args.setDraft(EMPTY_NEW_EVAL);
    }
    args.onCreated(res.eval_case, originSelectionGen);
    await args.reloadEvals(() =>
      isSameEvalContext(originSpace, originScope, args.scopeGenRef, originScopeGen)
    );
  } catch (err) {
    if (
      isSameEvalContext(originSpace, originScope, args.scopeGenRef, originScopeGen) &&
      args.draftGuard.isSessionCurrent(ticket) &&
      !args.draftGuard.hasNewerEdits(ticket)
    ) {
      args.setCreateError(formatCreateEvalError(err, trimmedCaseId));
    }
  } finally {
    if (args.createTokenRef.current === token) {
      args.createTokenRef.current = null;
      if (args.draftGuard.isSessionCurrent(ticket)) {
        args.setCreating(false);
      }
    }
  }
}

function useNewEvalForm(
  scopeGenRef: React.MutableRefObject<number>,
  getSelectionGen: () => number,
  onCreated: (ev: EvalCaseRecord, originSelectionGen: number) => void,
  reloadEvals: (isContextAlive: () => boolean) => Promise<void>
) {
  const [newEvalOpen, setNewEvalOpenState] = useState(false);
  const [draft, setDraft] = useState<NewEvalDraft>(EMPTY_NEW_EVAL);
  const [creating, setCreating] = useState(false);
  const [createError, setCreateError] = useState<string | null>(null);
  const createTokenRef = useRef<object | null>(null);
  const draftGuard = useDraftSaveGuard();

  const resetForScope = () => {
    draftGuard.resetSession();
    createTokenRef.current = null;
    setNewEvalOpenState(false);
    setDraft(EMPTY_NEW_EVAL);
    setCreating(false);
    setCreateError(null);
  };
  const setNewEvalOpen = (next: boolean | ((prev: boolean) => boolean)) => {
    draftGuard.resetSession();
    createTokenRef.current = null;
    setCreating(false);
    setCreateError(null);
    setNewEvalOpenState(next);
  };
  const patchDraft = (patch: Partial<NewEvalDraft>) => {
    draftGuard.markDirty();
    setCreateError(null);
    setDraft((prev) => ({ ...prev, ...patch }));
  };
  const handleCreateEval = () =>
    executeCreateEval({
      draft, scopeGenRef, getSelectionGen, createTokenRef, draftGuard,
      setCreating, setCreateError, setNewEvalOpenState, setDraft, onCreated, reloadEvals,
    });

  return {
    newEvalOpen, setNewEvalOpen, draft, creating, createError,
    patchDraft, resetForScope, handleCreateEval,
  };
}

function useEvalFilters() {
  const [eQuery, setEQueryState] = useState('');
  const [eStatus, setEStatusState] = useState('all');
  const [ePage, setEPageState] = useState(0);
  const queryRef = useRef('');
  const statusRef = useRef('all');
  const pageRef = useRef(0);

  const setEQuery = (next: string) => {
    queryRef.current = next;
    setEQueryState(next);
  };
  const setEStatus = (next: string) => {
    statusRef.current = next;
    setEStatusState(next);
  };
  const setEPage = (next: number) => {
    pageRef.current = next;
    setEPageState(next);
  };
  return { eQuery, setEQuery, eStatus, setEStatus, ePage, setEPage, queryRef, statusRef, pageRef };
}

function useEvalSelection(evals: EvalCaseRecord[]) {
  const [selectedEvalId, setSelectedEvalId] = useState<string | null>(null);
  const [fallbackEval, setFallbackEval] = useState<EvalCaseRecord | null>(null);
  const selectedIdRef = useRef<string | null>(null);
  const selectionGenRef = useRef(0);

  const setSelectedEval = (ev: EvalCaseRecord | null) => {
    selectionGenRef.current += 1;
    const id = ev?.id ?? null;
    selectedIdRef.current = id;
    setSelectedEvalId(id);
    setFallbackEval(ev);
  };

  const selectFirstIfEmpty = (items: EvalCaseRecord[]) => {
    if (!selectedIdRef.current && items.length > 0) {
      selectedIdRef.current = items[0].id;
      setSelectedEvalId(items[0].id);
      setFallbackEval(items[0]);
    }
  };

  const selectedEval = useMemo(
    () =>
      selectedEvalId
        ? evals.find((e) => e.id === selectedEvalId) ??
          (fallbackEval?.id === selectedEvalId ? fallbackEval : null)
        : null,
    [evals, selectedEvalId, fallbackEval]
  );

  return {
    selectedEval,
    setSelectedEval,
    selectFirstIfEmpty,
    getSelectionGen: () => selectionGenRef.current,
  };
}

async function executeLoadEvals(args: {
  scopeGenRef: React.MutableRefObject<number>;
  listGuard: ReturnType<typeof useLatestRequest>;
  badgeGuard: ReturnType<typeof useLatestRequest>;
  queryRef: React.MutableRefObject<string>;
  statusRef: React.MutableRefObject<string>;
  pageRef: React.MutableRefObject<number>;
  setEPage: (next: number) => void;
  setEvals: (items: EvalCaseRecord[]) => void;
  setEvalsTotal: (n: number) => void;
  setEvalsBadgeTotal: (n: number) => void;
  setBadgeLoadedScopeGen: (gen: number | null) => void;
  setEvalRunsByCase: (byCase: Map<string, EvalLatestRun>) => void;
  setLoadedCriteria: (c: { scopeGen: number; query: string; status: string; page: number } | null) => void;
  setListError: (err: string | null) => void;
  selectFirstIfEmpty: (items: EvalCaseRecord[]) => void;
}) {
  const originSpace = getActiveSpace();
  const originScope = getActiveScopeFilter();
  const originScopeGen = args.scopeGenRef.current;
  const requestedQuery = args.queryRef.current;
  const requestedStatus = args.statusRef.current;
  const requestedPage = args.pageRef.current;
  const ticket = args.listGuard.begin();
  const unfiltered = !args.queryRef.current.trim() && args.statusRef.current === 'all';
  const badgeTicket = unfiltered ? args.badgeGuard.begin() : null;
  args.setListError(null);
  try {
    const res = await api.listEvals({
      q: requestedQuery,
      status: requestedStatus,
      limit: 30,
      offset: requestedPage * 30,
    });
    if (!isSameEvalContext(originSpace, originScope, args.scopeGenRef, originScopeGen)) {
      return;
    }
    if (badgeTicket !== null && args.badgeGuard.isCurrent(badgeTicket)) {
      args.setEvalsBadgeTotal(res.total);
      args.setBadgeLoadedScopeGen(originScopeGen);
    }
    if (!args.listGuard.isCurrent(ticket)) {
      return;
    }
    if (requestedPage > 0 && requestedPage * 30 >= res.total) {
      args.setEPage(res.total > 0 ? Math.floor((res.total - 1) / 30) : 0);
      return;
    }
    args.setEvals(res.eval_cases);
    args.setEvalsTotal(res.total);
    const byCase = new Map<string, EvalLatestRun>();
    for (const r of res.latest_runs ?? []) byCase.set(r.case_id, r);
    args.setEvalRunsByCase(byCase);
    args.setLoadedCriteria({
      scopeGen: originScopeGen,
      query: requestedQuery,
      status: requestedStatus,
      page: requestedPage,
    });
    args.selectFirstIfEmpty(res.eval_cases);
  } catch (err) {
    if (
      args.listGuard.isCurrent(ticket) &&
      isSameEvalContext(originSpace, originScope, args.scopeGenRef, originScopeGen)
    ) {
      args.setListError(formatApiError(err, 'Failed to load eval cases'));
    }
  }
}

async function executeLoadEvalBadgeTotal(
  scopeGenRef: React.MutableRefObject<number>,
  badgeGuard: ReturnType<typeof useLatestRequest>,
  setEvalsBadgeTotal: (n: number) => void,
  setBadgeLoadedScopeGen: (gen: number | null) => void
) {
  const originSpace = getActiveSpace();
  const originScope = getActiveScopeFilter();
  const originScopeGen = scopeGenRef.current;
  const ticket = badgeGuard.begin();
  try {
    const res = await api.listEvals({ limit: 1, offset: 0 });
    if (
      !badgeGuard.isCurrent(ticket) ||
      !isSameEvalContext(originSpace, originScope, scopeGenRef, originScopeGen)
    ) {
      return;
    }
    setEvalsBadgeTotal(res.total);
    setBadgeLoadedScopeGen(originScopeGen);
  } catch {
    // Badge count is advisory; foreground tab errors are handled by loadEvals.
  }
}

async function fetchEvalCaseSafely(
  caseId: string,
  scopeGenRef: React.MutableRefObject<number>
): Promise<EvalLookupResult> {
  const originSpace = getActiveSpace();
  const originScope = getActiveScopeFilter();
  const originScopeGen = scopeGenRef.current;
  try {
    const res = await api.getEvalCase(caseId);
    if (!isSameEvalContext(originSpace, originScope, scopeGenRef, originScopeGen)) {
      return { kind: 'stale' };
    }
    return { kind: 'found', record: res.eval_case };
  } catch (err) {
    if (!isSameEvalContext(originSpace, originScope, scopeGenRef, originScopeGen)) {
      return { kind: 'stale' };
    }
    if (err instanceof ApiError && err.status === 404) {
      return { kind: 'not_found' };
    }
    return { kind: 'error', message: formatApiError(err, `Failed to load eval case "${caseId}"`) };
  }
}

export function useEvalsState(active: boolean, refreshTick: number, scopeGen = 0) {
  const [evals, setEvals] = useState<EvalCaseRecord[]>([]);
  const [evalsTotal, setEvalsTotal] = useState(0);
  const [evalsBadgeTotal, setEvalsBadgeTotal] = useState(0);
  const [badgeLoadedScopeGen, setBadgeLoadedScopeGen] = useState<number | null>(null);
  const [evalRunsByCase, setEvalRunsByCase] = useState<Map<string, EvalLatestRun>>(() => new Map());
  const [loadedCriteria, setLoadedCriteria] = useState<{
    scopeGen: number; query: string; status: string; page: number;
  } | null>(null);
  const [listError, setListError] = useState<string | null>(null);
  const filters = useEvalFilters();
  const listGuard = useLatestRequest();
  const badgeGuard = useLatestRequest();
  const sel = useEvalSelection(evals);
  const scopeGenRef = useRef(scopeGen); scopeGenRef.current = scopeGen;
  const activeRef = useRef(active); activeRef.current = active;
  const prevScopeGenRef = useRef(scopeGen);

  const loadBadgeTotal = () =>
    executeLoadEvalBadgeTotal(scopeGenRef, badgeGuard, setEvalsBadgeTotal, setBadgeLoadedScopeGen);
  const loadEvals = () =>
    executeLoadEvals({
      scopeGenRef, listGuard, badgeGuard, queryRef: filters.queryRef, statusRef: filters.statusRef,
      pageRef: filters.pageRef, setEPage: filters.setEPage, setEvals, setEvalsTotal,
      setEvalsBadgeTotal, setBadgeLoadedScopeGen, setEvalRunsByCase, setLoadedCriteria,
      setListError, selectFirstIfEmpty: sel.selectFirstIfEmpty,
    });

  const newEvalForm = useNewEvalForm(
    scopeGenRef, sel.getSelectionGen,
    (ev, originSelectionGen) => { if (sel.getSelectionGen() === originSelectionGen) sel.setSelectedEval(ev); },
    async (isContextAlive) => {
      if (!isContextAlive()) return;
      if (!activeRef.current) { await loadBadgeTotal(); return; }
      const tasks: Promise<void>[] = [loadEvals()];
      if (filters.queryRef.current.trim() || filters.statusRef.current !== 'all') tasks.push(loadBadgeTotal());
      await Promise.all(tasks);
    }
  );

  useEffect(() => {
    if (prevScopeGenRef.current === scopeGen) return;
    prevScopeGenRef.current = scopeGen;
    listGuard.invalidate(); badgeGuard.invalidate();
    setEvals([]); setEvalsTotal(0); setEvalsBadgeTotal(0); setBadgeLoadedScopeGen(null);
    setEvalRunsByCase(new Map()); setLoadedCriteria(null);
    sel.setSelectedEval(null); newEvalForm.resetForScope();
    filters.setEQuery(''); filters.setEStatus('all'); filters.setEPage(0); setListError(null);
  }, [scopeGen]);

  useEffect(() => { if (!active) void loadBadgeTotal(); }, [active, refreshTick, scopeGen]);
  useEffect(() => {
    if (!active) return;
    void loadEvals();
    return () => { listGuard.invalidate(); };
  }, [active, filters.eQuery, filters.eStatus, filters.ePage, refreshTick, scopeGen]);

  return {
    evals, evalsTotal, evalsBadgeTotal: badgeLoadedScopeGen === scopeGen ? evalsBadgeTotal : null,
    evalRunsByCase, loadedCriteria: loadedCriteria?.scopeGen === scopeGen ? loadedCriteria : null,
    listError, retryEvals: () => void loadEvals(),
    lookupEvalCase: (caseId: string) => fetchEvalCaseSafely(caseId, scopeGenRef),
    eQuery: filters.eQuery, setEQuery: filters.setEQuery, eStatus: filters.eStatus,
    setEStatus: filters.setEStatus, ePage: filters.ePage, setEPage: filters.setEPage,
    selectedEval: sel.selectedEval, setSelectedEval: sel.setSelectedEval, newEvalForm,
  };
}
