import { useRef, useState } from 'react';
import {
  api,
  useScopedErrorChannel,
  useScopedKeyedMutation,
  useScopedMutation,
  useScopedQuery,
} from '../../lib/api';
import type { DreamStatusResponse, ReflectionProposal } from '../../types';

export type ProposalStatusFilter = 'pending' | 'applied' | 'rejected' | 'all';

interface ReflectionsPayload {
  proposals: ReflectionProposal[];
  dreamStatus: DreamStatusResponse | null;
}

const EMPTY_REFLECTIONS: ReflectionsPayload = {
  proposals: [],
  dreamStatus: null,
};

async function fetchReflectionsPayload(status: ProposalStatusFilter): Promise<ReflectionsPayload> {
  const [res, dreamStatus] = await Promise.all([
    api.listReflections(status, 100),
    api.dreamStatus(),
  ]);
  return { proposals: res.proposals, dreamStatus };
}

function useReflectionActions(args: {
  scopeGen: number;
  filterGenRef: React.MutableRefObject<number>;
  pStatusRef: React.MutableRefObject<ProposalStatusFilter>;
  setPStatus: (next: ProposalStatusFilter) => void;
  setScanMsg: (msg: string | null) => void;
  errorChannel: ReturnType<typeof useScopedErrorChannel>;
  reloadReflections: () => Promise<void>;
}) {
  const abortMutation = useScopedMutation(args.scopeGen, args.errorChannel);
  const scanMutation = useScopedMutation(args.scopeGen, args.errorChannel);
  const proposalMutation = useScopedKeyedMutation(args.scopeGen, args.errorChannel);

  const handleAbortDreamLease = (runId: string) =>
    abortMutation.run(() => api.abortDream(runId), {
      errorFallback: 'Failed to abort dream lease',
      onSuccess: () => args.reloadReflections(),
    });

  const handleRunScan = () => {
    const originFilterGen = args.filterGenRef.current;
    return scanMutation.run(() => api.scanReflections(), {
      errorFallback: 'Failed to run reflection scan',
      beforeRun: () => args.setScanMsg(null),
      onSuccess: async (res) => {
        args.setScanMsg(
          res.created_count > 0
            ? `Generated ${res.created_count} structured reflection proposal(s) from missed traces, inbox learnings & stale roots.`
            : 'Scan complete — no new proposals needed right now.'
        );
        if (args.filterGenRef.current === originFilterGen && args.pStatusRef.current !== 'pending') {
          args.setPStatus('pending');
        } else {
          await args.reloadReflections();
        }
      },
    });
  };

  const handleApplyProposal = (id: string) =>
    proposalMutation.run(id, () => api.applyReflection(id), {
      errorFallback: 'Failed to apply reflection proposal',
      onSuccess: () => args.reloadReflections(),
    });

  const handleRejectProposal = (id: string, archiveSources = false) =>
    proposalMutation.run(id, () => api.rejectReflection(id, archiveSources), {
      errorFallback: 'Failed to reject reflection proposal',
      onSuccess: () => args.reloadReflections(),
    });

  return {
    scanning: scanMutation.busy,
    abortingLease: abortMutation.busy,
    busyProposalIds: proposalMutation.busyIds,
    handleAbortDreamLease,
    handleRunScan,
    handleApplyProposal,
    handleRejectProposal,
  };
}

export function useReflectionsState(active: boolean, refreshTick: number, scopeGen = 0) {
  const [pStatus, setPStatusState] = useState<ProposalStatusFilter>('pending');
  const [scanMsg, setScanMsg] = useState<string | null>(null);
  const pStatusRef = useRef<ProposalStatusFilter>('pending');
  const filterGenRef = useRef(0);
  const actionError = useScopedErrorChannel(scopeGen);

  const setPStatus = (next: ProposalStatusFilter) => {
    filterGenRef.current += 1;
    pStatusRef.current = next;
    setPStatusState(next);
  };

  const query = useScopedQuery<ReflectionsPayload>({
    active,
    scopeGen,
    refreshTick,
    queryKey: pStatus,
    initialData: EMPTY_REFLECTIONS,
    errorFallback: 'Failed to load reflection proposals',
    onScopeReset: () => {
      filterGenRef.current += 1;
      pStatusRef.current = 'pending';
      setPStatusState('pending');
      setScanMsg(null);
    },
    load: () => fetchReflectionsPayload(pStatus),
  });

  const actions = useReflectionActions({
    scopeGen,
    filterGenRef,
    pStatusRef,
    setPStatus,
    setScanMsg,
    errorChannel: actionError,
    reloadReflections: query.reload,
  });

  return {
    proposals: query.data.proposals,
    loaded: query.loaded,
    pStatus: query.scopeStale ? 'pending' : pStatus,
    setPStatus,
    dreamStatus: query.data.dreamStatus,
    error: actionError.error ?? query.error,
    dismissError: () => {
      if (actionError.error !== null) actionError.dismiss();
      else query.dismissError();
    },
    retry: query.retry,
    scanMsg: query.scopeStale ? null : scanMsg,
    ...actions,
  };
}
