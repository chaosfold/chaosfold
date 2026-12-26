import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { DailyView } from './DailyView';
import { api } from '../lib/api';
import { makeDetailResp, makeListResp } from '../test/nowDaily/dailyFixtures';

describe('DailyView (Episodic Daily Log)', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it('renders rollup calendar, daily brief, workstream groups, sessions, filters, and deep links', async () => {
    const onOpenWorkstream = vi.fn();
    const onOpenMemory = vi.fn();

    vi.spyOn(api, 'listDaily').mockResolvedValue(makeListResp());
    vi.spyOn(api, 'getDaily').mockResolvedValue(makeDetailResp());
    const upsertSpy = vi.spyOn(api, 'upsertDailyNote').mockResolvedValue({
      ok: true,
      note: makeDetailResp().note!,
    });
    const syncSpy = vi.spyOn(api, 'syncLocalTranscripts').mockResolvedValue({
      ok: true,
      brain_dir: '/tmp/brain',
      scanned: 14,
      ingested_sessions: 3,
      new_turns: 42,
      skipped: 11,
      errors: [],
    });
    const sessionSpy = vi.spyOn(api, 'getTranscriptSession').mockResolvedValue({
      session: {
        session_id: 'conv_1',
        scope_id: 'personal',
        host: 'antigravity',
        cwd: '/workspace/Chaosfold',
        repo_root: '/workspace/Chaosfold',
        workstream_id: 'ws_1',
        turn_count: 8,
        user_turn_count: 4,
        signal_count: 2,
        dreamed_up_to_turn: -1,
        first_ts: '2026-01-18T10:00:00Z',
        last_ts: '2026-01-18T12:00:00Z',
        purged: false,
      },
      turns: [
        {
          turn_id: 't1',
          session_id: 'conv_1',
          workstream_id: 'ws_1',
          host: 'antigravity',
          turn_index: 10,
          source_seq: 10,
          role: 'user',
          phase: '',
          timestamp: '2026-01-18T10:00:00Z',
          content: 'Let us design Daily view',
          tool_calls: [],
          signal_tags: [],
          redacted: false,
          char_len: 23,
        },
        {
          turn_id: 't2',
          session_id: 'conv_1',
          workstream_id: 'ws_1',
          host: 'antigravity',
          turn_index: 11,
          source_seq: 11,
          role: 'assistant',
          phase: 'final_answer',
          timestamp: '2026-01-18T10:02:00Z',
          content: '---\n\n### Phase Plan\n\n- **Step 1**: `chaosfold daily`\n\n---\n\n> Ready',
          tool_calls: [],
          signal_tags: [],
          redacted: false,
          char_len: 60,
        },
        {
          turn_id: 't3',
          session_id: 'conv_1',
          workstream_id: 'ws_1',
          host: 'antigravity',
          turn_index: 12,
          source_seq: 12,
          role: 'assistant',
          phase: 'final_answer',
          timestamp: '2026-01-19T01:00:00Z',
          content: 'Next-day turn excluded from 2026-01-18',
          tool_calls: [],
          signal_tags: [],
          redacted: false,
          char_len: 38,
        },
      ],
    });

    render(
      <DailyView
        refreshTick={0}
        onOpenWorkstream={onOpenWorkstream}
        onOpenMemory={onOpenMemory}
      />
    );

    await waitFor(() => {
      expect(screen.getAllByText('Removed MCP & shipped Daily').length).toBeGreaterThanOrEqual(1);
    });
    expect(screen.getByText('2 historical import(s) hidden')).toBeInTheDocument();
    expect(screen.getByText('#architecture')).toBeInTheDocument();
    expect(screen.getByText('conv_no_preview')).toBeInTheDocument();
    expect(screen.getByText('Deep Discussion · 6.4k chars')).toBeInTheDocument();
    expect(screen.getByText('Deep Discussion · 0.0k chars')).toBeInTheDocument();
    expect(screen.getByText('imported')).toBeInTheDocument();

    // Deep links: workstream group header, session workstream badge, chronological memory/ref/timeline items
    fireEvent.click(screen.getByRole('button', { name: 'Chaosfold Server' }));
    expect(onOpenWorkstream).toHaveBeenCalledWith('cf-core-server', 'overview');

    fireEvent.click(screen.getAllByRole('button', { name: 'cf-core-server' })[0]);
    expect(onOpenWorkstream).toHaveBeenCalledWith('cf-core-server', 'overview');

    fireEvent.click(screen.getByRole('button', { name: 'Pure CLI Architecture' }));
    expect(onOpenMemory).toHaveBeenCalledWith('chaosfold.cli-first');

    fireEvent.click(screen.getByRole('button', { name: 'daily-design.md' }));
    expect(onOpenWorkstream).toHaveBeenCalledWith('cf-core-server', 'refs');

    fireEvent.click(screen.getByRole('button', { name: 'Shipped Daily Episodic Log' }));
    expect(onOpenWorkstream).toHaveBeenCalledWith('cf-core-server', 'overview');

    // Expand & collapse archived session turns
    expect(screen.getByText('Render Markdown in Daily Inspect turns')).toBeInTheDocument();
    expect(screen.queryByText('Should Chaosfold add a daily episodic log?')).not.toBeInTheDocument();
    expect(screen.queryByText(/Latest:/)).not.toBeInTheDocument();
    const inspectBtns = screen.getAllByRole('button', { name: /Inspect turns/i });
    fireEvent.click(inspectBtns[0]);
    await waitFor(() => {
      expect(screen.getByText('Let us design Daily view')).toBeInTheDocument();
    });
    expect(sessionSpy).toHaveBeenCalledWith('conv_1', 10, 30);
    // Default order is newest-first (#11 before #10) and plain text
    expect(
      screen
        .getByText('#11')
        .compareDocumentPosition(screen.getByText('#10')) & Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();
    const mdBtn = screen.getByRole('button', { name: 'Markdown' });
    expect(mdBtn).toHaveAttribute('aria-pressed', 'false');
    expect(screen.queryByRole('heading', { level: 3, name: 'Phase Plan' })).not.toBeInTheDocument();
    expect(screen.getByText(/### Phase Plan/)).toBeInTheDocument();
    expect(screen.queryByText('Next-day turn excluded from 2026-01-18')).not.toBeInTheDocument();

    // Click Markdown button -> renders rich Markdown; click again -> reverts to plain text
    fireEvent.click(mdBtn);
    expect(mdBtn).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByRole('heading', { level: 3, name: 'Phase Plan' })).toBeInTheDocument();
    expect(screen.getByText('Step 1')).toBeInTheDocument();
    expect(screen.getByText('chaosfold daily')).toBeInTheDocument();
    fireEvent.click(mdBtn);
    expect(mdBtn).toHaveAttribute('aria-pressed', 'false');
    expect(screen.queryByRole('heading', { level: 3, name: 'Phase Plan' })).not.toBeInTheDocument();

    // Toggle Oldest first -> switches to chronological (#10 before #11); toggle back -> restores newest-first
    const oldestBtn = screen.getByRole('button', { name: 'Oldest first' });
    expect(oldestBtn).toHaveAttribute('aria-pressed', 'false');
    fireEvent.click(oldestBtn);
    expect(oldestBtn).toHaveAttribute('aria-pressed', 'true');
    expect(
      screen
        .getByText('#10')
        .compareDocumentPosition(screen.getByText('#11')) & Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();
    fireEvent.click(oldestBtn);
    expect(oldestBtn).toHaveAttribute('aria-pressed', 'false');
    expect(
      screen
        .getByText('#11')
        .compareDocumentPosition(screen.getByText('#10')) & Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();

    expect(sessionSpy).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole('button', { name: /Hide turns/i }));
    fireEvent.click(screen.getAllByRole('button', { name: /Inspect turns/i })[0]);
    expect(sessionSpy).toHaveBeenCalledTimes(1);

    // Expand second session without first_turn_index/last_turn_index and empty turns
    sessionSpy.mockResolvedValueOnce({
      session: {
        session_id: 'conv_no_preview',
        scope_id: 'personal',
        host: 'codex',
        cwd: '/workspace/other',
        repo_root: '/workspace/other',
        workstream_id: null,
        turn_count: 0,
        user_turn_count: 0,
        signal_count: 0,
        dreamed_up_to_turn: -1,
        first_ts: '2026-01-18T09:00:00Z',
        last_ts: '2026-01-18T09:05:00Z',
        purged: false,
      },
      turns: [],
    });
    fireEvent.click(screen.getAllByRole('button', { name: /Inspect turns/i })[0]);
    await waitFor(() => {
      expect(sessionSpy).toHaveBeenCalledWith('conv_no_preview', 0, 30);
    });
    fireEvent.click(screen.getByRole('button', { name: /Hide turns/i }));
    fireEvent.click(screen.getAllByRole('button', { name: /Inspect turns/i })[1]);
    expect(sessionSpy).toHaveBeenCalledTimes(2);

    // Source filters (including empty filter state)
    fireEvent.click(screen.getByRole('button', { name: 'Memories' }));
    expect(screen.getByText('Pure CLI Architecture')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'daily-design.md' })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Assets' }));
    expect(screen.getByText(/No events matching this filter/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'All' }));

    // Range switcher, sync chats, date picker, today/yesterday
    fireEvent.click(screen.getByRole('button', { name: '90d' }));
    fireEvent.click(screen.getByRole('button', { name: /Sync Chats/i }));
    await waitFor(() => {
      expect(syncSpy).toHaveBeenCalledTimes(1);
      expect(screen.getByText(/Scanned 14 local chats/)).toBeInTheDocument();
    });

    // Edit & save Daily Note
    fireEvent.click(screen.getByRole('button', { name: /Edit Brief \/ Note/i }));
    fireEvent.change(screen.getByLabelText('Daily headline'), {
      target: { value: 'Updated Headline' },
    });
    fireEvent.change(screen.getByLabelText('Daily summary'), {
      target: { value: 'Updated summary' },
    });
    fireEvent.change(screen.getByLabelText('Personal journal notes'), {
      target: { value: 'Updated notes' },
    });
    fireEvent.change(screen.getByLabelText('Daily tags'), { target: { value: 'a, b, ' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));
    await waitFor(() => {
      expect(upsertSpy).toHaveBeenCalledWith(expect.any(String), {
        headline: 'Updated Headline',
        summary: 'Updated summary',
        user_notes: 'Updated notes',
        tags: ['a', 'b'],
        expected_revision: 'rev1',
      });
    });

    // Jump to date via input (ignore empty value), mobile Browse all days toggle, and Today/Yesterday buttons
    const dateInput = screen.getByLabelText('Jump to date');
    fireEvent.change(dateInput, { target: { value: '' } });
    fireEvent.change(dateInput, { target: { value: '2026-01-14' } });
    fireEvent.click(screen.getByLabelText('Browse all days'));
    fireEvent.click(screen.getByRole('button', { name: 'Yesterday' }));
    fireEvent.click(screen.getByRole('button', { name: 'Today' }));
  });

  it('preserves unsaved Daily Note draft, filter, and expanded session across live SSE refreshTick bumps while resetting on explicit date switch', async () => {
    vi.spyOn(api, 'listDaily').mockResolvedValue(makeListResp());
    const getDailySpy = vi.spyOn(api, 'getDaily').mockResolvedValue(makeDetailResp());
    vi.spyOn(api, 'getTranscriptSession').mockResolvedValue({
      session: {
        session_id: 'conv_1',
        scope_id: 'personal',
        host: 'antigravity',
        cwd: '/workspace/Chaosfold',
        repo_root: '/workspace/Chaosfold',
        workstream_id: 'ws_1',
        turn_count: 2,
        user_turn_count: 1,
        signal_count: 0,
        dreamed_up_to_turn: -1,
        first_ts: '2026-01-18T10:00:00Z',
        last_ts: '2026-01-18T10:05:00Z',
        purged: false,
      },
      turns: [
        {
          turn_id: 't-sse',
          session_id: 'conv_1',
          workstream_id: 'ws_1',
          host: 'antigravity',
          turn_index: 10,
          source_seq: 10,
          role: 'user',
          phase: '',
          timestamp: '2026-01-18T10:00:00Z',
          content: 'Expanded turn stays open across SSE',
          tool_calls: [],
          signal_tags: [],
          redacted: false,
          char_len: 35,
        },
      ],
    });

    const { rerender } = render(
      <DailyView refreshTick={0} onOpenWorkstream={vi.fn()} onOpenMemory={vi.fn()} />
    );

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Edit Brief \/ Note/i })).toBeInTheDocument();
    });

    // Enter deep interactive + editing state
    fireEvent.click(screen.getByRole('button', { name: /Edit Brief \/ Note/i }));
    fireEvent.change(screen.getByLabelText('Daily headline'), {
      target: { value: 'Unsaved SSE-protected draft' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Milestones' }));
    fireEvent.click(screen.getAllByRole('button', { name: /Inspect turns/i })[0]);
    await waitFor(() => {
      expect(screen.getByText('Expanded turn stays open across SSE')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Markdown' }));
    expect(screen.getByRole('button', { name: 'Markdown' })).toHaveAttribute('aria-pressed', 'true');

    // Bump refreshTick -> server returns fresh milestone, yet draft + filter + expanded session + Markdown toggle MUST survive!
    getDailySpy.mockResolvedValueOnce(
      makeDetailResp({
        items: [
          ...makeDetailResp().items,
          {
            id: 'tml_fresh',
            source_type: 'timeline',
            kind: 'milestone',
            timestamp: '2026-01-18T12:15:00Z',
            local_date: '2026-01-18',
            local_time: '20:15',
            title: 'Live SSE Milestone Arrived',
            summary: '',
            entity_ref: 'tml_fresh',
            workstream_id: null,
            workstream_slug: '',
            scope_id: 'personal',
            status: 'recorded',
            is_imported: false,
          },
        ],
      })
    );
    rerender(<DailyView refreshTick={1} onOpenWorkstream={vi.fn()} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText('Live SSE Milestone Arrived')).toBeInTheDocument();
    });
    expect(screen.getByLabelText('Daily headline')).toHaveValue('Unsaved SSE-protected draft');
    expect(screen.getByText('Expanded turn stays open across SSE')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Markdown' })).toHaveAttribute('aria-pressed', 'true');

    // Contrast-assert: explicitly clicking another calendar date resets editor, filter, and expanded session
    getDailySpy.mockResolvedValueOnce(
      makeDetailResp({
        from_date: '2026-01-14',
        to_date: '2026-01-14',
        weekday: 'Wed',
        note: null,
        workstream_groups: [],
        sessions: [],
        items: [],
        imported_events_hidden: 0,
      })
    );
    fireEvent.click(screen.getByText('2026-01-14').closest('button')!);
    await waitFor(() => {
      expect(screen.getByText(/No Daily Brief saved for 2026-01-14/)).toBeInTheDocument();
    });
    expect(screen.queryByLabelText('Daily headline')).not.toBeInTheDocument();
    expect(screen.queryByText('Expanded turn stays open across SSE')).not.toBeInTheDocument();
  });

  it('handles empty rollup and transient API failures gracefully', async () => {
    vi.spyOn(api, 'listDaily')
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValueOnce(makeListResp({ days: [] }));
    vi.spyOn(api, 'getDaily').mockRejectedValueOnce(new Error('offline'));

    const onDateChange = vi.fn();
    const { rerender } = render(
      <DailyView
        initialDate="2026-01-14"
        refreshTick={0}
        onDateChange={onDateChange}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    expect(onDateChange).toHaveBeenCalledWith('2026-01-14');
    await waitFor(() => {
      expect(screen.getByText('Loading daily dossier…')).toBeInTheDocument();
    });
    rerender(
      <DailyView
        initialDate="2026-01-14"
        refreshTick={1}
        onDateChange={onDateChange}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText(/No recorded activity in the last 30 days/)).toBeInTheDocument();
    });
  });

  it('reads live rangeDays instead of stale save closure when user switches range mid-save (P2-05)', async () => {
    const listDailySpy = vi.spyOn(api, 'listDaily').mockImplementation(async (params) => {
      if (params?.days === 90) {
        return makeListResp({
          days: [
            {
              ...makeListResp().days[0],
              date: '2026-01-01',
              weekday: 'Thu',
              total_events: 9,
              headline: 'Ninety-day marker',
            },
          ],
        });
      }
      return makeListResp();
    });
    vi.spyOn(api, 'getDaily').mockResolvedValue(makeDetailResp());

    let resolveSave!: (v: { ok: boolean; note: NonNullable<ReturnType<typeof makeDetailResp>['note']> }) => void;
    vi.spyOn(api, 'upsertDailyNote').mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveSave = resolve;
        })
    );

    render(<DailyView refreshTick={0} onOpenWorkstream={vi.fn()} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Edit Brief \/ Note/i })).toBeInTheDocument();
    });

    // Open editor at default 30-day range and start saving (in-flight)
    fireEvent.click(screen.getByRole('button', { name: /Edit Brief \/ Note/i }));
    fireEvent.change(screen.getByLabelText('Daily headline'), {
      target: { value: 'Updated while switching range' },
    });
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));

    // While save is in-flight, switch range to 90d
    fireEvent.click(screen.getByRole('button', { name: '90d' }));
    await waitFor(() => {
      expect(screen.getByText('Ninety-day marker')).toBeInTheDocument();
    });
    listDailySpy.mockClear();

    // Now the in-flight save settles -> reloadAll MUST request days: 90 (NEVER stale days: 30)!
    resolveSave({
      ok: true,
      note: { ...makeDetailResp().note!, revision: 'rev2' },
    });
    await waitFor(() => {
      expect(listDailySpy).toHaveBeenCalledWith({ days: 90 });
    });
    expect(listDailySpy).not.toHaveBeenCalledWith({ days: 30 });
    expect(screen.getByText('Ninety-day marker')).toBeInTheDocument();
  });

  it('surfaces local transcript sync errors, partial deferred counts, and disables Sync Chats in demo mode', async () => {
    vi.spyOn(api, 'listDaily').mockResolvedValue(makeListResp());
    vi.spyOn(api, 'getDaily').mockResolvedValue(makeDetailResp());
    const syncSpy = vi
      .spyOn(api, 'syncLocalTranscripts')
      .mockResolvedValueOnce({
        ok: false,
        scanned: 0,
        ingested_sessions: 0,
        new_turns: 0,
        skipped: 0,
        errors: ['invalid config.toml syntax'],
      })
      .mockResolvedValueOnce({
        ok: false,
        scanned: 5,
        ingested_sessions: 2,
        new_turns: 11,
        skipped: 1,
        deferred_remote_sessions: 1,
        deferred_unattributed_sessions: 1,
        errors: ['corrupt session jsonl'],
      })
      .mockResolvedValueOnce({
        ok: false,
        scanned: 0,
        ingested_sessions: 0,
        new_turns: 0,
        skipped: 0,
        deferred_remote_sessions: 2,
        errors: [],
      })
      .mockRejectedValueOnce(new Error('network offline'))
      .mockRejectedValueOnce('raw failure')
      .mockResolvedValueOnce({
        ok: true,
        demo_mode: true,
        scanned: 0,
        ingested_sessions: 0,
        new_turns: 0,
        skipped: 0,
        errors: [],
      });

    const { rerender, unmount } = render(
      <DailyView refreshTick={0} onOpenWorkstream={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Sync Chats/i })).toBeInTheDocument();
    });

    // 1. Total failure: displays alert, does NOT display misleading "Scanned 0 local chats"
    fireEvent.click(screen.getByRole('button', { name: /Sync Chats/i }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('invalid config.toml syntax');
    });
    expect(screen.queryByText(/Scanned 0 local chats/)).not.toBeInTheDocument();

    // 2. Partial failure with deferred sessions: displays BOTH summary (with deferred count) and error alert
    fireEvent.click(screen.getByRole('button', { name: /Sync Chats/i }));
    await waitFor(() => {
      expect(screen.getByText(/Scanned 5 local chats.*2 deferred/)).toBeInTheDocument();
      expect(screen.getByRole('alert')).toHaveTextContent('corrupt session jsonl');
    });

    // 3. ok: false with empty errors + deferred count falls back to generic alert while keeping deferred count
    fireEvent.click(screen.getByRole('button', { name: /Sync Chats/i }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Local transcript sync failed');
      expect(screen.getByText(/2 deferred/)).toBeInTheDocument();
    });

    // 4. Rejected Error and non-Error promises surface in alert
    fireEvent.click(screen.getByRole('button', { name: /Sync Chats/i }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('network offline');
    });
    fireEvent.click(screen.getByRole('button', { name: /Sync Chats/i }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Local transcript sync failed');
    });

    // 5. demo_mode response shows explicit Sandbox Demo isolation notice and disables subsequent clicks
    fireEvent.click(screen.getByRole('button', { name: /Sync Chats/i }));
    await waitFor(() => {
      expect(screen.getByText(/disabled in Sandbox Demo/i)).toBeInTheDocument();
      expect(screen.getByRole('button', { name: /Sync Chats/i })).toBeDisabled();
    });
    expect(syncSpy).toHaveBeenCalledTimes(6);

    // 6. demoMode and statusPending props disable Sync Chats with distinct accurate tooltips
    rerender(
      <DailyView refreshTick={0} demoMode onOpenWorkstream={vi.fn()} onOpenMemory={vi.fn()} />
    );
    const demoBtn = screen.getByRole('button', { name: /Sync Chats/i });
    expect(demoBtn).toBeDisabled();
    expect(demoBtn).toHaveAttribute('title', expect.stringMatching(/Sandbox Demo/i));

    unmount();
    render(
      <DailyView refreshTick={0} statusPending onOpenWorkstream={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => {
      const pendingBtn = screen.getByRole('button', { name: /Sync Chats/i });
      expect(pendingBtn).toBeDisabled();
      expect(pendingBtn).toHaveAttribute('title', expect.stringMatching(/Waiting for daemon status/i));
    });
  });
});
