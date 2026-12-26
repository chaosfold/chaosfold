import { useMemo, useState } from 'react';
import { GitBranch, Maximize2, PlayCircle } from 'lucide-react';
import { computeDagLayout, getConnectedDagIds } from '../lib/workstreamDag';
import type { WorkstreamSubDag } from '../types';
import { DagEdgesSvg } from './workstreams/DagEdgesSvg';
import { DagNodeCard } from './workstreams/DagNodeCard';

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
        <div className="relative" style={{ width: layout.width, height: layout.height }}>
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
          <DagEdgesSvg layout={layout} highlightedIds={highlightedIds} />
          {layout.nodes.map((item) => (
            <DagNodeCard
              key={item.node.id}
              item={item}
              compact={compact}
              dimmed={highlightedIds !== null && !highlightedIds.has(item.node.id)}
              onOpenWorkstream={onOpenWorkstream}
              onHoverChange={setHoveredNodeId}
            />
          ))}
        </div>
      </div>
    </section>
  );
}
