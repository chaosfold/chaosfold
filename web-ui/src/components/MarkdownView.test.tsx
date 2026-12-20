import { createElement } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import {
  clearMermaidCacheForTests,
  extractMermaidCode,
  MarkdownPre,
  MarkdownView,
} from './MarkdownView';

const mermaidInitializeMock = vi.fn();
const mermaidRenderMock = vi.fn();

vi.mock('mermaid', () => ({
  default: {
    initialize: (...args: unknown[]) => mermaidInitializeMock(...args),
    render: (...args: unknown[]) => mermaidRenderMock(...args),
  },
}));

describe('MarkdownView', () => {
  beforeEach(() => {
    clearMermaidCacheForTests();
    document.documentElement.classList.remove('dark');
    mermaidInitializeMock.mockReset();
    mermaidRenderMock.mockReset();
    mermaidRenderMock.mockImplementation(async (id: string, code: string) => ({
      svg: `<svg id="${id}" data-rendered="true"><text>${code.split('\n')[0]}</text></svg>`,
    }));
  });

  it('renders fallback text when content is empty', () => {
    render(<MarkdownView content="" />);
    expect(screen.getByText('No content yet.')).toBeInTheDocument();
  });

  it('renders plain markdown without frontmatter and respects custom className', () => {
    const { container } = render(
      <MarkdownView content={'# Hello World\n\nSome **bold** text'} className="custom-cls" />
    );
    expect(container.firstChild).toHaveClass('custom-cls');
    expect(screen.getByText('Hello World')).toBeInTheDocument();
    expect(screen.getByText('bold')).toBeInTheDocument();
  });

  it('treats unclosed frontmatter delimiter as regular markdown body', () => {
    render(<MarkdownView content={'---\ntitle: Unclosed'} />);
    expect(screen.queryByText('Structured Document Metadata')).not.toBeInTheDocument();
    expect(screen.getByText(/title: Unclosed/)).toBeInTheDocument();
  });

  it('parses YAML frontmatter with CRLF, comments, lists, empty/bracket values, quoted values, and trailing body', () => {
    const doc = [
      '---',
      '# comment line',
      '',
      '- list item ignored',
      'no_colon_line',
      ': missing_key',
      'empty_val:',
      'empty_arr: []',
      'name: "chaosfold"',
      "description: 'Structured memory skill'",
      '---',
      'Actual body paragraph',
    ].join('\r\n');
    render(<MarkdownView content={doc} />);
    expect(screen.getByText('Structured Document Metadata')).toBeInTheDocument();
    expect(screen.getByText('name')).toBeInTheDocument();
    expect(screen.getByText('chaosfold')).toBeInTheDocument();
    expect(screen.getByText('description')).toBeInTheDocument();
    expect(screen.getByText('Structured memory skill')).toBeInTheDocument();
    expect(screen.getByText('Actual body paragraph')).toBeInTheDocument();
  });

  it('handles frontmatter with no trailing newline after closing delimiter and empty body', () => {
    const doc = '---\nkey: val\n---';
    render(<MarkdownView content={doc} />);
    expect(screen.getByText('key')).toBeInTheDocument();
    expect(screen.getByText('val')).toBeInTheDocument();
    expect(screen.getByText('No content yet.')).toBeInTheDocument();
  });

  it('preserves horizontal rules without stripping content when parseFrontmatter is false', () => {
    const chatTurn = [
      '---',
      '',
      '### 5. Recommended Phases',
      '',
      '- **Phase 1**: `config.toml`',
      '- [External Docs](https://example.com/docs) and [Jump](#overview)',
      '',
      '---',
      '',
      '> Ready to implement.',
    ].join('\r\n');
    const { container } = render(<MarkdownView content={chatTurn} parseFrontmatter={false} />);
    expect(screen.queryByText('Structured Document Metadata')).not.toBeInTheDocument();
    expect(
      screen.getByRole('heading', { level: 3, name: '5. Recommended Phases' })
    ).toBeInTheDocument();
    expect(screen.getByText('Phase 1')).toBeInTheDocument();
    expect(screen.getByText('config.toml')).toBeInTheDocument();
    expect(screen.getByText('Ready to implement.')).toBeInTheDocument();
    expect(container.querySelectorAll('hr').length).toBe(2);
    const extLink = screen.getByRole('link', { name: 'External Docs' });
    expect(extLink).toHaveAttribute('target', '_blank');
    expect(extLink).toHaveAttribute('rel', 'noopener noreferrer');
    const localLink = screen.getByRole('link', { name: 'Jump' });
    expect(localLink).not.toHaveAttribute('target');
    expect(localLink).not.toHaveAttribute('rel');
  });

  it('renders KaTeX inline and display math ($...$, $$...$$, \\(...\\), \\[...\\]) while preserving currency and code blocks', () => {
    const mathDoc = [
      'Standalone cost is $100.',
      '',
      'Budget rose from $42.5M to $150M (range $80-$120, escaped \\$99, spaced $ 50, inline $$a$$ mid-line $x + \\$1 = y$$$z$$).',
      '',
      'Inline math $E = mc^2$, $1 + 1 = 2$, and LaTeX inline \\(\\alpha + \\beta = 1\\) with end-of-line $a=1$',
      '',
      'Single-line display: $$x^2 + y^2 = z^2$$',
      '',
      'Multi-line display:',
      '$$',
      'L_{\\text{avg}} = \\frac{N_1}{N} L_1 + \\frac{N_2}{N} L_2',
      '$$',
      '',
      'Bracket display:',
      '\\[',
      'T_{\\text{total}} = T_{\\text{net}} + T_{\\text{cpu}} - T_{\\text{cache}}',
      '\\]',
      '',
      'Inline code `\\(not_math\\)` and fenced code:',
      '```python',
      'formula = "\\[raw_code\\] $$raw$$"',
      '```',
    ].join('\n');

    const { container } = render(<MarkdownView content={mathDoc} />);
    expect(
      screen.getByText(/Budget rose from \$42\.5M to \$150M \(range \$80-\$120/)
    ).toBeInTheDocument();
    expect(container.querySelectorAll('.katex').length).toBeGreaterThanOrEqual(6);
    expect(container.querySelectorAll('.katex-display').length).toBeGreaterThanOrEqual(3);
    expect(screen.getByText('\\(not_math\\)')).toBeInTheDocument();
    expect(screen.getByText(/formula =/)).toBeInTheDocument();
  });

  it('renders Mermaid diagrams, caches across SSE re-renders, reacts to dark mode, and supports zoom/source/expand modal', async () => {
    const diagramDoc = [
      '```mermaid',
      'flowchart TD',
      '  Pool["Cache Node Pool 32GB"] --> Cloud["Cloud Compute Node"]',
      '```',
      '',
      '```rust',
      'fn keep_regular_pre() {}',
      '```',
    ].join('\n');

    const { rerender } = render(<MarkdownView content={diagramDoc} />);
    await waitFor(() => {
      expect(screen.getByTestId('mermaid-diagram')).toBeInTheDocument();
    });
    expect(mermaidInitializeMock).toHaveBeenCalledWith(
      expect.objectContaining({ theme: 'default', securityLevel: 'strict' })
    );
    expect(mermaidRenderMock).toHaveBeenCalledTimes(1);
    expect(screen.getByText('fn keep_regular_pre() {}')).toBeInTheDocument();

    // Zoom in, zoom out, reset zoom, source toggle, and fullscreen modal controls
    fireEvent.click(screen.getByLabelText('Zoom in diagram'));
    expect(screen.getByRole('button', { name: 'Reset diagram zoom' })).toHaveTextContent('125%');
    fireEvent.click(screen.getByLabelText('Zoom out diagram'));
    expect(screen.getByRole('button', { name: 'Reset diagram zoom' })).toHaveTextContent('100%');
    fireEvent.click(screen.getByLabelText('Zoom out diagram'));
    expect(screen.getByRole('button', { name: 'Reset diagram zoom' })).toHaveTextContent('75%');
    fireEvent.click(screen.getByLabelText('Reset diagram zoom'));
    expect(screen.getByRole('button', { name: 'Reset diagram zoom' })).toHaveTextContent('100%');

    fireEvent.click(screen.getByRole('button', { name: 'Source' }));
    expect(screen.getByText(/Cache Node Pool/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Diagram' }));
    expect(screen.getByTestId('mermaid-diagram')).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText('Expand diagram'));
    expect(screen.getByTestId('mermaid-modal')).toBeInTheDocument();
    fireEvent.click(screen.getByLabelText('Modal zoom in'));
    fireEvent.click(screen.getByLabelText('Modal zoom out'));
    fireEvent.click(screen.getByLabelText('Modal zoom in'));
    fireEvent.click(screen.getByLabelText('Modal reset zoom'));
    fireEvent.click(screen.getByLabelText('Close expanded diagram'));
    expect(screen.queryByTestId('mermaid-modal')).not.toBeInTheDocument();

    // SSE re-render / remount with identical code & theme hits synchronous cache without calling mermaid.render again
    rerender(<MarkdownView content={diagramDoc + '\n\nUpdated prose'} />);
    expect(screen.getByText('Updated prose')).toBeInTheDocument();
    expect(mermaidRenderMock).toHaveBeenCalledTimes(1);

    const freshMount = render(<MarkdownView content={diagramDoc} />);
    expect(freshMount.getAllByTestId('mermaid-diagram').length).toBeGreaterThanOrEqual(1);
    expect(mermaidRenderMock).toHaveBeenCalledTimes(1);
    freshMount.unmount();

    // Toggling `.dark` on <html> triggers MutationObserver -> re-renders in dark theme, then switching back hits light cache!
    await act(async () => {
      document.documentElement.classList.add('dark');
    });
    await waitFor(() => {
      expect(mermaidRenderMock).toHaveBeenCalledTimes(2);
    });
    expect(mermaidInitializeMock).toHaveBeenLastCalledWith(
      expect.objectContaining({ theme: 'dark' })
    );

    await act(async () => {
      document.documentElement.classList.remove('dark');
    });
    expect(mermaidRenderMock).toHaveBeenCalledTimes(2);
  });

  it('handles Mermaid syntax errors, non-Error rejections, unmount cancellation, and MarkdownPre fallback branches', async () => {
    // 1. Error instance rejection -> graceful diagnostic + raw source fallback
    mermaidRenderMock.mockRejectedValueOnce(new Error('Lexical error on line 2'));
    const { unmount: unmountErr } = render(
      <MarkdownView content={'```mermaid\ninvalid >>> diagram\n```'} />
    );
    await waitFor(() => {
      expect(screen.getByText(/Mermaid syntax error: Lexical error on line 2/)).toBeInTheDocument();
    });
    expect(screen.getByText('invalid >>> diagram')).toBeInTheDocument();
    unmountErr();

    // 2. Non-Error string rejection
    mermaidRenderMock.mockRejectedValueOnce('raw string failure');
    const { unmount: unmountStrErr } = render(
      <MarkdownView content={'```mmd\nbroken_mmd_block\n```'} />
    );
    await waitFor(() => {
      expect(screen.getByText(/Mermaid syntax error: raw string failure/)).toBeInTheDocument();
    });
    unmountStrErr();

    // 3. Unmount before resolve & before reject -> cancelled guard prevents state update on unmounted component
    let resolvePending: ((v: { svg: string }) => void) | undefined;
    mermaidRenderMock.mockImplementationOnce(
      () =>
        new Promise<{ svg: string }>((res) => {
          resolvePending = res;
        })
    );
    const { unmount: unmountPendingOk } = render(
      <MarkdownView content={'```mermaid\nflowchart LR\nA-->B\n```'} />
    );
    expect(screen.getByText('Rendering diagram…')).toBeInTheDocument();
    await waitFor(() => {
      expect(resolvePending).toBeTypeOf('function');
    });
    unmountPendingOk();
    await act(async () => {
      resolvePending!({ svg: '<svg></svg>' });
    });

    let rejectPending: ((e: Error) => void) | undefined;
    mermaidRenderMock.mockImplementationOnce(
      () =>
        new Promise<{ svg: string }>((_, rej) => {
          rejectPending = rej;
        })
    );
    const { unmount: unmountPendingRej } = render(
      <MarkdownView content={'```mermaid\nflowchart LR\nC-->D\n```'} />
    );
    await waitFor(() => {
      expect(rejectPending).toBeTypeOf('function');
    });
    unmountPendingRej();
    await act(async () => {
      rejectPending!(new Error('late error'));
    });

    // 4. Direct helper / edge coverage for non-element pre children, no-lang code fence, and empty mermaid code
    expect(extractMermaidCode('plain text child')).toBeNull();
    expect(extractMermaidCode(createElement('code', {}))).toBeNull();
    expect(extractMermaidCode(createElement('code', { className: 'language-mermaid' }))).toBeNull();
    expect(
      extractMermaidCode(createElement('code', { className: 'language-mermaid' }, '   '))
    ).toBeNull();
    const { container } = render(<MarkdownPre>raw pre text</MarkdownPre>);
    expect(container.querySelector('pre')).toHaveTextContent('raw pre text');
  });
});
