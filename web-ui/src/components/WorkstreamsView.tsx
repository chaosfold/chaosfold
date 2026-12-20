import { CLI_BIN } from '../branding';
import { useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  ArrowDownUp,
  ArrowLeft,
  BarChart3,
  BookOpen,
  Brain,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Circle,
  Clock,
  Compass,
  Database,
  Edit3,
  FileText,
  FolderKanban,
  GitBranch,
  GitCommitHorizontal,
  LayoutGrid,
  ListChecks,
  Pin,
  Play,
  Plus,
  RotateCcw,
  Save,
  Search,
  Sparkles,
  Target,
  Trash2,
} from 'lucide-react';
import { api, ApiError, formatBytes, formatShortDate, formatUpdatedMeta } from '../lib/api';
import { copyTextToClipboard, matchesTodoSearch } from '../lib/searchSuggestions';
import { sortTodos, todoPriorityBadgeClass, type TodoSortMode } from '../lib/todoSort';
import {
  buildSidebarWorkstreamGroups,
  buildTodoHandlerMap,
  isClosedWsStatus,
  resolveTodoUnassignedInfo,
} from '../lib/workstreamDag';
import type {
  ArtifactHeadPreview,
  CanvasLayout,
  GraphOverviewNode,
  LearningRecord,
  PendingCorrectionBrief,
  TimelineEvent,
  Todo,
  TodoAttachment,
  ViewSummary,
  Workstream,
  WorkstreamDownstreamDep,
  WorkstreamLinkedAsset,
  WorkstreamParentRef,
  WorkstreamRef,
  WorkstreamRefMeta,
  WorkstreamStructuredArtifact,
  WorkstreamSubDag,
  WorkstreamSummary,
  WorkstreamUpstreamDep,
} from '../types';
import { DataTableExplorer } from './DataTableExplorer';
import { DynamicViewCanvas } from './DynamicView';
import { MarkdownView } from './MarkdownView';
import { WorkstreamCanvas } from './WorkstreamCanvas';
import { WorkstreamAssetsTab } from './WorkstreamAssetsTab';
import {
  TodoDescriptionPreview,
  TodoDetailModal,
  TodoWorkstreamBadges,
  type TodoEditPayload,
  type TodoModalMode,
} from './TodoDetailModal';
import { WorkstreamDagPanel } from './WorkstreamDagPanel';
import {
  handlePasteTodoImages,
  TodoAttachmentGallery,
  TodoImageUploadButton,
  TodoPendingAttachments,
} from './TodoAttachments';

interface WorkstreamsViewProps {
  initialSlug?: string | null;
  initialMode?: 'overview' | 'dag' | 'canvas' | 'refs' | 'assets' | 'views';
  refreshTick: number;
  onSelectWorkstream?: (
    slug: string,
    mode: 'overview' | 'dag' | 'canvas' | 'refs' | 'assets' | 'views'
  ) => void;
  onOpenMemory: (key: string) => void;
  onOpenAsset?: (assetId: string) => void;
}

type TimelineFilter = 'all' | 'milestone' | 'doc' | 'learning';

interface UnifiedTimelineEntry {
  id: string;
  category: 'milestone' | 'doc' | 'learning';
  badge: string;
  timestamp: string;
  title: string | null;
  subtitle: string;
  details: string;
  commitSha: string;
  files: string[];
  refId: string | null;
  targets: string[];
  whyReusable: string;
}

const GENERIC_TOKENS = new Set([
  'core',
  'main',
  'service',
  'workspace',
  'project',
  'local',
  'data',
  'workstream',
  'stage',
  'design',
  'system',
  'agent',
]);

function matchRelatedMemories(
  ws: Workstream,
  nodes: GraphOverviewNode[]
): GraphOverviewNode[] {
  const rawTokens = `${ws.slug} ${ws.title} ${ws.goal}`
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter((t) => t.length >= 3);
  const specificTokens = new Set(rawTokens.filter((t) => !GENERIC_TOKENS.has(t)));
  const slugLower = ws.slug.toLowerCase();
  const titleLower = ws.title.toLowerCase();

  const scored: { node: GraphOverviewNode; score: number }[] = [];
  for (const n of nodes) {
    const hay = `${n.key} ${n.title} ${n.description}`.toLowerCase();
    let score = 0;
    if (hay.includes(slugLower) || hay.includes(titleLower)) {
      score += 10;
    }
    for (const tok of specificTokens) {
      if (hay.includes(tok)) {
        score += 3;
      }
    }
    if (score >= 3) {
      scored.push({ node: n, score });
    }
  }
  return scored
    .sort((a, b) => b.score - a.score)
    .slice(0, 12)
    .map((x) => x.node);
}

function pickGoalRefs(refs: WorkstreamRefMeta[]): WorkstreamRefMeta[] {
  const topLevel = refs.filter(
    (r) =>
      /(arch|architecture|overview|roadmap|master|vision|design|spec)/i.test(r.name) &&
      !/stage\d/i.test(r.name)
  );
  if (topLevel.length > 0) {
    return topLevel.slice(0, 3);
  }
  return refs.slice(0, 2);
}

function extractDoingSummary(markdown: string): string {
  const lines = markdown
    .split('\n')
    .map((l) => l.trim())
    .filter(Boolean);
  const statusIdx = lines.findIndex((l) =>
    /^#{1,3}\s*(status|current|progress|roadmap|doing)/i.test(l)
  );
  const slice = statusIdx >= 0 ? lines.slice(statusIdx + 1) : lines;
  const contentLines = slice
    .filter((l) => !l.startsWith('#'))
    .map((l) => l.replace(/^[-*]\s*/, '').replace(/\*\*/g, ''))
    .slice(0, 3);
  return contentLines.join(' · ');
}

function buildUnifiedTimeline(
  events: TimelineEvent[],
  refs: WorkstreamRefMeta[],
  learnings: LearningRecord[]
): UnifiedTimelineEntry[] {
  const items: UnifiedTimelineEntry[] = [];

  for (const ev of events) {
    items.push({
      id: `tl:${ev.id}`,
      category: 'milestone',
      badge: ev.kind || 'milestone',
      timestamp: ev.timestamp,
      title: ev.summary,
      subtitle: '',
      details: ev.details,
      commitSha: ev.commit_sha,
      files: ev.files,
      refId: null,
      targets: [],
      whyReusable: '',
    });
  }

  for (const r of refs) {
    items.push({
      id: `ref:${r.id}`,
      category: 'doc',
      badge: 'doc',
      timestamp: r.updated_at || r.created_at,
      title: r.name,
      subtitle: r.description,
      details: '',
      commitSha: '',
      files: [],
      refId: r.id,
      targets: [],
      whyReusable: '',
    });
  }

  for (const l of learnings) {
    items.push({
      id: `lrn:${l.id}`,
      category: 'learning',
      badge: l.learning_type,
      timestamp: l.timestamp,
      title: l.summary || l.external_dl_id,
      subtitle: '',
      details: l.details,
      commitSha: '',
      files: l.related_files,
      refId: null,
      targets: l.suggested_targets,
      whyReusable: l.why_reusable,
    });
  }

  return items;
}

export function WorkstreamsView({
  initialSlug,
  initialMode = 'overview',
  refreshTick,
  onSelectWorkstream,
  onOpenMemory,
  onOpenAsset,
}: WorkstreamsViewProps) {
  const onSelectWsRef = useRef(onSelectWorkstream);
  onSelectWsRef.current = onSelectWorkstream;
  const [list, setList] = useState<WorkstreamSummary[]>([]);
  const [search, setSearch] = useState('');
  const [wsStatusFilter, setWsStatusFilter] = useState<'active' | 'done' | 'all'>('active');
  const [sortBy, setSortBy] = useState<'recent' | 'refs'>('recent');
  const [selectedSlug, setSelectedSlug] = useState<string | null>(initialSlug ?? null);
  const [tab, setTab] = useState<'overview' | 'dag' | 'canvas' | 'refs' | 'assets' | 'views'>(
    initialMode
  );
  const [confirmMarkDone, setConfirmMarkDone] = useState(false);

  const [detail, setDetail] = useState<Workstream | null>(null);
  const [parentWorkstream, setParentWorkstream] = useState<WorkstreamParentRef | null>(null);
  const [inheritedCautions, setInheritedCautions] = useState<string[]>([]);
  const [upstreamDeps, setUpstreamDeps] = useState<WorkstreamUpstreamDep[]>([]);
  const [downstreamDeps, setDownstreamDeps] = useState<WorkstreamDownstreamDep[]>([]);
  const [subDag, setSubDag] = useState<WorkstreamSubDag | null>(null);
  const [expandedParents, setExpandedParents] = useState<Record<string, boolean>>({});
  const [refsTotal, setRefsTotal] = useState(0);
  const [refsPreview, setRefsPreview] = useState<WorkstreamRefMeta[]>([]);
  const [todos, setTodos] = useState<Todo[]>([]);
  const [learnings, setLearnings] = useState<LearningRecord[]>([]);
  const [pendingCorrections, setPendingCorrections] = useState<PendingCorrectionBrief[]>([]);
  const [structuredArtifacts, setStructuredArtifacts] = useState<WorkstreamStructuredArtifact[]>([]);
  const [linkedAssets, setLinkedAssets] = useState<WorkstreamLinkedAsset[]>([]);
  const [activeViews, setActiveViews] = useState<ViewSummary[]>([]);
  const [selectedWsViewUri, setSelectedWsViewUri] = useState<string | null>(null);
  const [activeArtifactUri, setActiveArtifactUri] = useState<string | null>(null);
  const [activeArtifactVersion, setActiveArtifactVersion] = useState('');
  const [artifactPreview, setArtifactPreview] = useState<ArtifactHeadPreview | null>(null);
  const [timeline, setTimeline] = useState<TimelineEvent[]>([]);
  const [graphNodes, setGraphNodes] = useState<GraphOverviewNode[]>([]);
  const [cautionsOpen, setCautionsOpen] = useState(false);
  const [newCaution, setNewCaution] = useState('');

  const [editing, setEditing] = useState(false);
  const editingRef = useRef(false);
  editingRef.current = editing;
  const navGenRef = useRef(0);
  const editorGenRef = useRef(0);
  const detailReqSeqRef = useRef(0);
  const refsReqSeqRef = useRef(0);
  const refDocReqSeqRef = useRef(0);
  const selectedSlugRef = useRef(selectedSlug);
  selectedSlugRef.current = selectedSlug;
  const [showFullDoc, setShowFullDoc] = useState(false);
  const [draftGoal, setDraftGoal] = useState('');
  const [draftState, setDraftState] = useState('');
  const [draftDecisions, setDraftDecisions] = useState('');
  const [draftBlockers, setDraftBlockers] = useState('');
  const [draftNextSteps, setDraftNextSteps] = useState('');
  const [draftOpenQuestions, setDraftOpenQuestions] = useState('');
  const [draftBaseRevision, setDraftBaseRevision] = useState('');
  const [saveConflict, setSaveConflict] = useState<string | null>(null);

  const [tlFilter, setTlFilter] = useState<TimelineFilter>('all');
  const [tlSort, setTlSort] = useState<'desc' | 'asc'>('desc');
  const [expandedIds, setExpandedIds] = useState<Record<string, boolean>>({});

  // References explorer state (supports large reference collections)
  const [refQuery, setRefQuery] = useState('');
  const [refPage, setRefPage] = useState(0);
  const [refsList, setRefsList] = useState<WorkstreamRefMeta[]>([]);
  const [refsListTotal, setRefsListTotal] = useState(0);
  const [activeRef, setActiveRef] = useState<WorkstreamRef | null>(null);

  const [newWsModal, setNewWsModal] = useState(false);
  const [newSlug, setNewSlug] = useState('');
  const [newTitle, setNewTitle] = useState('');
  const [newGoal, setNewGoal] = useState('');

  const [quickTodo, setQuickTodo] = useState('');
  const [quickTodoAttachments, setQuickTodoAttachments] = useState<TodoAttachment[]>([]);
  const [quickTodoErr, setQuickTodoErr] = useState<string | null>(null);
  const [wsTodoFilter, setWsTodoFilter] = useState<'open' | 'blocked' | 'done' | 'all'>('open');
  const [wsTodoSort, setWsTodoSort] = useState<TodoSortMode>('recent');
  const [wsTodoSearch, setWsTodoSearch] = useState('');
  const [copiedTodoId, setCopiedTodoId] = useState<string | null>(null);

  const [modalTodo, setModalTodo] = useState<{ id: string; mode: TodoModalMode } | null>(null);
  const [mobileShowDetail, setMobileShowDetail] = useState<boolean>(() => Boolean(initialSlug));

  const selectWorkstream = (slug: string) => {
    if (selectedSlugRef.current === slug) {
      return;
    }
    selectedSlugRef.current = slug;
    navGenRef.current += 1;
    editorGenRef.current += 1;
    detailReqSeqRef.current += 1;
    refsReqSeqRef.current += 1;
    refDocReqSeqRef.current += 1;
    setSelectedSlug(slug);
  };

  const runIfNav = (navGen: number, fn: () => void) => {
    if (navGenRef.current === navGen) {
      fn();
    }
  };

  const closeEditor = () => {
    editorGenRef.current += 1;
    setSaveConflict(null);
    editingRef.current = false;
    setEditing(false);
  };

  const loadList = async () => {
    const res = await api.listWorkstreams();
    setList(res.workstreams);
    if (!selectedSlugRef.current && res.workstreams.length > 0) {
      selectWorkstream(initialSlug || res.workstreams[0].slug);
    }
  };

  const syncDraftsFromWorkstream = (ws: Workstream) => {
    setDraftGoal(ws.goal);
    setDraftState(ws.current_state);
    setDraftDecisions((ws.decisions ?? []).join('\n'));
    setDraftBlockers((ws.blockers ?? []).join('\n'));
    setDraftNextSteps((ws.next_steps ?? []).join('\n'));
    setDraftOpenQuestions((ws.open_questions ?? []).join('\n'));
    setDraftBaseRevision(ws.revision);
    setSaveConflict(null);
  };

  const loadDetail = async (slug: string) => {
    if (selectedSlugRef.current !== slug) {
      return;
    }
    const reqSeq = ++detailReqSeqRef.current;
    const res = await api.getWorkstreamDetail(slug);
    if (reqSeq !== detailReqSeqRef.current) {
      return;
    }
    setDetail(res.workstream);
    setParentWorkstream(res.parent_workstream ?? null);
    setInheritedCautions(res.inherited_cautions ?? []);
    setUpstreamDeps(res.upstream_dependencies ?? []);
    setDownstreamDeps(res.downstream_dependents ?? []);
    setSubDag(res.sub_workstreams_dag ?? null);
    setRefsTotal(res.refs_total);
    setRefsPreview(res.refs_preview);
    setTodos(res.todos);
    setLearnings(res.learnings);
    setPendingCorrections(res.pending_corrections ?? []);
    setStructuredArtifacts(res.structured_artifacts ?? []);
    setLinkedAssets(res.linked_assets ?? []);
    setActiveViews(res.active_views ?? []);
    setTimeline(res.timeline ?? []);
    if (!editingRef.current) {
      syncDraftsFromWorkstream(res.workstream);
    }
  };

  const loadRefs = async (slug: string, q: string, page: number) => {
    const reqSeq = ++refsReqSeqRef.current;
    const res = await api.listWorkstreamRefs(slug, q, 40, page * 40);
    if (reqSeq !== refsReqSeqRef.current) {
      return;
    }
    setRefsList(res.refs);
    setRefsListTotal(res.total);
  };

  useEffect(() => {
    void loadList();
    api
      .graphOverview()
      .then((res) => setGraphNodes(res.nodes))
      .catch(() => setGraphNodes([]));
  }, [refreshTick]);

  useEffect(() => {
    if (initialSlug) {
      if (initialSlug !== selectedSlugRef.current) {
        selectWorkstream(initialSlug);
        setMobileShowDetail(true);
      }
      setTab(initialMode);
    }
  }, [initialSlug, initialMode]);

  useEffect(() => {
    if (selectedSlug) {
      onSelectWsRef.current?.(selectedSlug, tab);
    }
  }, [selectedSlug, tab]);

  // Reset per-workstream interactive UI state ONLY when the selected workstream changes,
  // never on background SSE `refreshTick` revalidations.
  useEffect(() => {
    setRefQuery('');
    setRefPage(0);
    setRefsList([]);
    setRefsListTotal(0);
    setActiveRef(null);
    setActiveArtifactUri(null);
    setActiveArtifactVersion('');
    setArtifactPreview(null);
    setSelectedWsViewUri(null);
    setShowFullDoc(false);
    setExpandedIds({});
    setQuickTodoAttachments([]);
    setQuickTodoErr(null);
    setWsTodoFilter('open');
    setWsTodoSearch('');
    setModalTodo(null);
    setCautionsOpen(false);
    setNewCaution('');
    setConfirmMarkDone(false);
    setDraftBaseRevision('');
    setSaveConflict(null);
    editorGenRef.current += 1;
    detailReqSeqRef.current += 1;
    refsReqSeqRef.current += 1;
    refDocReqSeqRef.current += 1;
    editingRef.current = false;
    setEditing(false);
  }, [selectedSlug]);

  // Background SSE revalidation refreshes live data while preserving activeRef, search/page,
  // expanded timeline/doc panels, and in-progress Edit Doc drafts (even if Edit Doc opened
  // while an SSE fetch was already in flight).
  useEffect(() => {
    if (selectedSlug) {
      void loadDetail(selectedSlug);
    }
  }, [selectedSlug, refreshTick]);

  useEffect(() => {
    if (selectedSlug && tab === 'refs') {
      void loadRefs(selectedSlug, refQuery, refPage);
    }
  }, [selectedSlug, tab, refQuery, refPage, refreshTick]);

  const openRefById = async (slug: string, refId: string) => {
    const reqSeq = ++refDocReqSeqRef.current;
    setTab('refs');
    const res = await api.getWorkstreamRef(slug, refId);
    if (reqSeq !== refDocReqSeqRef.current) {
      return;
    }
    setActiveRef(res.ref);
  };

  const toggleArtifactPreview = async (uri: string, version: string) => {
    if (activeArtifactUri === uri && activeArtifactVersion === version) {
      setActiveArtifactUri(null);
      setActiveArtifactVersion('');
      setArtifactPreview(null);
      return;
    }
    const navGen = navGenRef.current;
    const res = await api.previewDataArtifact(uri, version, 200);
    runIfNav(navGen, () => {
      setActiveArtifactUri(uri);
      setActiveArtifactVersion(version);
      setArtifactPreview(res);
    });
  };

  const beginEditOverview = (current: Workstream) => {
    editorGenRef.current += 1;
    syncDraftsFromWorkstream(current);
    editingRef.current = true;
    setEditing(true);
  };

  const handleSaveOverview = async (current: Workstream, forceOverwrite = false) => {
    const saveEditorGen = editorGenRef.current;
    const splitLines = (s: string) =>
      s
        .split('\n')
        .map((x) => x.trim())
        .filter(Boolean);
    try {
      await api.manageWorkstream({
        action: 'update',
        slug: current.slug,
        goal: draftGoal,
        current_state: draftState,
        decisions: splitLines(draftDecisions),
        blockers: splitLines(draftBlockers),
        next_steps: splitLines(draftNextSteps),
        open_questions: splitLines(draftOpenQuestions),
        expected_revision: forceOverwrite ? current.revision : draftBaseRevision,
      });
      if (editorGenRef.current !== saveEditorGen) {
        await Promise.all([loadList(), loadDetail(current.slug)]);
        return;
      }
      closeEditor();
      await loadDetail(current.slug);
    } catch (err) {
      if (editorGenRef.current !== saveEditorGen) {
        return;
      }
      if (err instanceof ApiError && err.status === 409) {
        setSaveConflict(
          'Updated remotely while you were editing (409 Conflict). Reload latest or overwrite with your draft.'
        );
        void loadDetail(current.slug);
      } else {
        setSaveConflict(err instanceof Error ? err.message : 'Failed to save workstream');
      }
    }
  };

  const handleSaveCanvas = async (
    slug: string,
    layout: CanvasLayout,
    expectedRevision?: string
  ): Promise<string | undefined> => {
    const res = await api.manageWorkstream({
      action: 'update',
      slug,
      canvas_layout: layout,
      expected_revision: expectedRevision,
    });
    await loadDetail(slug);
    return res.workstream?.revision;
  };

  const appendWsTodoAttachments = (added: TodoAttachment[]) => {
    setQuickTodoAttachments((prev) => {
      const seen = new Set(prev.map((a) => a.blob_file));
      return [...prev, ...added.filter((a) => !seen.has(a.blob_file))];
    });
  };

  const handleAddWsTodo = async () => {
    const title = quickTodo.trim() || quickTodoAttachments[0]?.filename || '';
    if (!detail || detail.slug !== selectedSlugRef.current || !title) return;
    const targetSlug = detail.slug;
    const navGen = navGenRef.current;
    const res = await api.manageTodo({
      action: 'create',
      title,
      workstream_id: detail.id,
      status: 'next',
      source: 'user',
      ...(quickTodoAttachments.length > 0 ? { attachments: quickTodoAttachments } : {}),
    });
    runIfNav(navGen, () => {
      setQuickTodo('');
      setQuickTodoAttachments([]);
      setQuickTodoErr(null);
    });
    await Promise.all([
      loadDetail(targetSlug),
      ...(res.reopened_workstream ? [loadList()] : []),
    ]);
  };

  const startEditTodo = (t: Todo) => {
    setModalTodo({ id: t.id, mode: 'edit' });
  };

  const handleSaveEditTodo = async (
    slug: string,
    todo: Todo,
    payload: TodoEditPayload
  ) => {
    const navGen = navGenRef.current;
    await api.manageTodo({
      action: 'update',
      id: todo.id,
      title: payload.title,
      description: payload.description,
      priority: payload.priority,
      attachments: payload.attachments,
      expected_revision: payload.expected_revision,
    });
    runIfNav(navGen, () => setModalTodo(null));
    await loadDetail(slug);
  };

  const handleDeleteWsTodo = async (slug: string, todoId: string) => {
    await api.manageTodo({ action: 'delete', id: todoId });
    await loadDetail(slug);
  };

  const handleAddCaution = async (slug: string) => {
    const text = newCaution.trim();
    if (!text) return;
    const navGen = navGenRef.current;
    await api.manageWorkstream({
      action: 'update',
      slug,
      add_cautions: [text],
    });
    runIfNav(navGen, () => setNewCaution(''));
    await loadDetail(slug);
  };

  const handleRemoveCaution = async (slug: string, caution: string) => {
    await api.manageWorkstream({
      action: 'update',
      slug,
      remove_cautions: [caution],
    });
    await loadDetail(slug);
  };

  const handleCreateWorkstream = async () => {
    if (!newSlug.trim()) return;
    await api.manageWorkstream({
      action: 'create',
      slug: newSlug.trim(),
      title: newTitle.trim() || newSlug.trim(),
      goal: newGoal.trim(),
      current_state: `# ${newTitle.trim() || newSlug.trim()}\n\n${newGoal.trim()}`,
    });
    const slug = newSlug.trim();
    setNewWsModal(false);
    setNewSlug('');
    setNewTitle('');
    setNewGoal('');
    await loadList();
    selectWorkstream(slug);
    setTab('overview');
    setMobileShowDetail(true);
  };

  const refreshAfterListMutation = async (slug: string, navGen: number) => {
    runIfNav(navGen, () => setConfirmMarkDone(false));
    await Promise.all([loadList(), loadDetail(slug)]);
  };

  const handleSetWorkstreamStatus = async (
    slug: string,
    nextStatus: 'active' | 'done',
    todoCascade: 'none' | 'complete' | 'cancel' = 'none'
  ) => {
    const navGen = navGenRef.current;
    await api.manageWorkstream({
      action: 'update',
      slug,
      status: nextStatus,
      ...(todoCascade === 'complete'
        ? { complete_open_todos: true }
        : todoCascade === 'cancel'
          ? { cancel_open_todos: true }
          : {}),
    });
    await refreshAfterListMutation(slug, navGen);
  };

  const handleToggleWorkstreamPin = async (slug: string, currentlyPinned: boolean) => {
    const navGen = navGenRef.current;
    await api.manageWorkstream({
      action: currentlyPinned ? 'unpin' : 'pin',
      slug,
    });
    await refreshAfterListMutation(slug, navGen);
  };

  const handleClearBlockers = async (current: Workstream) => {
    const navGen = navGenRef.current;
    await api.manageWorkstream({
      action: 'update',
      slug: current.slug,
      blockers: [],
      ...(current.status === 'blocked' ? { status: 'active' } : {}),
      expected_revision: current.revision,
    });
    await refreshAfterListMutation(current.slug, navGen);
  };

  const toggleExpand = (id: string) => {
    setExpandedIds((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  const sidebarGroups = useMemo(
    () => buildSidebarWorkstreamGroups(list, wsStatusFilter, search, sortBy, selectedSlug),
    [list, wsStatusFilter, search, sortBy, selectedSlug]
  );

  const openSubWorkstream = (slug: string) => {
    selectWorkstream(slug);
    setTab('overview');
    setMobileShowDetail(true);
  };

  const linkedMemories = useMemo(
    () => (detail ? matchRelatedMemories(detail, graphNodes) : []),
    [detail, graphNodes]
  );
  const visibleLinkedMemories = linkedMemories.slice(0, 3);
  const overflowLinkedMemories = linkedMemories.slice(3);

  const sortedTodos = useMemo(() => sortTodos(todos, wsTodoSort), [todos, wsTodoSort]);

  const visibleWsTodos = useMemo(
    () =>
      sortedTodos.filter((t) => {
        if (wsTodoFilter === 'open' && (t.status === 'done' || t.status === 'cancelled')) {
          return false;
        }
        if (wsTodoFilter === 'blocked' && t.status !== 'blocked') return false;
        if (wsTodoFilter === 'done' && t.status !== 'done') return false;
        return matchesTodoSearch(t, wsTodoSearch, detail?.slug);
      }),
    [sortedTodos, wsTodoFilter, wsTodoSearch, detail?.slug]
  );

  const goalRefs = useMemo(() => pickGoalRefs(refsPreview), [refsPreview]);

  const allTimelineEntries = useMemo(
    () => buildUnifiedTimeline(timeline, refsPreview, learnings),
    [timeline, refsPreview, learnings]
  );

  const visibleTimeline = useMemo(() => {
    const items =
      tlFilter === 'all'
        ? allTimelineEntries
        : allTimelineEntries.filter((x) => x.category === tlFilter);
    return [...items].sort((a, b) =>
      tlSort === 'desc'
        ? b.timestamp.localeCompare(a.timestamp)
        : a.timestamp.localeCompare(b.timestamp)
    );
  }, [allTimelineEntries, tlFilter, tlSort]);

  const doneTodos = todos.filter((t) => t.status === 'done');
  const inProgressTodos = todos.filter((t) => t.status === 'in_progress');
  const openTodos = todos.filter((t) => t.status !== 'done' && t.status !== 'cancelled');
  const todoPct = todos.length > 0 ? Math.round((doneTodos.length / todos.length) * 100) : 0;
  const todoHandlersById = useMemo(() => buildTodoHandlerMap(list, subDag), [list, subDag]);
  const hasSubWorkstreams = (subDag?.nodes.length ?? 0) > 0;
  const openClaimedTodosCount = openTodos.filter(
    (t) => (todoHandlersById.get(t.id)?.length ?? 0) > 0
  ).length;

  const cautions = detail?.cautions ?? [];
  const cautionSummaryText =
    cautions[0] ??
    inheritedCautions[0] ??
    pendingCorrections[0]?.summary ??
    'No cautions pinned — click to expand & add guardrails';
  const decisions = detail?.decisions ?? [];
  const blockers = detail?.blockers ?? [];
  const nextSteps = detail?.next_steps ?? [];
  const openQuestions = detail?.open_questions ?? [];
  const touchedFiles = detail?.touched_files ?? [];
  const doingSummary = detail ? extractDoingSummary(detail.current_state) : '';

  return (
    <div className="flex h-full overflow-hidden">
      {/* Left Rail: All Workstreams */}
      <aside
        className={`${
          mobileShowDetail ? 'hidden md:flex' : 'flex'
        } w-full shrink-0 flex-col border-r border-[var(--border-hairline)] bg-[var(--bg-surface)] md:w-76`}
      >
        <div className="space-y-2 border-b border-[var(--border-hairline)] p-3">
          <div className="flex items-center justify-between">
            <span className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
              Workstreams ({sidebarGroups.length})
            </span>
            <button
              onClick={() => setNewWsModal(true)}
              className="inline-flex items-center gap-1 rounded-md bg-indigo-600 px-2 py-0.5 text-[11px] font-medium text-white hover:bg-indigo-500"
            >
              <Plus className="h-3 w-3" /> New
            </button>
          </div>
          <div className="relative">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
            <input
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Filter workstreams…"
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs"
            />
          </div>
          <select
            aria-label="Filter workstreams by status"
            value={wsStatusFilter}
            onChange={(e) => setWsStatusFilter(e.target.value as 'active' | 'done' | 'all')}
            className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[11px]"
          >
            <option value="active">Status: Active</option>
            <option value="done">Status: Done</option>
            <option value="all">Status: All</option>
          </select>
          <div className="flex gap-1 text-[11px]">
            <button
              onClick={() => setSortBy('recent')}
              className={`flex-1 rounded-md py-1 ${
                sortBy === 'recent'
                  ? 'bg-[var(--bg-subtle)] font-medium'
                  : 'text-[var(--ink-muted)] hover:bg-[var(--bg-canvas)]'
              }`}
            >
              Recently updated
            </button>
            <button
              onClick={() => setSortBy('refs')}
              className={`flex-1 rounded-md py-1 ${
                sortBy === 'refs'
                  ? 'bg-[var(--bg-subtle)] font-medium'
                  : 'text-[var(--ink-muted)] hover:bg-[var(--bg-canvas)]'
              }`}
            >
              Most references
            </button>
          </div>
        </div>

        <div className="flex-1 space-y-1 overflow-y-auto p-2">
          {sidebarGroups.map(({ workstream: w, children, parentSlug }) => {
            const active = w.slug === selectedSlug;
            const hasSelectedChild = children.some((c) => c.slug === selectedSlug);
            const childrenExpanded = expandedParents[w.id] ?? hasSelectedChild;
            return (
              <div key={w.id} className="space-y-1">
                <button
                  onClick={() => {
                    selectWorkstream(w.slug);
                    setMobileShowDetail(true);
                  }}
                  className={`w-full rounded-xl p-2.5 text-left transition ${
                    active
                      ? 'border border-indigo-500/35 bg-indigo-500/12'
                      : 'border border-transparent hover:bg-[var(--bg-canvas)]'
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="truncate text-xs font-semibold">{w.title}</span>
                    <span
                      title={formatUpdatedMeta(w.updated_at).full}
                      className="shrink-0 text-[10px] text-[var(--ink-muted)]"
                    >
                      Updated {formatUpdatedMeta(w.updated_at).short}
                    </span>
                  </div>
                  <p className="mt-0.5 line-clamp-2 text-[11px] text-[var(--ink-secondary)]">
                    {w.goal || w.slug}
                  </p>
                  <div className="mt-1.5 flex flex-wrap items-center gap-1.5 text-[10px] text-[var(--ink-muted)]">
                    {w.pinned && (
                      <span className="inline-flex items-center gap-0.5 rounded bg-amber-500/15 px-1.5 py-0.5 font-medium text-amber-700 dark:text-amber-300">
                        <Pin className="h-2.5 w-2.5" /> pinned
                      </span>
                    )}
                    {parentSlug && (
                      <span className="font-mono-code rounded bg-indigo-500/10 px-1.5 py-0.5 text-indigo-700 dark:text-indigo-300">
                        ↑ {parentSlug}
                      </span>
                    )}
                    {isClosedWsStatus(w.status) && (
                      <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 text-emerald-700 dark:text-emerald-300">
                        {w.status === 'archived' ? 'archived' : 'done'}
                      </span>
                    )}
                    {w.status === 'planned' && (
                      <span className="rounded bg-violet-500/15 px-1.5 py-0.5 text-violet-700 dark:text-violet-300">
                        planned
                      </span>
                    )}
                    <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5">
                      {w.refs_count} refs
                    </span>
                    {w.has_canvas && (
                      <span className="rounded bg-indigo-500/12 px-1.5 py-0.5 text-indigo-700 dark:text-indigo-300">
                        board
                      </span>
                    )}
                    {w.open_todos_count > 0 && (
                      <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-amber-700 dark:text-amber-300">
                        {w.open_todos_count} todo
                      </span>
                    )}
                    {(w.cautions_count ?? 0) > 0 && (
                      <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-amber-800 dark:text-amber-300">
                        {w.cautions_count} caution
                      </span>
                    )}
                  </div>
                </button>
                {children.length > 0 && (
                  <div className="pl-2.5">
                    <button
                      type="button"
                      aria-expanded={childrenExpanded}
                      aria-label={`Toggle sub-workstreams for ${w.title}`}
                      onClick={() =>
                        setExpandedParents((prev) => ({ ...prev, [w.id]: !childrenExpanded }))
                      }
                      className="flex w-full items-center justify-between gap-1.5 rounded-lg px-2 py-1 text-[10px] font-medium text-[var(--ink-secondary)] hover:bg-[var(--bg-canvas)] hover:text-indigo-600"
                    >
                      <span className="inline-flex items-center gap-1">
                        {childrenExpanded ? (
                          <ChevronDown className="h-3 w-3" />
                        ) : (
                          <ChevronRight className="h-3 w-3" />
                        )}
                        <GitBranch className="h-3 w-3 text-indigo-500" />
                        {children.length} sub-streams
                      </span>
                      <span className="tabular-nums text-[9px] text-[var(--ink-muted)]">
                        {w.active_children_count ?? 0} run · {w.ready_children_count ?? 0} ready ·{' '}
                        {w.done_children_count ?? 0} done
                      </span>
                    </button>
                    {childrenExpanded && (
                      <div className="mt-0.5 space-y-0.5 border-l border-[var(--border-hairline)] pl-2">
                        {children.map((child) => {
                          const childActive = child.slug === selectedSlug;
                          return (
                            <button
                              key={child.id}
                              type="button"
                              onClick={() => openSubWorkstream(child.slug)}
                              className={`w-full rounded-lg px-2 py-1.5 text-left transition ${
                                childActive
                                  ? 'border border-indigo-500/35 bg-indigo-500/12'
                                  : 'border border-transparent hover:bg-[var(--bg-canvas)]'
                              }`}
                            >
                              <div className="flex items-center justify-between gap-1.5">
                                <span className="truncate text-[11px] font-medium">
                                  {child.title}
                                </span>
                                <span
                                  className={`shrink-0 rounded px-1 py-0.5 text-[9px] font-semibold ${
                                    isClosedWsStatus(child.status)
                                      ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                                      : child.status === 'planned'
                                        ? 'bg-violet-500/15 text-violet-700 dark:text-violet-300'
                                        : 'bg-indigo-500/12 text-indigo-700 dark:text-indigo-300'
                                  }`}
                                >
                                  {isClosedWsStatus(child.status)
                                    ? 'done'
                                    : child.status === 'planned'
                                      ? 'planned'
                                      : 'active'}
                                </span>
                              </div>
                              <div className="mt-0.5 flex items-center justify-between gap-1 text-[9px] text-[var(--ink-muted)]">
                                <span className="truncate font-mono-code">{child.slug}</span>
                                <span title={formatUpdatedMeta(child.updated_at).full}>
                                  {formatUpdatedMeta(child.updated_at).short}
                                </span>
                              </div>
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      </aside>

      {/* Main Workstream Pane */}
      <div
        className={`${
          mobileShowDetail ? 'flex' : 'hidden md:flex'
        } min-w-0 flex-1 flex-col overflow-hidden`}
      >
        {detail && detail.slug === selectedSlug ? (
          <>
            {/* Top Bar */}
            <div className="flex flex-wrap items-center justify-between gap-2.5 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3.5 py-2.5 sm:gap-3 sm:px-5 sm:py-3">
              <div className="min-w-0 flex-1 sm:min-w-[320px]">
                <div className="flex flex-wrap items-center gap-1.5 sm:gap-2">
                  <button
                    type="button"
                    aria-label="Back to workstreams list"
                    onClick={() => setMobileShowDetail(false)}
                    className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1 text-xs font-medium text-[var(--ink-secondary)] md:hidden"
                  >
                    <ArrowLeft className="h-3.5 w-3.5" /> All
                  </button>
                  <FolderKanban className="h-4 w-4 shrink-0 text-emerald-500" />
                  <h1 className="truncate text-base font-bold tracking-tight">{detail.title}</h1>
                  <span className="font-mono-code max-w-full truncate rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[11px] text-[var(--ink-muted)]">
                    {detail.slug}
                  </span>
                  <span
                    className={`shrink-0 rounded-full px-2 py-0.5 text-[10px] font-semibold ${
                      isClosedWsStatus(detail.status)
                        ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                        : detail.status === 'planned'
                          ? 'bg-violet-500/15 text-violet-700 dark:text-violet-300'
                          : 'bg-indigo-500/12 text-indigo-700 dark:text-indigo-300'
                    }`}
                  >
                    {isClosedWsStatus(detail.status)
                      ? detail.status === 'archived'
                        ? 'Archived'
                        : 'Done'
                      : detail.status === 'planned'
                        ? 'Planned'
                        : 'Active'}
                  </span>
                  <span
                    title={formatUpdatedMeta(detail.updated_at).exact}
                    className="inline-flex shrink-0 items-center gap-1 rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] font-medium text-[var(--ink-muted)]"
                  >
                    <Clock className="h-3 w-3 shrink-0" />
                    {formatUpdatedMeta(detail.updated_at).full}
                  </span>
                </div>
                {(parentWorkstream || upstreamDeps.length > 0 || downstreamDeps.length > 0) && (
                  <div
                    aria-label="Workstream roadmap links"
                    className="mt-1 flex flex-wrap items-center gap-1.5 text-[11px]"
                  >
                    {parentWorkstream && (
                      <button
                        type="button"
                        onClick={() => openSubWorkstream(parentWorkstream.slug)}
                        className="inline-flex items-center gap-1 rounded-md border border-indigo-500/30 bg-indigo-500/10 px-2 py-0.5 font-mono-code text-[10px] font-medium text-indigo-700 hover:bg-indigo-500/20 dark:text-indigo-300"
                      >
                        ↑ Parent: {parentWorkstream.slug}
                      </button>
                    )}
                    {upstreamDeps.length > 0 && (
                      <div className="flex flex-wrap items-center gap-1">
                        <span className="text-[10px] text-[var(--ink-muted)]">Depends on:</span>
                        {upstreamDeps.map((u) => (
                          <button
                            key={u.id}
                            type="button"
                            onClick={() => openSubWorkstream(u.slug)}
                            className={`rounded-md border px-1.5 py-0.5 font-mono-code text-[10px] transition hover:border-indigo-400 ${
                              u.readiness === 'done'
                                ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
                                : 'border-amber-500/30 bg-amber-500/10 text-amber-800 dark:text-amber-300'
                            }`}
                          >
                            {u.slug}
                            {u.readiness === 'done' ? ' ✓' : ''}
                          </button>
                        ))}
                      </div>
                    )}
                    {downstreamDeps.length > 0 && (
                      <div className="flex flex-wrap items-center gap-1">
                        <span className="text-[10px] text-[var(--ink-muted)]">Unblocks:</span>
                        {downstreamDeps.map((d) => (
                          <button
                            key={d.id}
                            type="button"
                            onClick={() => openSubWorkstream(d.slug)}
                            className="rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-1.5 py-0.5 font-mono-code text-[10px] text-[var(--ink-secondary)] hover:border-indigo-400 hover:text-indigo-600"
                          >
                            {d.slug}
                          </button>
                        ))}
                      </div>
                    )}
                  </div>
                )}
                {detail.goal && (
                  <p className="mt-0.5 line-clamp-1 text-xs text-[var(--ink-secondary)]">
                    {detail.goal}
                  </p>
                )}
              </div>

              <div className="flex max-w-full flex-wrap items-center gap-2">
                <div className="no-scrollbar flex max-w-full items-center gap-1 overflow-x-auto rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-1 text-xs">
                  <button
                    onClick={() => setTab('overview')}
                    className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium transition sm:px-3 ${
                      tab === 'overview'
                        ? 'bg-indigo-600 text-white shadow-xs'
                        : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
                    }`}
                  >
                    <Compass className="h-3.5 w-3.5 shrink-0" /> Overview & Timeline
                  </button>
                  {((subDag && subDag.nodes.length > 0) || tab === 'dag') && (
                    <button
                      onClick={() => setTab('dag')}
                      className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium transition sm:px-3 ${
                        tab === 'dag'
                          ? 'bg-[var(--bg-surface)] shadow-xs'
                          : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
                      }`}
                    >
                      <GitBranch className="h-3.5 w-3.5 shrink-0" /> DAG ({subDag?.counts.total ?? 0})
                    </button>
                  )}
                  <button
                    onClick={() => setTab('canvas')}
                    className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium transition sm:px-3 ${
                      tab === 'canvas'
                        ? 'bg-[var(--bg-surface)] shadow-xs'
                        : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
                    }`}
                  >
                    <LayoutGrid className="h-3.5 w-3.5 shrink-0" /> Spatial Board
                  </button>
                  <button
                    onClick={() => setTab('refs')}
                    className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium transition sm:px-3 ${
                      tab === 'refs'
                        ? 'bg-[var(--bg-surface)] shadow-xs'
                        : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
                    }`}
                  >
                    <FileText className="h-3.5 w-3.5 shrink-0" /> References ({refsTotal})
                  </button>
                  <button
                    onClick={() => setTab('assets')}
                    className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium transition sm:px-3 ${
                      tab === 'assets'
                        ? 'bg-[var(--bg-surface)] shadow-xs'
                        : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
                    }`}
                  >
                    <Database className="h-3.5 w-3.5 shrink-0" /> Assets ({linkedAssets.length})
                  </button>
                  {(activeViews.length > 0 || tab === 'views') && (
                    <button
                      onClick={() => setTab('views')}
                      className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium transition sm:px-3 ${
                        tab === 'views'
                          ? 'bg-[var(--bg-surface)] shadow-xs'
                          : 'text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]'
                      }`}
                    >
                      <BarChart3 className="h-3.5 w-3.5 shrink-0" /> Views ({activeViews.length})
                    </button>
                  )}
                </div>

                {!detail.parent_workstream_id && (
                  <button
                    type="button"
                    onClick={() => void handleToggleWorkstreamPin(detail.slug, Boolean(detail.pinned))}
                    title={
                      detail.pinned
                        ? 'Pinned as standing active stream — click to unpin'
                        : 'Pin as standing active stream (stays active until unpinned)'
                    }
                    className={`inline-flex items-center gap-1.5 rounded-xl border px-3 py-1.5 text-xs font-medium transition ${
                      detail.pinned
                        ? 'border-amber-500/45 bg-amber-500/15 text-amber-800 hover:bg-amber-500/25 dark:text-amber-300'
                        : 'border-[var(--border-hairline)] bg-[var(--bg-surface)] text-[var(--ink-secondary)] hover:border-amber-500/50 hover:text-amber-700'
                    }`}
                  >
                    <Pin className="h-3.5 w-3.5" /> {detail.pinned ? 'Pinned' : 'Pin'}
                  </button>
                )}

                {isClosedWsStatus(detail.status) ? (
                  <button
                    type="button"
                    onClick={() => void handleSetWorkstreamStatus(detail.slug, 'active', 'none')}
                    className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium hover:border-indigo-400 hover:text-indigo-600"
                  >
                    <RotateCcw className="h-3.5 w-3.5" /> Reopen
                  </button>
                ) : (
                  <>
                    {detail.status === 'planned' && (
                      <button
                        type="button"
                        onClick={() => void handleSetWorkstreamStatus(detail.slug, 'active', 'none')}
                        className="inline-flex items-center gap-1.5 rounded-xl border border-violet-500/40 bg-violet-500/10 px-3 py-1.5 text-xs font-medium text-violet-700 hover:bg-violet-500/20 dark:text-violet-300"
                      >
                        <Play className="h-3.5 w-3.5" /> Start
                      </button>
                    )}
                    <button
                      type="button"
                      disabled={Boolean(detail.pinned)}
                      title={detail.pinned ? 'Unpin first to mark done' : undefined}
                      onClick={() => {
                        if (openTodos.length > 0) {
                          setConfirmMarkDone(true);
                        } else {
                          void handleSetWorkstreamStatus(detail.slug, 'done', 'none');
                        }
                      }}
                      className={`inline-flex items-center gap-1.5 rounded-xl border px-3 py-1.5 text-xs font-medium ${
                        detail.pinned
                          ? 'cursor-not-allowed border-[var(--border-hairline)] bg-[var(--bg-subtle)] text-[var(--ink-muted)] opacity-55'
                          : 'border-emerald-500/40 bg-emerald-500/10 text-emerald-700 hover:bg-emerald-500/20 dark:text-emerald-300'
                      }`}
                    >
                      <CheckCircle2 className="h-3.5 w-3.5" /> Mark Done
                    </button>
                  </>
                )}

                {tab === 'overview' && !editing && (
                  <button
                    onClick={() => beginEditOverview(detail)}
                    className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium hover:bg-[var(--bg-subtle)]"
                  >
                    <Edit3 className="h-3.5 w-3.5" /> Edit Doc
                  </button>
                )}
              </div>
            </div>

            {confirmMarkDone && !isClosedWsStatus(detail.status) && (
              <div className="flex flex-wrap items-center justify-between gap-2 border-b border-amber-500/30 bg-amber-500/10 px-5 py-2.5 text-xs">
                <span className="font-medium text-amber-900 dark:text-amber-200">
                  {openTodos.length} open todo(s) unfinished in this workstream — complete, cancel, or keep them?
                </span>
                <div className="flex flex-wrap items-center gap-2">
                  <button
                    type="button"
                    onClick={() => void handleSetWorkstreamStatus(detail.slug, 'done', 'complete')}
                    className="rounded-lg bg-emerald-600 px-3 py-1 font-medium text-white hover:bg-emerald-500"
                  >
                    Done + Complete Todos
                  </button>
                  <button
                    type="button"
                    onClick={() => void handleSetWorkstreamStatus(detail.slug, 'done', 'cancel')}
                    className="rounded-lg border border-amber-500/50 bg-[var(--bg-surface)] px-3 py-1 font-medium text-amber-800 hover:border-amber-500 dark:text-amber-200"
                  >
                    Done + Cancel Todos
                  </button>
                  <button
                    type="button"
                    onClick={() => void handleSetWorkstreamStatus(detail.slug, 'done', 'none')}
                    className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1 font-medium text-[var(--ink-primary)] hover:border-emerald-500"
                  >
                    Done Only
                  </button>
                  <button
                    type="button"
                    onClick={() => setConfirmMarkDone(false)}
                    className="rounded-lg px-2.5 py-1 text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]"
                  >
                    Keep Active
                  </button>
                </div>
              </div>
            )}

            {/* Tab Body */}
            {tab === 'dag' ? (
              <div className="flex-1 overflow-y-auto p-3.5 sm:p-6">
                <div className="mx-auto max-w-6xl">
                  {subDag && subDag.nodes.length > 0 ? (
                    <WorkstreamDagPanel dag={subDag} onOpenWorkstream={openSubWorkstream} />
                  ) : (
                    <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] p-8 text-center text-xs text-[var(--ink-muted)]">
                      No sub-workstreams attached to this workstream yet.
                    </div>
                  )}
                </div>
              </div>
            ) : tab === 'assets' ? (
              <WorkstreamAssetsTab
                workstreamSlug={detail.slug}
                linkedAssets={linkedAssets}
                onChanged={() => loadDetail(detail.slug)}
                onOpenInAssets={onOpenAsset}
              />
            ) : tab === 'views' ? (
              <div className="flex flex-1 flex-col overflow-hidden">
                {activeViews.length > 1 && (
                  <div className="flex flex-wrap items-center gap-1.5 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-5 py-2">
                    {activeViews.map((v) => {
                      const effUri = selectedWsViewUri ?? activeViews[0].uri;
                      const isSel = v.uri === effUri;
                      return (
                        <button
                          key={v.id}
                          onClick={() => setSelectedWsViewUri(v.uri)}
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
                      workstreamSlug={detail.slug}
                      refreshTick={refreshTick}
                      onOpenMemory={onOpenMemory}
                      onArchived={() => void loadDetail(detail.slug)}
                    />
                  ) : (
                    <div className="flex h-full items-center justify-center p-8 text-xs text-[var(--ink-muted)]">
                      No active views bound to this workstream yet. Run{' '}
                      <code className="mx-1 font-mono-code">{CLI_BIN} view put @ws/&lt;name&gt; --file spec.json</code>.
                    </div>
                  )}
                </div>
              </div>
            ) : tab === 'canvas' ? (
              <div className="flex-1 overflow-hidden">
                <WorkstreamCanvas
                  workstream={detail}
                  refsPreview={refsPreview}
                  todos={sortedTodos}
                  onSaveLayout={(layout, expectedRev) =>
                    handleSaveCanvas(detail.slug, layout, expectedRev)
                  }
                  onOpenMemory={onOpenMemory}
                  onOpenRef={(id) => void openRefById(detail.slug, id)}
                />
              </div>
            ) : tab === 'refs' ? (
              <div className="flex flex-1 overflow-hidden">
                {/* Searchable Paginated Reference List */}
                <div
                  className={`${
                    activeRef ? 'hidden md:flex' : 'flex'
                  } w-full shrink-0 flex-col border-r border-[var(--border-hairline)] bg-[var(--bg-surface)] md:w-80`}
                >
                  <div className="space-y-2 border-b border-[var(--border-hairline)] p-3">
                    <div className="relative">
                      <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
                      <input
                        value={refQuery}
                        onChange={(e) => {
                          setRefQuery(e.target.value);
                          setRefPage(0);
                        }}
                        placeholder={`Search ${refsTotal} reference docs…`}
                        className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs"
                      />
                    </div>
                    <div className="flex items-center justify-between text-[11px] text-[var(--ink-muted)]">
                      <span>
                        Showing {refsList.length} of {refsListTotal}
                      </span>
                      <div className="flex gap-1">
                        <button
                          disabled={refPage === 0}
                          onClick={() => setRefPage((p) => Math.max(0, p - 1))}
                          className="rounded border border-[var(--border-hairline)] px-1.5 py-0.5 disabled:opacity-40"
                        >
                          Prev
                        </button>
                        <button
                          disabled={(refPage + 1) * 40 >= refsListTotal}
                          onClick={() => setRefPage((p) => p + 1)}
                          className="rounded border border-[var(--border-hairline)] px-1.5 py-0.5 disabled:opacity-40"
                        >
                          Next
                        </button>
                      </div>
                    </div>
                  </div>
                  <div className="flex-1 space-y-1 overflow-y-auto p-2">
                    {refsList.map((r) => (
                      <button
                        key={r.id}
                        onClick={() => void openRefById(detail.slug, r.id)}
                        className={`w-full rounded-lg px-2.5 py-2 text-left text-xs transition ${
                          activeRef?.id === r.id
                            ? 'border border-indigo-500/35 bg-indigo-500/12'
                            : 'hover:bg-[var(--bg-canvas)]'
                        }`}
                      >
                        <div className="font-mono-code truncate font-medium">{r.name}</div>
                        <div className="mt-0.5 text-[10px] text-[var(--ink-muted)]">
                          {formatBytes(r.content_bytes)} · {r.kind}
                        </div>
                      </button>
                    ))}
                  </div>
                </div>

                {/* Ref Reader */}
                <div
                  className={`${
                    activeRef ? 'block' : 'hidden md:block'
                  } flex-1 overflow-y-auto p-3.5 sm:p-6`}
                >
                  {activeRef ? (
                    <div className="mx-auto max-w-4xl rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 sm:p-6">
                      <button
                        type="button"
                        aria-label="Back to reference list"
                        onClick={() => setActiveRef(null)}
                        className="mb-3 inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium text-[var(--ink-secondary)] md:hidden"
                      >
                        <ArrowLeft className="h-3.5 w-3.5" /> All References
                      </button>
                      <div className="mb-4 border-b border-[var(--border-hairline)] pb-3">
                        <div className="font-mono-code text-sm font-bold">{activeRef.name}</div>
                        <div className="mt-0.5 text-xs text-[var(--ink-muted)]">
                          {activeRef.description}
                        </div>
                        {Boolean(
                          activeRef.metadata &&
                            typeof activeRef.metadata === 'object' &&
                            'frontmatter' in activeRef.metadata &&
                            activeRef.metadata.frontmatter &&
                            typeof activeRef.metadata.frontmatter === 'object'
                        ) && (
                          <div className="mt-2 flex flex-wrap gap-1.5">
                            {Object.entries(
                              activeRef.metadata!.frontmatter as Record<string, string>
                            )
                              .filter(([k]) => k !== 'description')
                              .map(([k, v]) => (
                                <span
                                  key={k}
                                  className="font-mono-code rounded-md border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px] text-[var(--ink-secondary)]"
                                >
                                  {k}: {String(v)}
                                </span>
                              ))}
                          </div>
                        )}
                      </div>
                      <MarkdownView content={activeRef.content_md} />
                    </div>
                  ) : (
                    <div className="flex h-full items-center justify-center text-sm text-[var(--ink-muted)]">
                      Select a reference document on the left to inspect its preserved Markdown content.
                    </div>
                  )}
                </div>
              </div>
            ) : editing ? (
              /* Full Structured + Markdown Editor Mode */
              <div className="flex-1 overflow-y-auto p-3.5 sm:p-6">
                <div className="mx-auto max-w-4xl rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5">
                  <div className="mb-3 flex items-center justify-between border-b border-[var(--border-hairline)] pb-3">
                    <span className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
                      Edit Workstream State & Structured Slots
                    </span>
                    <div className="flex gap-1.5">
                      <button
                        onClick={closeEditor}
                        className="rounded-lg border border-[var(--border-hairline)] px-2.5 py-1 text-xs"
                      >
                        Cancel
                      </button>
                      <button
                        onClick={() => void handleSaveOverview(detail)}
                        className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-3 py-1 text-xs font-medium text-white"
                      >
                        <Save className="h-3.5 w-3.5" /> Save
                      </button>
                    </div>
                  </div>

                  {(detail.revision !== draftBaseRevision || saveConflict) && (
                    <div
                      role="alert"
                      className="mb-3 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-900 dark:text-amber-200"
                    >
                      <span className="flex items-center gap-1.5 font-medium">
                        <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400" />
                        {saveConflict ||
                          'Updated remotely while you were editing. Reload latest or explicitly overwrite with your draft.'}
                      </span>
                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          onClick={() => {
                            closeEditor();
                            void loadDetail(detail.slug);
                          }}
                          className="rounded-lg border border-amber-500/40 bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium hover:border-indigo-500"
                        >
                          Reload Latest
                        </button>
                        <button
                          type="button"
                          onClick={() => void handleSaveOverview(detail, true)}
                          className="rounded-lg bg-amber-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-amber-500"
                        >
                          Overwrite with My Draft
                        </button>
                      </div>
                    </div>
                  )}

                  <div className="space-y-3">
                    <input
                      value={draftGoal}
                      onChange={(e) => setDraftGoal(e.target.value)}
                      placeholder="Workstream goal"
                      className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
                    />
                    <div className="grid gap-2.5 sm:grid-cols-2">
                      <div>
                        <label className="mb-1 block text-[10px] font-semibold uppercase text-[var(--ink-muted)]">
                          Key Decisions / Done (1 per line)
                        </label>
                        <textarea
                          rows={3}
                          value={draftDecisions}
                          onChange={(e) => setDraftDecisions(e.target.value)}
                          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2 text-xs"
                        />
                      </div>
                      <div>
                        <label className="mb-1 block text-[10px] font-semibold uppercase text-[var(--ink-muted)]">
                          Next Steps (1 per line)
                        </label>
                        <textarea
                          rows={3}
                          value={draftNextSteps}
                          onChange={(e) => setDraftNextSteps(e.target.value)}
                          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2 text-xs"
                        />
                      </div>
                      <div>
                        <label className="mb-1 block text-[10px] font-semibold uppercase text-[var(--ink-muted)]">
                          Blockers (1 per line)
                        </label>
                        <textarea
                          rows={2}
                          value={draftBlockers}
                          onChange={(e) => setDraftBlockers(e.target.value)}
                          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2 text-xs"
                        />
                      </div>
                      <div>
                        <label className="mb-1 block text-[10px] font-semibold uppercase text-[var(--ink-muted)]">
                          Open Questions (1 per line)
                        </label>
                        <textarea
                          rows={2}
                          value={draftOpenQuestions}
                          onChange={(e) => setDraftOpenQuestions(e.target.value)}
                          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2 text-xs"
                        />
                      </div>
                    </div>
                    <textarea
                      rows={18}
                      value={draftState}
                      onChange={(e) => setDraftState(e.target.value)}
                      className="font-mono-code w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3 text-xs leading-relaxed"
                    />
                  </div>
                </div>
              </div>
            ) : (
              /* Default Main View: PART A (Global Overview) + PART B (Iteration Timeline) */
              <div className="flex-1 overflow-y-auto p-3.5 sm:p-6">
                <div className="mx-auto max-w-6xl space-y-5">
                  {/* PART A — Row 0: Compact Collapsible Workstream Cautions Bar */}
                  <section
                    aria-label="Workstream cautions"
                    className="rounded-2xl border border-amber-500/30 bg-amber-500/[0.05] px-3.5 py-2.5 sm:px-4"
                  >
                    <button
                      type="button"
                      aria-expanded={cautionsOpen}
                      aria-label="Toggle workstream cautions"
                      onClick={() => setCautionsOpen((o) => !o)}
                      className="flex w-full items-center justify-between gap-2 text-left sm:gap-3"
                    >
                      <div className="flex min-w-0 flex-1 flex-wrap items-center gap-1.5 sm:flex-nowrap sm:gap-2">
                        <h2 className="flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wider text-amber-800 sm:shrink-0 dark:text-amber-300">
                          <AlertTriangle className="h-3.5 w-3.5 shrink-0" /> Workstream Cautions (
                          {cautions.length}/5)
                        </h2>
                        {inheritedCautions.length > 0 && (
                          <span className="shrink-0 rounded-full bg-indigo-500/12 px-2 py-0.5 text-[10px] font-medium text-indigo-700 dark:text-indigo-300">
                            +{inheritedCautions.length} inherited
                          </span>
                        )}
                        {pendingCorrections.length > 0 && (
                          <span className="shrink-0 rounded-full bg-amber-500/15 px-2 py-0.5 text-[10px] font-medium text-amber-800 dark:text-amber-300">
                            +{pendingCorrections.length} pending dream
                          </span>
                        )}
                        {!cautionsOpen && (
                          <span className="hidden min-w-0 flex-1 truncate text-xs text-[var(--ink-secondary)] sm:inline">
                            {cautionSummaryText}
                          </span>
                        )}
                      </div>
                      <span className="inline-flex shrink-0 items-center gap-1 text-[11px] font-medium text-amber-800 dark:text-amber-300">
                        {cautionsOpen ? (
                          <>
                            Collapse <ChevronDown className="h-3.5 w-3.5 rotate-180" />
                          </>
                        ) : (
                          <>
                            Expand <ChevronRight className="h-3.5 w-3.5" />
                          </>
                        )}
                      </span>
                    </button>

                    {cautionsOpen && (
                      <div className="mt-2.5 border-t border-amber-500/20 pt-2.5">
                        <div className="mb-1.5 flex items-center justify-between text-[11px] text-[var(--ink-muted)]">
                          <span>Injected on SessionStart & ws status/bind · curated via {CLI_BIN} dream</span>
                        </div>

                        {(cautions.length > 0 ||
                          inheritedCautions.length > 0 ||
                          pendingCorrections.length > 0) && (
                          <ul className="max-h-44 space-y-1 overflow-y-auto pr-0.5">
                            {inheritedCautions.map((ic) => (
                              <li
                                key={`inh:${ic}`}
                                className="flex items-start justify-between gap-2 rounded-lg border border-indigo-500/25 bg-indigo-500/[0.06] px-2.5 py-1.5 text-xs text-[var(--ink-primary)]"
                              >
                                <span>
                                  <span className="mr-1.5 font-mono-code rounded bg-indigo-500/15 px-1.5 py-0.5 text-[10px] font-medium text-indigo-700 dark:text-indigo-300">
                                    inherited{parentWorkstream ? `: ${parentWorkstream.slug}` : ''}
                                  </span>
                                  {ic}
                                </span>
                                <span className="shrink-0 text-[10px] text-[var(--ink-muted)]">
                                  read-only
                                </span>
                              </li>
                            ))}
                            {cautions.map((c) => (
                              <li
                                key={c}
                                className="flex items-start justify-between gap-2 rounded-lg border border-amber-500/20 bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs text-[var(--ink-primary)]"
                              >
                                <span>• {c}</span>
                                <button
                                  type="button"
                                  aria-label={`Remove caution ${c}`}
                                  onClick={() => void handleRemoveCaution(detail.slug, c)}
                                  className="shrink-0 rounded p-0.5 text-[var(--ink-muted)] transition hover:bg-rose-500/10 hover:text-rose-600"
                                >
                                  <Trash2 className="h-3 w-3" />
                                </button>
                              </li>
                            ))}
                            {pendingCorrections.map((pc) => (
                              <li
                                key={pc.id}
                                className="flex items-center justify-between gap-2 rounded-lg border border-dashed border-amber-500/35 bg-[var(--bg-surface)]/70 px-2.5 py-1.5 text-xs text-[var(--ink-secondary)]"
                              >
                                <span>
                                  <span className="mr-1.5 font-mono-code rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-800 dark:text-amber-300">
                                    unreviewed {pc.learning_type}
                                  </span>
                                  {pc.summary}
                                </span>
                                <span className="shrink-0 text-[10px] text-[var(--ink-muted)]">
                                  pending dream
                                </span>
                              </li>
                            ))}
                          </ul>
                        )}

                        <div className="mt-2 flex gap-1.5">
                          <input
                            value={newCaution}
                            disabled={cautions.length >= 5}
                            onChange={(e) => setNewCaution(e.target.value)}
                            placeholder={
                              cautions.length >= 5
                                ? `Max 5 cautions reached — remove or consolidate via ${CLI_BIN} dream`
                                : 'Add workstream caution (max 5)…'
                            }
                            className="flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs disabled:opacity-60"
                          />
                          <button
                            type="button"
                            disabled={cautions.length >= 5}
                            onClick={() => void handleAddCaution(detail.slug)}
                            className="rounded-lg bg-amber-600 px-2.5 py-1 text-xs font-medium text-white hover:bg-amber-500 disabled:opacity-50"
                          >
                            Add Caution
                          </button>
                        </div>
                      </div>
                    )}
                  </section>

                  {/* PART A — Row 0.5: Execution DAG (Master with sub-workstreams only) */}
                  {subDag && subDag.nodes.length > 0 && (
                    <WorkstreamDagPanel
                      dag={subDag}
                      compact
                      onOpenWorkstream={openSubWorkstream}
                      onExpandFull={() => setTab('dag')}
                    />
                  )}

                  {/* PART A — Row 1: Goal + Todos & Blockers */}
                  <div className="grid gap-4 lg:grid-cols-12">
                    {/* Goal Card (design docs & linked memories live naturally inside Goal) */}
                    <section className="flex flex-col justify-between rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 lg:col-span-7">
                      <div>
                        <div className="flex items-center justify-between gap-2">
                          <h2 className="flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wider text-indigo-600 dark:text-indigo-400">
                            <Target className="h-3.5 w-3.5" /> Goal
                          </h2>
                          <span className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] font-medium capitalize text-[var(--ink-secondary)]">
                            {detail.status}
                          </span>
                        </div>
                        <p className="mt-2 text-sm leading-relaxed text-[var(--ink-primary)]">
                          {detail.goal || 'No goal written yet. Click Edit Doc to define one.'}
                        </p>

                        {goalRefs.length > 0 && (
                          <div className="mt-3 flex flex-wrap items-center gap-1.5">
                            <span className="text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
                              Key Docs:
                            </span>
                            {goalRefs.map((r) => (
                              <button
                                key={r.id}
                                onClick={() => void openRefById(detail.slug, r.id)}
                                className="font-mono-code inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[11px] text-[var(--ink-primary)] transition hover:border-indigo-500/40 hover:text-indigo-600 dark:hover:text-indigo-400"
                              >
                                <FileText className="h-3 w-3 text-indigo-500" />
                                {r.name}
                              </button>
                            ))}
                          </div>
                        )}
                      </div>

                      {linkedMemories.length > 0 && (
                        <div className="mt-3 border-t border-[var(--border-hairline)] pt-2.5">
                          <div className="inline-flex items-center gap-1 text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
                            <Brain className="h-3 w-3 text-emerald-500" /> Linked Memories
                          </div>
                          <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
                            {visibleLinkedMemories.map((m) => (
                              <button
                                key={m.key}
                                onClick={() => onOpenMemory(m.key)}
                                className="rounded-full border border-emerald-500/25 bg-emerald-500/10 px-2.5 py-0.5 text-[11px] font-medium text-emerald-800 transition hover:bg-emerald-500/20 dark:text-emerald-300"
                              >
                                {m.title}
                              </button>
                            ))}
                            {overflowLinkedMemories.length > 0 && (
                              <select
                                aria-label="More linked memories"
                                value=""
                                onChange={(e) => onOpenMemory(e.target.value)}
                                className="max-w-[210px] truncate rounded-full border border-emerald-500/25 bg-emerald-500/5 px-2.5 py-0.5 text-[11px] font-medium text-emerald-800 focus:outline-none dark:text-emerald-300"
                              >
                                <option value="" disabled>
                                  +{overflowLinkedMemories.length} more…
                                </option>
                                {overflowLinkedMemories.map((m) => (
                                  <option key={m.key} value={m.key}>
                                    {m.title}
                                  </option>
                                ))}
                              </select>
                            )}
                          </div>
                        </div>
                      )}
                    </section>

                    {/* Todos & Blockers Card */}
                    <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 lg:col-span-5">
                      <div className="flex items-center justify-between gap-2">
                        <h2 className="flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
                          <ListChecks className="h-3.5 w-3.5 text-amber-500" /> Todos & Blockers
                        </h2>
                        <span className="text-[11px] text-[var(--ink-muted)]">
                          {doneTodos.length}/{todos.length} done
                          {hasSubWorkstreams && openTodos.length > 0 && (
                            <>
                              {' · '}
                              {openClaimedTodosCount} claimed
                              {' · '}
                              {openTodos.length - openClaimedTodosCount} unassigned
                            </>
                          )}
                        </span>
                      </div>

                      {todos.length > 0 && (
                        <div className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
                          <div
                            className="h-full rounded-full bg-emerald-500 transition-all"
                            style={{ width: `${todoPct}%` }}
                          />
                        </div>
                      )}

                      {(blockers.length > 0 || detail.status === 'blocked') &&
                        !isClosedWsStatus(detail.status) && (
                          <div className="mt-2.5 rounded-xl border border-rose-500/30 bg-rose-500/[0.06] px-2.5 py-2 text-xs">
                            <div className="flex items-center justify-between gap-2 text-[10px] font-semibold uppercase tracking-wider text-rose-700 dark:text-rose-400">
                              <span className="flex items-center gap-1">
                                <AlertTriangle className="h-3 w-3" /> Active Blockers ({blockers.length})
                              </span>
                              <button
                                type="button"
                                onClick={() => void handleClearBlockers(detail)}
                                title="Clear blockers and resume active status"
                                aria-label="Clear workstream blockers"
                                className="rounded-md border border-rose-500/30 bg-[var(--bg-surface)] px-2 py-0.5 text-[10px] font-medium normal-case tracking-normal text-rose-700 hover:border-emerald-500 hover:text-emerald-600 dark:text-rose-300"
                              >
                                Clear
                              </button>
                            </div>
                            {blockers.length > 0 && (
                              <ul className="mt-1 list-disc space-y-0.5 pl-4 text-[11px] text-[var(--ink-primary)]">
                                {blockers.map((b, i) => (
                                  <li key={i}>{b}</li>
                                ))}
                              </ul>
                            )}
                          </div>
                        )}

                      <div className="mt-2.5 space-y-1.5">
                        <div className="flex gap-1.5">
                          <input
                            value={quickTodo}
                            onChange={(e) => setQuickTodo(e.target.value)}
                            onPaste={(e) =>
                              void handlePasteTodoImages(
                                e,
                                appendWsTodoAttachments,
                                setQuickTodoErr
                              )
                            }
                            placeholder="Add todo for this workstream…"
                            className="flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs"
                          />
                          <TodoImageUploadButton
                            compact
                            inputAriaLabel="Upload workstream todo image"
                            onUploaded={appendWsTodoAttachments}
                            onError={setQuickTodoErr}
                          />
                          <button
                            onClick={() => void handleAddWsTodo()}
                            className="rounded-lg bg-[var(--ink-primary)] px-2.5 py-1 text-xs font-medium text-[var(--bg-surface)]"
                          >
                            Add
                          </button>
                        </div>
                        <TodoPendingAttachments
                          attachments={quickTodoAttachments}
                          error={quickTodoErr}
                          onRemove={(bf) =>
                            setQuickTodoAttachments((prev) => prev.filter((a) => a.blob_file !== bf))
                          }
                        />
                      </div>

                      <div className="mt-2.5 relative">
                        <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
                        <input
                          aria-label="Filter workstream todos"
                          value={wsTodoSearch}
                          onChange={(e) => setWsTodoSearch(e.target.value)}
                          placeholder="Filter todos or tod_… ID"
                          className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs focus:border-indigo-400 focus:outline-none"
                        />
                      </div>

                      <div className="mt-2 flex flex-wrap items-center gap-2">
                        <div
                          role="tablist"
                          aria-label="Filter workstream todos by status"
                          className="flex min-w-0 flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[11px]"
                        >
                          {(['open', 'blocked', 'done', 'all'] as const).map((f) => (
                            <button
                              key={f}
                              type="button"
                              onClick={() => setWsTodoFilter(f)}
                              className={`flex-1 rounded-md px-2 py-0.5 capitalize transition ${
                                wsTodoFilter === f
                                  ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                                  : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                              }`}
                            >
                              {f}
                            </button>
                          ))}
                        </div>
                        <div
                          role="group"
                          aria-label="Sort workstream todos"
                          className="flex shrink-0 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5 text-[11px]"
                        >
                          <button
                            type="button"
                            aria-pressed={wsTodoSort === 'recent'}
                            onClick={() => setWsTodoSort('recent')}
                            className={`rounded-md px-2 py-0.5 transition ${
                              wsTodoSort === 'recent'
                                ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                                : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                            }`}
                          >
                            Recent
                          </button>
                          <button
                            type="button"
                            aria-pressed={wsTodoSort === 'priority'}
                            onClick={() => setWsTodoSort('priority')}
                            className={`rounded-md px-2 py-0.5 transition ${
                              wsTodoSort === 'priority'
                                ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                                : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                            }`}
                          >
                            Priority
                          </button>
                        </div>
                      </div>

                      <div className="mt-2.5 max-h-56 space-y-1.5 overflow-y-auto pr-0.5">
                        {visibleWsTodos.map((t) => (
                          <div
                            key={t.id}
                            className="rounded-lg bg-[var(--bg-canvas)] p-2 text-xs"
                          >
                            <div className="flex items-start gap-2">
                              <button
                                onClick={async () => {
                                  const res = await api.manageTodo({
                                    action: 'update',
                                    id: t.id,
                                    status: t.status === 'done' ? 'next' : 'done',
                                  });
                                  await Promise.all([
                                    loadDetail(detail.slug),
                                    ...(res.reopened_workstream ? [loadList()] : []),
                                  ]);
                                }}
                                className="mt-0.5 text-[var(--ink-muted)] hover:text-emerald-500"
                              >
                                {t.status === 'done' ? (
                                  <CheckCircle2 className="h-3.5 w-3.5 text-emerald-500" />
                                ) : (
                                  <Circle className="h-3.5 w-3.5" />
                                )}
                              </button>
                              <div className="min-w-0 flex-1">
                                {t.description ? (
                                  <div>
                                    <button
                                      type="button"
                                      aria-expanded={Boolean(expandedIds[`todo:${t.id}`])}
                                      onClick={() => toggleExpand(`todo:${t.id}`)}
                                      className={`flex w-full items-start gap-1 text-left ${
                                        t.status === 'done'
                                          ? 'line-through opacity-50'
                                          : 'hover:text-indigo-600 dark:hover:text-indigo-400'
                                      }`}
                                    >
                                      <span className="line-clamp-2 flex-1">{t.title}</span>
                                      {expandedIds[`todo:${t.id}`] ? (
                                        <ChevronDown className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
                                      ) : (
                                        <ChevronRight className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--ink-muted)]" />
                                      )}
                                    </button>
                                    {expandedIds[`todo:${t.id}`] && (
                                      <TodoDescriptionPreview
                                        todo={t}
                                        onOpenDoc={(item) =>
                                          setModalTodo({ id: item.id, mode: 'view' })
                                        }
                                      />
                                    )}
                                  </div>
                                ) : (
                                  <div className={`line-clamp-2 ${t.status === 'done' ? 'line-through opacity-50' : ''}`}>
                                    {t.title}
                                  </div>
                                )}
                                <div className="mt-1 flex flex-wrap items-center gap-1.5 text-[10px]">
                                  <span
                                    className={`rounded px-1.5 py-0.5 font-semibold ${todoPriorityBadgeClass(t.priority)}`}
                                  >
                                    P{t.priority}
                                  </span>
                                  {(() => {
                                    const handlers = todoHandlersById.get(t.id) ?? [];
                                    const unassigned = resolveTodoUnassignedInfo(
                                      t.status,
                                      handlers.length,
                                      { hasChildren: hasSubWorkstreams }
                                    );
                                    return (
                                      <TodoWorkstreamBadges
                                        handlers={handlers}
                                        unassignedLabel={unassigned?.label}
                                        unassignedTitle={unassigned?.title}
                                        onOpenWorkstream={(slug) => {
                                          selectWorkstream(slug);
                                          setTab('overview');
                                        }}
                                      />
                                    );
                                  })()}
                                  <span
                                    title={formatUpdatedMeta(t.updated_at).full}
                                    className="inline-flex items-center gap-1 text-[var(--ink-muted)]"
                                  >
                                    <Clock className="h-2.5 w-2.5 shrink-0" />
                                    Updated {formatUpdatedMeta(t.updated_at).short}
                                  </span>
                                  <button
                                    type="button"
                                    aria-label={`Copy todo ID ${t.id}`}
                                    title="Click to copy todo ID"
                                    onClick={() => {
                                      copyTextToClipboard(t.id);
                                      setCopiedTodoId(t.id);
                                    }}
                                    className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-muted)] hover:text-indigo-600"
                                  >
                                    {copiedTodoId === t.id ? `${t.id} · copied` : t.id}
                                  </button>
                                </div>
                              </div>
                              <div className="flex shrink-0 items-center gap-1">
                                <button
                                  type="button"
                                  aria-label={`Edit todo ${t.title}`}
                                  onClick={() => startEditTodo(t)}
                                  className="rounded p-1 text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)] hover:text-indigo-600"
                                  title="Edit todo"
                                >
                                  <Edit3 className="h-3 w-3" />
                                </button>
                                <button
                                  type="button"
                                  aria-label={`Delete todo ${t.title}`}
                                  onClick={() => void handleDeleteWsTodo(detail.slug, t.id)}
                                  className="rounded p-1 text-[var(--ink-muted)] hover:bg-rose-500/10 hover:text-rose-600"
                                  title="Delete todo"
                                >
                                  <Trash2 className="h-3 w-3" />
                                </button>
                              </div>
                            </div>
                            <TodoAttachmentGallery attachments={t.attachments} />
                          </div>
                        ))}
                        {visibleWsTodos.length === 0 && (
                          <p className="text-xs text-[var(--ink-muted)]">
                            {todos.length === 0 ? 'No todos linked yet.' : 'No todos in this filter.'}
                          </p>
                        )}
                      </div>
                    </section>
                  </div>

                  {/* PART A — Row 2: 3-Column Done / Doing / Next Strip */}
                  <div className="grid gap-3 md:grid-cols-3">
                    {/* Done */}
                    <section className="rounded-2xl border border-emerald-500/25 bg-emerald-500/[0.04] p-4 text-xs">
                      <div className="flex items-center justify-between">
                        <span className="text-[11px] font-semibold uppercase tracking-wider text-emerald-700 dark:text-emerald-400">
                          Done
                        </span>
                        <span className="text-[10px] text-[var(--ink-muted)]">
                          {decisions.length} decisions · {doneTodos.length} todos
                        </span>
                      </div>
                      {decisions.length > 0 ? (
                        <ul className="mt-2 list-disc space-y-1.5 pl-4 text-[var(--ink-primary)]">
                          {decisions.slice(0, 5).map((d, i) => (
                            <li key={i} className="leading-snug">
                              {d}
                            </li>
                          ))}
                        </ul>
                      ) : (
                        <p className="mt-2 text-[var(--ink-muted)]">
                          No completed decisions recorded yet.
                        </p>
                      )}
                    </section>

                    {/* Doing */}
                    <section className="flex flex-col justify-between rounded-2xl border border-indigo-500/25 bg-indigo-500/[0.04] p-4 text-xs">
                      <div>
                        <div className="flex items-center justify-between">
                          <span className="text-[11px] font-semibold uppercase tracking-wider text-indigo-700 dark:text-indigo-400">
                            Doing
                          </span>
                          <span
                            title={formatUpdatedMeta(detail.updated_at).exact}
                            className="text-[10px] text-[var(--ink-muted)]"
                          >
                            {formatUpdatedMeta(detail.updated_at).full}
                          </span>
                        </div>
                        <p className="mt-2 line-clamp-4 leading-relaxed text-[var(--ink-primary)]">
                          {doingSummary || 'No active state summary recorded yet.'}
                        </p>
                        {inProgressTodos.length > 0 && (
                          <div className="mt-2 space-y-1">
                            {inProgressTodos.map((t) => (
                              <div
                                key={t.id}
                                className="rounded-md bg-indigo-500/10 px-2 py-1 text-[11px] font-medium text-indigo-800 dark:text-indigo-200"
                              >
                                In progress: {t.title}
                              </div>
                            ))}
                          </div>
                        )}
                      </div>
                      <button
                        onClick={() => setShowFullDoc((v) => !v)}
                        className="mt-3 inline-flex items-center gap-1 self-start rounded-lg border border-indigo-500/30 bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-indigo-700 hover:bg-indigo-500/10 dark:text-indigo-300"
                      >
                        <BookOpen className="h-3 w-3" />
                        {showFullDoc ? 'Hide Full State Doc' : 'Read Full State Doc'}
                      </button>
                    </section>

                    {/* Next */}
                    <section className="rounded-2xl border border-violet-500/25 bg-violet-500/[0.04] p-4 text-xs">
                      <div className="flex items-center justify-between">
                        <span className="text-[11px] font-semibold uppercase tracking-wider text-violet-700 dark:text-violet-400">
                          Next
                        </span>
                        <span className="text-[10px] text-[var(--ink-muted)]">
                          {nextSteps.length} steps · {openTodos.length} open
                        </span>
                      </div>
                      {nextSteps.length > 0 ? (
                        <ul className="mt-2 list-disc space-y-1.5 pl-4 text-[var(--ink-primary)]">
                          {nextSteps.slice(0, 5).map((s, i) => (
                            <li key={i} className="leading-snug">
                              {s}
                            </li>
                          ))}
                        </ul>
                      ) : (
                        <p className="mt-2 text-[var(--ink-muted)]">
                          No next steps recorded yet.
                        </p>
                      )}
                      {openQuestions.length > 0 && (
                        <div className="mt-2.5 rounded-lg border border-amber-500/30 bg-amber-500/[0.07] p-2">
                          <div className="text-[10px] font-semibold uppercase tracking-wider text-amber-700 dark:text-amber-400">
                            Open Questions ({openQuestions.length})
                          </div>
                          <ul className="mt-1 list-disc space-y-0.5 pl-4 text-[11px]">
                            {openQuestions.slice(0, 3).map((q, i) => (
                              <li key={i}>{q}</li>
                            ))}
                          </ul>
                        </div>
                      )}
                    </section>
                  </div>

                  {/* Structured Artifacts (@ws/*) */}
                  {structuredArtifacts.length > 0 && (
                    <section className="rounded-2xl border border-teal-500/25 bg-teal-500/[0.04] p-4 text-xs">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <h2 className="flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wider text-teal-800 dark:text-teal-300">
                          <Database className="h-3.5 w-3.5" /> Structured Artifacts ({structuredArtifacts.length})
                        </h2>
                        <span className="text-[11px] text-[var(--ink-muted)]">
                          Managed via {CLI_BIN} data put · multi-version SQL & cross-machine sync
                        </span>
                      </div>

                      <div className="mt-2.5 space-y-2">
                        {structuredArtifacts.map((art) => {
                          const selectedVer =
                            activeArtifactUri === art.uri ? activeArtifactVersion : art.version;
                          const isOpen = activeArtifactUri === art.uri && artifactPreview !== null;
                          return (
                            <div
                              key={art.asset_id}
                              className="rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3"
                            >
                              <div className="flex flex-wrap items-center justify-between gap-2">
                                <div className="flex flex-wrap items-center gap-1.5">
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
                                      onChange={(e) =>
                                        void toggleArtifactPreview(art.uri, e.target.value)
                                      }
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
                                    onClick={() => void toggleArtifactPreview(art.uri, selectedVer)}
                                    className="rounded-lg border border-teal-500/30 bg-[var(--bg-canvas)] px-2.5 py-0.5 text-[11px] font-medium text-teal-700 hover:bg-teal-500/10 dark:text-teal-300"
                                  >
                                    {isOpen ? 'Hide Preview' : 'Preview'}
                                  </button>
                                </div>
                              </div>

                              {art.description && (
                                <p className="mt-1 text-[11px] text-[var(--ink-secondary)]">
                                  {art.description}
                                </p>
                              )}

                              {isOpen && (
                                <div className="mt-2.5 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2.5">
                                  {artifactPreview.rows && artifactPreview.columns ? (
                                    <DataTableExplorer
                                      datasetKey={`${art.uri}@${selectedVer}`}
                                      title={`${art.shorthand} (${selectedVer})`}
                                      formatLabel="PARQUET"
                                      columns={artifactPreview.columns}
                                      rows={artifactPreview.rows}
                                      totalRows={art.row_count}
                                      truncated={art.row_count > artifactPreview.rows.length}
                                      sqlTable={art.sql_table}
                                      compact
                                    />
                                  ) : (
                                    <pre className="font-mono-code text-[11px] text-[var(--ink-primary)]">
                                      {JSON.stringify(artifactPreview.value, null, 2)}
                                    </pre>
                                  )}
                                </div>
                              )}
                            </div>
                          );
                        })}
                      </div>
                    </section>
                  )}

                  {/* Collapsible Full Living State Markdown + Touched Files */}
                  {showFullDoc && (
                    <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5">
                      <div className="mb-3 flex items-center justify-between border-b border-[var(--border-hairline)] pb-2.5">
                        <span className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
                          Full Living State Document
                        </span>
                        <button
                          onClick={() => setShowFullDoc(false)}
                          className="text-xs text-[var(--ink-muted)] hover:text-[var(--ink-primary)]"
                        >
                          Collapse
                        </button>
                      </div>
                      <MarkdownView content={detail.current_state} />
                      {touchedFiles.length > 0 && (
                        <div className="mt-4 border-t border-[var(--border-hairline)] pt-3">
                          <div className="text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
                            Touched Files ({touchedFiles.length})
                          </div>
                          <div className="mt-1.5 flex flex-wrap gap-1.5">
                            {touchedFiles.map((f, i) => (
                              <span
                                key={i}
                                className="font-mono-code rounded border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px]"
                              >
                                {f}
                              </span>
                            ))}
                          </div>
                        </div>
                      )}
                    </section>
                  )}

                  {/* PART B — Chronological Iteration Timeline */}
                  <section className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5">
                    <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-hairline)] pb-3">
                      <div className="flex items-center gap-2">
                        <Clock className="h-4 w-4 text-indigo-500" />
                        <h2 className="text-xs font-semibold uppercase tracking-wider text-[var(--ink-secondary)]">
                          Iteration Timeline ({visibleTimeline.length})
                        </h2>
                      </div>
                      <div className="flex flex-wrap items-center gap-2 text-[11px]">
                        <div className="flex rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-0.5">
                          {(
                            [
                              ['all', 'All'],
                              ['milestone', 'Milestones'],
                              ['doc', 'Docs'],
                              ['learning', 'Learnings'],
                            ] as const
                          ).map(([key, label]) => (
                            <button
                              key={key}
                              onClick={() => setTlFilter(key)}
                              className={`rounded-md px-2 py-0.5 transition ${
                                tlFilter === key
                                  ? 'bg-[var(--bg-surface)] font-medium shadow-xs'
                                  : 'text-[var(--ink-muted)] hover:text-[var(--ink-primary)]'
                              }`}
                            >
                              {label}
                            </button>
                          ))}
                        </div>

                        <button
                          onClick={() => setTlSort((s) => (s === 'desc' ? 'asc' : 'desc'))}
                          className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1 font-medium text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]"
                        >
                          <ArrowDownUp className="h-3 w-3" />
                          {tlSort === 'desc' ? 'Latest First' : 'Oldest → Latest'}
                        </button>
                      </div>
                    </div>

                    {visibleTimeline.length === 0 ? (
                      <div className="py-10 text-center text-xs text-[var(--ink-muted)]">
                        No iteration events match this filter yet.
                      </div>
                    ) : (
                      <div className="mt-4 ml-2 space-y-3 border-l-2 border-[var(--border-hairline)] pl-5">
                        {visibleTimeline.map((item) => {
                          const hasExpandable =
                            Boolean(item.details) ||
                            item.files.length > 0 ||
                            item.targets.length > 0 ||
                            Boolean(item.whyReusable);
                          const isExpanded = Boolean(expandedIds[item.id]);
                          const dotClass =
                            item.category === 'milestone'
                              ? 'bg-indigo-500'
                              : item.category === 'doc'
                                ? 'bg-sky-500'
                                : 'bg-amber-500';
                          const badgeClass =
                            item.category === 'milestone'
                              ? 'bg-indigo-500/12 text-indigo-700 dark:text-indigo-300'
                              : item.category === 'doc'
                                ? 'bg-sky-500/12 text-sky-700 dark:text-sky-300'
                                : 'bg-amber-500/15 text-amber-700 dark:text-amber-300';

                          return (
                            <div
                              key={item.id}
                              className="relative rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-3 text-xs"
                            >
                              <span
                                className={`absolute -left-[27px] top-4 h-2.5 w-2.5 rounded-full ring-4 ring-[var(--bg-surface)] ${dotClass}`}
                              />
                              <div className="flex flex-wrap items-center justify-between gap-2">
                                <div className="flex flex-wrap items-center gap-1.5">
                                  <span
                                    className={`rounded-md px-1.5 py-0.5 text-[10px] font-semibold uppercase ${badgeClass}`}
                                  >
                                    {item.badge}
                                  </span>
                                  {item.commitSha && (
                                    <span className="font-mono-code inline-flex items-center gap-0.5 rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-secondary)]">
                                      <GitCommitHorizontal className="h-3 w-3" />
                                      {item.commitSha.slice(0, 7)}
                                    </span>
                                  )}
                                  <span className="text-[11px] text-[var(--ink-muted)]">
                                    {formatShortDate(item.timestamp)}
                                  </span>
                                </div>

                                <div className="flex items-center gap-1.5">
                                  {item.refId && (
                                    <button
                                      onClick={() => void openRefById(detail.slug, item.refId!)}
                                      className="rounded-md bg-sky-500/12 px-2 py-0.5 text-[11px] font-medium text-sky-700 hover:bg-sky-500/20 dark:text-sky-300"
                                    >
                                      Read Document →
                                    </button>
                                  )}
                                  {hasExpandable && (
                                    <button
                                      onClick={() => toggleExpand(item.id)}
                                      className="inline-flex items-center gap-0.5 rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--ink-secondary)] hover:text-[var(--ink-primary)]"
                                    >
                                      {isExpanded ? (
                                        <>
                                          <ChevronDown className="h-3 w-3" /> Hide
                                        </>
                                      ) : (
                                        <>
                                          <ChevronRight className="h-3 w-3" /> Details
                                        </>
                                      )}
                                    </button>
                                  )}
                                </div>
                              </div>

                              <div className="mt-1.5 font-medium leading-snug text-[var(--ink-primary)]">
                                {item.title}
                              </div>
                              {item.subtitle && (
                                <p className="mt-0.5 line-clamp-2 text-[11px] text-[var(--ink-secondary)]">
                                  {item.subtitle}
                                </p>
                              )}

                              {isExpanded && (
                                <div className="mt-2.5 space-y-2 border-t border-[var(--border-hairline)] pt-2.5 text-[11px]">
                                  {item.details && <MarkdownView content={item.details} />}
                                  {item.whyReusable && (
                                    <div className="flex items-start gap-1.5 rounded-lg bg-amber-500/10 p-2 text-amber-800 dark:text-amber-200">
                                      <Sparkles className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                                      <span>{item.whyReusable}</span>
                                    </div>
                                  )}
                                  {item.files.length > 0 && (
                                    <div className="flex flex-wrap gap-1">
                                      {item.files.map((f, i) => (
                                        <span
                                          key={i}
                                          className="font-mono-code rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px]"
                                        >
                                          {f}
                                        </span>
                                      ))}
                                    </div>
                                  )}
                                  {item.targets.length > 0 && (
                                    <div className="flex flex-wrap items-center gap-1">
                                      {item.targets.map((target) => (
                                        <button
                                          key={target}
                                          onClick={() => onOpenMemory(target)}
                                          className="font-mono-code rounded bg-indigo-500/10 px-1.5 py-0.5 text-[10px] text-indigo-700 hover:underline dark:text-indigo-300"
                                        >
                                          {target}
                                        </button>
                                      ))}
                                    </div>
                                  )}
                                </div>
                              )}
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </section>
                </div>
              </div>
            )}
          </>
        ) : (
          <div className="flex flex-1 items-center justify-center text-sm text-[var(--ink-muted)]">
            {selectedSlug
              ? 'Loading workstream…'
              : 'Select a workstream to explore its goal, iteration timeline, board, and reference tree.'}
          </div>
        )}
      </div>

      {/* Create Workstream Modal */}
      {newWsModal && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/35 p-4"
          onClick={() => setNewWsModal(false)}
        >
          <div
            className="w-full max-w-md space-y-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5 shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <h3 className="text-sm font-semibold">Create New Workstream</h3>
            <input
              value={newSlug}
              onChange={(e) => setNewSlug(e.target.value)}
              placeholder="Slug (e.g. api-latency-audit)"
              className="font-mono-code w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
            />
            <input
              value={newTitle}
              onChange={(e) => setNewTitle(e.target.value)}
              placeholder="Display title"
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
            />
            <textarea
              rows={3}
              value={newGoal}
              onChange={(e) => setNewGoal(e.target.value)}
              placeholder="Primary goal…"
              className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
            />
            <div className="flex justify-end gap-2">
              <button
                onClick={() => setNewWsModal(false)}
                className="rounded-lg border border-[var(--border-hairline)] px-3 py-1.5 text-xs"
              >
                Cancel
              </button>
              <button
                onClick={() => void handleCreateWorkstream()}
                className="rounded-lg bg-indigo-600 px-3.5 py-1.5 text-xs font-medium text-white"
              >
                Create
              </button>
            </div>
          </div>
        </div>
      )}
      {(() => {
        const activeDetail = detail && detail.slug === selectedSlug ? detail : null;
        const activeTodo = activeDetail
          ? (todos.find((item) => item.id === modalTodo?.id) ?? null)
          : null;
        const handlers = activeTodo ? (todoHandlersById.get(activeTodo.id) ?? []) : [];
        const unassigned = activeTodo
          ? resolveTodoUnassignedInfo(activeTodo.status, handlers.length, {
              hasChildren: hasSubWorkstreams,
            })
          : null;
        return (
          <TodoDetailModal
            todo={activeTodo}
            mode={modalTodo?.mode}
            handlers={handlers}
            unassignedLabel={unassigned?.label}
            unassignedTitle={unassigned?.title}
            onModeChange={(nextMode) =>
              setModalTodo({ id: modalTodo!.id, mode: nextMode })
            }
            onClose={() => setModalTodo(null)}
            onSave={(item, payload) => handleSaveEditTodo(activeDetail!.slug, item, payload)}
            onConflictReload={() => loadDetail(activeDetail!.slug)}
            onOpenWorkstream={(slug) => {
              selectWorkstream(slug);
              setTab('overview');
            }}
          />
        );
      })()}
    </div>
  );
}
