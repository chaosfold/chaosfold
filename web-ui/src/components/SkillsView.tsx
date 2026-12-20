import { CLI_BIN } from '../branding';
import { useEffect, useMemo, useRef, useState } from 'react';
import {
  ArrowRight,
  ChevronDown,
  ChevronRight,
  Clock,
  Download,
  FileCode,
  FileText,
  Folder,
  FolderOpen,
  GitBranch,
  Package,
  Search,
  Terminal,
} from 'lucide-react';
import { api, formatBytes, formatUpdatedMeta } from '../lib/api';
import type { SkillInspectResponse, SkillSummary } from '../types';
import { MarkdownView } from './MarkdownView';

export interface SkillsViewProps {
  initialSkill?: string | null;
  initialFile?: string | null;
  refreshTick: number;
  onSelectSkill?: (slug: string, file: string) => void;
  onOpenMemory: (key: string) => void;
}

export interface SkillTreeNode {
  name: string;
  path: string;
  isDir: boolean;
  byteSize: number;
  fileCount: number;
  children: SkillTreeNode[];
}

interface SkillTreeBuilder {
  name: string;
  path: string;
  dirs: Map<string, SkillTreeBuilder>;
  files: { name: string; path: string; byteSize: number }[];
}

export function buildSkillFileTree(
  files: string[],
  fileSizes: Record<string, number>
): SkillTreeNode {
  const root: SkillTreeBuilder = {
    name: '/',
    path: '',
    dirs: new Map(),
    files: [],
  };

  for (const raw of files) {
    const segs = raw.split('/').filter(Boolean);
    if (segs.length === 0) continue;
    let cur = root;
    for (let i = 0; i < segs.length - 1; i += 1) {
      const seg = segs[i];
      const nextPath = cur.path ? `${cur.path}/${seg}` : seg;
      let dir = cur.dirs.get(seg);
      if (!dir) {
        dir = { name: seg, path: nextPath, dirs: new Map(), files: [] };
        cur.dirs.set(seg, dir);
      }
      cur = dir;
    }
    const leaf = segs[segs.length - 1];
    cur.files.push({
      name: leaf,
      path: segs.join('/'),
      byteSize: fileSizes[raw] ?? 0,
    });
  }

  const finalize = (node: SkillTreeBuilder, isRoot: boolean): SkillTreeNode => {
    const dirNodes = Array.from(node.dirs.values())
      .sort((a, b) => a.name.localeCompare(b.name))
      .map((d) => finalize(d, false));

    const fileNodes: SkillTreeNode[] = [...node.files]
      .sort((a, b) => {
        if (isRoot && (a.name === 'SKILL.md' || b.name === 'SKILL.md')) {
          return a.name === 'SKILL.md' ? -1 : 1;
        }
        return a.name.localeCompare(b.name);
      })
      .map((f) => ({
        name: f.name,
        path: f.path,
        isDir: false,
        byteSize: f.byteSize,
        fileCount: 1,
        children: [],
      }));

    const children = isRoot
      ? [
          ...fileNodes.filter((f) => f.name === 'SKILL.md'),
          ...dirNodes,
          ...fileNodes.filter((f) => f.name !== 'SKILL.md'),
        ]
      : [...dirNodes, ...fileNodes];

    const fileCount = children.reduce((acc, ch) => acc + ch.fileCount, 0);
    const byteSize = children.reduce((acc, ch) => acc + ch.byteSize, 0);

    return {
      name: node.name,
      path: node.path,
      isDir: true,
      byteSize,
      fileCount,
      children,
    };
  };

  return finalize(root, true);
}

function isScriptPath(path: string): boolean {
  return path.startsWith('scripts/') || path.endsWith('.sh') || path.endsWith('.py');
}

export function SkillsView({
  initialSkill = null,
  initialFile = null,
  refreshTick,
  onSelectSkill,
  onOpenMemory,
}: SkillsViewProps) {
  const [skills, setSkills] = useState<SkillSummary[]>([]);
  const [query, setQuery] = useState('');
  const [includeInactive, setIncludeInactive] = useState(false);
  const [selectedSlug, setSelectedSlug] = useState<string | null>(initialSkill || null);
  const [selectedFile, setSelectedFile] = useState<string>(initialFile || 'SKILL.md');
  const [detail, setDetail] = useState<SkillInspectResponse | null>(null);
  const [collapsedDirs, setCollapsedDirs] = useState<Record<string, boolean>>({});
  const [viewMode, setViewMode] = useState<'rendered' | 'raw'>('rendered');
  const [deprecating, setDeprecating] = useState(false);
  const [depReason, setDepReason] = useState('');
  const [depReplacedBy, setDepReplacedBy] = useState('');
  const [matNotice, setMatNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const selectedSlugRef = useRef(selectedSlug);
  const onSelectRef = useRef(onSelectSkill);
  selectedSlugRef.current = selectedSlug;
  onSelectRef.current = onSelectSkill;

  useEffect(() => {
    if (initialSkill) {
      setSelectedSlug(initialSkill);
      setSelectedFile(initialFile || 'SKILL.md');
    }
  }, [initialSkill, initialFile]);

  // Reset per-skill interactive state ONLY when switching skills, never on SSE refreshTick.
  useEffect(() => {
    setCollapsedDirs({});
    setViewMode('rendered');
    setDeprecating(false);
    setDepReason('');
    setDepReplacedBy('');
    setMatNotice(null);
    setError(null);
  }, [selectedSlug]);

  const fetchSkillList = () =>
    api.listSkills(query || undefined, 100, includeInactive || undefined);

  useEffect(() => {
    let active = true;
    void (async () => {
      try {
        const res = await fetchSkillList();
        if (!active) return;
        setSkills(res.skills);
        if (!selectedSlugRef.current && res.skills.length > 0) {
          setSelectedSlug(res.skills[0].slug);
          setSelectedFile('SKILL.md');
        }
      } catch (e) {
        if (!active) return;
        setError(e instanceof Error ? e.message : 'Failed to load skills');
      }
    })();
    return () => {
      active = false;
    };
  }, [query, includeInactive, refreshTick]);

  useEffect(() => {
    if (!selectedSlug) return;
    let active = true;
    void (async () => {
      try {
        const res = await api.inspectSkill(selectedSlug, selectedFile);
        if (!active) return;
        setDetail(res);
        setError(null);
        onSelectRef.current?.(res.slug, res.selected_file);
      } catch (e) {
        if (!active) return;
        setError(e instanceof Error ? e.message : 'Failed to inspect skill');
      }
    })();
    return () => {
      active = false;
    };
  }, [selectedSlug, selectedFile, refreshTick]);

  const fileTree = useMemo(
    () => (detail ? buildSkillFileTree(detail.files, detail.file_sizes) : null),
    [detail]
  );

  const handleMaterialize = async (slug: string) => {
    try {
      const res = await api.useSkill(slug);
      setMatNotice(
        `Materialized to ${res.local_dir} (${res.cache_hit ? 'cache hit' : 'unpacked'})`
      );
      const [listRes, inspRes] = await Promise.all([
        fetchSkillList(),
        api.inspectSkill(slug, selectedFile),
      ]);
      setSkills(listRes.skills);
      setDetail(inspRes);
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to materialize skill');
    }
  };

  const handleLifecycle = async (
    action: 'disable' | 'enable' | 'deprecate',
    slug: string
  ) => {
    try {
      const opts =
        action === 'deprecate'
          ? {
              reason: depReason.trim() || undefined,
              replaced_by: depReplacedBy.trim() || undefined,
            }
          : undefined;
      const res = await api.setSkillLifecycle(action, slug, opts);
      setDeprecating(false);
      setDepReason('');
      setDepReplacedBy('');
      setMatNotice(
        `Lifecycle updated: ${res.lifecycle_status}${res.cache_purged ? ' (local cache purged)' : ''}`
      );
      const [listRes, inspRes] = await Promise.all([
        fetchSkillList(),
        api.inspectSkill(slug, selectedFile),
      ]);
      setSkills(listRes.skills);
      setDetail(inspRes);
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Failed to update skill lifecycle');
    }
  };

  const toggleDir = (dirPath: string) => {
    setCollapsedDirs((prev) => ({ ...prev, [dirPath]: !prev[dirPath] }));
  };

  const renderTreeNodes = (nodes: SkillTreeNode[], depth: number) =>
    nodes.map((node) => {
      if (node.isDir) {
        const collapsed = Boolean(collapsedDirs[node.path]);
        return (
          <div key={node.path}>
            <button
              type="button"
              aria-expanded={!collapsed}
              onClick={() => toggleDir(node.path)}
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
            {!collapsed && renderTreeNodes(node.children, depth + 1)}
          </div>
        );
      }

      const active = detail?.selected_file === node.path;
      const script = isScriptPath(node.path);
      const isMd = node.path.endsWith('.md');
      return (
        <button
          key={node.path}
          type="button"
          onClick={() => setSelectedFile(node.path)}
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
    });

  const isMarkdownFile = Boolean(detail?.selected_file.endsWith('.md'));
  const summaryText = detail ? detail.descriptor.when_to_use || detail.description : '';
  const lifecycleStatus = detail?.lifecycle_status || 'verified';
  const isInactive = lifecycleStatus === 'disabled' || lifecycleStatus === 'deprecated';
  const inactiveReason = detail?.deprecation_reason || detail?.disabled_reason || null;

  return (
    <div className="flex h-full flex-col overflow-hidden">
      {/* Header */}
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
            {skills.length} skill{skills.length === 1 ? '' : 's'}
          </span>
        </div>
      </div>

      {/* 3-Column Package Explorer */}
      <div className="flex flex-1 flex-col overflow-y-auto lg:flex-row lg:overflow-hidden">
        {/* Column 1: Skill Catalog */}
        <aside
          aria-label="Skill catalog"
          className="flex max-h-56 w-full shrink-0 flex-col border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] lg:max-h-none lg:w-72 lg:border-b-0 lg:border-r"
        >
          <div className="space-y-2 border-b border-[var(--border-hairline)] p-3">
            <div className="relative">
              <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
              <input
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="Search skills, slugs, triggers…"
                className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs"
              />
            </div>
            <div className="flex items-center justify-between text-[11px]">
              <span className="text-[var(--ink-muted)]">Lifecycle</span>
              <button
                type="button"
                aria-pressed={includeInactive}
                onClick={() => setIncludeInactive((v) => !v)}
                className={`rounded-full px-2.5 py-0.5 font-medium transition ${
                  includeInactive
                    ? 'bg-indigo-600 text-white'
                    : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
                }`}
              >
                {includeInactive ? 'Showing inactive' : 'Show inactive'}
              </button>
            </div>
          </div>

          <div className="flex-1 space-y-1 overflow-y-auto p-2">
            {skills.map((sk) => {
              const active = sk.slug === selectedSlug;
              return (
                <button
                  key={sk.skill_id}
                  type="button"
                  onClick={() => {
                    setSelectedSlug(sk.slug);
                    setSelectedFile('SKILL.md');
                  }}
                  className={`w-full rounded-xl p-2.5 text-left transition ${
                    active
                      ? 'border border-indigo-500/35 bg-indigo-500/12'
                      : 'border border-transparent hover:bg-[var(--bg-canvas)]'
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="truncate text-xs font-semibold">{sk.title}</span>
                    <span className="font-mono-code shrink-0 rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-secondary)]">
                      {sk.version}
                    </span>
                  </div>
                  <div className="mt-0.5 truncate font-mono-code text-[11px] text-[var(--ink-muted)]">
                    {sk.slug}
                  </div>
                  <div className="mt-1.5 flex flex-wrap items-center gap-1.5 text-[10px] text-[var(--ink-muted)]">
                    <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5">
                      {sk.file_count} file{sk.file_count === 1 ? '' : 's'} ·{' '}
                      {formatBytes(sk.total_bytes)}
                    </span>
                    <span
                      className={`rounded px-1.5 py-0.5 font-medium ${
                        sk.inline_portable
                          ? 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-300'
                          : 'bg-amber-500/12 text-amber-800 dark:text-amber-300'
                      }`}
                    >
                      {sk.inline_portable ? 'Inline' : 'Local'}
                    </span>
                    {sk.materialized && (
                      <span className="rounded bg-sky-500/12 px-1.5 py-0.5 font-medium text-sky-700 dark:text-sky-300">
                        Cached
                      </span>
                    )}
                    {(sk.status === 'disabled' || sk.status === 'deprecated') && (
                      <span
                        className={`rounded px-1.5 py-0.5 font-semibold uppercase ${
                          sk.status === 'deprecated'
                            ? 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
                            : 'bg-amber-500/15 text-amber-800 dark:text-amber-300'
                        }`}
                      >
                        {sk.status}
                      </span>
                    )}
                    <span title={formatUpdatedMeta(sk.updated_at).full}>
                      Updated {formatUpdatedMeta(sk.updated_at).short}
                    </span>
                  </div>
                </button>
              );
            })}
            {skills.length === 0 && (
              <div className="px-3 py-8 text-center text-xs text-[var(--ink-muted)]">
                No skills matched. Save a skill bundle via{' '}
                <code className="font-mono-code">{CLI_BIN} skill save &lt;dir&gt;</code>.
              </div>
            )}
          </div>
        </aside>

        {/* Column 2: Internal Package File Hierarchy */}
        <aside
          aria-label="Skill package files"
          className="flex max-h-44 w-full shrink-0 flex-col border-b border-[var(--border-hairline)] bg-[var(--bg-surface)]/70 lg:max-h-none lg:w-64 lg:border-b-0 lg:border-r"
        >
          <div className="flex items-center justify-between border-b border-[var(--border-hairline)] px-3 py-2.5">
            <span className="text-[11px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
              Package Files {detail ? `(${detail.files.length})` : ''}
            </span>
          </div>
          <div className="flex-1 space-y-0.5 overflow-y-auto p-2">
            {fileTree ? (
              renderTreeNodes(fileTree.children, 0)
            ) : (
              <div className="px-2 py-6 text-center text-xs text-[var(--ink-muted)]">
                Select a skill to browse its internal files.
              </div>
            )}
          </div>
        </aside>

        {/* Column 3: Skill Card & File Content Viewer */}
        <div className="flex-1 p-3.5 sm:p-5 lg:overflow-y-auto">
          {error && (
            <div className="mb-4 rounded-xl border border-rose-500/30 bg-rose-500/10 px-4 py-2.5 text-xs text-rose-700 dark:text-rose-300">
              {error}
            </div>
          )}

          {detail ? (
            <div className="mx-auto max-w-4xl space-y-4">
              {/* Compact Skill Metadata Card */}
              <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
                      <span className="font-mono-code rounded-full bg-indigo-500/15 px-2 py-0.5 font-semibold text-indigo-700 dark:text-indigo-300">
                        {detail.version}
                      </span>
                      <span
                        className={`rounded-full px-2 py-0.5 font-medium ${
                          detail.inline_portable
                            ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                            : 'bg-amber-500/15 text-amber-800 dark:text-amber-300'
                        }`}
                      >
                        {detail.inline_portable ? 'Inline Control Plane' : 'Local Directory'}
                      </span>
                      <span className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 font-mono-code text-[var(--ink-secondary)]">
                        {detail.scope_id}
                      </span>
                      {isInactive && (
                        <span
                          className={`rounded-full px-2 py-0.5 font-semibold uppercase ${
                            lifecycleStatus === 'deprecated'
                              ? 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
                              : 'bg-amber-500/15 text-amber-800 dark:text-amber-300'
                          }`}
                        >
                          {lifecycleStatus}
                        </span>
                      )}
                      <span className="font-mono-code text-[var(--ink-muted)]">{detail.uri}</span>
                      <span
                        title={formatUpdatedMeta(detail.updated_at).exact}
                        className="inline-flex items-center gap-1 rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] font-medium text-[var(--ink-muted)]"
                      >
                        <Clock className="h-3 w-3 shrink-0" />
                        {formatUpdatedMeta(detail.updated_at).full}
                      </span>
                    </div>
                    <h2 className="mt-1.5 text-base font-bold">{detail.title}</h2>
                    {summaryText && (
                      <p className="mt-1 text-xs leading-relaxed text-[var(--ink-secondary)]">
                        {summaryText}
                      </p>
                    )}
                  </div>

                  <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                    {isInactive ? (
                      <button
                        type="button"
                        onClick={() => void handleLifecycle('enable', detail.slug)}
                        className="inline-flex items-center gap-1.5 rounded-xl bg-emerald-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-emerald-500"
                      >
                        Enable Skill
                      </button>
                    ) : (
                      <>
                        <button
                          type="button"
                          onClick={() => void handleMaterialize(detail.slug)}
                          className="inline-flex items-center gap-1.5 rounded-xl bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-indigo-500"
                        >
                          <Download className="h-3.5 w-3.5" />
                          {detail.materialized ? 'Refresh Local Cache' : 'Materialize to Cache'}
                        </button>
                        <button
                          type="button"
                          onClick={() => void handleLifecycle('disable', detail.slug)}
                          className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs font-medium text-[var(--ink-secondary)] hover:border-amber-400 hover:text-amber-700"
                        >
                          Disable
                        </button>
                        <button
                          type="button"
                          onClick={() => setDeprecating((v) => !v)}
                          className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs font-medium text-rose-600 hover:border-rose-400 dark:text-rose-400"
                        >
                          Deprecate
                        </button>
                      </>
                    )}
                  </div>
                </div>

                {isInactive && (
                  <div
                    className={`mt-3 rounded-xl border px-3 py-2 text-xs ${
                      lifecycleStatus === 'deprecated'
                        ? 'border-rose-500/30 bg-rose-500/10 text-rose-800 dark:text-rose-200'
                        : 'border-amber-500/30 bg-amber-500/10 text-amber-900 dark:text-amber-200'
                    }`}
                  >
                    <span className="font-semibold capitalize">{lifecycleStatus}</span>
                    {inactiveReason ? `: ${inactiveReason}` : ''}
                    {detail.replaced_by ? ` — Replaced by ${detail.replaced_by}` : ''}
                  </div>
                )}

                {deprecating && (
                  <div className="mt-3 space-y-2 rounded-xl border border-rose-500/30 bg-rose-500/[0.06] p-3 text-xs">
                    <div className="grid gap-2 sm:grid-cols-2">
                      <input
                        aria-label="Deprecation reason"
                        value={depReason}
                        onChange={(e) => setDepReason(e.target.value)}
                        placeholder="Deprecation reason (optional)"
                        className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1.5"
                      />
                      <input
                        aria-label="Replacement skill URI"
                        value={depReplacedBy}
                        onChange={(e) => setDepReplacedBy(e.target.value)}
                        placeholder="Replaced by URI (e.g. skill://workspace/new-sop)"
                        className="font-mono-code rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1.5"
                      />
                    </div>
                    <div className="flex justify-end gap-2">
                      <button
                        type="button"
                        onClick={() => setDeprecating(false)}
                        className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1"
                      >
                        Cancel
                      </button>
                      <button
                        type="button"
                        onClick={() => void handleLifecycle('deprecate', detail.slug)}
                        className="rounded-lg bg-rose-600 px-3 py-1 font-medium text-white hover:bg-rose-500"
                      >
                        Confirm Deprecate
                      </button>
                    </div>
                  </div>
                )}

                <div className="mt-3 flex flex-wrap items-center justify-between gap-2 rounded-xl bg-[var(--bg-canvas)] px-3 py-2 text-xs">
                  <code className="font-mono-code text-[11px] text-[var(--ink-primary)]">
                    {CLI_BIN} skill use {detail.slug}
                  </code>
                  {detail.local_dir && (
                    <span className="truncate font-mono-code text-[11px] text-[var(--ink-muted)]">
                      cache: {detail.local_dir}
                    </span>
                  )}
                </div>

                {matNotice && (
                  <div className="mt-2.5 rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 font-mono-code text-[11px] text-emerald-800 dark:text-emerald-300">
                    {matNotice}
                  </div>
                )}

                {detail.linked_memories.length > 0 && (
                  <div className="mt-3 border-t border-[var(--border-hairline)] pt-3">
                    <div className="mb-1.5 flex items-center gap-1 text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
                      <GitBranch className="h-3 w-3" /> Governing Memories (
                      {detail.linked_memories.length})
                    </div>
                    <div className="flex flex-wrap gap-1.5">
                      {detail.linked_memories.map((m) => (
                        <button
                          key={m.key}
                          type="button"
                          onClick={() => onOpenMemory(m.key)}
                          className="inline-flex items-center gap-1 rounded-lg border border-indigo-500/25 bg-indigo-500/[0.08] px-2.5 py-1 text-xs font-medium text-indigo-700 hover:bg-indigo-500/15 dark:text-indigo-300"
                        >
                          <span>{m.title}</span>
                          <ArrowRight className="h-3 w-3" />
                        </button>
                      ))}
                    </div>
                  </div>
                )}
              </div>

              {/* Active File Content Viewer */}
              <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
                <div className="mb-3 flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-hairline)] pb-2.5">
                  <div className="flex items-center gap-2">
                    <span className="font-mono-code text-xs font-semibold text-[var(--ink-primary)]">
                      {detail.selected_file}
                    </span>
                    <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-muted)]">
                      {formatBytes(
                        detail.file_sizes[detail.selected_file] ?? detail.content.length
                      )}
                    </span>
                  </div>

                  {isMarkdownFile && (
                    <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-xs">
                      <button
                        type="button"
                        onClick={() => setViewMode('rendered')}
                        className={`rounded-md px-2.5 py-0.5 font-medium ${
                          viewMode === 'rendered'
                            ? 'bg-[var(--bg-surface)] shadow-xs'
                            : 'text-[var(--ink-muted)]'
                        }`}
                      >
                        Rendered
                      </button>
                      <button
                        type="button"
                        onClick={() => setViewMode('raw')}
                        className={`rounded-md px-2.5 py-0.5 font-medium ${
                          viewMode === 'raw'
                            ? 'bg-[var(--bg-surface)] shadow-xs'
                            : 'text-[var(--ink-muted)]'
                        }`}
                      >
                        Raw
                      </button>
                    </div>
                  )}
                </div>

                {isMarkdownFile && viewMode === 'rendered' ? (
                  <MarkdownView content={detail.content} />
                ) : (
                  <pre className="font-mono-code max-h-[600px] overflow-auto rounded-xl bg-[#14171f] p-4 text-xs leading-relaxed text-slate-200">
                    {detail.content.split('\n').map((line, idx) => (
                      <div key={idx} className="flex">
                        <span className="mr-4 w-8 shrink-0 select-none text-right text-slate-500">
                          {idx + 1}
                        </span>
                        <span className="whitespace-pre-wrap break-all">{line}</span>
                      </div>
                    ))}
                  </pre>
                )}
              </div>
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
