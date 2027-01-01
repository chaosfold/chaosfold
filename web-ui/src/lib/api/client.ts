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

export interface ActiveSpaceSnapshot {
  space: string;
  seq: number;
}

let activeScopeFilter: string | null = null;
let activeScopeFilterSeq = 0;
let activeSpaceSnapshot: ActiveSpaceSnapshot = { space: 'default', seq: 0 };
const activeSpaceListeners = new Set<() => void>();

export function getActiveScopeFilter(): string | null {
  return activeScopeFilter;
}

export function getActiveScopeFilterSeq(): number {
  return activeScopeFilterSeq;
}

export function setActiveScopeFilter(scope: string): void {
  const clean = scope.trim();
  const next = !clean || clean === 'all' ? null : clean;
  if (next === activeScopeFilter) return;
  activeScopeFilter = next;
  activeScopeFilterSeq += 1;
}

export function resolveReadScopeParam(explicitScope?: string): string {
  const clean = explicitScope?.trim();
  return clean ? clean : (getActiveScopeFilter() ?? 'all');
}

export function getActiveSpace(): string {
  return activeSpaceSnapshot.space;
}

export function getActiveSpaceSnapshot(): ActiveSpaceSnapshot {
  return activeSpaceSnapshot;
}

export function subscribeActiveSpace(listener: () => void): () => void {
  activeSpaceListeners.add(listener);
  return () => {
    activeSpaceListeners.delete(listener);
  };
}

export function setActiveSpace(space: string): void {
  const clean = space.trim() || 'default';
  if (clean === activeSpaceSnapshot.space) return;
  activeSpaceSnapshot = { space: clean, seq: activeSpaceSnapshot.seq + 1 };
  for (const listener of [...activeSpaceListeners]) {
    listener();
  }
}

export interface ReqInit extends RequestInit {
  spaceOverride?: string;
}

function mergeHeaders(
  base: Record<string, string>,
  override?: HeadersInit
): Record<string, string> {
  if (!override) return { ...base };
  const merged: Record<string, string> = { ...base };
  const keyByLower = new Map<string, string>();
  for (const key of Object.keys(merged)) {
    keyByLower.set(key.toLowerCase(), key);
  }
  const applyEntry = (rawKey: string, value: string) => {
    const lower = rawKey.toLowerCase();
    const existing = keyByLower.get(lower);
    if (existing && existing !== rawKey) {
      delete merged[existing];
    }
    merged[rawKey] = value;
    keyByLower.set(lower, rawKey);
  };
  if (override instanceof Headers) {
    override.forEach((value, key) => applyEntry(key, value));
  } else if (Array.isArray(override)) {
    for (const [key, value] of override) {
      applyEntry(key, value);
    }
  } else {
    for (const [key, value] of Object.entries(override)) {
      applyEntry(key, value);
    }
  }
  return merged;
}

function findHeaderCaseInsensitive(
  headers: Record<string, string>,
  targetName: string
): string | undefined {
  const lower = targetName.toLowerCase();
  for (const [key, value] of Object.entries(headers)) {
    if (key.toLowerCase() === lower) {
      return value;
    }
  }
  return undefined;
}

function pathHasScopeQueryParam(path: string): boolean {
  const qIdx = path.indexOf('?');
  if (qIdx === -1) return false;
  const query = path.slice(qIdx + 1).split('#', 1)[0];
  return new URLSearchParams(query).has('scope');
}

function encodeUtf8Base64Url(value: string): string {
  const bytes = new TextEncoder().encode(value);
  let binary = '';
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

function isAsciiHeaderSafe(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code < 0x20 || code > 0x7e) return false;
  }
  return true;
}

function decodeUtf8Base64Url(encoded: string): string | null {
  try {
    const norm = encoded.trim().replace(/-/g, '+').replace(/_/g, '/');
    const pad = norm.length % 4 === 0 ? '' : '='.repeat(4 - (norm.length % 4));
    const bin = atob(norm + pad);
    const bytes = Uint8Array.from(bin, (c) => c.charCodeAt(0));
    return new TextDecoder().decode(bytes);
  } catch {
    return null;
  }
}

function deleteHeaderCaseInsensitive(headers: Record<string, string>, name: string): void {
  const lower = name.toLowerCase();
  for (const key of Object.keys(headers)) {
    if (key.toLowerCase() === lower) {
      delete headers[key];
    }
  }
}

function encodeCompanionContextHeader(
  headers: Record<string, string>,
  rawName: string,
  b64Name: string,
  callerHasRaw: boolean,
  callerHasB64: boolean
): void {
  if (callerHasB64 && !callerHasRaw) {
    deleteHeaderCaseInsensitive(headers, rawName);
    const existingB64 = findHeaderCaseInsensitive(headers, b64Name)?.trim();
    deleteHeaderCaseInsensitive(headers, b64Name);
    if (existingB64) {
      headers[b64Name] = existingB64;
    }
    return;
  }
  const rawVal = findHeaderCaseInsensitive(headers, rawName);
  if (rawVal === undefined) return;
  deleteHeaderCaseInsensitive(headers, b64Name);
  const trimmed = rawVal.trim();
  if (!trimmed) {
    deleteHeaderCaseInsensitive(headers, rawName);
    return;
  }
  if (isAsciiHeaderSafe(trimmed)) {
    deleteHeaderCaseInsensitive(headers, rawName);
    headers[rawName] = trimmed;
    return;
  }
  deleteHeaderCaseInsensitive(headers, rawName);
  headers[b64Name] = encodeUtf8Base64Url(trimmed);
}

function buildScopedRequest(
  path: string,
  init: ReqInit | undefined,
  defaultJsonContentType: boolean
): { finalPath: string; fetchInit: RequestInit; headers: Record<string, string> } {
  const { spaceOverride, headers: initHeaders, ...fetchInit } = init ?? {};
  const isGet = !fetchInit.method || fetchInit.method.toUpperCase() === 'GET';
  const isFormData = typeof FormData !== 'undefined' && fetchInit.body instanceof FormData;
  const baseHeaders: Record<string, string> = {};
  if (defaultJsonContentType && !isFormData) {
    baseHeaders['Content-Type'] = 'application/json';
  }
  const targetSpace = (spaceOverride ?? activeSpaceSnapshot.space).trim() || 'default';
  if (targetSpace !== 'default') {
    baseHeaders[HEADERS.space] = targetSpace;
  }
  if (activeScopeFilter) {
    baseHeaders[HEADERS.scope] = activeScopeFilter;
  }
  const callerHeaders = mergeHeaders({}, initHeaders);
  const callerHasScopeRaw = findHeaderCaseInsensitive(callerHeaders, HEADERS.scope) !== undefined;
  const callerHasScopeB64 = findHeaderCaseInsensitive(callerHeaders, HEADERS.scopeB64) !== undefined;
  const callerHasCwdRaw = findHeaderCaseInsensitive(callerHeaders, HEADERS.cwd) !== undefined;
  const callerHasCwdB64 = findHeaderCaseInsensitive(callerHeaders, HEADERS.cwdB64) !== undefined;
  const mergedHeaders = mergeHeaders(baseHeaders, initHeaders);
  encodeCompanionContextHeader(
    mergedHeaders,
    HEADERS.scope,
    HEADERS.scopeB64,
    callerHasScopeRaw,
    callerHasScopeB64
  );
  encodeCompanionContextHeader(
    mergedHeaders,
    HEADERS.cwd,
    HEADERS.cwdB64,
    callerHasCwdRaw,
    callerHasCwdB64
  );
  let finalPath = path;
  const effectiveScope =
    findHeaderCaseInsensitive(mergedHeaders, HEADERS.scope)?.trim() ||
    (() => {
      const b64 = findHeaderCaseInsensitive(mergedHeaders, HEADERS.scopeB64);
      return b64 ? decodeUtf8Base64Url(b64)?.trim() : undefined;
    })();
  if (isGet && effectiveScope && !pathHasScopeQueryParam(path)) {
    const sep = path.includes('?') ? '&' : '?';
    finalPath = `${path}${sep}scope=${encodeURIComponent(effectiveScope)}`;
  }
  return { finalPath, fetchInit, headers: mergedHeaders };
}

export async function scopedFetch(path: string, init?: ReqInit): Promise<Response> {
  const { finalPath, fetchInit, headers } = buildScopedRequest(path, init, false);
  const reqInit: RequestInit =
    Object.keys(headers).length > 0
      ? { credentials: 'include', ...fetchInit, headers }
      : { credentials: 'include', ...fetchInit };
  return fetch(finalPath, reqInit);
}

export async function req<T>(path: string, init?: ReqInit): Promise<T> {
  const { finalPath, fetchInit, headers } = buildScopedRequest(path, init, true);
  const res = await fetch(finalPath, {
    credentials: 'include',
    ...fetchInit,
    headers,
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

async function postAuthExchange(
  payload: Record<string, string>
): Promise<'ok' | 'rejected' | 'offline'> {
  let res: Response;
  try {
    res = await fetch('/auth/exchange', {
      method: 'POST',
      credentials: 'include',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
  } catch {
    return 'offline';
  }
  if (res.ok) return 'ok';
  if (typeof res.status === 'number' && res.status >= 500) return 'offline';
  return 'rejected';
}

function stripUrlQueryParam(params: URLSearchParams, name: string): void {
  params.delete(name);
  const next = params.toString();
  const cleanUrl = window.location.pathname + (next ? `?${next}` : '') + window.location.hash;
  window.history.replaceState({}, '', cleanUrl);
}

export async function exchangeToken(token: string): Promise<boolean> {
  const outcome = await postAuthExchange({ token: token.trim() });
  lastUrlBootstrapOutcome = outcome;
  return outcome === 'ok';
}

export async function exchangePairCode(code: string): Promise<boolean> {
  return (await postAuthExchange({ code: code.trim() })) === 'ok';
}

export type UrlBootstrapOutcome = 'none' | 'ok' | 'rejected' | 'offline';
let lastUrlBootstrapOutcome: UrlBootstrapOutcome = 'none';

export function getLastUrlBootstrapOutcome(): UrlBootstrapOutcome {
  return lastUrlBootstrapOutcome;
}

export async function bootstrapAuthFromUrl(): Promise<boolean> {
  const params = new URLSearchParams(window.location.search);
  const pairCode = params.get('pair');
  if (pairCode) {
    const outcome = await postAuthExchange({ code: pairCode.trim() });
    lastUrlBootstrapOutcome = outcome;
    if (outcome !== 'offline') {
      stripUrlQueryParam(params, 'pair');
    }
    return outcome === 'ok';
  }
  const tok = params.get('token');
  if (tok) {
    const outcome = await postAuthExchange({ token: tok.trim() });
    lastUrlBootstrapOutcome = outcome;
    if (outcome !== 'offline') {
      stripUrlQueryParam(params, 'token');
    }
    return outcome === 'ok';
  }
  lastUrlBootstrapOutcome = 'none';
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
