import { WifiOff } from 'lucide-react';
import { APP_NAME, CLI_BIN, HOME_DIR_NAME } from '../branding';
import { ChaosfoldMark } from '../components/ChaosfoldMark';

export function BootingScreen() {
  return (
    <div className="flex h-full items-center justify-center text-sm text-[var(--ink-muted)]">
      Connecting to local {APP_NAME} daemon…
    </div>
  );
}

interface OfflineScreenProps {
  authErr: string | null;
  onRetry: () => void;
}

export function OfflineScreen({ authErr, onRetry }: OfflineScreenProps) {
  return (
    <div className="canvas-dot-grid flex h-full items-center justify-center p-6">
      <div className="w-full max-w-md space-y-4 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-6 shadow-xl">
        <div className="flex items-center gap-2.5">
          <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-amber-500 text-white">
            <WifiOff className="h-5 w-5" />
          </div>
          <div>
            <h1 className="text-base font-bold">{APP_NAME} Daemon Unreachable</h1>
            <p className="text-xs text-[var(--ink-secondary)]">
              Waiting for local daemon or Tailscale tunnel connection
            </p>
          </div>
        </div>
        <p className="text-xs text-rose-600 dark:text-rose-400">{authErr}</p>
        <button
          onClick={onRetry}
          className="w-full rounded-xl bg-indigo-600 py-2 text-xs font-semibold text-white hover:bg-indigo-500"
        >
          Retry Connection
        </button>
      </div>
    </div>
  );
}

interface LockedScreenProps {
  tokenInput: string;
  unlocking?: boolean;
  authErr: string | null;
  onTokenChange: (val: string) => void;
  onUnlock: () => void;
}

export function LockedScreen({
  tokenInput,
  unlocking = false,
  authErr,
  onTokenChange,
  onUnlock,
}: LockedScreenProps) {
  return (
    <div className="canvas-dot-grid flex h-full items-center justify-center p-6">
      <div className="w-full max-w-md space-y-4 rounded-2xl border border-[var(--border-hairline)] bg-[var(--bg-surface)] p-6 shadow-xl">
        <div className="flex items-center gap-2.5">
          <ChaosfoldMark className="h-9 w-9 shrink-0 rounded-xl shadow-xs" />
          <div>
            <h1 className="text-base font-bold">Unlock Local {APP_NAME} Workbench</h1>
            <p className="text-xs text-[var(--ink-secondary)]">
              Protected by localhost DNS-rebinding & HttpOnly session cookie
            </p>
          </div>
        </div>

        <p className="text-xs leading-relaxed text-[var(--ink-secondary)]">
          Run{' '}
          <code className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5">
            {CLI_BIN} ui --open
          </code>{' '}
          locally, scan a 60s QR code from{' '}
          <code className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5">
            {CLI_BIN} remote pair
          </code>{' '}
          on mobile/iPad, or paste the token from{' '}
          <code className="font-mono-code rounded bg-[var(--bg-subtle)] px-1.5 py-0.5">
            ~/{HOME_DIR_NAME}/run/auth.token
          </code>{' '}
          below:
        </p>

        <input
          type="password"
          value={tokenInput}
          disabled={unlocking}
          onChange={(e) => onTokenChange(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !e.nativeEvent.isComposing && !unlocking) onUnlock();
          }}
          placeholder="Paste 64-char local auth token…"
          className="font-mono-code w-full rounded-xl border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-3 py-2 text-xs disabled:opacity-60"
        />
        {authErr && <p className="text-xs text-rose-600 dark:text-rose-400">{authErr}</p>}
        <button
          type="button"
          disabled={unlocking}
          onClick={onUnlock}
          className="w-full rounded-xl bg-indigo-600 py-2 text-xs font-semibold text-white hover:bg-indigo-500 disabled:cursor-not-allowed disabled:opacity-60"
        >
          {unlocking ? 'Unlocking…' : 'Unlock Workbench'}
        </button>
      </div>
    </div>
  );
}
