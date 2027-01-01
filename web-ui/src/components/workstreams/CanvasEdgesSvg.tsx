import type { CanvasCard, CanvasEdge } from '../../types';

interface CanvasEdgesSvgProps {
  edges: CanvasEdge[];
  cardById: Map<string, CanvasCard>;
  onRemoveEdge?: (edgeId: string) => void;
}

function computeEdgeGeometry(a: CanvasCard, b: CanvasCard, hasReciprocal = false) {
  const x1 = a.x + a.w / 2;
  const y1 = a.y + a.h / 2;
  const x2 = b.x + b.w / 2;
  const y2 = b.y + b.h / 2;
  const mxBase = (x1 + x2) / 2;
  const myBase = (y1 + y2) / 2;
  if (hasReciprocal) {
    const dx = x2 - x1;
    const dy = y2 - y1;
    const dist = Math.hypot(dx, dy);
    const offset = 22;
    let ox: number;
    let oy: number;
    if (dist < 1e-6) {
      const dir = a.id < b.id ? 1 : -1;
      ox = 0;
      oy = dir * offset;
    } else {
      ox = (-dy / dist) * offset;
      oy = (dx / dist) * offset;
    }
    const qx = mxBase + ox * 2;
    const qy = myBase + oy * 2;
    return {
      d: `M ${x1} ${y1} Q ${qx} ${qy} ${x2} ${y2}`,
      mx: mxBase + ox,
      my: myBase + oy,
    };
  }
  const cx = mxBase;
  return {
    d: `M ${x1} ${y1} C ${cx} ${y1}, ${cx} ${y2}, ${x2} ${y2}`,
    mx: mxBase,
    my: myBase,
  };
}

function hasReciprocalEdge(edges: CanvasEdge[], edge: CanvasEdge): boolean {
  return edges.some((other) => other.id !== edge.id && other.from === edge.to && other.to === edge.from);
}

export function CanvasEdgesSvg({ edges, cardById, onRemoveEdge }: CanvasEdgesSvgProps) {
  return (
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
        const { d } = computeEdgeGeometry(a, b, hasReciprocalEdge(edges, edge));
        return (
          <g key={edge.id} className="group">
            <path
              d={d}
              fill="none"
              stroke="#6366f1"
              strokeOpacity="0.45"
              strokeWidth="2"
              strokeDasharray="5 4"
              markerEnd="url(#wb-arrow)"
              className="transition-colors group-hover:stroke-rose-500"
            />
            {onRemoveEdge && (
              <path
                d={d}
                fill="none"
                stroke="transparent"
                strokeWidth="14"
                className="pointer-events-auto cursor-pointer"
                onPointerDown={(e) => e.stopPropagation()}
                onClick={(e) => {
                  e.stopPropagation();
                  onRemoveEdge(edge.id);
                }}
              >
                <title>Click to remove link</title>
              </path>
            )}
          </g>
        );
      })}
    </svg>
  );
}

export function CanvasEdgeControlsSvg({ edges, cardById, onRemoveEdge }: CanvasEdgesSvgProps) {
  if (!onRemoveEdge || edges.length === 0) return null;
  return (
    <svg
      className="pointer-events-none absolute -left-[2000px] -top-[2000px] z-20 h-[6000px] w-[6000px]"
      viewBox="-2000 -2000 6000 6000"
    >
      {edges.map((edge) => {
        const a = cardById.get(edge.from);
        const b = cardById.get(edge.to);
        if (!a || !b) return null;
        const { mx, my } = computeEdgeGeometry(a, b, hasReciprocalEdge(edges, edge));
        const edgeLabel = `Remove link from ${a.title} to ${b.title}`;
        return (
          <g
            key={edge.id}
            role="button"
            tabIndex={0}
            aria-label={edgeLabel}
            data-edge-id={edge.id}
            className="group pointer-events-auto cursor-pointer focus:outline-none"
            onPointerDown={(e) => e.stopPropagation()}
            onClick={(e) => {
              e.stopPropagation();
              onRemoveEdge(edge.id);
            }}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing) return;
              if (e.key === 'Enter' || e.key === ' ' || e.key === 'Delete' || e.key === 'Backspace') {
                e.preventDefault();
                e.stopPropagation();
                onRemoveEdge(edge.id);
              }
            }}
          >
            <title>Click to remove link</title>
            <circle
              cx={mx}
              cy={my}
              r="10"
              className="fill-[var(--bg-surface)] stroke-indigo-500/70 transition-colors group-hover:fill-rose-500 group-hover:stroke-rose-600"
              strokeWidth="1.5"
            />
            <path
              d={`M ${mx - 3.5} ${my - 3.5} L ${mx + 3.5} ${my + 3.5} M ${mx + 3.5} ${my - 3.5} L ${mx - 3.5} ${my + 3.5}`}
              className="stroke-indigo-600 transition-colors group-hover:stroke-white dark:stroke-indigo-300"
              strokeWidth="1.5"
              strokeLinecap="round"
            />
          </g>
        );
      })}
    </svg>
  );
}
