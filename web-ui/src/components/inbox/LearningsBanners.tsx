import { Check, Copy, Sparkles } from 'lucide-react';
import { CLI_BIN } from '../../branding';

export const DREAM_COMMAND = '/chaosfold-dream';

export function LearningsDreamBanner({
  loaded,
  loadFailed,
  totalLearningsAll,
  inboxAuthoritativelyClear,
  copying,
  copied,
  onCopyDream,
}: {
  loaded: boolean;
  loadFailed: boolean;
  totalLearningsAll: number;
  inboxAuthoritativelyClear: boolean;
  copying: boolean;
  copied: boolean;
  onCopyDream: () => void;
}) {
  if (loaded && !loadFailed && totalLearningsAll === 0) {
    return (
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-4 py-3 text-xs">
        <div className="flex min-w-0 flex-1 items-start gap-2.5">
          <Sparkles className="mt-0.5 h-4 w-4 shrink-0 text-[var(--ink-muted)]" />
          <div className="min-w-0">
            <div className="font-medium text-[var(--ink-primary)]">
              Automatic Learning Capture &amp; Dream Consolidation
            </div>
            <p className="mt-0.5 text-[11px] text-[var(--ink-muted)]">
              Once connected agents capture corrections or pitfalls here, run{' '}
              <code className="font-mono-code font-semibold text-[var(--ink-secondary)]">
                {DREAM_COMMAND}
              </code>{' '}
              in Claude Code, Codex, Cursor, Antigravity, or any connected agent to cluster and
              distill them into the Memory Graph.
            </p>
          </div>
        </div>
        <button
          type="button"
          disabled={copying}
          onClick={onCopyDream}
          className="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-[11px] font-medium text-[var(--ink-secondary)] hover:border-indigo-400 hover:text-[var(--ink-primary)] disabled:cursor-not-allowed disabled:opacity-50"
        >
          {copied ? <Check className="h-3.5 w-3.5 text-emerald-500" /> : <Copy className="h-3.5 w-3.5" />}
          {copied ? 'Copied /chaosfold-dream' : 'Copy /chaosfold-dream'}
        </button>
      </div>
    );
  }
  if (loaded && !loadFailed && inboxAuthoritativelyClear) {
    return (
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-4 py-3 text-xs">
        <div className="flex min-w-0 flex-1 items-start gap-2.5">
          <Sparkles className="mt-0.5 h-4 w-4 shrink-0 text-emerald-500" />
          <div className="min-w-0">
            <div className="font-medium text-[var(--ink-primary)]">Learning inbox is clear</div>
            <p className="mt-0.5 text-[11px] text-[var(--ink-muted)]">
              No pending inbox learnings awaiting consolidation. Run{' '}
              <code className="font-mono-code font-semibold text-[var(--ink-secondary)]">
                {DREAM_COMMAND}
              </code>{' '}
              anytime to consolidate new captures or cold transcripts into the Memory Graph.
            </p>
          </div>
        </div>
        <button
          type="button"
          disabled={copying}
          onClick={onCopyDream}
          className="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-1.5 text-[11px] font-medium text-[var(--ink-secondary)] hover:border-indigo-400 hover:text-[var(--ink-primary)] disabled:cursor-not-allowed disabled:opacity-50"
        >
          {copied ? <Check className="h-3.5 w-3.5 text-emerald-500" /> : <Copy className="h-3.5 w-3.5" />}
          {copied ? 'Copied /chaosfold-dream' : 'Copy /chaosfold-dream'}
        </button>
      </div>
    );
  }
  return (
    <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-indigo-500/25 bg-indigo-500/8 px-4 py-3 text-xs">
      <div className="flex min-w-0 flex-1 items-start gap-2.5">
        <Sparkles className="mt-0.5 h-4 w-4 shrink-0 text-indigo-500" />
        <div className="min-w-0">
          <div className="font-semibold text-[var(--ink-primary)]">
            Consolidate inbox learnings with your coding agent
          </div>
          <p className="mt-0.5 text-[11px] text-[var(--ink-secondary)]">
            Run <code className="font-mono-code font-semibold">{DREAM_COMMAND}</code> in Claude
            Code, Codex, Cursor, Antigravity, or any connected agent to cluster and distill raw
            learnings into the Memory Graph with full codebase context, or archive outdated items
            here.
          </p>
        </div>
      </div>
      <button
        type="button"
        disabled={copying}
        onClick={onCopyDream}
        className="inline-flex shrink-0 items-center gap-1.5 rounded-lg bg-indigo-600 px-3 py-1.5 text-[11px] font-medium text-white hover:bg-indigo-500 disabled:cursor-not-allowed disabled:opacity-50"
      >
        {copied ? <Check className="h-3.5 w-3.5" /> : <Copy className="h-3.5 w-3.5" />}
        {copied ? 'Copied /chaosfold-dream' : 'Copy /chaosfold-dream'}
      </button>
    </div>
  );
}

export function LearningsZeroStateCard() {
  return (
    <div className="rounded-2xl border border-dashed border-[var(--border-hairline)] bg-[var(--bg-surface)]/55 px-6 py-9 text-center text-xs text-[var(--ink-secondary)]">
      <div className="mx-auto inline-flex items-center gap-1.5 rounded-full bg-amber-500/10 px-2.5 py-0.5 text-[11px] font-medium text-amber-700 dark:text-amber-300">
        <Sparkles className="h-3 w-3" /> Agent-First Learning Inbox
      </div>
      <p className="mt-2.5 text-sm font-medium text-[var(--ink-primary)]">
        No learnings captured yet
      </p>
      <p className="mx-auto mt-1.5 max-w-md text-[11px] leading-relaxed text-[var(--ink-muted)]">
        Corrections, non-trivial pitfalls, and reusable engineering observations captured by your
        coding agents via <code className="font-mono-code">{CLI_BIN} learning capture</code> appear
        here automatically for review and Dream consolidation.
      </p>
    </div>
  );
}
