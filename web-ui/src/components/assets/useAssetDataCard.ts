import { useState } from 'react';
import { api, ApiError, getActiveSpace } from '../../lib/api';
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

function extractConflictAsset(body: unknown): AssetRecord | null {
  if (!body || typeof body !== 'object' || !('current' in body)) return null;
  const cur = (body as { current?: unknown }).current;
  if (!cur || typeof cur !== 'object' || !('id' in cur) || !('revision' in cur)) return null;
  return cur as AssetRecord;
}

interface SaveDataCardRunArgs {
  asset: AssetRecord;
  draft: DataCardDraft;
  draftBaseRevision: string;
  conflictLatestAsset: AssetRecord | null;
  forceOverwrite: boolean;
  draftGuard: ReturnType<typeof useDraftSaveGuard>;
  captureSelectionContext: (assetId: string) => AssetSelectionOrigin;
  onSaved: (
    asset: AssetRecord,
    origin: AssetSelectionOrigin,
    linkedMemories: LinkedMemorySummary[]
  ) => Promise<void>;
  setCardSaving: (v: boolean) => void;
  setCardError: (v: string | null) => void;
  setConflictLatestAsset: (v: AssetRecord | null) => void;
  setDraftBaseRevision: (v: string) => void;
  setEditingCard: (v: boolean) => void;
}

async function executeSaveDataCard(args: SaveDataCardRunArgs): Promise<void> {
  const origin = args.captureSelectionContext(args.asset.id);
  const ticket = args.draftGuard.beginSave();
  const expectedRevision = args.forceOverwrite
    ? (args.conflictLatestAsset?.revision ?? args.asset.revision)
    : args.draftBaseRevision;
  args.setCardSaving(true);
  args.setCardError(null);
  try {
    const res = await api.describeAsset(
      buildDescribePayload(args.asset, args.draft, expectedRevision)
    );
    if (getActiveSpace() !== origin.space) return;
    if (args.draftGuard.isSessionCurrent(ticket)) {
      args.setConflictLatestAsset(null);
      if (args.draftGuard.hasNewerEdits(ticket)) {
        args.setDraftBaseRevision(res.asset.revision);
      } else {
        args.setEditingCard(false);
      }
    }
    await args.onSaved(res.asset, origin, res.linked_memories);
  } catch (e) {
    if (getActiveSpace() === origin.space && args.draftGuard.isSessionCurrent(ticket)) {
      if (e instanceof ApiError && e.status === 409) {
        args.setConflictLatestAsset(extractConflictAsset(e.body));
        args.setCardError(
          'Data Card updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your draft.'
        );
      } else {
        args.setCardError(e instanceof Error ? e.message : 'Failed to save Data Card');
      }
    }
  } finally {
    if (getActiveSpace() === origin.space && args.draftGuard.isSessionCurrent(ticket)) {
      args.setCardSaving(false);
    }
  }
}

export function useAssetDataCard(opts: {
  captureSelectionContext: (assetId: string) => AssetSelectionOrigin;
  onSaved: (
    asset: AssetRecord,
    origin: AssetSelectionOrigin,
    linkedMemories: LinkedMemorySummary[]
  ) => Promise<void>;
}) {
  const [editingCard, setEditingCard] = useState(false);
  const [draft, setDraft] = useState<DataCardDraft>(EMPTY_DRAFT);
  const [draftBaseRevision, setDraftBaseRevision] = useState('');
  const [conflictLatestAsset, setConflictLatestAsset] = useState<AssetRecord | null>(null);
  const [cardSaving, setCardSaving] = useState(false);
  const [cardError, setCardError] = useState<string | null>(null);
  const draftGuard = useDraftSaveGuard();

  const openCardEditor = (asset: AssetRecord) => {
    draftGuard.resetSession();
    setDraft(draftFromAsset(asset));
    setDraftBaseRevision(asset.revision ?? '');
    setConflictLatestAsset(null);
    setCardSaving(false);
    setCardError(null);
    setEditingCard(true);
  };

  const closeCardEditor = () => {
    draftGuard.resetSession();
    setCardSaving(false);
    setEditingCard(false);
    setDraftBaseRevision('');
    setConflictLatestAsset(null);
    setCardError(null);
  };

  const updateDraft = (patch: Partial<DataCardDraft>) => {
    draftGuard.markDirty();
    setDraft((prev) => ({ ...prev, ...patch }));
  };

  const reloadConflictingCard = () => {
    if (conflictLatestAsset) {
      openCardEditor(conflictLatestAsset);
    }
  };

  const handleSaveDataCard = (asset: AssetRecord, forceOverwrite = false) =>
    executeSaveDataCard({
      asset,
      draft,
      draftBaseRevision,
      conflictLatestAsset,
      forceOverwrite,
      draftGuard,
      captureSelectionContext: opts.captureSelectionContext,
      onSaved: opts.onSaved,
      setCardSaving,
      setCardError,
      setConflictLatestAsset,
      setDraftBaseRevision,
      setEditingCard,
    });

  return {
    editingCard, draft, cardSaving, cardError,
    canOverwriteConflict: Boolean(conflictLatestAsset),
    openCardEditor, closeCardEditor, updateDraft, reloadConflictingCard, handleSaveDataCard,
  };
}
