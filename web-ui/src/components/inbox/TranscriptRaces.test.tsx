import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { InboxEvalsView } from '../InboxEvalsView';
import { api } from '../../lib/api';
import type {
  CrossEntityHit,
  TranscriptPurgeResult,
  TranscriptSessionSummary,
  TranscriptTurn,
} from '../../types';

function makeHit(title: string, snippet: string): CrossEntityHit {
  return {
    id: 'ses_search_a#0',
    entity_type: 'transcript_turn',
    title,
    subtitle: 'codex',
    snippet,
    workstream_slug: '',
    workstream_id: '',
    timestamp: '2026-02-12T08:00:00Z',
    score: 1,
  };
}

function makeSession(overrides: Partial<TranscriptSessionSummary> = {}): TranscriptSessionSummary {
  return {
    session_id: 'ses_race_a',
    scope_id: 'project:demo-lab',
    host: 'codex',
    cwd: '/repo/demo-a',
    repo_root: '/repo/demo-a',
    workstream_id: null,
    turn_count: 1,
    user_turn_count: 1,
    signal_count: 0,
    dreamed_up_to_turn: -1,
    first_ts: '2026-02-12T08:00:00Z',
    last_ts: '2026-02-12T08:01:00Z',
    purged: false,
    ...overrides,
  };
}

function makeTurn(sessionId: string, idx: number, content: string): TranscriptTurn {
  return {
    turn_id: `trn_${sessionId}_${idx}`,
    session_id: sessionId,
    workstream_id: null,
    host: 'codex',
    turn_index: idx,
    source_seq: idx + 1,
    role: 'user',
    phase: '',
    timestamp: `2026-02-12T08:0${idx}:00Z`,
    content,
    tool_calls: [],
    signal_tags: [],
    redacted: false,
    char_len: content.length,
  };
}

function seedEmptyInbox() {
  vi.spyOn(api, 'listLearnings').mockResolvedValue({ learnings: [], total: 0, status_counts: {} });
  vi.spyOn(api, 'listReflections').mockResolvedValue({ proposals: [] });
  vi.spyOn(api, 'dreamStatus').mockResolvedValue({
    undreamed_sessions: 0,
    undreamed_turns: 0,
    undreamed_signal_turns: 0,
    recommended: false,
    recommendation_reason: '',
    active_lease: null,
    last_completed_run: null,
    recent_runs: [],
  });
}

describe('Transcripts async request-guard & selection-preserving races (M9/M10)', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it('discards stale out-of-order search hits and invalidates in-flight search on purge or clear', async () => {
    seedEmptyInbox();
    const sessA = makeSession({ session_id: 'ses_search_a' });
    vi.spyOn(api, 'listTranscripts').mockResolvedValue({ sessions: [sessA], total: 1 });
    vi.spyOn(api, 'getTranscriptSession').mockResolvedValue({
      session: sessA,
      turns: [makeTurn('ses_search_a', 0, 'Session A body')],
    });

    let resolveA!: (v: { hits: CrossEntityHit[] }) => void;
    let resolveB!: (v: { hits: CrossEntityHit[] }) => void;
    const searchSpy = vi
      .spyOn(api, 'searchTranscripts')
      .mockImplementationOnce(() => new Promise((r) => { resolveA = r; }))
      .mockImplementationOnce(() => new Promise((r) => { resolveB = r; }));

    render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /Cold Archive/ }));
    await waitFor(() => expect(screen.getByText('Session A body')).toBeInTheDocument());

    const input = screen.getByPlaceholderText(/Opt-in cold archive search/i);
    const searchBtn = screen.getByRole('button', { name: /^Search$/ });

    // Start Search A (slow), then Search B (fast): B resolves first, late A MUST be discarded!
    fireEvent.change(input, { target: { value: 'query-alpha' } });
    fireEvent.click(searchBtn);
    fireEvent.change(input, { target: { value: 'query-beta' } });
    fireEvent.click(searchBtn);
    expect(searchSpy).toHaveBeenCalledTimes(2);

    resolveB({ hits: [makeHit('Fresh Beta Hit', 'Fresh Beta Snippet')] });
    await waitFor(() => expect(screen.getByText('Fresh Beta Snippet')).toBeInTheDocument());

    resolveA({ hits: [makeHit('Stale Alpha Hit', 'Stale Alpha Snippet')] });
    await waitFor(() => {
      expect(screen.getByText('Fresh Beta Snippet')).toBeInTheDocument();
      expect(screen.queryByText('Stale Alpha Snippet')).not.toBeInTheDocument();
    });

    // Start Search C, then clear query -> late Search C MUST NOT refill cleared search hits!
    let resolveC!: (v: { hits: CrossEntityHit[] }) => void;
    searchSpy.mockImplementationOnce(() => new Promise((r) => { resolveC = r; }));
    fireEvent.change(input, { target: { value: 'query-gamma' } });
    fireEvent.click(searchBtn);
    fireEvent.change(input, { target: { value: '' } });
    fireEvent.click(searchBtn);
    resolveC({ hits: [makeHit('Ghost Gamma Hit', 'Ghost Gamma Snippet')] });
    await waitFor(() => {
      expect(screen.queryByText('Ghost Gamma Snippet')).not.toBeInTheDocument();
    });
  });

  it('preserves newly selected session B when in-flight purge of A completes and refreshes turns on SSE growth', async () => {
    seedEmptyInbox();
    const sessA = makeSession({ session_id: 'ses_del_a', turn_count: 1 });
    const sessB = makeSession({ session_id: 'ses_del_b', turn_count: 1, cwd: '/repo/demo-b' });
    const sessBGrown = { ...sessB, turn_count: 2, last_ts: '2026-02-12T08:09:00Z' };

    const listSpy = vi
      .spyOn(api, 'listTranscripts')
      .mockResolvedValue({ sessions: [sessA, sessB], total: 2 });

    let bGrown = false;
    vi.spyOn(api, 'getTranscriptSession').mockImplementation(async (sid) => {
      if (sid === 'ses_del_a') {
        return { session: sessA, turns: [makeTurn('ses_del_a', 0, 'Body A initial')] };
      }
      return {
        session: bGrown ? sessBGrown : sessB,
        turns: bGrown
          ? [makeTurn('ses_del_b', 0, 'Body B turn 1'), makeTurn('ses_del_b', 1, 'Body B turn 2')]
          : [makeTurn('ses_del_b', 0, 'Body B turn 1')],
      };
    });

    let resolvePurge!: (v: TranscriptPurgeResult) => void;
    vi.spyOn(api, 'purgeTranscript').mockImplementationOnce(
      () => new Promise((r) => { resolvePurge = r; })
    );

    const { rerender } = render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /Cold Archive/ }));
    await waitFor(() => expect(screen.getByText('Body A initial')).toBeInTheDocument());

    // Start purging A, then switch to B BEFORE purge resolves
    fireEvent.click(screen.getByRole('button', { name: /Purge Session/i }));
    fireEvent.click(screen.getByRole('button', { name: /ses_del_b/ }));
    await waitFor(() => expect(screen.getByText('Body B turn 1')).toBeInTheDocument());

    listSpy.mockResolvedValue({ sessions: [sessB], total: 1 });
    resolvePurge({
      ok: true,
      session_id: 'ses_del_a',
      removed_blobs: 1,
      removed_remote_blobs: 0,
      retained_other_destinations: 0,
      unresolved_remote_blobs: 0,
    });

    // Session B MUST remain selected and visible after A's purge finishes!
    await waitFor(() => expect(screen.getByText('Body B turn 1')).toBeInTheDocument());

    // SSE refresh where B gained a 2nd turn -> turns MUST reload alongside the updated summary!
    bGrown = true;
    listSpy.mockResolvedValue({ sessions: [sessBGrown], total: 1 });
    rerender(<InboxEvalsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('Body B turn 2')).toBeInTheDocument();
    });
  });

  it('does not let background SSE growth on session A hijack an in-flight click switch to session B (P2-02)', async () => {
    seedEmptyInbox();
    const sessA = makeSession({ session_id: 'ses_sw_a', turn_count: 1 });
    const sessAGrown = { ...sessA, turn_count: 2, last_ts: '2026-02-12T08:15:00Z' };
    const sessB = makeSession({ session_id: 'ses_sw_b', turn_count: 1, cwd: '/repo/demo-b' });

    const listSpy = vi
      .spyOn(api, 'listTranscripts')
      .mockResolvedValue({ sessions: [sessA, sessB], total: 2 });

    let resolveB!: (v: { session: TranscriptSessionSummary; turns: TranscriptTurn[] }) => void;
    const getSpy = vi.spyOn(api, 'getTranscriptSession').mockImplementation((sid) => {
      if (sid === 'ses_sw_a') {
        return Promise.resolve({
          session: sessA,
          turns: [makeTurn('ses_sw_a', 0, 'Body A v1')],
        });
      }
      return new Promise((r) => {
        resolveB = r;
      });
    });

    const { rerender } = render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /Cold Archive/ }));
    await waitFor(() => expect(screen.getByText('Body A v1')).toBeInTheDocument());
    expect(getSpy).toHaveBeenCalledTimes(1);

    // User clicks session B (slow in-flight fetch), then SSE refresh arrives with A grown!
    fireEvent.click(screen.getByRole('button', { name: /ses_sw_b/ }));
    expect(getSpy).toHaveBeenCalledWith('ses_sw_b', 0, 60);

    listSpy.mockResolvedValue({ sessions: [sessAGrown, sessB], total: 2 });
    rerender(<InboxEvalsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(listSpy).toHaveBeenCalledTimes(2));

    // SSE MUST NOT call getTranscriptSession('ses_sw_a') and hijack the pending switch to B!
    expect(getSpy).toHaveBeenCalledTimes(2);

    resolveB({
      session: sessB,
      turns: [makeTurn('ses_sw_b', 0, 'Body B destination')],
    });
    await waitFor(() => expect(screen.getByText('Body B destination')).toBeInTheDocument());
  });

  it('reloads transcripts using the live filter if host filter changes while purge is in flight (P2-03)', async () => {
    seedEmptyInbox();
    const sessCodex = makeSession({ session_id: 'ses_flt_codex', host: 'codex' });
    const sessClaude = makeSession({
      session_id: 'ses_flt_claude',
      host: 'claude-code',
      cwd: '/repo/claude',
    });

    const listSpy = vi.spyOn(api, 'listTranscripts').mockImplementation(async (params) => {
      if (params?.host === 'claude-code') {
        return { sessions: [sessClaude], total: 1 };
      }
      return { sessions: [sessCodex], total: 1 };
    });
    vi.spyOn(api, 'getTranscriptSession').mockImplementation(async (sid) => {
      if (sid === 'ses_flt_claude') {
        return {
          session: sessClaude,
          turns: [makeTurn('ses_flt_claude', 0, 'Claude turn body')],
        };
      }
      return {
        session: sessCodex,
        turns: [makeTurn('ses_flt_codex', 0, 'Codex turn body')],
      };
    });

    let resolvePurge!: (v: TranscriptPurgeResult) => void;
    vi.spyOn(api, 'purgeTranscript').mockImplementationOnce(
      () => new Promise((r) => { resolvePurge = r; })
    );

    render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /Cold Archive/ }));
    await waitFor(() => expect(screen.getByText('Codex turn body')).toBeInTheDocument());

    // Filter to codex first, then start purging the codex session
    const hostSelect = screen.getByLabelText('Filter host');
    fireEvent.change(hostSelect, { target: { value: 'codex' } });
    await waitFor(() =>
      expect(listSpy).toHaveBeenLastCalledWith({ host: 'codex', undreamed_only: false, limit: 50 })
    );

    fireEvent.click(screen.getByRole('button', { name: /Purge Session/i }));

    // While purge is in flight, switch host filter to claude-code
    fireEvent.change(hostSelect, { target: { value: 'claude-code' } });
    await waitFor(() => expect(screen.getByText('ses_flt_claude')).toBeInTheDocument());

    const callsBeforeResolve = listSpy.mock.calls.length;
    resolvePurge({
      ok: true,
      session_id: 'ses_flt_codex',
      removed_blobs: 1,
      removed_remote_blobs: 0,
      retained_other_destinations: 0,
      unresolved_remote_blobs: 0,
    });

    // Post-purge reload MUST query live filter `claude-code`, NEVER stale `codex`!
    await waitFor(() => expect(listSpy.mock.calls.length).toBeGreaterThan(callsBeforeResolve));
    expect(listSpy).toHaveBeenLastCalledWith({
      host: 'claude-code',
      undreamed_only: false,
      limit: 50,
    });
    expect(screen.getByText('Claude turn body')).toBeInTheDocument();
    expect(screen.queryByText('ses_flt_codex')).not.toBeInTheDocument();
  });

  it('preserves an in-flight load of session B when purge of session A completes (P2-04)', async () => {
    seedEmptyInbox();
    const sessA = makeSession({ session_id: 'ses_purge_a', cwd: '/repo/a' });
    const sessB = makeSession({ session_id: 'ses_target_b', cwd: '/repo/b' });

    let purgedA = false;
    vi.spyOn(api, 'listTranscripts').mockImplementation(async () => ({
      sessions: purgedA ? [sessB] : [sessA, sessB],
      total: purgedA ? 1 : 2,
    }));

    let resolveSessionB!: (v: { session: TranscriptSessionSummary; turns: TranscriptTurn[] }) => void;
    vi.spyOn(api, 'getTranscriptSession').mockImplementation(async (sid) => {
      if (sid === 'ses_target_b') {
        return new Promise((resolve) => { resolveSessionB = resolve; });
      }
      return {
        session: sessA,
        turns: [makeTurn('ses_purge_a', 0, 'Session A initial turn')],
      };
    });

    let resolvePurgeA!: (v: TranscriptPurgeResult) => void;
    vi.spyOn(api, 'purgeTranscript').mockImplementationOnce(
      () => new Promise((resolve) => { resolvePurgeA = resolve; })
    );

    render(<InboxEvalsView refreshTick={0} onOpenMemory={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: /Cold Archive/ }));
    await waitFor(() => expect(screen.getByText('Session A initial turn')).toBeInTheDocument());

    // 1. Start purging A
    fireEvent.click(screen.getByRole('button', { name: /Purge Session/i }));

    // 2. While purge(A) is in flight, user clicks session B (getTranscriptSession(B) is pending!)
    fireEvent.click(screen.getByText('ses_target_b'));

    // 3. purge(A) resolves BEFORE getTranscriptSession(B) resolves!
    purgedA = true;
    resolvePurgeA({
      ok: true,
      session_id: 'ses_purge_a',
      removed_blobs: 1,
      removed_remote_blobs: 0,
      retained_other_destinations: 0,
      unresolved_remote_blobs: 0,
    });
    await waitFor(() => expect(screen.queryByText('Session A initial turn')).not.toBeInTheDocument());

    // 4. Now getTranscriptSession(B) resolves -> MUST render B (NOT cancelled by clearSelectedSession(A))!
    resolveSessionB({
      session: sessB,
      turns: [makeTurn('ses_target_b', 0, 'Session B survived purge race')],
    });
    await waitFor(() =>
      expect(screen.getByText('Session B survived purge race')).toBeInTheDocument()
    );
  });
});
