import { useEffect, useRef, useState, type Dispatch, type MutableRefObject, type SetStateAction } from 'react';
import { api } from '../../lib/api';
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
}

interface CanvasLayoutSetters {
  setCards: Dispatch<SetStateAction<CanvasCard[]>>;
  setEdges: Dispatch<SetStateAction<CanvasEdge[]>>;
  setPan: Dispatch<SetStateAction<{ x: number; y: number }>>;
  setZoom: Dispatch<SetStateAction<number>>;
  setDirty: Dispatch<SetStateAction<boolean>>;
  setSaveError: Dispatch<SetStateAction<string | null>>;
  setAllMemories: Dispatch<SetStateAction<GraphOverviewNode[]>>;
}

// Initialize from saved canvas_layout or auto-seed; revalidate clean canvases when revision changes,
// while preserving unsaved local drafts across background SSE updates on the same workstream.
export function useCanvasLayoutSync(
  workstream: Workstream,
  refsPreview: WorkstreamRefMeta[],
  refs: CanvasSyncRefs,
  setters: CanvasLayoutSetters
) {
  useEffect(() => {
    const sameWs = refs.loadedWsIdRef.current === workstream.id;
    if (sameWs && refs.dirtyRef.current) return;
    refs.loadedWsIdRef.current = workstream.id;
    refs.loadedRevRef.current = workstream.revision;
    const initEditGen = refs.editGenRef.current;
    setters.setSaveError(null);
    let active = true;
    const init = async () => {
      const saved = workstream.canvas_layout;
      if (hasSavedCanvasLayout(saved)) {
        setters.setCards(saved.cards);
        setters.setEdges(saved.edges ?? []);
        if (saved.viewport) {
          setters.setPan({ x: saved.viewport.x ?? 0, y: saved.viewport.y ?? 0 });
          setters.setZoom(saved.viewport.zoom ?? 0.92);
        }
        refs.dirtyRef.current = false;
        setters.setDirty(false);
        return;
      }
      let matched: GraphOverviewNode[] = [];
      try {
        const g = await api.graphOverview();
        if (!active) return;
        setters.setAllMemories(g.nodes);
        matched = matchAutoSeedMemories(workstream, g.nodes);
      } catch {
        // fallback gracefully
      }
      if (!active || refs.dirtyRef.current || refs.editGenRef.current !== initEditGen) return;
      const seeded = buildAutoSeedLayout(workstream, refsPreview, matched);
      setters.setCards(seeded.cards);
      setters.setEdges(seeded.edges);
      setters.setPan({ x: seeded.viewport.x, y: seeded.viewport.y });
      setters.setZoom(seeded.viewport.zoom);
      refs.dirtyRef.current = false;
      setters.setDirty(false);
    };
    void init();
    return () => {
      active = false;
    };
  }, [workstream.id, workstream.revision]);
}

export function useCanvasSave(
  workstreamId: string,
  getLayout: () => CanvasLayout,
  onSaveLayout: (layout: CanvasLayout, expectedRevision?: string) => Promise<string | void>,
  refs: CanvasSyncRefs,
  setDirty: Dispatch<SetStateAction<boolean>>
) {
  const [saving, setSaving] = useState(false);
  const [savedToast, setSavedToast] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);

  const handleSave = async () => {
    const saveWsId = workstreamId;
    const saveEditGen = refs.editGenRef.current;
    setSaving(true);
    setSaveError(null);
    try {
      const nextRev = await onSaveLayout(getLayout(), refs.loadedRevRef.current);
      if (refs.loadedWsIdRef.current === saveWsId && nextRev) {
        refs.loadedRevRef.current = nextRev;
      }
      if (refs.editGenRef.current === saveEditGen) {
        refs.dirtyRef.current = false;
        setDirty(false);
      }
      setSavedToast(true);
      setTimeout(() => setSavedToast(false), 2000);
    } catch (err) {
      setSaveError(err instanceof Error ? err.message : 'Failed to save canvas');
    } finally {
      setSaving(false);
    }
  };

  return { saving, savedToast, saveError, setSaveError, handleSave };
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
  setAllMemories: Dispatch<SetStateAction<GraphOverviewNode[]>>
) {
  const [pinModalOpen, setPinModalOpen] = useState(false);
  const [pinTab, setPinTab] = useState<'memory' | 'ref' | 'asset'>('memory');
  const [pinQuery, setPinQuery] = useState('');
  const [allAssets, setAllAssets] = useState<AssetRecord[]>([]);

  useEffect(() => {
    if (!pinModalOpen) return;
    if (allMemories.length === 0) {
      void api.graphOverview().then((r) => setAllMemories(r.nodes));
    }
    if (allAssets.length === 0) {
      void api.listAssets({ limit: 100, exclude_skills: true }).then((r) => setAllAssets(r.assets));
    }
  }, [pinModalOpen]);

  return { pinModalOpen, setPinModalOpen, pinTab, setPinTab, pinQuery, setPinQuery, allAssets };
}

export function useCanvasCardActions(
  pan: { x: number; y: number },
  zoom: number,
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
    markDirty();
  };

  const handleCardClick = (card: CanvasCard) => {
    setSelectedCardId(card.id);
    if (!connectMode) return;
    if (!connectFrom) setConnectFrom(card.id);
    else if (connectFrom !== card.id) {
      if (!edges.some((e) => e.from === connectFrom && e.to === card.id)) {
        setEdges((prev) => [...prev, { id: `e-${Date.now()}`, from: connectFrom, to: card.id }]);
        markDirty();
      }
      setConnectFrom(null);
    } else setConnectFrom(null);
  };

  return { addStickyNote, pinEntityCard, deleteCard, handleCardClick };
}
