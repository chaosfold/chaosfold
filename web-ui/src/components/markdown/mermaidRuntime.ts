import { useEffect, useState } from 'react';

const svgCache = new Map<string, string>();
let renderQueue: Promise<void> = Promise.resolve();
let mermaidSeq = 0;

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

export function useMermaidSvg(code: string): {
  activeSvg: string | null;
  errorMsg: string | null;
} {
  const [isDark, setIsDark] = useState<boolean>(isDocumentDark);
  const cacheKey = `${isDark ? 'dark' : 'light'}:${code}`;
  const [rendered, setRendered] = useState<{ key: string; svg: string } | null>(() => {
    const hit = svgCache.get(cacheKey);
    return hit ? { key: cacheKey, svg: hit } : null;
  });
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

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
  return { activeSvg, errorMsg };
}
