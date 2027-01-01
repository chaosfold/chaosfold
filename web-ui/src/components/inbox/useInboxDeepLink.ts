import { useEffect, useRef, useState } from 'react';
import type { EvalCaseRecord, LearningRecord } from '../../types';
import type { InboxSubTab } from './InboxSubTabsHeader';
import type { EvalLookupResult } from './useEvalsState';
import { parseTurnRef } from './useTranscriptsState';

export interface LoadedInboxCriteria {
  query: string;
  status: string;
  page: number;
}

export interface InboxDeepLinkAlert {
  message: string;
  canRetry: boolean;
}

interface UseInboxDeepLinkArgs {
  initialSubTab?: InboxSubTab;
  initialFilter?: string;
  initialTargetId?: string | null;
  initialTurnRef?: string | null;
  scopeGen: number;
  navVisitGen: number;
  subTab: InboxSubTab;
  setSubTab: (tab: InboxSubTab) => void;
  learnings: LearningRecord[];
  learningsLoadedCriteria: LoadedInboxCriteria | null;
  setLQuery: (q: string) => void;
  setLStatus: (st: string) => void;
  setLPage: (p: number) => void;
  setExpandedLearning: (id: string | null) => void;
  evals: EvalCaseRecord[];
  evalsLoadedCriteria: LoadedInboxCriteria | null;
  setEQuery: (q: string) => void;
  setEStatus: (st: string) => void;
  setEPage: (p: number) => void;
  setSelectedEval: (ev: EvalCaseRecord | null) => void;
  lookupEvalCase: (caseId: string) => Promise<EvalLookupResult>;
  openTranscriptSession: (sessionId: string, targetTurn: number | null) => Promise<void>;
}

function criteriaMatchesDeepLink(loaded: LoadedInboxCriteria | null, trimmedFilter: string): boolean {
  if (!loaded) return false;
  if (loaded.status !== 'all' || loaded.page !== 0) return false;
  return !trimmedFilter || loaded.query === trimmedFilter;
}

function useConsumeTurnDeepLink(
  initialSubTab: InboxSubTab | undefined,
  initialTurnRef: string | null,
  subTab: InboxSubTab,
  scopeGen: number,
  navVisitGen: number,
  openTranscriptSession: (sessionId: string, targetTurn: number | null) => Promise<void>
) {
  const consumedTurnKeyRef = useRef<string | null>(null);
  const openRef = useRef(openTranscriptSession);
  openRef.current = openTranscriptSession;

  useEffect(() => {
    if (!initialTurnRef || subTab !== 'conversations' || (initialSubTab && subTab !== initialSubTab)) {
      if (!initialTurnRef) consumedTurnKeyRef.current = null;
      return;
    }
    const key = `${navVisitGen}\0${scopeGen}\0${initialTurnRef}`;
    if (consumedTurnKeyRef.current === key) return;
    consumedTurnKeyRef.current = key;
    const { sessionId, targetTurn } = parseTurnRef(initialTurnRef);
    void openRef.current(sessionId, targetTurn);
  }, [initialSubTab, initialTurnRef, subTab, scopeGen, navVisitGen]);

  const markManualTurnSelection = (turnRef: string | null) => {
    consumedTurnKeyRef.current = turnRef ? `${navVisitGen}\0${scopeGen}\0${turnRef}` : null;
  };

  return { markManualTurnSelection };
}

function useConsumeInboxFilter(args: UseInboxDeepLinkArgs) {
  const consumedFilterKeyRef = useRef<string | null>(null);
  const actionsRef = useRef(args);
  actionsRef.current = args;
  const { initialSubTab, initialFilter = '', subTab, scopeGen, navVisitGen } = args;

  useEffect(() => {
    const trimmed = initialFilter.trim();
    if (!trimmed || (subTab !== 'learnings' && subTab !== 'evals') || (initialSubTab && subTab !== initialSubTab)) {
      if (!trimmed) consumedFilterKeyRef.current = null;
      return;
    }
    const key = `${navVisitGen}\0${scopeGen}\0${subTab}\0${trimmed}`;
    if (consumedFilterKeyRef.current === key) return;
    consumedFilterKeyRef.current = key;
    if (subTab === 'learnings') {
      actionsRef.current.setLStatus('all');
      actionsRef.current.setLQuery(trimmed);
      actionsRef.current.setLPage(0);
    } else {
      actionsRef.current.setEStatus('all');
      actionsRef.current.setEQuery(trimmed);
      actionsRef.current.setEPage(0);
    }
  }, [initialSubTab, initialFilter, subTab, scopeGen, navVisitGen]);
}

function useConsumeLearningTarget(
  args: UseInboxDeepLinkArgs,
  setDeepLinkAlert: (alert: InboxDeepLinkAlert | null) => void
) {
  const consumedKeyRef = useRef<string | null>(null);
  const expandRef = useRef(args.setExpandedLearning);
  expandRef.current = args.setExpandedLearning;
  const {
    initialSubTab, initialFilter = '', initialTargetId = null,
    subTab, scopeGen, navVisitGen, learnings, learningsLoadedCriteria,
  } = args;

  useEffect(() => {
    if (!initialTargetId || subTab !== 'learnings' || (initialSubTab && subTab !== initialSubTab)) {
      if (!initialTargetId) consumedKeyRef.current = null;
      return;
    }
    const trimmedFilter = initialFilter.trim();
    const key = `${navVisitGen}\0${scopeGen}\0learnings\0${initialTargetId}`;
    if (consumedKeyRef.current === key) return;
    if (!criteriaMatchesDeepLink(learningsLoadedCriteria, trimmedFilter)) return;
    consumedKeyRef.current = key;
    if (learnings.some((l) => l.id === initialTargetId)) {
      setDeepLinkAlert(null);
      expandRef.current(initialTargetId);
    } else {
      setDeepLinkAlert({ message: `Learning "${initialTargetId}" was not found in this scope.`, canRetry: false });
    }
  }, [initialSubTab, initialTargetId, initialFilter, subTab, learnings, learningsLoadedCriteria, scopeGen, navVisitGen, setDeepLinkAlert]);
}

function useConsumeEvalTarget(
  args: UseInboxDeepLinkArgs,
  retryNonce: number,
  setDeepLinkAlert: (alert: InboxDeepLinkAlert | null) => void
) {
  const consumedKeyRef = useRef<string | null>(null);
  const activeLookupRef = useRef<{ key: string; cancelled: boolean } | null>(null);
  const selectEvalRef = useRef(args.setSelectedEval);
  selectEvalRef.current = args.setSelectedEval;
  const lookupEvalRef = useRef(args.lookupEvalCase);
  lookupEvalRef.current = args.lookupEvalCase;
  const {
    initialSubTab, initialFilter = '', initialTargetId = null,
    subTab, scopeGen, navVisitGen, evals, evalsLoadedCriteria,
  } = args;

  // Cancel any in-flight fallback lookup only when target/context identity or retry changes (never on SSE evals array churn)
  useEffect(() => {
    return () => {
      if (activeLookupRef.current) {
        if (consumedKeyRef.current === activeLookupRef.current.key) {
          consumedKeyRef.current = null;
        }
        activeLookupRef.current.cancelled = true;
        activeLookupRef.current = null;
      }
    };
  }, [initialSubTab, initialTargetId, initialFilter, subTab, scopeGen, navVisitGen, retryNonce]);

  useEffect(() => {
    if (!initialTargetId || subTab !== 'evals' || (initialSubTab && subTab !== initialSubTab)) {
      if (!initialTargetId) consumedKeyRef.current = null;
      return;
    }
    const trimmedFilter = initialFilter.trim();
    const key = `${navVisitGen}\0${scopeGen}\0evals\0${initialTargetId}\0${retryNonce}`;
    if (consumedKeyRef.current === key) return;
    if (!criteriaMatchesDeepLink(evalsLoadedCriteria, trimmedFilter)) return;
    consumedKeyRef.current = key;
    const found = evals.find((e) => e.id === initialTargetId);
    if (found) {
      setDeepLinkAlert(null);
      selectEvalRef.current(found);
      return;
    }
    if (!trimmedFilter) {
      setDeepLinkAlert({ message: `Eval case "${initialTargetId}" was not found in this scope.`, canRetry: false });
      return;
    }
    const req = { key, cancelled: false };
    activeLookupRef.current = req;
    void lookupEvalRef.current(trimmedFilter).then((res) => {
      if (req.cancelled || activeLookupRef.current !== req) return;
      activeLookupRef.current = null;
      if (res.kind === 'stale') return;
      if (res.kind === 'found' && res.record.id === initialTargetId) {
        setDeepLinkAlert(null);
        selectEvalRef.current(res.record);
      } else if (res.kind === 'error') {
        setDeepLinkAlert({ message: res.message, canRetry: true });
      } else {
        setDeepLinkAlert({ message: `Eval case "${trimmedFilter}" was not found in this scope.`, canRetry: false });
      }
    });
  }, [initialSubTab, initialTargetId, initialFilter, subTab, evals, evalsLoadedCriteria, scopeGen, navVisitGen, retryNonce, setDeepLinkAlert]);
}

export function useInboxDeepLink(args: UseInboxDeepLinkArgs) {
  const [deepLinkAlert, setDeepLinkAlert] = useState<InboxDeepLinkAlert | null>(null);
  const [retryNonce, setRetryNonce] = useState(0);
  const setSubTabRef = useRef(args.setSubTab);
  setSubTabRef.current = args.setSubTab;

  useEffect(() => {
    setDeepLinkAlert(null);
  }, [args.subTab, args.scopeGen, args.navVisitGen]);

  useEffect(() => {
    if (args.initialSubTab) {
      setSubTabRef.current(args.initialSubTab);
    }
  }, [args.initialSubTab, args.navVisitGen]);

  const { markManualTurnSelection } = useConsumeTurnDeepLink(
    args.initialSubTab,
    args.initialTurnRef ?? null,
    args.subTab,
    args.scopeGen,
    args.navVisitGen,
    args.openTranscriptSession
  );
  useConsumeInboxFilter(args);
  useConsumeLearningTarget(args, setDeepLinkAlert);
  useConsumeEvalTarget(args, retryNonce, setDeepLinkAlert);

  return {
    deepLinkAlert,
    dismissDeepLinkAlert: () => setDeepLinkAlert(null),
    retryDeepLink: () => {
      setDeepLinkAlert(null);
      setRetryNonce((n) => n + 1);
    },
    markManualTurnSelection,
  };
}
