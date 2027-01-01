import { ArrowRight, ArrowUp, FileCode2, GitBranch, Link2, Tag } from 'lucide-react';
import type { MemoryRecord } from '../../types';
import type { GroupedMemoryEdges } from './inspectorTypes';

interface InspectorAliasesCardProps {
  activeMemory: MemoryRecord;
}

export function InspectorAliasesCard({ activeMemory }: InspectorAliasesCardProps) {
  if (activeMemory.aliases.length === 0) return null;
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
            className="inline-flex items-center rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 text-xs"
          >
            {a}
          </span>
        ))}
      </div>
    </div>
  );
}

interface InspectorEdgesCardProps {
  activeMemory: MemoryRecord;
  parents: string[];
  groupedEdges: GroupedMemoryEdges;
  onOpenMemory: (key: string) => void;
  onOpenSkill?: (uri: string) => void;
}

function OtherEdgesSection({
  edges,
  onOpenSkill,
}: {
  edges: GroupedMemoryEdges['other'];
  onOpenSkill?: (uri: string) => void;
}) {
  if (edges.length === 0) return null;
  return (
    <div>
      <div className="text-[11px] font-medium text-sky-600 dark:text-sky-400">
        assets &amp; skills ({edges.length})
      </div>
      <div className="mt-1 flex flex-wrap gap-1.5">
        {edges.map((e) =>
          e.kind === 'routes_skill' && onOpenSkill ? (
            <button
              key={`${e.kind}:${e.dst_id}`}
              type="button"
              onClick={() => onOpenSkill(e.dst_id)}
              className="font-mono-code inline-flex items-center gap-1 rounded-md border border-sky-500/30 bg-sky-500/10 px-2 py-0.5 text-[11px] text-sky-700 hover:bg-sky-500/20 dark:text-sky-300"
            >
              <span>{e.kind}:</span>
              <span>{e.dst_id}</span>
            </button>
          ) : (
            <span
              key={`${e.kind}:${e.dst_id}`}
              className="font-mono-code inline-flex items-center gap-1 rounded-md border border-sky-500/30 bg-sky-500/10 px-2 py-0.5 text-[11px] text-sky-700 dark:text-sky-300"
            >
              <span>{e.kind}:</span>
              <span>{e.dst_id}</span>
            </span>
          )
        )}
      </div>
    </div>
  );
}

export function InspectorEdgesCard({
  activeMemory,
  parents,
  groupedEdges,
  onOpenMemory,
  onOpenSkill,
}: InspectorEdgesCardProps) {
  if (activeMemory.edges.length === 0 && parents.length === 0) return null;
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
              <button
                key={`parent:${parentKey}`}
                type="button"
                onClick={() => onOpenMemory(parentKey)}
                className="font-mono-code inline-flex items-center gap-1 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-2 py-0.5 text-[11px] text-emerald-800 hover:bg-emerald-500/20 dark:text-emerald-300"
              >
                <ArrowUp className="h-3 w-3" /> {parentKey}
              </button>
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
      <OtherEdgesSection edges={groupedEdges.other} onOpenSkill={onOpenSkill} />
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
                  onClick={() => onOpenSkill?.(sk)}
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
