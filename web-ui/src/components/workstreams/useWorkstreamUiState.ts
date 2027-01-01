import { useState } from 'react';
import { api, formatApiError, getActiveSpace } from '../../lib/api';
import { useDraftSaveGuard, type DraftSaveTicket } from '../../lib/useDraftSaveGuard';
import { useLatestRequest } from '../../lib/useLatestRequest';
import type { TodoSortMode } from '../../lib/todoSort';
import type { ArtifactHeadPreview } from '../../types';
import type { TodoModalMode } from '../TodoDetailModal';
import type { WorkstreamGuards } from './useWorkstreamData';
import type { TimelineFilter } from './workstreamModel';

export interface ActiveArtifactState {
  uri: string | null;
  version: string;
  preview: ArtifactHeadPreview | null;
  loading?: boolean;
  error?: string | null;
}

const EMPTY_ARTIFACT: ActiveArtifactState = {
  uri: null,
  version: '',
  preview: null,
  loading: false,
  error: null,
};

function useArtifactPreviewState(guards: WorkstreamGuards) {
  const artifactReq = useLatestRequest();
  const [artifactState, setArtifactState] = useState<ActiveArtifactState>(EMPTY_ARTIFACT);

  const toggleArtifactPreview = async (uri: string, version: string) => {
    if (artifactState.uri === uri && artifactState.version === version && !artifactState.error) {
      artifactReq.invalidate();
      setArtifactState(EMPTY_ARTIFACT);
      return;
    }
    const navGen = guards.navGenRef.current;
    const originSpace = getActiveSpace();
    const ticket = artifactReq.begin();
    setArtifactState({ uri, version, preview: null, loading: true, error: null });
    try {
      const res = await api.previewDataArtifact(uri, version, 200);
      if (!artifactReq.isCurrent(ticket) || getActiveSpace() !== originSpace) return;
      guards.runIfNav(navGen, () => {
        setArtifactState({ uri, version, preview: res, loading: false, error: null });
      });
    } catch (err) {
      if (!artifactReq.isCurrent(ticket) || getActiveSpace() !== originSpace) return;
      guards.runIfNav(navGen, () => {
        setArtifactState({
          uri, version, preview: null, loading: false,
          error: formatApiError(err, 'Failed to preview artifact'),
        });
      });
    }
  };

  const resetArtifactPreview = () => {
    artifactReq.invalidate();
    setArtifactState(EMPTY_ARTIFACT);
  };

  return { artifactState, toggleArtifactPreview, resetArtifactPreview };
}

export function useWorkstreamOverviewUi(guards: WorkstreamGuards) {
  const [cautionsOpen, setCautionsOpen] = useState(false);
  const [newCaution, setNewCautionState] = useState('');
  const cautionDraft = useDraftSaveGuard();
  const { artifactState, toggleArtifactPreview, resetArtifactPreview } = useArtifactPreviewState(guards);
  const [confirmMarkDone, setConfirmMarkDone] = useState(false);
  const [showFullDoc, setShowFullDoc] = useState(false);
  const [expandedIds, setExpandedIds] = useState<Record<string, boolean>>({});
  const [tlFilter, setTlFilter] = useState<TimelineFilter>('all');
  const [tlSort, setTlSort] = useState<'desc' | 'asc'>('desc');
  const [selectedWsViewUri, setSelectedWsViewUri] = useState<string | null>(null);

  const setNewCaution = (next: string) => {
    cautionDraft.markDirty();
    setNewCautionState(next);
  };

  const clearNewCautionIfUnchanged = (ticket: DraftSaveTicket) => {
    if (!cautionDraft.isSessionCurrent(ticket) || cautionDraft.hasNewerEdits(ticket)) return;
    cautionDraft.markDirty();
    setNewCautionState('');
  };

  const toggleExpand = (id: string) =>
    setExpandedIds((prev) => ({ ...prev, [id]: !prev[id] }));

  const resetOverviewUi = () => {
    resetArtifactPreview();
    cautionDraft.resetSession();
    setSelectedWsViewUri(null);
    setShowFullDoc(false);
    setExpandedIds({});
    setCautionsOpen(false);
    setNewCautionState('');
    setConfirmMarkDone(false);
  };

  return {
    cautionsOpen, setCautionsOpen, newCaution, setNewCaution,
    beginCautionSave: cautionDraft.beginSave, clearNewCautionIfUnchanged,
    confirmMarkDone, setConfirmMarkDone, showFullDoc, setShowFullDoc,
    expandedIds, toggleExpand, tlFilter, setTlFilter, tlSort, setTlSort,
    selectedWsViewUri, setSelectedWsViewUri, artifactState,
    toggleArtifactPreview, resetOverviewUi,
  };
}

export function useWorkstreamTodosUi() {
  const [wsTodoFilter, setWsTodoFilter] = useState<'open' | 'blocked' | 'done' | 'all'>('open');
  const [wsTodoSort, setWsTodoSort] = useState<TodoSortMode>('recent');
  const [wsTodoSearch, setWsTodoSearch] = useState('');
  const [modalTodo, setModalTodo] = useState<{ id: string; mode: TodoModalMode } | null>(null);

  const resetTodosUi = () => {
    setWsTodoFilter('open');
    setWsTodoSearch('');
    setModalTodo(null);
  };

  return {
    wsTodoFilter, setWsTodoFilter, wsTodoSort, setWsTodoSort, wsTodoSearch, setWsTodoSearch,
    modalTodo, setModalTodo, resetTodosUi,
  };
}
