import { useEffect, useRef, useState, type MutableRefObject } from 'react';
import { api, formatApiError, getActiveSpace } from '../../lib/api';
import { useDraftSaveGuard } from '../../lib/useDraftSaveGuard';
import { useLatestRequest } from '../../lib/useLatestRequest';
import type { AssetCandidateRecord } from '../../types';
import { csvList, normalizeVirtualPath } from './assetTree';

export interface RegisterExternalDraft {
  url: string;
  title: string;
  virtualPath: string;
  desc: string;
  granularity: string;
  whenToUse: string;
  aliases: string;
  entities: string;
  linkMem: string;
}

const EMPTY_REGISTER_DRAFT: RegisterExternalDraft = {
  url: '',
  title: '',
  virtualPath: '',
  desc: '',
  granularity: '',
  whenToUse: '',
  aliases: '',
  entities: '',
  linkMem: '',
};

function buildRegisterAssetPayload(draft: RegisterExternalDraft) {
  const aliases = csvList(draft.aliases);
  const entities = csvList(draft.entities);
  const linkMemoryIds = csvList(draft.linkMem);
  return {
    source_url: draft.url.trim(),
    title: draft.title.trim() || undefined,
    description: draft.desc.trim() || undefined,
    virtual_path: normalizeVirtualPath(draft.virtualPath) || undefined,
    granularity: draft.granularity || undefined,
    when_to_use: draft.whenToUse.trim() || undefined,
    aliases: aliases.length > 0 ? aliases : undefined,
    entities: entities.length > 0 ? entities : undefined,
    link_memory_ids: linkMemoryIds.length > 0 ? linkMemoryIds : undefined,
  };
}

async function executeRegisterAsset(args: {
  draft: RegisterExternalDraft;
  regTokenRef: MutableRefObject<object | null>;
  scopeGenRef: MutableRefObject<number>;
  draftGuard: ReturnType<typeof useDraftSaveGuard>;
  setRegBusy: (v: boolean) => void;
  setRegResult: (v: Record<string, unknown> | null) => void;
  onRegistered: () => Promise<void>;
}) {
  if (!args.draft.url.trim() || args.regTokenRef.current !== null) return;
  const token = {};
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  const ticket = args.draftGuard.beginSave();
  const sameScope = () =>
    getActiveSpace() === originSpace && args.scopeGenRef.current === originScopeGen;
  args.regTokenRef.current = token;
  args.setRegBusy(true);
  args.setRegResult(null);
  try {
    const res = await api.registerAsset(buildRegisterAssetPayload(args.draft));
    if (!sameScope()) return;
    if (args.draftGuard.isSessionCurrent(ticket)) args.setRegResult(res);
    if (res.status === 'ok') await args.onRegistered();
  } catch (e) {
    if (sameScope() && args.draftGuard.isSessionCurrent(ticket)) {
      args.setRegResult({ status: 'error', error: e instanceof Error ? e.message : String(e) });
    }
  } finally {
    if (args.regTokenRef.current === token) {
      args.regTokenRef.current = null;
      if (sameScope() && args.draftGuard.isSessionCurrent(ticket)) args.setRegBusy(false);
    }
  }
}

export function useRegisterExternalModal(onRegistered: () => Promise<void>, scopeGen = 0) {
  const [regOpen, setRegOpen] = useState(false);
  const [draft, setDraft] = useState<RegisterExternalDraft>(EMPTY_REGISTER_DRAFT);
  const [regResult, setRegResult] = useState<Record<string, unknown> | null>(null);
  const [regBusy, setRegBusy] = useState(false);
  const regTokenRef = useRef<object | null>(null);
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;
  const prevScopeGenRef = useRef(scopeGen);
  const draftGuard = useDraftSaveGuard();

  useEffect(() => {
    if (prevScopeGenRef.current === scopeGen) return;
    prevScopeGenRef.current = scopeGen;
    draftGuard.resetSession();
    regTokenRef.current = null;
    setRegBusy(false);
    setRegResult(null);
    setDraft(EMPTY_REGISTER_DRAFT);
    setRegOpen(false);
  }, [scopeGen]);

  const openModal = () => {
    draftGuard.resetSession();
    regTokenRef.current = null;
    setRegBusy(false);
    setRegResult(null);
    setRegOpen(true);
  };
  const closeModal = () => {
    draftGuard.resetSession();
    regTokenRef.current = null;
    setRegBusy(false);
    setRegOpen(false);
  };
  const updateDraft = (patch: Partial<RegisterExternalDraft>) => {
    draftGuard.markDirty();
    setDraft((prev) => ({ ...prev, ...patch }));
  };
  const handleRegisterUrl = () =>
    executeRegisterAsset({
      draft, regTokenRef, scopeGenRef, draftGuard, setRegBusy, setRegResult, onRegistered,
    });

  return {
    regOpen, draft, regResult, regBusy,
    openModal, closeModal, updateDraft, handleRegisterUrl,
  };
}

function buildCandidatePathMap(
  list: AssetCandidateRecord[],
  prevPaths?: Record<string, string>
): Record<string, string> {
  const map: Record<string, string> = {};
  for (const c of list) {
    map[c.path] = prevPaths && c.path in prevPaths ? prevPaths[c.path] : c.suggested_virtual_path;
  }
  return map;
}

function extractRegisterCandidateError(res: unknown): string | null {
  if (!res || typeof res !== 'object') return null;
  const obj = res as Record<string, unknown>;
  if (obj.status === 'ok') return null;
  const hint = typeof obj.hint === 'string' && obj.hint.trim() ? obj.hint.trim() : '';
  const err = typeof obj.error === 'string' && obj.error.trim() ? obj.error.trim() : '';
  return hint || err || `Failed to index candidate (${String(obj.status ?? 'error')})`;
}

function useCandidateMutationRunner(params: {
  scopeGenRef: MutableRefObject<number>;
  drawerOpenRef: { current: boolean };
  openGenRef: { current: number };
  setCandsError: (err: string | null) => void;
  reloadDrawer: (preserveEditedPaths?: boolean) => Promise<void>;
  onChanged: () => Promise<void>;
}) {
  const [busyPaths, setBusyPaths] = useState<Set<string>>(() => new Set());
  const busyPathsRef = useRef<Map<string, symbol>>(new Map());

  const clearBusyPaths = () => {
    busyPathsRef.current.clear();
    setBusyPaths(new Set());
  };

  const runCandidateMutation = async (
    path: string,
    mutate: () => Promise<unknown>,
    checkResult?: (res: unknown) => string | null
  ) => {
    if (busyPathsRef.current.has(path)) return;
    const token = Symbol(path);
    const originSpace = getActiveSpace();
    const originScopeGen = params.scopeGenRef.current;
    const openGen = params.openGenRef.current;
    const sameScope = () =>
      getActiveSpace() === originSpace && params.scopeGenRef.current === originScopeGen;
    busyPathsRef.current.set(path, token);
    setBusyPaths(new Set(busyPathsRef.current.keys()));
    params.setCandsError(null);
    try {
      const res = await mutate();
      if (!sameScope()) return;
      const errMsg = checkResult?.(res) ?? null;
      if (errMsg) {
        if (params.drawerOpenRef.current && params.openGenRef.current === openGen) {
          params.setCandsError(errMsg);
        }
        return;
      }
      if (params.drawerOpenRef.current && params.openGenRef.current === openGen) {
        await params.reloadDrawer(true);
      }
      if (!sameScope()) return;
      await params.onChanged();
    } catch (e) {
      if (
        sameScope() &&
        params.drawerOpenRef.current &&
        params.openGenRef.current === openGen
      ) {
        params.setCandsError(formatApiError(e, 'Candidate action failed'));
      }
    } finally {
      if (busyPathsRef.current.get(path) === token) {
        busyPathsRef.current.delete(path);
        if (sameScope()) setBusyPaths(new Set(busyPathsRef.current.keys()));
      }
    }
  };

  return { busyPaths, clearBusyPaths, runCandidateMutation };
}

async function executeLoadCandidatesDrawer(args: {
  preserveEditedPaths: boolean;
  scopeGenRef: MutableRefObject<number>;
  drawerOpenRef: MutableRefObject<boolean>;
  listGuard: ReturnType<typeof useLatestRequest>;
  setCandsOpen: (v: boolean) => void;
  setCandsBusy: (v: boolean) => void;
  setCandsError: (v: string | null) => void;
  setCandidates: (v: AssetCandidateRecord[]) => void;
  setCandPaths: React.Dispatch<React.SetStateAction<Record<string, string>>>;
}) {
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  const ticket = args.listGuard.begin();
  const isAlive = () =>
    args.listGuard.isCurrent(ticket) &&
    getActiveSpace() === originSpace &&
    args.scopeGenRef.current === originScopeGen;
  args.drawerOpenRef.current = true;
  args.setCandsOpen(true);
  args.setCandsBusy(true);
  args.setCandsError(null);
  if (!args.preserveEditedPaths) {
    args.setCandidates([]);
    args.setCandPaths({});
  }
  try {
    const res = await api.listAssetCandidates('pending', 50);
    if (!isAlive() || !args.drawerOpenRef.current) return;
    args.setCandidates(res.candidates);
    args.setCandPaths((prev) =>
      buildCandidatePathMap(res.candidates, args.preserveEditedPaths ? prev : undefined)
    );
  } catch (e) {
    if (isAlive() && args.drawerOpenRef.current) {
      args.setCandsError(formatApiError(e, 'Failed to load data candidates'));
    }
  } finally {
    if (isAlive()) args.setCandsBusy(false);
  }
}

export function useCandidatesDrawer(onChanged: () => Promise<void>, scopeGen = 0) {
  const [candsOpen, setCandsOpen] = useState(false);
  const [candidates, setCandidates] = useState<AssetCandidateRecord[]>([]);
  const [candPaths, setCandPaths] = useState<Record<string, string>>({});
  const [candsBusy, setCandsBusy] = useState(false);
  const [candsError, setCandsError] = useState<string | null>(null);
  const listGuard = useLatestRequest();
  const drawerOpenRef = useRef(false);
  const openGenRef = useRef(0);
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;
  const prevScopeGenRef = useRef(scopeGen);

  const openCandidatesDrawer = (preserveEditedPaths = false) =>
    executeLoadCandidatesDrawer({
      preserveEditedPaths, scopeGenRef, drawerOpenRef, listGuard,
      setCandsOpen, setCandsBusy, setCandsError, setCandidates, setCandPaths,
    });

  const { busyPaths, clearBusyPaths, runCandidateMutation } = useCandidateMutationRunner({
    scopeGenRef, drawerOpenRef, openGenRef, setCandsError,
    reloadDrawer: openCandidatesDrawer, onChanged,
  });

  const closeCandidatesDrawer = () => {
    openGenRef.current += 1;
    drawerOpenRef.current = false;
    listGuard.invalidate();
    clearBusyPaths();
    setCandsOpen(false);
    setCandsBusy(false);
    setCandsError(null);
  };

  useEffect(() => {
    if (prevScopeGenRef.current === scopeGen) return;
    prevScopeGenRef.current = scopeGen;
    closeCandidatesDrawer();
    setCandidates([]);
    setCandPaths({});
  }, [scopeGen]);

  const handleIndexCandidate = (cand: AssetCandidateRecord) =>
    runCandidateMutation(
      cand.path,
      () =>
        api.registerAsset({
          source_url: cand.path,
          virtual_path: normalizeVirtualPath(candPaths[cand.path]) || undefined,
        }),
      extractRegisterCandidateError
    );

  const handleDismissCandidate = (path: string) =>
    runCandidateMutation(path, () => api.dismissAssetCandidate(path));

  return {
    candsOpen, setCandsOpen, closeCandidatesDrawer, candidates, candPaths, setCandPaths,
    candsBusy, candsError, busyPaths, openCandidatesDrawer, handleIndexCandidate,
    handleDismissCandidate,
  };
}
