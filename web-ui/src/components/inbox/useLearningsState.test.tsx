import { act, render, renderHook, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { api, setActiveSpace } from '../../lib/api';
import type { LearningRecord } from '../../types';
import { useLearningsState } from './useLearningsState';

function makeLearning(id: string, summary: string, status = 'pending'): LearningRecord {
  return {
    id,
    scope_id: 'project:demo-lab',
    external_dl_id: null,
    timestamp: '2026-03-01T10:00:00Z',
    source_workstream_id: null,
    source_slug: '',
    source_sections: '',
    learning_type: 'insight',
    pattern_key: '',
    summary,
    details: 'Details',
    why_reusable: '',
    suggested_targets: [],
    related_files: [],
    see_also: '',
    status,
    promoted_memory_ids: [],
  };
}

describe('useLearningsState scopeGen synchronous masking and batch busy cleanup', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    setActiveSpace('default');
  });

  it('synchronously masks all scope-owned state on the first render of a new scopeGen before effects flush', async () => {
    const item = makeLearning('lrn_s1', 'Scope 1 learning');
    vi.spyOn(api, 'listLearnings')
      .mockResolvedValueOnce({
        learnings: [item],
        total: 1,
        status_counts: { pending: 1 },
      })
      .mockImplementation(() => new Promise(() => {}));

    vi.spyOn(api, 'updateLearningStatus').mockImplementation(() => new Promise(() => {}));
    vi.spyOn(api, 'archiveLearningsBatch').mockImplementation(() => new Promise(() => {}));

    type Snapshot = {
      scopeGen: number;
      learningsLen: number;
      lQuery: string;
      lStatus: string;
      lPage: number;
      expandedLearning: string | null;
      error: string | null;
      busySize: number;
      selectedLen: number;
      archivingBatch: boolean;
    };
    const snapshots: Snapshot[] = [];
    let latestState!: ReturnType<typeof useLearningsState>;

    function Probe({ scopeGen }: { scopeGen: number }) {
      const st = useLearningsState(true, 0, scopeGen);
      latestState = st;
      snapshots.push({
        scopeGen,
        learningsLen: st.learnings.length,
        lQuery: st.lQuery,
        lStatus: st.lStatus,
        lPage: st.lPage,
        expandedLearning: st.expandedLearning,
        error: st.error,
        busySize: st.busyLearningIds.size,
        selectedLen: st.selection.selectedLearningIds.length,
        archivingBatch: st.selection.archivingBatch,
      });
      return null;
    }

    const view = render(<Probe scopeGen={0} />);
    await waitFor(() => expect(latestState.learnings).toHaveLength(1));

    // Populate search query, status, expanded card, selection, busy status action, and in-flight batch archive
    act(() => {
      latestState.setLQuery('project-secret-query');
      latestState.setLStatus('pending');
      latestState.setExpandedLearning('lrn_s1');
      latestState.selection.toggleLearningSelection('lrn_s1');
    });
    act(() => {
      void latestState.handleSetLearningStatus(item, 'curated');
      void latestState.selection.handleBatchArchiveSelected();
    });
    expect(latestState.lQuery).toBe('project-secret-query');
    expect(latestState.expandedLearning).toBe('lrn_s1');
    expect(latestState.busyLearningIds.has('lrn_s1')).toBe(true);
    expect(latestState.selection.archivingBatch).toBe(true);

    // Increment scopeGen and inspect the VERY FIRST render recorded for scopeGen=1 (before passive effects)
    snapshots.length = 0;
    view.rerender(<Probe scopeGen={1} />);

    const firstNewScopeRender = snapshots.find((s) => s.scopeGen === 1);
    expect(firstNewScopeRender).toBeDefined();
    expect(firstNewScopeRender).toEqual({
      scopeGen: 1,
      learningsLen: 0,
      lQuery: '',
      lStatus: 'all',
      lPage: 0,
      expandedLearning: null,
      error: null,
      busySize: 0,
      selectedLen: 0,
      archivingBatch: false,
    });
    view.unmount();
  });

  it('releases archivingBatch when an in-flight batch archive settles after a space switch without a scopeGen bump', async () => {
    const item = makeLearning('lrn_space', 'Space A learning');
    vi.spyOn(api, 'listLearnings').mockResolvedValue({
      learnings: [item],
      total: 1,
      status_counts: { pending: 1 },
    });
    let rejectBatch!: (err: Error) => void;
    vi.spyOn(api, 'archiveLearningsBatch').mockImplementation(
      () =>
        new Promise((_, reject) => {
          rejectBatch = reject;
        })
    );

    const { result } = renderHook(() => useLearningsState(true, 0, 0));
    await waitFor(() => expect(result.current.learnings).toHaveLength(1));

    act(() => {
      result.current.selection.toggleLearningSelection('lrn_space');
    });
    let pending!: Promise<void>;
    act(() => {
      pending = result.current.selection.handleBatchArchiveSelected();
    });
    expect(result.current.selection.archivingBatch).toBe(true);

    // Switch space while request is in flight (no scopeGen bump)
    setActiveSpace('space-b');
    await act(async () => {
      rejectBatch(new Error('network fail in old space'));
      await pending;
    });

    // Busy flag MUST be released while stale error from space-a MUST NOT leak
    expect(result.current.selection.archivingBatch).toBe(false);
    expect(result.current.error).toBeNull();
  });
});
