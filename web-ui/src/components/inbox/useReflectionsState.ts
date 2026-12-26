import { useEffect, useRef, useState } from 'react';
import { api, getActiveSpace } from '../../lib/api';
import type { DreamStatusResponse, ReflectionProposal } from '../../types';

export type ProposalStatusFilter = 'pending' | 'applied' | 'rejected' | 'all';

function useProposalActions(
  setPStatus: (st: ProposalStatusFilter) => void,
  loadReflections: (statusOverride?: ProposalStatusFilter) => Promise<void>
) {
  const [scanning, setScanning] = useState(false);
  const [scanMsg, setScanMsg] = useState<string | null>(null);
  const [busyProposalId, setBusyProposalId] = useState<string | null>(null);
  const [abortingLease, setAbortingLease] = useState(false);

  const runAndReloadInOriginSpace = async (op: () => Promise<unknown>) => {
    const originSpace = getActiveSpace();
    await op();
    if (getActiveSpace() === originSpace) {
      await loadReflections();
    }
  };

  const handleAbortDreamLease = async (runId: string) => {
    setAbortingLease(true);
    try {
      await runAndReloadInOriginSpace(() => api.abortDream(runId));
    } finally {
      setAbortingLease(false);
    }
  };

  const handleRunScan = async () => {
    const originSpace = getActiveSpace();
    setScanning(true);
    setScanMsg(null);
    try {
      const res = await api.scanReflections();
      if (getActiveSpace() !== originSpace) return;
      setScanMsg(
        res.created_count > 0
          ? `Generated ${res.created_count} structured reflection proposal(s) from missed traces, inbox learnings & stale roots.`
          : 'Scan complete — no new proposals needed right now.'
      );
      setPStatus('pending');
      await loadReflections('pending');
    } finally {
      setScanning(false);
    }
  };

  const handleApplyProposal = async (id: string) => {
    setBusyProposalId(id);
    try {
      await runAndReloadInOriginSpace(() => api.applyReflection(id));
    } finally {
      setBusyProposalId(null);
    }
  };

  const handleRejectProposal = async (id: string, archiveSources = false) => {
    setBusyProposalId(id);
    try {
      await runAndReloadInOriginSpace(() => api.rejectReflection(id, archiveSources));
    } finally {
      setBusyProposalId(null);
    }
  };

  return {
    scanning, scanMsg, busyProposalId, abortingLease,
    handleAbortDreamLease, handleRunScan, handleApplyProposal, handleRejectProposal,
  };
}

export function useReflectionsState(active: boolean, refreshTick: number) {
  const [proposals, setProposals] = useState<ReflectionProposal[]>([]);
  const [pStatus, setPStatusState] = useState<ProposalStatusFilter>('pending');
  const [dreamStatus, setDreamStatus] = useState<DreamStatusResponse | null>(null);
  const reflectionsSeqRef = useRef(0);
  const pStatusRef = useRef<ProposalStatusFilter>('pending');

  const setPStatus = (next: ProposalStatusFilter) => {
    pStatusRef.current = next;
    setPStatusState(next);
  };

  const loadReflections = async (statusOverride?: ProposalStatusFilter) => {
    const targetStatus = statusOverride ?? pStatusRef.current;
    const originSpace = getActiveSpace();
    const seq = ++reflectionsSeqRef.current;
    const [res, ds] = await Promise.all([api.listReflections(targetStatus, 100), api.dreamStatus()]);
    if (reflectionsSeqRef.current !== seq || getActiveSpace() !== originSpace) return;
    setProposals(res.proposals);
    setDreamStatus(ds);
  };

  useEffect(() => {
    if (active) void loadReflections(pStatus);
  }, [active, pStatus, refreshTick]);

  const actions = useProposalActions(setPStatus, loadReflections);

  return { proposals, pStatus, setPStatus, dreamStatus, ...actions };
}
