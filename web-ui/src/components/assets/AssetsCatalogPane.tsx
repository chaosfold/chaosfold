import { FileCode, GitBranch, LayoutGrid, X } from 'lucide-react';
import type { AssetRecord, RecipeRecord } from '../../types';
import { AssetGalleryLens } from './AssetGalleryLens';
import { AssetInspectorLens } from './AssetInspectorLens';
import { AssetLineageLens } from './AssetLineageLens';
import { AssetTreeRail } from './AssetTreeRail';
import {
  buildSmartVirtualTree,
  groupAssetsFlat,
  resolveVisibleAssets,
  type CatalogLens,
  type GroupByMode,
} from './assetTree';
import type { useAssetActions, useAssetCatalog } from './useAssetCatalog';
import type { useAssetDataCard } from './useAssetDataCard';

function CatalogLensToolbar({
  lens,
  activeGroupFilter,
  describedCount,
  totalCount,
  onSelectLens,
  onClearGroupFilter,
}: {
  lens: CatalogLens;
  activeGroupFilter: string | null;
  describedCount: number;
  totalCount: number;
  onSelectLens: (lens: CatalogLens) => void;
  onClearGroupFilter: () => void;
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)]/80 px-5 py-2 text-xs">
      <div className="flex items-center gap-1 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5">
        <button
          onClick={() => onSelectLens('inspector')}
          className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 font-medium transition ${
            lens === 'inspector' ? 'bg-[var(--bg-surface)] shadow-xs' : 'text-[var(--ink-secondary)]'
          }`}
        >
          <FileCode className="h-3.5 w-3.5" /> Inspector & Data Card
        </button>
        <button
          onClick={() => onSelectLens('gallery')}
          className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 font-medium transition ${
            lens === 'gallery' ? 'bg-[var(--bg-surface)] shadow-xs' : 'text-[var(--ink-secondary)]'
          }`}
        >
          <LayoutGrid className="h-3.5 w-3.5" /> Gallery / Table
        </button>
        <button
          onClick={() => onSelectLens('lineage')}
          className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 font-medium transition ${
            lens === 'lineage' ? 'bg-[var(--bg-surface)] shadow-xs' : 'text-[var(--ink-secondary)]'
          }`}
        >
          <GitBranch className="h-3.5 w-3.5" /> Lineage DAG
        </button>
      </div>

      <div className="flex items-center gap-2">
        {activeGroupFilter && (
          <button
            onClick={onClearGroupFilter}
            className="inline-flex items-center gap-1 rounded-full bg-indigo-500/15 px-2.5 py-0.5 text-[11px] font-medium text-indigo-700 dark:text-indigo-300"
          >
            Folder: {activeGroupFilter} <X className="h-3 w-3" />
          </button>
        )}
        <span className="rounded-full border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-0.5 text-[11px] text-[var(--ink-secondary)]">
          {describedCount}/{totalCount} Data Cards ready
        </span>
      </div>
    </div>
  );
}

export interface AssetsCatalogPaneProps {
  catalog: ReturnType<typeof useAssetCatalog>;
  actions: ReturnType<typeof useAssetActions>;
  card: ReturnType<typeof useAssetDataCard>;
  groupBy: GroupByMode;
  collapsedGroups: Record<string, boolean>;
  activeGroupFilter: string | null;
  lens: CatalogLens;
  galleryFormat: 'cards' | 'table';
  onGroupByChange: (mode: GroupByMode) => void;
  onToggleGroup: (key: string) => void;
  onToggleFilter: (key: string) => void;
  onClearGroupFilter: () => void;
  onSelectLens: (lens: CatalogLens) => void;
  onGalleryFormatChange: (fmt: 'cards' | 'table') => void;
  onOpenMemory: (key: string) => void;
  onOpenRecipe: (recipe: RecipeRecord) => void;
}

function CatalogLensContent({
  lens,
  catalog,
  actions,
  card,
  visibleAssets,
  upstreamSources,
  galleryFormat,
  onGalleryFormatChange,
  onOpenMemory,
  onOpenRecipe,
  onInspectAsset,
}: {
  lens: CatalogLens;
  catalog: ReturnType<typeof useAssetCatalog>;
  actions: ReturnType<typeof useAssetActions>;
  card: ReturnType<typeof useAssetDataCard>;
  visibleAssets: AssetRecord[];
  upstreamSources: string[];
  galleryFormat: 'cards' | 'table';
  onGalleryFormatChange: (fmt: 'cards' | 'table') => void;
  onOpenMemory: (key: string) => void;
  onOpenRecipe: (recipe: RecipeRecord) => void;
  onInspectAsset: (a: AssetRecord) => void;
}) {
  if (lens === 'gallery') {
    return (
      <AssetGalleryLens
        visibleAssets={visibleAssets}
        galleryFormat={galleryFormat}
        linkedMemoriesByUri={catalog.linkedMemoriesByUri}
        onFormatChange={onGalleryFormatChange}
        onOpenMemory={onOpenMemory}
        onInspectAsset={onInspectAsset}
      />
    );
  }
  if (lens === 'lineage') {
    return (
      <AssetLineageLens
        upstreamSources={upstreamSources}
        visibleAssets={visibleAssets}
        linkedMemoriesByUri={catalog.linkedMemoriesByUri}
        recipes={catalog.recipes}
        onInspectAsset={onInspectAsset}
        onOpenMemory={onOpenMemory}
        onOpenRecipe={onOpenRecipe}
      />
    );
  }
  return (
    <AssetInspectorLens
      selectedAsset={catalog.selectedAsset}
      selectedHealth={catalog.selectedAsset ? catalog.healthById[catalog.selectedAsset.id] : undefined}
      refreshingAsset={actions.refreshingAsset}
      lifecycleBusy={actions.lifecycleBusy}
      moveBusy={actions.moveBusy}
      actionError={actions.actionError}
      movingFolder={actions.movingFolder}
      moveTargetPath={actions.moveTargetPath}
      editingCard={card.editingCard}
      cardDraft={card.draft}
      cardSaving={card.cardSaving}
      cardReloading={card.cardReloading}
      cardError={card.cardError}
      canReloadCardConflict={card.canReloadConflict}
      canOverwriteCardConflict={card.canOverwriteConflict}
      linkedMemories={catalog.linkedMemories}
      accessError={catalog.accessError}
      objectsOpen={catalog.objectsOpen}
      objectsBusy={catalog.objectsBusy}
      objectsList={catalog.objectsList}
      objectsError={catalog.objectsError}
      contentPreview={catalog.contentPreview}
      contentError={catalog.contentError}
      onRefreshAsset={(a) => void actions.handleRefreshAsset(a)}
      onOpenCardEditor={card.openCardEditor}
      onLifecycle={(a, act) => void actions.handleAssetLifecycle(a, act)}
      onStartMove={(p) => {
        actions.setMoveTargetPath(p);
        actions.setMovingFolder(true);
      }}
      onMoveTargetChange={actions.setMoveTargetPath}
      onSaveMove={(a) => void actions.handleMoveVirtualFolder(a)}
      onCancelMove={() => actions.setMovingFolder(false)}
      onCardDraftChange={card.updateDraft}
      onCancelCardEdit={card.closeCardEditor}
      onSaveCard={(a) => void card.handleSaveDataCard(a, false)}
      onForceOverwriteCard={(a) => void card.handleSaveDataCard(a, true)}
      onReloadConflictingCard={(a) => void card.reloadConflictingCard(a)}
      onOpenMemory={onOpenMemory}
      onBrowseObjects={(a, prefix) => void catalog.handleBrowseObjects(a, prefix)}
      onPreviewSubpath={(a, sub) => void catalog.handlePreviewSubpath(a, sub)}
    />
  );
}

export function AssetsCatalogPane({
  catalog,
  actions,
  card,
  groupBy,
  collapsedGroups,
  activeGroupFilter,
  lens,
  galleryFormat,
  onGroupByChange,
  onToggleGroup,
  onToggleFilter,
  onClearGroupFilter,
  onSelectLens,
  onGalleryFormatChange,
  onOpenMemory,
  onOpenRecipe,
}: AssetsCatalogPaneProps) {
  const { root: smartTreeRoot } = buildSmartVirtualTree(catalog.assets);
  const flatGroups = groupBy === 'tree' ? [] : groupAssetsFlat(catalog.assets, groupBy);
  const describedCount = catalog.assets.filter(
    (a) => a.descriptor.catalog_status === 'described'
  ).length;
  const visibleAssets = resolveVisibleAssets(
    catalog.assets,
    activeGroupFilter,
    groupBy,
    smartTreeRoot,
    flatGroups
  );
  const upstreamSources = Array.from(
    new Set(visibleAssets.flatMap((a) => a.derived_from).filter(Boolean))
  );
  const inspectAsset = (a: AssetRecord) => {
    void catalog.selectAsset(a);
    onSelectLens('inspector');
  };

  return (
    <div className="flex flex-1 flex-col overflow-y-auto md:flex-row md:overflow-hidden">
      <AssetTreeRail
        aQuery={catalog.aQuery}
        aKind={catalog.aKind}
        includeInactive={catalog.includeInactive}
        groupBy={groupBy}
        collapsedGroups={collapsedGroups}
        activeGroupFilter={activeGroupFilter}
        renameFrom={actions.renameFrom}
        renameTo={actions.renameTo}
        renameBusy={actions.renameBusy}
        renameError={actions.renameError}
        loadError={catalog.loadError}
        smartTreeRoot={smartTreeRoot}
        flatGroups={flatGroups}
        selectedAssetId={catalog.selectedAsset?.id}
        linkedMemoriesByUri={catalog.linkedMemoriesByUri}
        healthById={catalog.healthById}
        onQueryChange={catalog.setAQuery}
        onKindChange={catalog.setAKind}
        onToggleInactive={() => catalog.setIncludeInactive((v) => !v)}
        onGroupByChange={onGroupByChange}
        onToggleGroup={onToggleGroup}
        onToggleFilter={onToggleFilter}
        onStartRename={(p) => {
          actions.setRenameFrom(p);
          actions.setRenameTo(p);
        }}
        onCancelRename={() => actions.setRenameFrom(null)}
        onRenameToChange={actions.setRenameTo}
        onSubmitRename={() => void actions.handleRenameFolder()}
        onRetryLoad={() => void catalog.reloadAssets()}
        onSelectAsset={inspectAsset}
      />

      <div className="flex flex-1 flex-col overflow-hidden">
        <CatalogLensToolbar
          lens={lens}
          activeGroupFilter={activeGroupFilter}
          describedCount={describedCount}
          totalCount={catalog.assets.length}
          onSelectLens={onSelectLens}
          onClearGroupFilter={onClearGroupFilter}
        />
        <CatalogLensContent
          lens={lens}
          catalog={catalog}
          actions={actions}
          card={card}
          visibleAssets={visibleAssets}
          upstreamSources={upstreamSources}
          galleryFormat={galleryFormat}
          onGalleryFormatChange={onGalleryFormatChange}
          onOpenMemory={onOpenMemory}
          onOpenRecipe={onOpenRecipe}
          onInspectAsset={inspectAsset}
        />
      </div>
    </div>
  );
}
