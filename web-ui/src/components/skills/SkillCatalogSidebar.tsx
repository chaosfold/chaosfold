import { Search } from 'lucide-react';
import { CLI_BIN } from '../../branding';
import { formatBytes, formatUpdatedMeta } from '../../lib/api';
import type { SkillSummary } from '../../types';

interface SkillCatalogSidebarProps {
  skills: SkillSummary[];
  query: string;
  includeInactive: boolean;
  selectedTarget: string | null;
  selectedSkillId?: string | null;
  onQueryChange: (q: string) => void;
  onToggleInactive: () => void;
  onSelectSkill: (target: string) => void;
}

export function SkillCatalogSidebar({
  skills,
  query,
  includeInactive,
  selectedTarget,
  selectedSkillId = null,
  onQueryChange,
  onToggleInactive,
  onSelectSkill,
}: SkillCatalogSidebarProps) {
  return (
    <aside
      aria-label="Skill catalog"
      className="flex max-h-56 w-full shrink-0 flex-col border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] lg:max-h-none lg:w-72 lg:border-b-0 lg:border-r"
    >
      <div className="space-y-2 border-b border-[var(--border-hairline)] p-3">
        <div className="relative">
          <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
          <input
            value={query}
            onChange={(e) => onQueryChange(e.target.value)}
            placeholder="Search skills, slugs, triggers…"
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs"
          />
        </div>
        <div className="flex items-center justify-between text-[11px]">
          <span className="text-[var(--ink-muted)]">Lifecycle</span>
          <button
            type="button"
            aria-pressed={includeInactive}
            onClick={onToggleInactive}
            className={`rounded-full px-2.5 py-0.5 font-medium transition ${
              includeInactive
                ? 'bg-indigo-600 text-white'
                : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
            }`}
          >
            {includeInactive ? 'Showing inactive' : 'Show inactive'}
          </button>
        </div>
      </div>

      <div className="flex-1 space-y-1 overflow-y-auto p-2">
        {skills.map((sk) => {
          const targetId = sk.skill_id || sk.uri || sk.slug;
          const active = selectedSkillId
            ? sk.skill_id === selectedSkillId
            : selectedTarget === sk.skill_id ||
              selectedTarget === sk.uri ||
              (selectedTarget === sk.slug &&
                !skills.some((other) => other.skill_id === selectedTarget || other.uri === selectedTarget));
          return (
            <button
              key={sk.skill_id}
              type="button"
              onClick={() => onSelectSkill(targetId)}
              className={`w-full rounded-xl p-2.5 text-left transition ${
                active
                  ? 'border border-indigo-500/35 bg-indigo-500/12'
                  : 'border border-transparent hover:bg-[var(--bg-canvas)]'
              }`}
            >
              <div className="flex items-center justify-between gap-2">
                <span className="truncate text-xs font-semibold">{sk.title}</span>
                <span className="font-mono-code shrink-0 rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-secondary)]">
                  {sk.version}
                </span>
              </div>
              <div className="mt-0.5 truncate font-mono-code text-[11px] text-[var(--ink-muted)]">
                {sk.slug}
              </div>
              <div className="mt-1.5 flex flex-wrap items-center gap-1.5 text-[10px] text-[var(--ink-muted)]">
                <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5">
                  {sk.file_count} file{sk.file_count === 1 ? '' : 's'} ·{' '}
                  {formatBytes(sk.total_bytes)}
                </span>
                <span
                  className={`rounded px-1.5 py-0.5 font-medium ${
                    sk.inline_portable
                      ? 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-300'
                      : 'bg-amber-500/12 text-amber-800 dark:text-amber-300'
                  }`}
                >
                  {sk.inline_portable ? 'Inline' : 'Local'}
                </span>
                {sk.materialized && (
                  <span className="rounded bg-sky-500/12 px-1.5 py-0.5 font-medium text-sky-700 dark:text-sky-300">
                    Cached
                  </span>
                )}
                {(sk.status === 'disabled' || sk.status === 'deprecated') && (
                  <span
                    className={`rounded px-1.5 py-0.5 font-semibold uppercase ${
                      sk.status === 'deprecated'
                        ? 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
                        : 'bg-amber-500/15 text-amber-800 dark:text-amber-300'
                    }`}
                  >
                    {sk.status}
                  </span>
                )}
                <span title={formatUpdatedMeta(sk.updated_at).full}>
                  {formatUpdatedMeta(sk.updated_at).short}
                </span>
              </div>
            </button>
          );
        })}
        {skills.length === 0 && (
          <div className="px-3 py-8 text-center text-xs text-[var(--ink-muted)]">
            No skills matched. Save a skill bundle via{' '}
            <code className="font-mono-code">{CLI_BIN} skill save &lt;dir&gt;</code>.
          </div>
        )}
      </div>
    </aside>
  );
}
