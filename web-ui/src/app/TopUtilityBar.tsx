import { useEffect, useRef } from 'react';
import { Moon, Search, ShieldCheck, Sun } from 'lucide-react';
import type { ScopeSummary, SpaceSummary } from '../types';

interface TopUtilityBarProps {
  spaces: SpaceSummary[];
  activeSpace: string;
  scopes: ScopeSummary[];
  activeScope: string;
  globalSearch: string;
  sseConnected: boolean;
  dark: boolean;
  shortcutBlocked?: boolean;
  onSpaceChange: (nextSpace: string) => void;
  onScopeChange: (nextScope: string) => void;
  onGlobalSearchChange: (value: string) => void;
  onGlobalSearchSubmit: () => void;
  onOpenSystem: () => void;
  onToggleDark: () => void;
}

export function TopUtilityBar({
  spaces,
  activeSpace,
  scopes,
  activeScope,
  globalSearch,
  sseConnected,
  dark,
  shortcutBlocked = false,
  onSpaceChange,
  onScopeChange,
  onGlobalSearchChange,
  onGlobalSearchSubmit,
  onOpenSystem,
  onToggleDark,
}: TopUtilityBarProps) {
  const searchInputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing || e.defaultPrevented || shortcutBlocked) return;
      if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'k') {
        if (document.querySelector('[aria-modal="true"]')) return;
        e.preventDefault();
        searchInputRef.current?.focus();
        searchInputRef.current?.select();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [shortcutBlocked]);

  return (
    <header className="z-20 flex min-h-12 shrink-0 flex-wrap items-center justify-between gap-2 border-b border-[var(--border-hairline)]/80 bg-transparent px-3 py-1.5 sm:h-12 sm:flex-nowrap sm:gap-3 sm:px-4 sm:py-0 md:border-b-0">
      <div className="order-1 flex min-w-0 items-center gap-1.5 sm:gap-2">
        {spaces.length > 1 && (
          <select
            aria-label="Active space"
            value={activeSpace}
            onChange={(e) => onSpaceChange(e.target.value)}
            className="max-w-[125px] truncate rounded-lg border border-indigo-500/30 bg-indigo-500/8 px-2.5 py-1 text-xs font-medium text-indigo-700 transition-colors focus:border-indigo-400 focus:outline-none sm:max-w-[220px] dark:text-indigo-300"
            title="Switch isolated physical storage space"
          >
            {spaces.map((sp) => (
              <option key={sp.id} value={sp.id}>
                {sp.label} ({sp.id})
              </option>
            ))}
          </select>
        )}

        {(scopes.length > 0 || activeScope !== 'all') && (
          <select
            aria-label="Active scope"
            value={activeScope}
            onChange={(e) => onScopeChange(e.target.value)}
            className="max-w-[125px] truncate rounded-lg border border-[var(--border-hairline)]/85 bg-[var(--bg-surface)]/80 px-2.5 py-1 text-xs text-[var(--ink-secondary)] transition-colors hover:bg-[var(--bg-surface)] focus:border-indigo-400 focus:outline-none sm:max-w-[240px]"
            title="Filter Workbench views by project scope"
          >
            <option value="all">All scopes ({scopes.length})</option>
            {activeScope !== 'all' && !scopes.some((sc) => sc.scope_id === activeScope) && (
              <option value={activeScope}>{activeScope}</option>
            )}
            {scopes.map((sc) => (
              <option key={sc.scope_id} value={sc.scope_id}>
                {sc.scope_id} ({sc.memory_count}m/{sc.workstream_count}w)
              </option>
            ))}
          </select>
        )}
      </div>

      <div className="relative order-3 w-full min-w-[160px] sm:order-2 sm:w-auto sm:flex-1 sm:max-w-md">
        <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-[var(--ink-muted)]" />
        <input
          ref={searchInputRef}
          value={globalSearch}
          onChange={(e) => onGlobalSearchChange(e.target.value)}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing) return;
            if (e.key === 'Enter') onGlobalSearchSubmit();
            if (e.key === 'Escape') {
              e.stopPropagation();
              e.currentTarget.blur();
            }
          }}
          placeholder="White-box locate… (Enter)"
          className="w-full rounded-lg border border-[var(--border-hairline)]/85 bg-[var(--bg-surface)]/80 py-1.5 pl-8 pr-3 text-xs transition-colors hover:bg-[var(--bg-surface)] focus:border-indigo-400 focus:bg-[var(--bg-surface)] focus:outline-none sm:pr-11"
        />
        <kbd
          aria-hidden="true"
          className="pointer-events-none absolute right-2 top-1/2 hidden -translate-y-1/2 rounded border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-1.5 py-0.2 text-[10px] font-medium text-[var(--ink-muted)] sm:inline"
        >
          ⌘K
        </kbd>
      </div>

      <div className="order-2 flex shrink-0 items-center gap-1.5 sm:order-3 sm:gap-2">
        <button
          type="button"
          onClick={onOpenSystem}
          className="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-[var(--border-hairline)]/85 bg-[var(--bg-surface)]/80 px-2 py-1 text-xs transition-colors hover:border-indigo-400 hover:bg-[var(--bg-surface)] sm:px-2.5"
          title="Replica status & Golden Invariant doctor"
        >
          <span
            className={`h-2 w-2 rounded-full ${sseConnected ? 'bg-emerald-500' : 'bg-amber-500'}`}
          />
          <ShieldCheck className="h-3.5 w-3.5 text-[var(--ink-secondary)]" />
          <span className="hidden sm:inline">{sseConnected ? 'Live' : 'Syncing'}</span>
        </button>

        <button
          type="button"
          onClick={onToggleDark}
          className="shrink-0 rounded-lg border border-[var(--border-hairline)]/85 bg-[var(--bg-surface)]/80 p-1.5 text-[var(--ink-secondary)] transition-colors hover:border-indigo-400 hover:bg-[var(--bg-surface)]"
          title={dark ? 'Switch to Paper Light' : 'Switch to Obsidian Dark'}
        >
          {dark ? <Sun className="h-3.5 w-3.5" /> : <Moon className="h-3.5 w-3.5" />}
        </button>
      </div>
    </header>
  );
}
