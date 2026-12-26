import { Cloud, Database, Inbox, Table2 } from 'lucide-react';

interface AssetsHeaderProps {
  assetsCount: number;
  catalogCount: number;
  pendingCandidatesCount: number;
  subTab: 'assets' | 'sql';
  onOpenCandidates: () => void;
  onOpenRegister: () => void;
  onSelectSubTab: (tab: 'assets' | 'sql') => void;
}

export function AssetsHeader({
  assetsCount,
  catalogCount,
  pendingCandidatesCount,
  subTab,
  onOpenCandidates,
  onOpenRegister,
  onSelectSubTab,
}: AssetsHeaderProps) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-5 py-3">
      <div>
        <h1 className="text-base font-bold tracking-tight">Data Assets</h1>
        <p className="text-xs text-[var(--ink-secondary)]">
          Zero-copy indexing for scattered local folders & S3-compatible object storage with smart virtual directory trees (physical files never moved), Data Cards, lineage DAG, and managed Parquet datasets via DataFusion SQL
        </p>
      </div>
      <div className="flex items-center gap-2">
        <button
          onClick={onOpenCandidates}
          className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs font-medium hover:border-indigo-400"
        >
          <Inbox className="h-3.5 w-3.5 text-amber-500" />
          Candidates
          {pendingCandidatesCount > 0 && (
            <span className="rounded-full bg-amber-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-amber-800 dark:text-amber-200">
              {pendingCandidatesCount}
            </span>
          )}
        </button>
        <button
          onClick={onOpenRegister}
          className="inline-flex items-center gap-1.5 rounded-xl bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-indigo-500"
        >
          <Cloud className="h-3.5 w-3.5" /> Register External URL (S3 / Cloud / File)
        </button>
        <div className="flex items-center gap-1 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-1 text-xs">
          <button
            onClick={() => onSelectSubTab('assets')}
            className={`inline-flex items-center gap-1.5 rounded-lg px-3 py-1 font-medium ${
              subTab === 'assets' ? 'bg-[var(--bg-surface)] shadow-xs' : 'text-[var(--ink-secondary)]'
            }`}
          >
            <Database className="h-3.5 w-3.5" /> Catalog ({assetsCount})
          </button>
          <button
            onClick={() => onSelectSubTab('sql')}
            className={`inline-flex items-center gap-1.5 rounded-lg px-3 py-1 font-medium ${
              subTab === 'sql' ? 'bg-[var(--bg-surface)] shadow-xs' : 'text-[var(--ink-secondary)]'
            }`}
          >
            <Table2 className="h-3.5 w-3.5" /> SQL & Recipes ({catalogCount})
          </button>
        </div>
      </div>
    </div>
  );
}
