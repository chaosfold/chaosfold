import { Package } from 'lucide-react';
import { CLI_BIN } from '../branding';
import { buildSkillFileTree, type SkillTreeNode } from './skills/skillTree';
import { useSkillsStudio } from './skills/useSkillsStudio';
import { SkillCatalogSidebar } from './skills/SkillCatalogSidebar';
import { SkillFileTreeSidebar } from './skills/SkillFileTreeSidebar';
import { SkillMetadataCard } from './skills/SkillMetadataCard';
import { SkillContentViewer } from './skills/SkillContentViewer';

export { buildSkillFileTree, type SkillTreeNode };

export interface SkillsViewProps {
  initialSkill?: string | null;
  initialFile?: string | null;
  refreshTick: number;
  scopeGen?: number;
  onSelectSkill?: (slug: string, file: string) => void;
  onOpenMemory: (key: string) => void;
}

export function SkillsView({
  initialSkill = null,
  initialFile = null,
  refreshTick,
  scopeGen = 0,
  onSelectSkill,
  onOpenMemory,
}: SkillsViewProps) {
  const studio = useSkillsStudio(initialSkill, initialFile, refreshTick, onSelectSkill, scopeGen);

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-5 py-3">
        <div>
          <h1 className="text-base font-bold tracking-tight">Skills Studio</h1>
          <p className="text-xs text-[var(--ink-secondary)]">
            Portable Control Plane skill packages (<code className="font-mono-code">SKILL.md</code>,{' '}
            <code className="font-mono-code">scripts/</code>,{' '}
            <code className="font-mono-code">references/</code>,{' '}
            <code className="font-mono-code">agents/</code>) synced inline across replicas via{' '}
            <code className="font-mono-code">{CLI_BIN} skill</code>
          </p>
        </div>
        <div className="flex items-center gap-2 text-xs text-[var(--ink-secondary)]">
          <span className="inline-flex items-center gap-1.5 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1 font-medium">
            <Package className="h-3.5 w-3.5 text-indigo-500" />
            {studio.skills.length} skill{studio.skills.length === 1 ? '' : 's'}
          </span>
        </div>
      </div>

      <div className="flex flex-1 flex-col overflow-y-auto lg:flex-row lg:overflow-hidden">
        <SkillCatalogSidebar
          skills={studio.skills}
          query={studio.query}
          includeInactive={studio.includeInactive}
          selectedTarget={studio.selectedTarget}
          selectedSkillId={studio.detail?.skill_id ?? null}
          onQueryChange={studio.setQuery}
          onToggleInactive={() => studio.setIncludeInactive((v) => !v)}
          onSelectSkill={studio.selectSkill}
        />

        <SkillFileTreeSidebar
          fileTree={studio.fileTree}
          fileCount={studio.detail ? studio.detail.files.length : null}
          selectedFile={studio.detail?.selected_file}
          collapsedDirs={studio.collapsedDirs}
          onToggleDir={studio.toggleDir}
          onSelectFile={studio.setSelectedFile}
        />

        <div className="flex-1 p-3.5 sm:p-5 lg:overflow-y-auto">
          {studio.error && (
            <div
              role="alert"
              className="mb-4 rounded-xl border border-rose-500/30 bg-rose-500/10 px-4 py-2.5 text-xs text-rose-700 dark:text-rose-300"
            >
              {studio.error}
            </div>
          )}

          {studio.detail ? (
            <div className="mx-auto max-w-4xl space-y-4">
              <SkillMetadataCard
                detail={studio.detail}
                deprecating={studio.deprecating}
                actionBusy={studio.actionBusy}
                depReason={studio.depReason}
                depReplacedBy={studio.depReplacedBy}
                matNotice={studio.matNotice}
                onToggleDeprecating={() => studio.setDeprecating((v) => !v)}
                onCancelDeprecating={() => studio.setDeprecating(false)}
                onDepReasonChange={studio.setDepReason}
                onDepReplacedByChange={studio.setDepReplacedBy}
                onMaterialize={(slug) => void studio.handleMaterialize(slug)}
                onLifecycle={(action, slug) => void studio.handleLifecycle(action, slug)}
                onOpenMemory={onOpenMemory}
              />

              <SkillContentViewer
                detail={studio.detail}
                viewMode={studio.viewMode}
                onViewModeChange={studio.setViewMode}
                onSelectFile={studio.setSelectedFile}
              />
            </div>
          ) : (
            <div className="flex h-full items-center justify-center text-sm text-[var(--ink-muted)]">
              Select a skill package to inspect its file hierarchy and SOP contents.
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
