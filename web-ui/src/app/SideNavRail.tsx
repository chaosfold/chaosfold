import {
  BarChart3,
  Brain,
  CalendarDays,
  Database,
  FolderKanban,
  Inbox,
  LayoutDashboard,
  Package,
  PanelLeftClose,
  PanelLeftOpen,
} from 'lucide-react';
import { APP_NAME } from '../branding';
import { ChaosfoldMark } from '../components/ChaosfoldMark';
import type { TabId } from './routing';

interface NavItem {
  id: TabId;
  label: string;
  icon: typeof LayoutDashboard;
}

interface NavGroup {
  id: string;
  label: string;
  items: NavItem[];
}

const NAV_GROUPS: NavGroup[] = [
  {
    id: 'work',
    label: 'Work',
    items: [
      { id: 'now', label: 'Now', icon: LayoutDashboard },
      { id: 'daily', label: 'Daily', icon: CalendarDays },
      { id: 'workstreams', label: 'Workstreams', icon: FolderKanban },
    ],
  },
  {
    id: 'knowledge',
    label: 'Knowledge',
    items: [
      { id: 'memory', label: 'Memory', icon: Brain },
      { id: 'skills', label: 'Skills', icon: Package },
      { id: 'inbox', label: 'Inbox', icon: Inbox },
    ],
  },
  {
    id: 'data',
    label: 'Data',
    items: [
      { id: 'views', label: 'Views', icon: BarChart3 },
      { id: 'assets', label: 'Assets', icon: Database },
    ],
  },
];

interface SideNavRailProps {
  tab: TabId;
  expanded: boolean;
  onSelectTab: (tab: TabId) => void;
  onToggleExpanded: () => void;
}

export function SideNavRail({
  tab,
  expanded,
  onSelectTab,
  onToggleExpanded,
}: SideNavRailProps) {
  return (
    <aside
      data-sidebar-expanded={expanded ? 'true' : 'false'}
      className={`z-30 flex shrink-0 flex-row items-center gap-2 border-b border-[var(--border-hairline)]/80 bg-transparent px-2.5 py-1.5 transition-[width] duration-200 ease-out md:h-full md:flex-col md:items-stretch md:gap-0 md:border-b-0 md:px-0 md:py-0 ${
        expanded ? 'md:w-[196px]' : 'md:w-[84px]'
      }`}
    >
      <div
        className={`flex shrink-0 items-center md:h-12 ${
          expanded ? 'md:px-3.5' : 'md:justify-center md:px-2'
        }`}
      >
        <button
          type="button"
          onClick={() => onSelectTab('now')}
          aria-label={APP_NAME}
          title={`${APP_NAME} — Local Workbench`}
          className={`flex items-center rounded-lg transition-opacity hover:opacity-90 ${
            expanded ? 'gap-2.5 text-left' : 'justify-center p-1'
          }`}
        >
          <ChaosfoldMark className="h-7 w-7 shrink-0 rounded-lg shadow-xs" />
          <div className={expanded ? 'hidden text-left md:block' : 'hidden'}>
            <div className="whitespace-nowrap text-[13px] font-bold leading-none tracking-tight">
              {APP_NAME}
            </div>
            <div className="mt-0.5 whitespace-nowrap text-[10px] text-[var(--ink-muted)]">
              Local Workbench
            </div>
          </div>
        </button>
      </div>

      <nav
        aria-label="Primary navigation"
        className={`no-scrollbar flex min-w-0 flex-1 flex-row items-center gap-1 overflow-x-auto md:flex-col md:items-stretch md:gap-0 md:overflow-x-hidden md:overflow-y-auto md:pt-1 ${
          expanded ? 'md:px-2.5' : 'md:px-1.5'
        }`}
      >
        {NAV_GROUPS.map((group, groupIdx) => (
          <div
            key={group.id}
            className={`flex shrink-0 flex-row items-center gap-1 md:flex-col md:items-stretch md:gap-0.5 ${
              groupIdx > 0
                ? expanded
                  ? 'ml-1 border-l border-[var(--border-hairline)]/60 pl-1.5 md:ml-0 md:mt-4 md:border-l-0 md:pl-0'
                  : 'ml-1 border-l border-[var(--border-hairline)]/60 pl-1.5 md:ml-0 md:mt-2 md:border-l-0 md:pl-0'
                : ''
            }`}
          >
            {groupIdx > 0 && !expanded && (
              <div
                aria-hidden="true"
                className="mx-auto mb-1.5 hidden h-px w-5 rounded-full bg-[var(--border-hairline)]/75 md:block"
              />
            )}
            {expanded && (
              <div className="hidden px-2.5 pb-1 text-[10px] font-semibold uppercase tracking-[0.08em] text-[var(--ink-muted)]/80 md:block">
                {group.label}
              </div>
            )}
            {group.items.map((item) => {
              const Icon = item.icon;
              const active = tab === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  onClick={() => onSelectTab(item.id)}
                  aria-current={active ? 'page' : undefined}
                  title={item.label}
                  className={`relative inline-flex shrink-0 items-center whitespace-nowrap rounded-lg font-medium transition-colors duration-150 ${
                    expanded
                      ? 'gap-2.5 px-2.5 py-1.5 text-xs md:w-full md:justify-start'
                      : 'gap-1.5 px-2.5 py-1.5 text-xs md:w-full md:flex-col md:justify-center md:gap-0.5 md:px-1 md:py-1.5 md:text-[10px] md:leading-tight md:tracking-tight'
                  } ${
                    active
                      ? 'bg-indigo-500/12 text-indigo-700 ring-1 ring-inset ring-indigo-500/20 dark:bg-indigo-500/18 dark:text-indigo-200 dark:ring-indigo-400/25'
                      : 'text-[var(--ink-secondary)] hover:bg-[var(--bg-surface)]/75 hover:text-[var(--ink-primary)]'
                  }`}
                >
                  {active && (
                    <span
                      aria-hidden="true"
                      className="hidden md:block absolute left-0 top-1/2 h-4 w-[3px] -translate-y-1/2 rounded-r-full bg-indigo-500 dark:bg-indigo-400"
                    />
                  )}
                  <Icon
                    className={
                      expanded
                        ? 'h-3.5 w-3.5 shrink-0'
                        : 'h-3.5 w-3.5 shrink-0 md:h-[17px] md:w-[17px]'
                    }
                  />
                  <span>{item.label}</span>
                </button>
              );
            })}
          </div>
        ))}
      </nav>

      <div
        className={`hidden shrink-0 pb-2.5 pt-2 md:flex ${
          expanded ? 'px-2.5' : 'justify-center px-1.5'
        }`}
      >
        <button
          type="button"
          onClick={onToggleExpanded}
          aria-expanded={expanded}
          aria-label={expanded ? 'Collapse navigation sidebar' : 'Expand navigation sidebar'}
          title={expanded ? 'Collapse sidebar' : 'Expand sidebar'}
          className={`inline-flex items-center rounded-lg text-xs font-medium text-[var(--ink-muted)] transition-colors duration-150 hover:bg-[var(--bg-surface)]/75 hover:text-[var(--ink-primary)] ${
            expanded ? 'w-full gap-2 px-2.5 py-1.5' : 'justify-center p-2'
          }`}
        >
          {expanded ? (
            <>
              <PanelLeftClose className="h-4 w-4 shrink-0" />
              <span>Collapse</span>
            </>
          ) : (
            <PanelLeftOpen className="h-4 w-4 shrink-0" />
          )}
        </button>
      </div>
    </aside>
  );
}
