import { Save, Sparkles } from 'lucide-react';
import type { AssetRecord } from '../../types';
import type { DataCardDraft } from './useAssetDataCard';

function DataCardConflictBanner({
  cardError,
  cardSaving,
  cardReloading,
  canReloadConflict,
  canOverwriteConflict,
  onReloadConflict,
  onForceOverwrite,
}: {
  cardError: string | null;
  cardSaving: boolean;
  cardReloading?: boolean;
  canReloadConflict?: boolean;
  canOverwriteConflict?: boolean;
  onReloadConflict?: () => void;
  onForceOverwrite?: () => void;
}) {
  if (!cardError) return null;
  const showActions = Boolean(canReloadConflict || canOverwriteConflict);
  return (
    <div
      role="alert"
      className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-rose-700 dark:text-rose-300"
    >
      <span>{cardError}</span>
      {showActions && (
        <div className="flex items-center gap-1.5">
          {onReloadConflict && (
            <button
              type="button"
              disabled={cardSaving || cardReloading}
              onClick={onReloadConflict}
              className="rounded border border-rose-500/40 px-2 py-0.5 text-[11px] hover:bg-rose-500/15 disabled:opacity-50"
            >
              {cardReloading ? 'Reloading…' : 'Reload latest'}
            </button>
          )}
          {onForceOverwrite && (
            <button
              type="button"
              disabled={cardSaving || cardReloading || !canOverwriteConflict}
              onClick={onForceOverwrite}
              className="rounded bg-rose-600 px-2 py-0.5 text-[11px] font-medium text-white hover:bg-rose-500 disabled:cursor-not-allowed disabled:opacity-50"
            >
              Overwrite
            </button>
          )}
        </div>
      )}
    </div>
  );
}

function DataCardMetadataInputs({
  draft,
  onChange,
}: {
  draft: DataCardDraft;
  onChange: (patch: Partial<DataCardDraft>) => void;
}) {
  return (
    <>
      <div className="grid gap-2.5 sm:grid-cols-2">
        <input
          value={draft.aliases}
          onChange={(e) => onChange({ aliases: e.target.value })}
          placeholder="Search aliases (comma-separated)"
          className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
        />
        <input
          value={draft.entities}
          onChange={(e) => onChange({ entities: e.target.value })}
          placeholder="Key entities / symbols (comma-separated)"
          className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
        />
      </div>
      <div className="grid gap-2.5 sm:grid-cols-2">
        <input
          value={draft.recipe}
          onChange={(e) => onChange({ recipe: e.target.value })}
          placeholder="Access recipe (SQL / DuckDB / Python snippet)"
          className="font-mono-code rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
        />
        <input
          value={draft.coverage}
          onChange={(e) => onChange({ coverage: e.target.value })}
          placeholder="Coverage window (e.g. 2025-01 ~ 2026-01)"
          className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
        />
      </div>
      <div className="grid gap-2.5 sm:grid-cols-3">
        <input
          value={draft.tags}
          onChange={(e) => onChange({ tags: e.target.value })}
          placeholder="Tags (comma-separated)"
          className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
        />
        <input
          value={draft.derivedFrom}
          onChange={(e) => onChange({ derivedFrom: e.target.value })}
          placeholder="Derived from URIs (comma-separated)"
          className="font-mono-code rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
        />
        <input
          value={draft.linkMems}
          onChange={(e) => onChange({ linkMems: e.target.value })}
          placeholder="Link memory keys (comma-separated)"
          className="font-mono-code rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
        />
      </div>
    </>
  );
}

function DataCardEditorForm({
  draft,
  cardSaving,
  cardReloading,
  cardError,
  canReloadConflict,
  canOverwriteConflict,
  onChange,
  onCancel,
  onSave,
  onForceOverwrite,
  onReloadConflict,
}: {
  draft: DataCardDraft;
  cardSaving: boolean;
  cardReloading?: boolean;
  cardError: string | null;
  canReloadConflict?: boolean;
  canOverwriteConflict?: boolean;
  onChange: (patch: Partial<DataCardDraft>) => void;
  onCancel: () => void;
  onSave: () => void;
  onForceOverwrite?: () => void;
  onReloadConflict?: () => void;
}) {
  return (
    <div className="mt-3 space-y-2.5 text-xs">
      <div className="grid gap-2.5 sm:grid-cols-2">
        <input
          value={draft.title}
          onChange={(e) => onChange({ title: e.target.value })}
          placeholder="Display title"
          className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
        />
        <select
          aria-label="Granularity"
          value={draft.granularity}
          onChange={(e) => onChange({ granularity: e.target.value })}
          className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
        >
          <option value="artifact">artifact (single file / report)</option>
          <option value="collection">collection (partitioned dataset / table)</option>
        </select>
      </div>
      <input
        list="wb-virtual-folders"
        value={draft.virtualPath}
        onChange={(e) => onChange({ virtualPath: e.target.value })}
        placeholder="Virtual folder path (logical only, e.g. Analytics/Telemetry/1min)"
        className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
      />
      <input
        value={draft.desc}
        onChange={(e) => onChange({ desc: e.target.value })}
        placeholder="Short description"
        className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
      />
      <textarea
        rows={2}
        value={draft.whenToUse}
        onChange={(e) => onChange({ whenToUse: e.target.value })}
        placeholder="When should an Agent cite or query this asset?"
        className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
      />
      <input
        value={draft.notFor}
        onChange={(e) => onChange({ notFor: e.target.value })}
        placeholder="Not for / boundaries (e.g. Do not use for production billing)"
        className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
      />
      <DataCardMetadataInputs draft={draft} onChange={onChange} />
      <DataCardConflictBanner
        cardError={cardError}
        cardSaving={cardSaving}
        cardReloading={cardReloading}
        canReloadConflict={canReloadConflict}
        canOverwriteConflict={canOverwriteConflict}
        onReloadConflict={onReloadConflict}
        onForceOverwrite={onForceOverwrite}
      />
      <div className="flex justify-end gap-2 pt-1">
        <button
          onClick={onCancel}
          className="rounded-lg border border-[var(--border-hairline)] px-3 py-1.5"
        >
          Cancel
        </button>
        <button
          disabled={cardSaving || cardReloading || Boolean(canReloadConflict || canOverwriteConflict)}
          onClick={onSave}
          className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-3.5 py-1.5 font-medium text-white hover:bg-indigo-500 disabled:cursor-not-allowed disabled:opacity-50"
        >
          <Save className="h-3.5 w-3.5" /> {cardSaving ? 'Saving…' : 'Save Data Card'}
        </button>
      </div>
    </div>
  );
}

function DataCardReadView({ asset }: { asset: AssetRecord }) {
  return (
    <div className="mt-3 space-y-2.5 text-xs">
      {(asset.descriptor.when_to_use || asset.description) && (
        <div>
          <span className="text-[10px] font-semibold uppercase tracking-wider text-emerald-600 dark:text-emerald-400">
            {asset.descriptor.when_to_use ? 'When to Use' : 'Routing Summary'}
          </span>
          <p className="mt-0.5 leading-relaxed">
            {asset.descriptor.when_to_use || asset.description}
          </p>
        </div>
      )}
      {asset.descriptor.not_for && (
        <div>
          <span className="text-[10px] font-semibold uppercase tracking-wider text-rose-600 dark:text-rose-400">
            Not For / Boundaries
          </span>
          <p className="mt-0.5 text-[var(--ink-secondary)]">{asset.descriptor.not_for}</p>
        </div>
      )}
      {asset.descriptor.access_recipe && (
        <div>
          <span className="text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
            Access Recipe
          </span>
          <pre className="font-mono-code mt-1 overflow-x-auto rounded-lg bg-[var(--bg-canvas)] px-3 py-2 text-[11px]">
            {asset.descriptor.access_recipe}
          </pre>
        </div>
      )}
      <div className="flex flex-wrap gap-1.5 pt-1">
        {asset.descriptor.aliases.map((al) => (
          <span
            key={`al:${al}`}
            className="rounded-full bg-indigo-500/12 px-2 py-0.5 text-[10px] font-medium text-indigo-700 dark:text-indigo-300"
          >
            alias: {al}
          </span>
        ))}
        {asset.descriptor.entities.map((en) => (
          <span
            key={`en:${en}`}
            className="rounded-full bg-sky-500/12 px-2 py-0.5 font-mono-code text-[10px] text-sky-700 dark:text-sky-300"
          >
            {en}
          </span>
        ))}
        {asset.tags.map((tg) => (
          <span
            key={`tg:${tg}`}
            className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] text-[var(--ink-secondary)]"
          >
            #{tg}
          </span>
        ))}
      </div>
    </div>
  );
}

export interface AssetDataCardPanelProps {
  asset: AssetRecord;
  editingCard: boolean;
  draft: DataCardDraft;
  cardSaving: boolean;
  cardReloading?: boolean;
  cardError: string | null;
  canReloadConflict?: boolean;
  canOverwriteConflict?: boolean;
  onOpenEditor: () => void;
  onDraftChange: (patch: Partial<DataCardDraft>) => void;
  onCancelEdit: () => void;
  onSaveCard: () => void;
  onForceOverwriteCard?: () => void;
  onReloadConflictingCard?: () => void;
}

export function AssetDataCardPanel({
  asset,
  editingCard,
  draft,
  cardSaving,
  cardReloading,
  cardError,
  canReloadConflict,
  canOverwriteConflict,
  onOpenEditor,
  onDraftChange,
  onCancelEdit,
  onSaveCard,
  onForceOverwriteCard,
  onReloadConflictingCard,
}: AssetDataCardPanelProps) {
  const hasDescriptor = Boolean(
    asset.descriptor.when_to_use ||
      asset.descriptor.not_for ||
      asset.descriptor.aliases.length > 0 ||
      asset.descriptor.entities.length > 0 ||
      asset.descriptor.access_recipe ||
      asset.tags.length > 0 ||
      (asset.descriptor.catalog_status === 'described' && asset.description)
  );

  return (
    <div className="rounded-2xl border border-indigo-500/25 bg-[var(--bg-surface)] p-5">
      <div className="flex items-center justify-between gap-2 border-b border-[var(--border-hairline)] pb-2.5">
        <div className="flex items-center gap-1.5 text-xs font-semibold text-indigo-700 dark:text-indigo-300">
          <Sparkles className="h-3.5 w-3.5" /> Semantic Data Card (Agent Routing Contract)
        </div>
        {asset.descriptor.coverage && !editingCard && (
          <span className="rounded-md bg-[var(--bg-canvas)] px-2 py-0.5 font-mono-code text-[10px] text-[var(--ink-secondary)]">
            Coverage: {asset.descriptor.coverage}
          </span>
        )}
      </div>

      {editingCard ? (
        <DataCardEditorForm
          draft={draft}
          cardSaving={cardSaving}
          cardReloading={cardReloading}
          cardError={cardError}
          canReloadConflict={canReloadConflict}
          canOverwriteConflict={canOverwriteConflict}
          onChange={onDraftChange}
          onCancel={onCancelEdit}
          onSave={onSaveCard}
          onForceOverwrite={onForceOverwriteCard}
          onReloadConflict={onReloadConflictingCard}
        />
      ) : hasDescriptor ? (
        <DataCardReadView asset={asset} />
      ) : (
        <div className="mt-3 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-dashed border-amber-500/35 bg-amber-500/6 px-3.5 py-3 text-xs">
          <span className="text-[var(--ink-secondary)]">
            No semantic Data Card yet — add <code className="font-mono-code">when_to_use</code>, aliases, or entities so Agents know when to retrieve this asset.
          </span>
          <button
            onClick={onOpenEditor}
            className="shrink-0 rounded-lg bg-indigo-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-indigo-500"
          >
            + Add Data Card
          </button>
        </div>
      )}
    </div>
  );
}
