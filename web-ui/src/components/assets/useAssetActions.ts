import { useEffect, useRef, useState, type Dispatch, type MutableRefObject, type SetStateAction } from 'react';
import { api, formatApiError, getActiveScopeFilter, getActiveSpace } from '../../lib/api';
import { useDraftSaveGuard } from '../../lib/useDraftSaveGuard';
import type { AssetHealth, AssetRecord } from '../../types';
import { normalizeVirtualPath } from './assetTree';

export interface AssetSelectionOrigin {
  readonly space: string;
  readonly scopeGen: number;
  readonly assetId: string;
  readonly selectionGen: number;
}

export interface AssetMutationOpts {
  scopeGen?: number;
  captureSelectionContext: (assetId: string) => AssetSelectionOrigin;
  isSelectionOriginCurrent: (origin: AssetSelectionOrigin) => boolean;
  applyMutatedAsset: (asset: AssetRecord, origin: AssetSelectionOrigin) => void;
  setHealthById: Dispatch<SetStateAction<Record<string, AssetHealth>>>;
  loadAssets: () => Promise<void>;
  clearActiveGroupFilter: (renamedFrom: string) => void;
}

async function executeMoveVirtualFolder(args: {
  asset: AssetRecord;
  moveTargetPath: string;
  opts: AssetMutationOpts;
  scopeGenRef: MutableRefObject<number>;
  moveTokenRef: MutableRefObject<object | null>;
  moveDraftGuard: ReturnType<typeof useDraftSaveGuard>;
  setMoveBusy: (v: boolean) => void;
  setMovingFolderState: (v: boolean) => void;
  setActionError: (err: string | null) => void;
}) {
  if (args.moveTokenRef.current !== null) return;
  const token = {};
  const origin = args.opts.captureSelectionContext(args.asset.id);
  const ticket = args.moveDraftGuard.beginSave();
  const nextPath = normalizeVirtualPath(args.moveTargetPath);
  args.moveTokenRef.current = token;
  args.setMoveBusy(true);
  args.setActionError(null);
  try {
    await api.classifyAssets({ asset_id: args.asset.id, virtual_path: nextPath });
    if (getActiveSpace() !== origin.space || args.scopeGenRef.current !== origin.scopeGen) return;
    if (args.moveDraftGuard.isSessionCurrent(ticket)) {
      args.opts.applyMutatedAsset(
        { ...args.asset, descriptor: { ...args.asset.descriptor, virtual_path: nextPath } },
        origin
      );
      if (args.opts.isSelectionOriginCurrent(origin) && !args.moveDraftGuard.hasNewerEdits(ticket)) {
        args.setMovingFolderState(false);
      }
    }
    await args.opts.loadAssets();
  } catch (e) {
    if (
      args.opts.isSelectionOriginCurrent(origin) &&
      args.moveDraftGuard.isSessionCurrent(ticket)
    ) {
      args.setActionError(formatApiError(e, 'Failed to move virtual folder'));
    }
  } finally {
    if (args.moveTokenRef.current === token) {
      args.moveTokenRef.current = null;
      if (getActiveSpace() === origin.space && args.scopeGenRef.current === origin.scopeGen) {
        args.setMoveBusy(false);
      }
    }
  }
}

function useMoveFolderAction(
  opts: AssetMutationOpts,
  scopeGenRef: MutableRefObject<number>,
  setActionError: (err: string | null) => void
) {
  const [movingFolder, setMovingFolderState] = useState(false);
  const [moveTargetPath, setMoveTargetPathState] = useState('');
  const [moveBusy, setMoveBusy] = useState(false);
  const moveTokenRef = useRef<object | null>(null);
  const moveDraftGuard = useDraftSaveGuard();

  const setMovingFolder = (next: boolean) => {
    moveDraftGuard.resetSession();
    moveTokenRef.current = null;
    setMoveBusy(false);
    setMovingFolderState(next);
    setActionError(null);
  };
  const setMoveTargetPath = (next: string) => {
    moveDraftGuard.markDirty();
    setMoveTargetPathState(next);
  };
  const resetMoveForScope = () => {
    moveDraftGuard.resetSession();
    moveTokenRef.current = null;
    setMoveBusy(false);
    setMovingFolderState(false);
    setMoveTargetPathState('');
  };
  const handleMoveVirtualFolder = (asset: AssetRecord) =>
    executeMoveVirtualFolder({
      asset, moveTargetPath, opts, scopeGenRef, moveTokenRef, moveDraftGuard,
      setMoveBusy, setMovingFolderState, setActionError,
    });

  return {
    movingFolder, setMovingFolder, moveTargetPath, setMoveTargetPath, moveBusy,
    resetMoveForScope, handleMoveVirtualFolder,
  };
}

async function executeRenameFolder(args: {
  renameFrom: string | null;
  renameTo: string;
  opts: AssetMutationOpts;
  scopeGenRef: MutableRefObject<number>;
  renameTokenRef: MutableRefObject<object | null>;
  renameDraftGuard: ReturnType<typeof useDraftSaveGuard>;
  setRenameBusy: (v: boolean) => void;
  setRenameError: (err: string | null) => void;
  setRenameFromState: (v: string | null) => void;
  setRenameToState: (v: string) => void;
}) {
  if (!args.renameFrom || args.renameTokenRef.current !== null) return;
  const to = normalizeVirtualPath(args.renameTo);
  if (!to) {
    args.setRenameError('Enter a valid virtual folder path.');
    return;
  }
  const token = {};
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  const ticket = args.renameDraftGuard.beginSave();
  const from = args.renameFrom;
  args.renameTokenRef.current = token;
  args.setRenameBusy(true);
  args.setRenameError(null);
  try {
    const activeScope = getActiveScopeFilter();
    await api.classifyAssets({
      rename_folder: { from, to },
      ...(activeScope ? { scope_id: activeScope } : {}),
    });
    if (getActiveSpace() !== originSpace || args.scopeGenRef.current !== originScopeGen) return;
    if (args.renameDraftGuard.isSessionCurrent(ticket) && !args.renameDraftGuard.hasNewerEdits(ticket)) {
      args.setRenameFromState(null);
      args.setRenameToState('');
      args.opts.clearActiveGroupFilter(from);
    }
    await args.opts.loadAssets();
  } catch (e) {
    if (
      getActiveSpace() === originSpace &&
      args.scopeGenRef.current === originScopeGen &&
      args.renameDraftGuard.isSessionCurrent(ticket)
    ) {
      args.setRenameError(formatApiError(e, 'Failed to rename virtual folder'));
    }
  } finally {
    if (args.renameTokenRef.current === token) {
      args.renameTokenRef.current = null;
      if (getActiveSpace() === originSpace && args.scopeGenRef.current === originScopeGen) {
        args.setRenameBusy(false);
      }
    }
  }
}

function useRenameFolderAction(opts: AssetMutationOpts, scopeGenRef: MutableRefObject<number>) {
  const [renameFrom, setRenameFromState] = useState<string | null>(null);
  const [renameTo, setRenameToState] = useState('');
  const [renameBusy, setRenameBusy] = useState(false);
  const [renameError, setRenameError] = useState<string | null>(null);
  const renameTokenRef = useRef<object | null>(null);
  const renameDraftGuard = useDraftSaveGuard();

  const setRenameFrom = (next: string | null) => {
    renameDraftGuard.resetSession();
    renameTokenRef.current = null;
    setRenameBusy(false);
    setRenameFromState(next);
    setRenameError(null);
  };
  const setRenameTo = (next: string) => {
    renameDraftGuard.markDirty();
    setRenameToState(next);
    setRenameError(null);
  };
  const resetRenameForScope = () => {
    renameDraftGuard.resetSession();
    renameTokenRef.current = null;
    setRenameBusy(false);
    setRenameFromState(null);
    setRenameToState('');
    setRenameError(null);
  };
  const handleRenameFolder = () =>
    executeRenameFolder({
      renameFrom, renameTo, opts, scopeGenRef, renameTokenRef, renameDraftGuard,
      setRenameBusy, setRenameError, setRenameFromState, setRenameToState,
    });

  return {
    renameFrom, setRenameFrom, renameTo, setRenameTo, renameBusy, renameError,
    resetRenameForScope, handleRenameFolder,
  };
}

function removeCachedAssetHealth(
  setHealthById: Dispatch<SetStateAction<Record<string, AssetHealth>>>,
  assetId: string
) {
  setHealthById((prev) => {
    if (!(assetId in prev)) return prev;
    const next = { ...prev };
    delete next[assetId];
    return next;
  });
}

function useAssetRefreshAction(
  opts: AssetMutationOpts,
  scopeGenRef: MutableRefObject<number>,
  setActionError: (err: string | null) => void
) {
  const [refreshingAsset, setRefreshingAsset] = useState(false);
  const refreshSeqRef = useRef(0);
  const perAssetSeqRef = useRef<Map<string, number>>(new Map());

  const resetRefresh = (clearPerAsset = false) => {
    refreshSeqRef.current += 1;
    if (clearPerAsset) perAssetSeqRef.current.clear();
    setRefreshingAsset(false);
  };

  const handleRefreshAsset = async (asset: AssetRecord) => {
    const origin = opts.captureSelectionContext(asset.id);
    const reqSeq = ++refreshSeqRef.current;
    const assetSeq = (perAssetSeqRef.current.get(asset.id) ?? 0) + 1;
    perAssetSeqRef.current.set(asset.id, assetSeq);
    setRefreshingAsset(true);
    setActionError(null);
    const sameScope = () =>
      getActiveSpace() === origin.space && scopeGenRef.current === origin.scopeGen;
    try {
      const res = await api.refreshAsset(asset.id);
      if (!sameScope() || perAssetSeqRef.current.get(asset.id) !== assetSeq) return;
      if (res.asset) opts.applyMutatedAsset(res.asset, origin);
      if (res.health) {
        opts.setHealthById((prev) => ({ ...prev, [asset.id]: res.health! }));
      } else if (res.status && res.status !== 'ok') {
        removeCachedAssetHealth(opts.setHealthById, asset.id);
      }
      if (res.status && res.status !== 'ok') {
        if (opts.isSelectionOriginCurrent(origin)) {
          setActionError(res.hint || res.error || `Refresh returned status: ${res.status}`);
        }
        return;
      }
      await opts.loadAssets();
    } catch (e) {
      if (sameScope() && perAssetSeqRef.current.get(asset.id) === assetSeq) {
        removeCachedAssetHealth(opts.setHealthById, asset.id);
      }
      if (opts.isSelectionOriginCurrent(origin)) {
        setActionError(formatApiError(e, 'Failed to refresh asset'));
      }
    } finally {
      if (refreshSeqRef.current === reqSeq && sameScope()) {
        setRefreshingAsset(false);
      }
    }
  };

  return { refreshingAsset, resetRefresh, handleRefreshAsset };
}

export function useAssetActions(opts: AssetMutationOpts) {
  const scopeGen = opts.scopeGen ?? 0;
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;
  const prevScopeGenRef = useRef(scopeGen);
  const [actionError, setActionError] = useState<string | null>(null);
  const move = useMoveFolderAction(opts, scopeGenRef, setActionError);
  const rename = useRenameFolderAction(opts, scopeGenRef);
  const refresh = useAssetRefreshAction(opts, scopeGenRef, setActionError);
  const [lifecycleBusy, setLifecycleBusy] = useState(false);
  const lifecycleTokenRef = useRef<object | null>(null);

  useEffect(() => {
    if (prevScopeGenRef.current === scopeGen) return;
    prevScopeGenRef.current = scopeGen;
    move.resetMoveForScope();
    rename.resetRenameForScope();
    refresh.resetRefresh(true);
    lifecycleTokenRef.current = null;
    setLifecycleBusy(false);
    setActionError(null);
  }, [scopeGen]);

  const resetSelectionScopedActions = () => {
    move.setMovingFolder(false);
    refresh.resetRefresh(false);
    setActionError(null);
  };

  const handleAssetLifecycle = async (asset: AssetRecord, action: 'disable' | 'enable' | 'deprecate') => {
    if (lifecycleTokenRef.current !== null) return;
    const token = {};
    const origin = opts.captureSelectionContext(asset.id);
    lifecycleTokenRef.current = token;
    setLifecycleBusy(true);
    setActionError(null);
    try {
      const res = await api.setAssetLifecycle(action, asset.id);
      if (getActiveSpace() !== origin.space || scopeGenRef.current !== origin.scopeGen) return;
      opts.applyMutatedAsset(res.asset, origin);
      await opts.loadAssets();
    } catch (e) {
      if (opts.isSelectionOriginCurrent(origin)) {
        setActionError(formatApiError(e, 'Failed to update asset lifecycle'));
      }
    } finally {
      if (lifecycleTokenRef.current === token) {
        lifecycleTokenRef.current = null;
        if (getActiveSpace() === origin.space && scopeGenRef.current === origin.scopeGen) {
          setLifecycleBusy(false);
        }
      }
    }
  };

  return {
    ...move, ...rename, refreshingAsset: refresh.refreshingAsset, lifecycleBusy, actionError,
    resetSelectionScopedActions, handleRefreshAsset: refresh.handleRefreshAsset,
    handleAssetLifecycle,
  };
}
