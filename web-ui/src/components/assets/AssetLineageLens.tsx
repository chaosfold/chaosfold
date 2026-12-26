import { ArrowRight, Sparkles } from 'lucide-react';
import type { AssetRecord, RecipeRecord } from '../../types';

export function AssetLineageLens({
  upstreamSources,
  visibleAssets,
  linkedMemoriesByUri,
  recipes,
  onInspectAsset,
  onOpenMemory,
  onOpenRecipeSql,
}: {
  upstreamSources: string[];
  visibleAssets: AssetRecord[];
  linkedMemoriesByUri: Record<string, string[]>;
  recipes: RecipeRecord[];
  onInspectAsset: (a: AssetRecord) => void;
  onOpenMemory: (key: string) => void;
  onOpenRecipeSql: (sql: string) => void;
}) {
  return (
    <div className="flex-1 overflow-y-auto p-6">
      <div className="mx-auto max-w-6xl space-y-4">
        <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 text-xs text-[var(--ink-secondary)]">
          <span className="font-semibold text-[var(--ink-primary)]">Asset Lineage & Semantic Governance Flow:</span>{' '}
          Upstream sources flow into zero-copy Data Assets & Collections governed by Control Plane Memories, and crystallize into reproducible SQL Recipes.
        </div>

        <div className="grid gap-4 lg:grid-cols-11 lg:items-start">
          <div className="space-y-2 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 lg:col-span-3">
            <div className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
              Upstream Sources ({upstreamSources.length})
            </div>
            {upstreamSources.length === 0 ? (
              <div className="rounded-xl border border-dashed border-[var(--border-hairline)] p-3 text-[11px] text-[var(--ink-muted)]">
                No upstream <code className="font-mono-code">derived_from</code> links declared yet. Edit a Data Card to connect lineage.
              </div>
            ) : (
              upstreamSources.map((src) => (
                <div
                  key={src}
                  className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-2 font-mono-code text-[11px] break-all"
                >
                  {src}
                </div>
              ))
            )}
          </div>

          <div className="hidden justify-center pt-10 text-[var(--ink-muted)] lg:flex lg:col-span-1">
            <ArrowRight className="h-5 w-5" />
          </div>

          <div className="space-y-2 rounded-2xl border border-indigo-500/30 bg-[var(--bg-surface)] p-4 lg:col-span-4">
            <div className="text-xs font-semibold uppercase tracking-wider text-indigo-700 dark:text-indigo-300">
              Data Assets & Governing Rules ({visibleAssets.length})
            </div>
            {visibleAssets.map((a) => {
              const rules = linkedMemoriesByUri[a.uri] ?? [];
              return (
                <div
                  key={a.id}
                  className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3 text-xs"
                >
                  <button
                    onClick={() => onInspectAsset(a)}
                    className="flex w-full items-center justify-between gap-2 text-left hover:text-indigo-600"
                  >
                    <span className="truncate font-semibold">{a.title}</span>
                    <span className="shrink-0 rounded bg-sky-500/15 px-1.5 py-0.5 text-[10px] text-sky-700 dark:text-sky-300">
                      {a.descriptor.granularity}
                    </span>
                  </button>
                  <div className="mt-0.5 truncate font-mono-code text-[10px] text-[var(--ink-muted)]">
                    {a.uri}
                  </div>
                  {rules.length > 0 && (
                    <div className="mt-2 flex flex-wrap gap-1">
                      {rules.map((mk) => (
                        <button
                          key={mk}
                          onClick={() => onOpenMemory(mk)}
                          className="inline-flex items-center gap-1 rounded-full bg-amber-500/15 px-2 py-0.5 font-mono-code text-[10px] text-amber-800 hover:underline dark:text-amber-300"
                        >
                          <Sparkles className="h-2.5 w-2.5" /> {mk}
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              );
            })}
          </div>

          <div className="hidden justify-center pt-10 text-[var(--ink-muted)] lg:flex lg:col-span-1">
            <ArrowRight className="h-5 w-5" />
          </div>

          <div className="space-y-2 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 lg:col-span-2">
            <div className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
              SQL Recipes ({recipes.length})
            </div>
            {recipes.length === 0 ? (
              <div className="rounded-xl border border-dashed border-[var(--border-hairline)] p-3 text-[11px] text-[var(--ink-muted)]">
                No saved SQL recipes yet.
              </div>
            ) : (
              recipes.map((r) => (
                <button
                  key={r.id}
                  onClick={() => onOpenRecipeSql(r.body)}
                  className="w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2.5 text-left text-xs hover:border-indigo-400"
                >
                  <div className="font-semibold">{r.title}</div>
                  <div className="mt-0.5 truncate font-mono-code text-[10px] text-[var(--ink-muted)]">
                    {r.tier}
                  </div>
                </button>
              ))
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
