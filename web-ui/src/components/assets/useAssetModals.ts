import { useRef, useState } from 'react';
import { api, getActiveSpace } from '../../lib/api';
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
  return {
    source_url: draft.url.trim(),
    title: draft.title.trim() || undefined,
    description: draft.desc.trim() || undefined,
    virtual_path: normalizeVirtualPath(draft.virtualPath) || undefined,
    granularity: draft.granularity || undefined,
    when_to_use: draft.whenToUse.trim() || undefined,
    aliases: csvList(draft.aliases),
    entities: csvList(draft.entities),
    link_memory_ids: csvList(draft.linkMem),
  };
}

export function useRegisterExternalModal(onRegistered: () => Promise<void>) {
  const [regOpen, setRegOpen] = useState(false);
  const [draft, setDraft] = useState<RegisterExternalDraft>(EMPTY_REGISTER_DRAFT);
  const [regResult, setRegResult] = useState<Record<string, unknown> | null>(null);
  const [regBusy, setRegBusy] = useState(false);
  const draftGuard = useDraftSaveGuard();

  const openModal = () => {
    draftGuard.resetSession();
    setRegBusy(false);
    setRegResult(null);
    setRegOpen(true);
  };

  const closeModal = () => {
    draftGuard.resetSession();
    setRegBusy(false);
    setRegOpen(false);
  };

  const updateDraft = (patch: Partial<RegisterExternalDraft>) => {
    draftGuard.markDirty();
    setDraft((prev) => ({ ...prev, ...patch }));
  };

  const handleRegisterUrl = async () => {
    if (!draft.url.trim()) return;
    const originSpace = getActiveSpace();
    const ticket = draftGuard.beginSave();
    setRegBusy(true);
    setRegResult(null);
    try {
      const res = await api.registerAsset(buildRegisterAssetPayload(draft));
      if (getActiveSpace() !== originSpace) return;
      if (draftGuard.isSessionCurrent(ticket)) {
        setRegResult(res);
      }
      if (res.status === 'ok') {
        await onRegistered();
      }
    } catch (e) {
      if (getActiveSpace() === originSpace && draftGuard.isSessionCurrent(ticket)) {
        setRegResult({ status: 'error', error: e instanceof Error ? e.message : String(e) });
      }
    } finally {
      if (getActiveSpace() === originSpace && draftGuard.isSessionCurrent(ticket)) {
        setRegBusy(false);
      }
    }
  };

  return {
    regOpen, draft, regResult, regBusy,
    openModal, closeModal, updateDraft, handleRegisterUrl,
  };
}

function buildCandidatePathMap(list: AssetCandidateRecord[]): Record<string, string> {
  const map: Record<string, string> = {};
  for (const c of list) map[c.path] = c.suggested_virtual_path;
  return map;
}

export function useCandidatesDrawer(onChanged: () => Promise<void>) {
  const [candsOpen, setCandsOpen] = useState(false);
  const [candidates, setCandidates] = useState<AssetCandidateRecord[]>([]);
  const [candPaths, setCandPaths] = useState<Record<string, string>>({});
  const [candsBusy, setCandsBusy] = useState(false);
  const listGuard = useLatestRequest();
  const drawerOpenRef = useRef(false);
  const openGenRef = useRef(0);

  const openCandidatesDrawer = async () => {
    const originSpace = getActiveSpace();
    const ticket = listGuard.begin();
    drawerOpenRef.current = true;
    setCandsOpen(true);
    setCandsBusy(true);
    try {
      const res = await api.listAssetCandidates('pending', 50);
      if (!listGuard.isCurrent(ticket) || !drawerOpenRef.current || getActiveSpace() !== originSpace) return;
      setCandidates(res.candidates);
      setCandPaths(buildCandidatePathMap(res.candidates));
    } finally {
      if (listGuard.isCurrent(ticket) && getActiveSpace() === originSpace) setCandsBusy(false);
    }
  };

  const runCandidateMutation = async (mutate: () => Promise<unknown>) => {
    const originSpace = getActiveSpace();
    const openGen = openGenRef.current;
    await mutate();
    if (getActiveSpace() !== originSpace) return;
    if (drawerOpenRef.current && openGenRef.current === openGen) await openCandidatesDrawer();
    await onChanged();
  };

  const handleIndexCandidate = (cand: AssetCandidateRecord) =>
    runCandidateMutation(() =>
      api.registerAsset({
        source_url: cand.path,
        virtual_path: normalizeVirtualPath(candPaths[cand.path]) || undefined,
      })
    );

  const handleDismissCandidate = (path: string) =>
    runCandidateMutation(() => api.dismissAssetCandidate(path));

  const closeCandidatesDrawer = () => {
    openGenRef.current += 1;
    drawerOpenRef.current = false;
    listGuard.invalidate();
    setCandsOpen(false);
    setCandsBusy(false);
  };

  return {
    candsOpen, setCandsOpen, closeCandidatesDrawer, candidates, candPaths, setCandPaths,
    candsBusy, openCandidatesDrawer, handleIndexCandidate, handleDismissCandidate,
  };
}
