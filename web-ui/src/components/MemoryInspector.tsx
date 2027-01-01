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
  highlightQuery?: string | null;
  scopeGen?: number;
  canGoBack?: boolean;
  onBack?: () => void;
  onClose: () => void;
  onClearHighlight?: () => void;
  onOpenMemory: (key: string) => void;
  onOpenSkill?: (slug: string) => void;
  onUpdated?: () => void;
}

export function MemoryInspector({
  memoryKey,
  highlightQuery = null,
  scopeGen = 0,
  canGoBack = false,
  onBack,
  onClose,
  onClearHighlight,
  onOpenMemory,
  onOpenSkill,
  onUpdated,
}: MemoryInspectorProps) {
  const ctrl = useMemoryInspector(memoryKey, onUpdated, scopeGen);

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
          saveDisabled={ctrl.reloadingConflict || Boolean(ctrl.saveConflict)}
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
            <div
              role="alert"
              className="flex items-center gap-2 rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-2 text-xs text-rose-700 dark:text-rose-300"
            >
              <AlertTriangle className="h-4 w-4 shrink-0" />
              <span>{ctrl.error}</span>
            </div>
          )}

          {ctrl.loading && !activeMemory ? (
            <div className="py-12 text-center text-sm text-[var(--ink-muted)]">
              Loading node details…
            </div>
          ) : activeMemory && ctrl.editing ? (
            <>
              <InspectorConflictBranches
                activeMemory={activeMemory}
                editing={true}
                onAppendConflict={ctrl.beginConflictAppend}
              />
              <InspectorEditForm
                activeMemory={activeMemory}
                draft={ctrl.draft}
                saving={ctrl.saving}
                reloadingConflict={ctrl.reloadingConflict}
                canOverwriteConflict={ctrl.canOverwriteConflict}
                saveConflict={ctrl.saveConflict}
                onPatchDraft={ctrl.patchDraft}
                onReloadLatest={(m) => void ctrl.handleReloadLatest(m)}
                onSave={(m, force) => void ctrl.handleSave(m, force)}
                onCancel={ctrl.closeEditor}
              />
            </>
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

              <InspectorAliasesCard activeMemory={activeMemory} />

              <InspectorEdgesCard
                activeMemory={activeMemory}
                parents={meta.parents}
                groupedEdges={groupedEdges}
                onOpenMemory={onOpenMemory}
                onOpenSkill={onOpenSkill}
              />

              <InspectorLinksAndAnchors
                activeMemory={activeMemory}
                linkedSkills={meta.linkedSkills}
                onOpenSkill={onOpenSkill}
              />

              <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
                <MarkdownView
                  content={activeMemory.body}
                  highlightQuery={highlightQuery}
                  highlightDocId={activeMemory.key}
                  onClearHighlight={onClearHighlight}
                />
              </div>
            </>
          ) : null}
        </div>
      </div>
    </div>
  );
}
