import { useEffect, useState } from 'react';
import { Code2, Maximize2, Minimize2, RotateCcw, ZoomIn, ZoomOut } from 'lucide-react';
import { useMermaidSvg } from './mermaidRuntime';

interface MermaidExpandedModalProps {
  svg: string;
  zoom: number;
  onZoomChange: (next: (prev: number) => number) => void;
  onResetZoom: () => void;
  onClose: () => void;
}

function MermaidExpandedModal({
  svg,
  zoom,
  onZoomChange,
  onResetZoom,
  onClose,
}: MermaidExpandedModalProps) {
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.isComposing) {
        e.preventDefault();
        e.stopImmediatePropagation();
        onClose();
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [onClose]);

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Expanded Mermaid diagram"
      data-testid="mermaid-modal"
      className="fixed inset-0 z-50 flex flex-col bg-black/75 p-4 backdrop-blur-xs"
    >
      <div className="mb-2 flex items-center justify-between rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-4 py-2 text-xs">
        <span className="font-semibold text-[var(--ink-primary)]">Mermaid Diagram</span>
        <div className="flex items-center gap-1.5">
          <button
            type="button"
            aria-label="Modal zoom out"
            onClick={() => onZoomChange((z) => Math.max(50, z - 25))}
            className="rounded p-1 hover:bg-[var(--bg-subtle)]"
          >
            <ZoomOut className="h-4 w-4" />
          </button>
          <button
            type="button"
            aria-label="Modal reset zoom"
            onClick={onResetZoom}
            className="inline-flex items-center gap-1 rounded px-2 py-1 hover:bg-[var(--bg-subtle)]"
          >
            <RotateCcw className="h-3.5 w-3.5" />
            <span className="font-mono-code">{zoom}%</span>
          </button>
          <button
            type="button"
            aria-label="Modal zoom in"
            onClick={() => onZoomChange((z) => Math.min(250, z + 25))}
            className="rounded p-1 hover:bg-[var(--bg-subtle)]"
          >
            <ZoomIn className="h-4 w-4" />
          </button>
          <button
            type="button"
            aria-label="Close expanded diagram"
            onClick={onClose}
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
            dangerouslySetInnerHTML={{ __html: svg }}
          />
        </div>
      </div>
    </div>
  );
}

export function MermaidDiagram({ code }: { code: string }) {
  const { activeSvg, errorMsg } = useMermaidSvg(code);
  const [zoom, setZoom] = useState<number>(100);
  const [showSource, setShowSource] = useState<boolean>(false);
  const [expanded, setExpanded] = useState<boolean>(false);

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
            {!errorMsg && (
              <button
                type="button"
                onClick={() => setShowSource((s) => !s)}
                className="inline-flex items-center gap-1 rounded px-2 py-0.5 hover:bg-[var(--bg-canvas)] hover:text-[var(--ink-primary)]"
              >
                <Code2 className="h-3 w-3" />
                <span>{showSource ? 'Diagram' : 'Source'}</span>
              </button>
            )}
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
        <MermaidExpandedModal
          svg={activeSvg}
          zoom={zoom}
          onZoomChange={setZoom}
          onResetZoom={() => setZoom(100)}
          onClose={() => setExpanded(false)}
        />
      )}
    </>
  );
}
