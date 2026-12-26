import { AlertTriangle, ArrowRight, GitBranch } from 'lucide-react';
import type { GoverningRouterBrief, MemoryRecord } from '../../types';

interface InspectorGuardBannersProps {
  activeMemory: MemoryRecord;
  supersededBy: string[];
  governingRouters: GoverningRouterBrief[];
  reachableFromInit: boolean;
  suggestedParents: string[];
  attachParentKey: string;
  saving: boolean;
  onAttachParentKeyChange: (val: string) => void;
  onAttachParent: (m: MemoryRecord) => void;
  onOpenMemory: (key: string) => void;
}

export function InspectorGuardBanners({
  activeMemory,
  supersededBy,
  governingRouters,
  reachableFromInit,
  suggestedParents,
  attachParentKey,
  saving,
  onAttachParentKeyChange,
  onAttachParent,
  onOpenMemory,
}: InspectorGuardBannersProps) {
  return (
    <>
      {supersededBy.length > 0 && (
        <div className="space-y-2 rounded-xl border border-rose-500/40 bg-rose-500/10 p-3.5">
          <div className="flex items-center gap-1.5 text-xs font-semibold text-rose-800 dark:text-rose-200">
            <AlertTriangle className="h-4 w-4 shrink-0" />
            Superseded by Newer Memory
          </div>
          <div className="flex flex-wrap items-center gap-1.5">
            {supersededBy.map((newerKey) => (
              <button
                key={newerKey}
                type="button"
                onClick={() => onOpenMemory(newerKey)}
                className="font-mono-code inline-flex items-center gap-1 rounded-md border border-rose-500/40 bg-[var(--bg-surface)] px-2.5 py-0.5 text-xs font-medium text-rose-700 hover:bg-rose-500/15 dark:text-rose-300"
              >
                <ArrowRight className="h-3 w-3" /> {newerKey}
              </button>
            ))}
          </div>
        </div>
      )}

      {governingRouters.length > 0 && (
        <div className="space-y-2 rounded-xl border border-emerald-500/25 bg-emerald-500/[0.06] px-4 py-3">
          <div className="text-[11px] font-semibold uppercase tracking-wider text-emerald-700 dark:text-emerald-400">
            Governing Router Guardrail
          </div>
          {governingRouters.map((router) => (
            <div key={router.key} className="space-y-0.5">
              <button
                type="button"
                onClick={() => onOpenMemory(router.key)}
                className="font-mono-code inline-flex items-center gap-1 text-xs font-semibold text-emerald-800 hover:underline dark:text-emerald-300"
              >
                <GitBranch className="h-3 w-3" /> {router.key} — {router.title}
              </button>
              {router.description && (
                <p className="text-xs leading-relaxed text-[var(--ink-secondary)]">
                  {router.description}
                </p>
              )}
            </div>
          ))}
        </div>
      )}

      {activeMemory.status === 'active' && !reachableFromInit && (
        <div className="space-y-2 rounded-xl border border-amber-500/40 bg-amber-500/10 p-3.5">
          <div className="flex items-center gap-1.5 text-xs font-semibold text-amber-800 dark:text-amber-200">
            <AlertTriangle className="h-4 w-4 shrink-0" />
            Unreachable Graph Island (invisible to Graph-First Navigate)
          </div>
          <p className="text-xs text-amber-800/90 dark:text-amber-200/90">
            Attach this memory under an existing <code className="font-mono-code">init_set</code>{' '}
            router via a <code className="font-mono-code">load_next</code> edge so agents can
            discover it cleanly.
          </p>
          <div className="flex flex-wrap items-center gap-2">
            {suggestedParents.length > 0 ? (
              <select
                aria-label="Attach parent router"
                value={attachParentKey}
                onChange={(e) => onAttachParentKeyChange(e.target.value)}
                className="font-mono-code flex-1 rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-1 text-xs"
              >
                {suggestedParents.map((p) => (
                  <option key={p} value={p}>
                    {p}
                  </option>
                ))}
              </select>
            ) : (
              <input
                aria-label="Attach parent router"
                value={attachParentKey}
                onChange={(e) => onAttachParentKeyChange(e.target.value)}
                placeholder="Parent router key (e.g. personal.mental-models)…"
                className="font-mono-code flex-1 rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-1 text-xs"
              />
            )}
            <button
              disabled={saving || !attachParentKey.trim()}
              onClick={() => onAttachParent(activeMemory)}
              className="rounded-md bg-amber-600 px-3 py-1 text-xs font-semibold text-white hover:bg-amber-500 disabled:opacity-50"
            >
              Attach Parent
            </button>
          </div>
        </div>
      )}

      {activeMemory.description && (
        <div className="rounded-xl border border-indigo-500/20 bg-indigo-500/[0.06] px-4 py-3">
          <div className="text-[11px] font-semibold uppercase tracking-wider text-indigo-600 dark:text-indigo-400">
            Description (Graph-First Routing Summary)
          </div>
          <p className="mt-1 text-sm leading-relaxed text-[var(--ink-primary)]">
            {activeMemory.description}
          </p>
        </div>
      )}
    </>
  );
}
