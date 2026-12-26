import { Plus, X } from 'lucide-react';
import { APP_NAME } from '../../branding';
import type { RegisterExternalDraft } from './useAssetModals';

interface RegisterAssetModalProps {
  open: boolean;
  draft: RegisterExternalDraft;
  result: Record<string, unknown> | null;
  busy: boolean;
  onClose: () => void;
  onDraftChange: (patch: Partial<RegisterExternalDraft>) => void;
  onSubmit: () => void;
}

export function RegisterAssetModal({
  open,
  draft,
  result,
  busy,
  onClose,
  onDraftChange,
  onSubmit,
}: RegisterAssetModalProps) {
  if (!open) return null;
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/35 p-4"
      onClick={onClose}
    >
      <div
        className="w-full max-w-lg space-y-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5 shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between">
          <h3 className="text-sm font-semibold">Zero-Copy External Asset Registration</h3>
          <button onClick={onClose} className="rounded p-1 hover:bg-[var(--bg-subtle)]">
            <X className="h-4 w-4" />
          </button>
        </div>
        <p className="text-xs text-[var(--ink-secondary)]">
          Paste a local path (<code className="font-mono-code">~/Downloads/...</code>, <code className="font-mono-code">file:///...</code>) or S3 / R2 / object-storage URL. {APP_NAME} probes metadata in place without moving or copying your files.
        </p>
        <div className="space-y-2 text-xs">
          <input
            value={draft.url}
            onChange={(e) => onDraftChange({ url: e.target.value })}
            placeholder="s3://bucket/path.parquet  or  https://bucket.s3.us-east-1.amazonaws.com/...  or  file:///..."
            className="font-mono-code w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-2"
          />
          <div className="grid gap-2 sm:grid-cols-2">
            <input
              value={draft.title}
              onChange={(e) => onDraftChange({ title: e.target.value })}
              placeholder="Display title (optional)"
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
            />
            <select
              aria-label="Registration granularity"
              value={draft.granularity}
              onChange={(e) => onDraftChange({ granularity: e.target.value })}
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
            >
              <option value="">Granularity: auto</option>
              <option value="artifact">artifact</option>
              <option value="collection">collection</option>
            </select>
          </div>
          <input
            list="wb-virtual-folders"
            value={draft.virtualPath}
            onChange={(e) => onDraftChange({ virtualPath: e.target.value })}
            placeholder="Virtual folder path (optional, e.g. Engineering/Benchmarks/Latency)"
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
          />
          <input
            value={draft.desc}
            onChange={(e) => onDraftChange({ desc: e.target.value })}
            placeholder="Description / schema notes (optional)"
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
          />
          <input
            value={draft.whenToUse}
            onChange={(e) => onDraftChange({ whenToUse: e.target.value })}
            placeholder="When to use this asset (optional Data Card)"
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
          />
          <div className="grid gap-2 sm:grid-cols-2">
            <input
              value={draft.aliases}
              onChange={(e) => onDraftChange({ aliases: e.target.value })}
              placeholder="Aliases (comma-separated)"
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
            />
            <input
              value={draft.entities}
              onChange={(e) => onDraftChange({ entities: e.target.value })}
              placeholder="Entities / symbols (comma-separated)"
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
            />
          </div>
          <input
            value={draft.linkMem}
            onChange={(e) => onDraftChange({ linkMem: e.target.value })}
            placeholder="Link governing Memory keys (comma-separated, e.g. engineering.api-architecture)"
            className="font-mono-code w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
          />
        </div>

        {result && (
          <div
            className={`rounded-xl border p-3 text-xs ${
              result.status === 'ok'
                ? 'border-emerald-500/35 bg-emerald-500/10 text-emerald-800 dark:text-emerald-200'
                : result.status === 'credentials_required'
                  ? 'border-amber-500/35 bg-amber-500/10 text-amber-800 dark:text-amber-200'
                  : 'border-rose-500/35 bg-rose-500/10 text-rose-700 dark:text-rose-300'
            }`}
          >
            <div className="font-semibold">Status: {String(result.status)}</div>
            {typeof result.hint === 'string' && <p className="mt-1">{result.hint}</p>}
            {typeof result.uri === 'string' && (
              <p className="mt-1 font-mono-code">Registered as {result.uri}</p>
            )}
            {typeof result.error === 'string' && <p className="mt-1">{result.error}</p>}
          </div>
        )}

        <div className="flex justify-end gap-2">
          <button
            onClick={onClose}
            className="rounded-lg border border-[var(--border-hairline)] px-3 py-1.5 text-xs"
          >
            Close
          </button>
          <button
            disabled={busy}
            onClick={onSubmit}
            className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-4 py-1.5 text-xs font-medium text-white hover:bg-indigo-500"
          >
            <Plus className="h-3.5 w-3.5" /> {busy ? 'Probing…' : 'Register Zero-Copy'}
          </button>
        </div>
      </div>
    </div>
  );
}
