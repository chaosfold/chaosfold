import { useRef, useState } from 'react';
import { api, getActiveSpace } from '../../lib/api';
import { useDraftSaveGuard, type DraftSaveTicket } from '../../lib/useDraftSaveGuard';
import { useLatestRequest } from '../../lib/useLatestRequest';
import type { TodoSortMode } from '../../lib/todoSort';
import type { ArtifactHeadPreview, TodoAttachment } from '../../types';
import type { TodoModalMode } from '../TodoDetailModal';
import type { WorkstreamGuards } from './useWorkstreamData';
import type { TimelineFilter } from './workstreamModel';

export interface ActiveArtifactState {
  uri: string | null;
  version: string;
  preview: ArtifactHeadPreview | null;
}

const EMPTY_ARTIFACT: ActiveArtifactState = { uri: null, version: '', preview: null };

export function useWorkstreamOverviewUi(guards: WorkstreamGuards) {
  const [cautionsOpen, setCautionsOpen] = useState(false);
  const [newCaution, setNewCautionState] = useState('');
  const cautionDraft = useDraftSaveGuard();
  const artifactReq = useLatestRequest();
  const [confirmMarkDone, setConfirmMarkDone] = useState(false);
  const [showFullDoc, setShowFullDoc] = useState(false);
  const [expandedIds, setExpandedIds] = useState<Record<string, boolean>>({});
  const [tlFilter, setTlFilter] = useState<TimelineFilter>('all');
  const [tlSort, setTlSort] = useState<'desc' | 'asc'>('desc');
  const [selectedWsViewUri, setSelectedWsViewUri] = useState<string | null>(null);
  const [artifactState, setArtifactState] = useState<ActiveArtifactState>(EMPTY_ARTIFACT);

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

  const toggleArtifactPreview = async (uri: string, version: string) => {
    if (artifactState.uri === uri && artifactState.version === version) {
      artifactReq.invalidate();
      setArtifactState(EMPTY_ARTIFACT);
      return;
    }
    const navGen = guards.navGenRef.current;
    await artifactReq.runLatest(
      () => api.previewDataArtifact(uri, version, 200),
      (res) => {
        guards.runIfNav(navGen, () => {
          setArtifactState({ uri, version, preview: res });
        });
      }
    );
  };

  const resetOverviewUi = () => {
    artifactReq.invalidate();
    cautionDraft.resetSession();
    setArtifactState(EMPTY_ARTIFACT);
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
  const [quickTodo, setQuickTodoState] = useState('');
  const [quickTodoAttachments, setQuickTodoAttachmentsState] = useState<TodoAttachment[]>([]);
  const [quickTodoErr, setQuickTodoErr] = useState<string | null>(null);
  const [wsTodoFilter, setWsTodoFilter] = useState<'open' | 'blocked' | 'done' | 'all'>('open');
  const [wsTodoSort, setWsTodoSort] = useState<TodoSortMode>('recent');
  const [wsTodoSearch, setWsTodoSearch] = useState('');
  const [modalTodo, setModalTodo] = useState<{ id: string; mode: TodoModalMode } | null>(null);
  const quickTodoDraftGenRef = useRef(0);

  const setQuickTodo = (next: string) => {
    quickTodoDraftGenRef.current += 1;
    setQuickTodoState(next);
  };

  const setQuickTodoAttachments = (
    next: TodoAttachment[] | ((prev: TodoAttachment[]) => TodoAttachment[])
  ) => {
    quickTodoDraftGenRef.current += 1;
    setQuickTodoAttachmentsState(next);
  };

  const appendAttachments = (added: TodoAttachment[]) => {
    quickTodoDraftGenRef.current += 1;
    setQuickTodoAttachmentsState((prev) => {
      const seen = new Set(prev.map((a) => a.blob_file));
      return [...prev, ...added.filter((a) => !seen.has(a.blob_file))];
    });
  };

  const clearQuickTodo = (expectedDraftGen?: number) => {
    if (expectedDraftGen !== undefined && quickTodoDraftGenRef.current !== expectedDraftGen) {
      return;
    }
    quickTodoDraftGenRef.current += 1;
    setQuickTodoState('');
    setQuickTodoAttachmentsState([]);
    setQuickTodoErr(null);
  };

  const resetTodosUi = () => {
    quickTodoDraftGenRef.current += 1;
    setQuickTodoState('');
    setQuickTodoAttachmentsState([]);
    setQuickTodoErr(null);
    setWsTodoFilter('open');
    setWsTodoSearch('');
    setModalTodo(null);
  };

  return {
    quickTodo, setQuickTodo, quickTodoAttachments, setQuickTodoAttachments,
    quickTodoErr, setQuickTodoErr, quickTodoDraftGenRef, wsTodoFilter, setWsTodoFilter,
    wsTodoSort, setWsTodoSort, wsTodoSearch, setWsTodoSearch,
    modalTodo, setModalTodo, appendAttachments, clearQuickTodo, resetTodosUi,
  };
}

export function useCreateWorkstreamModal(
  loadList: () => Promise<void>,
  onCreated: (slug: string) => void
) {
  const [open, setOpenState] = useState(false);
  const [slug, setSlugState] = useState('');
  const [title, setTitleState] = useState('');
  const [goal, setGoalState] = useState('');
  const draft = useDraftSaveGuard();

  const setOpen = (next: boolean) => {
    draft.resetSession();
    setOpenState(next);
  };
  const setSlug = (next: string) => {
    draft.markDirty();
    setSlugState(next);
  };
  const setTitle = (next: string) => {
    draft.markDirty();
    setTitleState(next);
  };
  const setGoal = (next: string) => {
    draft.markDirty();
    setGoalState(next);
  };

  const handleCreate = async () => {
    const trimmedSlug = slug.trim();
    if (!trimmedSlug) return;
    const trimmedTitle = title.trim() || trimmedSlug;
    const trimmedGoal = goal.trim();
    const originSpace = getActiveSpace();
    const ticket = draft.beginSave();
    await api.manageWorkstream({
      action: 'create',
      slug: trimmedSlug,
      title: trimmedTitle,
      goal: trimmedGoal,
      current_state: `# ${trimmedTitle}\n\n${trimmedGoal}`,
    });
    const stillActive = () =>
      draft.isSessionCurrent(ticket) &&
      !draft.hasNewerEdits(ticket) &&
      getActiveSpace() === originSpace;
    if (!stillActive()) return;
    setOpenState(false);
    setSlugState('');
    setTitleState('');
    setGoalState('');
    await loadList();
    if (!stillActive()) return;
    onCreated(trimmedSlug);
  };

  return { open, setOpen, slug, setSlug, title, setTitle, goal, setGoal, handleCreate };
}
