import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { DailyView } from './DailyView';
import { api, ApiError } from '../lib/api';
import type { DailyDetailResponse, DailyListResponse } from '../types';

function makeListResp(overrides: Partial<DailyListResponse> = {}): DailyListResponse {
  return {
    from_date: '2025-12-20',
    to_date: '2026-01-18',
    tz_offset_minutes: 120,
    days: [
      {
        date: '2026-01-18',
        weekday: 'Sun',
        headline: 'Removed MCP & shipped Daily',
        has_note: true,
        total_events: 5,
        imported_events: 0,
        session_count: 2,
        counts: { timeline: 2, session: 2, memory: 1 },
        workstreams: ['cf-core-server'],
      },
      {
        date: '2026-01-14',
        weekday: 'Wed',
        headline: '',
        has_note: false,
        total_events: 2,
        imported_events: 3,
        session_count: 1,
        counts: { workstream_ref: 1, session: 1 },
        workstreams: ['cache-overhaul'],
      },
    ],
    ...overrides,
  };
}

function makeDetailResp(overrides: Partial<DailyDetailResponse> = {}): DailyDetailResponse {
  return {
    from_date: '2026-01-18',
    to_date: '2026-01-18',
    weekday: 'Sun',
    tz_offset_minutes: -300,
    note: {
      date: '2026-01-18',
      scope_id: 'personal',
      headline: 'Removed MCP & shipped Daily',
      summary: 'Pure CLI-First architecture complete.',
      user_notes: 'Reviewed roadmap over coffee.',
      highlights: ['Deleted crates/mcp'],
      tags: ['architecture', 'daily'],
      revision: 'rev1',
      updated_at: '2026-01-18T12:00:00Z',
    },
    total_events: 4,
    imported_events_hidden: 2,
    counts: { timeline: 1, workstream_ref: 1, memory: 1, custom_kind: 1 },
    workstream_groups: [
      {
        workstream_id: 'ws_1',
        workstream_slug: 'cf-core-server',
        workstream_title: 'Chaosfold Server',
        scope_id: 'personal',
        item_count: 2,
        items: [
          {
            id: 'tml_1',
            source_type: 'timeline',
            kind: 'milestone',
            timestamp: '2026-01-18T12:00:00Z',
            local_date: '2026-01-18',
            local_time: '20:00',
            title: 'Shipped Daily Episodic Log',
            summary: 'Full end-to-end support',
            entity_ref: 'tml_1',
            workstream_id: 'ws_1',
            workstream_slug: 'cf-core-server',
            scope_id: 'personal',
            status: 'recorded',
            is_imported: false,
          },
          {
            id: 'ref_1',
            source_type: 'workstream_ref',
            kind: 'reference',
            timestamp: '2026-01-18T11:30:00Z',
            local_date: '2026-01-18',
            local_time: '19:30',
            title: 'daily-design.md',
            summary: 'Architecture note',
            entity_ref: 'ref_1',
            workstream_id: 'ws_1',
            workstream_slug: 'cf-core-server',
            scope_id: 'personal',
            status: 'saved',
            is_imported: false,
          },
        ],
      },
      {
        workstream_id: 'ws_2',
        workstream_slug: 'single-item-ws',
        workstream_title: 'Single Item WS',
        scope_id: 'personal',
        item_count: 1,
        items: [
          {
            id: 'custom_1',
            source_type: 'custom_kind',
            kind: 'misc',
            timestamp: '2026-01-18T11:00:00Z',
            local_date: '2026-01-18',
            local_time: '19:00',
            title: 'Custom unmapped item',
            summary: '',
            entity_ref: 'custom_1',
            workstream_id: 'ws_2',
            workstream_slug: '',
            scope_id: 'personal',
            status: 'ok',
            is_imported: true,
          },
        ],
      },
    ],
    unassigned_items: [],
    sessions: [
      {
        session_id: 'conv_1',
        host: 'antigravity',
        scope_id: 'personal',
        cwd: '/workspace/Chaosfold',
        repo_root: '/workspace/Chaosfold',
        workstream_id: 'ws_1',
        workstream_slug: 'cf-core-server',
        turn_count: 8,
        user_turn_count: 4,
        signal_count: 2,
        total_chars: 6400,
        deep_discussion: true,
        first_turn_index: 10,
        last_turn_index: 11,
        first_ts: '2026-01-18T10:00:00Z',
        last_ts: '2026-01-18T12:00:00Z',
        local_time: '20:00',
        preview: 'Should Chaosfold add a daily episodic log?',
        latest_preview: 'Render Markdown in Daily Inspect turns',
      },
      {
        session_id: 'conv_no_preview',
        host: 'codex',
        scope_id: 'personal',
        cwd: '/workspace/other',
        repo_root: '/workspace/other',
        workstream_id: null,
        workstream_slug: '',
        turn_count: 2,
        user_turn_count: 0,
        signal_count: 0,
        deep_discussion: true,
        first_ts: '2026-01-18T09:00:00Z',
        last_ts: '2026-01-18T09:05:00Z',
        local_time: '17:05',
        preview: '',
      },
    ],
    items: [
      {
        id: 'tml_1',
        source_type: 'timeline',
        kind: 'milestone',
        timestamp: '2026-01-18T12:00:00Z',
        local_date: '2026-01-18',
        local_time: '20:00',
        title: 'Shipped Daily Episodic Log',
        summary: 'Full end-to-end support',
        entity_ref: 'tml_1',
        workstream_id: 'ws_1',
        workstream_slug: 'cf-core-server',
        scope_id: 'personal',
        status: 'recorded',
        is_imported: false,
      },
      {
        id: 'ref_1',
        source_type: 'workstream_ref',
        kind: 'reference',
        timestamp: '2026-01-18T11:30:00Z',
        local_date: '2026-01-18',
        local_time: '19:30',
        title: 'daily-design.md',
        summary: 'Architecture note',
        entity_ref: 'ref_1',
        workstream_id: 'ws_1',
        workstream_slug: 'cf-core-server',
        scope_id: 'personal',
        status: 'saved',
        is_imported: false,
      },
      {
        id: 'mem_1',
        source_type: 'memory',
        kind: 'detailed',
        timestamp: '2026-01-18T11:15:00Z',
        local_date: '2026-01-18',
        local_time: '19:15',
        title: 'Pure CLI Architecture',
        summary: 'Zero MCP overhead',
        entity_ref: 'chaosfold.cli-first',
        workstream_id: null,
        workstream_slug: '',
        scope_id: 'personal',
        status: 'active',
        is_imported: false,
      },
      {
        id: 'custom_1',
        source_type: 'custom_kind',
        kind: 'misc',
        timestamp: '2026-01-18T11:00:00Z',
        local_date: '2026-01-18',
        local_time: '19:00',
        title: 'Custom unmapped item',
        summary: '',
        entity_ref: 'custom_1',
        workstream_id: null,
        workstream_slug: '',
        scope_id: 'personal',
        status: 'ok',
        is_imported: true,
      },
    ],
    ...overrides,
  };
}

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

    // Expand & collapse archived session turns (card title shows latest prompt, defaults to newest-first plain text, toggles Markdown & Oldest first on demand, filters day bounds, second open hits cached turns!)
    expect(screen.getByText('Render Markdown in Daily Inspect turns')).toBeInTheDocument();
    expect(screen.queryByText('Should Chaosfold add a daily episodic log?')).not.toBeInTheDocument();
    expect(screen.queryByText(/Latest:/)).not.toBeInTheDocument();
    const inspectBtns = screen.getAllByRole('button', { name: /Inspect turns/i });
    fireEvent.click(inspectBtns[0]);
    await waitFor(() => {
      expect(screen.getByText('Let us design Daily view')).toBeInTheDocument();
    });
    expect(sessionSpy).toHaveBeenCalledWith('conv_1', 10, 30);
    // Default order is newest-first (#11 before #10) and plain text (no <h3> yet; raw markdown text visible)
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

    // Toggle Oldest first -> switches to chronological (#10 before #11); toggle back -> restores newest-first (#11 before #10)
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
    // Expand second session without first_turn_index/last_turn_index and empty turns (covers fallback 0, unfiltered, & empty-slice branches)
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
    // Collapse & re-expand second session -> hits cached slice when last_turn_index is undefined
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
    fireEvent.change(screen.getByLabelText('Daily headline'), { target: { value: 'Updated Headline' } });
    fireEvent.change(screen.getByLabelText('Daily summary'), { target: { value: 'Updated summary' } });
    fireEvent.change(screen.getByLabelText('Personal journal notes'), { target: { value: 'Updated notes' } });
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

  it('supports Load all turns (>500 chunked pagination), Selected day only toggle, and live turn cache refresh in day & full modes', async () => {
    vi.spyOn(api, 'listDaily').mockResolvedValue(makeListResp());
    const makeTurn = (idx: number, content: string, ts = '2026-01-18T10:00:00Z') => ({
      turn_id: `turn_${idx}`,
      session_id: 'conv_long',
      workstream_id: 'ws_1',
      host: 'antigravity',
      turn_index: idx,
      source_seq: idx,
      role: idx % 2 === 0 ? 'user' : 'assistant',
      phase: '',
      timestamp: ts,
      content,
      tool_calls: [],
      signal_tags: [],
      redacted: false,
      char_len: content.length,
    });

    const baseSession = {
      session_id: 'conv_long',
      host: 'antigravity',
      scope_id: 'personal',
      cwd: '/workspace/Chaosfold',
      repo_root: '/workspace/Chaosfold',
      workstream_id: 'ws_1',
      workstream_slug: 'cf-core-server',
      turn_count: 2,
      session_turn_count: 505,
      user_turn_count: 1,
      signal_count: 1,
      total_chars: 4200,
      deep_discussion: true,
      first_turn_index: 503,
      last_turn_index: 504,
      first_ts: '2026-01-18T08:00:00Z',
      last_ts: '2026-01-18T10:00:00Z',
      local_time: '18:00',
      preview: 'Morning kickoff question',
      latest_preview: 'Afternoon latest question',
    };

    const getDailySpy = vi.spyOn(api, 'getDaily').mockResolvedValue(
      makeDetailResp({
        sessions: [baseSession],
      })
    );

    const sessionSpy = vi.spyOn(api, 'getTranscriptSession').mockImplementation(
      async (_sid, fromTurn = 0, limit = 30) => {
        if (fromTurn === 503 && limit === 30) {
          return {
            session: {
              session_id: 'conv_long',
              scope_id: 'personal',
              host: 'antigravity',
              cwd: '/workspace/Chaosfold',
              repo_root: '/workspace/Chaosfold',
              workstream_id: 'ws_1',
              turn_count: 505,
              user_turn_count: 250,
              signal_count: 1,
              dreamed_up_to_turn: -1,
              first_ts: '2026-01-17T08:00:00Z',
              last_ts: '2026-01-18T10:00:00Z',
              purged: false,
            },
            turns: [
              makeTurn(503, 'Day turn #503'),
              makeTurn(504, 'Day turn #504', 'raw-non-iso-stamp'),
              makeTurn(505, 'Day turn #505'),
              makeTurn(506, 'Day turn #506'),
            ],
          };
        }
        if (fromTurn === 0 && limit === 500) {
          const batch = Array.from({ length: 500 }, (_, i) =>
            makeTurn(i, i === 0 ? 'Historical opening turn #0' : `Turn #${i}`)
          );
          return {
            session: {
              session_id: 'conv_long',
              scope_id: 'personal',
              host: 'antigravity',
              cwd: '/workspace/Chaosfold',
              repo_root: '/workspace/Chaosfold',
              workstream_id: 'ws_1',
              turn_count: 507,
              user_turn_count: 250,
              signal_count: 1,
              dreamed_up_to_turn: -1,
              first_ts: '2026-01-17T08:00:00Z',
              last_ts: '2026-01-18T11:00:00Z',
              purged: false,
            },
            turns: batch,
          };
        }
        const tailCount = limit === 7 ? 7 : 8;
        const tailBatch = Array.from({ length: tailCount }, (_, i) =>
          makeTurn(500 + i, `Tail turn #${500 + i}`)
        );
        return {
          session: {
            session_id: 'conv_long',
            scope_id: 'personal',
            host: 'antigravity',
            cwd: '/workspace/Chaosfold',
            repo_root: '/workspace/Chaosfold',
            workstream_id: 'ws_1',
            turn_count: 500 + tailCount,
            user_turn_count: 250,
            signal_count: 1,
            dreamed_up_to_turn: -1,
            first_ts: '2026-01-17T08:00:00Z',
            last_ts: '2026-01-18T11:05:00Z',
            purged: false,
          },
          turns: tailBatch,
        };
      }
    );

    const { rerender } = render(
      <DailyView
        initialDate="2026-01-18"
        refreshTick={0}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Afternoon latest question')).toBeInTheDocument();
    });
    expect(screen.queryByText('Morning kickoff question')).not.toBeInTheDocument();
    expect(screen.getByText(/\(of 505 total\)/)).toBeInTheDocument();

    // 1. Inspect turns -> loads selected day slice (#504 before #503) and preserves non-ISO raw timestamp fallback
    fireEvent.click(screen.getByRole('button', { name: /Inspect turns/i }));
    await waitFor(() => {
      expect(screen.getByText('Day turn #503')).toBeInTheDocument();
    });
    expect(
      screen
        .getByText('#504')
        .compareDocumentPosition(screen.getByText('#503')) & Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();
    expect(screen.getByText('raw-non-iso-stamp')).toBeInTheDocument();
    expect(screen.queryByText('Day turn #505')).not.toBeInTheDocument();

    // 2. Live SSE bump in Day mode (last_turn_index grows 504 -> 505, and empty latest_preview falls back to preview) -> auto-refreshes slice without closing
    getDailySpy.mockResolvedValueOnce(
      makeDetailResp({
        sessions: [
          {
            ...baseSession,
            latest_preview: '',
            turn_count: 3,
            session_turn_count: 506,
            last_turn_index: 505,
          },
        ],
      })
    );
    rerender(
      <DailyView
        initialDate="2026-01-18"
        refreshTick={1}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('Day turn #505')).toBeInTheDocument();
    });
    expect(screen.getByText('Morning kickoff question')).toBeInTheDocument();
    expect(
      screen
        .getByText('#505')
        .compareDocumentPosition(screen.getByText('#504')) & Node.DOCUMENT_POSITION_FOLLOWING
    ).toBeTruthy();

    // 3. Collapse, grow last_turn_index to 506 while collapsed, then re-open -> refreshes stale day cache
    fireEvent.click(screen.getByRole('button', { name: /Hide turns/i }));
    getDailySpy.mockResolvedValueOnce(
      makeDetailResp({
        sessions: [{ ...baseSession, turn_count: 4, session_turn_count: 507, last_turn_index: 506 }],
      })
    );
    rerender(
      <DailyView
        initialDate="2026-01-18"
        refreshTick={2}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText(/\(of 507 total\)/)).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Inspect turns/i }));
    await waitFor(() => {
      expect(screen.getByText('Day turn #506')).toBeInTheDocument();
    });

    // 4. Click "Load all turns (507)" -> paginates in 2 chunks (0..499 and 500..506)
    fireEvent.click(screen.getByRole('button', { name: 'Load all turns (507)' }));
    await waitFor(() => {
      expect(screen.getByText('Historical opening turn #0')).toBeInTheDocument();
    });
    expect(screen.getByText('Showing all 507 session turn(s)')).toBeInTheDocument();
    expect(sessionSpy).toHaveBeenCalledWith('conv_long', 0, 500);
    expect(sessionSpy).toHaveBeenCalledWith('conv_long', 500, 7);

    // 5. Toggle back to "Selected day only (4)" and re-toggle "Load all turns (507)" (hits warm fullSlice cache!)
    fireEvent.click(screen.getByRole('button', { name: 'Selected day only (4)' }));
    expect(screen.queryByText('Historical opening turn #0')).not.toBeInTheDocument();
    const callsBeforeWarm = sessionSpy.mock.calls.length;
    fireEvent.click(screen.getByRole('button', { name: 'Load all turns (507)' }));
    expect(screen.getByText('Historical opening turn #0')).toBeInTheDocument();
    expect(sessionSpy.mock.calls.length).toBe(callsBeforeWarm);

    // 6. Live SSE bump while in All-turns mode (last_turn_index grows to 507, session_turn_count omitted) -> auto-refreshes full slice!
    getDailySpy.mockResolvedValueOnce(
      makeDetailResp({
        sessions: [
          { ...baseSession, turn_count: 5, session_turn_count: undefined, last_turn_index: 507 },
        ],
      })
    );
    rerender(
      <DailyView
        initialDate="2026-01-18"
        refreshTick={3}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(
      () => {
        expect(screen.getByText('Tail turn #507')).toBeInTheDocument();
      },
      { timeout: 3000 }
    );

    // 7. Live SSE bump when expanded session disappears from detail -> safely no-ops
    getDailySpy.mockResolvedValueOnce(makeDetailResp({ sessions: [] }));
    rerender(
      <DailyView
        initialDate="2026-01-18"
        refreshTick={4}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.queryByText('Archived Conversations')).not.toBeInTheDocument();
    });
  });

  it('handles Daily Note 409 conflicts (preserving draft, Reload Latest, Overwrite), stale date switches, and delayed save isolation', async () => {
    vi.spyOn(api, 'listDaily').mockResolvedValue(makeListResp());

    const day1v1 = makeDetailResp({
      from_date: '2026-01-18',
      to_date: '2026-01-18',
      note: {
        date: '2026-01-18',
        scope_id: 'personal',
        headline: 'Day 1 v1',
        summary: 'Summary v1',
        user_notes: 'Notes v1',
        highlights: [],
        tags: ['t1'],
        revision: 'drev_1',
        updated_at: '2026-01-18T12:00:00Z',
      },
    });
    const day1v2 = makeDetailResp({
      from_date: '2026-01-18',
      to_date: '2026-01-18',
      note: {
        date: '2026-01-18',
        scope_id: 'personal',
        headline: 'Day 1 Remote v2',
        summary: 'Remote Summary v2',
        user_notes: 'Remote Notes v2',
        highlights: [],
        tags: ['remote'],
        revision: 'drev_2',
        updated_at: '2026-01-18T13:00:00Z',
      },
    });
    const day2Empty = makeDetailResp({
      from_date: '2026-01-14',
      to_date: '2026-01-14',
      note: null,
      total_events: 0,
      items: [],
      sessions: [],
      workstream_groups: [],
    });

    let resolveStaleDay1!: (v: DailyDetailResponse) => void;
    const getDailySpy = vi
      .spyOn(api, 'getDaily')
      .mockResolvedValueOnce(day1v1)
      .mockResolvedValueOnce(day1v2)
      .mockResolvedValueOnce(day1v2)
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveStaleDay1 = res;
          })
      )
      .mockResolvedValueOnce(day2Empty);

    let resolveDelayedSave!: (v: { ok: boolean; note: NonNullable<DailyDetailResponse['note']> }) => void;
    let rejectDelayedSave!: (e: unknown) => void;

    const upsertSpy = vi
      .spyOn(api, 'upsertDailyNote')
      .mockRejectedValueOnce(new ApiError(409, 'Daily revision conflict'))
      .mockRejectedValueOnce(new Error('Server unreachable'))
      .mockRejectedValueOnce('raw daily error')
      .mockResolvedValueOnce({ ok: true, note: day1v2.note! })
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveDelayedSave = res;
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise((_, rej) => {
            rejectDelayedSave = rej;
          })
      );

    render(
      <DailyView
        initialDate="2026-01-18"
        refreshTick={0}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Day 1 v1')).toBeInTheDocument();
    });

    // Edit note -> hit 409 -> draft preserved, Reload Latest & Overwrite shown
    fireEvent.click(screen.getByRole('button', { name: /Edit Brief \/ Note/i }));
    fireEvent.change(screen.getByLabelText('Daily headline'), {
      target: { value: 'My Unsaved Daily Draft' },
    });
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/409 Conflict/i);
      expect(getDailySpy).toHaveBeenCalledTimes(2);
    });
    expect(screen.getByLabelText('Daily headline')).toHaveValue('My Unsaved Daily Draft');

    // Overwrite hits generic Error -> alert shows message, draft intact
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite with My Draft' }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Server unreachable');
    });
    expect(upsertSpy).toHaveBeenLastCalledWith(
      '2026-01-18',
      expect.objectContaining({ headline: 'My Unsaved Daily Draft', expected_revision: 'drev_2' })
    );

    // Non-Error rejection -> fallback message
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Failed to save daily note');
    });

    // Reload Latest refreshes draft from remote v2 and clears conflict, then save succeeds
    fireEvent.click(screen.getByRole('button', { name: 'Reload Latest' }));
    expect(screen.getByLabelText('Daily headline')).toHaveValue('Day 1 Remote v2');
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Edit Brief \/ Note/i })).toBeInTheDocument();
    });

    // Start delayed save then click Cancel Edit before resolve -> does not clobber closed state
    fireEvent.click(screen.getByRole('button', { name: /Edit Brief \/ Note/i }));
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));
    fireEvent.click(screen.getByRole('button', { name: /Cancel Edit/i }));
    resolveDelayedSave({ ok: true, note: day1v2.note! });
    await Promise.resolve();

    // Start delayed save then switch date while old day1 request is pending -> hides day1, discards stale day1 load & error!
    fireEvent.click(screen.getByRole('button', { name: /Edit Brief \/ Note/i }));
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));
    fireEvent.click(screen.getByText('2026-01-14').closest('button')!);
    expect(screen.queryByText('Day 1 Remote v2')).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Edit Brief \/ Note/i })).not.toBeInTheDocument();
    rejectDelayedSave(new Error('Late save error'));
    resolveStaleDay1(day1v1);
    await waitFor(() => {
      expect(screen.getByText(/No Daily Brief saved for 2026-01-14/)).toBeInTheDocument();
    });
    expect(screen.queryByText('Day 1 v1')).not.toBeInTheDocument();
    expect(screen.queryByText('Late save error')).not.toBeInTheDocument();

    // Also test 409 + Overwrite with My Draft when remote note is still null (expected_revision === '')
    getDailySpy.mockResolvedValueOnce(day2Empty);
    upsertSpy
      .mockRejectedValueOnce(new ApiError(409, 'Conflict on empty note'))
      .mockResolvedValueOnce({ ok: true, note: day1v2.note! });
    fireEvent.click(screen.getByRole('button', { name: /Edit Brief \/ Note/i }));
    fireEvent.change(screen.getByLabelText('Daily headline'), { target: { value: 'Fresh Day 2' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite with My Draft' }));
    await waitFor(() => {
      expect(upsertSpy).toHaveBeenLastCalledWith(
        '2026-01-14',
        expect.objectContaining({ headline: 'Fresh Day 2', expected_revision: '' })
      );
    });
  });
});
