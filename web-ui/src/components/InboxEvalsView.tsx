import { useEffect, useState } from 'react';
import { InboxSubTabsHeader, type InboxSubTab } from './inbox/InboxSubTabsHeader';
import { useLearningsState } from './inbox/useLearningsState';
import { useEvalsState } from './inbox/useEvalsState';
import { useInboxDeepLink } from './inbox/useInboxDeepLink';
import { useReflectionsState } from './inbox/useReflectionsState';
import { useTracesState } from './inbox/useTracesState';
import { parseTurnRef, useTranscriptsState } from './inbox/useTranscriptsState';
import { LearningsTabPanel } from './inbox/LearningsTabPanel';
import { EvalsTabPanel } from './inbox/EvalsTabPanel';
import { ReflectionsTabPanel } from './inbox/ReflectionsTabPanel';
import { ConversationsTabPanel } from './inbox/ConversationsTabPanel';
import { TracesTabPanel } from './inbox/TracesTabPanel';

interface InboxEvalsViewProps {
  initialSubTab?: InboxSubTab;
  initialFilter?: string;
  initialTargetId?: string | null;
  initialTurnRef?: string | null;
  highlightQuery?: string | null;
  refreshTick: number;
  scopeGen?: number;
  navVisitGen?: number;
  onSubTabChange?: (tab: InboxSubTab) => void;
  onSelectTurnRef?: (turnRef: string | null, highlight?: string) => void;
  onClearInboxIntent?: () => void;
  onClearHighlight?: () => void;
  onOpenMemory: (key: string) => void;
}

function InboxActiveSubTabBody({
  subTab,
  scopeGen,
  learnings,
  evals,
  reflections,
  transcripts,
  tracesState,
  highlightQuery,
  effectiveTurnHighlight,
  onOpenMemory,
  onOpenTurnRef,
  onClearColdHits,
  onClearTurnHighlight,
  onClearInboxIntent,
  onClearHighlight,
  onSelectSession,
}: {
  subTab: InboxSubTab;
  scopeGen: number;
  learnings: ReturnType<typeof useLearningsState>;
  evals: ReturnType<typeof useEvalsState>;
  reflections: ReturnType<typeof useReflectionsState>;
  transcripts: ReturnType<typeof useTranscriptsState>;
  tracesState: ReturnType<typeof useTracesState>;
  highlightQuery: string | null;
  effectiveTurnHighlight: string | null;
  onOpenMemory: (key: string) => void;
  onOpenTurnRef: (tref: string, searchHighlight?: string) => void;
  onClearColdHits: () => void;
  onClearTurnHighlight: () => void;
  onClearInboxIntent?: () => void;
  onClearHighlight?: () => void;
  onSelectSession: (sid: string) => void;
}) {
  if (subTab === 'learnings') {
    return (
      <LearningsTabPanel
        scopeGen={scopeGen}
        loaded={learnings.loaded}
        loadFailed={learnings.loadFailed}
        learnings={learnings.learnings} learningsTotal={learnings.learningsTotal}
        statusCounts={learnings.statusCounts} totalLearningsAll={learnings.totalLearningsAll}
        lQuery={learnings.lQuery} lStatus={learnings.lStatus} lPage={learnings.lPage}
        expandedLearning={learnings.expandedLearning} highlightQuery={highlightQuery}
        error={learnings.error} busyLearningIds={learnings.busyLearningIds}
        selectedLearningIds={learnings.selection.selectedLearningIds}
        archivableCount={learnings.selection.archivableOnPage.length}
        allPageSelected={learnings.selection.allPageSelected}
        archivingBatch={learnings.selection.archivingBatch}
        onQueryChange={(q) => { onClearInboxIntent?.(); learnings.setLQuery(q); learnings.setLPage(0); }}
        onStatusChange={(st) => { onClearInboxIntent?.(); learnings.setLStatus(st); learnings.setLPage(0); }}
        onPageChange={(p) => { onClearInboxIntent?.(); learnings.setLPage(p); }}
        onClearHighlight={onClearHighlight}
        onRetry={learnings.retry}
        onDismissError={learnings.dismissError}
        onToggleExpand={(id) => {
          onClearInboxIntent?.();
          learnings.setExpandedLearning(learnings.expandedLearning === id ? null : id);
        }}
        onToggleSelect={learnings.selection.toggleLearningSelection}
        onToggleSelectPage={learnings.selection.toggleSelectPageLearnings}
        onBatchArchive={() => void learnings.selection.handleBatchArchiveSelected()}
        onOpenMemory={onOpenMemory}
        onArchive={(item) => void learnings.handleSetLearningStatus(item, 'archived')}
      />
    );
  }
  if (subTab === 'evals') {
    return (
      <EvalsTabPanel
        evals={evals.evals} evalsTotal={evals.evalsTotal} evalRunsByCase={evals.evalRunsByCase}
        listError={evals.listError} onRetryEvals={evals.retryEvals}
        eQuery={evals.eQuery} eStatus={evals.eStatus} ePage={evals.ePage}
        selectedEval={evals.selectedEval} highlightQuery={highlightQuery}
        newEvalOpen={evals.newEvalForm.newEvalOpen} newEvalDraft={evals.newEvalForm.draft}
        newEvalCreating={evals.newEvalForm.creating} newEvalError={evals.newEvalForm.createError}
        onQueryChange={(q) => { onClearInboxIntent?.(); evals.setEQuery(q); evals.setEPage(0); }}
        onStatusChange={(st) => { onClearInboxIntent?.(); evals.setEStatus(st); evals.setEPage(0); }}
        onPageChange={(p) => { onClearInboxIntent?.(); evals.setEPage(p); }}
        onClearHighlight={onClearHighlight}
        onToggleNewEval={() => evals.newEvalForm.setNewEvalOpen((v) => !v)}
        onPatchNewEval={evals.newEvalForm.patchDraft}
        onCreateEval={() => void evals.newEvalForm.handleCreateEval()}
        onSelectEval={(ev) => { onClearInboxIntent?.(); evals.setSelectedEval(ev); }}
        onOpenMemory={onOpenMemory}
      />
    );
  }
  if (subTab === 'reflections') {
    return (
      <ReflectionsTabPanel
        proposals={reflections.proposals} pStatus={reflections.pStatus}
        scanning={reflections.scanning} scanMsg={reflections.scanMsg}
        error={reflections.error} onRetry={reflections.retry} onDismissError={reflections.dismissError}
        busyProposalIds={reflections.busyProposalIds} dreamStatus={reflections.dreamStatus}
        abortingLease={reflections.abortingLease}
        onStatusChange={reflections.setPStatus} onRunScan={() => void reflections.handleRunScan()}
        onAbortLease={(runId) => void reflections.handleAbortDreamLease(runId)}
        onApply={(id) => void reflections.handleApplyProposal(id)}
        onReject={(id, arch) => void reflections.handleRejectProposal(id, arch)}
        onOpenMemory={onOpenMemory} onOpenTurnRef={(tref) => onOpenTurnRef(tref)}
      />
    );
  }
  if (subTab === 'conversations') {
    return (
      <ConversationsTabPanel
        tSearchQuery={transcripts.tSearchQuery} tSearchHits={transcripts.tSearchHits}
        searchExecuted={transcripts.searchExecuted}
        tHost={transcripts.tHost} tUndreamedOnly={transcripts.tUndreamedOnly}
        transcriptSessions={transcripts.transcriptSessions} transcriptTotal={transcripts.transcriptTotal}
        selectedSession={transcripts.selectedSession} sessionTurns={transcripts.sessionTurns}
        highlightTurnIdx={transcripts.highlightTurnIdx} highlightQuery={effectiveTurnHighlight}
        purgingSession={transcripts.purgingSession} purgeNotice={transcripts.purgeNotice}
        error={transcripts.error} onRetry={transcripts.retry} onDismissError={transcripts.dismissError}
        onLoadMoreSessions={transcripts.loadMoreSessions} onLoadMoreTurns={transcripts.loadMoreTurns}
        onSearchQueryChange={transcripts.setTSearchQuery}
        onSearchSubmit={() => void transcripts.handleSearchTranscripts()}
        onClearHits={onClearColdHits} onClearHighlight={onClearTurnHighlight}
        onHostChange={transcripts.setTHost} onUndreamedChange={transcripts.setTUndreamedOnly}
        onOpenTurnRef={(tref) => onOpenTurnRef(tref, transcripts.committedSearchQuery)}
        onSelectSession={onSelectSession}
        onPurgeSession={(sid) => void transcripts.handlePurgeSession(sid)}
        onDismissPurgeNotice={() => transcripts.setPurgeNotice(null)}
      />
    );
  }
  return (
    <TracesTabPanel
      traces={tracesState.traces}
      loaded={tracesState.loaded}
      error={tracesState.error}
      onRetry={tracesState.retry}
    />
  );
}

export function InboxEvalsView({
  initialSubTab = 'learnings',
  initialFilter = '',
  initialTargetId = null,
  initialTurnRef = null,
  highlightQuery = null,
  refreshTick,
  scopeGen = 0,
  navVisitGen = 0,
  onSubTabChange,
  onSelectTurnRef,
  onClearInboxIntent,
  onClearHighlight,
  onOpenMemory,
}: InboxEvalsViewProps) {
  const [subTab, setSubTab] = useState<InboxSubTab>(initialSubTab);
  const [coldHitHighlight, setColdHitHighlight] = useState<string | null>(null);

  useEffect(() => {
    setColdHitHighlight(null);
  }, [scopeGen, navVisitGen]);

  const learnings = useLearningsState(subTab === 'learnings', refreshTick, scopeGen);
  const evals = useEvalsState(subTab === 'evals', refreshTick, scopeGen);
  const reflections = useReflectionsState(subTab === 'reflections', refreshTick, scopeGen);
  const transcripts = useTranscriptsState(
    subTab === 'conversations',
    refreshTick,
    scopeGen,
    Boolean(initialTurnRef)
  );
  const tracesState = useTracesState(subTab === 'traces', refreshTick, scopeGen);

  const { deepLinkAlert, dismissDeepLinkAlert, retryDeepLink, markManualTurnSelection } =
    useInboxDeepLink({
      initialSubTab, initialFilter, initialTargetId, initialTurnRef, scopeGen, navVisitGen,
      subTab, setSubTab,
      learnings: learnings.learnings, learningsLoadedCriteria: learnings.loadedCriteria,
      setLQuery: learnings.setLQuery, setLStatus: learnings.setLStatus,
      setLPage: learnings.setLPage, setExpandedLearning: learnings.setExpandedLearning,
      evals: evals.evals, evalsLoadedCriteria: evals.loadedCriteria,
      setEQuery: evals.setEQuery, setEStatus: evals.setEStatus,
      setEPage: evals.setEPage, setSelectedEval: evals.setSelectedEval,
      lookupEvalCase: evals.lookupEvalCase,
      openTranscriptSession: transcripts.openTranscriptSession,
    });

  const handleSelectSubTab = (next: InboxSubTab) => {
    setColdHitHighlight(null);
    setSubTab(next);
    onSubTabChange?.(next);
  };

  const handleOpenTurnRef = async (turnRef: string, searchHighlight?: string) => {
    const { sessionId, targetTurn } = parseTurnRef(turnRef);
    const trimmedHl = searchHighlight?.trim() ?? '';
    setColdHitHighlight(trimmedHl);
    setSubTab('conversations');
    markManualTurnSelection(turnRef);
    onSelectTurnRef?.(turnRef, trimmedHl);
    await transcripts.openTranscriptSession(sessionId, targetTurn);
  };

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <InboxSubTabsHeader
        subTab={subTab}
        learningsCount={
          learnings.loaded ? learnings.totalLearningsAll || learnings.learningsTotal : null
        }
        proposalsCount={reflections.loaded ? reflections.proposals.length : null}
        proposalsCapped={reflections.loaded && reflections.proposals.length >= 100}
        transcriptTotal={transcripts.loaded ? transcripts.transcriptTotal : null}
        evalsTotal={evals.evalsBadgeTotal}
        tracesCount={tracesState.loaded && !tracesState.error ? tracesState.traces.length : null}
        tracesCapped={tracesState.loaded && !tracesState.error && tracesState.traces.length >= 50}
        onSelectTab={handleSelectSubTab}
      />

      {deepLinkAlert && (
        <div
          role="alert"
          className="flex items-center justify-between gap-3 border-b border-amber-500/35 bg-amber-500/10 px-5 py-2 text-xs text-amber-900 dark:text-amber-200"
        >
          <span>{deepLinkAlert.message}</span>
          <div className="flex shrink-0 items-center gap-2">
            {deepLinkAlert.canRetry && (
              <button type="button" onClick={retryDeepLink} className="font-semibold underline">
                Retry
              </button>
            )}
            <button type="button" onClick={dismissDeepLinkAlert} className="font-semibold underline">
              Dismiss
            </button>
          </div>
        </div>
      )}

      <InboxActiveSubTabBody
        subTab={subTab}
        scopeGen={scopeGen}
        learnings={learnings}
        evals={evals}
        reflections={reflections}
        transcripts={transcripts}
        tracesState={tracesState}
        highlightQuery={highlightQuery}
        effectiveTurnHighlight={coldHitHighlight !== null ? coldHitHighlight : highlightQuery}
        onOpenMemory={onOpenMemory}
        onOpenTurnRef={(tref, hl) => void handleOpenTurnRef(tref, hl)}
        onClearColdHits={() => {
          setColdHitHighlight('');
          onClearHighlight?.();
          transcripts.clearSearchHits();
        }}
        onClearTurnHighlight={() => { setColdHitHighlight(''); onClearHighlight?.(); }}
        onClearInboxIntent={onClearInboxIntent}
        onClearHighlight={onClearHighlight}
        onSelectSession={(sid) => {
          setColdHitHighlight('');
          markManualTurnSelection(null);
          onSelectTurnRef?.(null);
          onClearHighlight?.();
          void transcripts.openTranscriptSession(sid, null);
        }}
      />
    </div>
  );
}
