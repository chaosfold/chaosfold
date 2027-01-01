import { useEffect, useRef, useState } from 'react';
import { AlertTriangle, Check, Copy } from 'lucide-react';
import { APP_NAME, CLI_BIN } from '../branding';
import { copyTextWithFallback } from '../lib/clipboard';
import type { UpgradeRequiredInfo } from '../types';

interface UpgradeRequiredBannerProps {
  items: UpgradeRequiredInfo[];
}

const UPDATE_CMD = `${CLI_BIN} update`;

function formatLayerLabel(layer: UpgradeRequiredInfo['layer']): string {
  switch (layer) {
    case 'sync_protocol':
      return 'sync protocol';
    case 'snapshot':
      return 'snapshot format';
    case 'oplog':
      return 'oplog schema';
    case 'wal_batch':
      return 'WAL batch format';
    case 'sqlite_projection':
      return 'local cache schema';
  }
}

export function UpgradeRequiredBanner({ items }: UpgradeRequiredBannerProps) {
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

  if (items.length === 0) return null;

  const hasLocal = items.some((i) => i.source === 'local');
  const spaces = Array.from(
    new Set(items.map((i) => i.space_id?.trim() || 'default'))
  );
  const primary = items[0];
  const minVer = items.find((i) => i.min_cli_version)?.min_cli_version ?? null;
  const supportedText = primary.supported_versions.join(', ');

  const handleCopy = () => {
    const reqId = ++copyReqIdRef.current;
    void copyTextWithFallback(UPDATE_CMD).then((ok) => {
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
      role="alert"
      aria-label="Upgrade required notice"
      className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-amber-500/35 bg-amber-500/12 px-3 py-1.5 text-xs text-amber-950 dark:text-amber-200"
    >
      <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-2 gap-y-1">
        <span className="inline-flex shrink-0 items-center gap-1 rounded-md border border-amber-500/40 bg-amber-500/15 px-1.5 py-0.5 text-[11px] font-semibold text-amber-800 dark:text-amber-300">
          <AlertTriangle className="h-3 w-3" />
          Upgrade Required
        </span>
        <span className="leading-snug text-[var(--ink-secondary)]">
          {spaces.length === 1 ? (
            <>
              Space{' '}
              <code className="font-mono-code rounded bg-[var(--bg-surface)] px-1 py-0.5 text-[11px]">
                {spaces[0]}
              </code>
            </>
          ) : (
            <>
              Spaces{' '}
              <code className="font-mono-code rounded bg-[var(--bg-surface)] px-1 py-0.5 text-[11px]">
                {spaces.join(', ')}
              </code>
            </>
          )}{' '}
          uses newer {formatLayerLabel(primary.layer)} v{primary.observed_v} (this {APP_NAME}{' '}
          supports [{supportedText}]
          {minVer ? `; requires >= ${minVer}` : ''}).{' '}
          {hasLocal
            ? 'Newer local storage cannot be opened safely by this version.'
            : 'Local offline reads/writes continue working while remote sync is paused.'}{' '}
          Run{' '}
          <code className="font-mono-code rounded bg-[var(--bg-surface)] px-1 py-0.5 text-[11px]">
            {UPDATE_CMD}
          </code>{' '}
          to upgrade and resume.
        </span>
      </div>
      <div className="flex shrink-0 items-center gap-1.5">
        <button
          type="button"
          onClick={handleCopy}
          className="inline-flex items-center gap-1 rounded-md border border-amber-500/40 bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] font-medium text-amber-800 hover:border-amber-500 dark:text-amber-300"
        >
          {copyState === 'copied' ? <Check className="h-3 w-3" /> : <Copy className="h-3 w-3" />}
          {copyState === 'copied'
            ? 'Copied'
            : copyState === 'failed'
              ? 'Copy failed'
              : `Copy \`${UPDATE_CMD}\``}
        </button>
      </div>
    </div>
  );
}
