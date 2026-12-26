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
import { CanvasEdgesSvg } from './workstreams/CanvasEdgesSvg';
import { CanvasPinModal } from './workstreams/CanvasPinModal';
import { CanvasToolbar } from './workstreams/CanvasToolbar';
import {
  useCanvasCardActions,
  useCanvasDrag,
  useCanvasLayoutSync,
  useCanvasPinLibrary,
  useCanvasSave,
} from './workstreams/useWorkstreamCanvas';

interface WorkstreamCanvasProps {
  workstream: Workstream;
  refsPreview: WorkstreamRefMeta[];
  todos: Todo[];
  onSaveLayout: (layout: CanvasLayout, expectedRevision?: string) => Promise<string | void>;
  onOpenMemory: (key: string) => void;
  onOpenRef: (refId: string) => void;
}

export function WorkstreamCanvas({
  workstream,
  refsPreview,
  todos,
  onSaveLayout,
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
    loadedWsIdRef: useRef<string | null>(null),
  };

  const { saving, savedToast, saveError, setSaveError, handleSave } = useCanvasSave(
    workstream.id,
    () => ({ cards, edges, viewport: { x: pan.x, y: pan.y, zoom } }),
    onSaveLayout,
    syncRefs,
    setDirty
  );

  const markDirty = () => {
    syncRefs.editGenRef.current += 1;
    syncRefs.dirtyRef.current = true;
    setDirty(true);
    setSaveError(null);
  };

  useCanvasLayoutSync(workstream, refsPreview, syncRefs, {
    setCards, setEdges, setPan, setZoom, setDirty, setSaveError, setAllMemories,
  });

  const drag = useCanvasDrag(zoom, setPan, setCards, markDirty);
  const pin = useCanvasPinLibrary(allMemories, setAllMemories);
  const actions = useCanvasCardActions(
    pan, zoom, edges, selectedCardId, connectMode, connectFrom,
    setCards, setEdges, setSelectedCardId, setConnectFrom,
    () => pin.setPinModalOpen(false), markDirty
  );
  const cardById = new Map(cards.map((c) => [c.id, c]));

  return (
    <div className="relative flex h-full flex-col overflow-hidden">
      <CanvasToolbar
        saveError={saveError} connectMode={connectMode} connectFrom={connectFrom}
        zoom={zoom} saving={saving} savedToast={savedToast} dirty={dirty}
        onAddStickyNote={actions.addStickyNote} onOpenPinModal={() => pin.setPinModalOpen(true)}
        onToggleConnectMode={() => { setConnectMode((v) => !v); setConnectFrom(null); }}
        onZoomOut={() => setZoom((z) => Math.max(0.5, Number((z - 0.1).toFixed(2))))}
        onZoomIn={() => setZoom((z) => Math.min(1.5, Number((z + 0.1).toFixed(2))))}
        onResetView={() => { setPan({ x: 0, y: 0 }); setZoom(0.92); }}
        onSave={() => void handleSave()}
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
          className="absolute inset-0"
        >
          <CanvasEdgesSvg edges={edges} cardById={cardById} />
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
        </div>
        <div className="pointer-events-none absolute bottom-3 left-3 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)]/90 px-2.5 py-1 text-[11px] text-[var(--ink-muted)] backdrop-blur-xs">
          Drag background to pan · Drag card headers to arrange · Click Save Canvas to commit to OpLog
        </div>
      </div>
      {pin.pinModalOpen && (
        <CanvasPinModal
          pinTab={pin.pinTab} pinQuery={pin.pinQuery} allMemories={allMemories}
          refsPreview={refsPreview} allAssets={pin.allAssets}
          onTabChange={pin.setPinTab} onQueryChange={pin.setPinQuery}
          onPinCard={actions.pinEntityCard} onClose={() => pin.setPinModalOpen(false)}
        />
      )}
    </div>
  );
}
