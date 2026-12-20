import { useEffect, useRef, useState } from 'react';
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  ArrowUp,
  Check,
  Edit3,
  FileCode2,
  GitBranch,
  Link2,
  Plus,
  Save,
  Sparkles,
  Tag,
  X,
} from 'lucide-react';
import { api, ApiError, formatShortDate } from '../lib/api';
import type { GoverningRouterBrief, MemoryRecord } from '../types';
import { MarkdownView } from './MarkdownView';

interface MemoryInspectorProps {
  memoryKey: string | null;
  canGoBack?: boolean;
  onBack?: () => void;
  onClose: () => void;
  onOpenMemory: (key: string) => void;
  onOpenSkill?: (slug: string) => void;
  onUpdated?: () => void;
}

export function MemoryInspector({
  memoryKey,
  canGoBack = false,
  onBack,
  onClose,
  onOpenMemory,
  onOpenSkill,
  onUpdated,
}: MemoryInspectorProps) {
  const [memory, setMemory] = useState<MemoryRecord | null>(null);
  const [loadedKey, setLoadedKey] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [editing, setEditing] = useState(false);
  const [saving, setSaving] = useState(false);
  const [savedToast, setSavedToast] = useState<string | null>(null);
  const [draftBaseRevision, setDraftBaseRevision] = useState('');
  const [saveConflict, setSaveConflict] = useState<string | null>(null);
  const toastTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const loadReqSeqRef = useRef(0);
  const editorGenRef = useRef(0);

  useEffect(() => () => clearTimeout(toastTimerRef.current), []);

  const [draftTitle, setDraftTitle] = useState('');
  const [draftDesc, setDraftDesc] = useState('');
  const [draftBody, setDraftBody] = useState('');
  const [draftLayer, setDraftLayer] = useState('detailed');
  const [draftStatus, setDraftStatus] = useState('active');
  const [draftFreshness, setDraftFreshness] = useState('workflow');
  const [draftInit, setDraftInit] = useState(false);

  const [newAlias, setNewAlias] = useState('');
  const [newEdgeKind, setNewEdgeKind] = useState('load_next');
  const [newEdgeDst, setNewEdgeDst] = useState('');
  const [reachableFromInit, setReachableFromInit] = useState(true);
  const [suggestedParents, setSuggestedParents] = useState<string[]>([]);
  const [attachParentKey, setAttachParentKey] = useState('');
  const [activationScore, setActivationScore] = useState(0);
  const [citationDays, setCitationDays] = useState(0);
  const [parents, setParents] = useState<string[]>([]);
  const [governingRouters, setGoverningRouters] = useState<GoverningRouterBrief[]>([]);
  const [supersededBy, setSupersededBy] = useState<string[]>([]);
  const [linkedSkills, setLinkedSkills] = useState<string[]>([]);

  const applyMemoryResponse = (res: Awaited<ReturnType<typeof api.getMemory>>) => {
    setMemory(res.memory);
    setActivationScore(res.activation_score ?? 0);
    setCitationDays(res.citation_days ?? 0);
    setParents(res.parents ?? []);
    setGoverningRouters(res.governing_routers ?? []);
    setSupersededBy(res.superseded_by ?? []);
    setLinkedSkills(res.linked_skills);
    setReachableFromInit(res.reachable_from_init ?? true);
    const roots = res.suggested_init_roots ?? [];
    setSuggestedParents(roots);
    setAttachParentKey(roots[0] ?? '');
  };

  const syncDraftsFromMemory = (m: MemoryRecord) => {
    setDraftTitle(m.title);
    setDraftDesc(m.description);
    setDraftBody(m.body);
    setDraftLayer(m.layer);
    setDraftStatus(m.status);
    setDraftFreshness(m.freshness_profile);
    setDraftInit(m.is_init);
    setDraftBaseRevision(m.revision);
    setSaveConflict(null);
  };

  const beginEdit = (m: MemoryRecord) => {
    editorGenRef.current += 1;
    syncDraftsFromMemory(m);
    setEditing(true);
  };

  const closeEditor = () => {
    editorGenRef.current += 1;
    setSaveConflict(null);
    setSaving(false);
    setEditing(false);
  };

  const load = async (key: string, preserveDraft = false) => {
    const reqSeq = ++loadReqSeqRef.current;
    if (!preserveDraft) {
      setLoading(true);
      setError(null);
      setSaveConflict(null);
    }
    try {
      const res = await api.getMemory(key);
      if (reqSeq !== loadReqSeqRef.current) {
        return;
      }
      applyMemoryResponse(res);
      setLoadedKey(key);
      if (!preserveDraft) {
        syncDraftsFromMemory(res.memory);
        setEditing(false);
      }
    } catch (e) {
      if (reqSeq !== loadReqSeqRef.current) {
        return;
      }
      setError(e instanceof Error ? e.message : 'Failed to load memory');
    } finally {
      if (reqSeq === loadReqSeqRef.current && !preserveDraft) {
        setLoading(false);
      }
    }
  };

  useEffect(() => {
    loadReqSeqRef.current += 1;
    editorGenRef.current += 1;
    setSaving(false);
    setEditing(false);
    setSaveConflict(null);
    setError(null);
    if (memoryKey) {
      void load(memoryKey);
    } else {
      setMemory(null);
      setLoadedKey(null);
    }
  }, [memoryKey]);

  if (!memoryKey) return null;

  const activeMemory = memory && loadedKey === memoryKey ? memory : null;

  const flash = (msg: string) => {
    setSavedToast(msg);
    clearTimeout(toastTimerRef.current);
    toastTimerRef.current = setTimeout(() => setSavedToast(null), 2400);
  };

  const handleSave = async (target: MemoryRecord, forceOverwrite = false) => {
    const saveEditorGen = editorGenRef.current;
    setSaving(true);
    setError(null);
    setSaveConflict(null);
    try {
      const res = await api.upsertMemory(target.key, {
        title: draftTitle,
        description: draftDesc,
        body: draftBody,
        layer: draftLayer,
        status: draftStatus,
        freshness_profile: draftFreshness,
        is_init: draftInit,
        expected_revision: forceOverwrite ? target.revision : draftBaseRevision,
      });
      if (editorGenRef.current !== saveEditorGen) {
        onUpdated?.();
        return;
      }
      setMemory(res.memory);
      setDraftBaseRevision(res.memory.revision);
      closeEditor();
      flash('Saved to OpLog');
      onUpdated?.();
    } catch (e) {
      if (editorGenRef.current !== saveEditorGen) {
        return;
      }
      if (e instanceof ApiError && e.status === 409) {
        setSaveConflict(
          'Updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your draft.'
        );
        await load(target.key, true);
      } else {
        setError(e instanceof Error ? e.message : 'Save failed');
      }
    } finally {
      if (editorGenRef.current === saveEditorGen) {
        setSaving(false);
      }
    }
  };

  const handlePromotePersonal = async (target: MemoryRecord) => {
    const startSeq = loadReqSeqRef.current;
    setSaving(true);
    setError(null);
    try {
      const res = await api.upsertMemory(target.key, {
        scope_id: 'personal',
        expected_revision: target.revision,
      });
      if (loadReqSeqRef.current === startSeq) {
        setMemory(res.memory);
        flash('Promoted to personal scope');
      }
      onUpdated?.();
    } catch (e) {
      if (loadReqSeqRef.current === startSeq) {
        setError(e instanceof Error ? e.message : 'Failed to promote scope');
      }
    } finally {
      setSaving(false);
    }
  };

  const handleAddAlias = async (target: MemoryRecord) => {
    if (!newAlias.trim()) return;
    const startSeq = loadReqSeqRef.current;
    const val = newAlias.trim();
    setNewAlias('');
    try {
      const res = await api.upsertMemory(target.key, { add_aliases: [val] });
      if (loadReqSeqRef.current === startSeq) {
        setMemory(res.memory);
        flash(`Alias "${val}" added`);
      }
      onUpdated?.();
    } catch (e) {
      if (loadReqSeqRef.current === startSeq) {
        setError(e instanceof Error ? e.message : 'Failed to add alias');
      }
    }
  };

  const handleRemoveAlias = async (target: MemoryRecord, alias: string) => {
    const startSeq = loadReqSeqRef.current;
    try {
      const res = await api.upsertMemory(target.key, { remove_aliases: [alias] });
      if (loadReqSeqRef.current === startSeq) {
        setMemory(res.memory);
        flash(`Removed alias "${alias}"`);
      }
      onUpdated?.();
    } catch (e) {
      if (loadReqSeqRef.current === startSeq) {
        setError(e instanceof Error ? e.message : 'Failed to remove alias');
      }
    }
  };

  const handleAddEdge = async (target: MemoryRecord) => {
    if (!newEdgeDst.trim()) return;
    const startSeq = loadReqSeqRef.current;
    const dst = newEdgeDst.trim();
    setNewEdgeDst('');
    try {
      if (newEdgeKind === 'parent') {
        const res = await api.upsertMemory(target.key, {
          add_parents: [dst],
        });
        if (loadReqSeqRef.current === startSeq) {
          setMemory(res.memory);
          setParents(res.graph_connectivity?.parents ?? [...parents, dst]);
          setReachableFromInit(res.graph_connectivity?.reachable_from_init ?? true);
          flash(`Parent ${dst} attached`);
        }
      } else {
        const res = await api.upsertMemory(target.key, {
          add_edges: [{ kind: newEdgeKind, dst }],
        });
        if (loadReqSeqRef.current === startSeq) {
          setMemory(res.memory);
          flash(`Edge ${newEdgeKind} → ${dst} added`);
        }
      }
      onUpdated?.();
    } catch (e) {
      if (loadReqSeqRef.current === startSeq) {
        setError(e instanceof Error ? e.message : 'Failed to add edge');
      }
    }
  };

  const handleDetachParent = async (target: MemoryRecord, parentKey: string) => {
    const startSeq = loadReqSeqRef.current;
    setError(null);
    try {
      await api.upsertMemory(parentKey, {
        remove_edges: [{ kind: 'load_next', dst: target.key }],
      });
      const refreshed = await api.getMemory(target.key);
      if (loadReqSeqRef.current === startSeq) {
        applyMemoryResponse(refreshed);
        flash(`Detached parent ${parentKey}`);
      }
      onUpdated?.();
    } catch (e) {
      if (loadReqSeqRef.current === startSeq) {
        setError(e instanceof Error ? e.message : 'Failed to detach parent');
      }
    }
  };

  const handleAttachParent = async (target: MemoryRecord) => {
    const startSeq = loadReqSeqRef.current;
    const parent = attachParentKey.trim();
    setSaving(true);
    setError(null);
    try {
      const res = await api.upsertMemory(target.key, {
        add_parents: [parent],
      });
      if (loadReqSeqRef.current === startSeq) {
        setMemory(res.memory);
        setParents(res.graph_connectivity?.parents ?? [parent]);
        setReachableFromInit(res.graph_connectivity?.reachable_from_init ?? true);
        flash(`Attached to ${parent}`);
      }
      onUpdated?.();
    } catch (e) {
      if (loadReqSeqRef.current === startSeq) {
        setError(e instanceof Error ? e.message : 'Failed to attach parent');
      }
    } finally {
      setSaving(false);
    }
  };

  const groupedEdges = {
    load_next: activeMemory?.edges.filter((e) => e.kind === 'load_next') ?? [],
    related: activeMemory?.edges.filter((e) => e.kind === 'related') ?? [],
    supersedes: activeMemory?.edges.filter((e) => e.kind === 'supersedes') ?? [],
    other:
      activeMemory?.edges.filter(
        (e) => !['load_next', 'related', 'supersedes'].includes(e.kind)
      ) ?? [],
  };

  return (
    <div className="fixed inset-0 z-50 flex justify-end bg-black/30 backdrop-blur-[1px]" onClick={onClose}>
      <div
        className="flex h-full w-full max-w-2xl flex-col border-l border-[var(--border-hairline)] bg-[var(--bg-surface)] shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex flex-wrap items-start justify-between gap-2.5 border-b border-[var(--border-hairline)] px-3.5 py-3.5 sm:flex-nowrap sm:gap-3 sm:px-5 sm:py-4">
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-1.5 text-xs">
              {canGoBack && onBack && (
                <button
                  type="button"
                  onClick={onBack}
                  aria-label="Back to previous view"
                  className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[11px] font-medium text-[var(--ink-primary)] hover:border-indigo-400"
                >
                  <ArrowLeft className="h-3 w-3" /> Back
                </button>
              )}
              <span className="font-mono-code break-all rounded bg-[var(--bg-subtle)] px-2 py-0.5 text-[var(--ink-secondary)]">
                {memoryKey}
              </span>
              {activeMemory?.is_init && (
                <span className="inline-flex items-center gap-1 rounded-full bg-indigo-500/15 px-2 py-0.5 font-medium text-indigo-700 dark:text-indigo-300">
                  <Sparkles className="h-3 w-3" /> init_set
                </span>
              )}
              {activeMemory && (
                <>
                  <span className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[var(--ink-secondary)]">
                    {activeMemory.layer}
                  </span>
                  <span
                    className={`rounded-full px-2 py-0.5 font-medium ${
                      activeMemory.status === 'active'
                        ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                        : 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                    }`}
                  >
                    {activeMemory.status}
                  </span>
                  <span className="rounded-full bg-sky-500/12 px-2 py-0.5 text-sky-700 dark:text-sky-300">
                    freshness: {activeMemory.freshness_profile}
                  </span>
                  {activationScore > 0 && (
                    <span
                      title="Two-component CRDT activation score and distinct citation days"
                      className="font-mono-code rounded-full bg-amber-500/12 px-2 py-0.5 text-amber-700 dark:text-amber-300"
                    >
                      act:{activationScore.toFixed(2)} · {citationDays}d cited
                    </span>
                  )}
                  <span className="font-mono-code rounded-full bg-violet-500/12 px-2 py-0.5 text-violet-700 dark:text-violet-300">
                    {activeMemory.scope_id}
                  </span>
                  {activeMemory.scope_id !== 'personal' && (
                    <button
                      onClick={() => void handlePromotePersonal(activeMemory)}
                      disabled={saving}
                      className="rounded-full border border-violet-500/35 bg-violet-500/10 px-2 py-0.5 font-medium text-violet-700 hover:bg-violet-500/20 disabled:opacity-50 dark:text-violet-300"
                    >
                      Promote → personal
                    </button>
                  )}
                </>
              )}
            </div>
            <h2 className="mt-1.5 text-lg font-semibold leading-snug tracking-tight">
              {activeMemory?.title || (loading ? 'Loading memory…' : memoryKey)}
            </h2>
            {activeMemory && (
              <div className="mt-1 flex items-center gap-3 text-xs text-[var(--ink-muted)]">
                <span>Updated {formatShortDate(activeMemory.last_updated_at)}</span>
                <span className="font-mono-code">rev:{activeMemory.revision.slice(0, 8)}</span>
                {activeMemory.pattern_key && (
                  <span className="font-mono-code truncate max-w-[260px]">
                    pattern:{activeMemory.pattern_key}
                  </span>
                )}
              </div>
            )}
          </div>
          <div className="flex items-center gap-1.5">
            {savedToast && (
              <span className="inline-flex items-center gap-1 rounded-md bg-emerald-500/15 px-2.5 py-1 text-xs font-medium text-emerald-700 dark:text-emerald-300">
                <Check className="h-3.5 w-3.5" /> {savedToast}
              </span>
            )}
            {activeMemory && !editing && (
              <button
                onClick={() => beginEdit(activeMemory)}
                className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-hairline)] px-3 py-1.5 text-xs font-medium hover:bg-[var(--bg-subtle)]"
              >
                <Edit3 className="h-3.5 w-3.5" /> Edit
              </button>
            )}
            {activeMemory && editing && (
              <button
                disabled={saving}
                onClick={() => void handleSave(activeMemory)}
                className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-indigo-500 disabled:opacity-50"
              >
                <Save className="h-3.5 w-3.5" /> {saving ? 'Saving…' : 'Save'}
              </button>
            )}
            <button
              onClick={onClose}
              className="rounded-lg p-1.5 text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)] hover:text-[var(--ink-primary)]"
            >
              <X className="h-4 w-4" />
            </button>
          </div>
        </div>

        {/* Body */}
        <div className="flex-1 overflow-y-auto px-5 py-4 space-y-5">
          {error && (
            <div className="flex items-center gap-2 rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-2 text-xs text-rose-700 dark:text-rose-300">
              <AlertTriangle className="h-4 w-4 shrink-0" />
              <span>{error}</span>
            </div>
          )}

          {loading && !activeMemory ? (
            <div className="py-12 text-center text-sm text-[var(--ink-muted)]">Loading node details…</div>
          ) : activeMemory && editing ? (
            <div className="space-y-3">
              {saveConflict && (
                <div
                  role="alert"
                  className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-amber-900 dark:text-amber-200"
                >
                  <div className="flex items-center gap-2">
                    <AlertTriangle className="h-4 w-4 shrink-0 text-amber-600 dark:text-amber-400" />
                    <span>{saveConflict}</span>
                  </div>
                  <div className="flex items-center gap-1.5">
                    <button
                      type="button"
                      onClick={() => syncDraftsFromMemory(activeMemory)}
                      className="rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-amber-900 hover:bg-amber-500/15 dark:text-amber-200"
                    >
                      Reload Latest
                    </button>
                    <button
                      type="button"
                      disabled={saving}
                      onClick={() => void handleSave(activeMemory, true)}
                      className="rounded-md bg-amber-600 px-2.5 py-1 text-[11px] font-semibold text-white hover:bg-amber-500 disabled:opacity-50"
                    >
                      Overwrite with My Draft
                    </button>
                  </div>
                </div>
              )}
              <div>
                <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">Title</label>
                <input
                  value={draftTitle}
                  onChange={(e) => setDraftTitle(e.target.value)}
                  className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-sm"
                />
              </div>
              <div className="grid grid-cols-3 gap-2">
                <div>
                  <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">Layer</label>
                  <select
                    value={draftLayer}
                    onChange={(e) => setDraftLayer(e.target.value)}
                    className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
                  >
                    <option value="abstract">abstract</option>
                    <option value="detailed">detailed</option>
                    <option value="procedural">procedural</option>
                  </select>
                </div>
                <div>
                  <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">Status</label>
                  <select
                    value={draftStatus}
                    onChange={(e) => setDraftStatus(e.target.value)}
                    className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
                  >
                    <option value="active">active</option>
                    <option value="superseded">superseded</option>
                    <option value="archived">archived</option>
                  </select>
                </div>
                <div>
                  <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">Freshness</label>
                  <select
                    value={draftFreshness}
                    onChange={(e) => setDraftFreshness(e.target.value)}
                    className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
                  >
                    <option value="conceptual">conceptual</option>
                    <option value="workflow">workflow</option>
                    <option value="volatile">volatile</option>
                  </select>
                </div>
              </div>
              <label className="inline-flex items-center gap-2 text-xs text-[var(--ink-secondary)]">
                <input
                  type="checkbox"
                  checked={draftInit}
                  onChange={(e) => setDraftInit(e.target.checked)}
                  className="rounded border-[var(--border-hairline)]"
                />
                Include in <code className="font-mono-code">init_set</code> (Graph-First entry root)
              </label>
              <div>
                <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">
                  Description (shown first during Graph Navigation)
                </label>
                <textarea
                  rows={3}
                  value={draftDesc}
                  onChange={(e) => setDraftDesc(e.target.value)}
                  className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-2 text-xs leading-relaxed"
                />
              </div>
              <div>
                <label className="mb-1 block text-xs font-medium text-[var(--ink-secondary)]">
                  Full Markdown Body
                </label>
                <textarea
                  rows={16}
                  value={draftBody}
                  onChange={(e) => setDraftBody(e.target.value)}
                  className="font-mono-code w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-2 text-xs leading-relaxed"
                />
              </div>
              <div className="flex justify-end gap-2">
                <button
                  onClick={() => closeEditor()}
                  className="rounded-lg border border-[var(--border-hairline)] px-3 py-1.5 text-xs hover:bg-[var(--bg-subtle)]"
                >
                  Cancel
                </button>
                <button
                  disabled={saving}
                  onClick={() => void handleSave(activeMemory)}
                  className="rounded-lg bg-indigo-600 px-3.5 py-1.5 text-xs font-medium text-white hover:bg-indigo-500"
                >
                  Save Changes
                </button>
              </div>
            </div>
          ) : activeMemory ? (
            <>
              {/* Superseded-By Warning Banner */}
              {supersededBy.length > 0 && (
                <div className="rounded-xl border border-rose-500/40 bg-rose-500/10 p-3.5 space-y-2">
                  <div className="flex items-center gap-1.5 text-xs font-semibold text-rose-800 dark:text-rose-200">
                    <AlertTriangle className="h-4 w-4 shrink-0" />
                    Superseded by Newer Memory
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    {supersededBy.map((newerKey) => (
                      <button
                        key={newerKey}
                        type="button"
                        onClick={() => onOpenMemory(newerKey)}
                        className="font-mono-code inline-flex items-center gap-1 rounded-md border border-rose-500/40 bg-[var(--bg-surface)] px-2.5 py-0.5 text-xs font-medium text-rose-700 hover:bg-rose-500/15 dark:text-rose-300"
                      >
                        <ArrowRight className="h-3 w-3" /> {newerKey}
                      </button>
                    ))}
                  </div>
                </div>
              )}

              {/* Governing Router Guardrail Card */}
              {governingRouters.length > 0 && (
                <div className="rounded-xl border border-emerald-500/25 bg-emerald-500/[0.06] px-4 py-3 space-y-2">
                  <div className="text-[11px] font-semibold uppercase tracking-wider text-emerald-700 dark:text-emerald-400">
                    Governing Router Guardrail
                  </div>
                  {governingRouters.map((router) => (
                    <div key={router.key} className="space-y-0.5">
                      <button
                        type="button"
                        onClick={() => onOpenMemory(router.key)}
                        className="font-mono-code inline-flex items-center gap-1 text-xs font-semibold text-emerald-800 hover:underline dark:text-emerald-300"
                      >
                        <GitBranch className="h-3 w-3" /> {router.key} — {router.title}
                      </button>
                      {router.description && (
                        <p className="text-xs leading-relaxed text-[var(--ink-secondary)]">
                          {router.description}
                        </p>
                      )}
                    </div>
                  ))}
                </div>
              )}

              {/* Unreachable Island Quick-Attach Banner */}
              {activeMemory.status === 'active' && !reachableFromInit && (
                <div className="rounded-xl border border-amber-500/40 bg-amber-500/10 p-3.5 space-y-2">
                  <div className="flex items-center gap-1.5 text-xs font-semibold text-amber-800 dark:text-amber-200">
                    <AlertTriangle className="h-4 w-4 shrink-0" />
                    Unreachable Graph Island (invisible to Graph-First Navigate)
                  </div>
                  <p className="text-xs text-amber-800/90 dark:text-amber-200/90">
                    Attach this memory under an existing <code className="font-mono-code">init_set</code> router via a{' '}
                    <code className="font-mono-code">load_next</code> edge so agents can discover it cleanly.
                  </p>
                  <div className="flex flex-wrap items-center gap-2">
                    {suggestedParents.length > 0 ? (
                      <select
                        aria-label="Attach parent router"
                        value={attachParentKey}
                        onChange={(e) => setAttachParentKey(e.target.value)}
                        className="flex-1 rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-1 text-xs font-mono-code"
                      >
                        {suggestedParents.map((p) => (
                          <option key={p} value={p}>
                            {p}
                          </option>
                        ))}
                      </select>
                    ) : (
                      <input
                        aria-label="Attach parent router"
                        value={attachParentKey}
                        onChange={(e) => setAttachParentKey(e.target.value)}
                        placeholder="Parent router key (e.g. personal.mental-models)…"
                        className="flex-1 rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-1 text-xs font-mono-code"
                      />
                    )}
                    <button
                      disabled={saving || !attachParentKey.trim()}
                      onClick={() => void handleAttachParent(activeMemory)}
                      className="rounded-md bg-amber-600 px-3 py-1 text-xs font-semibold text-white hover:bg-amber-500 disabled:opacity-50"
                    >
                      Attach Parent
                    </button>
                  </div>
                </div>
              )}

              {/* Description Callout */}
              {activeMemory.description && (
                <div className="rounded-xl border border-indigo-500/20 bg-indigo-500/[0.06] px-4 py-3">
                  <div className="text-[11px] font-semibold uppercase tracking-wider text-indigo-600 dark:text-indigo-400">
                    Description (Graph-First Routing Summary)
                  </div>
                  <p className="mt-1 text-sm leading-relaxed text-[var(--ink-primary)]">
                    {activeMemory.description}
                  </p>
                </div>
              )}

              {/* Concurrent Offline Conflict Branches */}
              {activeMemory.conflict_branches && activeMemory.conflict_branches.length > 0 && (
                <div className="rounded-xl border border-amber-500/40 bg-amber-500/10 p-3.5 space-y-2.5">
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5 text-xs font-semibold text-amber-800 dark:text-amber-200">
                      <AlertTriangle className="h-4 w-4 shrink-0" />
                      Concurrent Offline Edit Conflict ({activeMemory.conflict_branches.length})
                    </div>
                    <span className="text-[11px] text-amber-700 dark:text-amber-300">
                      Save an edit to resolve
                    </span>
                  </div>
                  <p className="text-xs text-amber-800/90 dark:text-amber-200/90">
                    Another device edited this memory concurrently offline. The competing version is preserved below without data loss.
                  </p>
                  {activeMemory.conflict_branches.map((branch) => (
                    <div
                      key={branch.op_id}
                      className="rounded-lg border border-amber-500/25 bg-[var(--bg-surface)] p-2.5 space-y-1.5 text-xs"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="font-mono-code text-[11px] text-[var(--ink-muted)]">
                          {branch.replica_id} · {formatShortDate(branch.updated_at)}
                        </span>
                        <button
                          onClick={() => {
                            editorGenRef.current += 1;
                            syncDraftsFromMemory(activeMemory);
                            setDraftBody(
                              `${activeMemory.body}\n\n## Conflict Branch (${branch.replica_id})\n${branch.body}`
                            );
                            setEditing(true);
                          }}
                          className="rounded border border-amber-500/40 px-2 py-0.5 text-[11px] font-medium text-amber-800 hover:bg-amber-500/15 dark:text-amber-200"
                        >
                          Append to Editor
                        </button>
                      </div>
                      <pre className="max-h-40 overflow-auto whitespace-pre-wrap rounded bg-[var(--bg-canvas)] p-2 font-mono-code text-[11px]">
                        {branch.body}
                      </pre>
                    </div>
                  ))}
                </div>
              )}

              {/* White-Box Search Aliases */}
              <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-3.5">
                <div className="flex items-center justify-between">
                  <div className="flex items-center gap-1.5 text-xs font-semibold text-[var(--ink-secondary)]">
                    <Tag className="h-3.5 w-3.5" /> White-Box Search Aliases ({activeMemory.aliases.length})
                  </div>
                </div>
                <div className="mt-2 flex flex-wrap gap-1.5">
                  {activeMemory.aliases.map((a) => (
                    <span
                      key={a}
                      className="inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 text-xs"
                    >
                      {a}
                      <button
                        onClick={() => void handleRemoveAlias(activeMemory, a)}
                        className="text-[var(--ink-muted)] hover:text-rose-500"
                        title="Remove alias"
                      >
                        <X className="h-3 w-3" />
                      </button>
                    </span>
                  ))}
                  {activeMemory.aliases.length === 0 && (
                    <span className="text-xs text-[var(--ink-muted)]">
                      No search aliases yet — add multilingual or synonym triggers to improve white-box recall.
                    </span>
                  )}
                </div>
                <div className="mt-2.5 flex gap-1.5">
                  <input
                    value={newAlias}
                    onChange={(e) => setNewAlias(e.target.value)}
                    onKeyDown={(e) => e.key === 'Enter' && void handleAddAlias(activeMemory)}
                    placeholder="Add search alias (e.g. cache-invalidation, auth-flow)…"
                    className="flex-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs"
                  />
                  <button
                    onClick={() => void handleAddAlias(activeMemory)}
                    className="inline-flex items-center gap-1 rounded-md bg-[var(--ink-primary)] px-2.5 py-1 text-xs font-medium text-[var(--bg-surface)] hover:opacity-90"
                  >
                    <Plus className="h-3 w-3" /> Add
                  </button>
                </div>
              </div>

              {/* Graph Edges */}
              <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-3.5 space-y-2.5">
                <div className="flex items-center gap-1.5 text-xs font-semibold text-[var(--ink-secondary)]">
                  <GitBranch className="h-3.5 w-3.5" /> Graph Edges ({activeMemory.edges.length + parents.length})
                </div>
                {parents.length > 0 && (
                  <div>
                    <div className="text-[11px] font-medium text-emerald-700 dark:text-emerald-400">
                      parents ({parents.length})
                    </div>
                    <div className="mt-1 flex flex-wrap gap-1.5">
                      {parents.map((parentKey) => (
                        <span
                          key={`parent:${parentKey}`}
                          className="font-mono-code inline-flex items-center gap-1 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-2 py-0.5 text-[11px] text-emerald-800 dark:text-emerald-300"
                        >
                          <button
                            type="button"
                            onClick={() => onOpenMemory(parentKey)}
                            className="inline-flex items-center gap-1 hover:underline"
                          >
                            <ArrowUp className="h-3 w-3" /> {parentKey}
                          </button>
                          <button
                            type="button"
                            onClick={() => void handleDetachParent(activeMemory, parentKey)}
                            className="ml-0.5 text-emerald-700/70 hover:text-rose-500 dark:text-emerald-300/70"
                            title={`Detach parent ${parentKey}`}
                          >
                            <X className="h-3 w-3" />
                          </button>
                        </span>
                      ))}
                    </div>
                  </div>
                )}
                {groupedEdges.load_next.length > 0 && (
                  <div>
                    <div className="text-[11px] font-medium text-indigo-600 dark:text-indigo-400">
                      load_next ({groupedEdges.load_next.length})
                    </div>
                    <div className="mt-1 flex flex-wrap gap-1.5">
                      {groupedEdges.load_next.map((e) => (
                        <button
                          key={`${e.kind}:${e.dst_id}`}
                          onClick={() => onOpenMemory(e.dst_id)}
                          className="font-mono-code inline-flex items-center gap-1 rounded-md border border-indigo-500/30 bg-indigo-500/10 px-2 py-0.5 text-[11px] text-indigo-700 hover:bg-indigo-500/20 dark:text-indigo-300"
                        >
                          <ArrowRight className="h-3 w-3" /> {e.dst_id}
                        </button>
                      ))}
                    </div>
                  </div>
                )}
                {groupedEdges.related.length > 0 && (
                  <div>
                    <div className="text-[11px] font-medium text-[var(--ink-secondary)]">
                      related ({groupedEdges.related.length})
                    </div>
                    <div className="mt-1 flex flex-wrap gap-1.5">
                      {groupedEdges.related.map((e) => (
                        <button
                          key={`${e.kind}:${e.dst_id}`}
                          onClick={() => onOpenMemory(e.dst_id)}
                          className="font-mono-code inline-flex items-center gap-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] hover:border-indigo-400"
                        >
                          <Link2 className="h-3 w-3 text-[var(--ink-muted)]" /> {e.dst_id}
                        </button>
                      ))}
                    </div>
                  </div>
                )}
                {groupedEdges.supersedes.length > 0 && (
                  <div>
                    <div className="text-[11px] font-medium text-amber-600 dark:text-amber-400">
                      supersedes ({groupedEdges.supersedes.length})
                    </div>
                    <div className="mt-1 flex flex-wrap gap-1.5">
                      {groupedEdges.supersedes.map((e) => (
                        <button
                          key={`${e.kind}:${e.dst_id}`}
                          onClick={() => onOpenMemory(e.dst_id)}
                          className="font-mono-code rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-0.5 text-[11px] text-amber-700 dark:text-amber-300"
                        >
                          {e.dst_id}
                        </button>
                      ))}
                    </div>
                  </div>
                )}
                <div className="flex gap-1.5 pt-1">
                  <select
                    value={newEdgeKind}
                    onChange={(e) => setNewEdgeKind(e.target.value)}
                    className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
                  >
                    <option value="load_next">load_next</option>
                    <option value="parent">parent (↑ incoming)</option>
                    <option value="related">related</option>
                    <option value="supersedes">supersedes</option>
                    <option value="governs_asset">governs_asset</option>
                    <option value="routes_skill">routes_skill</option>
                  </select>
                  <input
                    value={newEdgeDst}
                    onChange={(e) => setNewEdgeDst(e.target.value)}
                    onKeyDown={(e) => e.key === 'Enter' && void handleAddEdge(activeMemory)}
                    placeholder="Target memory key or asset URI…"
                    className="font-mono-code flex-1 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs"
                  />
                  <button
                    onClick={() => void handleAddEdge(activeMemory)}
                    className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs font-medium hover:bg-[var(--bg-subtle)]"
                  >
                    Link
                  </button>
                </div>
              </div>

              {/* Linked Skills (RoutesSkill) */}
              {linkedSkills.length > 0 && (
                <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-3.5 space-y-2">
                  <div className="text-xs font-semibold text-[var(--ink-secondary)]">
                    Linked Skills ({linkedSkills.length})
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {linkedSkills.map((sk) => {
                      const slug = sk.replace(/^skill:\/\/[^/]+\//, '').replace(/^skill:\/\//, '');
                      return (
                        <button
                          key={sk}
                          type="button"
                          onClick={() => onOpenSkill?.(slug)}
                          className="font-mono-code inline-flex items-center gap-1 rounded-md border border-indigo-500/30 bg-indigo-500/10 px-2.5 py-0.5 text-xs font-medium text-indigo-700 hover:bg-indigo-500/20 dark:text-indigo-300"
                        >
                          <ArrowRight className="h-3 w-3" /> {slug}
                        </button>
                      );
                    })}
                  </div>
                </div>
              )}

              {/* Related Files & Symbols */}
              {(activeMemory.related_files.length > 0 || activeMemory.related_symbols.length > 0) && (
                <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-3.5 space-y-2">
                  <div className="flex items-center gap-1.5 text-xs font-semibold text-[var(--ink-secondary)]">
                    <FileCode2 className="h-3.5 w-3.5" /> Grounding Anchors
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {activeMemory.related_files.slice(0, 16).map((f) => (
                      <span
                        key={f}
                        className="font-mono-code rounded bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--ink-secondary)] border border-[var(--border-hairline)]"
                      >
                        {f}
                      </span>
                    ))}
                    {activeMemory.related_symbols.slice(0, 16).map((s) => (
                      <span
                        key={s}
                        className="font-mono-code rounded bg-sky-500/10 px-2 py-0.5 text-[11px] text-sky-700 dark:text-sky-300"
                      >
                        {s}
                      </span>
                    ))}
                  </div>
                </div>
              )}

              {/* Full Markdown Details */}
              <div className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
                <MarkdownView content={activeMemory.body} />
              </div>
            </>
          ) : null}
        </div>
      </div>
    </div>
  );
}
