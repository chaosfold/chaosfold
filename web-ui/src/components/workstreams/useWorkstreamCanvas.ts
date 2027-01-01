import { useEffect, useRef, useState, type Dispatch, type MutableRefObject, type SetStateAction } from 'react';
import {
  api,
  extractConflictActualRevision,
  formatApiError,
  getActiveSpace,
  isRevisionConflictError,
} from '../../lib/api';
import {
  useConflictRevisionTracker,
  type ConflictRevisionTracker,
} from '../../lib/useConflictRevisionTracker';
import type {
  AssetRecord,
  CanvasCard,
  CanvasEdge,
  CanvasLayout,
  GraphOverviewNode,
  Workstream,
  WorkstreamRefMeta,
} from '../../types';
import { buildAutoSeedLayout, hasSavedCanvasLayout, matchAutoSeedMemories } from './canvasLayout';

export interface CanvasSyncRefs {
  dirtyRef: MutableRefObject<boolean>;
  editGenRef: MutableRefObject<number>;
  loadedRevRef: MutableRefObject<string>;
  loadedWsIdRef: MutableRefObject<string | null>;
  forceReloadRef: MutableRefObject<boolean>;
}

interface CanvasLayoutSetters {
  setCards: Dispatch<SetStateAction<CanvasCard[]>>;
  setEdges: Dispatch<SetStateAction<CanvasEdge[]>>;
  setPan: Dispatch<SetStateAction<{ x: number; y: number }>>;
  setZoom: Dispatch<SetStateAction<number>>;
  setDirty: Dispatch<SetStateAction<boolean>>;
  setSaveError: Dispatch<SetStateAction<string | null>>;
  setAllMemories: Dispatch<SetStateAction<GraphOverviewNode[]>>;
  setSelectedCardId: Dispatch<SetStateAction<string | null>>;
  setConnectFrom: Dispatch<SetStateAction<string | null>>;
  onSyncedRevision?: (rev: string, sameWorkstream: boolean) => void;
}

function applySyncedCanvasLayout(
  workstream: Workstream,
  layout: { cards: CanvasCard[]; edges: CanvasEdge[]; viewport?: { x?: number; y?: number; zoom?: number } },
  refs: CanvasSyncRefs,
  setters: CanvasLayoutSetters
) {
  const validIds = new Set(layout.cards.map((c) => c.id));
  setters.setCards(layout.cards);
  setters.setEdges(layout.edges);
  if (layout.viewport) {
    setters.setPan({ x: layout.viewport.x ?? 0, y: layout.viewport.y ?? 0 });
    setters.setZoom(layout.viewport.zoom ?? 0.92);
  }
  setters.setSelectedCardId((prev) => (prev && validIds.has(prev) ? prev : null));
  setters.setConnectFrom(null);
  const sameWs = refs.loadedWsIdRef.current === workstream.id;
  refs.loadedWsIdRef.current = workstream.id;
  refs.loadedRevRef.current = workstream.revision;
  refs.forceReloadRef.current = false;
  refs.dirtyRef.current = false;
  setters.setDirty(false);
  setters.onSyncedRevision?.(workstream.revision, sameWs);
}

// Initialize from saved canvas_layout or auto-seed; revalidate clean canvases when revision changes,
// while preserving unsaved local drafts across background SSE updates on the same workstream.
export function useCanvasLayoutSync(
  workstream: Workstream,
  refsPreview: WorkstreamRefMeta[],
  refs: CanvasSyncRefs,
  setters: CanvasLayoutSetters,
  reloadNonce = 0,
  scopeGen = 0
) {
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;

  useEffect(() => {
    const sameWs = refs.loadedWsIdRef.current === workstream.id;
    const forcedReload = refs.forceReloadRef.current;
    if (sameWs && refs.dirtyRef.current && !forcedReload) return;
    const initEditGen = refs.editGenRef.current;
    const originSpace = getActiveSpace();
    const originScopeGen = scopeGen;
    setters.setSaveError(null);
    let active = true;
    const init = async () => {
      const saved = workstream.canvas_layout;
      if (hasSavedCanvasLayout(saved)) {
        applySyncedCanvasLayout(
          workstream,
          { cards: saved.cards, edges: saved.edges ?? [], viewport: saved.viewport },
          refs,
          setters
        );
        return;
      }
      let matched: GraphOverviewNode[] = [];
      try {
        const g = await api.graphOverview();
        if (
          !active ||
          getActiveSpace() !== originSpace ||
          scopeGenRef.current !== originScopeGen ||
          refs.editGenRef.current !== initEditGen
        ) {
          return;
        }
        setters.setAllMemories(g.nodes);
        matched = matchAutoSeedMemories(workstream, g.nodes);
      } catch {
        // fallback gracefully
      }
      if (
        !active ||
        getActiveSpace() !== originSpace ||
        scopeGenRef.current !== originScopeGen ||
        refs.editGenRef.current !== initEditGen
      ) {
        return;
      }
      if (!forcedReload && refs.dirtyRef.current) return;
      const seeded = buildAutoSeedLayout(workstream, refsPreview, matched);
      applySyncedCanvasLayout(workstream, seeded, refs, setters);
    };
    void init();
    return () => {
      active = false;
    };
  }, [workstream.id, workstream.revision, reloadNonce, scopeGen]);
}

const CANVAS_CONFLICT_MSG =
  'Canvas was updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your canvas.';

export type CanvasReloadResult = boolean | null | void | { detail?: { revision: string } | null };

function extractReloadedCanvasRevision(res: CanvasReloadResult): string | null {
  if (res && typeof res === 'object' && res.detail && typeof res.detail.revision === 'string') {
    return res.detail.revision || null;
  }
  return null;
}

async function resolveCanvasConflictReload(args: {
  err: unknown;
  expectedRev: string;
  saveWsId: string;
  refs: CanvasSyncRefs;
  tracker: ConflictRevisionTracker<void>;
  latestRevRef: MutableRefObject<string>;
  reloadingRef: MutableRefObject<boolean>;
  mountedRef: MutableRefObject<boolean>;
  onReloadLatest?: () => Promise<CanvasReloadResult> | CanvasReloadResult;
  setSaveConflict: (v: string | null) => void;
  setSaveError: (v: string | null) => void;
  setReloadingConflict: (v: boolean) => void;
}) {
  const actual = extractConflictActualRevision(args.err, (cur) => cur.id === args.saveWsId);
  const authoritative = args.tracker.recordConflict({
    rejectedExpected: args.expectedRev,
    explicitRev: actual,
    observedPropRev: args.latestRevRef.current,
  });
  args.setSaveConflict(CANVAS_CONFLICT_MSG);
  if (!args.onReloadLatest) return;
  const authGen = args.tracker.captureAuthorityGen();
  const needsWait = !authoritative;
  if (needsWait) {
    args.reloadingRef.current = true;
    args.setReloadingConflict(true);
  }
  try {
    const res = await args.onReloadLatest();
    if (!args.mountedRef.current || args.refs.loadedWsIdRef.current !== args.saveWsId) return;
    const reloadedRev =
      extractReloadedCanvasRevision(res) ?? (res === true ? args.latestRevRef.current : null);
    args.tracker.acceptFetchedCandidate(reloadedRev, undefined, authGen);
  } catch (reloadErr) {
    if (!args.mountedRef.current || args.refs.loadedWsIdRef.current !== args.saveWsId) return;
    if (!authoritative) {
      args.setSaveError(
        `Conflict detected, and reloading latest canvas failed: ${formatApiError(reloadErr, 'Unknown error')}`
      );
    }
  } finally {
    if (needsWait) {
      args.reloadingRef.current = false;
      if (args.mountedRef.current) args.setReloadingConflict(false);
    }
  }
}

async function runCanvasSaveAttempt(args: {
  saveWsId: string;
  forceOverwrite: boolean;
  getLayout: () => CanvasLayout;
  onSaveLayout: (layout: CanvasLayout, expectedRevision?: string) => Promise<string | void>;
  onReloadLatest?: () => Promise<CanvasReloadResult> | CanvasReloadResult;
  refs: CanvasSyncRefs;
  tracker: ConflictRevisionTracker<void>;
  latestRevRef: MutableRefObject<string>;
  savingRef: MutableRefObject<boolean>;
  reloadingRef: MutableRefObject<boolean>;
  toastTimerRef: MutableRefObject<ReturnType<typeof setTimeout> | null>;
  mountedRef: MutableRefObject<boolean>;
  setDirty: Dispatch<SetStateAction<boolean>>;
  setSaving: (v: boolean) => void;
  setSavedToast: (v: boolean) => void;
  setSaveError: (v: string | null) => void;
  setSaveConflict: (v: string | null) => void;
  setReloadingConflict: (v: boolean) => void;
  hasActiveConflict: boolean;
  clearConflict: (force?: boolean) => void;
}) {
  if (args.savingRef.current || args.reloadingRef.current) return;
  if (!args.forceOverwrite && args.hasActiveConflict) return;
  const overwriteRev = args.forceOverwrite ? args.tracker.resolveOverwriteRevision() : null;
  if (args.forceOverwrite && !overwriteRev) return;
  const expectedRev = args.forceOverwrite ? overwriteRev! : args.refs.loadedRevRef.current;
  args.tracker.beginSaveAttempt(args.latestRevRef.current);
  args.savingRef.current = true;
  const saveEditGen = args.refs.editGenRef.current;
  args.setSaving(true);
  args.setSaveError(null);
  args.clearConflict();
  try {
    const nextRev = await args.onSaveLayout(args.getLayout(), expectedRev);
    if (!args.mountedRef.current || args.refs.loadedWsIdRef.current !== args.saveWsId) return;
    if (nextRev) {
      args.tracker.advanceBase(nextRev);
      args.refs.loadedRevRef.current = nextRev;
    }
    args.clearConflict();
    if (args.refs.editGenRef.current === saveEditGen) {
      args.refs.dirtyRef.current = false;
      args.setDirty(false);
    }
    args.setSavedToast(true);
    if (args.toastTimerRef.current) clearTimeout(args.toastTimerRef.current);
    args.toastTimerRef.current = setTimeout(() => {
      args.toastTimerRef.current = null;
      if (args.mountedRef.current) args.setSavedToast(false);
    }, 2000);
  } catch (err) {
    if (!args.mountedRef.current || args.refs.loadedWsIdRef.current !== args.saveWsId) return;
    if (isRevisionConflictError(err)) {
      await resolveCanvasConflictReload({
        err, expectedRev, saveWsId: args.saveWsId, refs: args.refs, tracker: args.tracker,
        latestRevRef: args.latestRevRef, reloadingRef: args.reloadingRef, mountedRef: args.mountedRef,
        onReloadLatest: args.onReloadLatest, setSaveConflict: args.setSaveConflict,
        setSaveError: args.setSaveError, setReloadingConflict: args.setReloadingConflict,
      });
    } else {
      args.clearConflict();
      args.setSaveError(formatApiError(err, 'Failed to save canvas'));
    }
  } finally {
    args.savingRef.current = false;
    if (args.mountedRef.current) args.setSaving(false);
  }
}

function resolveCanvasReloadedRev(
  applied: CanvasReloadResult,
  latestRev: string,
  tracker: ConflictRevisionTracker<void>
): string | null {
  if (applied === false || applied === null) return null;
  if (applied && typeof applied === 'object' && 'detail' in applied) {
    const rev = extractReloadedCanvasRevision(applied);
    return tracker.isFreshCandidate(rev) ? rev : null;
  }
  return tracker.isFreshCandidate(latestRev) ? latestRev : null;
}

async function runCanvasReloadLatest(args: {
  workstreamId: string;
  refs: CanvasSyncRefs;
  tracker: ConflictRevisionTracker<void>;
  latestRevRef: MutableRefObject<string>;
  savingRef: MutableRefObject<boolean>;
  reloadingRef: MutableRefObject<boolean>;
  mountedRef: MutableRefObject<boolean>;
  onReloadLatest?: () => Promise<CanvasReloadResult> | CanvasReloadResult;
  clearConflict: (force?: boolean) => void;
  setReloadingConflict: (v: boolean) => void;
  setSaveError: (v: string | null) => void;
  bumpReloadNonce: () => void;
}) {
  if (args.reloadingRef.current || args.savingRef.current) return;
  args.reloadingRef.current = true;
  const authGen = args.tracker.captureAuthorityGen();
  const startEditGen = args.refs.editGenRef.current;
  args.setReloadingConflict(true);
  args.setSaveError(null);
  try {
    const applied = await args.onReloadLatest?.();
    if (!args.mountedRef.current || args.refs.loadedWsIdRef.current !== args.workstreamId) return;
    if (applied === false || applied === null) {
      args.setSaveError('Reload was superseded by a live refresh; click Reload Latest again.');
      return;
    }
    const confirmedRev = resolveCanvasReloadedRev(applied, args.latestRevRef.current, args.tracker);
    if (!confirmedRev || args.tracker.captureAuthorityGen() !== authGen) {
      args.setSaveError('Latest canvas revision is not yet available; click Reload Latest again.');
      return;
    }
    if (args.refs.editGenRef.current !== startEditGen) {
      args.tracker.acceptFetchedCandidate(confirmedRev, undefined, authGen);
      return;
    }
    args.clearConflict(true);
    args.refs.forceReloadRef.current = true;
    args.bumpReloadNonce();
  } catch (err) {
    if (args.mountedRef.current && args.refs.loadedWsIdRef.current === args.workstreamId) {
      args.setSaveError(err instanceof Error ? err.message : 'Failed to reload latest canvas');
    }
  } finally {
    args.reloadingRef.current = false;
    if (args.mountedRef.current) args.setReloadingConflict(false);
  }
}

function useCanvasSaveRefs(latestRevision: string) {
  const latestRevRef = useRef(latestRevision);
  latestRevRef.current = latestRevision;
  const savingRef = useRef(false);
  const reloadingRef = useRef(false);
  const toastTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (toastTimerRef.current) clearTimeout(toastTimerRef.current);
      toastTimerRef.current = null;
    };
  }, []);
  return { latestRevRef, savingRef, reloadingRef, toastTimerRef, mountedRef };
}

export function useCanvasSave(
  workstreamId: string,
  latestRevision: string,
  getLayout: () => CanvasLayout,
  onSaveLayout: (layout: CanvasLayout, expectedRevision?: string) => Promise<string | void>,
  refs: CanvasSyncRefs,
  setDirty: Dispatch<SetStateAction<boolean>>,
  onReloadLatest?: () => Promise<CanvasReloadResult> | CanvasReloadResult
) {
  const [saving, setSaving] = useState(false);
  const [savedToast, setSavedToast] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saveConflict, setSaveConflict] = useState<string | null>(null);
  const [reloadingConflict, setReloadingConflict] = useState(false);
  const [reloadNonce, setReloadNonce] = useState(0);
  const tracker = useConflictRevisionTracker<void>(latestRevision);
  const { latestRevRef, savingRef, reloadingRef, toastTimerRef, mountedRef } =
    useCanvasSaveRefs(latestRevision);

  const observePropRevision = tracker.observePropRevision;
  useEffect(() => {
    observePropRevision(latestRevision, Boolean(saveConflict), saving);
  }, [latestRevision, saveConflict, saving, observePropRevision]);

  const clearConflict = (force = false) => {
    if (!force && reloadingRef.current) return;
    setSaveConflict(null);
    tracker.clearActiveConflict();
    setReloadingConflict(false);
  };
  const onSyncedRevision = (rev: string, sameWorkstream: boolean) => {
    if (sameWorkstream) tracker.rebaseSession(rev);
    else tracker.resetSession(rev);
    setSaveConflict(null);
    setReloadingConflict(false);
  };
  const handleReloadLatest = () =>
    runCanvasReloadLatest({
      workstreamId, refs, tracker, latestRevRef, savingRef, reloadingRef, mountedRef,
      onReloadLatest, clearConflict, setReloadingConflict, setSaveError,
      bumpReloadNonce: () => setReloadNonce((n) => n + 1),
    });
  const handleSave = (forceOverwrite = false) =>
    runCanvasSaveAttempt({
      saveWsId: workstreamId, forceOverwrite, getLayout, onSaveLayout, onReloadLatest,
      refs, tracker, latestRevRef, savingRef, reloadingRef, toastTimerRef, mountedRef,
      setDirty, setSaving, setSavedToast, setSaveError, setSaveConflict,
      setReloadingConflict, hasActiveConflict: Boolean(saveConflict), clearConflict,
    });

  return {
    saving, savedToast, setSavedToast, saveError, setSaveError, saveConflict,
    reloadingConflict, canOverwriteConflict: tracker.canOverwriteWith(),
    clearConflict, onSyncedRevision, reloadNonce, handleSave, handleReloadLatest,
  };
}

export function useCanvasDrag(
  zoom: number,
  setPan: Dispatch<SetStateAction<{ x: number; y: number }>>,
  setCards: Dispatch<SetStateAction<CanvasCard[]>>,
  markDirty: () => void
) {
  const dragRef = useRef<{
    type: 'card' | 'pan';
    cardId?: string;
    startClientX: number;
    startClientY: number;
    origX: number;
    origY: number;
  } | null>(null);

  const startPanDrag = (clientX: number, clientY: number, origX: number, origY: number) => {
    dragRef.current = { type: 'pan', startClientX: clientX, startClientY: clientY, origX, origY };
  };

  const startCardDrag = (card: CanvasCard, clientX: number, clientY: number) => {
    dragRef.current = {
      type: 'card',
      cardId: card.id,
      startClientX: clientX,
      startClientY: clientY,
      origX: card.x,
      origY: card.y,
    };
  };

  const handlePointerMove = (e: React.PointerEvent) => {
    const d = dragRef.current;
    if (!d) return;
    const dx = e.clientX - d.startClientX;
    const dy = e.clientY - d.startClientY;
    if (d.type === 'pan') {
      setPan({ x: d.origX + dx, y: d.origY + dy });
    } else if (d.type === 'card' && d.cardId) {
      const nx = Math.round((d.origX + dx / zoom) / 8) * 8;
      const ny = Math.round((d.origY + dy / zoom) / 8) * 8;
      setCards((prev) => prev.map((c) => (c.id === d.cardId ? { ...c, x: nx, y: ny } : c)));
      markDirty();
    }
  };

  const handlePointerUp = () => {
    dragRef.current = null;
  };

  return { startPanDrag, startCardDrag, handlePointerMove, handlePointerUp };
}

export function useCanvasPinLibrary(
  allMemories: GraphOverviewNode[],
  setAllMemories: Dispatch<SetStateAction<GraphOverviewNode[]>>,
  scopeGen = 0
) {
  const [pinModalOpen, setPinModalOpen] = useState(false);
  const [pinTab, setPinTab] = useState<'memory' | 'ref' | 'asset'>('memory');
  const [pinQuery, setPinQuery] = useState('');
  const [allAssets, setAllAssets] = useState<AssetRecord[]>([]);
  const [pinLoading, setPinLoading] = useState(false);
  const [pinError, setPinError] = useState<string | null>(null);
  const loadedScopeGenRef = useRef(-1);
  const prevScopeGenRef = useRef(scopeGen);

  useEffect(() => {
    if (prevScopeGenRef.current === scopeGen) return;
    prevScopeGenRef.current = scopeGen;
    loadedScopeGenRef.current = -1;
    setAllMemories([]);
    setAllAssets([]);
    setPinError(null);
  }, [scopeGen, setAllMemories]);

  useEffect(() => {
    if (!pinModalOpen) return;
    const needsMemories = allMemories.length === 0 || loadedScopeGenRef.current !== scopeGen;
    const needsAssets = allAssets.length === 0 || loadedScopeGenRef.current !== scopeGen;
    if (!needsMemories && !needsAssets) return;
    let active = true;
    const originSpace = getActiveSpace();
    setPinLoading(true);
    setPinError(null);
    Promise.all([
      needsMemories ? api.graphOverview() : Promise.resolve(null),
      needsAssets ? api.listAssets({ limit: 100, exclude_skills: true }) : Promise.resolve(null),
    ])
      .then(([memRes, assetRes]) => {
        if (!active || getActiveSpace() !== originSpace) return;
        if (memRes) setAllMemories(memRes.nodes);
        if (assetRes) setAllAssets(assetRes.assets);
        loadedScopeGenRef.current = scopeGen;
      })
      .catch((err) => {
        if (!active || getActiveSpace() !== originSpace) return;
        setPinError(formatApiError(err, 'Failed to load pinnable items'));
      })
      .finally(() => {
        if (active && getActiveSpace() === originSpace) setPinLoading(false);
      });
    return () => {
      active = false;
    };
  }, [pinModalOpen, scopeGen]);

  return {
    pinModalOpen, setPinModalOpen, pinTab, setPinTab, pinQuery, setPinQuery,
    allAssets, pinLoading, pinError,
  };
}

export function useCanvasCardActions(
  pan: { x: number; y: number },
  zoom: number,
  cards: CanvasCard[],
  edges: CanvasEdge[],
  selectedCardId: string | null,
  connectMode: boolean,
  connectFrom: string | null,
  setCards: Dispatch<SetStateAction<CanvasCard[]>>,
  setEdges: Dispatch<SetStateAction<CanvasEdge[]>>,
  setSelectedCardId: Dispatch<SetStateAction<string | null>>,
  setConnectFrom: Dispatch<SetStateAction<string | null>>,
  closePinModal: () => void,
  markDirty: () => void
) {
  const addStickyNote = () => {
    const id = `note-${Date.now()}`;
    setCards((prev) => [
      ...prev,
      {
        id, kind: 'note', x: Math.round((-pan.x + 220) / zoom), y: Math.round((-pan.y + 140) / zoom),
        w: 280, h: 170, title: 'Synthesis Note',
        body: 'Capture a key decision, open question, or hypothesis…', color: 'amber',
      },
    ]);
    setSelectedCardId(id);
    markDirty();
  };
  const pinEntityCard = (card: Omit<CanvasCard, 'id' | 'x' | 'y'>) => {
    setCards((prev) => [
      ...prev,
      {
        ...card, id: `${card.kind}-${Date.now()}`,
        x: Math.round((-pan.x + 260 + (prev.length % 4) * 32) / zoom),
        y: Math.round((-pan.y + 120 + (prev.length % 4) * 32) / zoom),
      },
    ]);
    closePinModal();
    markDirty();
  };
  const deleteCard = (id: string) => {
    setCards((prev) => prev.filter((c) => c.id !== id));
    setEdges((prev) => prev.filter((e) => e.from !== id && e.to !== id));
    if (selectedCardId === id) setSelectedCardId(null);
    if (connectFrom === id) setConnectFrom(null);
    markDirty();
  };
  const removeEdge = (edgeId: string) => {
    setEdges((prev) => prev.filter((e) => e.id !== edgeId));
    markDirty();
  };
  const handleCardClick = (card: CanvasCard) => {
    setSelectedCardId(card.id);
    if (!connectMode) return;
    if (!connectFrom) { setConnectFrom(card.id); return; }
    if (connectFrom !== card.id) {
      const valid = cards.some((c) => c.id === connectFrom) && cards.some((c) => c.id === card.id);
      if (valid && !edges.some((e) => e.from === connectFrom && e.to === card.id)) {
        setEdges((prev) => [...prev, { id: `e-${Date.now()}`, from: connectFrom, to: card.id }]);
        markDirty();
      }
    }
    setConnectFrom(null);
  };
  return { addStickyNote, pinEntityCard, deleteCard, removeEdge, handleCardClick };
}
