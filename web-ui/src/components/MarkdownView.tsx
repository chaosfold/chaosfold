import {
  isValidElement,
  useMemo,
  useRef,
  type AnchorHTMLAttributes,
  type HTMLAttributes,
  type ReactNode,
} from 'react';
import ReactMarkdown from 'react-markdown';
import rehypeKatex from 'rehype-katex';
import remarkGfm from 'remark-gfm';
import remarkMath from 'remark-math';
import 'katex/dist/katex.min.css';
import { normalizeHighlightQuery } from '../lib/textHighlight';
import { DocumentHighlightBar } from './markdown/DocumentHighlightBar';
import { preprocessMarkdownMath, splitYamlFrontmatter } from './markdown/markdownPreprocess';
import { MermaidDiagram } from './markdown/MermaidDiagram';
import { createRehypeSearchHighlight } from './markdown/rehypeSearchHighlight';
import { useDocumentHighlightNav } from './markdown/useDocumentHighlightNav';

const REMARK_PLUGINS = [remarkGfm, remarkMath];

export function extractMermaidCode(children: ReactNode): string | null {
  if (!isValidElement<{ className?: string; children?: ReactNode }>(children)) {
    return null;
  }
  const cls = children.props.className || '';
  if (!/\blanguage-(?:mermaid|mmd)\b/i.test(cls)) {
    return null;
  }
  const raw = String(children.props.children ?? '').trim();
  return raw || null;
}

export function MarkdownPre({ children, ...props }: HTMLAttributes<HTMLPreElement>) {
  const mermaidCode = extractMermaidCode(children);
  if (mermaidCode) {
    return <MermaidDiagram code={mermaidCode} />;
  }
  return <pre {...props}>{children}</pre>;
}

interface MarkdownLinkProps extends AnchorHTMLAttributes<HTMLAnchorElement> {
  onNavigateRelative?: (href: string) => void;
}

function isRelativeDocHref(href: string): boolean {
  const trimmed = href.trim();
  if (!trimmed || trimmed.startsWith('#')) return false;
  if (/^(?:https?|mailto|tel):/i.test(trimmed)) return false;
  if (trimmed.startsWith('//')) return false;
  return !/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(trimmed);
}

function MarkdownLink({ onNavigateRelative, onClick, children, ...props }: MarkdownLinkProps) {
  const href = props.href ?? '';
  const isExternal = Boolean(href && /^https?:\/\//i.test(href));
  const isRelative = Boolean(href && isRelativeDocHref(href));
  if (isRelative && !onNavigateRelative) {
    return (
      <span
        role="link"
        aria-disabled="true"
        title={`Relative document link unavailable in this viewer: ${href}`}
        className="cursor-not-allowed text-[var(--ink-muted)] underline decoration-dotted"
      >
        {children}
      </span>
    );
  }
  if (isRelative) {
    return (
      <a
        {...props}
        href={undefined}
        role="link"
        tabIndex={0}
        className={`cursor-pointer ${props.className ?? ''}`.trim()}
        onKeyDown={(e) => {
          props.onKeyDown?.(e);
          if ((e.key === 'Enter' || e.key === ' ') && !e.nativeEvent.isComposing) {
            e.preventDefault();
            onNavigateRelative?.(href);
          }
        }}
        onClick={(e) => {
          onClick?.(e);
          e.preventDefault();
          onNavigateRelative?.(href);
        }}
      >
        {children}
      </a>
    );
  }
  return (
    <a
      {...props}
      target={isExternal ? '_blank' : undefined}
      rel={isExternal ? 'noopener noreferrer' : undefined}
      onClick={onClick}
    >
      {children}
    </a>
  );
}

interface MarkdownViewProps {
  content: string;
  className?: string;
  parseFrontmatter?: boolean;
  highlightQuery?: string | null;
  highlightDocId?: string;
  showHighlightBar?: boolean;
  rawFallbackCount?: number;
  onSwitchToRaw?: () => void;
  onClearHighlight?: () => void;
  onNavigateRelative?: (href: string) => void;
}

export function MarkdownView({
  content,
  className = '',
  parseFrontmatter = true,
  highlightQuery,
  highlightDocId = 'markdown',
  showHighlightBar = true,
  rawFallbackCount = 0,
  onSwitchToRaw,
  onClearHighlight,
  onNavigateRelative,
}: MarkdownViewProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const navigateRelativeRef = useRef(onNavigateRelative);
  navigateRelativeRef.current = onNavigateRelative;

  const raw = content || '';
  const { fields, body } = parseFrontmatter
    ? splitYamlFrontmatter(raw)
    : { fields: [], body: raw.replace(/\r\n/g, '\n').trim() };
  const processedBody = preprocessMarkdownMath(body || '_No content yet._');
  const trimmedQuery = normalizeHighlightQuery(highlightQuery);

  const rehypePlugins = useMemo(() => {
    const base: Parameters<typeof ReactMarkdown>[0]['rehypePlugins'] = [
      [rehypeKatex, { throwOnError: false, strict: 'ignore' }],
    ];
    if (trimmedQuery) {
      base.push(createRehypeSearchHighlight(trimmedQuery));
    }
    return base;
  }, [trimmedQuery]);

  // Keep component identities stable so React never remounts <a> subtrees and strips data-hit-active.
  const markdownComponents = useMemo(
    () => ({
      a: (linkProps: AnchorHTMLAttributes<HTMLAnchorElement>) => (
        <MarkdownLink {...linkProps} onNavigateRelative={navigateRelativeRef.current} />
      ),
      pre: MarkdownPre,
    }),
    []
  );

  const highlightNav = useDocumentHighlightNav({
    containerRef,
    highlightQuery: trimmedQuery,
    docIdentity: `md:${highlightDocId}`,
    contentSignature: processedBody,
  });

  return (
    <div ref={containerRef} className={className}>
      {showHighlightBar && trimmedQuery && (
        <DocumentHighlightBar
          query={trimmedQuery}
          matchCount={highlightNav.matchCount}
          activeIndex={highlightNav.activeIndex}
          truncated={highlightNav.truncated}
          isFallback={highlightNav.isFallback}
          rawFallbackCount={rawFallbackCount}
          onPrev={highlightNav.prevMatch}
          onNext={highlightNav.nextMatch}
          onSwitchToRaw={onSwitchToRaw}
          onClear={onClearHighlight}
        />
      )}
      {fields.length > 0 && (
        <div className="mb-4 rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)]/80 px-3.5 py-2.5 text-xs">
          <div className="mb-1.5 text-[10px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
            Structured Document Metadata
          </div>
          <div className="flex flex-wrap gap-2">
            {fields.map((f) => (
              <div
                key={f.key}
                className="inline-flex max-w-full items-baseline gap-1.5 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2.5 py-1"
              >
                <span className="font-mono-code shrink-0 text-[10px] font-semibold text-indigo-600 dark:text-indigo-400">
                  {f.key}
                </span>
                <span className="truncate text-[11px] text-[var(--ink-secondary)]">{f.value}</span>
              </div>
            ))}
          </div>
        </div>
      )}
      <div className="wb-prose">
        <ReactMarkdown
          remarkPlugins={REMARK_PLUGINS}
          rehypePlugins={rehypePlugins}
          components={markdownComponents}
        >
          {processedBody}
        </ReactMarkdown>
      </div>
    </div>
  );
}
