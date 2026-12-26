import { useRef, useState, type Dispatch, type SetStateAction } from 'react';
import { api, getActiveSpace } from '../../lib/api';
import { useDraftSaveGuard } from '../../lib/useDraftSaveGuard';
import type { AssetHealth, AssetObjectEntry, AssetRecord, RecipeRecord } from '../../types';
import {
  isDirectoryOrPrefixCollection,
  normalizeVirtualPath,
  type ContentPreviewState,
  type LinkedMemorySummary,
} from './assetTree';

export interface AssetSelectionOrigin {
  readonly space: string;
  readonly assetId: string;
  readonly selectionGen: number;
}

function useAssetObjectsBrowser() {
  const [objectsOpen, setObjectsOpen] = useState(false);
  const [objectsBusy, setObjectsBusy] = useState(false);
  const [objectsList, setObjectsList] = useState<AssetObjectEntry[]>([]);
  const [objectsError, setObjectsError] = useState<string | null>(null);
  const objectsSeqRef = useRef(0);

  const resetObjects = () => {
    objectsSeqRef.current += 1;
    setObjectsOpen(false);
    setObjectsBusy(false);
    setObjectsList([]);
    setObjectsError(null);
  };

  const handleBrowseObjects = async (asset: AssetRecord, prefix?: string) => {
    const seq = ++objectsSeqRef.current;
    const originSpace = getActiveSpace();
    setObjectsOpen(true);
    setObjectsBusy(true);
    setObjectsError(null);
    try {
      const res = await api.listAssetObjects(asset.id, prefix, 100);
      if (objectsSeqRef.current !== seq || getActiveSpace() !== originSpace) return;
      setObjectsList(res.objects);
    } catch (e) {
      if (objectsSeqRef.current !== seq || getActiveSpace() !== originSpace) return;
      setObjectsError(e instanceof Error ? e.message : 'Failed to list objects');
    } finally {
      if (objectsSeqRef.current === seq && getActiveSpace() === originSpace) setObjectsBusy(false);
    }
  };

  return { objectsOpen, objectsBusy, objectsList, objectsError, resetObjects, handleBrowseObjects };
}

function useAssetDetailLoader(
  setHealthById: Dispatch<SetStateAction<Record<string, AssetHealth>>>
) {
  const [linkedMemories, setLinkedMemories] = useState<LinkedMemorySummary[]>([]);
  const [contentPreview, setContentPreview] = useState<ContentPreviewState | null>(null);
  const [contentError, setContentError] = useState<string | null>(null);
  const assetDetailReqSeqRef = useRef(0);
  const previewSeqRef = useRef(0);

  const resetPreview = () => {
    previewSeqRef.current += 1;
    setContentPreview(null);
    setContentError(null);
  };

  const refreshAssetDetails = async (asset: AssetRecord) => {
    const reqSeq = ++assetDetailReqSeqRef.current;
    const originSpace = getActiveSpace();
    const stillCurrent = () =>
      reqSeq === assetDetailReqSeqRef.current && getActiveSpace() === originSpace;
    try {
      const acc = await api.accessAsset(asset.id);
      if (!stillCurrent()) return;
      setLinkedMemories(acc.linked_memories);
      if (acc.health) setHealthById((prev) => ({ ...prev, [asset.id]: acc.health! }));
    } catch {
      if (!stillCurrent()) return;
      setLinkedMemories([]);
    }
    if (!isDirectoryOrPrefixCollection(asset)) {
      try {
        const c = await api.fetchAssetText(asset.id);
        if (!stillCurrent()) return;
        setContentPreview(c);
        setContentError(null);
      } catch (e) {
        if (!stillCurrent()) return;
        setContentError(e instanceof Error ? e.message : 'Preview unavailable');
      }
    }
  };

  const handlePreviewSubpath = async (asset: AssetRecord, subpath: string) => {
    const seq = ++previewSeqRef.current;
    const originSpace = getActiveSpace();
    setContentPreview(null);
    setContentError(null);
    try {
      const c = await api.fetchAssetText(asset.id, subpath);
      if (previewSeqRef.current !== seq || getActiveSpace() !== originSpace) return;
      setContentPreview({ ...c, subpath });
    } catch (e) {
      if (previewSeqRef.current !== seq || getActiveSpace() !== originSpace) return;
      setContentError(e instanceof Error ? e.message : 'Preview unavailable');
    }
  };

  return {
    linkedMemories, setLinkedMemories, contentPreview, contentError,
    resetPreview, refreshAssetDetails, handlePreviewSubpath,
  };
}

async function resolveDeepLinkTarget(
  initialAssetId: string,
  list: AssetRecord[],
  isCurrent: () => boolean,
  prependAsset: (asset: AssetRecord) => void
): Promise<AssetRecord | undefined> {
  const existing = list.find((a) => a.id === initialAssetId);
  if (existing) return existing;
  try {
    const acc = await api.accessAsset(initialAssetId);
    if (!isCurrent()) return undefined;
    prependAsset(acc.asset);
    return acc.asset;
  } catch {
    return undefined;
  }
}

async function reconcileLoadedSelection(params: {
  loadedAssets: AssetRecord[];
  initialAssetId: string | null;
  appliedInitialAssetRef: { current: string | null };
  getCurrentSelected: () => AssetRecord | null;
  isCurrent: () => boolean;
  prependAsset: (asset: AssetRecord) => void;
  selectAsset: (asset: AssetRecord) => Promise<void>;
  setSelectedAsset: Dispatch<SetStateAction<AssetRecord | null>>;
  refreshAssetDetails: (asset: AssetRecord) => Promise<void>;
}) {
  if (params.initialAssetId && params.appliedInitialAssetRef.current !== params.initialAssetId) {
    const target = await resolveDeepLinkTarget(
      params.initialAssetId, params.loadedAssets, params.isCurrent, params.prependAsset
    );
    if (!params.isCurrent()) return;
    if (target) {
      params.appliedInitialAssetRef.current = params.initialAssetId;
      void params.selectAsset(target);
      return;
    }
  }
  const currentSelected = params.getCurrentSelected();
  if (!currentSelected && params.loadedAssets.length > 0) {
    void params.selectAsset(params.loadedAssets[0]);
  } else if (currentSelected) {
    const refreshed = params.loadedAssets.find((a) => a.id === currentSelected.id);
    if (refreshed) {
      params.setSelectedAsset(refreshed);
      if (
        refreshed.revision !== currentSelected.revision ||
        refreshed.updated_at !== currentSelected.updated_at
      ) {
        void params.refreshAssetDetails(refreshed);
      }
    }
  }
}

interface AssetMutationOpts {
  captureSelectionContext: (assetId: string) => AssetSelectionOrigin;
  isSelectionOriginCurrent: (origin: AssetSelectionOrigin) => boolean;
  applyMutatedAsset: (asset: AssetRecord, origin: AssetSelectionOrigin) => void;
  setHealthById: Dispatch<SetStateAction<Record<string, AssetHealth>>>;
  loadAssets: () => Promise<void>;
  clearActiveGroupFilter: (renamedFrom: string) => void;
}

function useFolderClassificationActions(opts: AssetMutationOpts) {
  const [movingFolder, setMovingFolderState] = useState(false);
  const [moveTargetPath, setMoveTargetPathState] = useState('');
  const [renameFrom, setRenameFromState] = useState<string | null>(null);
  const [renameTo, setRenameToState] = useState('');
  const moveDraftGuard = useDraftSaveGuard();
  const renameDraftGuard = useDraftSaveGuard();

  const setMovingFolder = (next: boolean) => {
    moveDraftGuard.resetSession();
    setMovingFolderState(next);
  };
  const setMoveTargetPath = (next: string) => {
    moveDraftGuard.markDirty();
    setMoveTargetPathState(next);
  };
  const setRenameFrom = (next: string | null) => {
    renameDraftGuard.resetSession();
    setRenameFromState(next);
  };
  const setRenameTo = (next: string) => {
    renameDraftGuard.markDirty();
    setRenameToState(next);
  };

  const handleMoveVirtualFolder = async (asset: AssetRecord) => {
    const origin = opts.captureSelectionContext(asset.id);
    const ticket = moveDraftGuard.beginSave();
    const nextPath = normalizeVirtualPath(moveTargetPath);
    await api.classifyAssets({ asset_id: asset.id, virtual_path: nextPath });
    if (getActiveSpace() !== origin.space) return;
    opts.applyMutatedAsset(
      { ...asset, descriptor: { ...asset.descriptor, virtual_path: nextPath } },
      origin
    );
    if (
      opts.isSelectionOriginCurrent(origin) &&
      moveDraftGuard.isSessionCurrent(ticket) &&
      !moveDraftGuard.hasNewerEdits(ticket)
    ) {
      setMovingFolderState(false);
    }
    await opts.loadAssets();
  };

  const handleRenameFolder = async () => {
    if (!renameFrom || !renameTo.trim()) return;
    const originSpace = getActiveSpace();
    const ticket = renameDraftGuard.beginSave();
    const from = renameFrom;
    const to = normalizeVirtualPath(renameTo);
    await api.classifyAssets({ rename_folder: { from, to } });
    if (getActiveSpace() !== originSpace) return;
    if (renameDraftGuard.isSessionCurrent(ticket) && !renameDraftGuard.hasNewerEdits(ticket)) {
      setRenameFromState(null);
      setRenameToState('');
      opts.clearActiveGroupFilter(from);
    }
    await opts.loadAssets();
  };

  return {
    movingFolder, setMovingFolder, moveTargetPath, setMoveTargetPath, renameFrom, setRenameFrom,
    renameTo, setRenameTo, handleMoveVirtualFolder, handleRenameFolder,
  };
}

export function useAssetActions(opts: AssetMutationOpts) {
  const folder = useFolderClassificationActions(opts);
  const [refreshingAsset, setRefreshingAsset] = useState(false);
  const refreshSeqRef = useRef(0);

  const resetSelectionScopedActions = () => {
    folder.setMovingFolder(false);
    refreshSeqRef.current += 1;
    setRefreshingAsset(false);
  };

  const handleRefreshAsset = async (asset: AssetRecord) => {
    const origin = opts.captureSelectionContext(asset.id);
    const reqSeq = ++refreshSeqRef.current;
    setRefreshingAsset(true);
    try {
      const res = await api.refreshAsset(asset.id);
      if (getActiveSpace() !== origin.space) return;
      if (res.asset) opts.applyMutatedAsset(res.asset, origin);
      if (res.health) opts.setHealthById((prev) => ({ ...prev, [asset.id]: res.health! }));
      await opts.loadAssets();
    } finally {
      if (refreshSeqRef.current === reqSeq && getActiveSpace() === origin.space) {
        setRefreshingAsset(false);
      }
    }
  };

  const handleAssetLifecycle = async (asset: AssetRecord, action: 'disable' | 'enable' | 'deprecate') => {
    const origin = opts.captureSelectionContext(asset.id);
    const res = await api.setAssetLifecycle(action, asset.id);
    if (getActiveSpace() !== origin.space) return;
    opts.applyMutatedAsset(res.asset, origin);
    await opts.loadAssets();
  };

  return {
    ...folder, refreshingAsset, resetSelectionScopedActions,
    handleRefreshAsset, handleAssetLifecycle,
  };
}

function useAssetSelectionState(
  setAssets: Dispatch<SetStateAction<AssetRecord[]>>,
  setLinkedMemories: Dispatch<SetStateAction<LinkedMemorySummary[]>>
) {
  const [selectedAsset, setSelectedAsset] = useState<AssetRecord | null>(null);
  const selectedAssetRef = useRef<AssetRecord | null>(null);
  selectedAssetRef.current = selectedAsset;
  const selectionGenRef = useRef(0);

  const captureSelectionContext = (assetId: string): AssetSelectionOrigin => ({
    space: getActiveSpace(),
    assetId,
    selectionGen: selectionGenRef.current,
  });

  const isSelectionOriginCurrent = (origin: AssetSelectionOrigin): boolean =>
    getActiveSpace() === origin.space &&
    selectedAssetRef.current?.id === origin.assetId &&
    selectionGenRef.current === origin.selectionGen;

  const applyMutatedAsset = (
    updated: AssetRecord,
    origin: AssetSelectionOrigin,
    linked?: LinkedMemorySummary[]
  ) => {
    if (getActiveSpace() !== origin.space) return;
    setAssets((prev) => prev.map((item) => (item.id === updated.id ? updated : item)));
    if (isSelectionOriginCurrent(origin)) {
      selectedAssetRef.current = updated;
      setSelectedAsset(updated);
      if (linked !== undefined) setLinkedMemories(linked);
    }
  };

  const commitSelectedAsset = (asset: AssetRecord) => {
    selectionGenRef.current += 1;
    selectedAssetRef.current = asset;
    setSelectedAsset(asset);
  };

  return {
    selectedAsset, setSelectedAsset, selectedAssetRef, selectionGenRef, captureSelectionContext,
    isSelectionOriginCurrent, applyMutatedAsset, commitSelectedAsset,
  };
}

function useCatalogFilters() {
  const [aQuery, setAQuery] = useState('');
  const [aKind, setAKind] = useState('');
  const [includeInactive, setIncludeInactive] = useState(false);
  const filtersRef = useRef({ aQuery, aKind, includeInactive });
  filtersRef.current = { aQuery, aKind, includeInactive };
  return { aQuery, setAQuery, aKind, setAKind, includeInactive, setIncludeInactive, filtersRef };
}

function fetchCatalogSnapshot(f: { aQuery: string; aKind: string; includeInactive: boolean }) {
  return Promise.all([
    api.listAssets({
      q: f.aQuery || undefined,
      kind: f.aKind || undefined,
      exclude_skills: true,
      ...(f.includeInactive ? { include_inactive: true } : {}),
      limit: 100,
    }),
    api.listRecipes(),
  ]);
}

export function useAssetCatalog(opts: {
  initialAssetId: string | null;
  onSelectAsset?: (assetId: string) => void;
  onBeforeSelectAsset: () => void;
}) {
  const [assets, setAssets] = useState<AssetRecord[]>([]);
  const [linkedMemoriesByUri, setLinkedMemoriesByUri] = useState<Record<string, string[]>>({});
  const [healthById, setHealthById] = useState<Record<string, AssetHealth>>({});
  const [pendingCandidatesCount, setPendingCandidatesCount] = useState(0);
  const [recipes, setRecipes] = useState<RecipeRecord[]>([]);
  const filters = useCatalogFilters();
  const optsRef = useRef(opts);
  optsRef.current = opts;
  const appliedInitialAssetRef = useRef<string | null>(null);
  const loadAssetsReqSeqRef = useRef(0);
  const objects = useAssetObjectsBrowser();
  const detail = useAssetDetailLoader(setHealthById);
  const selection = useAssetSelectionState(setAssets, detail.setLinkedMemories);

  const selectAsset = async (asset: AssetRecord) => {
    appliedInitialAssetRef.current = asset.id;
    selection.commitSelectedAsset(asset);
    optsRef.current.onSelectAsset?.(asset.id);
    optsRef.current.onBeforeSelectAsset();
    objects.resetObjects();
    detail.resetPreview();
    await detail.refreshAssetDetails(asset);
  };

  const loadAssets = async (loadOpts?: { allowDeepLink?: boolean }) => {
    const reqSeq = ++loadAssetsReqSeqRef.current;
    const startSelGen = selection.selectionGenRef.current;
    const originSpace = getActiveSpace();
    const isCurrent = () => reqSeq === loadAssetsReqSeqRef.current && getActiveSpace() === originSpace;
    const [res, rRes] = await fetchCatalogSnapshot(filters.filtersRef.current);
    if (!isCurrent()) return;
    setAssets(res.assets);
    setLinkedMemoriesByUri(res.linked_memories_by_uri ?? {});
    setHealthById(res.health_by_id ?? {});
    setPendingCandidatesCount(res.pending_candidates_count ?? 0);
    setRecipes(rRes.recipes);
    await reconcileLoadedSelection({
      loadedAssets: res.assets,
      initialAssetId: loadOpts?.allowDeepLink ? optsRef.current.initialAssetId : null,
      appliedInitialAssetRef,
      getCurrentSelected: () => selection.selectedAssetRef.current,
      isCurrent: () => isCurrent() && selection.selectionGenRef.current === startSelGen,
      prependAsset: (a) => setAssets((prev) => [a, ...prev.filter((item) => item.id !== a.id)]),
      selectAsset,
      setSelectedAsset: selection.setSelectedAsset,
      refreshAssetDetails: detail.refreshAssetDetails,
    });
  };

  const reloadAssets = () => loadAssets({ allowDeepLink: false });

  return {
    assets, linkedMemoriesByUri, healthById, setHealthById, pendingCandidatesCount,
    recipes, setRecipes, ...filters, selectedAsset: selection.selectedAsset,
    setSelectedAsset: selection.setSelectedAsset,
    captureSelectionContext: selection.captureSelectionContext,
    isSelectionOriginCurrent: selection.isSelectionOriginCurrent,
    applyMutatedAsset: selection.applyMutatedAsset, ...objects, ...detail,
    selectAsset, loadAssets, reloadAssets,
  };
}
