import { useEffect, useRef, useState } from 'react';
import { api, getActiveSpace } from '../../lib/api';
import { useDraftSaveGuard } from '../../lib/useDraftSaveGuard';
import { useLatestRequest } from '../../lib/useLatestRequest';
import type { LearningRecord } from '../../types';

export interface PromoteDraft {
  key: string;
  title: string;
  description: string;
  body: string;
}

const EMPTY_PROMOTE_DRAFT: PromoteDraft = { key: '', title: '', description: '', body: '' };

function buildPromoteDraft(item: LearningRecord): PromoteDraft {
  return {
    key:
      item.suggested_targets[0] ||
      item.pattern_key ||
      `workspace.${item.source_slug || 'promoted'}`,
    title: item.summary.slice(0, 90) || item.external_dl_id || 'Promoted Learning',
    description: item.summary || item.why_reusable,
    body: [
      item.summary ? `## Summary\n${item.summary}` : '',
      item.details ? `## Details\n${item.details}` : '',
      item.why_reusable ? `## Why Reusable\n${item.why_reusable}` : '',
    ]
      .filter(Boolean)
      .join('\n\n'),
  };
}

function usePromoteModal(reloadLearnings: () => Promise<void>) {
  const [promoteItem, setPromoteItem] = useState<LearningRecord | null>(null);
  const [draft, setDraft] = useState<PromoteDraft>(EMPTY_PROMOTE_DRAFT);
  const [promoting, setPromoting] = useState(false);
  const draftGuard = useDraftSaveGuard();

  const openPromote = (item: LearningRecord) => {
    draftGuard.resetSession();
    setPromoting(false);
    setPromoteItem(item);
    setDraft(buildPromoteDraft(item));
  };

  const closePromote = () => {
    draftGuard.resetSession();
    setPromoting(false);
    setPromoteItem(null);
  };

  const patchPromoteDraft = (patch: Partial<PromoteDraft>) => {
    draftGuard.markDirty();
    setDraft((prev) => ({ ...prev, ...patch }));
  };

  const handlePromote = async () => {
    if (!promoteItem || !draft.key.trim()) return;
    const originSpace = getActiveSpace();
    const ticket = draftGuard.beginSave();
    const targetItem = promoteItem;
    setPromoting(true);
    try {
      await api.upsertMemory(
        draft.key.trim(),
        {
          title: draft.title.trim(),
          description: draft.description.trim(),
          body: draft.body.trim(),
          source_learning_ids: [targetItem.external_dl_id || targetItem.id],
          promote_learning_ids: [targetItem.id],
        },
        originSpace
      );
      if (getActiveSpace() === originSpace) {
        if (draftGuard.isSessionCurrent(ticket) && !draftGuard.hasNewerEdits(ticket)) {
          setPromoteItem(null);
        }
        await reloadLearnings();
      }
    } finally {
      if (getActiveSpace() === originSpace && draftGuard.isSessionCurrent(ticket)) {
        setPromoting(false);
      }
    }
  };

  return { promoteItem, draft, promoting, openPromote, closePromote, patchPromoteDraft, handlePromote };
}

function useLearningSelection(learnings: LearningRecord[], reloadLearnings: () => Promise<void>) {
  const [selectedLearningIds, setSelectedLearningIds] = useState<string[]>([]);
  const [archivingBatch, setArchivingBatch] = useState(false);

  const archivableOnPage = learnings.filter((l) => l.status !== 'archived');
  const allPageSelected =
    archivableOnPage.length > 0 &&
    archivableOnPage.every((l) => selectedLearningIds.includes(l.id));

  const toggleLearningSelection = (id: string) => {
    setSelectedLearningIds((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]
    );
  };

  const toggleSelectPageLearnings = () => {
    setSelectedLearningIds(allPageSelected ? [] : archivableOnPage.map((l) => l.id));
  };

  const removeSelectedId = (id: string) => {
    setSelectedLearningIds((prev) => prev.filter((x) => x !== id));
  };

  const handleBatchArchiveSelected = async () => {
    const originSpace = getActiveSpace();
    const requestedIds = [...selectedLearningIds];
    setArchivingBatch(true);
    try {
      const res = await api.archiveLearningsBatch({ ids: requestedIds });
      if (getActiveSpace() !== originSpace) return;
      const archivedSet = new Set(res.archived_ids ?? requestedIds);
      setSelectedLearningIds((prev) => prev.filter((id) => !archivedSet.has(id)));
      await reloadLearnings();
    } finally {
      if (getActiveSpace() === originSpace) {
        setArchivingBatch(false);
      }
    }
  };

  return {
    selectedLearningIds, archivingBatch, archivableOnPage, allPageSelected,
    toggleLearningSelection, toggleSelectPageLearnings, removeSelectedId, handleBatchArchiveSelected,
  };
}

export function useLearningsState(active: boolean, refreshTick: number) {
  const [learnings, setLearnings] = useState<LearningRecord[]>([]);
  const [learningsTotal, setLearningsTotal] = useState(0);
  const [statusCounts, setStatusCounts] = useState<Record<string, number>>({});
  const [lQuery, setLQueryState] = useState('');
  const [lStatus, setLStatusState] = useState('all');
  const [lPage, setLPageState] = useState(0);
  const [expandedLearning, setExpandedLearning] = useState<string | null>(null);
  const listGuard = useLatestRequest();
  const queryRef = useRef('');
  const statusRef = useRef('all');
  const pageRef = useRef(0);

  const setLQuery = (next: string) => {
    queryRef.current = next;
    setLQueryState(next);
  };
  const setLStatus = (next: string) => {
    statusRef.current = next;
    setLStatusState(next);
  };
  const setLPage = (next: number) => {
    pageRef.current = next;
    setLPageState(next);
  };

  const loadLearnings = async () => {
    const originSpace = getActiveSpace();
    const ticket = listGuard.begin();
    const res = await api.listLearnings({
      q: queryRef.current,
      status: statusRef.current,
      limit: 30,
      offset: pageRef.current * 30,
    });
    if (!listGuard.isCurrent(ticket) || getActiveSpace() !== originSpace) return;
    setLearnings(res.learnings);
    setLearningsTotal(res.total);
    setStatusCounts(res.status_counts);
  };

  useEffect(() => {
    if (active) void loadLearnings();
  }, [active, lQuery, lStatus, lPage, refreshTick]);

  const promote = usePromoteModal(loadLearnings);
  const selection = useLearningSelection(learnings, loadLearnings);

  const handleSetLearningStatus = async (item: LearningRecord, status: string) => {
    const originSpace = getActiveSpace();
    await api.updateLearningStatus(item.id, status, item.promoted_memory_ids);
    if (getActiveSpace() !== originSpace) return;
    selection.removeSelectedId(item.id);
    await loadLearnings();
  };

  const totalLearningsAll = Object.values(statusCounts).reduce((a, b) => a + b, 0);

  return {
    learnings, learningsTotal, statusCounts, totalLearningsAll, lQuery, setLQuery,
    lStatus, setLStatus, lPage, setLPage, expandedLearning, setExpandedLearning,
    handleSetLearningStatus, promote, selection,
  };
}
