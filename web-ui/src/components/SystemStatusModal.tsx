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
  const actionsDisabled = Boolean(status?.space && status.space !== activeSpace);
  const state = useSystemStatusActions(open, activeSpace);

  if (!open) return null;

  return (
    <div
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
          <button onClick={onClose} className="rounded p-1 hover:bg-[var(--bg-subtle)]">
            <X className="h-4 w-4" />
          </button>
        </div>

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
          syncing={state.syncing}
          disabled={actionsDisabled}
          syncNotice={state.syncNotice}
          syncErr={state.syncErr}
          onSyncNow={() => void state.handleSyncNow()}
        />

        {state.dataPlane && (
          <DataPlaneSection
            dataPlane={state.dataPlane}
            dpSyncing={state.dpSyncing}
            disabled={actionsDisabled}
            dpNotice={state.dpNotice}
            dpErr={state.dpErr}
            onSyncDataPlane={() => void state.handleDataPlaneSync()}
          />
        )}

        {state.cache && (
          <HydrationCacheSection
            cache={state.cache}
            pruning={state.pruning}
            disabled={actionsDisabled}
            cacheNotice={state.cacheNotice}
            onPruneCache={() => void state.handlePruneCache()}
          />
        )}

        <DoctorVerifierSection
          doctor={state.doctor}
          running={state.running}
          disabled={actionsDisabled}
          onRunDoctor={() => void state.runDoctor()}
        />
      </div>
    </div>
  );
}
