import { X } from 'lucide-react';
import type {
  AssetRecord,
  CanvasCard,
  GraphOverviewNode,
  WorkstreamRefMeta,
} from '../../types';
import { filterPinMemories } from './canvasLayout';

interface CanvasPinModalProps {
  pinTab: 'memory' | 'ref' | 'asset';
  pinQuery: string;
  allMemories: GraphOverviewNode[];
  refsPreview: WorkstreamRefMeta[];
  allAssets: AssetRecord[];
  loading?: boolean;
  error?: string | null;
  onTabChange: (tab: 'memory' | 'ref' | 'asset') => void;
  onQueryChange: (query: string) => void;
  onPinCard: (card: Omit<CanvasCard, 'id' | 'x' | 'y'>) => void;
  onClose: () => void;
}

function PinModalItemList({
  pinTab,
  filteredPinMems,
  filteredRefs,
  filteredAssets,
  loading,
  error,
  onPinCard,
}: {
  pinTab: 'memory' | 'ref' | 'asset';
  filteredPinMems: GraphOverviewNode[];
  filteredRefs: WorkstreamRefMeta[];
  filteredAssets: AssetRecord[];
  loading: boolean;
  error: string | null;
  onPinCard: (card: Omit<CanvasCard, 'id' | 'x' | 'y'>) => void;
}) {
  const activeCount =
    pinTab === 'memory'
      ? filteredPinMems.length
      : pinTab === 'ref'
        ? filteredRefs.length
        : filteredAssets.length;
  return (
    <div className="flex-1 space-y-1.5 overflow-y-auto px-3 pb-3 text-xs">
      {error && (
        <div
          role="alert"
          className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-xs text-rose-700 dark:text-rose-300"
        >
          {error}
        </div>
      )}
      {loading && activeCount === 0 && (
        <p className="py-6 text-center text-xs text-[var(--ink-muted)]">Loading {pinTab}s…</p>
      )}
      {!loading && !error && activeCount === 0 && (
        <p className="py-6 text-center text-xs text-[var(--ink-muted)]">
          No matching {pinTab}s available to pin.
        </p>
      )}
      {pinTab === 'memory' &&
        filteredPinMems.map((m) => (
          <button
            key={m.key}
            onClick={() =>
              onPinCard({
                kind: 'memory', w: 310, h: 132, title: m.title, body: m.description,
                entity_key: m.key, color: 'emerald',
              })
            }
            className="w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-2.5 text-left hover:border-emerald-500"
          >
            <div className="font-semibold">{m.title}</div>
            <div className="font-mono-code text-[10px] text-[var(--ink-muted)]">{m.key}</div>
          </button>
        ))}
      {pinTab === 'ref' &&
        filteredRefs.map((r) => (
          <button
            key={r.id}
            onClick={() =>
              onPinCard({
                kind: 'ref', w: 300, h: 120, title: r.name, body: r.description,
                entity_key: r.id, color: 'paper',
              })
            }
            className="w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-2.5 text-left hover:border-sky-500"
          >
            <div className="font-semibold">{r.name}</div>
            <div className="truncate text-[11px] text-[var(--ink-muted)]">{r.description}</div>
          </button>
        ))}
      {pinTab === 'asset' &&
        filteredAssets.map((a) => (
          <button
            key={a.id}
            onClick={() =>
              onPinCard({
                kind: 'asset', w: 300, h: 125, title: a.title, body: `${a.uri}\n${a.description}`,
                entity_key: a.id, color: 'sky',
              })
            }
            className="w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-2.5 text-left hover:border-sky-500"
          >
            <div className="font-semibold">{a.title}</div>
            <div className="font-mono-code text-[10px] text-[var(--ink-muted)]">{a.uri}</div>
          </button>
        ))}
    </div>
  );
}

export function CanvasPinModal({
  pinTab,
  pinQuery,
  allMemories,
  refsPreview,
  allAssets,
  loading = false,
  error = null,
  onTabChange,
  onQueryChange,
  onPinCard,
  onClose,
}: CanvasPinModalProps) {
  const filteredPinMems = filterPinMemories(allMemories, pinQuery);
  const queryLower = pinQuery.toLowerCase();
  const filteredRefs = refsPreview.filter(
    (r) => !pinQuery.trim() || r.name.toLowerCase().includes(queryLower)
  );
  const filteredAssets = allAssets.filter(
    (a) => !pinQuery.trim() || a.title.toLowerCase().includes(queryLower)
  );

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/35 p-4"
      onClick={onClose}
    >
      <div
        className="flex max-h-[80vh] w-full max-w-lg flex-col rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-[var(--border-hairline)] px-4 py-3">
          <h3 className="text-sm font-semibold">Pin Knowledge Card to Canvas</h3>
          <button onClick={onClose} className="rounded p-1 hover:bg-[var(--bg-subtle)]">
            <X className="h-4 w-4" />
          </button>
        </div>
        <div className="flex gap-1 border-b border-[var(--border-hairline)] px-4 py-2 text-xs">
          {(['memory', 'ref', 'asset'] as const).map((t) => (
            <button
              key={t}
              onClick={() => onTabChange(t)}
              className={`rounded-md px-2.5 py-1 capitalize ${
                pinTab === t ? 'bg-indigo-600 text-white' : 'hover:bg-[var(--bg-subtle)]'
              }`}
            >
              {t}s
            </button>
          ))}
        </div>
        <div className="p-3">
          <input
            value={pinQuery}
            onChange={(e) => onQueryChange(e.target.value)}
            placeholder={`Filter ${pinTab}s…`}
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
          />
        </div>
        <PinModalItemList
          pinTab={pinTab}
          filteredPinMems={filteredPinMems}
          filteredRefs={filteredRefs}
          filteredAssets={filteredAssets}
          loading={loading}
          error={error}
          onPinCard={onPinCard}
        />
      </div>
    </div>
  );
}
