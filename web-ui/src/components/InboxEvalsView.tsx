import { useState } from 'react';
import { InboxSubTabsHeader, type InboxSubTab } from './inbox/InboxSubTabsHeader';
import { useLearningsState } from './inbox/useLearningsState';
import { useEvalsState } from './inbox/useEvalsState';
import { useReflectionsState } from './inbox/useReflectionsState';
import { useTracesState } from './inbox/useTracesState';
import { parseTurnRef, useTranscriptsState } from './inbox/useTranscriptsState';
import { LearningsTabPanel } from './inbox/LearningsTabPanel';
import { PromoteLearningModal } from './inbox/PromoteLearningModal';
import { EvalsTabPanel } from './inbox/EvalsTabPanel';
import { ReflectionsTabPanel } from './inbox/ReflectionsTabPanel';
import { ConversationsTabPanel } from './inbox/ConversationsTabPanel';
import { TracesTabPanel } from './inbox/TracesTabPanel';

interface InboxEvalsViewProps {
  refreshTick: number;
  onOpenMemory: (key: string) => void;
}

export function InboxEvalsView({ refreshTick, onOpenMemory }: InboxEvalsViewProps) {
  const [subTab, setSubTab] = useState<InboxSubTab>('learnings');

  const learnings = useLearningsState(subTab === 'learnings', refreshTick);
  const evals = useEvalsState(subTab === 'evals', refreshTick);
  const reflections = useReflectionsState(subTab === 'reflections', refreshTick);
  const transcripts = useTranscriptsState(subTab === 'conversations', refreshTick);
  const { traces } = useTracesState(subTab === 'traces', refreshTick);

  const handleOpenTurnRef = async (turnRef: string) => {
    const { sessionId, targetTurn } = parseTurnRef(turnRef);
    setSubTab('conversations');
    await transcripts.openTranscriptSession(sessionId, targetTurn);
  };

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <InboxSubTabsHeader
        subTab={subTab}
        learningsCount={learnings.totalLearningsAll || learnings.learningsTotal}
        proposalsCount={reflections.proposals.length}
        transcriptTotal={transcripts.transcriptTotal}
        evalsTotal={evals.evalsTotal}
        tracesCount={traces.length}
        onSelectTab={setSubTab}
      />

      {subTab === 'learnings' && (
        <LearningsTabPanel
          learnings={learnings.learnings} learningsTotal={learnings.learningsTotal}
          statusCounts={learnings.statusCounts} totalLearningsAll={learnings.totalLearningsAll}
          lQuery={learnings.lQuery} lStatus={learnings.lStatus} lPage={learnings.lPage}
          expandedLearning={learnings.expandedLearning}
          selectedLearningIds={learnings.selection.selectedLearningIds}
          archivableCount={learnings.selection.archivableOnPage.length}
          allPageSelected={learnings.selection.allPageSelected}
          archivingBatch={learnings.selection.archivingBatch}
          onQueryChange={(q) => { learnings.setLQuery(q); learnings.setLPage(0); }}
          onStatusChange={(st) => { learnings.setLStatus(st); learnings.setLPage(0); }}
          onPageChange={learnings.setLPage}
          onToggleExpand={(id) =>
            learnings.setExpandedLearning(learnings.expandedLearning === id ? null : id)
          }
          onToggleSelect={learnings.selection.toggleLearningSelection}
          onToggleSelectPage={learnings.selection.toggleSelectPageLearnings}
          onBatchArchive={() => void learnings.selection.handleBatchArchiveSelected()}
          onOpenMemory={onOpenMemory}
          onOpenPromote={learnings.promote.openPromote}
          onSetStatus={(item, st) => void learnings.handleSetLearningStatus(item, st)}
        />
      )}

      {subTab === 'evals' && (
        <EvalsTabPanel
          evals={evals.evals} evalsTotal={evals.evalsTotal} evalRunsByCase={evals.evalRunsByCase}
          eQuery={evals.eQuery} eStatus={evals.eStatus} ePage={evals.ePage}
          selectedEval={evals.selectedEval} newEvalOpen={evals.newEvalForm.newEvalOpen}
          newEvalDraft={evals.newEvalForm.draft}
          onQueryChange={(q) => { evals.setEQuery(q); evals.setEPage(0); }}
          onStatusChange={(st) => { evals.setEStatus(st); evals.setEPage(0); }}
          onPageChange={evals.setEPage}
          onToggleNewEval={() => evals.newEvalForm.setNewEvalOpen((v) => !v)}
          onPatchNewEval={evals.newEvalForm.patchDraft}
          onCreateEval={() => void evals.newEvalForm.handleCreateEval()}
          onSelectEval={evals.setSelectedEval}
          onOpenMemory={onOpenMemory}
        />
      )}

      {subTab === 'reflections' && (
        <ReflectionsTabPanel
          proposals={reflections.proposals} pStatus={reflections.pStatus}
          scanning={reflections.scanning} scanMsg={reflections.scanMsg}
          busyProposalId={reflections.busyProposalId} dreamStatus={reflections.dreamStatus}
          abortingLease={reflections.abortingLease}
          onStatusChange={reflections.setPStatus}
          onRunScan={() => void reflections.handleRunScan()}
          onAbortLease={(runId) => void reflections.handleAbortDreamLease(runId)}
          onApply={(id) => void reflections.handleApplyProposal(id)}
          onReject={(id, arch) => void reflections.handleRejectProposal(id, arch)}
          onOpenMemory={onOpenMemory}
          onOpenTurnRef={(tref) => void handleOpenTurnRef(tref)}
        />
      )}

      {subTab === 'conversations' && (
        <ConversationsTabPanel
          tSearchQuery={transcripts.tSearchQuery} tSearchHits={transcripts.tSearchHits}
          tHost={transcripts.tHost} tUndreamedOnly={transcripts.tUndreamedOnly}
          transcriptSessions={transcripts.transcriptSessions}
          selectedSession={transcripts.selectedSession} sessionTurns={transcripts.sessionTurns}
          highlightTurnIdx={transcripts.highlightTurnIdx}
          purgingSession={transcripts.purgingSession} purgeNotice={transcripts.purgeNotice}
          onSearchQueryChange={transcripts.setTSearchQuery}
          onSearchSubmit={() => void transcripts.handleSearchTranscripts()}
          onClearHits={() => transcripts.setTSearchHits([])}
          onHostChange={transcripts.setTHost}
          onUndreamedChange={transcripts.setTUndreamedOnly}
          onOpenTurnRef={(tref) => void handleOpenTurnRef(tref)}
          onSelectSession={(sid) => void transcripts.openTranscriptSession(sid, null)}
          onPurgeSession={(sid) => void transcripts.handlePurgeSession(sid)}
          onDismissPurgeNotice={() => transcripts.setPurgeNotice(null)}
        />
      )}

      {subTab === 'traces' && <TracesTabPanel traces={traces} />}

      {learnings.promote.promoteItem && (
        <PromoteLearningModal
          draft={learnings.promote.draft}
          promoting={learnings.promote.promoting}
          onPatchDraft={learnings.promote.patchPromoteDraft}
          onClose={learnings.promote.closePromote}
          onSubmit={() => void learnings.promote.handlePromote()}
        />
      )}
    </div>
  );
}
