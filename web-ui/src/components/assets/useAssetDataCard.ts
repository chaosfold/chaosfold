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
import { useDraftSaveGuard } from '../../lib/useDraftSaveGuard';
import type { AssetRecord } from '../../types';
import { csvList, type LinkedMemorySummary } from './assetTree';
import type { AssetSelectionOrigin } from './useAssetCatalog';

export interface DataCardDraft {
  title: string;
  desc: string;
  granularity: string;
  virtualPath: string;
  whenToUse: string;
  notFor: string;
  aliases: string;
  entities: string;
  recipe: string;
  coverage: string;
  tags: string;
  derivedFrom: string;
  linkMems: string;
}

const EMPTY_DRAFT: DataCardDraft = {
  title: '',
  desc: '',
  granularity: 'artifact',
  virtualPath: '',
  whenToUse: '',
  notFor: '',
  aliases: '',
  entities: '',
  recipe: '',
  coverage: '',
  tags: '',
  derivedFrom: '',
  linkMems: '',
};

function draftFromAsset(asset: AssetRecord): DataCardDraft {
  return {
    title: asset.title,
    desc: asset.description,
    granularity: asset.descriptor.granularity,
    virtualPath: asset.descriptor.virtual_path ?? '',
    whenToUse: asset.descriptor.when_to_use,
    notFor: asset.descriptor.not_for,
    aliases: asset.descriptor.aliases.join(', '),
    entities: asset.descriptor.entities.join(', '),
    recipe: asset.descriptor.access_recipe,
    coverage: asset.descriptor.coverage,
    tags: asset.tags.join(', '),
    derivedFrom: asset.derived_from.join(', '),
    linkMems: '',
  };
}

function buildDescribePayload(asset: AssetRecord, draft: DataCardDraft, expectedRevision?: string) {
  return {
    asset_id: asset.id,
    title: draft.title.trim() || asset.title,
    description: draft.desc.trim(),
    granularity: draft.granularity,
    virtual_path: draft.virtualPath.trim(),
    when_to_use: draft.whenToUse.trim(),
    not_for: draft.notFor.trim(),
    aliases: csvList(draft.aliases),
    entities: csvList(draft.entities),
    access_recipe: draft.recipe.trim(),
    coverage: draft.coverage.trim(),
    tags: csvList(draft.tags),
    derived_from: csvList(draft.derivedFrom),
    link_memory_ids: csvList(draft.linkMems),
    ...(expectedRevision !== undefined ? { expected_revision: expectedRevision } : {}),
  };
}

function isStringArray(v: unknown): v is string[] {
  return Array.isArray(v) && v.every((item) => typeof item === 'string');
}

function isValidAssetRecord(value: unknown): value is AssetRecord {
  if (!value || typeof value !== 'object') return false;
  const rec = value as Record<string, unknown>;
  const desc = rec.descriptor && typeof rec.descriptor === 'object' ? (rec.descriptor as Record<string, unknown>) : null;
  return Boolean(
    typeof rec.id === 'string' &&
      typeof rec.title === 'string' &&
      typeof rec.description === 'string' &&
      typeof rec.revision === 'string' &&
      rec.revision.trim().length > 0 &&
      desc &&
      typeof desc.granularity === 'string' &&
      (desc.virtual_path === undefined || desc.virtual_path === null || typeof desc.virtual_path === 'string') &&
      typeof desc.when_to_use === 'string' &&
      typeof desc.not_for === 'string' &&
      typeof desc.access_recipe === 'string' &&
      typeof desc.coverage === 'string' &&
      isStringArray(desc.aliases) &&
      isStringArray(desc.entities) &&
      isStringArray(rec.tags) &&
      isStringArray(rec.derived_from)
  );
}

function extractConflictAsset(body: unknown): AssetRecord | null {
  if (!body || typeof body !== 'object' || !('current' in body)) return null;
  const cur = (body as { current?: unknown }).current;
  return isValidAssetRecord(cur) ? cur : null;
}

interface SaveDataCardRunArgs {
  asset: AssetRecord;
  draft: DataCardDraft;
  forceOverwrite: boolean;
  hasConflict: boolean;
  scopeGenRef: MutableRefObject<number>;
  saveTokenRef: MutableRefObject<object | null>;
  reloadTokenRef: MutableRefObject<object | null>;
  latestAssetRevRef: MutableRefObject<string | null>;
  draftGuard: ReturnType<typeof useDraftSaveGuard>;
  tracker: ConflictRevisionTracker<AssetRecord>;
  captureSelectionContext: (assetId: string) => AssetSelectionOrigin;
  onSaved: (
    asset: AssetRecord,
    origin: AssetSelectionOrigin,
    linkedMemories: LinkedMemorySummary[]
  ) => Promise<void>;
  setCardSaving: (v: boolean) => void;
  setCardError: (v: string | null) => void;
  setHasConflict: (v: boolean) => void;
  setEditingCard: (v: boolean) => void;
}

function applySaveDataCardError(err: unknown, expectedRevision: string, args: SaveDataCardRunArgs) {
  if (isRevisionConflictError(err)) {
    const body = typeof err === 'object' && err && 'body' in err ? (err as { body: unknown }).body : undefined;
    const latest = extractConflictAsset(body);
    const matchingId = latest && latest.id === args.asset.id ? latest : null;
    const actualRev = extractConflictActualRevision(err, (cur) => cur.id === args.asset.id);
    const explicitRev = actualRev ?? matchingId?.revision ?? null;
    const matchingRec = matchingId && (!actualRev || matchingId.revision === actualRev) ? matchingId : null;
    args.tracker.recordConflict({
      rejectedExpected: expectedRevision,
      explicitRev,
      explicitRecord: matchingRec,
      observedPropRev: args.latestAssetRevRef.current ?? args.asset.revision,
    });
    args.setHasConflict(true);
    args.setCardError(
      'Data Card updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your draft.'
    );
    return;
  }
  args.tracker.clearActiveConflict();
  args.setHasConflict(false);
  args.setCardError(err instanceof Error ? err.message : 'Failed to save Data Card');
}

async function executeSaveDataCard(args: SaveDataCardRunArgs): Promise<void> {
  if (args.saveTokenRef.current !== null || args.reloadTokenRef.current !== null) return;
  if (!args.forceOverwrite && args.hasConflict) return;
  const overwriteRev = args.forceOverwrite ? args.tracker.resolveOverwriteRevision() : null;
  if (args.forceOverwrite && !overwriteRev) return;
  const expectedRevision = args.forceOverwrite ? overwriteRev! : args.tracker.baseRevisionRef.current;

  args.tracker.beginSaveAttempt(args.latestAssetRevRef.current ?? args.asset.revision);
  const token = {};
  args.saveTokenRef.current = token;
  const origin = args.captureSelectionContext(args.asset.id);
  const ticket = args.draftGuard.beginSave();
  const sameScope = () =>
    getActiveSpace() === origin.space && args.scopeGenRef.current === origin.scopeGen;
  args.setCardSaving(true);
  args.setCardError(null);
  args.setHasConflict(false);
  args.tracker.clearActiveConflict();
  try {
    const res = await api.describeAsset(
      buildDescribePayload(args.asset, args.draft, expectedRevision)
    );
    if (!sameScope()) return;
    if (args.draftGuard.isSessionCurrent(ticket)) {
      args.tracker.clearActiveConflict();
      args.setHasConflict(false);
      if (args.draftGuard.hasNewerEdits(ticket)) {
        args.tracker.advanceBase(res.asset.revision);
      } else {
        args.setEditingCard(false);
      }
    }
    await args.onSaved(res.asset, origin, res.linked_memories);
  } catch (e) {
    if (sameScope() && args.draftGuard.isSessionCurrent(ticket)) {
      applySaveDataCardError(e, expectedRevision, args);
    }
  } finally {
    if (args.saveTokenRef.current === token) {
      args.saveTokenRef.current = null;
      if (sameScope() && args.draftGuard.isSessionCurrent(ticket)) {
        args.setCardSaving(false);
      }
    }
  }
}

async function executeReloadConflictingCard(args: {
  asset: AssetRecord | null;
  scopeGenRef: MutableRefObject<number>;
  saveTokenRef: MutableRefObject<object | null>;
  reloadTokenRef: MutableRefObject<object | null>;
  draftGuard: ReturnType<typeof useDraftSaveGuard>;
  tracker: ConflictRevisionTracker<AssetRecord>;
  openCardEditor: (asset: AssetRecord, preserveObsolete?: boolean) => void;
  setCardReloading: (v: boolean) => void;
  setCardError: (v: string | null) => void;
}) {
  if (args.saveTokenRef.current !== null || args.reloadTokenRef.current !== null) return;
  const cached = args.tracker.conflictRecordRef.current;
  if (
    isValidAssetRecord(cached) &&
    (!args.asset || cached.id === args.asset.id) &&
    args.tracker.isFreshCandidate(cached.revision)
  ) {
    args.openCardEditor(cached, true);
    return;
  }
  if (!args.asset) return;
  const token = {};
  const ticket = args.draftGuard.beginSave();
  const authGen = args.tracker.captureAuthorityGen();
  const originSpace = getActiveSpace();
  const originScopeGen = args.scopeGenRef.current;
  const isAlive = () =>
    getActiveSpace() === originSpace &&
    args.scopeGenRef.current === originScopeGen &&
    args.draftGuard.isSessionCurrent(ticket);
  args.reloadTokenRef.current = token;
  args.setCardReloading(true);
  try {
    const res = await api.accessAsset(args.asset.id);
    if (!isAlive()) return;
    if (
      !isValidAssetRecord(res.asset) ||
      res.asset.id !== args.asset.id ||
      !args.tracker.isFreshCandidate(res.asset.revision) ||
      args.tracker.captureAuthorityGen() !== authGen
    ) {
      args.setCardError('Latest Data Card revision is not yet available; click Reload latest again.');
      return;
    }
    if (args.draftGuard.hasNewerEdits(ticket)) {
      args.tracker.acceptFetchedCandidate(res.asset.revision, res.asset, authGen);
      return;
    }
    args.openCardEditor(res.asset, true);
  } catch (e) {
    if (isAlive()) {
      args.setCardError(formatApiError(e, 'Failed to reload latest Data Card'));
    }
  } finally {
    if (args.reloadTokenRef.current === token) {
      args.reloadTokenRef.current = null;
      if (getActiveSpace() === originSpace && args.scopeGenRef.current === originScopeGen) {
        args.setCardReloading(false);
      }
    }
  }
}

function useObservedAssetRevision(
  selectedRev: string | null,
  hasConflict: boolean,
  cardSaving: boolean,
  observePropRevision: ConflictRevisionTracker<AssetRecord>['observePropRevision']
) {
  const latestAssetRevRef = useRef<string | null>(selectedRev);
  latestAssetRevRef.current = selectedRev;
  useEffect(() => {
    observePropRevision(selectedRev, hasConflict, cardSaving);
  }, [selectedRev, hasConflict, cardSaving, observePropRevision]);
  return latestAssetRevRef;
}

export function useAssetDataCard(opts: {
  scopeGen?: number;
  selectedAssetRevision?: string | null;
  captureSelectionContext: (assetId: string) => AssetSelectionOrigin;
  onSaved: (
    asset: AssetRecord,
    origin: AssetSelectionOrigin,
    linkedMemories: LinkedMemorySummary[]
  ) => Promise<void>;
}) {
  const scopeGenRef = useRef(opts.scopeGen ?? 0);
  scopeGenRef.current = opts.scopeGen ?? 0;
  const [editingCard, setEditingCard] = useState(false);
  const [draft, setDraft] = useState<DataCardDraft>(EMPTY_DRAFT);
  const [cardSaving, setCardSaving] = useState(false);
  const [cardReloading, setCardReloading] = useState(false);
  const [hasConflict, setHasConflict] = useState(false);
  const [cardError, setCardError] = useState<string | null>(null);
  const saveTokenRef = useRef<object | null>(null);
  const reloadTokenRef = useRef<object | null>(null);
  const draftGuard = useDraftSaveGuard();
  const tracker = useConflictRevisionTracker<AssetRecord>();
  const latestAssetRevRef = useObservedAssetRevision(
    opts.selectedAssetRevision ?? null, hasConflict, cardSaving, tracker.observePropRevision
  );

  const resetTransient = () => {
    draftGuard.resetSession();
    saveTokenRef.current = null; reloadTokenRef.current = null;
    setCardSaving(false); setCardReloading(false); setHasConflict(false); setCardError(null);
  };
  const openCardEditor = (asset: AssetRecord, preserveObsolete = false) => {
    const nextDraft = draftFromAsset(asset);
    resetTransient();
    if (preserveObsolete) tracker.rebaseSession(asset.revision ?? '');
    else tracker.resetSession(asset.revision ?? '');
    setDraft(nextDraft);
    setEditingCard(true);
  };
  const closeCardEditor = () => {
    resetTransient(); tracker.resetSession(''); setEditingCard(false);
  };
  const updateDraft = (patch: Partial<DataCardDraft>) => {
    draftGuard.markDirty(); setDraft((prev) => ({ ...prev, ...patch }));
  };
  const reloadConflictingCard = (asset?: AssetRecord | null) =>
    executeReloadConflictingCard({
      asset: asset ?? null, scopeGenRef, saveTokenRef, reloadTokenRef,
      draftGuard, tracker, openCardEditor, setCardReloading, setCardError,
    });
  const handleSaveDataCard = (asset: AssetRecord, forceOverwrite = false) =>
    executeSaveDataCard({
      asset, draft, forceOverwrite, hasConflict, scopeGenRef, saveTokenRef, reloadTokenRef, latestAssetRevRef,
      draftGuard, tracker, captureSelectionContext: opts.captureSelectionContext,
      onSaved: opts.onSaved, setCardSaving, setCardError, setHasConflict, setEditingCard,
    });

  return {
    editingCard, draft, cardSaving, cardReloading, cardError,
    canReloadConflict: hasConflict, canOverwriteConflict: tracker.canOverwriteWith(),
    openCardEditor, closeCardEditor, updateDraft, reloadConflictingCard, handleSaveDataCard,
  };
}
