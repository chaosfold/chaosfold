import {
  isValidElement,
  useEffect,
  useState,
  type AnchorHTMLAttributes,
  type HTMLAttributes,
  type ReactNode,
} from 'react';
import { Code2, Maximize2, Minimize2, RotateCcw, ZoomIn, ZoomOut } from 'lucide-react';
import ReactMarkdown from 'react-markdown';
import rehypeKatex from 'rehype-katex';
import remarkGfm from 'remark-gfm';
import remarkMath from 'remark-math';
import 'katex/dist/katex.min.css';

const svgCache = new Map<string, string>();
let renderQueue: Promise<void> = Promise.resolve();
let mermaidSeq = 0;

export function clearMermaidCacheForTests(): void {
  svgCache.clear();
}

function isDocumentDark(): boolean {
  return document.documentElement.classList.contains('dark');
}

function enqueueMermaidRender(code: string, isDark: boolean): Promise<string> {
  const cacheKey = `${isDark ? 'dark' : 'light'}:${code}`;
  const task = renderQueue.then(async () => {
    const mermaidMod = await import('mermaid');
    const mermaid = mermaidMod.default;
    mermaid.initialize({
      startOnLoad: false,
      securityLevel: 'strict',
      suppressErrorRendering: true,
      logLevel: 'fatal',
      theme: isDark ? 'dark' : 'default',
      fontFamily:
        '-apple-system, BlinkMacSystemFont, "Inter", "SF Pro Text", system-ui, "Segoe UI", Roboto, sans-serif',
      flowchart: { htmlLabels: true, curve: 'basis' },
    });
    mermaidSeq += 1;
    const renderId = `wb-mermaid-${mermaidSeq}`;
    const { svg } = await mermaid.render(renderId, code);
    svgCache.set(cacheKey, svg);
    return svg;
  });
  renderQueue = task.then(
    () => undefined,
    () => undefined
  );
  return task;
}

interface MermaidDiagramProps {
  code: string;
}

function MermaidDiagram({ code }: MermaidDiagramProps) {
  const [isDark, setIsDark] = useState<boolean>(isDocumentDark);
  const cacheKey = `${isDark ? 'dark' : 'light'}:${code}`;
  const [rendered, setRendered] = useState<{ key: string; svg: string } | null>(() => {
    const hit = svgCache.get(cacheKey);
    return hit ? { key: cacheKey, svg: hit } : null;
  });
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [zoom, setZoom] = useState<number>(100);
  const [showSource, setShowSource] = useState<boolean>(false);
  const [expanded, setExpanded] = useState<boolean>(false);

  useEffect(() => {
    const root = document.documentElement;
    const observer = new MutationObserver(() => {
      setIsDark(isDocumentDark());
    });
    observer.observe(root, { attributes: true, attributeFilter: ['class'] });
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    const hit = svgCache.get(cacheKey);
    if (hit) {
      setRendered({ key: cacheKey, svg: hit });
      setErrorMsg(null);
      return;
    }
    let cancelled = false;
    setErrorMsg(null);
    enqueueMermaidRender(code, isDark).then(
      (svg) => {
        if (!cancelled) {
          setRendered({ key: cacheKey, svg });
        }
      },
      (err: unknown) => {
        if (!cancelled) {
          setErrorMsg(err instanceof Error ? err.message : String(err));
        }
      }
    );
    return () => {
      cancelled = true;
    };
  }, [code, isDark, cacheKey]);

  const activeSvg = rendered?.key === cacheKey ? rendered.svg : (svgCache.get(cacheKey) ?? null);

  return (
    <>
      <div className="my-3 overflow-hidden rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)]">
        <div className="flex items-center justify-between gap-2 border-b border-[var(--border-hairline)] bg-[var(--bg-subtle)]/70 px-3 py-1.5 text-[11px] text-[var(--ink-muted)]">
          <span className="font-mono-code font-medium tracking-wide uppercase">Mermaid</span>
          <div className="flex items-center gap-1">
            {!errorMsg && !showSource && (
              <>
                <button
                  type="button"
                  aria-label="Zoom out diagram"
                  onClick={() => setZoom((z) => Math.max(50, z - 25))}
                  className="rounded p-1 hover:bg-[var(--bg-canvas)] hover:text-[var(--ink-primary)]"
                >
                  <ZoomOut className="h-3.5 w-3.5" />
                </button>
                <button
                  type="button"
                  aria-label="Reset diagram zoom"
                  onClick={() => setZoom(100)}
                  className="font-mono-code rounded px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-canvas)] hover:text-[var(--ink-primary)]"
                >
                  {zoom}%
                </button>
                <button
                  type="button"
                  aria-label="Zoom in diagram"
                  onClick={() => setZoom((z) => Math.min(250, z + 25))}
                  className="rounded p-1 hover:bg-[var(--bg-canvas)] hover:text-[var(--ink-primary)]"
                >
                  <ZoomIn className="h-3.5 w-3.5" />
                </button>
              </>
            )}
            <button
              type="button"
              onClick={() => setShowSource((s) => !s)}
              className="inline-flex items-center gap-1 rounded px-2 py-0.5 hover:bg-[var(--bg-canvas)] hover:text-[var(--ink-primary)]"
            >
              <Code2 className="h-3 w-3" />
              <span>{showSource ? 'Diagram' : 'Source'}</span>
            </button>
            {!errorMsg && activeSvg && (
              <button
                type="button"
                aria-label="Expand diagram"
                onClick={() => setExpanded(true)}
                className="rounded p-1 hover:bg-[var(--bg-canvas)] hover:text-[var(--ink-primary)]"
              >
                <Maximize2 className="h-3.5 w-3.5" />
              </button>
            )}
          </div>
        </div>

        {errorMsg ? (
          <div className="p-3">
            <div className="mb-2 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2.5 py-1.5 text-xs text-amber-700 dark:text-amber-300">
              Mermaid syntax error: {errorMsg}
            </div>
            <pre>
              <code>{code}</code>
            </pre>
          </div>
        ) : showSource ? (
          <div className="p-3">
            <pre>
              <code>{code}</code>
            </pre>
          </div>
        ) : activeSvg ? (
          <div
            data-testid="mermaid-diagram"
            className={`overflow-x-auto p-4 ${
              zoom === 100 ? 'wb-mermaid-canvas' : 'wb-mermaid-canvas-zoomed'
            }`}
          >
            <div
              style={zoom === 100 ? undefined : { width: `${zoom}%`, minWidth: `${zoom}%` }}
              dangerouslySetInnerHTML={{ __html: activeSvg }}
            />
          </div>
        ) : (
          <div className="px-4 py-6 text-center text-xs text-[var(--ink-muted)]">
            Rendering diagram…
          </div>
        )}
      </div>

      {expanded && activeSvg && (
        <div
          data-testid="mermaid-modal"
          className="fixed inset-0 z-50 flex flex-col bg-black/75 p-4 backdrop-blur-xs"
        >
          <div className="mb-2 flex items-center justify-between rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-4 py-2 text-xs">
            <span className="font-semibold text-[var(--ink-primary)]">Mermaid Diagram</span>
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                aria-label="Modal zoom out"
                onClick={() => setZoom((z) => Math.max(50, z - 25))}
                className="rounded p-1 hover:bg-[var(--bg-subtle)]"
              >
                <ZoomOut className="h-4 w-4" />
              </button>
              <button
                type="button"
                aria-label="Modal reset zoom"
                onClick={() => setZoom(100)}
                className="inline-flex items-center gap-1 rounded px-2 py-1 hover:bg-[var(--bg-subtle)]"
              >
                <RotateCcw className="h-3.5 w-3.5" />
                <span className="font-mono-code">{zoom}%</span>
              </button>
              <button
                type="button"
                aria-label="Modal zoom in"
                onClick={() => setZoom((z) => Math.min(250, z + 25))}
                className="rounded p-1 hover:bg-[var(--bg-subtle)]"
              >
                <ZoomIn className="h-4 w-4" />
              </button>
              <button
                type="button"
                aria-label="Close expanded diagram"
                onClick={() => setExpanded(false)}
                className="ml-2 inline-flex items-center gap-1 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-subtle)] px-2.5 py-1 font-medium text-[var(--ink-primary)]"
              >
                <Minimize2 className="h-3.5 w-3.5" />
                <span>Close</span>
              </button>
            </div>
          </div>
          <div className="wb-prose flex-1 overflow-auto rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-6">
            <div className={zoom === 100 ? 'wb-mermaid-canvas' : 'wb-mermaid-canvas-zoomed'}>
              <div
                style={zoom === 100 ? undefined : { width: `${zoom}%`, minWidth: `${zoom}%` }}
                dangerouslySetInnerHTML={{ __html: activeSvg }}
              />
            </div>
          </div>
        </div>
      )}
    </>
  );
}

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

function findSingleDollar(line: string, fromIdx: number): number {
  for (let k = fromIdx; k < line.length; k += 1) {
    if (line[k] === '\\') {
      k += 1;
      continue;
    }
    if (line[k] === '$') {
      if (line[k + 1] === '$') {
        k += 1;
        continue;
      }
      return k;
    }
  }
  return -1;
}

function sanitizeLineSingleDollars(line: string): string {
  let out = '';
  let i = 0;
  while (i < line.length) {
    if (line[i] === '\\' && i + 1 < line.length) {
      out += line.slice(i, i + 2);
      i += 2;
      continue;
    }
    if (line[i] === '$' && line[i + 1] === '$') {
      out += '$$';
      i += 2;
      continue;
    }
    if (line[i] === '$') {
      const afterOpen = line[i + 1];
      const closeIdx = afterOpen && !/\s/.test(afterOpen) ? findSingleDollar(line, i + 2) : -1;
      const beforeClose = closeIdx > i + 1 ? line[closeIdx - 1] : ' ';
      const afterClose = closeIdx >= 0 ? line[closeIdx + 1] || '' : '';
      const isValidMath =
        closeIdx > i + 1 && !/\s/.test(beforeClose) && !/^\d$/.test(afterClose);
      if (isValidMath) {
        out += line.slice(i, closeIdx + 1);
        i = closeIdx + 1;
      } else {
        out += '\\$';
        i += 1;
      }
      continue;
    }
    out += line[i];
    i += 1;
  }
  return out;
}

function preprocessMarkdownMath(md: string): string {
  return md
    .split(/(```[\s\S]*?```|~~~[\s\S]*?~~~|`[^`\n]+`)/g)
    .map((segment, idx) => {
      if (idx % 2 === 1) {
        return segment;
      }
      const normalizedBlocks = segment
        .replace(/\\\[([\s\S]+?)\\\]/g, (_, expr: string) => `\n$$\n${expr.trim()}\n$$\n`)
        .replace(/\\\(([^\n]+?)\\\)/g, (_, expr: string) => `$${expr.trim()}$`)
        .replace(
          /(^|[^\n$])\$\$([^\n$]+?)\$\$(?!\$)/g,
          (_, lead: string, expr: string) => `${lead}\n$$\n${expr.trim()}\n$$\n`
        );
      return normalizedBlocks.split('\n').map(sanitizeLineSingleDollars).join('\n');
    })
    .join('');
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

interface ParsedFrontmatter {
  fields: { key: string; value: string }[];
  body: string;
}

function splitYamlFrontmatter(raw: string): ParsedFrontmatter {
  const norm = raw.replace(/\r\n/g, '\n');
  if (!norm.startsWith('---\n')) {
    return { fields: [], body: norm };
  }
  const rest = norm.slice(4);
  const endIdx = rest.indexOf('\n---');
  if (endIdx === -1) {
    return { fields: [], body: norm };
  }
  const fmBlock = rest.slice(0, endIdx);
  let after = rest.slice(endIdx + 4);
  if (after.startsWith('\n')) after = after.slice(1);

  const fields: { key: string; value: string }[] = [];
  for (const line of fmBlock.split('\n')) {
    const t = line.trim();
    if (!t || t.startsWith('#') || t.startsWith('- ')) continue;
    const colon = t.indexOf(':');
    if (colon > 0) {
      const k = t.slice(0, colon).trim();
      const v = t
        .slice(colon + 1)
        .trim()
        .replace(/^['"]|['"]$/g, '');
      if (k && v && v !== '[]') {
        fields.push({ key: k, value: v });
      }
    }
  }
  return { fields, body: after.trim() };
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
