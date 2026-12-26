import type { CanvasCard, CanvasEdge } from '../../types';

interface CanvasEdgesSvgProps {
  edges: CanvasEdge[];
  cardById: Map<string, CanvasCard>;
}

export function CanvasEdgesSvg({ edges, cardById }: CanvasEdgesSvgProps) {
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
  );
}
