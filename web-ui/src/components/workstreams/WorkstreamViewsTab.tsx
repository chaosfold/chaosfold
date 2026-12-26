import { CLI_BIN } from '../../branding';
import type { ViewSummary } from '../../types';
import { DynamicViewCanvas } from '../DynamicView';

interface WorkstreamViewsTabProps {
  workstreamSlug: string;
  activeViews: ViewSummary[];
  selectedWsViewUri: string | null;
  refreshTick: number;
  onSelectViewUri: (uri: string) => void;
  onOpenMemory: (key: string) => void;
  onArchived: () => void;
}

export function WorkstreamViewsTab({
  workstreamSlug,
  activeViews,
  selectedWsViewUri,
  refreshTick,
  onSelectViewUri,
  onOpenMemory,
  onArchived,
}: WorkstreamViewsTabProps) {
  return (
    <div className="flex flex-1 flex-col overflow-hidden">
      {activeViews.length > 1 && (
        <div className="flex flex-wrap items-center gap-1.5 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-5 py-2">
          {activeViews.map((v) => {
            const effUri = selectedWsViewUri ?? activeViews[0].uri;
            const isSel = v.uri === effUri;
            return (
              <button
                key={v.id}
                onClick={() => onSelectViewUri(v.uri)}
                className={`rounded-lg px-2.5 py-1 text-xs font-medium transition ${
                  isSel
                    ? 'bg-indigo-600 text-white'
                    : 'bg-[var(--bg-canvas)] text-[var(--ink-secondary)]'
                }`}
              >
                {v.title}
              </button>
            );
          })}
        </div>
      )}
      <div className="flex-1 overflow-hidden">
        {activeViews.length > 0 ? (
          <DynamicViewCanvas
            targetUri={selectedWsViewUri ?? activeViews[0].uri}
            workstreamSlug={workstreamSlug}
            refreshTick={refreshTick}
            onOpenMemory={onOpenMemory}
            onArchived={onArchived}
          />
        ) : (
          <div className="flex h-full items-center justify-center p-8 text-xs text-[var(--ink-muted)]">
            No active views bound to this workstream yet. Run{' '}
            <code className="mx-1 font-mono-code">
              {CLI_BIN} view put @ws/&lt;name&gt; --file spec.json
            </code>
            .
          </div>
        )}
      </div>
    </div>
  );
}
