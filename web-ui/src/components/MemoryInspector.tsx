import { AlertTriangle } from 'lucide-react';
import { MarkdownView } from './MarkdownView';
import { groupMemoryEdges } from './memory/inspectorTypes';
import { useMemoryInspector } from './memory/useMemoryInspector';
import { InspectorHeader } from './memory/InspectorHeader';
import { InspectorEditForm } from './memory/InspectorEditForm';
import { InspectorGuardBanners } from './memory/InspectorGuardBanners';
import { InspectorConflictBranches } from './memory/InspectorConflictBranches';
import {
  InspectorAliasesCard,
  InspectorEdgesCard,
  InspectorLinksAndAnchors,
} from './memory/InspectorMetadataSections';

interface MemoryInspectorProps {
  memoryKey: string | null;
  canGoBack?: boolean;
  onBack?: () => void;
  onClose: () => void;
  onOpenMemory: (key: string) => void;
  onOpenSkill?: (slug: string) => void;
  onUpdated?: () => void;
}

export function MemoryInspector({
  memoryKey,
  canGoBack = false,
  onBack,
  onClose,
  onOpenMemory,
  onOpenSkill,
  onUpdated,
}: MemoryInspectorProps) {
  const ctrl = useMemoryInspector(memoryKey, onUpdated);

  if (!memoryKey) return null;

  const { activeMemory, meta } = ctrl;
  const groupedEdges = groupMemoryEdges(activeMemory);

  return (
    <div
      className="fixed inset-0 z-50 flex justify-end bg-black/30 backdrop-blur-[1px]"
      onClick={onClose}
    >
      <div
        className="flex h-full w-full max-w-2xl flex-col border-l border-[var(--border-hairline)] bg-[var(--bg-surface)] shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <InspectorHeader
          memoryKey={memoryKey}
          activeMemory={activeMemory}
          loading={ctrl.loading}
          editing={ctrl.editing}
          saving={ctrl.saving}
          savedToast={ctrl.savedToast}
          activationScore={meta.activationScore}
          citationDays={meta.citationDays}
          canGoBack={canGoBack}
          onBack={onBack}
          onClose={onClose}
          onBeginEdit={ctrl.beginEdit}
          onSave={(m) => void ctrl.handleSave(m)}
          onPromotePersonal={(m) => void ctrl.handlePromotePersonal(m)}
        />

        <div className="flex-1 space-y-5 overflow-y-auto px-5 py-4">
          {ctrl.error && (
            <div className="flex items-center gap-2 rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-2 text-xs text-rose-700 dark:text-rose-300">
              <AlertTriangle className="h-4 w-4 shrink-0" />
              <span>{ctrl.error}</span>
            </div>
          )}

          {ctrl.loading && !activeMemory ? (
            <div className="py-12 text-center text-sm text-[var(--ink-muted)]">
              Loading node details…
            </div>
          ) : activeMemory && ctrl.editing ? (
            <InspectorEditForm
              activeMemory={activeMemory}
              draft={ctrl.draft}
              saving={ctrl.saving}
              saveConflict={ctrl.saveConflict}
              onPatchDraft={ctrl.patchDraft}
              onReloadLatest={ctrl.syncDraftsFromMemory}
              onSave={(m, force) => void ctrl.handleSave(m, force)}
              onCancel={ctrl.closeEditor}
            />
          ) : activeMemory ? (
            <>
              <InspectorGuardBanners
                activeMemory={activeMemory}
                supersededBy={meta.supersededBy}
                governingRouters={meta.governingRouters}
                reachableFromInit={meta.reachableFromInit}
                suggestedParents={meta.suggestedParents}
                attachParentKey={ctrl.attachParentKey}
                saving={ctrl.saving}
                onAttachParentKeyChange={ctrl.setAttachParentKey}
                onAttachParent={(m) => void ctrl.handleAttachParent(m)}
                onOpenMemory={onOpenMemory}
              />

              <InspectorConflictBranches
                activeMemory={activeMemory}
                onAppendConflict={ctrl.beginConflictAppend}
              />

              <InspectorAliasesCard
                activeMemory={activeMemory}
                newAlias={ctrl.newAlias}
                aliasBusy={ctrl.aliasBusy}
                onNewAliasChange={ctrl.setNewAlias}
                onAddAlias={(m) => void ctrl.handleAddAlias(m)}
                onRemoveAlias={(m, a) => void ctrl.handleRemoveAlias(m, a)}
              />

              <InspectorEdgesCard
                activeMemory={activeMemory}
                parents={meta.parents}
                groupedEdges={groupedEdges}
                newEdgeKind={ctrl.newEdgeKind}
                newEdgeDst={ctrl.newEdgeDst}
                onEdgeKindChange={ctrl.setNewEdgeKind}
                onEdgeDstChange={ctrl.setNewEdgeDst}
                onAddEdge={(m) => void ctrl.handleAddEdge(m)}
                onDetachParent={(m, p) => void ctrl.handleDetachParent(m, p)}
                onOpenMemory={onOpenMemory}
              />

              <InspectorLinksAndAnchors
                activeMemory={activeMemory}
                linkedSkills={meta.linkedSkills}
                onOpenSkill={onOpenSkill}
              />

              <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
                <MarkdownView content={activeMemory.body} />
              </div>
            </>
          ) : null}
        </div>
      </div>
    </div>
  );
}
