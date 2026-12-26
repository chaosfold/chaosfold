import type { Dispatch, MutableRefObject, SetStateAction } from 'react';
import { AlertTriangle, Maximize2, ZoomIn, ZoomOut } from 'lucide-react';
import { domainColor } from '../../lib/searchSuggestions';
import type { GraphOverviewNode, GraphOverviewResponse } from '../../types';
import type { ConstellationLayout, VisibleEdgeItem } from './studioGraph';

interface ConstellationToolbarProps {
  overview: GraphOverviewResponse | null;
  domainFilter: string;
  edgeFilter: 'all' | 'load_next' | 'related' | 'supersedes';
  mapSearch: string;
  mapZoom: number;
  onDomainFilterChange: (dom: string) => void;
  onEdgeFilterChange: (filter: 'all' | 'load_next' | 'related' | 'supersedes') => void;
  onMapSearchChange: (val: string) => void;
  onZoomChange: Dispatch<SetStateAction<number>>;
  onResetView: () => void;
}

function ConstellationToolbar({
  overview,
  domainFilter,
  edgeFilter,
  mapSearch,
  mapZoom,
  onDomainFilterChange,
  onEdgeFilterChange,
  onMapSearchChange,
  onZoomChange,
  onResetView,
}: ConstellationToolbarProps) {
  return (
    <div className="z-10 flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-4 py-2 text-xs">
      <div className="flex flex-wrap items-center gap-1.5">
        <button
          onClick={() => onDomainFilterChange('all')}
          className={`rounded-full px-2.5 py-0.5 font-medium ${
            domainFilter === 'all'
              ? 'bg-[var(--ink-primary)] text-[var(--bg-surface)]'
              : 'bg-[var(--bg-subtle)]'
          }`}
        >
          All ({overview?.nodes.length ?? 0})
        </button>
        {(overview?.unreachable_count ?? 0) > 0 && (
          <button
            onClick={() => onDomainFilterChange('__islands__')}
            className={`inline-flex items-center gap-1 rounded-full px-2.5 py-0.5 font-medium ${
              domainFilter === '__islands__'
                ? 'bg-amber-600 text-white'
                : 'border border-amber-500/40 bg-amber-500/12 text-amber-800 hover:bg-amber-500/20 dark:text-amber-200'
            }`}
          >
            <AlertTriangle className="h-3 w-3" />
            Unreachable ({overview?.unreachable_count})
          </button>
        )}
        {Object.entries(overview?.domain_counts ?? {})
          .sort((a, b) => b[1] - a[1])
          .map(([dom, cnt]) => (
            <button
              key={dom}
              onClick={() => onDomainFilterChange(dom)}
              className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 font-medium ${
                domainFilter === dom
                  ? 'bg-[var(--ink-primary)] text-[var(--bg-surface)]'
                  : 'bg-[var(--bg-subtle)] hover:opacity-80'
              }`}
            >
              <span className="h-2 w-2 rounded-full" style={{ background: domainColor(dom) }} />
              {dom} ({cnt})
            </button>
          ))}
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <select
          value={edgeFilter}
          onChange={(e) => onEdgeFilterChange(e.target.value as typeof edgeFilter)}
          className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1 text-xs"
        >
          <option value="load_next">Edges: load_next only</option>
          <option value="all">Edges: all ({overview?.edges.length ?? 0})</option>
          <option value="related">Edges: related only</option>
          <option value="supersedes">Edges: supersedes only</option>
        </select>

        <input
          value={mapSearch}
          onChange={(e) => onMapSearchChange(e.target.value)}
          placeholder="Highlight node key/title…"
          className="w-44 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs"
        />

        <div className="flex items-center rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-1 py-0.5">
          <button onClick={() => onZoomChange((z) => Math.max(0.45, z - 0.15))} className="p-1">
            <ZoomOut className="h-3.5 w-3.5" />
          </button>
          <span className="font-mono-code w-10 text-center text-[11px]">
            {Math.round(mapZoom * 100)}%
          </span>
          <button onClick={() => onZoomChange((z) => Math.min(2.4, z + 0.15))} className="p-1">
            <ZoomIn className="h-3.5 w-3.5" />
          </button>
          <button onClick={onResetView} className="p-1" title="Reset view">
            <Maximize2 className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>
    </div>
  );
}

function SpotlightHud({
  node,
  onWalkNode,
  onOpenMemory,
}: {
  node: GraphOverviewNode;
  onWalkNode: (key: string) => void;
  onOpenMemory: (key: string) => void;
}) {
  return (
    <div
      onPointerDown={(e) => e.stopPropagation()}
      className="absolute right-3 bottom-3 left-3 z-20 w-auto rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)]/95 p-4 shadow-xl backdrop-blur-sm sm:right-4 sm:bottom-4 sm:left-auto sm:w-80"
    >
      <div className="flex items-center justify-between gap-2 text-[11px]">
        <span className="font-mono-code truncate font-semibold text-indigo-600 dark:text-indigo-400">
          {node.key}
        </span>
        <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5">{node.layer}</span>
      </div>
      <div className="mt-1 text-sm font-semibold">{node.title}</div>
      <p className="mt-1 line-clamp-3 text-xs text-[var(--ink-secondary)]">{node.description}</p>
      <div className="mt-2.5 flex items-center justify-between text-[11px] text-[var(--ink-muted)]">
        <span>
          {node.load_next_count} load_next · {node.related_count} related
        </span>
        <div className="flex gap-1.5">
          <button
            onClick={() => onWalkNode(node.key)}
            className="rounded-md border border-[var(--border-hairline)] px-2 py-1 font-medium text-[var(--ink-primary)] hover:border-indigo-400"
          >
            Walk
          </button>
          <button
            onClick={() => onOpenMemory(node.key)}
            className="rounded-md bg-indigo-600 px-2.5 py-1 font-medium text-white hover:bg-indigo-500"
          >
            Inspect
          </button>
        </div>
      </div>
    </div>
  );
}

function ConstellationSvg({
  layout,
  visibleEdges,
  visibleNodes,
  spotlightKey,
  spotlightNeighbors,
  mapSearch,
  mapPan,
  mapZoom,
  onSpotlight,
  onOpenMemory,
}: {
  layout: ConstellationLayout;
  visibleEdges: VisibleEdgeItem[];
  visibleNodes: GraphOverviewNode[];
  spotlightKey: string | null;
  spotlightNeighbors: Set<string>;
  mapSearch: string;
  mapPan: { x: number; y: number };
  mapZoom: number;
  onSpotlight: (key: string) => void;
  onOpenMemory: (key: string) => void;
}) {
  const q = mapSearch.trim().toLowerCase();

  return (
    <svg className="h-full w-full" viewBox="0 0 1280 840">
      <g transform={`translate(${mapPan.x}, ${mapPan.y}) scale(${mapZoom})`}>
        {layout.centers.map((c) => (
          <g key={c.domain} transform={`translate(${c.x}, ${c.y})`}>
            <text
              y={c.count > 100 ? -365 : c.count > 40 ? -245 : -130}
              textAnchor="middle"
              fill={domainColor(c.domain)}
              fontSize="14"
              fontWeight="700"
              opacity="0.85"
            >
              {c.domain} ({c.count})
            </text>
          </g>
        ))}

        {visibleEdges.map(({ edge: e, p1, p2 }, i) => {
          const isFocus = spotlightKey && (e.src === spotlightKey || e.dst === spotlightKey);
          const opacity = spotlightKey
            ? isFocus
              ? 0.85
              : 0.05
            : e.kind === 'load_next'
              ? 0.28
              : 0.14;
          const stroke =
            e.kind === 'load_next' ? '#6366f1' : e.kind === 'supersedes' ? '#f59e0b' : '#94a3b8';
          return (
            <line
              key={i}
              x1={p1.x}
              y1={p1.y}
              x2={p2.x}
              y2={p2.y}
              stroke={stroke}
              strokeWidth={isFocus ? 2.1 : e.kind === 'load_next' ? 1.1 : 0.75}
              strokeOpacity={opacity}
            />
          );
        })}

        {visibleNodes.map((n) => {
          const p = layout.pos.get(n.key)!;
          const isMatch =
            q.length > 0 &&
            (n.key.toLowerCase().includes(q) || n.title.toLowerCase().includes(q));
          const dimmed =
            (spotlightKey && !spotlightNeighbors.has(n.key)) || (q.length > 0 && !isMatch);
          const radius = n.is_init
            ? 10
            : n.layer === 'abstract'
              ? 8.5
              : Math.min(8, 4.2 + Math.sqrt(n.degree) * 0.85);
          const col = domainColor(n.domain);
          const showLabel = spotlightKey
            ? n.key === spotlightKey || spotlightNeighbors.has(n.key)
            : n.is_init || isMatch || mapZoom >= 1.5;

          return (
            <g
              key={n.key}
              data-node="true"
              transform={`translate(${p.x}, ${p.y})`}
              style={{
                cursor: 'pointer',
                opacity: dimmed ? 0.18 : n.status === 'superseded' ? 0.45 : 1,
              }}
              onClick={(ev) => {
                ev.stopPropagation();
                onSpotlight(n.key);
              }}
              onDoubleClick={(ev) => {
                ev.stopPropagation();
                onOpenMemory(n.key);
              }}
            >
              {n.is_init && (
                <circle r={radius + 5} fill="none" stroke={col} strokeWidth="2" strokeOpacity="0.45" />
              )}
              {isMatch && (
                <circle r={radius + 7} fill="none" stroke="#f43f5e" strokeWidth="2.5" />
              )}
              <circle
                r={radius}
                fill={col}
                stroke={n.key === spotlightKey ? '#ffffff' : 'rgba(255,255,255,0.65)'}
                strokeWidth={n.key === spotlightKey ? 2.5 : 1}
              />
              {showLabel && (
                <text
                  y={radius + 12}
                  textAnchor="middle"
                  fontSize={n.is_init || n.key === spotlightKey ? '10.5' : '9'}
                  fontWeight={n.is_init || n.key === spotlightKey ? '600' : '400'}
                  fill="currentColor"
                >
                  {n.key.length > 34 ? `${n.key.slice(0, 32)}…` : n.key}
                </text>
              )}
            </g>
          );
        })}
      </g>
    </svg>
  );
}

interface ConstellationMapPanelProps {
  overview: GraphOverviewResponse | null;
  domainFilter: string;
  edgeFilter: 'all' | 'load_next' | 'related' | 'supersedes';
  mapSearch: string;
  spotlightKey: string | null;
  spotlightNeighbors: Set<string>;
  mapPan: { x: number; y: number };
  mapZoom: number;
  mapDragRef: MutableRefObject<{ sx: number; sy: number; ox: number; oy: number } | null>;
  layout: ConstellationLayout;
  visibleNodes: GraphOverviewNode[];
  visibleEdges: VisibleEdgeItem[];
  onDomainFilterChange: (dom: string) => void;
  onEdgeFilterChange: (filter: 'all' | 'load_next' | 'related' | 'supersedes') => void;
  onMapSearchChange: (val: string) => void;
  onSpotlightChange: (key: string | null) => void;
  onPanChange: (pan: { x: number; y: number }) => void;
  onZoomChange: Dispatch<SetStateAction<number>>;
  onResetView: () => void;
  onWalkNode: (key: string) => void;
  onOpenMemory: (key: string) => void;
}

export function ConstellationMapPanel(props: ConstellationMapPanelProps) {
  const spotlightNode =
    props.spotlightKey && props.overview
      ? props.overview.nodes.find((n) => n.key === props.spotlightKey) ?? null
      : null;

  return (
    <div className="relative flex flex-1 flex-col overflow-hidden">
      <ConstellationToolbar
        overview={props.overview}
        domainFilter={props.domainFilter}
        edgeFilter={props.edgeFilter}
        mapSearch={props.mapSearch}
        mapZoom={props.mapZoom}
        onDomainFilterChange={props.onDomainFilterChange}
        onEdgeFilterChange={props.onEdgeFilterChange}
        onMapSearchChange={props.onMapSearchChange}
        onZoomChange={props.onZoomChange}
        onResetView={props.onResetView}
      />

      <div
        className="canvas-dot-grid relative flex-1 cursor-grab overflow-hidden active:cursor-grabbing"
        onPointerDown={(e) => {
          if ((e.target as HTMLElement).closest('[data-node]')) return;
          props.onSpotlightChange(null);
          props.mapDragRef.current = {
            sx: e.clientX,
            sy: e.clientY,
            ox: props.mapPan.x,
            oy: props.mapPan.y,
          };
        }}
        onPointerMove={(e) => {
          const d = props.mapDragRef.current;
          if (!d) return;
          props.onPanChange({ x: d.ox + (e.clientX - d.sx), y: d.oy + (e.clientY - d.sy) });
        }}
        onPointerUp={() => (props.mapDragRef.current = null)}
        onPointerLeave={() => (props.mapDragRef.current = null)}
      >
        <ConstellationSvg
          layout={props.layout}
          visibleEdges={props.visibleEdges}
          visibleNodes={props.visibleNodes}
          spotlightKey={props.spotlightKey}
          spotlightNeighbors={props.spotlightNeighbors}
          mapSearch={props.mapSearch}
          mapPan={props.mapPan}
          mapZoom={props.mapZoom}
          onSpotlight={props.onSpotlightChange}
          onOpenMemory={props.onOpenMemory}
        />

        {spotlightNode && (
          <SpotlightHud
            node={spotlightNode}
            onWalkNode={props.onWalkNode}
            onOpenMemory={props.onOpenMemory}
          />
        )}

        <div className="pointer-events-none absolute bottom-3 left-3 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)]/90 px-2.5 py-1 text-[11px] text-[var(--ink-muted)]">
          Click a node to spotlight its 1-hop neighborhood · Double-click to inspect memory · Drag
          background to pan
        </div>
      </div>
    </div>
  );
}
