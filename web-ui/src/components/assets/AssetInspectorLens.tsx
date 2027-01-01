import type { AssetHealth, AssetObjectEntry, AssetRecord } from '../../types';
import {
  AssetContentPreview,
  AssetLinkedMemoriesCard,
  AssetObjectBrowser,
} from './AssetContentPreview';
import { AssetDataCardPanel } from './AssetDataCardPanel';
import { AssetIdentityHeader } from './AssetIdentityHeader';
import {
  effectiveVirtualPath,
  type ContentPreviewState,
  type LinkedMemorySummary,
} from './assetTree';
import type { DataCardDraft } from './useAssetDataCard';

export interface AssetInspectorLensProps {
  selectedAsset: AssetRecord | null;
  selectedHealth?: AssetHealth;
  refreshingAsset: boolean;
  lifecycleBusy?: boolean;
  moveBusy?: boolean;
  actionError?: string | null;
  movingFolder: boolean;
  moveTargetPath: string;
  editingCard: boolean;
  cardDraft: DataCardDraft;
  cardSaving: boolean;
  cardReloading?: boolean;
  cardError: string | null;
  canReloadCardConflict?: boolean;
  canOverwriteCardConflict?: boolean;
  linkedMemories: LinkedMemorySummary[];
  accessError?: string | null;
  objectsOpen: boolean;
  objectsBusy: boolean;
  objectsList: AssetObjectEntry[];
  objectsError: string | null;
  contentPreview: ContentPreviewState | null;
  contentError: string | null;
  onRefreshAsset: (a: AssetRecord) => void;
  onOpenCardEditor: (a: AssetRecord) => void;
  onLifecycle: (a: AssetRecord, action: 'disable' | 'enable' | 'deprecate') => void;
  onStartMove: (path: string) => void;
  onMoveTargetChange: (val: string) => void;
  onSaveMove: (a: AssetRecord) => void;
  onCancelMove: () => void;
  onCardDraftChange: (patch: Partial<DataCardDraft>) => void;
  onCancelCardEdit: () => void;
  onSaveCard: (a: AssetRecord) => void;
  onForceOverwriteCard?: (a: AssetRecord) => void;
  onReloadConflictingCard?: (a: AssetRecord) => void;
  onOpenMemory: (key: string) => void;
  onBrowseObjects: (a: AssetRecord, prefix?: string) => void;
  onPreviewSubpath: (a: AssetRecord, subpath: string) => void;
}

export function AssetInspectorLens(props: AssetInspectorLensProps) {
  const { selectedAsset } = props;
  return (
    <div className="flex-1 overflow-y-auto p-6">
      {selectedAsset ? (
        <div className="mx-auto max-w-4xl space-y-4">
          <AssetIdentityHeader
            asset={selectedAsset}
            health={props.selectedHealth}
            refreshingAsset={props.refreshingAsset}
            lifecycleBusy={props.lifecycleBusy}
            moveBusy={props.moveBusy}
            actionError={props.actionError}
            movingFolder={props.movingFolder}
            moveTargetPath={props.moveTargetPath}
            onRefresh={() => props.onRefreshAsset(selectedAsset)}
            onEditCard={() => props.onOpenCardEditor(selectedAsset)}
            onLifecycle={(action) => props.onLifecycle(selectedAsset, action)}
            onStartMove={() => props.onStartMove(effectiveVirtualPath(selectedAsset))}
            onMoveTargetChange={props.onMoveTargetChange}
            onSaveMove={() => props.onSaveMove(selectedAsset)}
            onCancelMove={props.onCancelMove}
          />
          <AssetDataCardPanel
            asset={selectedAsset}
            editingCard={props.editingCard}
            draft={props.cardDraft}
            cardSaving={props.cardSaving}
            cardReloading={props.cardReloading}
            cardError={props.cardError}
            canReloadConflict={props.canReloadCardConflict}
            canOverwriteConflict={props.canOverwriteCardConflict}
            onOpenEditor={() => props.onOpenCardEditor(selectedAsset)}
            onDraftChange={props.onCardDraftChange}
            onCancelEdit={props.onCancelCardEdit}
            onSaveCard={() => props.onSaveCard(selectedAsset)}
            onForceOverwriteCard={
              props.onForceOverwriteCard
                ? () => props.onForceOverwriteCard?.(selectedAsset)
                : undefined
            }
            onReloadConflictingCard={
              props.onReloadConflictingCard
                ? () => props.onReloadConflictingCard?.(selectedAsset)
                : undefined
            }
          />
          <AssetLinkedMemoriesCard
            linkedMemories={props.linkedMemories}
            accessError={props.accessError}
            onOpenMemory={props.onOpenMemory}
          />
          <AssetObjectBrowser
            asset={selectedAsset}
            objectsOpen={props.objectsOpen}
            objectsBusy={props.objectsBusy}
            objectsList={props.objectsList}
            objectsError={props.objectsError}
            onBrowseObjects={(prefix) => props.onBrowseObjects(selectedAsset, prefix)}
            onPreviewSubpath={(subpath) => props.onPreviewSubpath(selectedAsset, subpath)}
          />
          <AssetContentPreview
            asset={selectedAsset}
            contentPreview={props.contentPreview}
            contentError={props.contentError}
            onPreviewSubpath={(subpath) => props.onPreviewSubpath(selectedAsset, subpath)}
          />
        </div>
      ) : (
        <div className="flex h-full items-center justify-center text-sm text-[var(--ink-muted)]">
          Select an asset or register an external S3 / cloud / file:// URL.
        </div>
      )}
    </div>
  );
}
