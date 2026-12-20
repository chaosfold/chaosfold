import { CLI_BIN, DREAM_CMD } from '../branding';
import { useEffect, useRef, useState } from 'react';
import {
  Activity,
  Archive,
  ArrowUpRight,
  Check,
  CheckCircle2,
  FlaskConical,
  Inbox,
  MessageSquareText,
  Moon,
  RefreshCw,
  Search,
  ShieldAlert,
  Sparkles,
  Trash2,
  Wand2,
  X,
  XCircle,
} from 'lucide-react';
import { api, formatShortDate } from '../lib/api';
import { MarkdownView } from './MarkdownView';
import type {
  CrossEntityHit,
  DreamStatusResponse,
  EvalCaseRecord,
  EvalLatestRun,
  EvalSuiteRunReport,
  LearningRecord,
  RecallTraceRecord,
  ReflectionProposal,
  TranscriptPurgeResult,
  TranscriptSessionSummary,
  TranscriptTurn,
} from '../types';

interface InboxEvalsViewProps {
  refreshTick: number;
  onOpenMemory: (key: string) => void;
}

export function InboxEvalsView({ refreshTick, onOpenMemory }: InboxEvalsViewProps) {
  const [subTab, setSubTab] = useState<'learnings' | 'reflections' | 'conversations' | 'evals' | 'traces'>('learnings');

  // Learnings state
  const [learnings, setLearnings] = useState<LearningRecord[]>([]);
  const [learningsTotal, setLearningsTotal] = useState(0);
  const [statusCounts, setStatusCounts] = useState<Record<string, number>>({});
  const [lQuery, setLQuery] = useState('');
  const [lStatus, setLStatus] = useState('all');
  const [lPage, setLPage] = useState(0);
  const [expandedLearning, setExpandedLearning] = useState<string | null>(null);
  const [selectedLearningIds, setSelectedLearningIds] = useState<string[]>([]);
  const [archivingBatch, setArchivingBatch] = useState(false);

  // Promote modal state
  const [promoteItem, setPromoteItem] = useState<LearningRecord | null>(null);
  const [promoteKey, setPromoteKey] = useState('');
  const [promoteTitle, setPromoteTitle] = useState('');
  const [promoteDesc, setPromoteDesc] = useState('');
  const [promoteBody, setPromoteBody] = useState('');
  const [promoting, setPromoting] = useState(false);

  // Evals state
  const [evals, setEvals] = useState<EvalCaseRecord[]>([]);
  const [evalsTotal, setEvalsTotal] = useState(0);
  const [evalRunsByCase, setEvalRunsByCase] = useState<Record<string, EvalLatestRun>>({});
  const [runningEvals, setRunningEvals] = useState(false);
  const [evalRunBanner, setEvalRunBanner] = useState<EvalSuiteRunReport | null>(null);
  const [newEvalOpen, setNewEvalOpen] = useState(false);
  const [newEvalId, setNewEvalId] = useState('');
  const [newEvalQuestion, setNewEvalQuestion] = useState('');
  const [newEvalAnswer, setNewEvalAnswer] = useState('');
  const [newEvalRequired, setNewEvalRequired] = useState('');
  const [newEvalForbidden, setNewEvalForbidden] = useState('');
  const [newEvalSources, setNewEvalSources] = useState('');
  const [eQuery, setEQuery] = useState('');
  const [eStatus, setEStatus] = useState('all');
  const [ePage, setEPage] = useState(0);
  const [selectedEval, setSelectedEval] = useState<EvalCaseRecord | null>(null);

  // Traces state
  const [traces, setTraces] = useState<RecallTraceRecord[]>([]);

  // Reflection proposals & Dreaming state
  const [proposals, setProposals] = useState<ReflectionProposal[]>([]);
  const [pStatus, setPStatus] = useState<'pending' | 'applied' | 'rejected' | 'all'>('pending');
  const [scanning, setScanning] = useState(false);
  const [scanMsg, setScanMsg] = useState<string | null>(null);
  const [busyProposalId, setBusyProposalId] = useState<string | null>(null);
  const [dreamStatus, setDreamStatus] = useState<DreamStatusResponse | null>(null);
  const [abortingLease, setAbortingLease] = useState(false);

  // Cold Conversation Archive state
  const [transcriptSessions, setTranscriptSessions] = useState<TranscriptSessionSummary[]>([]);
  const [transcriptTotal, setTranscriptTotal] = useState(0);
  const [tHost, setTHost] = useState('all');
  const [tUndreamedOnly, setTUndreamedOnly] = useState(false);
  const [selectedSession, setSelectedSession] = useState<TranscriptSessionSummary | null>(null);
  const [sessionTurns, setSessionTurns] = useState<TranscriptTurn[]>([]);
  const [highlightTurnIdx, setHighlightTurnIdx] = useState<number | null>(null);
  const [tSearchQuery, setTSearchQuery] = useState('');
  const [tSearchHits, setTSearchHits] = useState<CrossEntityHit[]>([]);
  const [purgingSession, setPurgingSession] = useState(false);
  const [purgeNotice, setPurgeNotice] = useState<TranscriptPurgeResult | null>(null);
  const learningsSeqRef = useRef(0);
  const evalsSeqRef = useRef(0);
  const reflectionsSeqRef = useRef(0);
  const transcriptsSeqRef = useRef(0);
  const sessionSeqRef = useRef(0);

  const loadLearnings = async () => {
    const seq = ++learningsSeqRef.current;
    const res = await api.listLearnings({
      q: lQuery,
      status: lStatus,
      limit: 30,
      offset: lPage * 30,
    });
    if (learningsSeqRef.current !== seq) return;
    setLearnings(res.learnings);
    setLearningsTotal(res.total);
    setStatusCounts(res.status_counts);
  };

  const loadEvals = async () => {
    const seq = ++evalsSeqRef.current;
    const res = await api.listEvals({
      q: eQuery,
      status: eStatus,
      limit: 30,
      offset: ePage * 30,
    });
    if (evalsSeqRef.current !== seq) return;
    setEvals(res.eval_cases);
    setEvalsTotal(res.total);
    const byCase: Record<string, EvalLatestRun> = {};
    for (const r of res.latest_runs ?? []) {
      byCase[r.case_id] = r;
    }
    setEvalRunsByCase(byCase);
    if (!selectedEval && res.eval_cases.length > 0) {
      setSelectedEval(res.eval_cases[0]);
    }
  };

  const handleRunEvals = async (caseIds?: string[]) => {
    setRunningEvals(true);
    try {
      const report = await api.runEvals(
        caseIds ? { case_ids: caseIds } : { full_suite: true }
      );
      setEvalRunBanner(report);
      await loadEvals();
    } finally {
      setRunningEvals(false);
    }
  };

  const handleCreateEval = async () => {
    if (!newEvalId.trim() || !newEvalQuestion.trim()) return;
    const splitCsv = (s: string) =>
      s
        .split('\n')
        .map((x) => x.trim())
        .filter(Boolean);
    const res = await api.recordEval({
      case_id: newEvalId.trim(),
      question: newEvalQuestion.trim(),
      answer: newEvalAnswer.trim(),
      required_facts: splitCsv(newEvalRequired),
      forbidden_facts: splitCsv(newEvalForbidden),
      source_memory_ids: splitCsv(newEvalSources),
      tags: ['ui'],
    });
    setNewEvalOpen(false);
    setNewEvalId('');
    setNewEvalQuestion('');
    setNewEvalAnswer('');
    setNewEvalRequired('');
    setNewEvalForbidden('');
    setNewEvalSources('');
    setSelectedEval(res.eval_case);
    await loadEvals();
  };

  const loadTraces = async () => {
    const res = await api.traces(50);
    setTraces(res.traces);
  };

  const loadReflections = async () => {
    const seq = ++reflectionsSeqRef.current;
    const [res, ds] = await Promise.all([api.listReflections(pStatus, 100), api.dreamStatus()]);
    if (reflectionsSeqRef.current !== seq) return;
    setProposals(res.proposals);
    setDreamStatus(ds);
  };

  const loadTranscripts = async () => {
    const seq = ++transcriptsSeqRef.current;
    const res = await api.listTranscripts({
      host: tHost,
      undreamed_only: tUndreamedOnly,
      limit: 50,
    });
    if (transcriptsSeqRef.current !== seq) return;
    setTranscriptSessions(res.sessions);
    setTranscriptTotal(res.total);
    if (!selectedSession && res.sessions.length > 0) {
      await openTranscriptSession(res.sessions[0].session_id, null);
    }
  };

  const openTranscriptSession = async (sessionId: string, targetTurn: number | null) => {
    const seq = ++sessionSeqRef.current;
    const fromTurn = targetTurn !== null ? Math.max(0, targetTurn - 5) : 0;
    const detail = await api.getTranscriptSession(sessionId, fromTurn, 60);
    if (sessionSeqRef.current !== seq) return;
    setSelectedSession(detail.session);
    setSessionTurns(detail.turns);
    setHighlightTurnIdx(targetTurn);
  };

  const handleOpenTurnRef = async (turnRef: string) => {
    const hashIdx = turnRef.lastIndexOf('#');
    const sessionId = hashIdx >= 0 ? turnRef.slice(0, hashIdx) : turnRef;
    const turnNum = hashIdx >= 0 ? Number.parseInt(turnRef.slice(hashIdx + 1), 10) : null;
    const targetTurn = turnNum !== null && !Number.isNaN(turnNum) ? turnNum : null;
    setSubTab('conversations');
    await openTranscriptSession(sessionId, targetTurn);
  };

  const handleSearchTranscripts = async () => {
    const q = tSearchQuery.trim();
    if (!q) {
      setTSearchHits([]);
      return;
    }
    const res = await api.searchTranscripts(q, undefined, 20);
    setTSearchHits(res.hits);
  };

  const handlePurgeSession = async (sessionId: string) => {
    setPurgingSession(true);
    try {
      const res = await api.purgeTranscript(sessionId);
      setPurgeNotice(res);
      setSelectedSession(null);
      setSessionTurns([]);
      await loadTranscripts();
    } finally {
      setPurgingSession(false);
    }
  };

  const handleAbortDreamLease = async (runId: string) => {
    setAbortingLease(true);
    try {
      await api.abortDream(runId);
      await loadReflections();
    } finally {
      setAbortingLease(false);
    }
  };

  const handleRunScan = async () => {
    setScanning(true);
    setScanMsg(null);
    try {
      const res = await api.scanReflections();
      setScanMsg(
        res.created_count > 0
          ? `Generated ${res.created_count} structured reflection proposal(s) from missed traces, inbox learnings & stale roots.`
          : 'Scan complete — no new proposals needed right now.'
      );
      setPStatus('pending');
      await loadReflections();
    } finally {
      setScanning(false);
    }
  };

  const handleApplyProposal = async (id: string) => {
    setBusyProposalId(id);
    try {
      await api.applyReflection(id);
      await loadReflections();
    } finally {
      setBusyProposalId(null);
    }
  };

  const handleRejectProposal = async (id: string, archiveSources = false) => {
    setBusyProposalId(id);
    try {
      await api.rejectReflection(id, archiveSources);
      await loadReflections();
    } finally {
      setBusyProposalId(null);
    }
  };

  useEffect(() => {
    if (subTab === 'learnings') void loadLearnings();
    if (subTab === 'reflections') void loadReflections();
    if (subTab === 'conversations') void loadTranscripts();
    if (subTab === 'evals') void loadEvals();
    if (subTab === 'traces') void loadTraces();
  }, [subTab, lQuery, lStatus, lPage, eQuery, eStatus, ePage, pStatus, tHost, tUndreamedOnly, refreshTick]);

  const openPromote = (item: LearningRecord) => {
    setPromoteItem(item);
    setPromoteKey(item.suggested_targets[0] || item.pattern_key || `workspace.${item.source_slug || 'promoted'}`);
    setPromoteTitle(item.summary.slice(0, 90) || item.external_dl_id || 'Promoted Learning');
    setPromoteDesc(item.summary || item.why_reusable);
    setPromoteBody(
      [
        item.summary ? `## Summary\n${item.summary}` : '',
        item.details ? `## Details\n${item.details}` : '',
        item.why_reusable ? `## Why Reusable\n${item.why_reusable}` : '',
      ]
        .filter(Boolean)
        .join('\n\n')
    );
  };

  const handlePromote = async () => {
    if (!promoteItem || !promoteKey.trim()) return;
    setPromoting(true);
    try {
      await api.upsertMemory(promoteKey.trim(), {
        title: promoteTitle.trim(),
        description: promoteDesc.trim(),
        body: promoteBody.trim(),
        source_learning_ids: [promoteItem.external_dl_id || promoteItem.id],
      });
      await api.updateLearningStatus(promoteItem.id, 'promoted', [promoteKey.trim()]);
      setPromoteItem(null);
      await loadLearnings();
    } finally {
      setPromoting(false);
    }
  };

  const handleSetLearningStatus = async (item: LearningRecord, status: string) => {
    await api.updateLearningStatus(item.id, status, item.promoted_memory_ids);
    setSelectedLearningIds((prev) => prev.filter((id) => id !== item.id));
    await loadLearnings();
  };

  const archivableOnPage = learnings.filter((l) => l.status !== 'archived');
  const allPageSelected =
    archivableOnPage.length > 0 &&
    archivableOnPage.every((l) => selectedLearningIds.includes(l.id));

  const toggleLearningSelection = (id: string) => {
    setSelectedLearningIds((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]
    );
  };

  const toggleSelectPageLearnings = () => {
    setSelectedLearningIds(allPageSelected ? [] : archivableOnPage.map((l) => l.id));
  };

  const handleBatchArchiveSelected = async () => {
    setArchivingBatch(true);
    try {
      await api.archiveLearningsBatch({ ids: selectedLearningIds });
      setSelectedLearningIds([]);
      await loadLearnings();
    } finally {
      setArchivingBatch(false);
    }
  };

  const totalLearningsAll = Object.values(statusCounts).reduce((a, b) => a + b, 0);

  return (
    <div className="flex h-full flex-col overflow-hidden">
      {/* Header */}
      <div className="flex flex-wrap items-center justify-between gap-2.5 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3.5 py-2.5 sm:gap-3 sm:px-5 sm:py-3">
        <div className="min-w-0">
          <h1 className="text-base font-bold tracking-tight">Learning Inbox, Behavior Evals & Traces</h1>
          <p className="text-xs text-[var(--ink-secondary)]">
            Append-only raw learnings (isolated from default recall), regression eval gates, and recall trace audits
          </p>
        </div>
        <div className="no-scrollbar flex max-w-full items-center gap-1 overflow-x-auto rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-1 text-xs">
          <button
            onClick={() => setSubTab('learnings')}
            className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium sm:px-3 ${
              subTab === 'learnings' ? 'bg-indigo-600 text-white' : 'text-[var(--ink-secondary)]'
            }`}
          >
            <Inbox className="h-3.5 w-3.5 shrink-0" /> Learning Inbox ({totalLearningsAll || learningsTotal})
          </button>
          <button
            onClick={() => setSubTab('reflections')}
            className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium sm:px-3 ${
              subTab === 'reflections' ? 'bg-indigo-600 text-white' : 'text-[var(--ink-secondary)]'
            }`}
          >
            <Wand2 className="h-3.5 w-3.5 shrink-0" /> Reflections ({proposals.length})
          </button>
          <button
            onClick={() => setSubTab('conversations')}
            className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium sm:px-3 ${
              subTab === 'conversations' ? 'bg-indigo-600 text-white' : 'text-[var(--ink-secondary)]'
            }`}
          >
            <MessageSquareText className="h-3.5 w-3.5 shrink-0" /> Cold Archive ({transcriptTotal})
          </button>
          <button
            onClick={() => setSubTab('evals')}
            className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium sm:px-3 ${
              subTab === 'evals' ? 'bg-indigo-600 text-white' : 'text-[var(--ink-secondary)]'
            }`}
          >
            <FlaskConical className="h-3.5 w-3.5 shrink-0" /> Behavior Evals ({evalsTotal || 750})
          </button>
          <button
            onClick={() => setSubTab('traces')}
            className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1 font-medium sm:px-3 ${
              subTab === 'traces' ? 'bg-indigo-600 text-white' : 'text-[var(--ink-secondary)]'
            }`}
          >
            <Activity className="h-3.5 w-3.5 shrink-0" /> Recall Traces ({traces.length})
          </button>
        </div>
      </div>

      {/* LEARNING INBOX */}
      {subTab === 'learnings' && (
        <div className="flex-1 overflow-y-auto p-6">
          <div className="mx-auto max-w-6xl space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-3.5">
              <div className="relative flex-1 min-w-[220px]">
                <Search className="pointer-events-none absolute left-3 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
                <input
                  value={lQuery}
                  onChange={(e) => {
                    setLQuery(e.target.value);
                    setLPage(0);
                  }}
                  placeholder="Search daily learnings by summary, ID, slug, or pattern_key…"
                  className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-3 text-xs"
                />
              </div>
              <div className="flex flex-wrap gap-1 text-[11px]">
                {['all', 'inbox', 'new', 'curated', 'promoted', 'archived'].map((st) => (
                  <button
                    key={st}
                    onClick={() => {
                      setLStatus(st);
                      setLPage(0);
                    }}
                    className={`rounded-full px-2.5 py-1 capitalize ${
                      lStatus === st
                        ? 'bg-[var(--ink-primary)] text-[var(--bg-surface)] font-medium'
                        : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]'
                    }`}
                  >
                    {st} {st === 'all' ? `(${totalLearningsAll})` : statusCounts[st] ? `(${statusCounts[st]})` : ''}
                  </button>
                ))}
              </div>
              {archivableOnPage.length > 0 && (
                <div className="flex w-full flex-wrap items-center justify-between gap-2 border-t border-[var(--border-hairline)]/60 pt-2 text-[11px]">
                  <button
                    type="button"
                    onClick={toggleSelectPageLearnings}
                    className="rounded-lg border border-[var(--border-hairline)] px-2.5 py-1 font-medium text-[var(--ink-secondary)] hover:bg-[var(--bg-subtle)]"
                  >
                    {allPageSelected ? 'Clear selection' : `Select page (${archivableOnPage.length})`}
                  </button>
                  {selectedLearningIds.length > 0 && (
                    <button
                      type="button"
                      disabled={archivingBatch}
                      onClick={() => void handleBatchArchiveSelected()}
                      className="inline-flex items-center gap-1 rounded-lg bg-amber-600 px-3 py-1 font-semibold text-white hover:bg-amber-500 disabled:opacity-50"
                    >
                      <Archive className="h-3 w-3" />
                      {archivingBatch
                        ? 'Archiving…'
                        : `Archive Selected (${selectedLearningIds.length})`}
                    </button>
                  )}
                </div>
              )}
            </div>

            <div className="space-y-2.5">
              {learnings.map((l) => {
                const isOpen = expandedLearning === l.id;
                return (
                  <div
                    key={l.id}
                    className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 text-xs"
                  >
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div className="flex flex-wrap items-center gap-1.5">
                        {l.status !== 'archived' && (
                          <input
                            type="checkbox"
                            aria-label={`Select ${l.external_dl_id || l.id}`}
                            checked={selectedLearningIds.includes(l.id)}
                            onChange={() => toggleLearningSelection(l.id)}
                            className="h-3.5 w-3.5 rounded border-[var(--border-hairline)] accent-indigo-600"
                          />
                        )}
                        <span className="font-mono-code rounded bg-[var(--bg-subtle)] px-2 py-0.5 text-[11px] text-[var(--ink-secondary)]">
                          {l.external_dl_id || l.id}
                        </span>
                        <span className="rounded-full bg-amber-500/15 px-2 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
                          {l.learning_type}
                        </span>
                        <span
                          className={`rounded-full px-2 py-0.5 text-[10px] font-medium ${
                            l.status === 'promoted' || l.status === 'curated'
                              ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                              : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]'
                          }`}
                        >
                          {l.status}
                        </span>
                        {l.source_slug && (
                          <span className="font-mono-code text-[11px] text-[var(--ink-muted)]">
                            @{l.source_slug}
                          </span>
                        )}
                      </div>
                      <span className="text-[11px] text-[var(--ink-muted)]">
                        {formatShortDate(l.timestamp)}
                      </span>
                    </div>

                    <p className="mt-2 text-sm font-medium leading-snug">
                      {l.summary || l.external_dl_id}
                    </p>

                    {isOpen && (
                      <div className="mt-3 space-y-2 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70 p-3 text-xs leading-relaxed">
                        {l.details && (
                          <div>
                            <div className="text-[10px] font-semibold uppercase text-[var(--ink-muted)]">Details</div>
                            <p className="mt-0.5 whitespace-pre-wrap">{l.details}</p>
                          </div>
                        )}
                        {l.why_reusable && (
                          <div>
                            <div className="text-[10px] font-semibold uppercase text-[var(--ink-muted)]">Why Reusable</div>
                            <p className="mt-0.5">{l.why_reusable}</p>
                          </div>
                        )}
                        {l.related_files.length > 0 && (
                          <div className="flex flex-wrap gap-1 pt-1">
                            {l.related_files.map((f) => (
                              <span
                                key={f}
                                className="font-mono-code rounded bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px] border border-[var(--border-hairline)]"
                              >
                                {f}
                              </span>
                            ))}
                          </div>
                        )}
                      </div>
                    )}

                    <div className="mt-3 flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-[var(--border-hairline)]/60">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <button
                          onClick={() => setExpandedLearning(isOpen ? null : l.id)}
                          className="text-[11px] font-medium text-indigo-600 hover:underline dark:text-indigo-400"
                        >
                          {isOpen ? 'Hide details' : 'Show details'}
                        </button>
                        {l.suggested_targets.map((t) => (
                          <button
                            key={t}
                            onClick={() => onOpenMemory(t)}
                            className="font-mono-code inline-flex items-center gap-0.5 rounded bg-indigo-500/10 px-1.5 py-0.5 text-[10px] text-indigo-700 hover:bg-indigo-500/20 dark:text-indigo-300"
                          >
                            {t} <ArrowUpRight className="h-2.5 w-2.5" />
                          </button>
                        ))}
                      </div>
                      <div className="flex items-center gap-1.5">
                        <button
                          onClick={() => openPromote(l)}
                          className="inline-flex items-center gap-1 rounded-lg bg-indigo-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-indigo-500"
                        >
                          <Sparkles className="h-3 w-3" /> Promote to Memory
                        </button>
                        {l.status !== 'curated' && (
                          <button
                            onClick={() => void handleSetLearningStatus(l, 'curated')}
                            className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] px-2 py-1 text-[11px] hover:bg-[var(--bg-subtle)]"
                          >
                            <Check className="h-3 w-3" /> Curated
                          </button>
                        )}
                        {l.status !== 'archived' && (
                          <button
                            onClick={() => void handleSetLearningStatus(l, 'archived')}
                            className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] px-2 py-1 text-[11px] text-[var(--ink-muted)] hover:bg-[var(--bg-subtle)]"
                          >
                            <Archive className="h-3 w-3" />
                          </button>
                        )}
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>

            {/* Pagination */}
            <div className="flex items-center justify-between text-xs text-[var(--ink-muted)]">
              <span>
                Showing {lPage * 30 + 1}–{Math.min((lPage + 1) * 30, learningsTotal)} of {learningsTotal}
              </span>
              <div className="flex gap-2">
                <button
                  disabled={lPage === 0}
                  onClick={() => setLPage((p) => Math.max(0, p - 1))}
                  className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1 disabled:opacity-40"
                >
                  Previous
                </button>
                <button
                  disabled={(lPage + 1) * 30 >= learningsTotal}
                  onClick={() => setLPage((p) => p + 1)}
                  className="rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1 disabled:opacity-40"
                >
                  Next
                </button>
              </div>
            </div>
          </div>
        </div>
      )}

      {/* BEHAVIOR EVALS (750 REAL CASES) */}
      {subTab === 'evals' && (
        <div className="flex flex-1 flex-col overflow-y-auto md:flex-row md:overflow-hidden">
          <div className="flex max-h-64 w-full shrink-0 flex-col border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] md:max-h-none md:w-96 md:border-b-0 md:border-r">
            <div className="space-y-2 border-b border-[var(--border-hairline)] p-3">
              <div className="relative">
                <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
                <input
                  value={eQuery}
                  onChange={(e) => {
                    setEQuery(e.target.value);
                    setEPage(0);
                  }}
                  placeholder={`Search ${evalsTotal} behavior eval cases…`}
                  className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs"
                />
              </div>
              <div className="flex items-center justify-between text-[11px] text-[var(--ink-muted)]">
                <select
                  value={eStatus}
                  onChange={(e) => {
                    setEStatus(e.target.value);
                    setEPage(0);
                  }}
                  className="rounded border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5"
                >
                  <option value="all">All statuses</option>
                  <option value="active">active</option>
                  <option value="draft">draft</option>
                </select>
                <div className="flex items-center gap-1">
                  <button
                    disabled={runningEvals}
                    onClick={() => void handleRunEvals()}
                    className="rounded bg-indigo-600 px-2 py-0.5 text-[11px] font-medium text-white hover:bg-indigo-500 disabled:opacity-50"
                  >
                    {runningEvals ? 'Running…' : 'Run All'}
                  </button>
                  <button
                    onClick={() => setNewEvalOpen((v) => !v)}
                    className="rounded border border-[var(--border-hairline)] px-2 py-0.5 text-[11px] hover:border-indigo-400"
                  >
                    + New
                  </button>
                  <button
                    disabled={ePage === 0}
                    onClick={() => setEPage((p) => Math.max(0, p - 1))}
                    className="rounded border border-[var(--border-hairline)] px-1.5 py-0.5 disabled:opacity-40"
                  >
                    Prev
                  </button>
                  <button
                    disabled={(ePage + 1) * 30 >= evalsTotal}
                    onClick={() => setEPage((p) => p + 1)}
                    className="rounded border border-[var(--border-hairline)] px-1.5 py-0.5 disabled:opacity-40"
                  >
                    Next
                  </button>
                </div>
              </div>
              {evalRunBanner && (
                <div className="rounded-lg border border-indigo-500/30 bg-indigo-500/10 px-2.5 py-1.5 text-[11px]">
                  Last run: <strong>{evalRunBanner.passed} pass</strong> · {evalRunBanner.warned} warn ·{' '}
                  {evalRunBanner.failed} fail ({evalRunBanner.total} total)
                </div>
              )}
              {newEvalOpen && (
                <div className="space-y-1.5 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2.5 text-xs">
                  <input
                    value={newEvalId}
                    onChange={(e) => setNewEvalId(e.target.value)}
                    placeholder="case_id (e.g. eval.api.pagination)"
                    className="w-full rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
                  />
                  <input
                    value={newEvalQuestion}
                    onChange={(e) => setNewEvalQuestion(e.target.value)}
                    placeholder="Question to verify…"
                    className="w-full rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
                  />
                  <input
                    value={newEvalAnswer}
                    onChange={(e) => setNewEvalAnswer(e.target.value)}
                    placeholder="Reference answer"
                    className="w-full rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
                  />
                  <textarea
                    rows={2}
                    value={newEvalRequired}
                    onChange={(e) => setNewEvalRequired(e.target.value)}
                    placeholder="Required facts (one per line)"
                    className="w-full rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
                  />
                  <textarea
                    rows={2}
                    value={newEvalForbidden}
                    onChange={(e) => setNewEvalForbidden(e.target.value)}
                    placeholder="Forbidden claims (one per line)"
                    className="w-full rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
                  />
                  <input
                    value={newEvalSources}
                    onChange={(e) => setNewEvalSources(e.target.value)}
                    placeholder="Source memory keys (one per line)"
                    className="w-full rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-1 text-xs"
                  />
                  <button
                    onClick={() => void handleCreateEval()}
                    className="w-full rounded-lg bg-indigo-600 py-1 text-xs font-medium text-white hover:bg-indigo-500"
                  >
                    Save Eval Case
                  </button>
                </div>
              )}
            </div>
            <div className="flex-1 space-y-1 overflow-y-auto p-2">
              {evals.map((ev) => {
                const lastRun = evalRunsByCase[ev.case_id];
                return (
                  <button
                    key={ev.id}
                    onClick={() => setSelectedEval(ev)}
                    className={`w-full rounded-xl p-2.5 text-left text-xs transition ${
                      selectedEval?.id === ev.id
                        ? 'bg-indigo-500/12 border border-indigo-500/35'
                        : 'hover:bg-[var(--bg-canvas)]'
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="font-mono-code truncate text-[10px] text-[var(--ink-muted)]">
                        {ev.case_id}
                      </span>
                      <div className="flex items-center gap-1">
                        {lastRun && (
                          <span
                            className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${
                              lastRun.verdict === 'pass'
                                ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                                : lastRun.verdict === 'warn'
                                  ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                                  : 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
                            }`}
                          >
                            {lastRun.verdict}
                          </span>
                        )}
                        <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--ink-secondary)]">
                          {ev.status}
                        </span>
                      </div>
                    </div>
                    <div className="mt-1 line-clamp-2 font-medium leading-snug">
                      {ev.question || ev.description}
                    </div>
                  </button>
                );
              })}
            </div>
          </div>

          <div className="flex-1 overflow-y-auto p-6">
            {selectedEval ? (
              (() => {
                const ans = selectedEval.current_answer || {};
                const reqFacts = Array.isArray(ans.required_facts) ? (ans.required_facts as string[]) : [];
                const forbFacts = Array.isArray(ans.forbidden_facts) ? (ans.forbidden_facts as string[]) : [];
                const refAnswer =
                  typeof ans.reference_answer === 'string'
                    ? ans.reference_answer
                    : typeof ans.answer === 'string'
                      ? ans.answer
                      : '';
                const evi = selectedEval.evidence || {};
                const srcMems = Array.isArray(evi.source_memory_ids)
                  ? (evi.source_memory_ids as string[])
                  : [];
                const activeRun = evalRunsByCase[selectedEval.case_id];

                return (
                  <div className="mx-auto max-w-3xl space-y-4">
                    <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5">
                      <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="font-mono-code rounded bg-[var(--bg-subtle)] px-2 py-0.5">
                            {selectedEval.case_id}
                          </span>
                          <span className="rounded-full bg-emerald-500/15 px-2 py-0.5 font-medium text-emerald-700 dark:text-emerald-300">
                            {selectedEval.status}
                          </span>
                          {selectedEval.tags.map((t) => (
                            <span key={t} className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[11px]">
                              #{t}
                            </span>
                          ))}
                        </div>
                        <button
                          disabled={runningEvals}
                          onClick={() => void handleRunEvals([selectedEval.case_id])}
                          className="rounded-lg bg-indigo-600 px-3 py-1 text-xs font-medium text-white hover:bg-indigo-500 disabled:opacity-50"
                        >
                          Run Case
                        </button>
                      </div>
                      {activeRun && (
                        <div className="mt-3 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-2 text-xs">
                          <span className="font-semibold">Latest Verdict: {activeRun.verdict.toUpperCase()}</span>
                          <span className="ml-2 text-[var(--ink-muted)]">
                            ({formatShortDate(activeRun.ran_at)})
                          </span>
                        </div>
                      )}
                      <h2 className="mt-3 text-base font-bold leading-snug">
                        {selectedEval.question}
                      </h2>
                      {refAnswer && (
                        <div className="mt-4 rounded-xl border border-indigo-500/20 bg-indigo-500/[0.05] p-3.5 text-sm leading-relaxed">
                          <div className="text-[10px] font-semibold uppercase tracking-wider text-indigo-600 dark:text-indigo-400">
                            Active Reference Answer
                          </div>
                          <p className="mt-1 whitespace-pre-wrap">{refAnswer}</p>
                        </div>
                      )}
                    </div>

                    {reqFacts.length > 0 && (
                      <div className="rounded-2xl border border-emerald-500/30 bg-emerald-500/[0.06] p-4">
                        <div className="text-xs font-semibold text-emerald-700 dark:text-emerald-300">
                          Required Facts ({reqFacts.length})
                        </div>
                        <ul className="mt-2 space-y-1.5 text-xs">
                          {reqFacts.map((f, i) => (
                            <li key={i} className="flex items-start gap-2">
                              <CheckCircle2 className="mt-0.5 h-3.5 w-3.5 shrink-0 text-emerald-600" />
                              <span>{f}</span>
                            </li>
                          ))}
                        </ul>
                      </div>
                    )}

                    {forbFacts.length > 0 && (
                      <div className="rounded-2xl border border-rose-500/30 bg-rose-500/[0.06] p-4">
                        <div className="text-xs font-semibold text-rose-700 dark:text-rose-300">
                          Forbidden Stale / Wrong Claims ({forbFacts.length})
                        </div>
                        <ul className="mt-2 space-y-1.5 text-xs">
                          {forbFacts.map((f, i) => (
                            <li key={i} className="flex items-start gap-2">
                              <XCircle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-rose-500" />
                              <span>{f}</span>
                            </li>
                          ))}
                        </ul>
                      </div>
                    )}

                    {srcMems.length > 0 && (
                      <div className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
                        <div className="text-xs font-semibold text-[var(--ink-secondary)]">
                          Provenance Source Memories
                        </div>
                        <div className="mt-2 flex flex-wrap gap-1.5">
                          {srcMems.map((m) => (
                            <button
                              key={m}
                              onClick={() => onOpenMemory(m)}
                              className="font-mono-code inline-flex items-center gap-1 rounded-md border border-indigo-500/30 bg-indigo-500/10 px-2.5 py-1 text-xs text-indigo-700 hover:bg-indigo-500/20 dark:text-indigo-300"
                            >
                              {m} <ArrowUpRight className="h-3 w-3" />
                            </button>
                          ))}
                        </div>
                      </div>
                    )}
                  </div>
                );
              })()
            ) : (
              <div className="flex h-full items-center justify-center text-sm text-[var(--ink-muted)]">
                Select an eval case on the left.
              </div>
            )}
          </div>
        </div>
      )}

      {/* REFLECTION PROPOSALS */}
      {subTab === 'reflections' && (
        <div className="flex-1 overflow-y-auto p-6">
          <div className="mx-auto max-w-5xl space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4">
              <div>
                <h2 className="text-sm font-semibold">Structured Memory Reflection Queue</h2>
                <p className="mt-0.5 text-xs text-[var(--ink-secondary)]">
                  Zero-token CPU scanner compiles missed recall traces, unpromoted learnings, and stale init roots into atomic graph patches.
                </p>
              </div>
              <div className="flex items-center gap-2">
                <div className="flex gap-1 text-[11px]">
                  {(['pending', 'applied', 'rejected', 'all'] as const).map((st) => (
                    <button
                      key={st}
                      onClick={() => setPStatus(st)}
                      className={`rounded-full px-2.5 py-1 capitalize ${
                        pStatus === st
                          ? 'bg-[var(--ink-primary)] text-[var(--bg-surface)] font-medium'
                          : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]'
                      }`}
                    >
                      {st}
                    </button>
                  ))}
                </div>
                <button
                  disabled={scanning}
                  onClick={() => void handleRunScan()}
                  className="inline-flex items-center gap-1.5 rounded-xl bg-indigo-600 px-3.5 py-1.5 text-xs font-semibold text-white hover:bg-indigo-500 disabled:opacity-50"
                >
                  <RefreshCw className={`h-3.5 w-3.5 ${scanning ? 'animate-spin' : ''}`} />
                  {scanning ? 'Scanning…' : 'Run Reflection Scan'}
                </button>
              </div>
            </div>

            {scanMsg && (
              <div className="rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-4 py-2.5 text-xs text-emerald-800 dark:text-emerald-200">
                {scanMsg}
              </div>
            )}

            {/* Dreaming Status & Runs Strip */}
            {dreamStatus && (
              <div className="rounded-2xl border border-indigo-500/25 bg-indigo-500/[0.04] p-4 text-xs space-y-2.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex flex-wrap items-center gap-2">
                    <Moon className="h-4 w-4 text-indigo-600 dark:text-indigo-400" />
                    <span className="font-semibold text-sm">Dreaming Backlog (Mode 0/1)</span>
                    <span
                      className={`rounded-full px-2 py-0.5 text-[10px] font-semibold ${
                        dreamStatus.active_lease
                          ? 'bg-sky-500/15 text-sky-700 dark:text-sky-300'
                          : dreamStatus.recommended
                            ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                            : 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                      }`}
                    >
                      {dreamStatus.active_lease
                        ? 'Active Lease'
                        : dreamStatus.recommended
                          ? 'Dream Recommended'
                          : 'Caught Up'}
                    </span>
                  </div>
                  {dreamStatus.active_lease && (
                    <button
                      disabled={abortingLease}
                      onClick={() => void handleAbortDreamLease(dreamStatus.active_lease!.run_id)}
                      className="rounded-lg border border-rose-500/35 px-2.5 py-1 text-[11px] font-medium text-rose-600 hover:bg-rose-500/10 disabled:opacity-50"
                    >
                      {abortingLease ? 'Aborting…' : 'Abort Active Lease'}
                    </button>
                  )}
                </div>
                <div className="flex flex-wrap items-center gap-3 text-[var(--ink-secondary)]">
                  <span>
                    <strong>{dreamStatus.undreamed_sessions}</strong> undreamed sessions
                  </span>
                  <span>
                    <strong>{dreamStatus.undreamed_turns}</strong> undreamed turns
                  </span>
                  <span>
                    <strong>{dreamStatus.undreamed_signal_turns}</strong> high-signal turns
                  </span>
                  <span className="text-[var(--ink-muted)]">· {dreamStatus.recommendation_reason}</span>
                </div>
                <div className="text-[11px] text-[var(--ink-muted)]">
                  Run <code className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5">{DREAM_CMD}</code> in Antigravity, Codex, Claude Code, or Cursor to consolidate with your host agent (zero extra LLM API key).
                </div>
                {dreamStatus.recent_runs.length > 0 && (
                  <div className="flex flex-wrap gap-1.5 pt-1">
                    {dreamStatus.recent_runs.slice(0, 5).map((r) => (
                      <span
                        key={r.run_id}
                        className="font-mono-code rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 py-0.5 text-[10px]"
                      >
                        {r.run_id.slice(0, 12)} · {r.executor} · {r.status} · +{r.proposals_created}
                      </span>
                    ))}
                  </div>
                )}
              </div>
            )}

            {proposals.length === 0 ? (
              <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] p-12 text-center text-xs text-[var(--ink-muted)]">
                No {pStatus === 'all' ? '' : pStatus} reflection proposals yet. Click <strong>Run Reflection Scan</strong> to analyze recall traces, inbox learnings, and stale memories.
              </div>
            ) : (
              <div className="space-y-3">
                {proposals.map((p) => (
                  <div
                    key={p.id}
                    className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 text-xs space-y-2.5"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span
                          className={`rounded-full px-2.5 py-0.5 text-[10px] font-semibold uppercase ${
                            p.kind === 'supersede_memory' || p.kind === 'prune_memory'
                              ? 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
                              : p.kind === 'update_ws_cautions' || p.kind === 'archive_learning'
                                ? 'bg-amber-500/15 text-amber-800 dark:text-amber-300'
                                : 'bg-indigo-500/15 text-indigo-700 dark:text-indigo-300'
                          }`}
                        >
                          {p.kind}
                        </span>
                        <span
                          className={`rounded-full px-2 py-0.5 text-[10px] font-medium ${
                            p.status === 'applied'
                              ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                              : p.status === 'rejected'
                                ? 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
                                : 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                          }`}
                        >
                          {p.status}
                        </span>
                        {p.dream_run_id && (
                          <span className="font-mono-code rounded bg-indigo-500/10 px-1.5 py-0.5 text-[10px] text-indigo-700 dark:text-indigo-300">
                            dream:{p.dream_run_id}
                          </span>
                        )}
                        {p.target_memory_key &&
                          (p.target_memory_key.startsWith('ws:') ||
                          p.target_memory_key === 'inbox:archive' ? (
                            <span className="font-mono-code inline-flex items-center rounded bg-amber-500/10 px-2 py-0.5 text-[11px] text-amber-800 dark:text-amber-300">
                              {p.target_memory_key}
                            </span>
                          ) : (
                            <button
                              onClick={() => onOpenMemory(p.target_memory_key)}
                              className="font-mono-code inline-flex items-center gap-0.5 rounded bg-[var(--bg-subtle)] px-2 py-0.5 text-[11px] hover:text-indigo-600"
                            >
                              {p.target_memory_key} <ArrowUpRight className="h-3 w-3" />
                            </button>
                          ))}
                      </div>
                      <span className="text-[11px] text-[var(--ink-muted)]">
                        {formatShortDate(p.created_at)}
                      </span>
                    </div>

                    <div className="text-sm font-semibold">{p.title}</div>
                    {p.rationale && (
                      <p className="text-xs leading-relaxed text-[var(--ink-secondary)]">{p.rationale}</p>
                    )}

                    <pre className="font-mono-code max-h-40 overflow-auto rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2.5 text-[11px] text-[var(--ink-secondary)]">
                      {JSON.stringify(p.payload, null, 2)}
                    </pre>

                    <div className="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-[var(--border-hairline)]/60">
                      <div className="flex flex-wrap gap-1.5 text-[10px] text-[var(--ink-muted)]">
                        {p.source_trace_ids.map((tid) => (
                          <span key={tid} className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5">
                            trace:{tid}
                          </span>
                        ))}
                        {p.source_learning_ids.map((lid) => (
                          <span key={lid} className="font-mono-code rounded bg-amber-500/10 px-1.5 py-0.5 text-amber-700 dark:text-amber-300">
                            {lid}
                          </span>
                        ))}
                        {(p.source_turn_refs ?? []).map((tref) => (
                          <button
                            key={tref}
                            onClick={() => void handleOpenTurnRef(tref)}
                            className="font-mono-code inline-flex items-center gap-0.5 rounded bg-sky-500/12 px-1.5 py-0.5 text-sky-700 hover:bg-sky-500/20 dark:text-sky-300"
                          >
                            turn:{tref} <ArrowUpRight className="h-2.5 w-2.5" />
                          </button>
                        ))}
                      </div>
                      {p.status === 'pending' && (
                        <div className="flex items-center gap-2">
                          <button
                            disabled={busyProposalId === p.id}
                            onClick={() => void handleRejectProposal(p.id, false)}
                            className="rounded-lg border border-[var(--border-hairline)] px-3 py-1 text-[11px] text-[var(--ink-secondary)] hover:border-rose-400 hover:text-rose-600"
                          >
                            Reject
                          </button>
                          {p.source_learning_ids.length > 0 && (
                            <button
                              disabled={busyProposalId === p.id}
                              onClick={() => void handleRejectProposal(p.id, true)}
                              className="rounded-lg border border-amber-500/40 px-3 py-1 text-[11px] text-amber-700 hover:bg-amber-500/10 disabled:opacity-50 dark:text-amber-300"
                            >
                              Reject & Archive
                            </button>
                          )}
                          <button
                            disabled={busyProposalId === p.id}
                            onClick={() => void handleApplyProposal(p.id)}
                            className="inline-flex items-center gap-1 rounded-lg bg-emerald-600 px-3 py-1 text-[11px] font-semibold text-white hover:bg-emerald-500 disabled:opacity-50"
                          >
                            <Check className="h-3 w-3" />
                            {busyProposalId === p.id ? 'Applying…' : 'Approve & Apply'}
                          </button>
                        </div>
                      )}
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>
        </div>
      )}

      {/* COLD CONVERSATION ARCHIVE (LAYER 0, OPT-IN ONLY) */}
      {subTab === 'conversations' && (
        <div className="flex flex-1 flex-col overflow-y-auto md:flex-row md:overflow-hidden">
          <div className="flex max-h-64 w-full shrink-0 flex-col border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] md:max-h-none md:w-96 md:border-b-0 md:border-r">
            <div className="space-y-2 border-b border-[var(--border-hairline)] p-3 text-xs">
              <div className="flex gap-1.5">
                <input
                  value={tSearchQuery}
                  onChange={(e) => setTSearchQuery(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') void handleSearchTranscripts();
                  }}
                  placeholder="Opt-in cold archive search (excluded from default recall)…"
                  className="flex-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
                />
                <button
                  onClick={() => void handleSearchTranscripts()}
                  className="rounded-lg bg-indigo-600 px-2.5 py-1.5 text-[11px] font-medium text-white hover:bg-indigo-500"
                >
                  Search
                </button>
              </div>
              <div className="flex items-center justify-between gap-2 text-[11px]">
                <select
                  aria-label="Filter host"
                  value={tHost}
                  onChange={(e) => setTHost(e.target.value)}
                  className="rounded border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-0.5"
                >
                  <option value="all">All hosts</option>
                  <option value="antigravity">antigravity</option>
                  <option value="codex">codex</option>
                  <option value="claude-code">claude-code</option>
                  <option value="cursor">cursor</option>
                  <option value="generic">generic</option>
                </select>
                <label className="inline-flex items-center gap-1.5 text-[var(--ink-secondary)]">
                  <input
                    type="checkbox"
                    checked={tUndreamedOnly}
                    onChange={(e) => setTUndreamedOnly(e.target.checked)}
                  />
                  Undreamed only
                </label>
              </div>
            </div>

            {tSearchHits.length > 0 && (
              <div className="max-h-48 overflow-y-auto border-b border-[var(--border-hairline)] bg-indigo-500/[0.04] p-2 space-y-1">
                <div className="flex items-center justify-between px-1 text-[10px] font-semibold uppercase text-indigo-700 dark:text-indigo-300">
                  <span>Cold Search Hits ({tSearchHits.length})</span>
                  <button onClick={() => setTSearchHits([])} className="hover:underline">
                    Clear
                  </button>
                </div>
                {tSearchHits.map((h) => (
                  <button
                    key={h.id}
                    onClick={() => void handleOpenTurnRef(h.id)}
                    className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-2 text-left text-[11px] hover:border-indigo-400"
                  >
                    <div className="font-mono-code text-[10px] text-indigo-600 dark:text-indigo-400">{h.id}</div>
                    <div className="mt-0.5 line-clamp-2 text-[var(--ink-secondary)]">{h.snippet}</div>
                  </button>
                ))}
              </div>
            )}

            <div className="flex-1 space-y-1 overflow-y-auto p-2">
              {transcriptSessions.length === 0 ? (
                <div className="p-6 text-center text-xs text-[var(--ink-muted)]">
                  No archived conversations yet. Sessions auto-archive on agent Stop hook or via <code className="font-mono-code">{CLI_BIN} ingest-transcript</code>.
                </div>
              ) : (
                transcriptSessions.map((s) => {
                  const undreamed = s.dreamed_up_to_turn < s.turn_count - 1;
                  return (
                    <button
                      key={s.session_id}
                      onClick={() => void openTranscriptSession(s.session_id, null)}
                      className={`w-full rounded-xl p-2.5 text-left text-xs transition ${
                        selectedSession?.session_id === s.session_id
                          ? 'bg-indigo-500/12 border border-indigo-500/35'
                          : 'hover:bg-[var(--bg-canvas)]'
                      }`}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="rounded bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[10px] font-semibold uppercase">
                          {s.host}
                        </span>
                        <span
                          className={`rounded-full px-1.5 py-0.5 text-[10px] ${
                            undreamed
                              ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                              : 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                          }`}
                        >
                          {undreamed ? 'undreamed' : 'dreamed'}
                        </span>
                      </div>
                      <div className="font-mono-code mt-1 truncate text-[11px] font-medium">
                        {s.session_id}
                      </div>
                      <div className="mt-1 flex items-center justify-between text-[10px] text-[var(--ink-muted)]">
                        <span>
                          {s.turn_count} turns · {s.signal_count} signals
                        </span>
                        <span>{formatShortDate(s.last_ts)}</span>
                      </div>
                    </button>
                  );
                })
              )}
            </div>
          </div>

          <div className="flex-1 overflow-y-auto p-6">
            {purgeNotice && (
              <div
                className={`mx-auto mb-4 flex max-w-3xl flex-wrap items-center justify-between gap-3 rounded-2xl border px-4 py-3 text-xs ${
                  purgeNotice.unresolved_remote_blobs > 0
                    ? 'border-amber-500/40 bg-amber-500/10 text-amber-800 dark:text-amber-200'
                    : 'border-emerald-500/35 bg-emerald-500/10 text-emerald-800 dark:text-emerald-200'
                }`}
              >
                <div className="space-y-0.5">
                  <div className="font-semibold">
                    {purgeNotice.unresolved_remote_blobs > 0
                      ? `Purge incomplete for ${purgeNotice.session_id}`
                      : `Purged ${purgeNotice.session_id}`}
                  </div>
                  <div className="text-[11px] opacity-90">
                    Local blobs removed: {purgeNotice.removed_blobs} · Remote removed: {purgeNotice.removed_remote_blobs}
                    {purgeNotice.unresolved_remote_blobs > 0 &&
                      ` · Unresolved remote: ${purgeNotice.unresolved_remote_blobs} (reconnect Data Plane and retry)`}
                    {purgeNotice.retained_other_destinations > 0 &&
                      ` · Retained on other destinations: ${purgeNotice.retained_other_destinations}`}
                  </div>
                </div>
                <div className="flex items-center gap-2">
                  {purgeNotice.unresolved_remote_blobs > 0 && (
                    <button
                      disabled={purgingSession}
                      onClick={() => void handlePurgeSession(purgeNotice.session_id)}
                      className="rounded-lg border border-amber-600/40 bg-amber-500/20 px-2.5 py-1 text-[11px] font-medium hover:bg-amber-500/30 disabled:opacity-50"
                    >
                      {purgingSession ? 'Retrying…' : 'Retry Purge'}
                    </button>
                  )}
                  <button
                    onClick={() => setPurgeNotice(null)}
                    className="rounded-lg border border-current/25 px-2.5 py-1 text-[11px] hover:bg-black/5 dark:hover:bg-white/10"
                  >
                    Dismiss
                  </button>
                </div>
              </div>
            )}
            {selectedSession ? (
              <div className="mx-auto max-w-3xl space-y-4">
                <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 text-xs">
                  <div>
                    <div className="flex items-center gap-2">
                      <span className="font-mono-code text-sm font-bold">{selectedSession.session_id}</span>
                      <span className="rounded bg-[var(--bg-subtle)] px-2 py-0.5 text-[10px] uppercase">
                        {selectedSession.host}
                      </span>
                    </div>
                    <div className="mt-1 text-[11px] text-[var(--ink-muted)]">
                      {selectedSession.cwd || '—'} · dreamed watermark: #{selectedSession.dreamed_up_to_turn}
                    </div>
                  </div>
                  <button
                    disabled={purgingSession}
                    onClick={() => void handlePurgeSession(selectedSession.session_id)}
                    className="inline-flex items-center gap-1 rounded-lg border border-rose-500/35 px-3 py-1.5 text-[11px] font-medium text-rose-600 hover:bg-rose-500/10 disabled:opacity-50"
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                    {purgingSession ? 'Purging…' : 'Purge Session'}
                  </button>
                </div>

                <div className="space-y-3">
                  {sessionTurns.map((t) => {
                    const isHighlighted = highlightTurnIdx === t.turn_index;
                    return (
                      <div
                        key={t.turn_id}
                        className={`rounded-2xl border p-4 text-xs space-y-2 ${
                          isHighlighted
                            ? 'border-indigo-500 bg-indigo-500/[0.06] ring-2 ring-indigo-500/30'
                            : t.role === 'user'
                              ? 'border-[var(--border-hairline)] bg-[var(--bg-surface)]'
                              : 'border-[var(--border-hairline)] bg-[var(--bg-canvas)]/70'
                        }`}
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span
                              className={`rounded-full px-2 py-0.5 text-[10px] font-semibold uppercase ${
                                t.role === 'user'
                                  ? 'bg-indigo-500/15 text-indigo-700 dark:text-indigo-300'
                                  : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]'
                              }`}
                            >
                              {t.role} #{t.turn_index}
                            </span>
                            {t.signal_tags.map((tag) => (
                              <span
                                key={tag}
                                className="rounded-full bg-amber-500/15 px-2 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300"
                              >
                                {tag}
                              </span>
                            ))}
                            {t.redacted && (
                              <span className="inline-flex items-center gap-0.5 rounded-full bg-rose-500/15 px-2 py-0.5 text-[10px] font-medium text-rose-700 dark:text-rose-300">
                                <ShieldAlert className="h-3 w-3" /> Redacted
                              </span>
                            )}
                          </div>
                          <span className="text-[10px] text-[var(--ink-muted)]">
                            {formatShortDate(t.timestamp)}
                          </span>
                        </div>
                        <MarkdownView content={t.content} parseFrontmatter={false} />
                        {t.tool_calls.length > 0 && (
                          <div className="flex flex-wrap gap-1 pt-1">
                            {t.tool_calls.map((tc, i) => (
                              <span
                                key={i}
                                className="font-mono-code rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px] text-[var(--ink-muted)]"
                              >
                                {tc.name}
                                {tc.target ? `: ${tc.target}` : ''}
                              </span>
                            ))}
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            ) : (
              <div className="flex h-full items-center justify-center text-sm text-[var(--ink-muted)]">
                Select an archived conversation session on the left.
              </div>
            )}
          </div>
        </div>
      )}

      {/* RECALL TRACES */}
      {subTab === 'traces' && (
        <div className="flex-1 overflow-y-auto p-6">
          <div className="mx-auto max-w-5xl space-y-3">
            {traces.length === 0 ? (
              <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] p-12 text-center text-xs text-[var(--ink-muted)]">
                No recall traces logged yet. Use <strong>Memory Studio → Graph-First Walk</strong> or <strong>White-Box Search Lab</strong> (or the <code className="font-mono-code">{CLI_BIN}</code> CLI) and traces will appear here in real time.
              </div>
            ) : (
              traces.map((t) => (
                <div
                  key={t.trace_id}
                  className="rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-4 text-xs space-y-2"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <span className="font-mono-code font-semibold">{t.trace_id}</span>
                      <span
                        className={`rounded-full px-2 py-0.5 text-[10px] font-semibold ${
                          t.outcome === 'helpful'
                            ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                            : t.outcome === 'missed'
                              ? 'bg-rose-500/15 text-rose-700 dark:text-rose-300'
                              : t.outcome === 'stale'
                                ? 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
                                : 'bg-[var(--bg-subtle)] text-[var(--ink-secondary)]'
                        }`}
                      >
                        {t.outcome}
                      </span>
                    </div>
                    <span className="text-[var(--ink-muted)]">{formatShortDate(t.updated_at)}</span>
                  </div>
                  {t.question && <div className="font-medium">Query: {t.question}</div>}
                  {t.notes && <div className="text-[var(--ink-secondary)]">{t.notes}</div>}
                  <div className="flex flex-wrap gap-1.5">
                    {t.steps.map((s, idx) => (
                      <span
                        key={idx}
                        className="font-mono-code rounded bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px] border border-[var(--border-hairline)]"
                      >
                        {JSON.stringify(s).slice(0, 90)}
                      </span>
                    ))}
                  </div>
                </div>
              ))
            )}
          </div>
        </div>
      )}

      {/* Promote Learning -> Memory Modal */}
      {promoteItem && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/35 p-4"
          onClick={() => setPromoteItem(null)}
        >
          <div
            className="w-full max-w-xl space-y-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-5 shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-semibold">Promote Learning into Memory Graph</h3>
              <button onClick={() => setPromoteItem(null)} className="rounded p-1 hover:bg-[var(--bg-subtle)]">
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="space-y-2.5 text-xs">
              <div>
                <label className="mb-1 block font-medium text-[var(--ink-secondary)]">Target Memory Key</label>
                <input
                  value={promoteKey}
                  onChange={(e) => setPromoteKey(e.target.value)}
                  className="font-mono-code w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                />
              </div>
              <div>
                <label className="mb-1 block font-medium text-[var(--ink-secondary)]">Title</label>
                <input
                  value={promoteTitle}
                  onChange={(e) => setPromoteTitle(e.target.value)}
                  className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                />
              </div>
              <div>
                <label className="mb-1 block font-medium text-[var(--ink-secondary)]">Description</label>
                <textarea
                  rows={2}
                  value={promoteDesc}
                  onChange={(e) => setPromoteDesc(e.target.value)}
                  className="w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                />
              </div>
              <div>
                <label className="mb-1 block font-medium text-[var(--ink-secondary)]">Markdown Body</label>
                <textarea
                  rows={8}
                  value={promoteBody}
                  onChange={(e) => setPromoteBody(e.target.value)}
                  className="font-mono-code w-full rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5"
                />
              </div>
            </div>
            <div className="flex justify-end gap-2">
              <button
                onClick={() => setPromoteItem(null)}
                className="rounded-lg border border-[var(--border-hairline)] px-3 py-1.5 text-xs"
              >
                Cancel
              </button>
              <button
                disabled={promoting}
                onClick={() => void handlePromote()}
                className="rounded-lg bg-indigo-600 px-4 py-1.5 text-xs font-medium text-white hover:bg-indigo-500"
              >
                {promoting ? 'Promoting…' : 'Upsert Memory & Mark Promoted'}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
