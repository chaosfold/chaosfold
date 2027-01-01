import { AlertTriangle, Play, Save, Sparkles, X } from 'lucide-react';
import { formatBytes } from '../../lib/api';
import type {
  CatalogTableInfo,
  MaterializeReport,
  RecipeRecord,
  SqlQueryResult,
} from '../../types';
import { LiveChartView, type UiSpecChart } from '../LiveChartView';
import type { EditingRecipeTarget } from './useSqlStudio';

function SqlStudioSidebar({
  catalog,
  recipes,
  studioError,
  onSelectCatalog,
  onSelectRecipe,
}: {
  catalog: CatalogTableInfo[];
  recipes: RecipeRecord[];
  studioError?: string | null;
  onSelectCatalog: (sampleSql: string) => void;
  onSelectRecipe: (r: RecipeRecord) => void;
}) {
  return (
    <aside className="flex max-h-56 w-full shrink-0 flex-col space-y-3 overflow-y-auto border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3 md:max-h-none md:w-72 md:space-y-4 md:border-b-0 md:border-r">
      <div>
        <div className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
          DataFusion Catalog ({studioError && catalog.length === 0 ? '—' : catalog.length})
        </div>
        <div className="mt-2 space-y-1.5 text-xs">
          {catalog.map((c) => (
            <button
              key={c.table_name}
              onClick={() => onSelectCatalog(c.sample_sql)}
              className="w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2.5 text-left hover:border-indigo-400"
            >
              <div className="flex items-center justify-between gap-1.5">
                <span className="truncate font-mono-code font-semibold">{c.table_name}</span>
                <span className="shrink-0 rounded bg-sky-500/15 px-1.5 py-0.5 text-[10px] font-medium text-sky-700 dark:text-sky-300">
                  {c.format}
                </span>
              </div>
              <div className="mt-0.5 truncate text-[10px] text-[var(--ink-muted)]">
                {c.source_kind} · {c.title}
              </div>
            </button>
          ))}
          {catalog.length === 0 && (
            <div className="rounded-xl border border-dashed border-[var(--border-hairline)] p-3 text-[11px] text-[var(--ink-muted)]">
              {studioError ? (
                'Catalog unavailable — retry above to load queryable datasets.'
              ) : (
                <>
                  No queryable Parquet/CSV/JSONL datasets yet. Persist versioned datasets via{' '}
                  <code className="font-mono-code">chaosfold data put</code> or register external
                  files.
                </>
              )}
            </div>
          )}
        </div>
      </div>

      <div>
        <div className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
          Saved SQL & Chart Recipes ({recipes.length})
        </div>
        <div className="mt-2 space-y-1.5 text-xs">
          {recipes.map((r) => (
            <button
              key={r.id}
              onClick={() => onSelectRecipe(r)}
              className="w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2.5 text-left hover:border-indigo-400"
            >
              <div className="flex items-center justify-between gap-1.5">
                <span className="truncate font-semibold">{r.title}</span>
                <span className="shrink-0 rounded bg-indigo-500/12 px-1.5 py-0.5 font-mono-code text-[10px] text-indigo-700 dark:text-indigo-300">
                  {r.tier}
                </span>
              </div>
              <div className="font-mono-code truncate text-[10px] text-[var(--ink-muted)]">
                {r.uri}
              </div>
            </button>
          ))}
        </div>
      </div>
    </aside>
  );
}

function SqlResultsPane({
  matErr,
  matRefreshWarn,
  matReport,
  sqlErr,
  activeChart,
  sqlRes,
  sqlResQuery,
}: {
  matErr: string | null;
  matRefreshWarn?: string | null;
  matReport: MaterializeReport | null;
  sqlErr: string | null;
  activeChart: UiSpecChart | null;
  sqlRes: SqlQueryResult | null;
  sqlResQuery?: string | null;
}) {
  const chartMatchesResult =
    Boolean(activeChart && sqlRes) &&
    (sqlResQuery === undefined || sqlResQuery === activeChart?.sql);
  return (
    <>
      {matErr && (
        <div
          role="alert"
          className="flex items-center gap-2 rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-2.5 text-xs text-rose-700 dark:text-rose-300"
        >
          <AlertTriangle className="h-4 w-4 shrink-0" /> {matErr}
        </div>
      )}

      {matRefreshWarn && (
        <div
          role="alert"
          className="flex items-center gap-2 rounded-xl border border-amber-500/40 bg-amber-500/10 px-4 py-2.5 text-xs text-amber-800 dark:text-amber-200"
        >
          <AlertTriangle className="h-4 w-4 shrink-0" /> {matRefreshWarn}
        </div>
      )}

      {matReport && (
        <div
          className={`rounded-xl border px-4 py-2.5 text-xs ${
            matReport.ok
              ? 'border-emerald-500/35 bg-emerald-500/10 text-emerald-800 dark:text-emerald-200'
              : 'border-rose-500/35 bg-rose-500/10 text-rose-700 dark:text-rose-300'
          }`}
        >
          <div className="font-semibold">
            Materialized {matReport.asset_uri} ({matReport.verification_status}) ·{' '}
            {matReport.row_count} rows · {formatBytes(matReport.byte_size)}
          </div>
          <div className="mt-0.5 truncate font-mono-code text-[10px]">
            {matReport.storage_location} · assertions {matReport.assertions.passed_count}/
            {matReport.assertions.total}
          </div>
        </div>
      )}

      {sqlErr && (
        <div
          role="alert"
          className="flex items-center gap-2 rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-2.5 text-xs text-rose-700 dark:text-rose-300"
        >
          <AlertTriangle className="h-4 w-4 shrink-0" /> {sqlErr}
        </div>
      )}

      {activeChart && sqlRes && chartMatchesResult && (
        <LiveChartView
          title={activeChart.title}
          chartType={activeChart.chart_type}
          xField={activeChart.x_field}
          yField={activeChart.y_field}
          rows={sqlRes.rows}
        />
      )}

      {sqlRes && (
        <div className="flex-1 overflow-auto rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)]">
          <table className="w-full text-left text-xs">
            <thead className="sticky top-0 bg-[var(--bg-subtle)]">
              <tr>
                {sqlRes.columns.map((c) => (
                  <th key={c} className="font-mono-code border-b border-[var(--border-hairline)] px-3 py-2 font-semibold">
                    {c}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {sqlRes.rows.map((row, idx) => (
                <tr key={idx} className="border-b border-[var(--border-hairline)]/60">
                  {sqlRes.columns.map((c) => (
                    <td key={c} className="font-mono-code px-3 py-1.5">
                      {row[c] === null || row[c] === undefined ? 'NULL' : String(row[c])}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </>
  );
}

export interface SqlStudioViewProps {
  catalog: CatalogTableInfo[];
  recipes: RecipeRecord[];
  studioError?: string | null;
  sql: string;
  recipeTitle: string;
  editingRecipe?: EditingRecipeTarget | null;
  saveConflict?: string | null;
  saveRefreshWarn?: string | null;
  savingRecipe?: boolean;
  reloadingConflict?: boolean;
  runningSql?: boolean;
  canReloadConflict?: boolean;
  canOverwriteConflict?: boolean;
  matBusy: boolean;
  matReport: MaterializeReport | null;
  matErr: string | null;
  matRefreshWarn?: string | null;
  sqlErr: string | null;
  sqlRes: SqlQueryResult | null;
  sqlResQuery?: string | null;
  activeChart: UiSpecChart | null;
  onSqlChange: (val: string) => void;
  onRecipeTitleChange: (val: string) => void;
  onSelectCatalog: (sampleSql: string) => void;
  onSelectRecipe: (r: RecipeRecord) => void;
  onClearEditingRecipe?: () => void;
  onSaveRecipe: () => void;
  onForceOverwriteRecipe?: () => void;
  onReloadConflictingRecipe?: () => void;
  onMaterialize: () => void;
  onRunSql: () => void;
  onRetryStudioLoad?: () => void;
}

function SqlEditorBanners({
  editingRecipe,
  saveConflict,
  saveRefreshWarn,
  savingRecipe,
  reloadingConflict,
  canReloadConflict,
  canOverwriteConflict,
  canSubmitDraft,
  onClearEditingRecipe,
  onReloadConflictingRecipe,
  onForceOverwriteRecipe,
}: {
  editingRecipe?: EditingRecipeTarget | null;
  saveConflict?: string | null;
  saveRefreshWarn?: string | null;
  savingRecipe?: boolean;
  reloadingConflict?: boolean;
  canReloadConflict?: boolean;
  canOverwriteConflict?: boolean;
  canSubmitDraft?: boolean;
  onClearEditingRecipe?: () => void;
  onReloadConflictingRecipe?: () => void;
  onForceOverwriteRecipe?: () => void;
}) {
  return (
    <>
      {editingRecipe && (
        <div className="flex items-center justify-between gap-2 rounded-lg border border-indigo-500/25 bg-indigo-500/8 px-3 py-1.5 text-[11px] text-indigo-700 dark:text-indigo-300">
          <span className="truncate font-mono-code">Editing {editingRecipe.uri}</span>
          {onClearEditingRecipe && (
            <button
              onClick={onClearEditingRecipe}
              className="inline-flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-[10px] hover:bg-indigo-500/15"
            >
              <X className="h-3 w-3" /> Save as new
            </button>
          )}
        </div>
      )}
      {saveConflict && (
        <div
          role="alert"
          className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-800 dark:text-amber-200"
        >
          <span className="flex items-center gap-1.5">
            <AlertTriangle className="h-3.5 w-3.5 shrink-0" /> {saveConflict}
          </span>
          {(canReloadConflict || canOverwriteConflict) && (
            <div className="flex items-center gap-1.5">
              {onReloadConflictingRecipe && (canReloadConflict || canOverwriteConflict) && (
                <button
                  disabled={savingRecipe || reloadingConflict}
                  onClick={onReloadConflictingRecipe}
                  className="rounded-md border border-amber-500/40 px-2 py-0.5 text-[11px] hover:bg-amber-500/15 disabled:opacity-50"
                >
                  {reloadingConflict ? 'Reloading…' : 'Reload latest'}
                </button>
              )}
              {onForceOverwriteRecipe && canOverwriteConflict && (
                <button
                  disabled={savingRecipe || reloadingConflict || canSubmitDraft === false}
                  onClick={onForceOverwriteRecipe}
                  className="rounded-md bg-amber-600 px-2 py-0.5 text-[11px] font-medium text-white hover:bg-amber-500 disabled:opacity-50"
                >
                  Overwrite
                </button>
              )}
            </div>
          )}
        </div>
      )}
      {saveRefreshWarn && (
        <div
          role="alert"
          className="flex items-center gap-1.5 rounded-xl border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-800 dark:text-amber-200"
        >
          <AlertTriangle className="h-3.5 w-3.5 shrink-0" /> {saveRefreshWarn}
        </div>
      )}
    </>
  );
}

export function SqlStudioView(props: SqlStudioViewProps) {
  return (
    <div className="flex flex-1 flex-col overflow-y-auto md:flex-row md:overflow-hidden">
      <SqlStudioSidebar
        catalog={props.catalog}
        recipes={props.recipes}
        studioError={props.studioError}
        onSelectCatalog={props.onSelectCatalog}
        onSelectRecipe={props.onSelectRecipe}
      />

      <div className="flex flex-1 flex-col overflow-hidden p-5 space-y-4">
        {props.studioError && (
          <div
            role="alert"
            className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-2.5 text-xs text-rose-700 dark:text-rose-300"
          >
            <span className="flex items-center gap-2">
              <AlertTriangle className="h-4 w-4 shrink-0" /> {props.studioError}
            </span>
            {props.onRetryStudioLoad && (
              <button
                type="button"
                onClick={props.onRetryStudioLoad}
                className="shrink-0 rounded-md border border-rose-500/40 px-2 py-0.5 text-[11px] font-medium hover:bg-rose-500/15"
              >
                Retry
              </button>
            )}
          </div>
        )}
        <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 space-y-3">
          <div className="flex items-center justify-between text-xs">
            <span className="font-semibold">
              Embedded Apache DataFusion Unified Analytical SQL
            </span>
            <span className="text-[11px] text-[var(--ink-muted)]">
              Read-only SELECT / WITH across Managed, Local & Cloud Parquet/CSV/JSONL
            </span>
          </div>
          <SqlEditorBanners
            editingRecipe={props.editingRecipe}
            saveConflict={props.saveConflict}
            saveRefreshWarn={props.saveRefreshWarn}
            savingRecipe={props.savingRecipe}
            reloadingConflict={props.reloadingConflict}
            canReloadConflict={props.canReloadConflict}
            canOverwriteConflict={props.canOverwriteConflict}
            canSubmitDraft={Boolean(props.sql.trim() && props.recipeTitle.trim())}
            onClearEditingRecipe={props.onClearEditingRecipe}
            onReloadConflictingRecipe={props.onReloadConflictingRecipe}
            onForceOverwriteRecipe={props.onForceOverwriteRecipe}
          />
          <textarea
            rows={5}
            disabled={props.reloadingConflict}
            value={props.sql}
            onChange={(e) => props.onSqlChange(e.target.value)}
            className="font-mono-code w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3 text-xs disabled:opacity-60"
          />
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <input
                disabled={props.reloadingConflict}
                value={props.recipeTitle}
                onChange={(e) => props.onRecipeTitleChange(e.target.value)}
                placeholder="Save query as Recipe title…"
                className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs disabled:opacity-60"
              />
              <button
                disabled={
                  props.savingRecipe ||
                  props.reloadingConflict ||
                  Boolean(props.canReloadConflict || props.canOverwriteConflict) ||
                  !props.recipeTitle.trim() ||
                  !props.sql.trim()
                }
                title={
                  !props.recipeTitle.trim()
                    ? 'Enter a Recipe title to save'
                    : !props.sql.trim()
                      ? 'Enter a SQL query to save'
                      : undefined
                }
                onClick={props.onSaveRecipe}
                className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] px-3 py-1.5 text-xs hover:bg-[var(--bg-subtle)] disabled:opacity-50"
              >
                <Save className="h-3.5 w-3.5" /> {props.savingRecipe ? 'Saving…' : 'Save Recipe'}
              </button>
              <button
                disabled={props.matBusy || !props.sql.trim()}
                title={!props.sql.trim() ? 'Enter a SQL query to materialize' : undefined}
                onClick={props.onMaterialize}
                className="inline-flex items-center gap-1 rounded-lg border border-emerald-500/40 bg-emerald-500/10 px-3 py-1.5 text-xs font-medium text-emerald-700 hover:bg-emerald-500/20 disabled:cursor-not-allowed disabled:opacity-50 dark:text-emerald-300"
              >
                <Sparkles className="h-3.5 w-3.5" />
                {props.matBusy ? 'Materializing…' : 'Materialize Parquet'}
              </button>
            </div>
            <button
              disabled={props.runningSql || !props.sql.trim()}
              onClick={props.onRunSql}
              className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-4 py-1.5 text-xs font-semibold text-white hover:bg-indigo-500 disabled:opacity-50"
            >
              <Play className="h-3.5 w-3.5" /> {props.runningSql ? 'Running…' : 'Run SELECT'}
            </button>
          </div>
        </div>

        <SqlResultsPane
          matErr={props.matErr}
          matRefreshWarn={props.matRefreshWarn}
          matReport={props.matReport}
          sqlErr={props.sqlErr}
          activeChart={props.activeChart}
          sqlRes={props.sqlRes}
          sqlResQuery={props.sqlResQuery}
        />
      </div>
    </div>
  );
}
