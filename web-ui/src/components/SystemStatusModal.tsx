import { useEffect } from 'react';
import { Cpu, X } from 'lucide-react';
import type { SpaceSummary, StatusResponse } from '../types';
import {
  ControlPlaneSyncSection,
  DataPlaneSection,
  DoctorVerifierSection,
  HydrationCacheSection,
  IsolatedSpacesSection,
  ReplicaIdentitySection,
} from './modals/SystemStatusSections';
import { useSystemStatusActions } from './modals/useSystemStatusActions';

interface SystemStatusModalProps {
  open: boolean;
  activeSpace?: string;
  status: StatusResponse | null;
  sseConnected: boolean;
  spaces?: SpaceSummary[];
  onSelectSpace?: (space: string) => void;
  onClose: () => void;
}

export function SystemStatusModal({
  open,
  activeSpace: activeSpaceProp,
  status,
  sseConnected,
  spaces,
  onSelectSpace,
  onClose,
}: SystemStatusModalProps) {
  const activeSpace = activeSpaceProp ?? status?.space ?? 'default';
  const actionsDisabled = status === null || Boolean(status.space && status.space !== activeSpace);
  const state = useSystemStatusActions(open, activeSpace);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing) return;
      if (e.key === 'Escape') {
        onClose();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [open, onClose]);

  if (!open) return null;

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Replica Identity and System Health"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/35 p-4"
      onClick={onClose}
    >
      <div
        className="w-full max-w-lg max-h-[90vh] overflow-y-auto space-y-4 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5 shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-2">
            <Cpu className="h-4 w-4 text-indigo-500" />
            <h3 className="text-sm font-semibold">Replica Identity &amp; System Health</h3>
          </div>
          <button
            type="button"
            aria-label="Close system health dialog"
            onClick={onClose}
            className="rounded p-1 hover:bg-[var(--bg-subtle)]"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {actionsDisabled && (
          <div
            role="status"
            className="rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-[11px] text-amber-800 dark:text-amber-200"
          >
            Syncing space <span className="font-mono-code font-semibold">{activeSpace}</span>…
            System actions will unlock once status finishes loading.
          </div>
        )}

        <ReplicaIdentitySection
          activeSpace={activeSpace}
          status={status}
          sseConnected={sseConnected}
        />

        {spaces && spaces.length > 1 && (
          <IsolatedSpacesSection
            spaces={spaces}
            activeSpace={activeSpace}
            onSelectSpace={onSelectSpace}
          />
        )}

        <ControlPlaneSyncSection
          sync={state.sync}
          syncLoadState={state.syncLoadState}
          syncLoadErr={state.syncLoadErr}
          syncing={state.syncing}
          disabled={actionsDisabled}
          syncNotice={state.syncNotice}
          syncErr={state.syncErr}
          onSyncNow={() => void state.handleSyncNow()}
        />

        {(state.dataPlane || state.dpErr || state.dpLoadErr) && (
          <DataPlaneSection
            dataPlane={state.dataPlane}
            dpSyncing={state.dpSyncing}
            disabled={actionsDisabled}
            dpNotice={state.dpNotice}
            dpErr={state.dpErr || state.dpLoadErr}
            onSyncDataPlane={() => void state.handleDataPlaneSync()}
            onRetryLoad={state.dpLoadErr ? state.retryLoadReports : undefined}
          />
        )}

        {(state.cache || state.cacheErr || state.cacheLoadErr) && (
          <HydrationCacheSection
            cache={state.cache}
            pruning={state.pruning}
            disabled={actionsDisabled}
            cacheNotice={state.cacheNotice}
            cacheErr={state.cacheErr || state.cacheLoadErr}
            onPruneCache={() => void state.handlePruneCache()}
            onRetryLoad={state.cacheLoadErr ? state.retryLoadReports : undefined}
          />
        )}

        <DoctorVerifierSection
          doctor={state.doctor}
          doctorErr={state.doctorErr}
          running={state.running}
          disabled={actionsDisabled}
          onRunDoctor={() => void state.runDoctor()}
        />
      </div>
    </div>
  );
}
