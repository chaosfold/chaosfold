import { useEffect, useMemo, useRef, useState } from 'react';
import { api, getActiveSpace } from '../../lib/api';
import { useDraftSaveGuard } from '../../lib/useDraftSaveGuard';
import { useLatestRequest } from '../../lib/useLatestRequest';
import type { EvalCaseRecord, EvalLatestRun } from '../../types';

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

function useNewEvalForm(
  getSelectionGen: () => number,
  onCreated: (ev: EvalCaseRecord, originSelectionGen: number) => void,
  reloadEvals: () => Promise<void>
) {
  const [newEvalOpen, setNewEvalOpenState] = useState(false);
  const [draft, setDraft] = useState<NewEvalDraft>(EMPTY_NEW_EVAL);
  const draftGuard = useDraftSaveGuard();

  const setNewEvalOpen = (next: boolean | ((prev: boolean) => boolean)) => {
    draftGuard.resetSession();
    setNewEvalOpenState(next);
  };

  const patchDraft = (patch: Partial<NewEvalDraft>) => {
    draftGuard.markDirty();
    setDraft((prev) => ({ ...prev, ...patch }));
  };

  const handleCreateEval = async () => {
    if (!draft.caseId.trim() || !draft.question.trim()) return;
    const ticket = draftGuard.beginSave();
    const originSpace = getActiveSpace();
    const originSelectionGen = getSelectionGen();
    const res = await api.recordEval({
      case_id: draft.caseId.trim(),
      question: draft.question.trim(),
      answer: draft.answer.trim(),
      required_facts: splitLines(draft.required),
      forbidden_facts: splitLines(draft.forbidden),
      source_memory_ids: splitLines(draft.sources),
      tags: ['ui'],
    });
    if (getActiveSpace() !== originSpace) return;
    if (draftGuard.isSessionCurrent(ticket) && !draftGuard.hasNewerEdits(ticket)) {
      setNewEvalOpenState(false);
      setDraft(EMPTY_NEW_EVAL);
    }
    onCreated(res.eval_case, originSelectionGen);
    await reloadEvals();
  };

  return { newEvalOpen, setNewEvalOpen, draft, patchDraft, handleCreateEval };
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

export function useEvalsState(active: boolean, refreshTick: number) {
  const [evals, setEvals] = useState<EvalCaseRecord[]>([]);
  const [evalsTotal, setEvalsTotal] = useState(0);
  const [evalRunsByCase, setEvalRunsByCase] = useState<Record<string, EvalLatestRun>>({});
  const { eQuery, setEQuery, eStatus, setEStatus, ePage, setEPage, queryRef, statusRef, pageRef } =
    useEvalFilters();
  const listGuard = useLatestRequest();
  const sel = useEvalSelection(evals);

  const loadEvals = async () => {
    const originSpace = getActiveSpace();
    const ticket = listGuard.begin();
    const res = await api.listEvals({
      q: queryRef.current,
      status: statusRef.current,
      limit: 30,
      offset: pageRef.current * 30,
    });
    if (!listGuard.isCurrent(ticket) || getActiveSpace() !== originSpace) return;
    setEvals(res.eval_cases);
    setEvalsTotal(res.total);
    const byCase: Record<string, EvalLatestRun> = {};
    for (const r of res.latest_runs ?? []) {
      byCase[r.case_id] = r;
    }
    setEvalRunsByCase(byCase);
    sel.selectFirstIfEmpty(res.eval_cases);
  };

  useEffect(() => {
    if (active) void loadEvals();
  }, [active, eQuery, eStatus, ePage, refreshTick]);

  const newEvalForm = useNewEvalForm(
    sel.getSelectionGen,
    (ev, originSelectionGen) => {
      if (sel.getSelectionGen() === originSelectionGen) {
        sel.setSelectedEval(ev);
      }
    },
    loadEvals
  );

  return {
    evals, evalsTotal, evalRunsByCase, eQuery, setEQuery, eStatus, setEStatus,
    ePage, setEPage, selectedEval: sel.selectedEval, setSelectedEval: sel.setSelectedEval, newEvalForm,
  };
}
