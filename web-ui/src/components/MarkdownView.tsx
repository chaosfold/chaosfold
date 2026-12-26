import {
  isValidElement,
  type AnchorHTMLAttributes,
  type HTMLAttributes,
  type ReactNode,
} from 'react';
import ReactMarkdown from 'react-markdown';
import rehypeKatex from 'rehype-katex';
import remarkGfm from 'remark-gfm';
import remarkMath from 'remark-math';
import 'katex/dist/katex.min.css';
import { preprocessMarkdownMath, splitYamlFrontmatter } from './markdown/markdownPreprocess';
import { MermaidDiagram } from './markdown/MermaidDiagram';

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

function MarkdownLink(props: AnchorHTMLAttributes<HTMLAnchorElement>) {
  const isExternal = Boolean(props.href && /^https?:\/\//i.test(props.href));
  return (
    <a
      {...props}
      target={isExternal ? '_blank' : undefined}
      rel={isExternal ? 'noopener noreferrer' : undefined}
    />
  );
}

interface MarkdownViewProps {
  content: string;
  className?: string;
  parseFrontmatter?: boolean;
}

export function MarkdownView({
  content,
  className = '',
  parseFrontmatter = true,
}: MarkdownViewProps) {
  const raw = content || '';
  const { fields, body } = parseFrontmatter
    ? splitYamlFrontmatter(raw)
    : { fields: [], body: raw.replace(/\r\n/g, '\n').trim() };
  const processedBody = preprocessMarkdownMath(body || '_No content yet._');

  return (
    <div className={className}>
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
          remarkPlugins={[remarkGfm, remarkMath]}
          rehypePlugins={[[rehypeKatex, { throwOnError: false, strict: 'ignore' }]]}
          components={{ a: MarkdownLink, pre: MarkdownPre }}
        >
          {processedBody}
        </ReactMarkdown>
      </div>
    </div>
  );
}
