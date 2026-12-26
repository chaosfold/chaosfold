import { useEffect, useRef, useState } from 'react';
import { AssetsCatalogPane } from './assets/AssetsCatalogPane';
import { AssetsHeader } from './assets/AssetsHeader';
import {
  buildSmartVirtualTree,
  type CatalogLens,
  type GroupByMode,
} from './assets/assetTree';
import { CandidatesModal } from './assets/CandidatesModal';
import { RegisterAssetModal } from './assets/RegisterAssetModal';
import { SqlStudioView } from './assets/SqlStudioView';
import { useAssetActions, useAssetCatalog } from './assets/useAssetCatalog';
import { useAssetDataCard } from './assets/useAssetDataCard';
import { useCandidatesDrawer, useRegisterExternalModal } from './assets/useAssetModals';
import { useSqlStudio } from './assets/useSqlStudio';

export { effectiveVirtualPath, normalizeVirtualPath } from './assets/assetTree';

interface AssetsSqlViewProps {
  initialAssetId?: string | null;
  refreshTick: number;
  onSelectAsset?: (assetId: string) => void;
  onOpenMemory: (key: string) => void;
}

function AssetsSqlStudioTab({
  recipes,
  sqlStudio,
}: {
  recipes: ReturnType<typeof useAssetCatalog>['recipes'];
  sqlStudio: ReturnType<typeof useSqlStudio>;
}) {
  return (
    <SqlStudioView
      catalog={sqlStudio.catalog}
      recipes={recipes}
      sql={sqlStudio.sql}
      recipeTitle={sqlStudio.recipeTitle}
      editingRecipe={sqlStudio.editingRecipe}
      saveConflict={sqlStudio.saveConflict}
      saveRefreshWarn={sqlStudio.saveRefreshWarn}
      savingRecipe={sqlStudio.savingRecipe}
      canOverwriteConflict={sqlStudio.canOverwriteConflict}
      matBusy={sqlStudio.matBusy}
      matReport={sqlStudio.matReport}
      matErr={sqlStudio.matErr}
      matRefreshWarn={sqlStudio.matRefreshWarn}
      sqlErr={sqlStudio.sqlErr}
      sqlRes={sqlStudio.sqlRes}
      sqlResQuery={sqlStudio.sqlResQuery}
      activeChart={sqlStudio.activeChart}
      onSqlChange={sqlStudio.setSql}
      onRecipeTitleChange={sqlStudio.setRecipeTitle}
      onSelectCatalog={sqlStudio.handleSelectCatalog}
      onSelectRecipe={(r) => void sqlStudio.handleSelectRecipe(r)}
      onClearEditingRecipe={sqlStudio.clearEditingRecipe}
      onSaveRecipe={() => void sqlStudio.handleSaveRecipe(false)}
      onForceOverwriteRecipe={() => void sqlStudio.handleSaveRecipe(true)}
      onReloadConflictingRecipe={sqlStudio.reloadConflictingRecipe}
      onMaterialize={() => void sqlStudio.handleMaterialize()}
      onRunSql={() => void sqlStudio.handleRunSql()}
    />
  );
}

export function AssetsSqlView({
  initialAssetId = null,
  refreshTick,
  onSelectAsset,
  onOpenMemory,
}: AssetsSqlViewProps) {
  const [subTab, setSubTab] = useState<'assets' | 'sql'>('assets');
  const [groupBy, setGroupBy] = useState<GroupByMode>('tree');
  const [collapsedGroups, setCollapsedGroups] = useState<Record<string, boolean>>({});
  const [activeGroupFilter, setActiveGroupFilter] = useState<string | null>(null);
  const [lens, setLens] = useState<CatalogLens>('inspector');
  const [galleryFormat, setGalleryFormat] = useState<'cards' | 'table'>('cards');

  const beforeSelectRef = useRef<() => void>(() => {});
  const catalog = useAssetCatalog({
    initialAssetId,
    onSelectAsset,
    onBeforeSelectAsset: () => beforeSelectRef.current(),
  });
  const actions = useAssetActions({
    captureSelectionContext: catalog.captureSelectionContext,
    isSelectionOriginCurrent: catalog.isSelectionOriginCurrent,
    applyMutatedAsset: catalog.applyMutatedAsset,
    setHealthById: catalog.setHealthById,
    loadAssets: catalog.reloadAssets,
    clearActiveGroupFilter: (renamedFrom) =>
      setActiveGroupFilter((prev) =>
        prev === renamedFrom || prev?.startsWith(`${renamedFrom}/`) ? null : prev
      ),
  });
  const card = useAssetDataCard({
    captureSelectionContext: catalog.captureSelectionContext,
    onSaved: async (savedAsset, origin, linked) => {
      catalog.applyMutatedAsset(savedAsset, origin, linked);
      await catalog.reloadAssets();
    },
  });
  beforeSelectRef.current = () => {
    card.closeCardEditor();
    actions.resetSelectionScopedActions();
  };

  const sqlStudio = useSqlStudio(catalog.setRecipes);
  const regModal = useRegisterExternalModal(catalog.reloadAssets);
  const cands = useCandidatesDrawer(catalog.reloadAssets);

  useEffect(() => {
    if (subTab === 'assets') void catalog.loadAssets({ allowDeepLink: true });
    if (subTab === 'sql') void sqlStudio.loadSqlStudio();
  }, [subTab, catalog.aQuery, catalog.aKind, catalog.includeInactive, refreshTick]);

  const { folders: smartFolders } = buildSmartVirtualTree(catalog.assets);

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <datalist id="wb-virtual-folders">
        {smartFolders.map((f) => (
          <option key={f} value={f} />
        ))}
      </datalist>

      <AssetsHeader
        assetsCount={catalog.assets.length}
        catalogCount={sqlStudio.catalog.length}
        pendingCandidatesCount={catalog.pendingCandidatesCount}
        subTab={subTab}
        onOpenCandidates={() => void cands.openCandidatesDrawer()}
        onOpenRegister={regModal.openModal}
        onSelectSubTab={setSubTab}
      />

      {subTab === 'assets' && (
        <AssetsCatalogPane
          catalog={catalog}
          actions={actions}
          card={card}
          groupBy={groupBy}
          collapsedGroups={collapsedGroups}
          activeGroupFilter={activeGroupFilter}
          lens={lens}
          galleryFormat={galleryFormat}
          onGroupByChange={(m) => {
            setGroupBy(m);
            setActiveGroupFilter(null);
          }}
          onToggleGroup={(k) => setCollapsedGroups((prev) => ({ ...prev, [k]: !prev[k] }))}
          onToggleFilter={(k) => setActiveGroupFilter((prev) => (prev === k ? null : k))}
          onClearGroupFilter={() => setActiveGroupFilter(null)}
          onSelectLens={setLens}
          onGalleryFormatChange={setGalleryFormat}
          onOpenMemory={onOpenMemory}
          onOpenRecipeSql={(body) => {
            sqlStudio.handleOpenRecipeSql(body);
            setSubTab('sql');
          }}
        />
      )}

      {subTab === 'sql' && (
        <AssetsSqlStudioTab recipes={catalog.recipes} sqlStudio={sqlStudio} />
      )}

      <CandidatesModal
        open={cands.candsOpen}
        busy={cands.candsBusy}
        candidates={cands.candidates}
        candPaths={cands.candPaths}
        onClose={cands.closeCandidatesDrawer}
        onPathChange={(path, val) => cands.setCandPaths((prev) => ({ ...prev, [path]: val }))}
        onIndex={(cand) => void cands.handleIndexCandidate(cand)}
        onDismiss={(path) => void cands.handleDismissCandidate(path)}
      />

      <RegisterAssetModal
        open={regModal.regOpen}
        draft={regModal.draft}
        result={regModal.regResult}
        busy={regModal.regBusy}
        onClose={regModal.closeModal}
        onDraftChange={regModal.updateDraft}
        onSubmit={() => void regModal.handleRegisterUrl()}
      />
    </div>
  );
}
