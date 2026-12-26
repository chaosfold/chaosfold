import { Clock } from 'lucide-react';
import { formatUpdatedMeta } from '../../lib/api';
import { readinessBadgeMeta, type DagPositionedNode } from '../../lib/workstreamDag';

interface DagNodeCardProps {
  item: DagPositionedNode;
  compact: boolean;
  dimmed: boolean;
  onOpenWorkstream: (slug: string) => void;
  onHoverChange: (nodeId: string | null) => void;
}

export function DagNodeCard({
  item: { node, x, y, w, h },
  compact,
  dimmed,
  onOpenWorkstream,
  onHoverChange,
}: DagNodeCardProps) {
  const meta = readinessBadgeMeta(node.readiness);
  const totalTodos = node.open_todos_count + node.done_todos_count;
  const pct = totalTodos > 0 ? Math.round((node.done_todos_count / totalTodos) * 100) : 0;
  const updatedMeta = formatUpdatedMeta(node.updated_at);

  return (
    <button
      type="button"
      aria-label={`Open sub-workstream ${node.title}`}
      onClick={() => onOpenWorkstream(node.slug)}
      onMouseEnter={() => onHoverChange(node.id)}
      onMouseLeave={() => onHoverChange(null)}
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
}
