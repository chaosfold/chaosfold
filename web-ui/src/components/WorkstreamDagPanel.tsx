import { useMemo, useState } from 'react';
import { Clock, GitBranch, Maximize2, PlayCircle } from 'lucide-react';
import { formatUpdatedMeta } from '../lib/api';
import {
  computeDagLayout,
  getConnectedDagIds,
  readinessBadgeMeta,
} from '../lib/workstreamDag';
import type { WorkstreamSubDag } from '../types';

export interface WorkstreamDagPanelProps {
  dag: WorkstreamSubDag;
  compact?: boolean;
  onOpenWorkstream: (slug: string) => void;
  onExpandFull?: () => void;
}

export function WorkstreamDagPanel({
  dag,
  compact = false,
  onOpenWorkstream,
  onExpandFull,
}: WorkstreamDagPanelProps) {
  const [hoveredNodeId, setHoveredNodeId] = useState<string | null>(null);
  const layout = useMemo(() => computeDagLayout(dag, compact), [dag, compact]);
  const highlightedIds = useMemo(
    () => (hoveredNodeId ? getConnectedDagIds(dag, hoveredNodeId) : null),
    [dag, hoveredNodeId]
  );

  return (
    <section
      aria-label="Workstream Execution DAG"
      className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2 text-xs">
          <span className="inline-flex items-center gap-1.5 font-semibold uppercase tracking-wider text-indigo-600 dark:text-indigo-400">
            <GitBranch className="h-3.5 w-3.5" />
            Execution DAG ({dag.counts.total})
          </span>
          <span className="rounded-full bg-emerald-500/15 px-2 py-0.5 text-[10px] font-medium text-emerald-700 dark:text-emerald-300">
            {dag.counts.done} done
          </span>
          <span className="rounded-full bg-indigo-500/15 px-2 py-0.5 text-[10px] font-medium text-indigo-700 dark:text-indigo-300">
            {dag.counts.running} running
          </span>
          {dag.counts.ready > 0 && (
            <span className="inline-flex items-center gap-1 rounded-full bg-violet-500/15 px-2 py-0.5 text-[10px] font-semibold text-violet-700 dark:text-violet-300">
              <PlayCircle className="h-3 w-3" />
              {dag.counts.ready} ready
            </span>
          )}
          {dag.counts.waiting > 0 && (
            <span className="rounded-full bg-amber-500/15 px-2 py-0.5 text-[10px] font-medium text-amber-800 dark:text-amber-300">
              {dag.counts.waiting} waiting
            </span>
          )}
        </div>
        <div className="flex items-center gap-2">
          {dag.ready_to_launch.length > 0 && (
            <span className="font-mono-code text-[10px] text-violet-700 dark:text-violet-300">
              Ready: {dag.ready_to_launch.join(', ')}
            </span>
          )}
          {compact && onExpandFull && (
            <button
              type="button"
              onClick={onExpandFull}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1 text-[11px] font-medium text-[var(--ink-secondary)] hover:border-indigo-400 hover:text-indigo-600"
            >
              <Maximize2 className="h-3 w-3" /> Full DAG
            </button>
          )}
        </div>
      </div>

      <div className="mt-3 overflow-x-auto rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70">
        <div
          className="relative"
          style={{ width: layout.width, height: layout.height }}
        >
          {/* Wave column headers */}
          {Array.from({ length: layout.waveCount }, (_, w) => (
            <div
              key={w}
              style={{
                left: layout.pad + w * (layout.colWidth + layout.colGap),
                top: layout.pad,
                width: layout.colWidth,
              }}
              className="absolute text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]"
            >
              Wave {w + 1}
            </div>
          ))}

          {/* Directed SVG dependency edges */}
          <svg
            width={layout.width}
            height={layout.height}
            className="pointer-events-none absolute inset-0"
            aria-hidden="true"
          >
            <defs>
              <marker
                id="dag-arrow-done"
                viewBox="0 0 10 10"
                refX="8"
                refY="5"
                markerWidth="6"
                markerHeight="6"
                orient="auto-start-reverse"
              >
                <path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="#10b981" />
              </marker>
              <marker
                id="dag-arrow-wait"
                viewBox="0 0 10 10"
                refX="8"
                refY="5"
                markerWidth="6"
                markerHeight="6"
                orient="auto-start-reverse"
              >
                <path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="#94a3b8" />
              </marker>
              <marker
                id="dag-arrow-hi"
                viewBox="0 0 10 10"
                refX="8"
                refY="5"
                markerWidth="6"
                markerHeight="6"
                orient="auto-start-reverse"
              >
                <path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="#6366f1" />
              </marker>
            </defs>
            {layout.edges.map(({ edge, path }) => {
              const isHighlighted =
                highlightedIds !== null &&
                highlightedIds.has(edge.from_id) &&
                highlightedIds.has(edge.to_id);
              const dimmed = highlightedIds !== null && !isHighlighted;
              const stroke = isHighlighted
                ? '#6366f1'
                : edge.satisfied
                  ? '#10b981'
                  : '#94a3b8';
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

          {/* Interactive DAG node cards */}
          {layout.nodes.map(({ node, x, y, w, h }) => {
            const meta = readinessBadgeMeta(node.readiness);
            const totalTodos = node.open_todos_count + node.done_todos_count;
            const pct = totalTodos > 0 ? Math.round((node.done_todos_count / totalTodos) * 100) : 0;
            const dimmed = highlightedIds !== null && !highlightedIds.has(node.id);
            const updatedMeta = formatUpdatedMeta(node.updated_at);
            return (
              <button
                key={node.id}
                type="button"
                aria-label={`Open sub-workstream ${node.title}`}
                onClick={() => onOpenWorkstream(node.slug)}
                onMouseEnter={() => setHoveredNodeId(node.id)}
                onMouseLeave={() => setHoveredNodeId(null)}
                style={{ left: x, top: y, width: w, height: h }}
                className={`absolute flex flex-col justify-between rounded-xl border p-2.5 text-left transition hover:border-indigo-500 hover:shadow-sm ${meta.cardCls} ${
                  dimmed ? 'opacity-35' : 'opacity-100'
                }`}
              >
                <div>
                  <div className="flex items-center justify-between gap-1.5">
                    <span className={`shrink-0 rounded-full px-1.5 py-0.5 text-[9px] font-semibold ${meta.pillCls}`}>
                      {meta.label}
                    </span>
                    <span
                      title={updatedMeta.full}
                      className="inline-flex shrink-0 items-center gap-0.5 text-[9px] text-[var(--ink-muted)]"
                    >
                      <Clock className="h-2.5 w-2.5" />
                      {updatedMeta.short}
                    </span>
                  </div>
                  <div className="mt-1 truncate text-xs font-semibold text-[var(--ink-primary)]">
                    {node.title}
                  </div>
                  {!compact && node.goal && (
                    <p className="mt-0.5 line-clamp-1 text-[10px] text-[var(--ink-secondary)]">
                      {node.goal}
                    </p>
                  )}
                </div>

                <div className="space-y-1">
                  {node.waiting_on_slugs.length > 0 && (
                    <div className="truncate font-mono-code text-[9px] text-amber-800 dark:text-amber-300">
                      Wait: {node.waiting_on_slugs.join(', ')}
                    </div>
                  )}
                  <div className="flex items-center justify-between gap-2 text-[9px] text-[var(--ink-muted)]">
                    <span className="truncate font-mono-code">{node.slug}</span>
                    {totalTodos > 0 && (
                      <span className="shrink-0 tabular-nums font-medium text-[var(--ink-secondary)]">
                        {node.done_todos_count}/{totalTodos} ({pct}%)
                      </span>
                    )}
                  </div>
                </div>
              </button>
            );
          })}
        </div>
      </div>
    </section>
  );
}
