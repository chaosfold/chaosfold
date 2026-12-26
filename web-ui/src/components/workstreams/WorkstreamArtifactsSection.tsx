import { ChevronDown, ChevronRight, Database, Maximize2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { CLI_BIN } from '../../branding';
import { formatBytes } from '../../lib/api';
import type { WorkstreamStructuredArtifact } from '../../types';
import { DataTableExplorer } from '../DataTableExplorer';
import { ExpandablePanelModal } from './ExpandablePanelModal';
import type { ActiveArtifactState } from './useWorkstreamUiState';

interface WorkstreamArtifactsSectionProps {
  workstreamId?: string;
  structuredArtifacts: WorkstreamStructuredArtifact[];
  artifactState: ActiveArtifactState;
  onTogglePreview: (uri: string, version: string) => void;
}

function ArtifactCardsList({
  structuredArtifacts,
  artifactState,
  onTogglePreview,
}: {
  structuredArtifacts: WorkstreamStructuredArtifact[];
  artifactState: ActiveArtifactState;
  onTogglePreview: (uri: string, version: string) => void;
}) {
  return (
    <div className="space-y-2">
      {structuredArtifacts.map((art) => {
        const selectedVer = artifactState.uri === art.uri ? artifactState.version : art.version;
        const isOpen = artifactState.uri === art.uri && artifactState.preview !== null;
        return (
          <div
            key={art.asset_id}
            className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                <span className="font-mono-code font-semibold text-teal-800 dark:text-teal-300">
                  {art.shorthand}
                </span>
                <span className="rounded bg-teal-500/15 px-1.5 py-0.5 font-mono-code text-[10px] font-medium text-teal-800 dark:text-teal-200">
                  {art.version}
                </span>
                <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-secondary)]">
                  {art.kind === 'structured_json'
                    ? formatBytes(art.byte_size)
                    : `${art.row_count} rows`}
                </span>
                {art.sql_table && (
                  <span className="font-mono-code rounded border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-1.5 py-0.5 text-[10px] text-[var(--ink-secondary)]">
                    sql: {art.sql_table}
                  </span>
                )}
              </div>

              <div className="flex items-center gap-1.5">
                {art.versions.length > 1 && (
                  <select
                    aria-label={`Select version for ${art.shorthand}`}
                    value={selectedVer}
                    onChange={(e) => onTogglePreview(art.uri, e.target.value)}
                    className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 font-mono-code text-[11px]"
                  >
                    {art.versions.map((v) => (
                      <option key={v.version} value={v.version}>
                        {v.version}
                      </option>
                    ))}
                  </select>
                )}
                <button
                  type="button"
                  onClick={() => onTogglePreview(art.uri, selectedVer)}
                  className="rounded-lg border border-teal-500/30 bg-[var(--bg-canvas)] px-2.5 py-0.5 text-[11px] font-medium text-teal-700 hover:bg-teal-500/10 dark:text-teal-300"
                >
                  {isOpen ? 'Hide Preview' : 'Preview'}
                </button>
              </div>
            </div>

            {art.description && (
              <p className="mt-1 text-[11px] text-[var(--ink-secondary)]">{art.description}</p>
            )}

            {isOpen && artifactState.preview && (
              <div className="mt-2.5 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2.5">
                {artifactState.preview.rows && artifactState.preview.columns ? (
                  <DataTableExplorer
                    datasetKey={`${art.uri}@${selectedVer}`}
                    title={`${art.shorthand} (${selectedVer})`}
                    formatLabel="PARQUET"
                    columns={artifactState.preview.columns}
                    rows={artifactState.preview.rows}
                    totalRows={art.row_count}
                    truncated={art.row_count > artifactState.preview.rows.length}
                    sqlTable={art.sql_table}
                    compact
                  />
                ) : (
                  <pre className="font-mono-code overflow-x-auto text-[11px] text-[var(--ink-primary)]">
                    {JSON.stringify(artifactState.preview.value, null, 2)}
                  </pre>
                )}
              </div>
            )}
          </div>
        );
      })}
    </div>
  );
}

export function WorkstreamArtifactsSection({
  workstreamId,
  structuredArtifacts,
  artifactState,
  onTogglePreview,
}: WorkstreamArtifactsSectionProps) {
  const [collapsed, setCollapsed] = useState(false);
  const [modalOpen, setModalOpen] = useState(false);

  useEffect(() => {
    setCollapsed(false);
    setModalOpen(false);
  }, [workstreamId]);

  if (structuredArtifacts.length === 0) return null;

  const hasOpenPreview = artifactState.preview !== null;

  return (
    <>
      <section className="rounded-2xl border border-teal-500/25 bg-teal-500/[0.04] p-4 text-xs">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <button
            type="button"
            onClick={() => setCollapsed((v) => !v)}
            className="flex items-center gap-1.5 text-left text-xs font-semibold uppercase tracking-wider text-teal-800 hover:opacity-85 dark:text-teal-300"
          >
            {collapsed ? (
              <ChevronRight className="h-3.5 w-3.5" />
            ) : (
              <ChevronDown className="h-3.5 w-3.5" />
            )}
            <Database className="h-3.5 w-3.5" /> Structured Artifacts ({structuredArtifacts.length})
          </button>
          <div className="flex items-center gap-2">
            <span className="hidden text-[11px] text-[var(--ink-muted)] sm:inline">
              Managed via {CLI_BIN} data put · multi-version SQL &amp; sync
            </span>
            <button
              type="button"
              onClick={() => setModalOpen(true)}
              aria-label="Expand Structured Artifacts"
              title="Expand Structured Artifacts to full view"
              className="inline-flex items-center gap-1 rounded-md border border-teal-500/30 bg-[var(--bg-surface)] px-2 py-0.5 text-[10px] font-medium text-teal-700 hover:bg-teal-500/10 dark:text-teal-300"
            >
              <Maximize2 className="h-3 w-3" /> Expand
            </button>
          </div>
        </div>

        {!collapsed && (
          <div
            className={`mt-2.5 overflow-y-auto pr-1 ${
              hasOpenPreview ? 'max-h-[480px]' : 'max-h-[260px]'
            }`}
          >
            <ArtifactCardsList
              structuredArtifacts={structuredArtifacts}
              artifactState={artifactState}
              onTogglePreview={onTogglePreview}
            />
          </div>
        )}
      </section>

      <ExpandablePanelModal
        open={modalOpen}
        title={`Structured Artifacts (${structuredArtifacts.length})`}
        subtitle={`Managed via ${CLI_BIN} data put · multi-version SQL & cross-machine sync`}
        onClose={() => setModalOpen(false)}
      >
        <ArtifactCardsList
          structuredArtifacts={structuredArtifacts}
          artifactState={artifactState}
          onTogglePreview={onTogglePreview}
        />
      </ExpandablePanelModal>
    </>
  );
}
