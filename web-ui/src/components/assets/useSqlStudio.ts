import { useEffect, useRef, useState, type MutableRefObject } from 'react';
import {
  api,
  extractConflictActualRevision,
  formatApiError,
  getActiveSpace,
  isRevisionConflictError,
} from '../../lib/api';
import {
  useConflictRevisionTracker,
  type ConflictRevisionTracker,
} from '../../lib/useConflictRevisionTracker';
import { useDraftSaveGuard, type DraftSaveGuard } from '../../lib/useDraftSaveGuard';
import { useScopeSync } from '../../lib/useScopeSync';
import type {
  CatalogTableInfo,
  MaterializeReport,
  RecipeRecord,
  SqlQueryResult,
} from '../../types';
import { parseUiSpec, type UiSpecChart } from '../LiveChartView';
import {
  conflictUriMatchesCurrent,
  extractConflictRecipe,
  isSqlStudioRecipe,
  resolveRecipeSaveTarget,
  resolveStaticRecipeUri,
  shouldResetUnboundTitleChange,
} from './assetTree';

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

function useSqlMaterialize(
  sql: string,
  recipeTitle: string,
  scopeGenRef: MutableRefObject<number>,
  onMaterialized: () => Promise<void>
) {
  const [matBusy, setMatBusy] = useState(false);
  const [matReport, setMatReport] = useState<MaterializeReport | null>(null);
  const [matErr, setMatErr] = useState<string | null>(null);
  const [matRefreshWarn, setMatRefreshWarn] = useState<string | null>(null);
  const matSeqRef = useRef(0);
  const matTokenRef = useRef<object | null>(null);

  const resetMaterialize = () => {
    matSeqRef.current += 1;
    matTokenRef.current = null;
    setMatBusy(false); setMatReport(null); setMatErr(null); setMatRefreshWarn(null);
  };

  const handleMaterialize = async () => {
    if (!sql.trim() || matTokenRef.current !== null) return;
    const token = {};
    matTokenRef.current = token;
    const seq = ++matSeqRef.current;
    const originSpace = getActiveSpace();
    const originScopeGen = scopeGenRef.current;
    const isAlive = () =>
      matSeqRef.current === seq &&
      getActiveSpace() === originSpace &&
      scopeGenRef.current === originScopeGen;
    setMatBusy(true); setMatErr(null); setMatRefreshWarn(null); setMatReport(null);
    try {
      const rep = await api.materializeQuery({
        sql,
        title: recipeTitle.trim() || undefined,
        assertions: [{ type: 'min_rows', value: 1 }],
      });
      if (!isAlive()) return;
      setMatReport(rep);
      try {
        await onMaterialized();
      } catch (refreshErr) {
        if (!isAlive()) return;
        setMatRefreshWarn(
          refreshErr instanceof Error
            ? `Materialized, but catalog refresh failed: ${refreshErr.message}`
            : 'Materialized, but catalog refresh failed.'
        );
      }
    } catch (e) {
      if (!isAlive()) return;
      setMatErr(e instanceof Error ? e.message : 'Materialize failed');
    } finally {
      if (matTokenRef.current === token) {
        matTokenRef.current = null;
        if (isAlive()) setMatBusy(false);
      }
    }
  };

  return { matBusy, matReport, matErr, matRefreshWarn, handleMaterialize, resetMaterialize };
}

function useSqlRunner(sql: string, scopeGenRef: MutableRefObject<number>) {
  const [sqlRes, setSqlRes] = useState<SqlQueryResult | null>(null);
  const [sqlResQuery, setSqlResQuery] = useState<string | null>(null);
  const [sqlErr, setSqlErr] = useState<string | null>(null);
  const [runningSqlText, setRunningSqlText] = useState<string | null>(null);
  const runSeqRef = useRef(0);

  const resetSqlResult = () => {
    runSeqRef.current += 1;
    setRunningSqlText(null);
    setSqlRes(null);
    setSqlResQuery(null);
    setSqlErr(null);
  };

  const handleRunSql = async (overrideSql?: string) => {
    const queryText = overrideSql ?? sql;
    const seq = ++runSeqRef.current;
    const originSpace = getActiveSpace();
    const originScopeGen = scopeGenRef.current;
    const isAlive = () =>
      runSeqRef.current === seq &&
      getActiveSpace() === originSpace &&
      scopeGenRef.current === originScopeGen;
    setRunningSqlText(queryText);
    setSqlErr(null);
    setSqlRes(null);
    setSqlResQuery(null);
    try {
      const res = await api.runSql(queryText, 200);
      if (!isAlive()) return;
      setSqlRes(res);
      setSqlResQuery(queryText);
    } catch (e) {
      if (!isAlive()) return;
      setSqlErr(e instanceof Error ? e.message : 'Query failed');
      setSqlRes(null);
      setSqlResQuery(null);
    } finally {
      if (isAlive()) setRunningSqlText(null);
    }
  };

  const runningSql = runningSqlText !== null && runningSqlText === sql;
  return { sqlRes, sqlResQuery, sqlErr, runningSql, handleRunSql, resetSqlResult };
}

interface SaveRecipeRunArgs {
  sql: string;
  recipeTitle: string;
  editingRecipe: EditingRecipeTarget | null;
  conflictTargetUri: string | null;
  conflictOriginTitle: string | null;
  forceOverwrite: boolean;
  scopeGenRef: MutableRefObject<number>;
  savingRecipeTokenRef: MutableRefObject<object | null>;
  reloadTokenRef: MutableRefObject<object | null>;
  sharedRecipesRef: MutableRefObject<RecipeRecord[]>;
  draftGuard: DraftSaveGuard;
  tracker: ConflictRevisionTracker<RecipeRecord>;
  setSavingRecipe: (v: boolean) => void;
  setSaveConflict: (v: string | null) => void;
  setSaveRefreshWarn: (v: string | null) => void;
  setConflictTargetUri: (v: string | null) => void;
  setConflictOriginTitle: (v: string | null) => void;
  setEditingRecipe: (v: EditingRecipeTarget | null) => void;
  setRecipeTitleState: (v: string) => void;
  onSaved: () => Promise<void>;
}

function applySaveRecipeError(
  err: unknown,
  targetUri: string,
  trimmedTitle: string,
  expectedRevision: string,
  args: SaveRecipeRunArgs
) {
  if (isRevisionConflictError(err)) {
    const body = typeof err === 'object' && err && 'body' in err ? (err as { body: unknown }).body : undefined;
    const latestRec = extractConflictRecipe(body);
    const matchingUri = latestRec && latestRec.uri === targetUri ? latestRec : null;
    const actualRev = extractConflictActualRevision(err, (cur) => {
      const rec = cur.recipe;
      return Boolean(rec && typeof rec === 'object' && (rec as Record<string, unknown>).uri === targetUri);
    });
    const explicitRev = actualRev ?? matchingUri?.revision ?? null;
    const matchingRec = matchingUri && (!actualRev || matchingUri.revision === actualRev) ? matchingUri : null;
    const liveTargetRev =
      args.sharedRecipesRef.current.find((r) => r.uri === targetUri)?.revision ?? null;
    args.tracker.recordConflict({
      rejectedExpected: expectedRevision,
      explicitRev,
      explicitRecord: matchingRec,
      observedPropRev: liveTargetRev,
    });
    args.setConflictTargetUri(targetUri);
    args.setConflictOriginTitle(trimmedTitle);
    args.setSaveConflict(
      args.editingRecipe
        ? 'Recipe updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your draft.'
        : 'A recipe with this URI already exists (409 Conflict). Rename your title, load it, or overwrite it.'
    );
    void args.onSaved().catch(() => {});
    return;
  }
  args.tracker.clearActiveConflict();
  args.setConflictTargetUri(null);
  args.setConflictOriginTitle(null);
  args.setSaveConflict(err instanceof Error ? err.message : 'Failed to save recipe');
}

function resolveSaveRecipeParams(args: SaveRecipeRunArgs) {
  return resolveRecipeSaveTarget({
    sql: args.sql,
    recipeTitle: args.recipeTitle,
    editingRecipe: args.editingRecipe,
    conflictTargetUri: args.conflictTargetUri,
    conflictOriginTitle: args.conflictOriginTitle,
    forceOverwrite: args.forceOverwrite,
    busy: args.savingRecipeTokenRef.current !== null || args.reloadTokenRef.current !== null,
    resolveOverwriteRevision: () => args.tracker.resolveOverwriteRevision(),
  });
}

async function applyPostSaveSuccess(
  saved: SaveRecipeResponse,
  ticket: ReturnType<DraftSaveGuard['beginSave']>,
  isAlive: () => boolean,
  args: SaveRecipeRunArgs
) {
  args.tracker.clearActiveConflict();
  args.setConflictTargetUri(null);
  args.setConflictOriginTitle(null);
  if (args.editingRecipe) {
    const nextRev = saved?.revision ?? args.editingRecipe.revision;
    if (nextRev) args.tracker.advanceBase(nextRev);
    args.setEditingRecipe({ uri: saved?.uri ?? args.editingRecipe.uri, revision: nextRev });
  } else {
    args.tracker.resetSession('');
    if (!args.draftGuard.hasNewerEdits(ticket)) {
      args.setRecipeTitleState('');
    }
  }
  try {
    await args.onSaved();
  } catch (refreshErr) {
    if (!isAlive()) return;
    args.setSaveRefreshWarn(
      refreshErr instanceof Error
        ? `Recipe saved, but catalog refresh failed: ${refreshErr.message}`
        : 'Recipe saved, but catalog refresh failed.'
    );
  }
}

async function executeSaveRecipe(args: SaveRecipeRunArgs): Promise<void> {
  const params = resolveSaveRecipeParams(args);
  if (!params) return;
  const preTargetRev =
    args.sharedRecipesRef.current.find((r) => r.uri === params.targetUri)?.revision ?? null;
  args.tracker.beginSaveAttempt(preTargetRev);
  const token = {};
  args.savingRecipeTokenRef.current = token;
  args.setSavingRecipe(true);
  const ticket = args.draftGuard.beginSave();
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  const isAlive = () =>
    getActiveSpace() === originSpace &&
    args.scopeGenRef.current === originScopeGen &&
    args.draftGuard.isSessionCurrent(ticket);
  args.setSaveConflict(null);
  args.setSaveRefreshWarn(null);
  args.tracker.clearActiveConflict();
  try {
    const saved = await api.queryOrRecipe<SaveRecipeResponse>({
      action: 'save_recipe',
      uri: params.targetUri,
      title: params.trimmedTitle,
      tier: 'sql_view',
      body: args.sql,
      expected_revision: params.expectedRevision,
    });
    if (!isAlive()) return;
    await applyPostSaveSuccess(saved, ticket, isAlive, args);
  } catch (err) {
    if (isAlive()) {
      applySaveRecipeError(err, params.targetUri, params.trimmedTitle, params.expectedRevision, args);
    }
  } finally {
    if (args.savingRecipeTokenRef.current === token) {
      args.savingRecipeTokenRef.current = null;
      if (getActiveSpace() === originSpace && args.scopeGenRef.current === originScopeGen) {
        args.setSavingRecipe(false);
      }
    }
  }
}

interface ReloadConflictingRecipeArgs {
  conflictTargetUri: string | null;
  scopeGenRef: MutableRefObject<number>;
  savingRecipeTokenRef: MutableRefObject<object | null>;
  reloadTokenRef: MutableRefObject<object | null>;
  draftGuard: DraftSaveGuard;
  tracker: ConflictRevisionTracker<RecipeRecord>;
  applyLoadedRecipe: (r: RecipeRecord) => void;
  setSaveConflict: (v: string | null) => void;
  setReloadingConflict: (v: boolean) => void;
  setSaveRefreshWarn: (v: string | null) => void;
}

function applyReloadedRecipeMatch(
  match: RecipeRecord | null,
  ticket: ReturnType<DraftSaveGuard['beginSave']>,
  authGen: number,
  args: ReloadConflictingRecipeArgs
) {
  if (!match) {
    args.setSaveRefreshWarn('Latest recipe version was not found in the current scope.');
    return;
  }
  if (
    !args.tracker.isFreshCandidate(match.revision) ||
    args.tracker.captureAuthorityGen() !== authGen
  ) {
    args.setSaveRefreshWarn('Latest recipe revision is not yet available; click Reload latest again.');
    return;
  }
  if (args.draftGuard.hasNewerEdits(ticket)) {
    args.tracker.acceptFetchedCandidate(match.revision, match, authGen);
    return;
  }
  args.applyLoadedRecipe(match);
}

async function executeReloadConflictingRecipe(args: ReloadConflictingRecipeArgs) {
  if (args.savingRecipeTokenRef.current !== null || args.reloadTokenRef.current !== null) return;
  const cached = args.tracker.conflictRecordRef.current;
  if (
    cached &&
    (!args.conflictTargetUri || cached.uri === args.conflictTargetUri) &&
    args.tracker.isFreshCandidate(cached.revision)
  ) {
    args.applyLoadedRecipe(cached);
    return;
  }
  if (!args.conflictTargetUri) {
    args.setSaveConflict(null);
    return;
  }
  const token = {};
  const ticket = args.draftGuard.beginSave();
  const authGen = args.tracker.captureAuthorityGen();
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  const targetUri = args.conflictTargetUri;
  const isAlive = () =>
    getActiveSpace() === originSpace &&
    args.scopeGenRef.current === originScopeGen &&
    args.draftGuard.isSessionCurrent(ticket);
  args.reloadTokenRef.current = token;
  args.setReloadingConflict(true);
  args.setSaveRefreshWarn(null);
  try {
    const rRes = await api.listRecipes();
    if (!isAlive()) return;
    applyReloadedRecipeMatch(
      rRes.recipes.find((r) => r.uri === targetUri) ?? null, ticket, authGen, args
    );
  } catch (e) {
    if (isAlive()) args.setSaveRefreshWarn(formatApiError(e, 'Failed to reload latest recipe'));
  } finally {
    if (args.reloadTokenRef.current === token) {
      args.reloadTokenRef.current = null;
      if (getActiveSpace() === originSpace && args.scopeGenRef.current === originScopeGen) {
        args.setReloadingConflict(false);
      }
    }
  }
}

function useLiveRecipeRevisionSync(args: {
  uriMatchesConflict: boolean;
  conflictTargetUri: string | null;
  editingRecipe: EditingRecipeTarget | null;
  recipeTitle: string;
  sharedRecipes: RecipeRecord[];
  saveConflict: string | null;
  savingRecipe: boolean;
  tracker: ConflictRevisionTracker<RecipeRecord>;
}) {
  const sharedRecipesRef = useRef<RecipeRecord[]>(args.sharedRecipes);
  sharedRecipesRef.current = args.sharedRecipes;
  const trackedUri =
    (args.uriMatchesConflict ? args.conflictTargetUri : null) ??
    resolveStaticRecipeUri(args.editingRecipe, args.recipeTitle);
  const liveRev = trackedUri
    ? (args.sharedRecipes.find((r) => r.uri === trackedUri)?.revision ?? null)
    : null;
  const observePropRevision = args.tracker.observePropRevision;
  const conflictActive = Boolean(args.saveConflict && args.uriMatchesConflict);
  useEffect(() => {
    observePropRevision(liveRev, conflictActive, args.savingRecipe);
  }, [liveRev, conflictActive, args.savingRecipe, observePropRevision]);
  return sharedRecipesRef;
}

function useSqlRecipeSaver(
  sql: string,
  applySqlRaw: (next: string) => void,
  draftGuard: DraftSaveGuard,
  scopeGenRef: MutableRefObject<number>,
  onSaved: () => Promise<void>,
  sharedRecipes: RecipeRecord[]
) {
  const [recipeTitle, setRecipeTitleState] = useState('');
  const [editingRecipe, setEditingRecipe] = useState<EditingRecipeTarget | null>(null);
  const [saveConflict, setSaveConflict] = useState<string | null>(null);
  const [saveRefreshWarn, setSaveRefreshWarn] = useState<string | null>(null);
  const [conflictTargetUri, setConflictTargetUri] = useState<string | null>(null);
  const [conflictOriginTitle, setConflictOriginTitle] = useState<string | null>(null);
  const [savingRecipe, setSavingRecipe] = useState(false);
  const [reloadingConflict, setReloadingConflict] = useState(false);
  const savingRecipeTokenRef = useRef<object | null>(null);
  const reloadTokenRef = useRef<object | null>(null);
  const tracker = useConflictRevisionTracker<RecipeRecord>();
  const uriMatchesConflict = conflictUriMatchesCurrent(editingRecipe, recipeTitle, conflictTargetUri, conflictOriginTitle);
  const sharedRecipesRef = useLiveRecipeRevisionSync({
    uriMatchesConflict, conflictTargetUri, editingRecipe, recipeTitle, sharedRecipes, saveConflict, savingRecipe, tracker,
  });

  const setRecipeTitle = (next: string) => {
    if (shouldResetUnboundTitleChange(editingRecipe, recipeTitle, next, conflictTargetUri, conflictOriginTitle)) {
      draftGuard.resetSession(); tracker.resetSession('');
      setSaveConflict(null); setConflictTargetUri(null); setConflictOriginTitle(null);
    } else {
      draftGuard.markDirty();
    }
    setRecipeTitleState(next);
  };
  const resetTarget = (target: EditingRecipeTarget | null, title?: string, preserveObsolete = false) => {
    draftGuard.resetSession();
    if (preserveObsolete) tracker.rebaseSession(target?.revision ?? '');
    else tracker.resetSession(target?.revision ?? '');
    savingRecipeTokenRef.current = null; reloadTokenRef.current = null;
    setSavingRecipe(false); setReloadingConflict(false); setEditingRecipe(target);
    if (title !== undefined) setRecipeTitleState(title);
    setSaveConflict(null); setSaveRefreshWarn(null); setConflictTargetUri(null); setConflictOriginTitle(null);
  };
  const beginEditingRecipe = (r: RecipeRecord, preserveObsolete = false) =>
    resetTarget({ uri: r.uri, revision: r.revision ?? '' }, r.title, preserveObsolete);
  const applyLoadedRecipe = (r: RecipeRecord) => {
    beginEditingRecipe(r, (editingRecipe?.uri ?? conflictTargetUri) === r.uri);
    applySqlRaw(r.body);
  };

  return {
    recipeTitle, setRecipeTitle, editingRecipe, saveConflict, saveRefreshWarn, savingRecipe, reloadingConflict,
    canReloadConflict: Boolean(uriMatchesConflict && (tracker.conflictRecordRef.current || conflictTargetUri)),
    canOverwriteConflict: Boolean(uriMatchesConflict && tracker.canOverwriteWith()),
    beginEditingRecipe, clearEditingRecipe: () => resetTarget(null), resetForScope: () => resetTarget(null, ''),
    reloadConflictingRecipe: () =>
      executeReloadConflictingRecipe({
        conflictTargetUri: uriMatchesConflict ? conflictTargetUri : null,
        scopeGenRef, savingRecipeTokenRef, reloadTokenRef, draftGuard, tracker,
        applyLoadedRecipe, setSaveConflict, setReloadingConflict, setSaveRefreshWarn,
      }),
    handleSaveRecipe: (forceOverwrite = false) =>
      executeSaveRecipe({
        sql, recipeTitle, editingRecipe, conflictTargetUri, conflictOriginTitle, forceOverwrite,
        scopeGenRef, savingRecipeTokenRef, reloadTokenRef, sharedRecipesRef, draftGuard, tracker,
        setSavingRecipe, setSaveConflict, setSaveRefreshWarn, setConflictTargetUri,
        setConflictOriginTitle, setEditingRecipe, setRecipeTitleState, onSaved,
      }),
  };
}

function useSqlCatalogLoader(
  setSharedRecipes: (recipes: RecipeRecord[]) => void,
  recipesSeqRef: { current: number },
  scopeGenRef: MutableRefObject<number>,
  setSqlState: (next: string) => void,
  initialQueryUntouchedRef: { current: boolean }
) {
  const [catalog, setCatalog] = useState<CatalogTableInfo[]>([]);
  const [studioError, setStudioError] = useState<string | null>(null);
  const sqlStudioSeqRef = useRef(0);

  const resetCatalog = () => {
    sqlStudioSeqRef.current += 1;
    recipesSeqRef.current += 1;
    setSharedRecipes([]);
    setCatalog([]);
    setStudioError(null);
  };

  const loadSqlStudio = async () => {
    const seq = ++sqlStudioSeqRef.current;
    const recipesSeq = ++recipesSeqRef.current;
    const originSpace = getActiveSpace();
    const originScopeGen = scopeGenRef.current;
    const isAlive = () =>
      sqlStudioSeqRef.current === seq &&
      getActiveSpace() === originSpace &&
      scopeGenRef.current === originScopeGen;
    try {
      const [rRes, cRes] = await Promise.all([api.listRecipes(), api.queryCatalog()]);
      if (!isAlive()) return;
      setStudioError(null);
      if (recipesSeqRef.current === recipesSeq) {
        setSharedRecipes(rRes.recipes.filter(isSqlStudioRecipe));
      }
      setCatalog(cRes.catalog);
      if (cRes.catalog.length > 0 && initialQueryUntouchedRef.current) {
        initialQueryUntouchedRef.current = false;
        setSqlState(
          cRes.catalog[0].sample_sql || `SELECT * FROM ${cRes.catalog[0].table_name} LIMIT 50`
        );
      }
    } catch (e) {
      if (!isAlive()) return;
      setStudioError(formatApiError(e, 'Failed to load SQL Studio catalog'));
      throw e;
    }
  };

  return { catalog, studioError, loadSqlStudio, resetCatalog };
}

export function useSqlStudio(
  setSharedRecipes: (recipes: RecipeRecord[]) => void,
  sharedRecipesSeqRef?: { current: number },
  scopeGen = 0,
  sharedRecipes: RecipeRecord[] = []
) {
  const [sql, setSqlState] = useState('SELECT 1 AS ok');
  const [activeChart, setActiveChart] = useState<UiSpecChart | null>(null);
  const initialQueryUntouchedRef = useRef(true);
  const localRecipesSeqRef = useRef(0);
  const recipesSeqRef = sharedRecipesSeqRef ?? localRecipesSeqRef;
  const scopeGenRef = useRef(scopeGen);
  scopeGenRef.current = scopeGen;
  const draftGuard = useDraftSaveGuard();
  const runner = useSqlRunner(sql, scopeGenRef);

  const applySqlRaw = (next: string) => { initialQueryUntouchedRef.current = false; setSqlState(next); };
  const setSql = (next: string) => { draftGuard.markDirty(); applySqlRaw(next); };
  const { catalog, studioError, loadSqlStudio, resetCatalog } = useSqlCatalogLoader(
    setSharedRecipes, recipesSeqRef, scopeGenRef, setSqlState, initialQueryUntouchedRef
  );
  const recipeSaver = useSqlRecipeSaver(
    sql, applySqlRaw, draftGuard, scopeGenRef, loadSqlStudio, sharedRecipes
  );
  const mat = useSqlMaterialize(sql, recipeSaver.recipeTitle, scopeGenRef, loadSqlStudio);

  const scopeStale = useScopeSync(scopeGen, () => {
    resetCatalog(); runner.resetSqlResult(); mat.resetMaterialize(); recipeSaver.resetForScope();
    setActiveChart(null); initialQueryUntouchedRef.current = true; setSqlState('SELECT 1 AS ok');
  });

  const switchUnboundSql = (nextSql: string) => {
    runner.resetSqlResult(); mat.resetMaterialize(); setActiveChart(null);
    recipeSaver.clearEditingRecipe(); applySqlRaw(nextSql);
  };
  const handleSelectRecipe = async (r: RecipeRecord) => {
    mat.resetMaterialize();
    const spec = r.tier === 'ui_spec' ? parseUiSpec(r.body) : null;
    if (spec) {
      recipeSaver.clearEditingRecipe(); applySqlRaw(spec.sql); setActiveChart(spec);
      await runner.handleRunSql(spec.sql);
      return;
    }
    runner.resetSqlResult(); setActiveChart(null); recipeSaver.beginEditingRecipe(r); applySqlRaw(r.body);
  };

  const inert = scopeStale
    ? {
        recipeTitle: '', editingRecipe: null, saveConflict: null, saveRefreshWarn: null,
        savingRecipe: false, reloadingConflict: false, canReloadConflict: false, canOverwriteConflict: false,
        runningSql: false, sqlRes: null, sqlResQuery: null, sqlErr: null,
        matBusy: false, matReport: null, matErr: null, matRefreshWarn: null,
        catalog: [] as CatalogTableInfo[], studioError: null, sql: 'SELECT 1 AS ok', activeChart: null,
      }
    : {};
  return {
    ...recipeSaver, ...runner, ...mat, catalog, studioError, sql, setSql, activeChart, setActiveChart,
    ...inert, loadSqlStudio, handleSelectCatalog: switchUnboundSql, handleSelectRecipe, handleOpenRecipeSql: switchUnboundSql,
  };
}
