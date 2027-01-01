import { useCallback, useEffect, useRef, useState, type MutableRefObject } from 'react';
import { setActiveScopeFilter, setActiveSpace } from '../lib/api';
import { writeStorageItem } from '../lib/safeStorage';
import { STORAGE_KEYS } from '../branding';
import {
  buildRouteUrl,
  CLEARED_TRANSIENT_NAV,
  INITIAL_NAV,
  parseRouteFromSearch,
  readInitialScope,
  readInitialSpace,
  readSpaceFromPopState,
  type NavEntry,
} from './routing';

interface NavRefs {
  routeRef: MutableRefObject<NavEntry>;
  depthRef: MutableRefObject<number>;
  spaceRef: MutableRefObject<string>;
  scopeRef: MutableRefObject<string>;
}

interface NavSetters {
  setRoute: (r: NavEntry) => void;
  setNavDepth: (d: number) => void;
  bumpVisitGen: () => void;
  setActiveSpaceState: (sp: string) => void;
  setActiveScope: (sc: string) => void;
}

function usePopStateSync(
  refs: NavRefs,
  setters: NavSetters,
  onContextRefresh: () => void,
  onSpacePopped?: (nextSpace: string) => void,
  onScopeChanged?: () => void
) {
  const onRefreshRef = useRef(onContextRefresh);
  onRefreshRef.current = onContextRefresh;
  const onSpacePoppedRef = useRef(onSpacePopped);
  onSpacePoppedRef.current = onSpacePopped;
  const onScopeChangedRef = useRef(onScopeChanged);
  onScopeChangedRef.current = onScopeChanged;

  useEffect(() => {
    const onPopState = (ev: PopStateEvent) => {
      const search = window.location.search;
      const nextRoute = parseRouteFromSearch(search);
      const nextDepth = typeof ev.state?.navDepth === 'number' ? ev.state.navDepth : 0;
      refs.routeRef.current = nextRoute;
      refs.depthRef.current = nextDepth;
      setters.setRoute(nextRoute);
      setters.setNavDepth(nextDepth);
      setters.bumpVisitGen();

      const nextSp = readSpaceFromPopState(search, ev.state);
      const nextSc = readInitialScope(search);
      const spaceChanged = nextSp !== refs.spaceRef.current;
      const scopeChanged = nextSc !== refs.scopeRef.current;
      if (spaceChanged || scopeChanged) {
        refs.spaceRef.current = nextSp;
        refs.scopeRef.current = nextSc;
        setActiveSpace(nextSp);
        setters.setActiveSpaceState(nextSp);
        writeStorageItem(STORAGE_KEYS.space, nextSp);
        setters.setActiveScope(nextSc);
        setActiveScopeFilter(nextSc);
        onScopeChangedRef.current?.();
        onRefreshRef.current();
        if (spaceChanged) {
          onSpacePoppedRef.current?.(nextSp);
        }
      }
    };
    window.addEventListener('popstate', onPopState);
    return () => window.removeEventListener('popstate', onPopState);
  }, [refs, setters]);
}

function useNavMutators(
  refs: NavRefs,
  setRoute: (r: NavEntry) => void,
  setNavDepth: (d: number) => void,
  bumpVisitGen: () => void
) {
  const pushNav = useCallback(
    (patch: Partial<NavEntry>) => {
      const cur = refs.routeRef.current;
      const next: NavEntry = { ...cur, ...patch };
      if (JSON.stringify(cur) === JSON.stringify(next)) return;
      const nextDepth = refs.depthRef.current + 1;
      refs.routeRef.current = next;
      refs.depthRef.current = nextDepth;
      window.history.pushState(
        { navDepth: nextDepth, space: refs.spaceRef.current },
        '',
        buildRouteUrl(next, refs.spaceRef.current, refs.scopeRef.current)
      );
      setRoute(next);
      setNavDepth(nextDepth);
      bumpVisitGen();
    },
    [refs, setRoute, setNavDepth, bumpVisitGen]
  );

  const replaceNav = useCallback(
    (patch: Partial<NavEntry>) => {
      const cur = refs.routeRef.current;
      const next: NavEntry = { ...cur, ...patch };
      if (JSON.stringify(cur) === JSON.stringify(next)) return;
      refs.routeRef.current = next;
      window.history.replaceState(
        { navDepth: refs.depthRef.current, space: refs.spaceRef.current },
        '',
        buildRouteUrl(next, refs.spaceRef.current, refs.scopeRef.current)
      );
      setRoute(next);
    },
    [refs, setRoute]
  );

  return { pushNav, replaceNav };
}

function clearScopeSelections(cur: NavEntry): NavEntry | null {
  if (
    cur.inspectorKey === null &&
    cur.wsSlug === null &&
    cur.wsStatus === INITIAL_NAV.wsStatus &&
    cur.wsRefId === null &&
    cur.wsTodoId === null &&
    cur.nowTodoId === null &&
    cur.assetId === null &&
    cur.viewUri === null &&
    cur.skillSlug === null &&
    cur.skillFile === null &&
    cur.inboxTab === INITIAL_NAV.inboxTab &&
    cur.inboxFilter === '' &&
    cur.inboxTargetId === null &&
    cur.transcriptRef === null &&
    cur.memoryQuery === '' &&
    cur.memoryScope === 'all' &&
    cur.highlight === ''
  ) {
    return null;
  }
  return {
    ...cur,
    ...CLEARED_TRANSIENT_NAV,
    inspectorKey: null,
    wsSlug: null,
    wsStatus: INITIAL_NAV.wsStatus,
    assetId: null,
    viewUri: null,
    skillSlug: null,
    skillFile: null,
    inboxTab: INITIAL_NAV.inboxTab,
    memoryQuery: '',
    memoryScope: 'all',
  };
}

function createSpaceScopeActions(refs: NavRefs, setters: NavSetters) {
  const syncCurrentHistoryUrl = () => {
    window.history.replaceState(
      { navDepth: refs.depthRef.current, space: refs.spaceRef.current },
      '',
      buildRouteUrl(refs.routeRef.current, refs.spaceRef.current, refs.scopeRef.current)
    );
  };

  const resetToDefaultSpace = () => {
    const nextRoute: NavEntry = { ...INITIAL_NAV, tab: refs.routeRef.current.tab };
    refs.spaceRef.current = 'default';
    refs.scopeRef.current = 'all';
    refs.routeRef.current = nextRoute;
    refs.depthRef.current = 0;
    setActiveSpace('default');
    setters.setActiveSpaceState('default');
    writeStorageItem(STORAGE_KEYS.space, 'default');
    setters.setActiveScope('all');
    setActiveScopeFilter('all');
    setters.setRoute(nextRoute);
    setters.setNavDepth(0);
    setters.bumpVisitGen();
    window.history.replaceState(
      { navDepth: 0, space: 'default' },
      '',
      buildRouteUrl(nextRoute, 'default', 'all')
    );
  };

  const applySpaceSwitch = (nextSpace: string) => {
    const nextRoute: NavEntry = { ...INITIAL_NAV, tab: refs.routeRef.current.tab };
    refs.spaceRef.current = nextSpace;
    refs.scopeRef.current = 'all';
    refs.routeRef.current = nextRoute;
    refs.depthRef.current = 0;
    setActiveSpace(nextSpace);
    setters.setActiveSpaceState(nextSpace);
    writeStorageItem(STORAGE_KEYS.space, nextSpace);
    setters.setActiveScope('all');
    setActiveScopeFilter('all');
    setters.setRoute(nextRoute);
    setters.setNavDepth(0);
    setters.bumpVisitGen();
    window.history.pushState(
      { navDepth: 0, space: nextSpace },
      '',
      buildRouteUrl(nextRoute, nextSpace, 'all')
    );
  };

  const applyScopeSwitch = (nextScope: string) => {
    refs.scopeRef.current = nextScope;
    setters.setActiveScope(nextScope);
    setActiveScopeFilter(nextScope);
    const cleared = clearScopeSelections(refs.routeRef.current);
    if (cleared) {
      refs.routeRef.current = cleared;
      setters.setRoute(cleared);
    }
    setters.bumpVisitGen();
    window.history.replaceState(
      { navDepth: refs.depthRef.current, space: refs.spaceRef.current },
      '',
      buildRouteUrl(refs.routeRef.current, refs.spaceRef.current, nextScope)
    );
  };

  return { syncCurrentHistoryUrl, resetToDefaultSpace, applySpaceSwitch, applyScopeSwitch };
}

export function useNavigationHistory(
  onContextRefresh: () => void,
  onSpacePopped?: (nextSpace: string) => void,
  onScopeChanged?: () => void
) {
  const [route, setRoute] = useState<NavEntry>(() => parseRouteFromSearch(window.location.search));
  const [navDepth, setNavDepth] = useState<number>(() =>
    typeof window.history.state?.navDepth === 'number' ? window.history.state.navDepth : 0
  );
  const [navVisitGen, setNavVisitGen] = useState(0);
  const bumpVisitGen = useCallback(() => setNavVisitGen((g) => g + 1), []);
  const [activeSpace, setActiveSpaceState] = useState<string>(() => {
    const initial = readInitialSpace(window.location.search);
    setActiveSpace(initial);
    return initial;
  });
  const [activeScope, setActiveScope] = useState<string>(() => {
    const initial = readInitialScope(window.location.search);
    setActiveScopeFilter(initial);
    return initial;
  });

  const routeRef = useRef(route);
  const depthRef = useRef(navDepth);
  const spaceRef = useRef(activeSpace);
  const scopeRef = useRef(activeScope);
  routeRef.current = route;
  depthRef.current = navDepth;
  spaceRef.current = activeSpace;
  scopeRef.current = activeScope;

  const refs = useRef<NavRefs>({ routeRef, depthRef, spaceRef, scopeRef }).current;
  const setters = useRef<NavSetters>({
    setRoute,
    setNavDepth,
    bumpVisitGen,
    setActiveSpaceState,
    setActiveScope,
  }).current;

  usePopStateSync(refs, setters, onContextRefresh, onSpacePopped, onScopeChanged);
  const { pushNav, replaceNav } = useNavMutators(refs, setRoute, setNavDepth, bumpVisitGen);
  const actions = createSpaceScopeActions(refs, setters);

  return {
    route,
    navDepth,
    navVisitGen,
    activeSpace,
    activeScope,
    spaceRef,
    pushNav,
    replaceNav,
    ...actions,
  };
}
