import type { ServerEvent } from '../../types';
import { getActiveSpace } from './client';

const SERVER_EVENT_NAMES = [
  'workstream_updated',
  'resync',
  'todo_updated',
  'todo_deleted',
  'memory_upserted',
  'memory_rebalanced',
  'learning_captured',
  'learning_updated',
  'timeline_appended',
  'asset_registered',
  'asset_updated',
  'asset_materialized',
  'data_plane_synced',
  'session_started',
  'session_ended',
  'session_bound',
  'table_created',
  'recipe_saved',
  'assertion_failed',
  'view_updated',
  'view_checked',
  'reflection_scanned',
  'reflection_applied',
  'reflection_rejected',
  'reflection_created',
  'transcript_ingested',
  'transcript_purged',
  'dream_completed',
  'dream_aborted',
  'eval_updated',
  'eval_ran',
  'scope_merged',
  'sync_completed',
  'sync_compacted',
  'system_status_changed',
  'vault_imported',
  'daily_note_updated',
  'admin_ops_committed',
] as const;

export function subscribeEvents(
  onEvent: (ev: ServerEvent) => void,
  onStatus?: (connected: boolean) => void
): () => void {
  const space = getActiveSpace();
  const url =
    space !== 'default'
      ? `/api/v1/events?space=${encodeURIComponent(space)}`
      : '/api/v1/events';

  let es: EventSource | null = null;
  const closeCurrent = () => {
    if (es) {
      es.close();
      es = null;
    }
  };
  const openSource = () => {
    closeCurrent();
    const next = new EventSource(url, { withCredentials: true });
    next.onopen = () => onStatus?.(true);
    next.onerror = () => onStatus?.(false);
    for (const name of SERVER_EVENT_NAMES) {
      next.addEventListener(name, (e) => {
        try {
          onEvent(JSON.parse((e as MessageEvent).data) as ServerEvent);
        } catch {
          // ignore malformed keepalive
        }
      });
    }
    es = next;
  };
  openSource();

  const reopenOnPageShow = (e: PageTransitionEvent) => {
    if (e.persisted) {
      openSource();
      onEvent({
        event_type: 'resync',
        entity_id: '',
        timestamp: new Date().toISOString(),
      });
    }
  };
  window.addEventListener('pagehide', closeCurrent);
  window.addEventListener('beforeunload', closeCurrent);
  window.addEventListener('pageshow', reopenOnPageShow);

  return () => {
    window.removeEventListener('pagehide', closeCurrent);
    window.removeEventListener('beforeunload', closeCurrent);
    window.removeEventListener('pageshow', reopenOnPageShow);
    closeCurrent();
  };
}
