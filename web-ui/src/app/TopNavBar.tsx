import {
  BarChart3,
  Brain,
  CalendarDays,
  Database,
  FolderKanban,
  Inbox,
  LayoutDashboard,
  Moon,
  Package,
  Search,
  ShieldCheck,
  Sun,
} from 'lucide-react';
import { APP_NAME } from '../branding';
import type { ScopeSummary, SpaceSummary } from '../types';
import { ChaosfoldMark } from '../components/ChaosfoldMark';
import type { TabId } from './routing';

const NAV_ITEMS: { id: TabId; label: string; icon: typeof LayoutDashboard }[] = [
  { id: 'now', label: 'Now', icon: LayoutDashboard },
  { id: 'daily', label: 'Daily', icon: CalendarDays },
  { id: 'workstreams', label: 'Workstreams', icon: FolderKanban },
  { id: 'views', label: 'Views', icon: BarChart3 },
  { id: 'memory', label: 'Memory', icon: Brain },
  { id: 'skills', label: 'Skills', icon: Package },
  { id: 'inbox', label: 'Inbox', icon: Inbox },
  { id: 'assets', label: 'Assets', icon: Database },
];

interface TopNavBarProps {
  tab: TabId;
  spaces: SpaceSummary[];
  activeSpace: string;
  scopes: ScopeSummary[];
  activeScope: string;
  globalSearch: string;
  sseConnected: boolean;
  dark: boolean;
  onSelectTab: (tab: TabId) => void;
  onSpaceChange: (nextSpace: string) => void;
  onScopeChange: (nextScope: string) => void;
  onGlobalSearchChange: (value: string) => void;
  onGlobalSearchSubmit: () => void;
  onOpenSystem: () => void;
  onToggleDark: () => void;
}

export function TopNavBar({
  tab,
  spaces,
  activeSpace,
  scopes,
  activeScope,
  globalSearch,
  sseConnected,
  dark,
  onSelectTab,
  onSpaceChange,
  onScopeChange,
  onGlobalSearchChange,
  onGlobalSearchSubmit,
  onOpenSystem,
  onToggleDark,
}: TopNavBarProps) {
  return (
    <header className="z-30 flex shrink-0 flex-wrap items-center justify-between gap-x-2 gap-y-1.5 border-b border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-2 xl:h-13 xl:flex-nowrap xl:gap-3 xl:px-4 xl:py-0">
      <button
        onClick={() => onSelectTab('now')}
        className="order-1 flex shrink-0 items-center gap-2"
      >
        <ChaosfoldMark className="h-7 w-7 shrink-0 rounded-lg shadow-xs" />
        <div className="text-left">
          <div className="whitespace-nowrap text-sm font-bold leading-none tracking-tight">
            {APP_NAME}
          </div>
          <div className="hidden whitespace-nowrap text-[10px] text-[var(--ink-muted)] sm:block">
            Local Workbench
          </div>
        </div>
      </button>

      <nav className="no-scrollbar order-3 -mx-3 flex w-[calc(100%+1.5rem)] items-center gap-1 overflow-x-auto border-t border-[var(--border-hairline)]/70 px-3 pt-1.5 xl:order-2 xl:mx-0 xl:mr-auto xl:ml-2 xl:w-auto xl:overflow-visible xl:border-t-0 xl:px-0 xl:pt-0">
        {NAV_ITEMS.map((item) => {
          const Icon = item.icon;
          const active = tab === item.id;
          return (
            <button
              key={item.id}
              onClick={() => onSelectTab(item.id)}
              className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 py-1.5 text-xs font-medium transition sm:px-3 ${
                active
                  ? 'bg-indigo-600 text-white shadow-xs'
                  : 'text-[var(--ink-secondary)] hover:bg-[var(--bg-subtle)] hover:text-[var(--ink-primary)]'
              }`}
            >
              <Icon className="h-3.5 w-3.5 shrink-0" />
              <span>{item.label}</span>
            </button>
          );
        })}
      </nav>

      <div className="order-2 flex min-w-0 items-center gap-1.5 sm:gap-2 xl:order-3">
        {spaces.length > 1 && (
          <select
            aria-label="Active space"
            value={activeSpace}
            onChange={(e) => onSpaceChange(e.target.value)}
            className="max-w-[110px] truncate rounded-lg border border-indigo-500/35 bg-indigo-500/5 px-2 py-1 text-xs font-medium text-indigo-700 focus:border-indigo-400 focus:outline-none sm:max-w-[165px] dark:text-indigo-300"
            title="Switch isolated physical storage space"
          >
            {spaces.map((sp) => (
              <option key={sp.id} value={sp.id}>
                {sp.label} ({sp.id})
              </option>
            ))}
          </select>
        )}

        {scopes.length > 0 && (
          <select
            aria-label="Active scope"
            value={activeScope}
            onChange={(e) => onScopeChange(e.target.value)}
            className="max-w-[96px] truncate rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1 text-xs text-[var(--ink-secondary)] focus:border-indigo-400 focus:outline-none sm:max-w-[190px]"
            title="Filter Workbench views by project scope"
          >
            <option value="all">All scopes ({scopes.length})</option>
            {scopes.map((sc) => (
              <option key={sc.scope_id} value={sc.scope_id}>
                {sc.scope_id} ({sc.memory_count}m/{sc.workstream_count}w)
              </option>
            ))}
          </select>
        )}

        <div className="relative hidden lg:block">
          <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--ink-muted)]" />
          <input
            value={globalSearch}
            onChange={(e) => onGlobalSearchChange(e.target.value)}
            onKeyDown={(e) => e.key === 'Enter' && onGlobalSearchSubmit()}
            placeholder="White-box locate… (Enter)"
            className="w-44 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] py-1 pl-8 pr-2.5 text-xs transition-all focus:w-56 focus:border-indigo-400 focus:outline-none 2xl:w-52 2xl:focus:w-64"
          />
        </div>

        <button
          onClick={onOpenSystem}
          className="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] px-2 py-1 text-xs hover:border-indigo-400 sm:px-2.5"
          title="Replica status & Golden Invariant doctor"
        >
          <span
            className={`h-2 w-2 rounded-full ${sseConnected ? 'bg-emerald-500' : 'bg-amber-500'}`}
          />
          <ShieldCheck className="h-3.5 w-3.5 text-[var(--ink-secondary)]" />
          <span className="hidden sm:inline">{sseConnected ? 'Live' : 'Syncing'}</span>
        </button>

        <button
          onClick={onToggleDark}
          className="shrink-0 rounded-lg border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-1.5 text-[var(--ink-secondary)] hover:border-indigo-400"
          title={dark ? 'Switch to Paper Light' : 'Switch to Obsidian Dark'}
        >
          {dark ? <Sun className="h-3.5 w-3.5" /> : <Moon className="h-3.5 w-3.5" />}
        </button>
      </div>
    </header>
  );
}
