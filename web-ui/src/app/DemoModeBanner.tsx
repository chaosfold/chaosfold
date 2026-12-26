import { useEffect, useRef, useState } from 'react';
import { Check, Copy, Sparkles, X } from 'lucide-react';
import { CLI_BIN, HOME_DIR_NAME } from '../branding';
import { copyTextWithFallback } from '../components/views/viewFormatters';

interface DemoModeBannerProps {
  onDismiss: () => void;
}

const DEMO_INSTALL_CMD = `${CLI_BIN} install --claude --codex --cursor --antigravity`;

export function DemoModeBanner({ onDismiss }: DemoModeBannerProps) {
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'failed'>('idle');
  const timerRef = useRef<number | null>(null);
  const mountedRef = useRef(true);
  const copyReqIdRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
    };
  }, []);

  const handleCopy = () => {
    const reqId = ++copyReqIdRef.current;
    void copyTextWithFallback(DEMO_INSTALL_CMD).then((ok) => {
      if (!mountedRef.current || reqId !== copyReqIdRef.current) return;
      setCopyState(ok ? 'copied' : 'failed');
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
      timerRef.current = window.setTimeout(() => {
        setCopyState('idle');
        timerRef.current = null;
      }, 1800);
    });
  };

  return (
    <div
      role="region"
      aria-label="Sandbox demo notice"
      className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-indigo-500/25 bg-indigo-500/10 px-3 py-1.5 text-xs text-indigo-950 dark:text-indigo-200"
    >
      <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-2 gap-y-1">
        <span className="inline-flex shrink-0 items-center gap-1 rounded-md border border-indigo-500/30 bg-indigo-500/15 px-1.5 py-0.5 text-[11px] font-semibold text-indigo-700 dark:text-indigo-300">
          <Sparkles className="h-3 w-3" />
          Sandbox Demo
        </span>
        <span className="leading-snug text-[var(--ink-secondary)]">
          Isolated preview (zero changes to{' '}
          <code className="font-mono-code rounded bg-[var(--bg-surface)] px-1 py-0.5 text-[11px]">
            ~/{HOME_DIR_NAME}
          </code>
          ). Ready for your real projects? Press{' '}
          <kbd className="font-mono-code rounded border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-1 py-0.5 text-[11px]">
            Ctrl-C
          </kbd>{' '}
          in the demo terminal to exit, run{' '}
          <code className="font-mono-code rounded bg-[var(--bg-surface)] px-1 py-0.5 text-[11px]">
            {DEMO_INSTALL_CMD}
          </code>{' '}
          <em>(pick the agents you use)</em>, work normally with your agent, then run{' '}
          <code className="font-mono-code rounded bg-[var(--bg-surface)] px-1 py-0.5 text-[11px]">
            {CLI_BIN} ui --open
          </code>{' '}
          — your real Workstreams, Todos, Memory Graph, Views &amp; Daily Logs will populate there
          automatically.
        </span>
      </div>
      <div className="flex shrink-0 items-center gap-1.5">
        <button
          type="button"
          onClick={handleCopy}
          className="inline-flex items-center gap-1 rounded-md border border-indigo-500/35 bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] font-medium text-indigo-700 hover:border-indigo-500 dark:text-indigo-300"
        >
          {copyState === 'copied' ? <Check className="h-3 w-3" /> : <Copy className="h-3 w-3" />}
          {copyState === 'copied'
            ? 'Copied'
            : copyState === 'failed'
              ? 'Copy failed'
              : 'Copy install'}
        </button>
        <button
          type="button"
          onClick={onDismiss}
          aria-label="Dismiss sandbox demo banner"
          className="rounded-md p-1 text-[var(--ink-muted)] hover:bg-indigo-500/15 hover:text-[var(--ink-primary)]"
        >
          <X className="h-3.5 w-3.5" />
        </button>
      </div>
    </div>
  );
}
