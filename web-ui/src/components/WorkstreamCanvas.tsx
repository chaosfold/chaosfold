import { useEffect, useRef, useState } from 'react';
import {
  Brain,
  Check,
  CheckSquare,
  Database,
  FileText,
  GitCommitHorizontal,
  Maximize2,
  Plus,
  Save,
  Sparkles,
  StickyNote,
  Trash2,
  ZoomIn,
  ZoomOut,
  X,
} from 'lucide-react';
import { api } from '../lib/api';
import type {
  AssetRecord,
  CanvasCard,
  CanvasEdge,
  CanvasLayout,
  GraphOverviewNode,
  Todo,
  Workstream,
  WorkstreamRefMeta,
} from '../types';

interface WorkstreamCanvasProps {
  workstream: Workstream;
  refsPreview: WorkstreamRefMeta[];
  todos: Todo[];
  onSaveLayout: (layout: CanvasLayout, expectedRevision?: string) => Promise<string | void>;
  onOpenMemory: (key: string) => void;
  onOpenRef: (refId: string) => void;
}

const CARD_STYLES: Record<string, string> = {
  paper: 'bg-[var(--bg-surface)] border-[var(--border-hairline)]',
  indigo: 'bg-indigo-50/90 dark:bg-indigo-950/50 border-indigo-400/50',
  amber: 'bg-amber-50/90 dark:bg-amber-950/40 border-amber-400/50',
  emerald: 'bg-emerald-50/90 dark:bg-emerald-950/40 border-emerald-400/50',
  sky: 'bg-sky-50/90 dark:bg-sky-950/40 border-sky-400/50',
  rose: 'bg-rose-50/90 dark:bg-rose-950/40 border-rose-400/50',
};

function buildAutoSeedLayout(
  ws: Workstream,
  refs: WorkstreamRefMeta[],
  relatedNodes: GraphOverviewNode[]
): {
  cards: CanvasCard[];
  edges: CanvasEdge[];
  viewport: { x: number; y: number; zoom: number };
} {
  const cards: CanvasCard[] = [
    {
      id: 'card-goal',
      kind: 'goal',
      x: 60,
      y: 50,
      w: 360,
      h: 190,
      title: ws.title,
      body: ws.goal || ws.current_state.slice(0, 260),
      color: 'indigo',
    },
    {
      id: 'card-todos',
      kind: 'todo',
      x: 60,
      y: 275,
      w: 360,
      h: 220,
      title: 'Workstream Todos & Next Actions',
      color: 'amber',
    },
  ];
  const edges: CanvasEdge[] = [
    { id: 'e-goal-todos', from: 'card-goal', to: 'card-todos' },
  ];

  // Seed up to 4 most-recently-updated Reference Docs with generous vertical spacing
  const sortedRefs = [...refs].sort((a, b) =>
    b.updated_at.localeCompare(a.updated_at)
  );
  sortedRefs.slice(0, 4).forEach((r, idx) => {
    const id = `card-ref-${idx}`;
    cards.push({
      id,
      kind: 'ref',
      x: 470,
      y: 50 + idx * 190,
      w: 310,
      h: 165,
      title: r.name,
      body: r.description,
      entity_key: r.id,
      color: 'paper',
    });
    edges.push({ id: `e-goal-${id}`, from: 'card-goal', to: id });
  });

  // Seed up to 3 related Memories with generous vertical spacing
  relatedNodes.slice(0, 3).forEach((m, idx) => {
    const id = `card-mem-${idx}`;
    cards.push({
      id,
      kind: 'memory',
      x: 840,
      y: 50 + idx * 225,
      w: 325,
      h: 190,
      title: m.title,
      body: m.description,
      entity_key: m.key,
      color: 'emerald',
    });
    if (sortedRefs.length > 0) {
      edges.push({ id: `e-ref-${id}`, from: `card-ref-${Math.min(idx, Math.min(sortedRefs.length, 4) - 1)}`, to: id });
    } else {
      edges.push({ id: `e-goal-${id}`, from: 'card-goal', to: id });
    }
  });

  return { cards, edges, viewport: { x: 0, y: 0, zoom: 0.92 } };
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
  const [saving, setSaving] = useState(false);
  const [savedToast, setSavedToast] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const dirtyRef = useRef(false);
  const editGenRef = useRef(0);
  const loadedRevRef = useRef(workstream.revision);
  const loadedWsIdRef = useRef<string | null>(null);

  const markDirty = () => {
    editGenRef.current += 1;
    dirtyRef.current = true;
    setDirty(true);
    setSaveError(null);
  };

  const [connectMode, setConnectMode] = useState(false);
  const [connectFrom, setConnectFrom] = useState<string | null>(null);
  const [selectedCardId, setSelectedCardId] = useState<string | null>(null);

  const [pinModalOpen, setPinModalOpen] = useState(false);
  const [pinTab, setPinTab] = useState<'memory' | 'ref' | 'asset'>('memory');
  const [pinQuery, setPinQuery] = useState('');
  const [allMemories, setAllMemories] = useState<GraphOverviewNode[]>([]);
  const [allAssets, setAllAssets] = useState<AssetRecord[]>([]);

  const dragRef = useRef<{
    type: 'card' | 'pan';
    cardId?: string;
    startClientX: number;
    startClientY: number;
    origX: number;
    origY: number;
  } | null>(null);

  // Initialize from saved canvas_layout or auto-seed; revalidate clean canvases when revision changes,
  // while preserving unsaved local drafts across background SSE updates on the same workstream.
  useEffect(() => {
    const sameWs = loadedWsIdRef.current === workstream.id;
    if (sameWs && dirtyRef.current) {
      return;
    }
    loadedWsIdRef.current = workstream.id;
    loadedRevRef.current = workstream.revision;
    const initEditGen = editGenRef.current;
    setSaveError(null);
    let active = true;
    const init = async () => {
      const saved = workstream.canvas_layout;
      if (saved && Array.isArray(saved.cards) && (saved.cards.length > 0 || saved.viewport)) {
        setCards(saved.cards);
        setEdges(saved.edges ?? []);
        if (saved.viewport) {
          setPan({ x: saved.viewport.x ?? 0, y: saved.viewport.y ?? 0 });
          setZoom(saved.viewport.zoom ?? 0.92);
        }
        dirtyRef.current = false;
        setDirty(false);
        return;
      }

      // Auto-discover memories matching this workstream slug/tokens
      let matched: GraphOverviewNode[] = [];
      try {
        const g = await api.graphOverview();
        if (!active) return;
        setAllMemories(g.nodes);
        const GENERIC_TOKENS = new Set(['core', 'the', 'and', 'for', 'with', 'data', 'app', 'dev', 'test']);
        const tokens = Array.from(
          new Set(
            `${workstream.slug} ${workstream.title}`
              .toLowerCase()
              .split(/[^\p{L}\p{N}]+/u)
              .filter((t) => t.length >= 3 && !GENERIC_TOKENS.has(t))
          )
        );
        matched = g.nodes
          .map((n) => {
            const hay = `${n.key} ${n.title} ${n.description}`.toLowerCase();
            const hits = tokens.filter((t) => hay.includes(t)).length;
            const initBoost = n.is_init ? (hits > 0 ? 4 : 1) : 0;
            return { n, score: hits * 10 + initBoost };
          })
          .filter((x) => x.score > 0)
          .sort((a, b) => b.score - a.score)
          .map((x) => x.n);
      } catch {
        // fallback gracefully
      }
      if (!active || dirtyRef.current || editGenRef.current !== initEditGen) return;
      const seeded = buildAutoSeedLayout(workstream, refsPreview, matched);
      setCards(seeded.cards);
      setEdges(seeded.edges);
      setPan({ x: seeded.viewport.x, y: seeded.viewport.y });
      setZoom(seeded.viewport.zoom);
      dirtyRef.current = false;
      setDirty(false);
    };
    void init();
    return () => {
      active = false;
    };
  }, [workstream.id, workstream.revision]);

  // Lazy load pin library items when modal opens
  useEffect(() => {
    if (!pinModalOpen) return;
    if (allMemories.length === 0) {
      void api.graphOverview().then((r) => setAllMemories(r.nodes));
    }
    if (allAssets.length === 0) {
      void api.listAssets({ limit: 100, exclude_skills: true }).then((r) => setAllAssets(r.assets));
    }
  }, [pinModalOpen]);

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
      setCards((prev) =>
        prev.map((c) => (c.id === d.cardId ? { ...c, x: nx, y: ny } : c))
      );
      markDirty();
    }
  };

  const handlePointerUp = () => {
    dragRef.current = null;
  };

  const addStickyNote = () => {
    const id = `note-${Date.now()}`;
    setCards((prev) => [
      ...prev,
      {
        id,
        kind: 'note',
        x: Math.round((-pan.x + 220) / zoom),
        y: Math.round((-pan.y + 140) / zoom),
        w: 280,
        h: 170,
        title: 'Synthesis Note',
        body: 'Capture a key decision, open question, or hypothesis…',
        color: 'amber',
      },
    ]);
    setSelectedCardId(id);
    markDirty();
  };

  const pinEntityCard = (card: Omit<CanvasCard, 'id' | 'x' | 'y'>) => {
    const id = `${card.kind}-${Date.now()}`;
    setCards((prev) => [
      ...prev,
      {
        ...card,
        id,
        x: Math.round((-pan.x + 260 + (prev.length % 4) * 32) / zoom),
        y: Math.round((-pan.y + 120 + (prev.length % 4) * 32) / zoom),
      },
    ]);
    setPinModalOpen(false);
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
    if (!connectFrom) {
      setConnectFrom(card.id);
    } else if (connectFrom !== card.id) {
      const exists = edges.some((e) => e.from === connectFrom && e.to === card.id);
      if (!exists) {
        setEdges((prev) => [
          ...prev,
          { id: `e-${Date.now()}`, from: connectFrom, to: card.id },
        ]);
        markDirty();
      }
      setConnectFrom(null);
    } else {
      setConnectFrom(null);
    }
  };

  const handleSave = async () => {
    const saveWsId = workstream.id;
    const saveEditGen = editGenRef.current;
    setSaving(true);
    setSaveError(null);
    try {
      const nextRev = await onSaveLayout(
        {
          cards,
          edges,
          viewport: { x: pan.x, y: pan.y, zoom },
        },
        loadedRevRef.current
      );
      if (loadedWsIdRef.current === saveWsId && nextRev) {
        loadedRevRef.current = nextRev;
      }
      if (editGenRef.current === saveEditGen) {
        dirtyRef.current = false;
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

  const cardById = new Map(cards.map((c) => [c.id, c]));

  const filteredPinMems = allMemories
    .filter((m) => {
      if (!pinQuery.trim()) return true;
      const q = pinQuery.toLowerCase();
      return (
        m.key.toLowerCase().includes(q) ||
        m.title.toLowerCase().includes(q) ||
        m.description.toLowerCase().includes(q)
      );
    })
    .slice(0, 30);

  return (
    <div className="relative flex h-full flex-col overflow-hidden">
      {/* Canvas Toolbar */}
      <div className="z-20 flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-4 py-2 text-xs">
        {saveError && (
          <div
            role="alert"
            className="w-full rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-1.5 text-rose-700 dark:text-rose-300"
          >
            {saveError}
          </div>
        )}
        <div className="flex flex-wrap items-center gap-1.5">
          <button
            onClick={addStickyNote}
            className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 font-medium hover:border-amber-400"
          >
            <StickyNote className="h-3.5 w-3.5 text-amber-500" /> Sticky Note
          </button>
          <button
            onClick={() => setPinModalOpen(true)}
            className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 font-medium hover:border-indigo-400"
          >
            <Plus className="h-3.5 w-3.5 text-indigo-500" /> Pin Memory / Ref / Asset
          </button>
          <button
            onClick={() => {
              setConnectMode((v) => !v);
              setConnectFrom(null);
            }}
            className={`inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1 font-medium transition ${
              connectMode
                ? 'border-indigo-500 bg-indigo-500/15 text-indigo-700 dark:text-indigo-300'
                : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)] hover:border-indigo-400'
            }`}
          >
            <GitCommitHorizontal className="h-3.5 w-3.5" />
            {connectMode
              ? connectFrom
                ? 'Click target card…'
                : 'Connect: pick source'
              : 'Connect Cards'}
          </button>
        </div>

        <div className="flex items-center gap-1.5">
          <div className="flex items-center rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-1 py-0.5">
            <button
              onClick={() => setZoom((z) => Math.max(0.5, Number((z - 0.1).toFixed(2))))}
              className="rounded p-1 hover:bg-[var(--bg-subtle)]"
              title="Zoom out"
            >
              <ZoomOut className="h-3.5 w-3.5" />
            </button>
            <span className="w-11 text-center font-mono-code text-[11px]">
              {Math.round(zoom * 100)}%
            </span>
            <button
              onClick={() => setZoom((z) => Math.min(1.5, Number((z + 0.1).toFixed(2))))}
              className="rounded p-1 hover:bg-[var(--bg-subtle)]"
              title="Zoom in"
            >
              <ZoomIn className="h-3.5 w-3.5" />
            </button>
            <button
              onClick={() => {
                setPan({ x: 0, y: 0 });
                setZoom(0.92);
              }}
              className="rounded p-1 hover:bg-[var(--bg-subtle)]"
              title="Reset view"
            >
              <Maximize2 className="h-3.5 w-3.5" />
            </button>
          </div>

          <button
            disabled={saving}
            onClick={() => void handleSave()}
            className={`inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 font-medium text-white transition ${
              dirty
                ? 'bg-indigo-600 hover:bg-indigo-500'
                : 'bg-emerald-600/90 hover:bg-emerald-600'
            }`}
          >
            {savedToast ? <Check className="h-3.5 w-3.5" /> : <Save className="h-3.5 w-3.5" />}
            {saving ? 'Saving…' : savedToast ? 'Saved to OpLog' : dirty ? 'Save Canvas*' : 'Save Canvas'}
          </button>
        </div>
      </div>

      {/* Infinite Spatial Dot-Grid Surface */}
      <div
        className="canvas-dot-grid relative flex-1 cursor-grab overflow-hidden active:cursor-grabbing select-none"
        onPointerDown={(e) => {
          if (e.target !== e.currentTarget) return;
          setSelectedCardId(null);
          dragRef.current = {
            type: 'pan',
            startClientX: e.clientX,
            startClientY: e.clientY,
            origX: pan.x,
            origY: pan.y,
          };
        }}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onPointerLeave={handlePointerUp}
      >
        <div
          style={{
            transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoom})`,
            transformOrigin: '0 0',
          }}
          className="absolute inset-0"
        >
          {/* Directional SVG Connectors */}
          <svg
            className="pointer-events-none absolute -left-[2000px] -top-[2000px] h-[6000px] w-[6000px]"
            viewBox="-2000 -2000 6000 6000"
          >
            <defs>
              <marker
                id="wb-arrow"
                viewBox="0 0 10 10"
                refX="8"
                refY="5"
                markerWidth="6"
                markerHeight="6"
                orient="auto-start-reverse"
              >
                <path d="M 0 1 L 10 5 L 0 9 z" fill="#6366f1" fillOpacity="0.6" />
              </marker>
            </defs>
            {edges.map((edge) => {
              const a = cardById.get(edge.from);
              const b = cardById.get(edge.to);
              if (!a || !b) return null;
              const x1 = a.x + a.w / 2;
              const y1 = a.y + a.h / 2;
              const x2 = b.x + b.w / 2;
              const y2 = b.y + b.h / 2;
              const cx = (x1 + x2) / 2;
              const d = `M ${x1} ${y1} C ${cx} ${y1}, ${cx} ${y2}, ${x2} ${y2}`;
              return (
                <path
                  key={edge.id}
                  d={d}
                  fill="none"
                  stroke="#6366f1"
                  strokeOpacity="0.45"
                  strokeWidth="2"
                  strokeDasharray="5 4"
                  markerEnd="url(#wb-arrow)"
                />
              );
            })}
          </svg>

          {/* Draggable Spatial Cards */}
          {cards.map((card) => {
            const isSelected = selectedCardId === card.id || connectFrom === card.id;
            const style = CARD_STYLES[card.color || 'paper'] || CARD_STYLES.paper;
            return (
              <div
                key={card.id}
                style={{ left: card.x, top: card.y, width: card.w, minHeight: card.h }}
                onClick={(e) => {
                  e.stopPropagation();
                  handleCardClick(card);
                }}
                className={`absolute flex flex-col rounded-2xl border shadow-sm transition-shadow ${style} ${
                  isSelected ? 'ring-2 ring-indigo-500 shadow-lg z-10' : 'hover:shadow-md'
                }`}
              >
                {/* Drag Handle Header */}
                <div
                  onPointerDown={(e) => {
                    e.stopPropagation();
                    dragRef.current = {
                      type: 'card',
                      cardId: card.id,
                      startClientX: e.clientX,
                      startClientY: e.clientY,
                      origX: card.x,
                      origY: card.y,
                    };
                  }}
                  className="flex cursor-move items-center justify-between gap-2 border-b border-black/5 dark:border-white/5 px-3 py-2"
                >
                  <div className="flex min-w-0 items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wide text-[var(--ink-secondary)]">
                    {card.kind === 'goal' && <Sparkles className="h-3.5 w-3.5 text-indigo-500" />}
                    {card.kind === 'memory' && <Brain className="h-3.5 w-3.5 text-emerald-500" />}
                    {card.kind === 'ref' && <FileText className="h-3.5 w-3.5 text-sky-500" />}
                    {card.kind === 'todo' && <CheckSquare className="h-3.5 w-3.5 text-amber-500" />}
                    {card.kind === 'asset' && <Database className="h-3.5 w-3.5 text-sky-500" />}
                    {card.kind === 'note' && <StickyNote className="h-3.5 w-3.5 text-amber-500" />}
                    <span className="truncate">{card.kind}</span>
                  </div>
                  <button
                    onClick={(e) => {
                      e.stopPropagation();
                      deleteCard(card.id);
                    }}
                    className="rounded p-0.5 text-[var(--ink-muted)] hover:bg-black/5 hover:text-rose-500"
                    title="Remove card"
                  >
                    <Trash2 className="h-3 w-3" />
                  </button>
                </div>

                {/* Card Content */}
                <div className="flex-1 p-3 text-xs">
                  {card.kind === 'note' ? (
                    <div className="space-y-1.5">
                      <input
                        value={card.title}
                        onChange={(e) => {
                          setCards((prev) =>
                            prev.map((c) => (c.id === card.id ? { ...c, title: e.target.value } : c))
                          );
                          markDirty();
                        }}
                        className="w-full bg-transparent text-sm font-semibold focus:outline-none"
                      />
                      <textarea
                        rows={4}
                        value={card.body || ''}
                        onChange={(e) => {
                          setCards((prev) =>
                            prev.map((c) => (c.id === card.id ? { ...c, body: e.target.value } : c))
                          );
                          markDirty();
                        }}
                        className="w-full resize-none bg-transparent text-xs leading-relaxed text-[var(--ink-secondary)] focus:outline-none"
                      />
                    </div>
                  ) : card.kind === 'todo' ? (
                    <div className="space-y-1.5">
                      <div className="text-sm font-semibold">{card.title}</div>
                      {todos.length === 0 ? (
                        <div className="text-[11px] text-[var(--ink-muted)]">
                          No todos bound to this workstream yet.
                        </div>
                      ) : (
                        todos.slice(0, 6).map((t) => (
                          <div key={t.id} className="flex items-center gap-1.5 text-[11px]">
                            <span
                              className={`h-2 w-2 rounded-full ${
                                t.status === 'done'
                                  ? 'bg-emerald-500'
                                  : t.status === 'blocked'
                                    ? 'bg-rose-500'
                                    : 'bg-amber-500'
                              }`}
                            />
                            <span className={t.status === 'done' ? 'line-through opacity-60' : ''}>
                              {t.title}
                            </span>
                          </div>
                        ))
                      )}
                    </div>
                  ) : (
                    <div>
                      <div className="line-clamp-2 text-sm font-semibold leading-snug">{card.title}</div>
                      {card.entity_key && card.kind === 'memory' && (
                        <div className="mt-0.5 truncate font-mono-code text-[10px] text-emerald-700 dark:text-emerald-300">
                          {card.entity_key}
                        </div>
                      )}
                      {card.body && (
                        <p className="mt-1.5 line-clamp-3 break-words text-xs leading-relaxed text-[var(--ink-secondary)]">
                          {card.body}
                        </p>
                      )}
                      {card.kind === 'memory' && card.entity_key && (
                        <button
                          onClick={(e) => {
                            e.stopPropagation();
                            onOpenMemory(card.entity_key!);
                          }}
                          className="mt-2 inline-flex items-center gap-1 rounded-md bg-emerald-600/15 px-2 py-0.5 text-[11px] font-medium text-emerald-800 hover:bg-emerald-600/25 dark:text-emerald-300"
                        >
                          Inspect Memory →
                        </button>
                      )}
                      {card.kind === 'ref' && card.entity_key && (
                        <button
                          onClick={(e) => {
                            e.stopPropagation();
                            onOpenRef(card.entity_key!);
                          }}
                          className="mt-2 inline-flex items-center gap-1 rounded-md bg-sky-600/15 px-2 py-0.5 text-[11px] font-medium text-sky-800 hover:bg-sky-600/25 dark:text-sky-300"
                        >
                          Read Document →
                        </button>
                      )}
                    </div>
                  )}
                </div>
              </div>
            );
          })}
        </div>

        {/* Bottom Hint */}
        <div className="pointer-events-none absolute bottom-3 left-3 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)]/90 px-2.5 py-1 text-[11px] text-[var(--ink-muted)] backdrop-blur-xs">
          Drag background to pan · Drag card headers to arrange · Click Save Canvas to commit to OpLog
        </div>
      </div>

      {/* Pin Entity Modal */}
      {pinModalOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/35 p-4"
          onClick={() => setPinModalOpen(false)}
        >
          <div
            className="flex max-h-[80vh] w-full max-w-lg flex-col rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between border-b border-[var(--border-hairline)] px-4 py-3">
              <h3 className="text-sm font-semibold">Pin Knowledge Card to Canvas</h3>
              <button onClick={() => setPinModalOpen(false)} className="rounded p-1 hover:bg-[var(--bg-subtle)]">
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="flex gap-1 border-b border-[var(--border-hairline)] px-4 py-2 text-xs">
              {(['memory', 'ref', 'asset'] as const).map((t) => (
                <button
                  key={t}
                  onClick={() => setPinTab(t)}
                  className={`rounded-md px-2.5 py-1 capitalize ${
                    pinTab === t ? 'bg-indigo-600 text-white' : 'hover:bg-[var(--bg-subtle)]'
                  }`}
                >
                  {t}s
                </button>
              ))}
            </div>
            <div className="p-3">
              <input
                value={pinQuery}
                onChange={(e) => setPinQuery(e.target.value)}
                placeholder={`Filter ${pinTab}s…`}
                className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
              />
            </div>
            <div className="flex-1 space-y-1.5 overflow-y-auto px-3 pb-3 text-xs">
              {pinTab === 'memory' &&
                filteredPinMems.map((m) => (
                  <button
                    key={m.key}
                    onClick={() =>
                      pinEntityCard({
                        kind: 'memory',
                        w: 310,
                        h: 132,
                        title: m.title,
                        body: m.description,
                        entity_key: m.key,
                        color: 'emerald',
                      })
                    }
                    className="w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-2.5 text-left hover:border-emerald-500"
                  >
                    <div className="font-semibold">{m.title}</div>
                    <div className="font-mono-code text-[10px] text-[var(--ink-muted)]">{m.key}</div>
                  </button>
                ))}
              {pinTab === 'ref' &&
                refsPreview
                  .filter((r) => !pinQuery.trim() || r.name.toLowerCase().includes(pinQuery.toLowerCase()))
                  .map((r) => (
                    <button
                      key={r.id}
                      onClick={() =>
                        pinEntityCard({
                          kind: 'ref',
                          w: 300,
                          h: 120,
                          title: r.name,
                          body: r.description,
                          entity_key: r.id,
                          color: 'paper',
                        })
                      }
                      className="w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-2.5 text-left hover:border-sky-500"
                    >
                      <div className="font-semibold">{r.name}</div>
                      <div className="truncate text-[11px] text-[var(--ink-muted)]">{r.description}</div>
                    </button>
                  ))}
              {pinTab === 'asset' &&
                allAssets
                  .filter((a) => !pinQuery.trim() || a.title.toLowerCase().includes(pinQuery.toLowerCase()))
                  .map((a) => (
                    <button
                      key={a.id}
                      onClick={() =>
                        pinEntityCard({
                          kind: 'asset',
                          w: 300,
                          h: 125,
                          title: a.title,
                          body: `${a.uri}\n${a.description}`,
                          entity_key: a.id,
                          color: 'sky',
                        })
                      }
                      className="w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-2.5 text-left hover:border-sky-500"
                    >
                      <div className="font-semibold">{a.title}</div>
                      <div className="font-mono-code text-[10px] text-[var(--ink-muted)]">{a.uri}</div>
                    </button>
                  ))}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
