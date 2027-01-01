import { Check, Copy, Sparkles, Terminal } from 'lucide-react';
import { CLI_BIN } from '../branding';
import { useGuardedCopy, type GuardedCopyState } from './useGuardedCopy';

const AGENT_WS_PROMPT = 'Start a Chaosfold workstream for this task and log milestones as we go';
const COPY_ID = 'ws-onboarding';

export function WorkstreamsAgentOnboardingCard({
  scopeGen,
  showInstallHint,
  copyState,
}: {
  scopeGen: number;
  showInstallHint: boolean;
  copyState?: GuardedCopyState;
}) {
  const localCopy = useGuardedCopy(scopeGen);
  const copy = copyState ?? localCopy;
  const copied = copy.copiedId === COPY_ID;

  return (
    <div className="rounded-xl border border-dashed border-[var(--border-hairline)] bg-[var(--bg-canvas)]/55 px-5 py-7 text-center text-xs text-[var(--ink-secondary)]">
      <div className="mx-auto inline-flex items-center gap-1.5 rounded-full bg-emerald-500/10 px-2.5 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300">
        <Sparkles className="h-3 w-3" /> Agent-First Workstreams
      </div>
      <p className="mt-2 text-sm font-medium text-[var(--ink-primary)]">
        Workstreams are tracked automatically by your coding agents
      </p>
      <p className="mx-auto mt-1 max-w-md text-[11px] text-[var(--ink-muted)]">
        Connected sessions from Claude Code, Codex, Cursor, Antigravity, and other connected agents
        create and update workstreams, milestones, and guardrails automatically as you build.
      </p>
      {showInstallHint && (
        <div className="mx-auto mt-3 inline-flex max-w-full flex-wrap items-center justify-center gap-1.5 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1.5 text-[11px] text-[var(--ink-secondary)]">
          <Terminal className="h-3.5 w-3.5 shrink-0 text-indigo-500" />
          <span>
            No active host sessions yet — run{' '}
            <code className="font-mono-code whitespace-nowrap font-semibold text-[var(--ink-primary)]">
              {CLI_BIN} install
            </code>{' '}
            to connect your agent hosts.
          </span>
        </div>
      )}
      <div className="mt-3 flex flex-col items-center gap-2">
        <button
          type="button"
          disabled={copy.copying}
          onClick={() => void copy.runCopy(COPY_ID, AGENT_WS_PROMPT, 'prompt')}
          className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-1.5 text-[11px] font-medium text-[var(--ink-primary)] hover:border-indigo-400 disabled:cursor-not-allowed disabled:opacity-50"
        >
          {copied ? <Check className="h-3.5 w-3.5 text-emerald-500" /> : <Copy className="h-3.5 w-3.5" />}
          {copied ? 'Copied prompt' : 'Copy agent prompt to start a workstream'}
        </button>
        {copy.copyError && (
          <span role="alert" className="text-[11px] text-rose-600 dark:text-rose-400">
            {copy.copyError}
          </span>
        )}
      </div>
    </div>
  );
}
