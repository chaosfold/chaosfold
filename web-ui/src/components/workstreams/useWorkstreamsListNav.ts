import { useEffect, useRef, useState } from 'react';
import { api } from '../../lib/api';
import type { GraphOverviewNode, WorkstreamSummary } from '../../types';
import { useWorkstreamGuards } from './useWorkstreamData';
import type { WorkstreamStatusFilter, WorkstreamTabMode } from './workstreamModel';

export interface WorkstreamsNavOptions {
  initialSlug?: string | null;
  initialMode: WorkstreamTabMode;
  initialStatusFilter: WorkstreamStatusFilter;
  refreshTick: number;
  onSelectWorkstream?: (slug: string, mode: WorkstreamTabMode) => void;
}

function useWorkstreamsFeed(
  refreshTick: number,
  initialSlug: string | null | undefined,
  guards: ReturnType<typeof useWorkstreamGuards>
) {
  const [list, setList] = useState<WorkstreamSummary[]>([]);
  const [graphNodes, setGraphNodes] = useState<GraphOverviewNode[]>([]);
  const listReqSeqRef = useRef(0);
  const graphReqSeqRef = useRef(0);

  const loadList = async () => {
    const reqSeq = ++listReqSeqRef.current;
    const res = await api.listWorkstreams();
    if (reqSeq !== listReqSeqRef.current) return;
    setList(res.workstreams);
    if (!guards.selectedSlugRef.current && res.workstreams.length > 0) {
      guards.selectWorkstream(initialSlug || res.workstreams[0].slug);
    }
  };

  useEffect(() => {
    void loadList();
    const graphSeq = ++graphReqSeqRef.current;
    api
      .graphOverview()
      .then((res) => {
        if (graphSeq === graphReqSeqRef.current) setGraphNodes(res.nodes);
      })
      .catch(() => {
        if (graphSeq === graphReqSeqRef.current) setGraphNodes([]);
      });
  }, [refreshTick]);

  return { list, graphNodes, loadList };
}

export function useWorkstreamsListNav({
  initialSlug,
  initialMode,
  initialStatusFilter,
  refreshTick,
  onSelectWorkstream,
}: WorkstreamsNavOptions) {
  const onSelectWsRef = useRef(onSelectWorkstream);
  onSelectWsRef.current = onSelectWorkstream;
  const [search, setSearch] = useState('');
  const [wsStatusFilter, setWsStatusFilter] = useState<WorkstreamStatusFilter>(initialStatusFilter);
  const [sortBy, setSortBy] = useState<'recent' | 'refs'>('recent');
  const [selectedSlug, setSelectedSlug] = useState<string | null>(initialSlug ?? null);
  const [tab, setTab] = useState<WorkstreamTabMode>(initialMode);
  const [expandedParents, setExpandedParents] = useState<Record<string, boolean>>({});
  const [mobileShowDetail, setMobileShowDetail] = useState<boolean>(() => Boolean(initialSlug));

  const guards = useWorkstreamGuards(selectedSlug, setSelectedSlug);
  const { list, graphNodes, loadList } = useWorkstreamsFeed(refreshTick, initialSlug, guards);

  useEffect(() => {
    if (initialSlug) {
      if (initialSlug !== guards.selectedSlugRef.current) {
        guards.selectWorkstream(initialSlug);
        setMobileShowDetail(true);
      }
      setTab(initialMode);
    }
  }, [initialSlug, initialMode]);

  useEffect(() => {
    setWsStatusFilter(initialStatusFilter);
  }, [initialStatusFilter]);

  useEffect(() => {
    if (selectedSlug) onSelectWsRef.current?.(selectedSlug, tab);
  }, [selectedSlug, tab]);

  const openSubWorkstream = (slug: string) => {
    guards.selectWorkstream(slug);
    setTab('overview');
    setMobileShowDetail(true);
  };

  return {
    list, graphNodes, search, setSearch, wsStatusFilter, setWsStatusFilter,
    sortBy, setSortBy, selectedSlug, tab, setTab, expandedParents, setExpandedParents,
    mobileShowDetail, setMobileShowDetail, guards, loadList, openSubWorkstream,
  };
}
