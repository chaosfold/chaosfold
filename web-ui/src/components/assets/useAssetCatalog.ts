import { useEffect, useRef, useState, type Dispatch, type MutableRefObject, type SetStateAction } from 'react';
import { api, ApiError, formatApiError, getActiveSpace } from '../../lib/api';
import type { AssetHealth, AssetObjectEntry, AssetRecord, RecipeRecord } from '../../types';
import {
  isDirectoryOrPrefixCollection,
  isSqlStudioRecipe,
  type ContentPreviewState,
  type LinkedMemorySummary,
} from './assetTree';
export { useAssetActions, type AssetSelectionOrigin } from './useAssetActions';
import type { AssetSelectionOrigin } from './useAssetActions';

function useAssetObjectsBrowser(scopeGenRef: MutableRefObject<number>) {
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
    const originScopeGen = scopeGenRef.current;
    const isAlive = () =>
      objectsSeqRef.current === seq &&
      getActiveSpace() === originSpace &&
      scopeGenRef.current === originScopeGen;
    setObjectsOpen(true);
    setObjectsBusy(true);
    setObjectsError(null);
    try {
      const res = await api.listAssetObjects(asset.id, prefix, 100);
      if (!isAlive()) return;
      setObjectsList(res.objects);
    } catch (e) {
      if (!isAlive()) return;
      setObjectsError(e instanceof Error ? e.message : 'Failed to list objects');
    } finally {
      if (isAlive()) setObjectsBusy(false);
    }
  };

  return { objectsOpen, objectsBusy, objectsList, objectsError, resetObjects, handleBrowseObjects };
}

async function executeRefreshAssetDetails(args: {
  asset: AssetRecord;
  scopeGenRef: MutableRefObject<number>;
  assetDetailReqSeqRef: MutableRefObject<number>;
  previewSeqRef: MutableRefObject<number>;
  setHealthById: Dispatch<SetStateAction<Record<string, AssetHealth>>>;
  setLinkedMemories: Dispatch<SetStateAction<LinkedMemorySummary[]>>;
  setAccessError: Dispatch<SetStateAction<string | null>>;
  setContentPreview: Dispatch<SetStateAction<ContentPreviewState | null>>;
  setContentError: Dispatch<SetStateAction<string | null>>;
}) {
  const reqSeq = ++args.assetDetailReqSeqRef.current;
  const rootPreviewSeq = !isDirectoryOrPrefixCollection(args.asset) ? ++args.previewSeqRef.current : -1;
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  const stillCurrent = () =>
    reqSeq === args.assetDetailReqSeqRef.current &&
    getActiveSpace() === originSpace &&
    args.scopeGenRef.current === originScopeGen;
  args.setAccessError(null);
  try {
    const acc = await api.accessAsset(args.asset.id);
    if (!stillCurrent()) return;
    args.setLinkedMemories(acc.linked_memories);
    args.setAccessError(null);
    if (acc.health) args.setHealthById((prev) => ({ ...prev, [args.asset.id]: acc.health! }));
  } catch (e) {
    if (!stillCurrent()) return;
    args.setLinkedMemories([]);
    args.setHealthById((prev) => {
      if (!(args.asset.id in prev)) return prev;
      const next = { ...prev };
      delete next[args.asset.id];
      return next;
    });
    args.setAccessError(formatApiError(e, 'Failed to load linked memories and health status'));
  }
  if (rootPreviewSeq < 0 || !stillCurrent() || args.previewSeqRef.current !== rootPreviewSeq) return;
  try {
    const c = await api.fetchAssetText(args.asset.id);
    if (!stillCurrent() || args.previewSeqRef.current !== rootPreviewSeq) return;
    args.setContentPreview(c);
    args.setContentError(null);
  } catch (e) {
    if (!stillCurrent() || args.previewSeqRef.current !== rootPreviewSeq) return;
    args.setContentError(e instanceof Error ? e.message : 'Preview unavailable');
  }
}

function useAssetDetailLoader(
  scopeGenRef: MutableRefObject<number>,
  setHealthById: Dispatch<SetStateAction<Record<string, AssetHealth>>>
) {
  const [linkedMemories, setLinkedMemories] = useState<LinkedMemorySummary[]>([]);
  const [accessError, setAccessError] = useState<string | null>(null);
  const [contentPreview, setContentPreview] = useState<ContentPreviewState | null>(null);
  const [contentError, setContentError] = useState<string | null>(null);
  const assetDetailReqSeqRef = useRef(0);
  const previewSeqRef = useRef(0);

  const resetPreview = () => {
    previewSeqRef.current += 1;
    setContentPreview(null);
    setContentError(null);
  };
  const invalidateDetail = () => {
    assetDetailReqSeqRef.current += 1;
    previewSeqRef.current += 1;
    setContentPreview(null);
    setContentError(null);
    setAccessError(null);
    setLinkedMemories([]);
  };
  const refreshAssetDetails = (asset: AssetRecord) =>
    executeRefreshAssetDetails({
      asset, scopeGenRef, assetDetailReqSeqRef, previewSeqRef, setHealthById,
      setLinkedMemories, setAccessError, setContentPreview, setContentError,
    });
  const handlePreviewSubpath = async (asset: AssetRecord, subpath: string) => {
    const seq = ++previewSeqRef.current;
    const originSpace = getActiveSpace();
    const originScopeGen = scopeGenRef.current;
    const isAlive = () =>
      previewSeqRef.current === seq &&
      getActiveSpace() === originSpace &&
      scopeGenRef.current === originScopeGen;
    setContentPreview(null);
    setContentError(null);
    try {
      const c = await api.fetchAssetText(asset.id, subpath);
      if (!isAlive()) return;
      setContentPreview({ ...c, subpath });
    } catch (e) {
      if (!isAlive()) return;
      setContentError(e instanceof Error ? e.message : 'Preview unavailable');
    }
  };

  return {
    linkedMemories, setLinkedMemories, accessError, contentPreview, contentError,
    resetPreview, invalidateDetail, refreshAssetDetails, handlePreviewSubpath,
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
  } catch (err) {
    if (!isCurrent()) return undefined;
    if (err instanceof ApiError && err.status === 404) {
      return undefined;
    }
    throw err;
  }
}

async function reconcileLoadedSelection(params: {
  loadedAssets: AssetRecord[];
  scopeChanged: boolean;
  initialAssetId: string | null;
  appliedInitialAssetRef: { current: string | null };
  getCurrentSelected: () => AssetRecord | null;
  isCurrent: () => boolean;
  prependAsset: (asset: AssetRecord) => void;
  selectAsset: (asset: AssetRecord) => Promise<void>;
  clearSelectedAsset: () => void;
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
    if (!params.isCurrent()) return;
    void params.selectAsset(params.loadedAssets[0]);
  } else if (currentSelected) {
    const refreshed = params.loadedAssets.find((a) => a.id === currentSelected.id);
    if (refreshed) {
      const isOlderTimestamp =
        Boolean(refreshed.updated_at && currentSelected.updated_at) &&
        refreshed.updated_at < currentSelected.updated_at;
      const changed =
        refreshed.revision !== currentSelected.revision ||
        refreshed.updated_at !== currentSelected.updated_at;
      if (!isOlderTimestamp && (params.isCurrent() || changed)) {
        params.setSelectedAsset(refreshed);
        if (params.scopeChanged || changed) {
          void params.refreshAssetDetails(refreshed);
        }
      }
    } else if (params.scopeChanged && params.isCurrent()) {
      if (params.loadedAssets.length > 0) {
        void params.selectAsset(params.loadedAssets[0]);
      } else {
        params.clearSelectedAsset();
      }
    }
  }
}


function useAssetSelectionState(
  scopeGenRef: MutableRefObject<number>,
  setAssets: Dispatch<SetStateAction<AssetRecord[]>>,
  setLinkedMemories: Dispatch<SetStateAction<LinkedMemorySummary[]>>
) {
  const [selectedAsset, setSelectedAsset] = useState<AssetRecord | null>(null);
  const selectedAssetRef = useRef<AssetRecord | null>(null);
  selectedAssetRef.current = selectedAsset;
  const selectionGenRef = useRef(0);

  const captureSelectionContext = (assetId: string): AssetSelectionOrigin => ({
    space: getActiveSpace(),
    scopeGen: scopeGenRef.current,
    assetId,
    selectionGen: selectionGenRef.current,
  });

  const isSelectionOriginCurrent = (origin: AssetSelectionOrigin): boolean =>
    getActiveSpace() === origin.space &&
    scopeGenRef.current === origin.scopeGen &&
    selectedAssetRef.current?.id === origin.assetId &&
    selectionGenRef.current === origin.selectionGen;

  const applyMutatedAsset = (
    updated: AssetRecord,
    origin: AssetSelectionOrigin,
    linked?: LinkedMemorySummary[]
  ) => {
    if (getActiveSpace() !== origin.space || scopeGenRef.current !== origin.scopeGen) return;
    setAssets((prev) => prev.map((item) => (item.id === updated.id ? updated : item)));
    if (isSelectionOriginCurrent(origin)) {
      selectedAssetRef.current = updated;
      setSelectedAsset(updated);
      if (linked !== undefined) setLinkedMemories(linked);
    }
  };

  const commitSelectedAsset = (asset: AssetRecord | null) => {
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
  const resetFilters = () => {
    filtersRef.current = { aQuery: '', aKind: '', includeInactive: false };
    setAQuery('');
    setAKind('');
    setIncludeInactive(false);
  };
  return {
    aQuery, setAQuery, aKind, setAKind, includeInactive, setIncludeInactive,
    filtersRef, resetFilters,
  };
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

function useCatalogStoreState() {
  const [assets, setAssets] = useState<AssetRecord[]>([]);
  const [linkedMemoriesByUri, setLinkedMemoriesByUri] = useState<Record<string, string[]>>({});
  const [healthById, setHealthById] = useState<Record<string, AssetHealth>>({});
  const [pendingCandidatesCount, setPendingCandidatesCount] = useState(0);
  const [recipes, setRecipes] = useState<RecipeRecord[]>([]);
  const [loadError, setLoadError] = useState<string | null>(null);

  const applySnapshot = (
    res: Awaited<ReturnType<typeof api.listAssets>>,
    rRes: Awaited<ReturnType<typeof api.listRecipes>>,
    applyRecipes: boolean
  ) => {
    setLoadError(null);
    setAssets(res.assets);
    setLinkedMemoriesByUri(res.linked_memories_by_uri ?? {});
    setHealthById(res.health_by_id ?? {});
    setPendingCandidatesCount(res.pending_candidates_count ?? 0);
    if (applyRecipes) setRecipes(rRes.recipes.filter(isSqlStudioRecipe));
  };

  const clearCatalogForScope = () => {
    setAssets([]);
    setLinkedMemoriesByUri({});
    setHealthById({});
    setPendingCandidatesCount(0);
    setRecipes([]);
    setLoadError(null);
  };

  return {
    assets, setAssets, linkedMemoriesByUri, healthById, setHealthById,
    pendingCandidatesCount, recipes, setRecipes, loadError, setLoadError,
    applySnapshot, clearCatalogForScope,
  };
}

async function executeLoadAssetsCatalog(args: {
  loadOpts?: { allowDeepLink?: boolean };
  optsRef: { current: { initialAssetId: string | null; scopeGen?: number } };
  scopeGenRef: MutableRefObject<number>;
  loadAssetsReqSeqRef: { current: number };
  recipesSeqRef: { current: number };
  pendingScopeReconcileRef: MutableRefObject<boolean>;
  scopeDeepLinkRef: MutableRefObject<string | null>;
  suppressedInitialAssetRef: MutableRefObject<string | null>;
  appliedInitialAssetRef: { current: string | null };
  filtersRef: { current: { aQuery: string; aKind: string; includeInactive: boolean } };
  store: ReturnType<typeof useCatalogStoreState>;
  selection: ReturnType<typeof useAssetSelectionState>;
  refreshAssetDetails: (asset: AssetRecord) => Promise<void>;
  selectAsset: (asset: AssetRecord) => Promise<void>;
  clearSelectedAsset: () => void;
}) {
  const reqSeq = ++args.loadAssetsReqSeqRef.current;
  const recipesSeq = ++args.recipesSeqRef.current;
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  const wasReconciling = args.pendingScopeReconcileRef.current;
  const startSelGen = args.selection.selectionGenRef.current;
  const isCurrent = () =>
    reqSeq === args.loadAssetsReqSeqRef.current &&
    getActiveSpace() === originSpace &&
    args.scopeGenRef.current === originScopeGen;
  try {
    const [res, rRes] = await fetchCatalogSnapshot(args.filtersRef.current);
    if (!isCurrent()) return;
    args.pendingScopeReconcileRef.current = false;
    args.store.applySnapshot(res, rRes, args.recipesSeqRef.current === recipesSeq);
    const scopeTarget = args.scopeDeepLinkRef.current;
    args.scopeDeepLinkRef.current = null;
    const rawInitial = args.optsRef.current.initialAssetId;
    const allowedInitialId = !args.loadOpts?.allowDeepLink
      ? null
      : !wasReconciling
        ? rawInitial && rawInitial !== args.suppressedInitialAssetRef.current
          ? rawInitial
          : null
        : scopeTarget && res.assets.some((a) => a.id === scopeTarget)
          ? scopeTarget
          : null;
    await reconcileLoadedSelection({
      loadedAssets: res.assets, scopeChanged: wasReconciling,
      initialAssetId: allowedInitialId,
      appliedInitialAssetRef: args.appliedInitialAssetRef,
      getCurrentSelected: () => args.selection.selectedAssetRef.current,
      isCurrent: () => isCurrent() && args.selection.selectionGenRef.current === startSelGen,
      prependAsset: (a) =>
        args.store.setAssets((prev) => [a, ...prev.filter((item) => item.id !== a.id)]),
      selectAsset: args.selectAsset, clearSelectedAsset: args.clearSelectedAsset,
      setSelectedAsset: args.selection.setSelectedAsset,
      refreshAssetDetails: args.refreshAssetDetails,
    });
  } catch (e) {
    if (isCurrent()) {
      if (wasReconciling) {
        args.clearSelectedAsset();
      }
      args.store.setLoadError(formatApiError(e, 'Failed to load assets catalog'));
    }
  }
}

function useAssetScopeResetEffect(
  scopeGen: number,
  initialAssetId: string | null,
  scopeDeepLinkRef: MutableRefObject<string | null>,
  suppressedInitialAssetRef: MutableRefObject<string | null>,
  pendingScopeReconcileRef: MutableRefObject<boolean>,
  onReset: () => void
): boolean {
  const [syncedScopeGen, setSyncedScopeGen] = useState(scopeGen);
  const prevScopeGenRef = useRef(scopeGen);
  const prevInitialAssetIdRef = useRef<string | null>(initialAssetId);
  const onResetRef = useRef(onReset);
  onResetRef.current = onReset;

  useEffect(() => {
    if (prevScopeGenRef.current === scopeGen) {
      if (initialAssetId !== prevInitialAssetIdRef.current) {
        prevInitialAssetIdRef.current = initialAssetId;
        suppressedInitialAssetRef.current = null;
        if (pendingScopeReconcileRef.current) scopeDeepLinkRef.current = initialAssetId;
      }
      return;
    }
    prevScopeGenRef.current = scopeGen;
    const isExplicitNew = Boolean(initialAssetId && initialAssetId !== prevInitialAssetIdRef.current);
    scopeDeepLinkRef.current = isExplicitNew ? initialAssetId : null;
    suppressedInitialAssetRef.current = isExplicitNew ? null : initialAssetId;
    prevInitialAssetIdRef.current = initialAssetId;
    pendingScopeReconcileRef.current = true;
    onResetRef.current();
    setSyncedScopeGen(scopeGen);
  }, [scopeGen, initialAssetId, scopeDeepLinkRef, suppressedInitialAssetRef, pendingScopeReconcileRef]);

  return syncedScopeGen !== scopeGen;
}

function maskStaleCatalogFields<
  F extends ReturnType<typeof useCatalogFilters>,
  S extends ReturnType<typeof useCatalogStoreState>,
  O extends ReturnType<typeof useAssetObjectsBrowser>,
  D extends ReturnType<typeof useAssetDetailLoader>,
  Sel extends ReturnType<typeof useAssetSelectionState>,
>(scopeStale: boolean, filters: F, store: S, objects: O, detail: D, selection: Sel) {
  if (!scopeStale) {
    return {
      ...filters,
      ...store,
      ...objects,
      ...detail,
      selectedAsset: selection.selectedAsset,
    };
  }
  return {
    ...filters,
    ...store,
    ...objects,
    ...detail,
    aQuery: '',
    aKind: '',
    includeInactive: false,
    assets: [],
    linkedMemoriesByUri: {},
    healthById: {},
    pendingCandidatesCount: 0,
    recipes: [],
    loadError: null,
    linkedMemories: [],
    accessError: null,
    contentPreview: null,
    contentError: null,
    objectsOpen: false,
    objectsBusy: false,
    objectsList: [],
    objectsError: null,
    selectedAsset: null,
  };
}

function shouldAllowDeepLinkReload(
  reconciling: boolean,
  initialId: string | null,
  appliedId: string | null,
  suppressedId: string | null
): boolean {
  return reconciling || Boolean(initialId && appliedId !== initialId && initialId !== suppressedId);
}

export function useAssetCatalog(opts: {
  initialAssetId: string | null;
  scopeGen?: number;
  recipesSeqRef?: { current: number };
  onSelectAsset?: (assetId: string) => void;
  onBeforeSelectAsset: () => void;
}) {
  const scopeGen = opts.scopeGen ?? 0;
  const store = useCatalogStoreState();
  const filters = useCatalogFilters();
  const optsRef = useRef(opts);
  optsRef.current = opts;
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;
  const localRecipesSeqRef = useRef(0);
  const recipesSeqRef = opts.recipesSeqRef ?? localRecipesSeqRef;
  const appliedInitialAssetRef = useRef<string | null>(null);
  const scopeDeepLinkRef = useRef<string | null>(null);
  const suppressedInitialAssetRef = useRef<string | null>(null);
  const loadAssetsReqSeqRef = useRef(0);
  const pendingScopeReconcileRef = useRef(false);
  const objects = useAssetObjectsBrowser(scopeGenRef);
  const detail = useAssetDetailLoader(scopeGenRef, store.setHealthById);
  const selection = useAssetSelectionState(scopeGenRef, store.setAssets, detail.setLinkedMemories);

  const clearSelectedAsset = () => {
    selection.commitSelectedAsset(null); optsRef.current.onBeforeSelectAsset();
    objects.resetObjects(); detail.invalidateDetail();
  };

  const scopeStale = useAssetScopeResetEffect(
    scopeGen, opts.initialAssetId, scopeDeepLinkRef, suppressedInitialAssetRef, pendingScopeReconcileRef,
    () => {
      loadAssetsReqSeqRef.current += 1; recipesSeqRef.current += 1;
      store.clearCatalogForScope(); filters.resetFilters(); clearSelectedAsset();
    }
  );

  const selectAsset = async (asset: AssetRecord) => {
    appliedInitialAssetRef.current = asset.id; selection.commitSelectedAsset(asset);
    optsRef.current.onSelectAsset?.(asset.id); optsRef.current.onBeforeSelectAsset();
    objects.resetObjects(); detail.invalidateDetail(); await detail.refreshAssetDetails(asset);
  };

  const loadAssets = (loadOpts?: { allowDeepLink?: boolean }) =>
    executeLoadAssetsCatalog({
      loadOpts, optsRef, scopeGenRef, loadAssetsReqSeqRef, recipesSeqRef,
      pendingScopeReconcileRef, scopeDeepLinkRef, suppressedInitialAssetRef,
      appliedInitialAssetRef, filtersRef: filters.filtersRef,
      store, selection, refreshAssetDetails: detail.refreshAssetDetails,
      selectAsset, clearSelectedAsset,
    });

  return {
    ...maskStaleCatalogFields(scopeStale, filters, store, objects, detail, selection),
    setSelectedAsset: selection.setSelectedAsset,
    captureSelectionContext: selection.captureSelectionContext,
    isSelectionOriginCurrent: selection.isSelectionOriginCurrent,
    applyMutatedAsset: selection.applyMutatedAsset,
    selectAsset, loadAssets,
    reloadAssets: () =>
      loadAssets({ allowDeepLink: shouldAllowDeepLinkReload(pendingScopeReconcileRef.current, optsRef.current.initialAssetId, appliedInitialAssetRef.current, suppressedInitialAssetRef.current) }),
  };
}
