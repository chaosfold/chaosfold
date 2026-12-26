import { useRef, useState } from 'react';
import { api, ApiError, getActiveSpace } from '../../lib/api';
import { useDraftSaveGuard } from '../../lib/useDraftSaveGuard';
import type {
  CatalogTableInfo,
  MaterializeReport,
  RecipeRecord,
  SqlQueryResult,
} from '../../types';
import { parseUiSpec, type UiSpecChart } from '../LiveChartView';

export interface EditingRecipeTarget {
  uri: string;
  revision: string;
}

interface SaveRecipeResponse {
  ok?: boolean;
  id?: string;
  uri?: string;
  version?: number;
  revision?: string;
  changed?: boolean;
}

function buildRecipeSlug(title: string): string {
  const slug = title
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-|-$/g, '');
  return slug || String(Date.now());
}

function extractConflictRecipe(body: unknown): RecipeRecord | null {
  if (!body || typeof body !== 'object' || !('current' in body)) return null;
  const current = (body as { current?: unknown }).current;
  if (!current || typeof current !== 'object' || !('recipe' in current)) return null;
  const rec = (current as { recipe?: unknown }).recipe;
  if (!rec || typeof rec !== 'object' || !('uri' in rec)) return null;
  return rec as RecipeRecord;
}

function useSqlMaterialize(
  sql: string,
  recipeTitle: string,
  onMaterialized: () => Promise<void>
) {
  const [matBusy, setMatBusy] = useState(false);
  const [matReport, setMatReport] = useState<MaterializeReport | null>(null);
  const [matErr, setMatErr] = useState<string | null>(null);
  const [matRefreshWarn, setMatRefreshWarn] = useState<string | null>(null);
  const matSeqRef = useRef(0);

  const resetMaterialize = () => {
    matSeqRef.current += 1;
    setMatBusy(false);
    setMatReport(null);
    setMatErr(null);
    setMatRefreshWarn(null);
  };

  const handleMaterialize = async () => {
    if (!sql.trim()) return;
    const seq = ++matSeqRef.current;
    const originSpace = getActiveSpace();
    setMatBusy(true);
    setMatErr(null);
    setMatRefreshWarn(null);
    setMatReport(null);
    try {
      const rep = await api.materializeQuery({
        sql,
        title: recipeTitle.trim() || undefined,
        assertions: [{ type: 'min_rows', value: 1 }],
      });
      if (matSeqRef.current !== seq || getActiveSpace() !== originSpace) return;
      setMatReport(rep);
      try {
        await onMaterialized();
      } catch (refreshErr) {
        if (matSeqRef.current !== seq || getActiveSpace() !== originSpace) return;
        setMatRefreshWarn(
          refreshErr instanceof Error
            ? `Materialized, but catalog refresh failed: ${refreshErr.message}`
            : 'Materialized, but catalog refresh failed.'
        );
      }
    } catch (e) {
      if (matSeqRef.current !== seq || getActiveSpace() !== originSpace) return;
      setMatErr(e instanceof Error ? e.message : 'Materialize failed');
    } finally {
      if (matSeqRef.current === seq && getActiveSpace() === originSpace) {
        setMatBusy(false);
      }
    }
  };

  return { matBusy, matReport, matErr, matRefreshWarn, handleMaterialize, resetMaterialize };
}

function useSqlRunner(sql: string) {
  const [sqlRes, setSqlRes] = useState<SqlQueryResult | null>(null);
  const [sqlResQuery, setSqlResQuery] = useState<string | null>(null);
  const [sqlErr, setSqlErr] = useState<string | null>(null);
  const runSeqRef = useRef(0);

  const resetSqlResult = () => {
    runSeqRef.current += 1;
    setSqlRes(null);
    setSqlResQuery(null);
    setSqlErr(null);
  };

  const handleRunSql = async (overrideSql?: string) => {
    const queryText = overrideSql ?? sql;
    const seq = ++runSeqRef.current;
    const originSpace = getActiveSpace();
    setSqlErr(null);
    setSqlRes(null);
    setSqlResQuery(null);
    try {
      const res = await api.runSql(queryText, 200);
      if (runSeqRef.current !== seq || getActiveSpace() !== originSpace) return;
      setSqlRes(res);
      setSqlResQuery(queryText);
    } catch (e) {
      if (runSeqRef.current !== seq || getActiveSpace() !== originSpace) return;
      setSqlErr(e instanceof Error ? e.message : 'Query failed');
      setSqlRes(null);
      setSqlResQuery(null);
    }
  };

  return { sqlRes, sqlResQuery, sqlErr, handleRunSql, resetSqlResult };
}

interface SaveRecipeRunArgs {
  sql: string;
  recipeTitle: string;
  editingRecipe: EditingRecipeTarget | null;
  conflictLatestRecipe: RecipeRecord | null;
  forceOverwrite: boolean;
  savingRecipeRef: { current: boolean };
  setSavingRecipe: (v: boolean) => void;
  titleGuard: ReturnType<typeof useDraftSaveGuard>;
  setSaveConflict: (v: string | null) => void;
  setSaveRefreshWarn: (v: string | null) => void;
  setConflictLatestRecipe: (v: RecipeRecord | null) => void;
  setEditingRecipe: (v: EditingRecipeTarget | null) => void;
  setRecipeTitleState: (v: string) => void;
  onSaved: () => Promise<void>;
}

async function executeSaveRecipe(args: SaveRecipeRunArgs): Promise<void> {
  const trimmedTitle = args.recipeTitle.trim();
  if (!trimmedTitle || !args.sql.trim() || args.savingRecipeRef.current) return;
  args.savingRecipeRef.current = true;
  args.setSavingRecipe(true);
  const ticket = args.titleGuard.beginSave();
  const originSpace = getActiveSpace();
  const targetUri = args.editingRecipe
    ? args.editingRecipe.uri
    : `recipe://local/${buildRecipeSlug(trimmedTitle)}`;
  const expectedRevision = args.forceOverwrite
    ? (args.conflictLatestRecipe?.revision ?? args.editingRecipe?.revision ?? '')
    : (args.editingRecipe?.revision ?? '');
  args.setSaveConflict(null);
  args.setSaveRefreshWarn(null);
  try {
    const saved = await api.queryOrRecipe<SaveRecipeResponse>({
      action: 'save_recipe',
      uri: targetUri,
      title: trimmedTitle,
      tier: 'sql_view',
      body: args.sql,
      expected_revision: expectedRevision,
    });
    if (getActiveSpace() !== originSpace || !args.titleGuard.isSessionCurrent(ticket)) return;
    args.setConflictLatestRecipe(null);
    if (args.editingRecipe) {
      args.setEditingRecipe({
        uri: saved?.uri ?? args.editingRecipe.uri,
        revision: saved?.revision ?? args.editingRecipe.revision,
      });
    } else if (!args.titleGuard.hasNewerEdits(ticket)) {
      args.setRecipeTitleState('');
    }
    try {
      await args.onSaved();
    } catch (refreshErr) {
      if (getActiveSpace() !== originSpace || !args.titleGuard.isSessionCurrent(ticket)) return;
      args.setSaveRefreshWarn(
        refreshErr instanceof Error
          ? `Recipe saved, but catalog refresh failed: ${refreshErr.message}`
          : 'Recipe saved, but catalog refresh failed.'
      );
    }
  } catch (err) {
    if (getActiveSpace() !== originSpace || !args.titleGuard.isSessionCurrent(ticket)) return;
    if (err instanceof ApiError && err.status === 409) {
      args.setConflictLatestRecipe(extractConflictRecipe(err.body));
      args.setSaveConflict(
        args.editingRecipe
          ? 'Recipe updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your draft.'
          : 'A recipe with this URI already exists (409 Conflict). Rename your title, load it, or overwrite it.'
      );
      void args.onSaved().catch(() => {});
    } else {
      args.setSaveConflict(err instanceof Error ? err.message : 'Failed to save recipe');
    }
  } finally {
    args.savingRecipeRef.current = false;
    args.setSavingRecipe(false);
  }
}

function useSqlRecipeSaver(
  sql: string,
  setSql: (next: string) => void,
  onSaved: () => Promise<void>
) {
  const [recipeTitle, setRecipeTitleState] = useState('');
  const [editingRecipe, setEditingRecipe] = useState<EditingRecipeTarget | null>(null);
  const [saveConflict, setSaveConflict] = useState<string | null>(null);
  const [saveRefreshWarn, setSaveRefreshWarn] = useState<string | null>(null);
  const [conflictLatestRecipe, setConflictLatestRecipe] = useState<RecipeRecord | null>(null);
  const [savingRecipe, setSavingRecipe] = useState(false);
  const savingRecipeRef = useRef(false);
  const titleGuard = useDraftSaveGuard();

  const setRecipeTitle = (next: string) => {
    titleGuard.markDirty();
    setRecipeTitleState(next);
  };
  const resetTarget = (target: EditingRecipeTarget | null, title?: string) => {
    titleGuard.resetSession();
    setEditingRecipe(target);
    if (title !== undefined) setRecipeTitleState(title);
    setSaveConflict(null);
    setSaveRefreshWarn(null);
    setConflictLatestRecipe(null);
  };
  const beginEditingRecipe = (r: RecipeRecord) =>
    resetTarget({ uri: r.uri, revision: r.revision ?? '' }, r.title);
  const clearEditingRecipe = () => resetTarget(null);
  const reloadConflictingRecipe = () => {
    if (!conflictLatestRecipe) {
      setSaveConflict(null);
      return;
    }
    beginEditingRecipe(conflictLatestRecipe);
    setSql(conflictLatestRecipe.body);
  };
  const handleSaveRecipe = (forceOverwrite = false) =>
    executeSaveRecipe({
      sql, recipeTitle, editingRecipe, conflictLatestRecipe, forceOverwrite,
      savingRecipeRef, setSavingRecipe, titleGuard, setSaveConflict, setSaveRefreshWarn,
      setConflictLatestRecipe, setEditingRecipe, setRecipeTitleState, onSaved,
    });

  return {
    recipeTitle, setRecipeTitle, editingRecipe, saveConflict, saveRefreshWarn, savingRecipe,
    canOverwriteConflict: Boolean(conflictLatestRecipe?.revision),
    beginEditingRecipe, clearEditingRecipe, reloadConflictingRecipe, handleSaveRecipe,
  };
}

export function useSqlStudio(setSharedRecipes: (recipes: RecipeRecord[]) => void) {
  const [catalog, setCatalog] = useState<CatalogTableInfo[]>([]);
  const [sql, setSqlState] = useState('SELECT 1 AS ok');
  const [activeChart, setActiveChart] = useState<UiSpecChart | null>(null);
  const sqlStudioSeqRef = useRef(0);
  const initialQueryUntouchedRef = useRef(true);
  const runner = useSqlRunner(sql);

  const setSql = (next: string) => {
    initialQueryUntouchedRef.current = false;
    setSqlState(next);
  };

  const loadSqlStudio = async () => {
    const seq = ++sqlStudioSeqRef.current;
    const originSpace = getActiveSpace();
    const [rRes, cRes] = await Promise.all([api.listRecipes(), api.queryCatalog()]);
    if (sqlStudioSeqRef.current !== seq || getActiveSpace() !== originSpace) return;
    setSharedRecipes(rRes.recipes);
    setCatalog(cRes.catalog);
    if (cRes.catalog.length > 0 && initialQueryUntouchedRef.current) {
      initialQueryUntouchedRef.current = false;
      setSqlState(cRes.catalog[0].sample_sql || `SELECT * FROM ${cRes.catalog[0].table_name} LIMIT 50`);
    }
  };

  const recipeSaver = useSqlRecipeSaver(sql, setSql, loadSqlStudio);
  const mat = useSqlMaterialize(sql, recipeSaver.recipeTitle, loadSqlStudio);

  const switchUnboundSql = (nextSql: string) => {
    runner.resetSqlResult();
    mat.resetMaterialize();
    setActiveChart(null);
    recipeSaver.clearEditingRecipe();
    setSql(nextSql);
  };

  const handleSelectRecipe = async (r: RecipeRecord) => {
    mat.resetMaterialize();
    if (r.tier === 'ui_spec') {
      const spec = parseUiSpec(r.body);
      if (spec) {
        recipeSaver.clearEditingRecipe();
        setSql(spec.sql);
        setActiveChart(spec);
        await runner.handleRunSql(spec.sql);
        return;
      }
    }
    runner.resetSqlResult();
    setActiveChart(null);
    recipeSaver.beginEditingRecipe(r);
    setSql(r.body);
  };

  return {
    catalog, sql, setSql, activeChart, setActiveChart,
    ...recipeSaver, ...runner, ...mat,
    loadSqlStudio,
    handleSelectCatalog: switchUnboundSql,
    handleSelectRecipe,
    handleOpenRecipeSql: switchUnboundSql,
  };
}
