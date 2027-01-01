import { useRef, useState } from 'react';
import type {
  CanvasCard,
  CanvasEdge,
  CanvasLayout,
  GraphOverviewNode,
  Todo,
  Workstream,
  WorkstreamRefMeta,
} from '../types';
import { CanvasCardItem } from './workstreams/CanvasCardItem';
import { CanvasEdgeControlsSvg, CanvasEdgesSvg } from './workstreams/CanvasEdgesSvg';
import { CanvasPinModal } from './workstreams/CanvasPinModal';
import { CanvasToolbar } from './workstreams/CanvasToolbar';
import {
  useCanvasCardActions,
  useCanvasDrag,
  useCanvasLayoutSync,
  useCanvasPinLibrary,
  useCanvasSave,
  type CanvasReloadResult,
} from './workstreams/useWorkstreamCanvas';

interface WorkstreamCanvasProps {
  workstream: Workstream;
  refsPreview: WorkstreamRefMeta[];
  todos: Todo[];
  scopeGen?: number;
  onSaveLayout: (layout: CanvasLayout, expectedRevision?: string) => Promise<string | void>;
  onReloadLatest?: () => Promise<CanvasReloadResult> | CanvasReloadResult;
  onOpenMemory: (key: string) => void;
  onOpenRef: (refId: string) => void;
}

export function WorkstreamCanvas({
  workstream,
  refsPreview,
  todos,
  scopeGen = 0,
  onSaveLayout,
  onReloadLatest,
  onOpenMemory,
  onOpenRef,
}: WorkstreamCanvasProps) {
  const [cards, setCards] = useState<CanvasCard[]>([]);
  const [edges, setEdges] = useState<CanvasEdge[]>([]);
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const [zoom, setZoom] = useState(0.92);
  const [dirty, setDirty] = useState(false);
  const [connectMode, setConnectMode] = useState(false);
  const [connectFrom, setConnectFrom] = useState<string | null>(null);
  const [selectedCardId, setSelectedCardId] = useState<string | null>(null);
  const [allMemories, setAllMemories] = useState<GraphOverviewNode[]>([]);

  const syncRefs = {
    dirtyRef: useRef(false),
    editGenRef: useRef(0),
    loadedRevRef: useRef(workstream.revision),
    loadedWsIdRef: useRef<string | null>(workstream.id),
    forceReloadRef: useRef(false),
  };

  const {
    saving, savedToast, setSavedToast, saveError, setSaveError, saveConflict,
    reloadingConflict, canOverwriteConflict, onSyncedRevision,
    reloadNonce, handleSave, handleReloadLatest,
  } = useCanvasSave(
    workstream.id,
    workstream.revision,
    () => ({ cards, edges, viewport: { x: pan.x, y: pan.y, zoom } }),
    onSaveLayout,
    syncRefs,
    setDirty,
    onReloadLatest
  );

  const markDirty = () => {
    syncRefs.editGenRef.current += 1;
    syncRefs.forceReloadRef.current = false;
    syncRefs.dirtyRef.current = true;
    setDirty(true);
    setSavedToast(false);
    setSaveError(null);
  };

  useCanvasLayoutSync(
    workstream,
    refsPreview,
    syncRefs,
    {
      setCards,
      setEdges,
      setPan,
      setZoom,
      setDirty,
      setSaveError,
      setAllMemories,
      setSelectedCardId,
      setConnectFrom,
      onSyncedRevision,
    },
    reloadNonce,
    scopeGen
  );

  const drag = useCanvasDrag(zoom, setPan, setCards, markDirty);
  const pin = useCanvasPinLibrary(allMemories, setAllMemories, scopeGen);
  const actions = useCanvasCardActions(
    pan, zoom, cards, edges, selectedCardId, connectMode, connectFrom,
    setCards, setEdges, setSelectedCardId, setConnectFrom,
    () => pin.setPinModalOpen(false), markDirty
  );
  const cardById = new Map(cards.map((c) => [c.id, c]));

  return (
    <div className="relative flex h-full flex-col overflow-hidden">
      <CanvasToolbar
        saveError={saveError} saveConflict={saveConflict}
        reloadingConflict={reloadingConflict} canOverwriteConflict={canOverwriteConflict}
        connectMode={connectMode}
        connectFrom={connectFrom} zoom={zoom} saving={saving} savedToast={savedToast} dirty={dirty}
        onAddStickyNote={actions.addStickyNote} onOpenPinModal={() => pin.setPinModalOpen(true)}
        onToggleConnectMode={() => { setConnectMode((v) => !v); setConnectFrom(null); }}
        onZoomOut={() => setZoom((z) => Math.max(0.5, Number((z - 0.1).toFixed(2))))}
        onZoomIn={() => setZoom((z) => Math.min(1.5, Number((z + 0.1).toFixed(2))))}
        onResetView={() => { setPan({ x: 0, y: 0 }); setZoom(0.92); }}
        onSave={() => void handleSave(false)}
        onReloadLatest={() => void handleReloadLatest()}
        onOverwriteConflict={() => void handleSave(true)}
      />
      <div
        className="canvas-dot-grid relative flex-1 cursor-grab overflow-hidden active:cursor-grabbing select-none"
        onPointerDown={(e) => {
          if (e.target !== e.currentTarget) return;
          setSelectedCardId(null);
          drag.startPanDrag(e.clientX, e.clientY, pan.x, pan.y);
        }}
        onPointerMove={drag.handlePointerMove}
        onPointerUp={drag.handlePointerUp}
        onPointerLeave={drag.handlePointerUp}
      >
        <div
          style={{ transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoom})`, transformOrigin: '0 0' }}
          className="pointer-events-none absolute inset-0"
        >
          <CanvasEdgesSvg edges={edges} cardById={cardById} onRemoveEdge={actions.removeEdge} />
          {cards.map((card) => (
            <CanvasCardItem
              key={card.id} card={card} todos={todos}
              isSelected={selectedCardId === card.id || connectFrom === card.id}
              onClickCard={actions.handleCardClick} onStartDrag={drag.startCardDrag}
              onDeleteCard={actions.deleteCard} onOpenMemory={onOpenMemory} onOpenRef={onOpenRef}
              onPatchCard={(id, patch) => {
                setCards((prev) => prev.map((c) => (c.id === id ? { ...c, ...patch } : c)));
                markDirty();
              }}
            />
          ))}
          <CanvasEdgeControlsSvg edges={edges} cardById={cardById} onRemoveEdge={actions.removeEdge} />
        </div>
        <div className="pointer-events-none absolute bottom-3 left-3 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)]/90 px-2.5 py-1 text-[11px] text-[var(--ink-muted)] backdrop-blur-xs">
          Drag background to pan · Drag card headers to arrange · Click Save Canvas to commit to OpLog
        </div>
      </div>
      {pin.pinModalOpen && (
        <CanvasPinModal
          pinTab={pin.pinTab} pinQuery={pin.pinQuery} allMemories={allMemories}
          refsPreview={refsPreview} allAssets={pin.allAssets}
          loading={pin.pinLoading} error={pin.pinError}
          onTabChange={pin.setPinTab} onQueryChange={pin.setPinQuery}
          onPinCard={actions.pinEntityCard} onClose={() => pin.setPinModalOpen(false)}
        />
      )}
    </div>
  );
}
