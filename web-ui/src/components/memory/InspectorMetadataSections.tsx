import { ArrowRight, ArrowUp, FileCode2, GitBranch, Link2, Plus, Tag, X } from 'lucide-react';
import type { MemoryRecord } from '../../types';
import type { GroupedMemoryEdges } from './inspectorTypes';

interface InspectorAliasesCardProps {
  activeMemory: MemoryRecord;
  newAlias: string;
  aliasBusy?: boolean;
  onNewAliasChange: (val: string) => void;
  onAddAlias: (m: MemoryRecord) => void;
  onRemoveAlias: (m: MemoryRecord, alias: string) => void;
}

export function InspectorAliasesCard({
  activeMemory,
  newAlias,
  aliasBusy = false,
  onNewAliasChange,
  onAddAlias,
  onRemoveAlias,
}: InspectorAliasesCardProps) {
  return (
    <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-3.5">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-1.5 text-xs font-semibold text-[var(--ink-secondary)]">
          <Tag className="h-3.5 w-3.5" /> White-Box Search Aliases ({activeMemory.aliases.length})
        </div>
      </div>
      <div className="mt-2 flex flex-wrap gap-1.5">
        {activeMemory.aliases.map((a) => (
          <span
            key={a}
            className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 text-xs"
          >
            {a}
            <button
              disabled={aliasBusy}
              onClick={() => onRemoveAlias(activeMemory, a)}
              className="text-[var(--ink-muted)] hover:text-rose-500 disabled:opacity-40"
              title="Remove alias"
            >
              <X className="h-3 w-3" />
            </button>
          </span>
        ))}
        {activeMemory.aliases.length === 0 && (
          <span className="text-xs text-[var(--ink-muted)]">
            No search aliases yet — add multilingual or synonym triggers to improve white-box
            recall.
          </span>
        )}
      </div>
      <div className="mt-2.5 flex gap-1.5">
        <input
          value={newAlias}
          onChange={(e) => onNewAliasChange(e.target.value)}
          onKeyDown={(e) => e.key === 'Enter' && !aliasBusy && onAddAlias(activeMemory)}
          placeholder="Add search alias (e.g. cache-invalidation, auth-flow)…"
          className="flex-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs"
        />
        <button
          disabled={aliasBusy}
          onClick={() => onAddAlias(activeMemory)}
          className="inline-flex items-center gap-1 rounded-md bg-[var(--ink-primary)] px-2.5 py-1 text-xs font-medium text-[var(--bg-surface)] hover:opacity-90 disabled:opacity-40"
        >
          <Plus className="h-3 w-3" /> Add
        </button>
      </div>
    </div>
  );
}

interface InspectorEdgesCardProps {
  activeMemory: MemoryRecord;
  parents: string[];
  groupedEdges: GroupedMemoryEdges;
  newEdgeKind: string;
  newEdgeDst: string;
  onEdgeKindChange: (val: string) => void;
  onEdgeDstChange: (val: string) => void;
  onAddEdge: (m: MemoryRecord) => void;
  onDetachParent: (m: MemoryRecord, parentKey: string) => void;
  onOpenMemory: (key: string) => void;
}

export function InspectorEdgesCard({
  activeMemory,
  parents,
  groupedEdges,
  newEdgeKind,
  newEdgeDst,
  onEdgeKindChange,
  onEdgeDstChange,
  onAddEdge,
  onDetachParent,
  onOpenMemory,
}: InspectorEdgesCardProps) {
  return (
    <div className="space-y-2.5 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-3.5">
      <div className="flex items-center gap-1.5 text-xs font-semibold text-[var(--ink-secondary)]">
        <GitBranch className="h-3.5 w-3.5" /> Graph Edges (
        {activeMemory.edges.length + parents.length})
      </div>
      {parents.length > 0 && (
        <div>
          <div className="text-[11px] font-medium text-emerald-700 dark:text-emerald-400">
            parents ({parents.length})
          </div>
          <div className="mt-1 flex flex-wrap gap-1.5">
            {parents.map((parentKey) => (
              <span
                key={`parent:${parentKey}`}
                className="font-mono-code inline-flex items-center gap-1 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-2 py-0.5 text-[11px] text-emerald-800 dark:text-emerald-300"
              >
                <button
                  type="button"
                  onClick={() => onOpenMemory(parentKey)}
                  className="inline-flex items-center gap-1 hover:underline"
                >
                  <ArrowUp className="h-3 w-3" /> {parentKey}
                </button>
                <button
                  type="button"
                  onClick={() => onDetachParent(activeMemory, parentKey)}
                  className="ml-0.5 text-emerald-700/70 hover:text-rose-500 dark:text-emerald-300/70"
                  title={`Detach parent ${parentKey}`}
                >
                  <X className="h-3 w-3" />
                </button>
              </span>
            ))}
          </div>
        </div>
      )}
      {groupedEdges.load_next.length > 0 && (
        <div>
          <div className="text-[11px] font-medium text-indigo-600 dark:text-indigo-400">
            load_next ({groupedEdges.load_next.length})
          </div>
          <div className="mt-1 flex flex-wrap gap-1.5">
            {groupedEdges.load_next.map((e) => (
              <button
                key={`${e.kind}:${e.dst_id}`}
                onClick={() => onOpenMemory(e.dst_id)}
                className="font-mono-code inline-flex items-center gap-1 rounded-md border border-indigo-500/30 bg-indigo-500/10 px-2 py-0.5 text-[11px] text-indigo-700 hover:bg-indigo-500/20 dark:text-indigo-300"
              >
                <ArrowRight className="h-3 w-3" /> {e.dst_id}
              </button>
            ))}
          </div>
        </div>
      )}
      {groupedEdges.related.length > 0 && (
        <div>
          <div className="text-[11px] font-medium text-[var(--ink-secondary)]">
            related ({groupedEdges.related.length})
          </div>
          <div className="mt-1 flex flex-wrap gap-1.5">
            {groupedEdges.related.map((e) => (
              <button
                key={`${e.kind}:${e.dst_id}`}
                onClick={() => onOpenMemory(e.dst_id)}
                className="font-mono-code inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] hover:border-indigo-400"
              >
                <Link2 className="h-3 w-3 text-[var(--ink-muted)]" /> {e.dst_id}
              </button>
            ))}
          </div>
        </div>
      )}
      {groupedEdges.supersedes.length > 0 && (
        <div>
          <div className="text-[11px] font-medium text-amber-600 dark:text-amber-400">
            supersedes ({groupedEdges.supersedes.length})
          </div>
          <div className="mt-1 flex flex-wrap gap-1.5">
            {groupedEdges.supersedes.map((e) => (
              <button
                key={`${e.kind}:${e.dst_id}`}
                onClick={() => onOpenMemory(e.dst_id)}
                className="font-mono-code rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-0.5 text-[11px] text-amber-700 dark:text-amber-300"
              >
                {e.dst_id}
              </button>
            ))}
          </div>
        </div>
      )}
      <div className="flex gap-1.5 pt-1">
        <select
          value={newEdgeKind}
          onChange={(e) => onEdgeKindChange(e.target.value)}
          className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
        >
          <option value="load_next">load_next</option>
          <option value="parent">parent (↑ incoming)</option>
          <option value="related">related</option>
          <option value="supersedes">supersedes</option>
          <option value="governs_asset">governs_asset</option>
          <option value="routes_skill">routes_skill</option>
        </select>
        <input
          value={newEdgeDst}
          onChange={(e) => onEdgeDstChange(e.target.value)}
          onKeyDown={(e) => e.key === 'Enter' && onAddEdge(activeMemory)}
          placeholder="Target memory key or asset URI…"
          className="font-mono-code flex-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs"
        />
        <button
          onClick={() => onAddEdge(activeMemory)}
          className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs font-medium hover:bg-[var(--bg-subtle)]"
        >
          Link
        </button>
      </div>
    </div>
  );
}

interface InspectorLinksAndAnchorsProps {
  activeMemory: MemoryRecord;
  linkedSkills: string[];
  onOpenSkill?: (slug: string) => void;
}

export function InspectorLinksAndAnchors({
  activeMemory,
  linkedSkills,
  onOpenSkill,
}: InspectorLinksAndAnchorsProps) {
  return (
    <>
      {linkedSkills.length > 0 && (
        <div className="space-y-2 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-3.5">
          <div className="text-xs font-semibold text-[var(--ink-secondary)]">
            Linked Skills ({linkedSkills.length})
          </div>
          <div className="flex flex-wrap gap-1.5">
            {linkedSkills.map((sk) => {
              const slug = sk.replace(/^skill:\/\/[^/]+\//, '').replace(/^skill:\/\//, '');
              return (
                <button
                  key={sk}
                  type="button"
                  onClick={() => onOpenSkill?.(slug)}
                  className="font-mono-code inline-flex items-center gap-1 rounded-md border border-indigo-500/30 bg-indigo-500/10 px-2.5 py-0.5 text-xs font-medium text-indigo-700 hover:bg-indigo-500/20 dark:text-indigo-300"
                >
                  <ArrowRight className="h-3 w-3" /> {slug}
                </button>
              );
            })}
          </div>
        </div>
      )}

      {(activeMemory.related_files.length > 0 || activeMemory.related_symbols.length > 0) && (
        <div className="space-y-2 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-3.5">
          <div className="flex items-center gap-1.5 text-xs font-semibold text-[var(--ink-secondary)]">
            <FileCode2 className="h-3.5 w-3.5" /> Grounding Anchors
          </div>
          <div className="flex flex-wrap gap-1.5">
            {activeMemory.related_files.slice(0, 16).map((f) => (
              <span
                key={f}
                className="font-mono-code rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--ink-secondary)]"
              >
                {f}
              </span>
            ))}
            {activeMemory.related_symbols.slice(0, 16).map((s) => (
              <span
                key={s}
                className="font-mono-code rounded bg-sky-500/10 px-2 py-0.5 text-[11px] text-sky-700 dark:text-sky-300"
              >
                {s}
              </span>
            ))}
          </div>
        </div>
      )}
    </>
  );
}
