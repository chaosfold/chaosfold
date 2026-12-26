import { HEADERS } from '../../branding';

export class ApiError extends Error {
  status: number;
  body: unknown;
  constructor(status: number, message: string, body?: unknown) {
    super(message);
    this.status = status;
    this.body = body;
  }
}

let activeScopeFilter: string | null = null;
let activeSpace = 'default';

export function getActiveScopeFilter(): string | null {
  return activeScopeFilter;
}

export function setActiveScopeFilter(scope: string): void {
  const clean = scope.trim();
  activeScopeFilter = !clean || clean === 'all' ? null : clean;
}

export function getActiveSpace(): string {
  return activeSpace;
}

export function setActiveSpace(space: string): void {
  const clean = space.trim();
  activeSpace = clean || 'default';
}

export interface ReqInit extends RequestInit {
  spaceOverride?: string;
}

export async function req<T>(path: string, init?: ReqInit): Promise<T> {
  const { spaceOverride, ...fetchInit } = init ?? {};
  const isGet = !fetchInit.method;
  let finalPath = path;
  const extraHeaders: Record<string, string> = {};
  const targetSpace = (spaceOverride ?? activeSpace).trim() || 'default';
  if (targetSpace !== 'default') {
    extraHeaders[HEADERS.space] = targetSpace;
  }
  if (activeScopeFilter) {
    extraHeaders[HEADERS.scope] = activeScopeFilter;
    if (isGet) {
      const sep = path.includes('?') ? '&' : '?';
      finalPath = `${path}${sep}scope=${encodeURIComponent(activeScopeFilter)}`;
    }
  }
  const res = await fetch(finalPath, {
    credentials: 'include',
    headers: {
      'Content-Type': 'application/json',
      ...extraHeaders,
      ...(fetchInit.headers ?? {}),
    },
    ...fetchInit,
  });
  if (!res.ok) {
    const rawText = await res.text();
    let body: unknown = rawText;
    try {
      body = JSON.parse(rawText);
    } catch {
      // Preserve raw non-JSON text body without double-reading the response stream (`P3-03`).
    }
    const msg =
      typeof body === 'object' && body && 'error' in body
        ? String((body as { error: unknown }).error)
        : `HTTP ${res.status}`;
    throw new ApiError(res.status, msg, body);
  }
  return (await res.json()) as T;
}

export async function exchangeToken(token: string): Promise<boolean> {
  const res = await fetch('/auth/exchange', {
    method: 'POST',
    credentials: 'include',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ token: token.trim() }),
  });
  return res.ok;
}

export async function exchangePairCode(code: string): Promise<boolean> {
  const res = await fetch('/auth/exchange', {
    method: 'POST',
    credentials: 'include',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ code: code.trim() }),
  });
  return res.ok;
}

export async function bootstrapAuthFromUrl(): Promise<boolean> {
  const params = new URLSearchParams(window.location.search);
  const pairCode = params.get('pair');
  if (pairCode) {
    const ok = await exchangePairCode(pairCode);
    params.delete('pair');
    const next = params.toString();
    const cleanUrl = window.location.pathname + (next ? `?${next}` : '') + window.location.hash;
    window.history.replaceState({}, '', cleanUrl);
    return ok;
  }
  const tok = params.get('token');
  if (tok) {
    const ok = await exchangeToken(tok);
    if (ok) {
      params.delete('token');
      const next = params.toString();
      const cleanUrl = window.location.pathname + (next ? `?${next}` : '') + window.location.hash;
      window.history.replaceState({}, '', cleanUrl);
      return true;
    }
  }
  return false;
}

export function formatShortDate(iso?: string | null): string {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso.slice(0, 10);
  const now = new Date();
  const diffMs = now.getTime() - d.getTime();
  const diffMin = Math.floor(diffMs / 60000);
  if (diffMin >= 0 && diffMin < 60) return `${Math.max(1, diffMin)}m ago`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr >= 0 && diffHr < 24) return `${diffHr}h ago`;
  const diffDay = Math.floor(diffHr / 24);
  if (diffDay >= 0 && diffDay < 14) return `${diffDay}d ago`;
  return iso.slice(0, 10);
}

export function formatDateTime(iso?: string | null): string {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function formatUpdatedMeta(iso?: string | null): {
  short: string;
  exact: string;
  full: string;
} {
  const exact = formatDateTime(iso);
  if (exact === '—') {
    return { short: '—', exact: '—', full: 'Updated —' };
  }
  const short = formatShortDate(iso);
  const full = short.endsWith('ago') ? `Updated ${exact} (${short})` : `Updated ${exact}`;
  return { short, exact, full };
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}
