import { StrictMode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { buildCrossEntityNavTarget } from './searchResultNavigation';
import { TodoDetailModal } from '../TodoDetailModal';
import type { CrossEntityHit, Workstream, WorkstreamRef } from '../../types';

vi.mock('../../lib/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../lib/api')>();
  return {
    ...actual,
    getActiveSpace: vi.fn(() => 'default'),
    api: {
      ...actual.api,
      listWorkstreams: vi.fn(),
      graphOverview: vi.fn(),
      getWorkstreamDetail: vi.fn(),
      listWorkstreamRefs: vi.fn(),
      getWorkstreamRef: vi.fn(),
    },
  };
});

import { api } from '../../lib/api';
import { WorkstreamsView } from '../WorkstreamsView';

const sampleWs: Workstream = {
  id: 'ws_demo',
  scope_id: 'project:demo-lab',
  slug: 'demo-lab-modularity',
  title: 'Demo Lab Modularity',
  status: 'active',
  goal: 'Replace direct fs::write calls with atomic helpers.',
  current_state: '# State\n\nPending cleanup of `fs::write` in core storage.',
  cautions: [],
  decisions: [],
  blockers: [],
  open_questions: [],
  next_steps: [],
  touched_files: [],
  repo_refs: [],
  canvas_layout: {},
  revision: 'rev_1',
  created_at: '2026-01-16T00:00:00Z',
  updated_at: '2026-01-16T00:00:00Z',
};

const deepRef: WorkstreamRef = {
  id: 'ref_page2_html',
  workstream_id: 'ws_demo',
  name: 'architecture-cockpit-html',
  description: 'Cockpit snapshot',
  kind: 'reference',
  content_bytes: 120,
  created_at: '2026-01-16T00:00:00Z',
  updated_at: '2026-01-16T00:00:00Z',
  content_md: '<!DOCTYPE html><script>{"replacement":"avoid fs::write"}</script>',
};

const otherRef: WorkstreamRef = {
  ...deepRef,
  id: 'ref_other',
  name: 'other.md',
  content_md: '# Other Doc\n\nNo matches here.',
};

describe('buildCrossEntityNavTarget', () => {
  const mkHit = (overrides: Partial<CrossEntityHit>): CrossEntityHit => ({
    entity_type: 'workstream_ref',
    id: 'ref_1',
    title: 'design.md',
    subtitle: 'ref in demo-lab',
    workstream_slug: 'demo-lab',
    workstream_id: 'ws_1',
    snippet: 'fs::write',
    score: 5,
    timestamp: '2026-01-16T00:00:00Z',
    ...overrides,
  });

  it('maps every cross-entity type to its canonical deep-link NavEntry patch with highlight', () => {
    expect(buildCrossEntityNavTarget(mkHit({ entity_type: 'workstream_ref', id: 'ref_9' }), 'fs::write')?.patch).toMatchObject({
      tab: 'workstreams',
      wsSlug: 'demo-lab',
      wsMode: 'refs',
      wsRefId: 'ref_9',
      highlight: 'fs::write',
    });

    expect(buildCrossEntityNavTarget(mkHit({ entity_type: 'todo', id: 'tod_1', workstream_slug: 'demo-lab' }), 'fs::write')?.patch).toMatchObject({
      tab: 'workstreams',
      wsSlug: 'demo-lab',
      wsMode: 'overview',
      wsTodoId: 'tod_1',
      highlight: 'fs::write',
    });

    expect(buildCrossEntityNavTarget(mkHit({ entity_type: 'todo', id: 'tod_solo', workstream_slug: '' }), 'fs::write')?.patch).toMatchObject({
      tab: 'now',
      nowTodoId: 'tod_solo',
      highlight: 'fs::write',
    });

    expect(buildCrossEntityNavTarget(mkHit({ entity_type: 'view', id: 'view://shared/ops/health' }), 'p99_ms')?.patch).toMatchObject({
      tab: 'views',
      viewUri: 'view://shared/ops/health',
      highlight: 'p99_ms',
    });

    expect(buildCrossEntityNavTarget(mkHit({ entity_type: 'asset', id: 'data://shared/ops/service_metrics' }), 'p99_ms')?.patch).toMatchObject({
      tab: 'assets',
      assetId: 'data://shared/ops/service_metrics',
      highlight: 'p99_ms',
    });

    expect(buildCrossEntityNavTarget(mkHit({ entity_type: 'learning', id: 'lrn_1', subtitle: 'DL-42' }), 'lock')?.patch).toMatchObject({
      tab: 'inbox',
      inboxTab: 'learnings',
      inboxFilter: 'lrn_1',
      inboxTargetId: 'lrn_1',
      highlight: 'lock',
    });

    expect(buildCrossEntityNavTarget(mkHit({ entity_type: 'eval_case', id: 'evl_1', title: 'eval.storage.lock' }), 'lock')?.patch).toMatchObject({
      tab: 'inbox',
      inboxTab: 'evals',
      inboxFilter: 'eval.storage.lock',
      inboxTargetId: 'evl_1',
      highlight: 'lock',
    });

    expect(buildCrossEntityNavTarget(mkHit({ entity_type: 'transcript_turn', id: 'sess_1#7' }), 'fs::write')?.patch).toMatchObject({
      tab: 'inbox',
      inboxTab: 'conversations',
      transcriptRef: 'sess_1#7',
      highlight: 'fs::write',
    });
  });
});

describe('WorkstreamsView consume-once deep-link behavior', () => {
  beforeEach(() => {
    HTMLElement.prototype.scrollIntoView = vi.fn();
    vi.mocked(api.listWorkstreams).mockResolvedValue({
      workstreams: [
        {
          id: sampleWs.id,
          scope_id: sampleWs.scope_id,
          slug: sampleWs.slug,
          title: sampleWs.title,
          status: sampleWs.status,
          goal: sampleWs.goal,
          repo_refs: [],
          revision: sampleWs.revision,
          created_at: sampleWs.created_at,
          updated_at: sampleWs.updated_at,
          refs_count: 2,
          open_todos_count: 1,
          done_todos_count: 0,
          blocked_todos_count: 0,
          blockers_count: 0,
          blocker_preview: '',
          next_step_preview: '',
          stage_preview: '',
          latest_milestone: '',
          latest_milestone_at: null,
          state_bytes: 64,
          has_canvas: false,
        },
      ],
    });
    vi.mocked(api.graphOverview).mockResolvedValue({
      init_keys: [],
      domain_counts: {},
      nodes: [],
      edges: [],
    });
    vi.mocked(api.getWorkstreamDetail).mockResolvedValue({
      workstream: sampleWs,
      refs_total: 2,
      refs_preview: [],
      todos: [
        {
          id: 'tod_ws_1',
          scope_id: sampleWs.scope_id,
          workstream_id: sampleWs.id,
          title: 'Audit fs::write callers',
          description: 'Replace raw `fs::write` with `atomic_write_bytes`.',
          status: 'in_progress',
          priority: 1,
          due_at: null,
          source: 'manual',
          blocker_reason: '',
          tags: [],
          revision: 't_rev_1',
          created_at: '2026-01-16T00:00:00Z',
          updated_at: '2026-01-16T00:00:00Z',
        },
      ],
      learnings: [],
      learnings_total: 0,
    });
    // Deliberately omit deepRef from page 0 of listWorkstreamRefs to prove direct ref_id fetch works across pagination!
    vi.mocked(api.listWorkstreamRefs).mockResolvedValue({
      refs: [otherRef],
      total: 42,
    });
    vi.mocked(api.getWorkstreamRef).mockImplementation(async (_slug, refId) => ({
      ref: refId === deepRef.id ? deepRef : otherRef,
    }));
  });

  it('auto-opens a paginated ref by initialRefId, highlights matches in Raw mode, and never snaps back on SSE refreshTick', async () => {
    const onSelectRef = vi.fn();
    const { rerender } = render(
      <WorkstreamsView
        initialSlug={sampleWs.slug}
        initialMode="refs"
        initialRefId={deepRef.id}
        highlightQuery="fs::write"
        refreshTick={0}
        onSelectRef={onSelectRef}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByTestId('raw-source-viewer')).toBeInTheDocument();
      expect(screen.getByTestId('doc-highlight-bar')).toHaveTextContent('1 / 1');
    });
    expect(api.getWorkstreamRef).toHaveBeenCalledWith(sampleWs.slug, deepRef.id);

    // User manually switches to another ref -> SSE refreshTick MUST NOT bounce back to initialRefId!
    fireEvent.click(screen.getByRole('button', { name: /other\.md/i }));
    await waitFor(() => {
      expect(screen.getByText('Other Doc')).toBeInTheDocument();
    });
    expect(onSelectRef).toHaveBeenCalledWith(sampleWs.slug, otherRef.id);

    rerender(
      <WorkstreamsView
        initialSlug={sampleWs.slug}
        initialMode="refs"
        initialRefId={deepRef.id}
        highlightQuery="fs::write"
        refreshTick={1}
        onSelectRef={onSelectRef}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('Other Doc')).toBeInTheDocument();
    });
    expect(vi.mocked(api.getWorkstreamRef).mock.calls.filter((c) => c[1] === deepRef.id)).toHaveLength(1);
  });

  it('auto-expands Full Living State Document on overview highlight and opens TodoDetailModal on initialTodoId', async () => {
    const { unmount } = render(
      <WorkstreamsView
        initialSlug={sampleWs.slug}
        initialMode="overview"
        highlightQuery="fs::write"
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByText('Full Living State Document')).toBeInTheDocument();
      expect(screen.getByTestId('doc-highlight-bar')).toHaveTextContent('1 / 1');
    });
    unmount();

    render(
      <WorkstreamsView
        initialSlug={sampleWs.slug}
        initialMode="overview"
        initialTodoId="tod_ws_1"
        highlightQuery="fs::write"
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );

    await waitFor(() => {
      expect(screen.getByRole('dialog', { name: /Todo document: Audit fs::write callers/i })).toBeInTheDocument();
      expect(screen.getByTestId('doc-highlight-bar')).toHaveTextContent('1 / 1');
    });
  });

  it('survives StrictMode double mount, re-arms ref deep-link on navVisitGen bump, and surfaces alert for missing initialTodoId', async () => {
    const { rerender, unmount } = render(
      <StrictMode>
        <WorkstreamsView
          initialSlug={sampleWs.slug}
          initialMode="refs"
          initialRefId={deepRef.id}
          highlightQuery="fs::write"
          navVisitGen={1}
          refreshTick={0}
          onOpenMemory={vi.fn()}
        />
      </StrictMode>
    );

    await waitFor(() => {
      expect(screen.getByTestId('raw-source-viewer')).toBeInTheDocument();
    });

    // Manually switch to otherRef, then bump navVisitGen (simulating popstate / Back-Forward) -> MUST re-open deepRef!
    fireEvent.click(screen.getByRole('button', { name: /other\.md/i }));
    await waitFor(() => {
      expect(screen.getByText('Other Doc')).toBeInTheDocument();
    });

    rerender(
      <StrictMode>
        <WorkstreamsView
          initialSlug={sampleWs.slug}
          initialMode="refs"
          initialRefId={deepRef.id}
          highlightQuery="fs::write"
          navVisitGen={2}
          refreshTick={0}
          onOpenMemory={vi.fn()}
        />
      </StrictMode>
    );
    await waitFor(() => {
      expect(screen.getByTestId('raw-source-viewer')).toBeInTheDocument();
    });
    unmount();

    // Missing initialTodoId shows role="alert" instead of silently waiting forever
    render(
      <WorkstreamsView
        initialSlug={sampleWs.slug}
        initialMode="overview"
        initialTodoId="tod_missing_99"
        highlightQuery="fs::write"
        navVisitGen={3}
        refreshTick={0}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/tod_missing_99/i);
    });
  });

  it('highlights title-only Todo matches in TodoDetailModal and allows clearing the highlight', () => {
    const onClearHighlight = vi.fn();
    const { container } = render(
      <TodoDetailModal
        todo={{
          id: 'tod_title_only',
          scope_id: 'project:demo-lab',
          workstream_id: null,
          title: 'Remove direct fs::write calls',
          description: '',
          status: 'open',
          priority: 1,
          due_at: null,
          source: 'manual',
          blocker_reason: 'Blocked on fs::write audit',
          tags: [],
          revision: 'rev_1',
          created_at: '2026-01-16T00:00:00Z',
          updated_at: '2026-01-16T00:00:00Z',
        }}
        highlightQuery="fs::write"
        onClearHighlight={onClearHighlight}
        onClose={vi.fn()}
        onSave={vi.fn()}
      />
    );

    expect(container.querySelectorAll('mark.wb-search-hit')).toHaveLength(2);
    fireEvent.click(screen.getByRole('button', { name: 'Clear search highlight' }));
    expect(onClearHighlight).toHaveBeenCalledTimes(1);
  });
});
