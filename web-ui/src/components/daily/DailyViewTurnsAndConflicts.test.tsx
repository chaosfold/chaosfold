import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { DailyView } from '../DailyView';
import { api, ApiError } from '../../lib/api';
import type { DailyDetailResponse } from '../../types';
import { makeDetailResp, makeListResp } from '../../test/nowDaily/dailyFixtures';

describe('DailyView (Session Pagination & 409 OCC Conflicts)', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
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

    // 2. Live SSE bump in Day mode (last_turn_index grows 504 -> 505) -> auto-refreshes slice without closing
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

    // 6. Live SSE bump while in All-turns mode (last_turn_index grows to 507, session_turn_count omitted)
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
      .mockResolvedValueOnce(day1v2)
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveStaleDay1 = res;
          })
      )
      .mockResolvedValueOnce(day2Empty);

    let resolveDelayedSave!: (v: {
      ok: boolean;
      note: NonNullable<DailyDetailResponse['note']>;
    }) => void;
    let rejectDelayedSave!: (e: unknown) => void;

    const upsertSpy = vi
      .spyOn(api, 'upsertDailyNote')
      .mockRejectedValueOnce(new ApiError(409, 'Daily revision conflict'))
      .mockRejectedValueOnce(new Error('Server unreachable'))
      .mockRejectedValueOnce('raw daily error')
      .mockRejectedValueOnce(new ApiError(409, 'Daily revision conflict'))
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

    // Overwrite hits generic Error -> alert shows message without Overwrite button, draft intact
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite with My Draft' }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Server unreachable');
    });
    expect(screen.queryByRole('button', { name: 'Overwrite with My Draft' })).not.toBeInTheDocument();
    expect(upsertSpy).toHaveBeenLastCalledWith(
      '2026-01-18',
      expect.objectContaining({ headline: 'My Unsaved Daily Draft', expected_revision: 'drev_2' })
    );

    // Non-Error rejection -> fallback message without conflict actions
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Failed to save daily note');
    });
    expect(screen.queryByRole('button', { name: 'Reload Latest' })).not.toBeInTheDocument();

    // Hit 409 again -> Reload Latest refreshes draft from remote v2 and clears conflict, then save succeeds
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Reload Latest' })).toBeEnabled();
    });
    expect(screen.getByRole('button', { name: /Save Daily Note/i })).toBeDisabled();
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

    // Code-only 409 when remote note is still null -> Overwrite stays disabled (no blind overwrite)
    getDailySpy.mockResolvedValueOnce(day2Empty);
    upsertSpy.mockRejectedValueOnce(
      new ApiError(409, 'Revision conflict on empty note', { error: 'revision_conflict' })
    );
    fireEvent.click(screen.getByRole('button', { name: /Edit Brief \/ Note/i }));
    fireEvent.change(screen.getByLabelText('Daily headline'), { target: { value: 'Fresh Day 2' } });
    const callsBeforeEmptyConflict = upsertSpy.mock.calls.length;
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).toBeDisabled();
    });
    expect(upsertSpy).toHaveBeenCalledTimes(callsBeforeEmptyConflict + 1);
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite with My Draft' }));
    expect(upsertSpy).toHaveBeenCalledTimes(callsBeforeEmptyConflict + 1);

    // Authoritative conflict with `actual` revision enables Overwrite and sends an extra request with that revision
    fireEvent.click(screen.getByRole('button', { name: /Cancel Edit/i }));
    getDailySpy.mockResolvedValueOnce(day2Empty);
    upsertSpy
      .mockRejectedValueOnce(
        new ApiError(409, 'Revision conflict', {
          error: 'revision_conflict',
          actual: 'rev_day2_remote',
        })
      )
      .mockResolvedValueOnce({ ok: true, note: day1v2.note! });
    fireEvent.click(screen.getByRole('button', { name: /Edit Brief \/ Note/i }));
    fireEvent.change(screen.getByLabelText('Daily headline'), { target: { value: 'Fresh Day 2 Auth' } });
    const callsBeforeAuthConflict = upsertSpy.mock.calls.length;
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Overwrite with My Draft' })).not.toBeDisabled();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Overwrite with My Draft' }));
    await waitFor(() => {
      expect(upsertSpy).toHaveBeenCalledTimes(callsBeforeAuthConflict + 2);
      expect(upsertSpy).toHaveBeenLastCalledWith(
        '2026-01-14',
        expect.objectContaining({
          headline: 'Fresh Day 2 Auth',
          expected_revision: 'rev_day2_remote',
        })
      );
    });
  });

  it('does not blank newly selected date B when a late save for date A resolves after navigation', async () => {
    const dayA = makeDetailResp({
      from_date: '2026-01-18',
      to_date: '2026-01-18',
      note: {
        date: '2026-01-18',
        scope_id: 'personal',
        headline: 'Day A Original',
        summary: '',
        user_notes: '',
        highlights: [],
        tags: [],
        revision: 'rev_a1',
        updated_at: '2026-01-18T10:00:00Z',
      },
    });
    const dayB = makeDetailResp({
      from_date: '2026-01-14',
      to_date: '2026-01-14',
      note: {
        date: '2026-01-14',
        scope_id: 'personal',
        headline: 'Day B Intact Brief',
        summary: '',
        user_notes: '',
        highlights: [],
        tags: [],
        revision: 'rev_b1',
        updated_at: '2026-01-14T10:00:00Z',
      },
    });

    vi.spyOn(api, 'listDaily').mockResolvedValue(makeListResp());
    const getDailySpy = vi.spyOn(api, 'getDaily').mockImplementation(async (date) => {
      return date === '2026-01-14' ? dayB : dayA;
    });
    let resolveLateSave!: (v: { ok: boolean; note: NonNullable<DailyDetailResponse['note']> }) => void;
    vi.spyOn(api, 'upsertDailyNote').mockImplementationOnce(
      () => new Promise((res) => { resolveLateSave = res; })
    );

    render(
      <DailyView
        initialDate="2026-01-18"
        refreshTick={0}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByText('Day A Original')).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: /Edit Brief \/ Note/i }));
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));

    // Navigate to date B while date A save is still pending
    fireEvent.click(screen.getByText('2026-01-14').closest('button')!);
    await waitFor(() => expect(screen.getByText('Day B Intact Brief')).toBeInTheDocument());

    // Now resolve date A's late save -> must NOT trigger stale dayA detail overwrite or blank dayB
    const callsBefore = getDailySpy.mock.calls.length;
    resolveLateSave({ ok: true, note: dayA.note! });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByText('Day B Intact Brief')).toBeInTheDocument();
    expect(getDailySpy.mock.calls.length).toBe(callsBefore);
  });

  it('preserves edits typed during an in-flight same-day Daily save and advances base revision', async () => {
    const dayV1 = makeDetailResp({
      from_date: '2026-01-18',
      to_date: '2026-01-18',
      note: {
        date: '2026-01-18',
        scope_id: 'personal',
        headline: 'Daily v1',
        summary: '',
        user_notes: '',
        highlights: [],
        tags: [],
        revision: 'drev_1',
        updated_at: '2026-01-18T10:00:00Z',
      },
    });
    const noteV2 = { ...dayV1.note!, headline: 'Draft A', revision: 'drev_2' };
    const noteV3 = { ...dayV1.note!, headline: 'Draft B typed mid-save', revision: 'drev_3' };

    vi.spyOn(api, 'listDaily').mockResolvedValue(makeListResp());
    vi.spyOn(api, 'getDaily')
      .mockResolvedValueOnce(dayV1)
      .mockResolvedValueOnce({ ...dayV1, note: noteV2 })
      .mockResolvedValue({ ...dayV1, note: noteV3 });
    let resolveFirstSave!: (v: { ok: boolean; note: typeof noteV2 }) => void;
    const upsertSpy = vi
      .spyOn(api, 'upsertDailyNote')
      .mockImplementationOnce(() => new Promise((res) => { resolveFirstSave = res; }))
      .mockResolvedValueOnce({ ok: true, note: noteV3 });

    render(
      <DailyView
        initialDate="2026-01-18"
        refreshTick={0}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(screen.getByText('Daily v1')).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: /Edit Brief \/ Note/i }));
    const headline = screen.getByLabelText('Daily headline');
    fireEvent.change(headline, { target: { value: 'Draft A' } });
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));

    // Edit to Draft B while Draft A save is in flight
    fireEvent.change(headline, { target: { value: 'Draft B typed mid-save' } });
    resolveFirstSave({ ok: true, note: noteV2 });

    await waitFor(() => {
      expect(screen.getByLabelText('Daily headline')).toHaveValue('Draft B typed mid-save');
    });
    // Next Save uses advanced drev_2 and closes editor cleanly
    fireEvent.click(screen.getByRole('button', { name: /Save Daily Note/i }));
    await waitFor(() => {
      expect(upsertSpy).toHaveBeenLastCalledWith(
        '2026-01-18',
        expect.objectContaining({
          headline: 'Draft B typed mid-save',
          expected_revision: 'drev_2',
        })
      );
      expect(screen.getByRole('button', { name: /Edit Brief \/ Note/i })).toBeInTheDocument();
    });
  });

  it('ignores stale out-of-order rollup responses when switching Daily range window (P2-08)', async () => {
    let resolveSlow30d!: (v: ReturnType<typeof makeListResp>) => void;
    const listSpy = vi
      .spyOn(api, 'listDaily')
      .mockImplementationOnce(
        () =>
          new Promise((res) => {
            resolveSlow30d = res;
          })
      )
      .mockResolvedValueOnce(
        makeListResp({
          days: [
            {
              ...makeListResp().days[0],
              headline: 'Fresh 14d Rollup Headline',
              total_events: 42,
            },
          ],
          from_date: '2026-01-05',
          to_date: '2026-01-18',
        })
      );
    vi.spyOn(api, 'getDaily').mockResolvedValue(makeDetailResp());

    render(
      <DailyView
        initialDate="2026-01-18"
        refreshTick={0}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => expect(listSpy).toHaveBeenCalledWith({ days: 30 }));

    // Switch to 14d while initial 30d request is still in-flight
    fireEvent.click(screen.getByRole('button', { name: '14d' }));
    await waitFor(() => {
      expect(screen.getByText('Fresh 14d Rollup Headline')).toBeInTheDocument();
    });

    // Late 30d rollup resolves -> MUST be ignored and NEVER overwrite the newer 14d rollup!
    resolveSlow30d(
      makeListResp({
        days: [
          {
            ...makeListResp().days[0],
            headline: 'Stale 30d Rollup Headline',
            total_events: 1,
          },
        ],
        from_date: '2025-12-20',
        to_date: '2026-01-18',
      })
    );

    await waitFor(() => {
      expect(screen.getByText('Fresh 14d Rollup Headline')).toBeInTheDocument();
    });
    expect(screen.queryByText('Stale 30d Rollup Headline')).not.toBeInTheDocument();
  });

  it('retries empty or partial session hydration on re-expand and SSE refresh without infinite looping (P2-07)', async () => {
    vi.spyOn(api, 'listDaily').mockResolvedValue(makeListResp());
    const coldSession = {
      session_id: 'conv_cold_hyd',
      host: 'antigravity',
      scope_id: 'personal',
      cwd: '/workspace/demo-lab',
      repo_root: '/workspace/demo-lab',
      workstream_id: 'ws_1',
      workstream_slug: 'demo-ws',
      turn_count: 3,
      session_turn_count: 3,
      user_turn_count: 2,
      signal_count: 0,
      total_chars: 900,
      deep_discussion: false,
      first_turn_index: 0,
      last_turn_index: 2,
      first_ts: '2026-01-18T08:00:00Z',
      last_ts: '2026-01-18T08:10:00Z',
      local_time: '08:10',
      preview: 'Cold session prompt',
      latest_preview: 'Cold session follow-up',
    };
    const meta = {
      session_id: 'conv_cold_hyd',
      scope_id: 'personal',
      host: 'antigravity',
      cwd: '/workspace/demo-lab',
      repo_root: '/workspace/demo-lab',
      workstream_id: 'ws_1',
      turn_count: 3,
      user_turn_count: 2,
      signal_count: 0,
      dreamed_up_to_turn: -1,
      first_ts: '2026-01-18T08:00:00Z',
      last_ts: '2026-01-18T08:10:00Z',
      purged: false,
    };
    const hydratedTurn = (idx: number, content: string) => ({
      turn_id: `cold_t_${idx}`,
      session_id: 'conv_cold_hyd',
      workstream_id: 'ws_1',
      host: 'antigravity',
      turn_index: idx,
      source_seq: idx,
      role: idx % 2 === 0 ? 'user' : 'assistant',
      phase: '',
      timestamp: '2026-01-18T08:05:00Z',
      content,
      tool_calls: [],
      signal_tags: [],
      redacted: false,
      char_len: content.length,
    });

    vi.spyOn(api, 'getDaily').mockImplementation(async () =>
      makeDetailResp({ sessions: [coldSession] })
    );
    const txSpy = vi
      .spyOn(api, 'getTranscriptSession')
      // 1st expand: hydration fails -> 0 turns returned
      .mockResolvedValueOnce({ session: meta, turns: [] })
      // 2nd expand (re-open): partial hydration -> only turn 0 returned
      .mockResolvedValueOnce({ session: meta, turns: [hydratedTurn(0, 'Partial hydrated #0')] })
      // 3rd attempt (SSE refresh while expanded): full hydration succeeds -> turns 0..2
      .mockResolvedValueOnce({
        session: meta,
        turns: [
          hydratedTurn(0, 'Partial hydrated #0'),
          hydratedTurn(1, 'Recovered turn #1'),
          hydratedTurn(2, 'Recovered turn #2'),
        ],
      });

    const { rerender } = render(
      <DailyView
        initialDate="2026-01-18"
        refreshTick={0}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('Cold session follow-up')).toBeInTheDocument();
    });

    // 1. Expand -> empty hydration -> MUST call getTranscriptSession exactly ONCE (no loop!)
    fireEvent.click(screen.getByRole('button', { name: /Inspect turns/i }));
    await waitFor(() => expect(txSpy).toHaveBeenCalledTimes(1));
    await Promise.resolve();
    await Promise.resolve();
    expect(txSpy).toHaveBeenCalledTimes(1);

    // 2. Collapse & re-expand -> coveredUpTo (-1) < last_turn_index (2) -> retries and gets partial turn #0
    fireEvent.click(screen.getByRole('button', { name: /Hide turns/i }));
    fireEvent.click(screen.getByRole('button', { name: /Inspect turns/i }));
    await waitFor(() => {
      expect(screen.getByText('Partial hydrated #0')).toBeInTheDocument();
    });
    expect(txSpy).toHaveBeenCalledTimes(2);

    // 3. SSE refresh while expanded -> coveredUpTo (0) < last_turn_index (2) -> retries once and recovers turns #1 & #2
    rerender(
      <DailyView
        initialDate="2026-01-18"
        refreshTick={1}
        onOpenWorkstream={vi.fn()}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('Recovered turn #2')).toBeInTheDocument();
    });
    expect(txSpy).toHaveBeenCalledTimes(3);
  });

  it('S7_09: refreshes All Turns when session_turn_count grows beyond day last_turn_index and drops out-of-order turn fetches', async () => {
    vi.spyOn(api, 'listDaily').mockResolvedValue(makeListResp());
    const mkTurn = (idx: number, content: string) => ({
      turn_id: `t_${idx}`,
      session_id: 'conv_multi',
      workstream_id: 'ws_1',
      host: 'antigravity',
      turn_index: idx,
      source_seq: idx,
      role: 'user',
      phase: '',
      timestamp: '2026-01-18T10:00:00Z',
      content,
      tool_calls: [],
      signal_tags: [],
      redacted: false,
      char_len: content.length,
    });
    const baseSess = {
      session_id: 'conv_multi',
      host: 'antigravity',
      scope_id: 'personal',
      cwd: '/w',
      repo_root: '/w',
      workstream_id: 'ws_1',
      workstream_slug: 'alpha',
      turn_count: 1,
      session_turn_count: 2,
      user_turn_count: 1,
      signal_count: 0,
      total_chars: 100,
      deep_discussion: false,
      first_turn_index: 0,
      last_turn_index: 0,
      first_ts: '2026-01-18T08:00:00Z',
      last_ts: '2026-01-18T08:01:00Z',
      local_time: '08:00',
      preview: 'Day 1 prompt',
      latest_preview: 'Day 1 prompt',
    };
    const meta = {
      session_id: 'conv_multi',
      scope_id: 'personal',
      host: 'antigravity',
      cwd: '/w',
      repo_root: '/w',
      workstream_id: 'ws_1',
      turn_count: 2,
      user_turn_count: 2,
      signal_count: 0,
      dreamed_up_to_turn: -1,
      first_ts: '2026-01-18T08:00:00Z',
      last_ts: '2026-01-19T08:00:00Z',
      purged: false,
    };
    vi.spyOn(api, 'getDaily')
      .mockResolvedValueOnce(makeDetailResp({ sessions: [baseSess] }))
      .mockResolvedValueOnce(makeDetailResp({ sessions: [{ ...baseSess, session_turn_count: 3 }] }))
      .mockResolvedValueOnce(makeDetailResp({ sessions: [{ ...baseSess, session_turn_count: 4 }] }));
    let resolveStaleFull!: (v: { session: typeof meta; turns: ReturnType<typeof mkTurn>[] }) => void;
    vi.spyOn(api, 'getTranscriptSession')
      .mockResolvedValueOnce({ session: meta, turns: [mkTurn(0, 'Day1 turn 0')] })
      .mockResolvedValueOnce({ session: meta, turns: [mkTurn(0, 'Day1 turn 0'), mkTurn(1, 'Day2 turn 1')] })
      .mockImplementationOnce(
        () => new Promise((r) => { resolveStaleFull = r; })
      )
      .mockResolvedValueOnce({
        session: { ...meta, turn_count: 4 },
        turns: [mkTurn(0, 'Day1 turn 0'), mkTurn(1, 'Day2 turn 1'), mkTurn(2, 'Day2 turn 2'), mkTurn(3, 'Day2 newest turn 3')],
      });

    const { rerender } = render(
      <DailyView initialDate="2026-01-18" refreshTick={0} onOpenWorkstream={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(screen.getByText('Day 1 prompt')).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: /Inspect turns/i }));
    await waitFor(() => expect(screen.getByText('Day1 turn 0')).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: 'Load all turns (2)' }));
    await waitFor(() => expect(screen.getByText('Day2 turn 1')).toBeInTheDocument());

    // Day-local last_turn_index is still 0, but session_turn_count grows 2 -> 3 (slow), then 3 -> 4 (fast)!
    rerender(
      <DailyView initialDate="2026-01-18" refreshTick={1} onOpenWorkstream={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(resolveStaleFull).toBeDefined());
    rerender(
      <DailyView initialDate="2026-01-18" refreshTick={2} onOpenWorkstream={vi.fn()} onOpenMemory={vi.fn()} />
    );
    await waitFor(() => expect(screen.getByText('Day2 newest turn 3')).toBeInTheDocument());

    // Stale fetch #3 resolves late -> MUST NOT regress turns back to only 3 turns!
    resolveStaleFull({
      session: { ...meta, turn_count: 3 },
      turns: [mkTurn(0, 'Day1 turn 0'), mkTurn(1, 'Day2 turn 1'), mkTurn(2, 'Day2 stale turn 2')],
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(screen.getByText('Day2 newest turn 3')).toBeInTheDocument();
    expect(screen.queryByText('Day2 stale turn 2')).not.toBeInTheDocument();
  });
});
