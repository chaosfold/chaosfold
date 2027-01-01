import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MarkdownView } from '../MarkdownView';
import { RawSourceViewer } from './RawSourceViewer';
import { WorkstreamRefsTab } from '../workstreams/WorkstreamRefsTab';

vi.mock('mermaid', () => ({
  default: {
    initialize: vi.fn(),
    render: vi.fn(async (id: string) => ({
      svg: `<svg id="${id}"><text>fs::write</text></svg>`,
    })),
  },
}));

describe('Document search highlighting, jump bar, and Raw/Rendered ref viewer', () => {
  const scrollIntoViewMock = vi.fn();

  beforeEach(() => {
    scrollIntoViewMock.mockReset();
    HTMLElement.prototype.scrollIntoView = scrollIntoViewMock;
  });

  it('highlights matches across prose and code blocks, skips KaTeX/Mermaid, cycles hits, and preserves active index across SSE rerenders', async () => {
    const md = [
      'Avoid direct `fs::write` calls.',
      '',
      '```rust',
      'std::fs::write("demo-lab.txt", b"ok")?;',
      '```',
      '',
      'Math: $fs = write + 1$',
      '',
      '```mermaid',
      'flowchart LR',
      '  A["fs::write"] --> B["atomic_write_bytes"]',
      '```',
    ].join('\n');

    const onClear = vi.fn();
    const { container, rerender } = render(
      <MarkdownView
        content={md}
        highlightQuery="fs::write"
        highlightDocId="doc-1"
        onClearHighlight={onClear}
      />
    );

    await waitFor(() => {
      expect(screen.getByTestId('doc-highlight-bar')).toHaveTextContent('1 / 2');
    });

    const marks = container.querySelectorAll('mark[data-search-hit="true"]');
    expect(marks).toHaveLength(2);
    expect(marks[0]).toHaveAttribute('data-hit-active', 'true');
    expect(marks[1]).not.toHaveAttribute('data-hit-active');
    expect(scrollIntoViewMock).toHaveBeenCalledTimes(1);

    // KaTeX math subtree must not contain highlight marks
    expect(container.querySelectorAll('.katex mark[data-search-hit="true"]')).toHaveLength(0);

    // Jump to next match (2 / 2) and wrap around back to (1 / 2)
    fireEvent.click(screen.getByLabelText('Next match'));
    expect(screen.getByTestId('doc-highlight-bar')).toHaveTextContent('2 / 2');
    expect(marks[1]).toHaveAttribute('data-hit-active', 'true');
    expect(scrollIntoViewMock).toHaveBeenCalledTimes(2);

    // Background SSE rerender with same docIdentity + query MUST NOT reset active index or re-scroll!
    rerender(
      <MarkdownView
        content={md + '\n\nUnrelated SSE update'}
        highlightQuery="fs::write"
        highlightDocId="doc-1"
        onClearHighlight={onClear}
      />
    );
    expect(screen.getByTestId('doc-highlight-bar')).toHaveTextContent('2 / 2');
    expect(scrollIntoViewMock).toHaveBeenCalledTimes(2);

    fireEvent.click(screen.getByLabelText('Previous match'));
    expect(screen.getByTestId('doc-highlight-bar')).toHaveTextContent('1 / 2');

    fireEvent.click(screen.getByLabelText('Clear search highlight'));
    expect(onClear).toHaveBeenCalledTimes(1);
  });

  it('safely renders HTML/JSON source lines in RawSourceViewer and highlights embedded script JSON hits', () => {
    const htmlPayload = [
      '<!DOCTYPE html>',
      '<html><body><script>',
      'const DATA = {"replacement":"Use atomic_write_bytes instead of direct fs::write","methods":["std::fs::write"]};',
      '</script></body></html>',
    ].join('\n');

    const { container } = render(
      <RawSourceViewer content={htmlPayload} highlightQuery="fs::write" highlightDocId="cockpit" />
    );

    expect(screen.getByTestId('doc-highlight-bar')).toHaveTextContent('1 / 2');
    expect(container.querySelectorAll('mark[data-search-hit="true"]')).toHaveLength(2);
    expect(container.querySelectorAll('script')).toHaveLength(0);
    expect(scrollIntoViewMock).toHaveBeenCalledTimes(1);
  });

  it('opens HTML refs directly in Raw mode and offers raw fallback switch for Markdown refs with stripped HTML matches', () => {
    const htmlRef = {
      id: 'ref_html',
      workstream_id: 'ws_1',
      name: 'architecture-cockpit-html',
      description: 'Generated HTML cockpit',
      kind: 'reference',
      content_bytes: 180,
      created_at: '2026-01-16T00:00:00Z',
      updated_at: '2026-01-16T00:00:00Z',
      content_md: '<!DOCTYPE html><script>const x = "fs::write";</script>',
    };

    const { rerender } = render(
      <WorkstreamRefsTab
        refsTotal={2}
        refQuery=""
        refPage={0}
        refsList={[htmlRef]}
        refsListTotal={1}
        activeRef={htmlRef}
        highlightQuery="fs::write"
        onQueryChange={vi.fn()}
        onPageChange={vi.fn()}
        onOpenRef={vi.fn()}
        onClearActiveRef={vi.fn()}
      />
    );

    expect(screen.getByTestId('raw-source-viewer')).toBeInTheDocument();
    expect(screen.getByTestId('doc-highlight-bar')).toHaveTextContent('1 / 1');

    // Switch to a Markdown ref whose only match lives inside stripped raw HTML -> banner offers 1-click switch to Raw
    const mdRef = {
      ...htmlRef,
      id: 'ref_md',
      name: 'notes.md',
      content_md: '# Notes\n\n<script>const hidden = "fs::write";</script>\n\nPlain summary.',
    };

    rerender(
      <WorkstreamRefsTab
        refsTotal={2}
        refQuery=""
        refPage={0}
        refsList={[htmlRef, mdRef]}
        refsListTotal={2}
        activeRef={mdRef}
        highlightQuery="fs::write"
        onQueryChange={vi.fn()}
        onPageChange={vi.fn()}
        onOpenRef={vi.fn()}
        onClearActiveRef={vi.fn()}
      />
    );

    expect(screen.queryByTestId('raw-source-viewer')).not.toBeInTheDocument();
    const switchBtn = screen.getByRole('button', { name: /Matched in raw source \(1\)/i });
    fireEvent.click(switchBtn);
    expect(screen.getByTestId('raw-source-viewer')).toBeInTheDocument();
    expect(screen.getByTestId('doc-highlight-bar')).toHaveTextContent('1 / 1');
  });

  it('preserves active mark inside links across rerenders, recomputes counts on same-length edits, and evaluates fallback against visible text only', async () => {
    const onNavigate = vi.fn();
    const { container, rerender } = render(
      <MarkdownView
        content="Visit [fs::write guide](https://example.com) and check `fs::write`."
        highlightQuery="fs::write"
        highlightDocId="link-doc"
        onNavigateRelative={onNavigate}
      />
    );

    await waitFor(() => {
      expect(screen.getByTestId('doc-highlight-bar')).toHaveTextContent('1 / 2');
    });
    expect(container.querySelectorAll('mark[data-search-hit="true"]')[0]).toHaveAttribute(
      'data-hit-active',
      'true'
    );

    // Rerender with an identical-length string where the first match disappears -> count MUST recompute!
    rerender(
      <MarkdownView
        content="Visit [xx::xxxxx guide](https://example.com) and check `fs::write`."
        highlightQuery="fs::write"
        highlightDocId="link-doc"
        onNavigateRelative={onNavigate}
      />
    );
    await waitFor(() => {
      expect(screen.getByTestId('doc-highlight-bar')).toHaveTextContent('1 / 1');
    });
    expect(container.querySelectorAll('mark[data-search-hit="true"]')[0]).toHaveAttribute(
      'data-hit-active',
      'true'
    );

    // Hidden link href containing exact "fs::write" must NOT block token fallback on visible text "fs helpers and write path"
    rerender(
      <MarkdownView
        content="[guide](https://example.com/fs::write) explains fs helpers and write path."
        highlightQuery="fs::write"
        highlightDocId="fallback-doc"
        onNavigateRelative={onNavigate}
      />
    );
    await waitFor(() => {
      expect(screen.getByTestId('doc-highlight-bar')).toHaveTextContent('1 / 2');
      expect(screen.getByTestId('doc-highlight-bar')).toHaveTextContent('token match');
    });
  });
});
