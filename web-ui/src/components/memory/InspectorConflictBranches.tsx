import { useState } from 'react';
import { AlertTriangle, ChevronDown, ChevronRight } from 'lucide-react';
import { formatShortDate } from '../../lib/api';
import type { MemoryConflictBranch, MemoryRecord } from '../../types';

interface InspectorConflictBranchesProps {
  activeMemory: MemoryRecord;
  editing?: boolean;
  onAppendConflict: (m: MemoryRecord, branch: MemoryConflictBranch) => void;
}

export function InspectorConflictBranches({
  activeMemory,
  editing = false,
  onAppendConflict,
}: InspectorConflictBranchesProps) {
  const branches = activeMemory.conflict_branches;
  const [expanded, setExpanded] = useState(true);
  if (!branches || branches.length === 0) return null;

  return (
    <div className="space-y-2.5 rounded-xl border border-amber-500/40 bg-amber-500/10 p-3.5">
      <div className="flex items-center justify-between gap-2">
        <button
          type="button"
          onClick={() => setExpanded((v) => !v)}
          className="flex items-center gap-1.5 text-xs font-semibold text-amber-800 dark:text-amber-200"
        >
          {editing ? (
            expanded ? (
              <ChevronDown className="h-3.5 w-3.5 shrink-0" />
            ) : (
              <ChevronRight className="h-3.5 w-3.5 shrink-0" />
            )
          ) : (
            <AlertTriangle className="h-4 w-4 shrink-0" />
          )}
          Concurrent Offline Edit Conflict ({branches.length})
        </button>
        <span className="text-[11px] text-amber-700 dark:text-amber-300">
          {editing ? 'Saving resolves all branches' : 'Save an edit to resolve'}
        </span>
      </div>
      {expanded && (
        <>
          <p className="text-xs text-amber-800/90 dark:text-amber-200/90">
            Another device edited this memory concurrently offline. The competing version is preserved
            below without data loss.
          </p>
          {branches.map((branch) => (
            <div
              key={branch.op_id}
              className="space-y-1.5 rounded-lg border border-amber-500/25 bg-[var(--bg-surface)] p-2.5 text-xs"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="font-mono-code text-[11px] text-[var(--ink-muted)]">
                  {branch.replica_id} · {formatShortDate(branch.updated_at)}
                </span>
                <button
                  type="button"
                  onClick={() => onAppendConflict(activeMemory, branch)}
                  className="rounded border border-amber-500/40 px-2 py-0.5 text-[11px] font-medium text-amber-800 hover:bg-amber-500/15 dark:text-amber-200"
                >
                  Append to Editor
                </button>
              </div>
              {branch.description && branch.description !== activeMemory.description && (
                <div className="rounded bg-amber-500/8 px-2 py-1 text-[11px] text-amber-900 dark:text-amber-200">
                  <span className="font-semibold">Description:</span> {branch.description}
                </div>
              )}
              <pre className="font-mono-code max-h-40 overflow-auto whitespace-pre-wrap rounded bg-[var(--bg-canvas)] p-2 text-[11px]">
                {branch.body}
              </pre>
            </div>
          ))}
        </>
      )}
    </div>
  );
}
