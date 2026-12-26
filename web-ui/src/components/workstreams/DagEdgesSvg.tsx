import type { DagLayoutResult } from '../../lib/workstreamDag';

interface DagEdgesSvgProps {
  layout: DagLayoutResult;
  highlightedIds: Set<string> | null;
}

const ARROW_MARKERS = [
  { id: 'dag-arrow-done', fill: '#10b981' },
  { id: 'dag-arrow-wait', fill: '#94a3b8' },
  { id: 'dag-arrow-hi', fill: '#6366f1' },
] as const;

export function DagEdgesSvg({ layout, highlightedIds }: DagEdgesSvgProps) {
  return (
    <svg
      width={layout.width}
      height={layout.height}
      className="pointer-events-none absolute inset-0"
      aria-hidden="true"
    >
      <defs>
        {ARROW_MARKERS.map((m) => (
          <marker
            key={m.id}
            id={m.id}
            viewBox="0 0 10 10"
            refX="8"
            refY="5"
            markerWidth="6"
            markerHeight="6"
            orient="auto-start-reverse"
          >
            <path d="M 0 1.5 L 9 5 L 0 8.5 z" fill={m.fill} />
          </marker>
        ))}
      </defs>
      {layout.edges.map(({ edge, path }) => {
        const isHighlighted =
          highlightedIds !== null &&
          highlightedIds.has(edge.from_id) &&
          highlightedIds.has(edge.to_id);
        const dimmed = highlightedIds !== null && !isHighlighted;
        const stroke = isHighlighted ? '#6366f1' : edge.satisfied ? '#10b981' : '#94a3b8';
        const marker = isHighlighted
          ? 'url(#dag-arrow-hi)'
          : edge.satisfied
            ? 'url(#dag-arrow-done)'
            : 'url(#dag-arrow-wait)';
        return (
          <path
            key={`${edge.from_id}->${edge.to_id}`}
            d={path}
            fill="none"
            stroke={stroke}
            strokeWidth={isHighlighted ? 2.4 : 1.8}
            strokeDasharray={edge.satisfied || isHighlighted ? undefined : '5 4'}
            opacity={dimmed ? 0.25 : 0.9}
            markerEnd={marker}
          />
        );
      })}
    </svg>
  );
}
