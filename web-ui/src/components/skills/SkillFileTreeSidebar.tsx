import {
  ChevronDown,
  ChevronRight,
  FileCode,
  FileText,
  Folder,
  FolderOpen,
  Terminal,
} from 'lucide-react';
import { formatBytes } from '../../lib/api';
import { isScriptPath, type SkillTreeNode } from './skillTree';

interface SkillTreeBranchProps {
  nodes: SkillTreeNode[];
  depth: number;
  selectedFile: string | undefined;
  collapsedDirs: Record<string, boolean>;
  onToggleDir: (dirPath: string) => void;
  onSelectFile: (filePath: string) => void;
}

function SkillTreeBranch({
  nodes,
  depth,
  selectedFile,
  collapsedDirs,
  onToggleDir,
  onSelectFile,
}: SkillTreeBranchProps) {
  return (
    <>
      {nodes.map((node) => {
        if (node.isDir) {
          const collapsed = Boolean(collapsedDirs[node.path]);
          return (
            <div key={node.path}>
              <button
                type="button"
                aria-expanded={!collapsed}
                onClick={() => onToggleDir(node.path)}
                style={{ paddingLeft: `${depth * 12 + 8}px` }}
                className="flex w-full items-center justify-between gap-1.5 rounded-lg py-1.5 pr-2 text-left text-xs font-medium text-[var(--ink-secondary)] hover:bg-[var(--bg-canvas)] hover:text-[var(--ink-primary)]"
              >
                <span className="flex min-w-0 items-center gap-1.5">
                  {collapsed ? (
                    <ChevronRight className="h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
                  ) : (
                    <ChevronDown className="h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
                  )}
                  {collapsed ? (
                    <Folder className="h-3.5 w-3.5 shrink-0 text-amber-500" />
                  ) : (
                    <FolderOpen className="h-3.5 w-3.5 shrink-0 text-amber-500" />
                  )}
                  <span className="truncate font-mono-code">{node.name}/</span>
                </span>
                <span className="shrink-0 rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-muted)]">
                  {node.fileCount}
                </span>
              </button>
              {!collapsed && (
                <SkillTreeBranch
                  nodes={node.children}
                  depth={depth + 1}
                  selectedFile={selectedFile}
                  collapsedDirs={collapsedDirs}
                  onToggleDir={onToggleDir}
                  onSelectFile={onSelectFile}
                />
              )}
            </div>
          );
        }

        const active = selectedFile === node.path;
        const script = isScriptPath(node.path);
        const isMd = node.path.endsWith('.md');
        return (
          <button
            key={node.path}
            type="button"
            onClick={() => onSelectFile(node.path)}
            style={{ paddingLeft: `${depth * 12 + 12}px` }}
            className={`flex w-full items-center justify-between gap-1.5 rounded-lg py-1.5 pr-2 text-left text-xs transition ${
              active
                ? 'bg-indigo-500/12 font-semibold text-indigo-700 dark:text-indigo-300'
                : 'text-[var(--ink-primary)] hover:bg-[var(--bg-canvas)]'
            }`}
          >
            <span className="flex min-w-0 items-center gap-1.5">
              {isMd ? (
                <FileText className="h-3.5 w-3.5 shrink-0 text-indigo-500" />
              ) : script ? (
                <Terminal className="h-3.5 w-3.5 shrink-0 text-emerald-500" />
              ) : (
                <FileCode className="h-3.5 w-3.5 shrink-0 text-sky-500" />
              )}
              <span className="truncate font-mono-code">{node.name}</span>
              {node.path.startsWith('scripts/') && (
                <span className="shrink-0 rounded bg-emerald-500/15 px-1 py-0.2 font-mono-code text-[9px] font-semibold text-emerald-700 dark:text-emerald-300">
                  +x
                </span>
              )}
            </span>
            <span className="shrink-0 text-[10px] text-[var(--ink-muted)]">
              {formatBytes(node.byteSize)}
            </span>
          </button>
        );
      })}
    </>
  );
}

interface SkillFileTreeSidebarProps {
  fileTree: SkillTreeNode | null;
  fileCount: number | null;
  selectedFile: string | undefined;
  collapsedDirs: Record<string, boolean>;
  onToggleDir: (dirPath: string) => void;
  onSelectFile: (filePath: string) => void;
}

export function SkillFileTreeSidebar({
  fileTree,
  fileCount,
  selectedFile,
  collapsedDirs,
  onToggleDir,
  onSelectFile,
}: SkillFileTreeSidebarProps) {
  return (
    <aside
      aria-label="Skill package files"
      className="flex max-h-44 w-full shrink-0 flex-col border-b border-[var(--border-hairline)] bg-[var(--bg-surface)]/70 lg:max-h-none lg:w-64 lg:border-b-0 lg:border-r"
    >
      <div className="flex items-center justify-between border-b border-[var(--border-hairline)] px-3 py-2.5">
        <span className="text-[11px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
          Package Files {fileCount !== null ? `(${fileCount})` : ''}
        </span>
      </div>
      <div className="flex-1 space-y-0.5 overflow-y-auto p-2">
        {fileTree ? (
          <SkillTreeBranch
            nodes={fileTree.children}
            depth={0}
            selectedFile={selectedFile}
            collapsedDirs={collapsedDirs}
            onToggleDir={onToggleDir}
            onSelectFile={onSelectFile}
          />
        ) : (
          <div className="px-2 py-6 text-center text-xs text-[var(--ink-muted)]">
            Select a skill to browse its internal files.
          </div>
        )}
      </div>
    </aside>
  );
}
