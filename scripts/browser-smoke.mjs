#!/usr/bin/env node
/**
 * Zero-dependency real-server headless Chrome E2E smoke test.
 * Spawns an isolated temporary daemon (`chaosfold serve`), seeds realistic Golden Fixtures
 * (Parquet, binary, CSV, multi-ref Workstream, cross-domain Memories),
 * drives Chrome via CDP over built-in Node WebSocket, and asserts:
 *   - 0 console.error, 0 uncaught page errors, 0 HTTP 4xx/5xx responses
 *   - 0 garbled chars (\uFFFD, raw PAR1 inside <pre>, NUL bytes)
 *   - Memory Studio defaults to Full Constellation (<svg>)
 *   - Parquet asset renders a real <table> preview (not <pre>)
 *   - Workstream Spatial Canvas surfaces newest ref first & relevant memory
 */
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import net from 'node:net';
import { runLargeScaleSmoke } from './browser-smoke-scale.mjs';

const CHROME_CANDIDATES = [
  process.env.CHROME_BIN,
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  '/Applications/Chromium.app/Contents/MacOS/Chromium',
  '/usr/bin/google-chrome',
  '/usr/bin/chromium',
].filter(Boolean);

const chromeBin = CHROME_CANDIDATES.find((p) => fs.existsSync(p));
if (!chromeBin) {
  console.error('ERROR: No Chrome/Chromium binary found (set CHROME_BIN to override).');
  process.exit(1);
}

const rootDir = path.resolve(path.dirname(new URL(import.meta.url).pathname), '..');
const daemonBin = process.env.CHAOSFOLD_BIN && fs.existsSync(process.env.CHAOSFOLD_BIN)
  ? process.env.CHAOSFOLD_BIN
  : [
      path.join(rootDir, 'target/release/chaosfold'),
      path.join(rootDir, 'target/debug/chaosfold'),
      path.join(rootDir, 'target/llvm-cov-target/debug/chaosfold'),
      path.join(os.homedir(), '.local/bin/chaosfold'),
    ]
      .filter((p) => fs.existsSync(p))
      .sort((a, b) => fs.statSync(b).mtimeMs - fs.statSync(a).mtimeMs)[0];
if (!daemonBin) {
  console.error('ERROR: CLI/daemon binary not found. Build kernel-cli first.');
  process.exit(1);
}

function freePort() {
  return new Promise((resolve, reject) => {
    const s = net.createServer();
    s.listen(0, '127.0.0.1', () => {
      const addr = s.address();
      s.close(() => resolve(addr.port));
    });
    s.on('error', reject);
  });
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

class CdpClient {
  constructor(wsUrl) {
    this.ws = new WebSocket(wsUrl);
    this.id = 0;
    this.pending = new Map();
    this.events = [];
    this.ready = new Promise((resolve, reject) => {
      this.ws.addEventListener('open', resolve);
      this.ws.addEventListener('error', reject);
    });
    this.ws.addEventListener('message', (ev) => {
      const msg = JSON.parse(String(ev.data));
      if (msg.id && this.pending.has(msg.id)) {
        const { resolve, reject } = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (msg.error) reject(new Error(msg.error.message));
        else resolve(msg.result);
      } else if (msg.method) {
        this.events.push(msg);
      }
    });
  }
  async send(method, params = {}) {
    await this.ready;
    const id = ++this.id;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }
  async eval(expression) {
    const res = await this.send('Runtime.evaluate', {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (res.exceptionDetails) {
      throw new Error(`JS eval failed: ${JSON.stringify(res.exceptionDetails)}`);
    }
    return res.result?.value;
  }
  close() {
    this.ws.close();
  }
}

async function waitFor(fn, timeoutMs = 8000, desc = 'condition') {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    const val = await fn();
    if (val) return val;
    await sleep(120);
  }
  throw new Error(`Timed out waiting for: ${desc}`);
}

async function waitForSseNowRefresh(cdp, prevEventsIdx, label, expectedActivitySummary = null) {
  await waitFor(
    async () => {
      const slice = cdp.events.slice(prevEventsIdx);
      const sentIds = new Set(
        slice
          .filter((e) => e.method === 'Network.requestWillBeSent')
          .map((e) => e.params?.requestId)
          .filter(Boolean)
      );
      const finishedIds = new Set(
        slice
          .filter((e) => e.method === 'Network.loadingFinished')
          .map((e) => e.params?.requestId)
          .filter(Boolean)
      );
      let sawTodos = false;
      const activityReqIds = [];
      for (const e of slice) {
        if (e.method !== 'Network.responseReceived' || e.params?.response?.status !== 200) continue;
        const reqId = e.params?.requestId;
        if (!reqId || !sentIds.has(reqId) || !finishedIds.has(reqId)) continue;
        let pathname = '';
        try {
          pathname = new URL(String(e.params.response.url || '')).pathname;
        } catch {
          continue;
        }
        if (pathname === '/api/v1/todos') sawTodos = true;
        if (pathname === '/api/v1/activity') activityReqIds.push(reqId);
      }
      if (!sawTodos || activityReqIds.length === 0) return false;
      if (!expectedActivitySummary) return true;
      for (const reqId of activityReqIds) {
        try {
          const bodyRes = await cdp.send('Network.getResponseBody', { requestId: reqId });
          if (String(bodyRes?.body || '').includes(expectedActivitySummary)) {
            return true;
          }
        } catch {
          // response body may still be flushing or evicted; keep polling until a fresh one includes summary
        }
      }
      return false;
    },
    8000,
    label
  );
  // Allow React to commit state updates delivered by the completed SSE refresh responses.
  await cdp.eval(`new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))`);
}

function recordExpectedHttpErrorAfter(cdp, beforeIdx, expectedHttpErrors, spec) {
  const slice = cdp.events.slice(beforeIdx);
  const methodByReqId = new Map();
  for (const e of slice) {
    if (e.method === 'Network.requestWillBeSent' && e.params?.requestId) {
      methodByReqId.set(
        e.params.requestId,
        String(e.params.request?.method || 'GET').toUpperCase()
      );
    }
  }
  const alreadyClaimed = new Set(expectedHttpErrors.map((e) => e.requestId).filter(Boolean));
  const match = slice.find((e) => {
    if (e.method !== 'Network.responseReceived') return false;
    const reqId = e.params?.requestId;
    if (!reqId || alreadyClaimed.has(reqId)) return false;
    if (e.params?.response?.status !== spec.status) return false;
    if (methodByReqId.get(reqId) !== spec.method) return false;
    try {
      return spec.pathPattern.test(new URL(String(e.params.response.url || '')).pathname);
    } catch {
      return false;
    }
  });
  if (!match) {
    throw new Error(
      `Expected ${spec.method} ${spec.pathPattern} -> HTTP ${spec.status} (${spec.label}) after event #${beforeIdx}, but none was observed`
    );
  }
  expectedHttpErrors.push({ ...spec, requestId: match.params.requestId });
}

function assertCdpClean(events, expectedHttpErrors, phaseLabel) {
  const consoleErrors = events.filter(
    (e) =>
      (e.method === 'Runtime.consoleAPICalled' && e.params?.type === 'error') ||
      e.method === 'Runtime.exceptionThrown'
  );
  if (consoleErrors.length > 0) {
    throw new Error(`[${phaseLabel}] Console/runtime errors detected: ${JSON.stringify(consoleErrors)}`);
  }

  const methodByReqId = new Map();
  const urlByReqId = new Map();
  for (const e of events) {
    if (e.method === 'Network.requestWillBeSent' && e.params?.requestId) {
      methodByReqId.set(
        e.params.requestId,
        e.params.request?.method ? String(e.params.request.method).toUpperCase() : 'UNKNOWN'
      );
      urlByReqId.set(e.params.requestId, String(e.params.request?.url || ''));
    }
  }

  const unexpectedLoadingFailures = [];
  for (const e of events) {
    if (e.method !== 'Network.loadingFailed') continue;
    const reqId = e.params?.requestId || null;
    const rawUrl = urlByReqId.get(reqId) || '';
    let pathname = rawUrl;
    try {
      pathname = new URL(rawUrl).pathname;
    } catch {
      // keep rawUrl if non-URL
    }
    const resourceType = String(e.params?.type || '');
    const canceled = Boolean(e.params?.canceled);
    const blockedReason = e.params?.blockedReason || null;
    const method = methodByReqId.get(reqId) || 'UNKNOWN';
    const isReadMethod = method === 'GET' || method === 'HEAD';
    const isExpectedCanceledApiOrSse =
      canceled &&
      !blockedReason &&
      isReadMethod &&
      (pathname === '/api/v1/events' ||
        (pathname.startsWith('/api/v1/') &&
          (resourceType === 'Fetch' || resourceType === 'XHR' || resourceType === 'EventSource')));
    if (!isExpectedCanceledApiOrSse) {
      unexpectedLoadingFailures.push({
        method,
        type: resourceType,
        url: rawUrl,
        pathname,
        canceled,
        blockedReason,
        errorText: e.params?.errorText || '',
        requestId: reqId,
      });
    }
  }
  if (unexpectedLoadingFailures.length > 0) {
    throw new Error(
      `[${phaseLabel}] Unexpected Network.loadingFailed event(s) detected: ${JSON.stringify(
        unexpectedLoadingFailures
      )}`
    );
  }

  const remaining = expectedHttpErrors.map((entry, idx) => ({ ...entry, idx, matched: false }));
  const unexpectedHttpErrors = [];
  for (const e of events) {
    if (e.method !== 'Network.responseReceived') continue;
    const status = e.params?.response?.status ?? 0;
    if (status < 400) continue;
    const reqId = e.params?.requestId || null;
    const rawUrl = String(e.params?.response?.url || '');
    let pathname = rawUrl;
    try {
      pathname = new URL(rawUrl).pathname;
    } catch {
      // keep rawUrl if non-URL
    }
    const method = methodByReqId.get(reqId) || 'UNKNOWN';
    const slot = remaining.find(
      (exp) =>
        !exp.matched &&
        (exp.requestId ? exp.requestId === reqId : true) &&
        exp.method === method &&
        exp.status === status &&
        exp.pathPattern.test(pathname)
    );
    if (slot) {
      slot.matched = true;
    } else {
      unexpectedHttpErrors.push({ method, status, url: rawUrl, pathname, requestId: reqId });
    }
  }

  if (unexpectedHttpErrors.length > 0) {
    throw new Error(
      `[${phaseLabel}] Unexpected HTTP 4xx/5xx responses detected: ${JSON.stringify(unexpectedHttpErrors)}`
    );
  }
  const unmatchedExpected = remaining.filter((exp) => !exp.matched);
  if (unmatchedExpected.length > 0) {
    throw new Error(
      `[${phaseLabel}] Expected HTTP error(s) never observed (stale allowlist): ${JSON.stringify(
        unmatchedExpected.map(({ method, status, label }) => ({ method, status, label }))
      )}`
    );
  }
}

const tmpHome = fs.mkdtempSync(path.join(os.tmpdir(), 'cf-smoke-home-'));
const tmpData = fs.mkdtempSync(path.join(os.tmpdir(), 'cf-smoke-data-'));
const tmpSandboxMem = fs.mkdtempSync(path.join(os.tmpdir(), 'cf-smoke-sb-mem-'));
const tmpSandboxData = fs.mkdtempSync(path.join(os.tmpdir(), 'cf-smoke-sb-data-'));
const tmpChrome = fs.mkdtempSync(path.join(os.tmpdir(), 'cf-smoke-chrome-'));

// Pre-configure a second strictly isolated split-directory space for real-browser verification
fs.writeFileSync(
  path.join(tmpHome, 'config.toml'),
  `[spaces.sandbox]\nlabel = "Corp Sandbox"\ngit_remotes = ["git.example.com/sandbox"]\nmemory_dir = ${JSON.stringify(tmpSandboxMem)}\ndata_dir = ${JSON.stringify(tmpSandboxData)}\n`
);

let daemonProc = null;
let chromeProc = null;
let cdp = null;

try {
  const daemonPort = await freePort();
  const cdpPort = await freePort();
  const uiDir = path.join(rootDir, 'web-ui/dist');
  const daemonArgs = ['serve', '--home', tmpHome, '--http-port', String(daemonPort)];
  if (fs.existsSync(path.join(uiDir, 'index.html'))) {
    daemonArgs.push('--ui-dir', uiDir);
  }

  daemonProc = spawn(daemonBin, daemonArgs, { stdio: ['ignore', 'pipe', 'pipe'] });
  const baseUrl = `http://127.0.0.1:${daemonPort}`;
  await waitFor(async () => {
    try {
      const r = await fetch(`${baseUrl}/healthz`);
      return r.ok;
    } catch {
      return false;
    }
  }, 15000, 'daemon /healthz');

  const token = fs.readFileSync(path.join(tmpHome, 'run/auth.token'), 'utf8').trim();
  const apiPost = async (ep, body, extraHeaders = {}) => {
    const r = await fetch(`${baseUrl}${ep}`, {
      method: 'POST',
      headers: {
        Authorization: `Bearer ${token}`,
        'Content-Type': 'application/json',
        ...extraHeaders,
      },
      body: JSON.stringify(body),
    });
    const txt = await r.text();
    if (!r.ok) throw new Error(`API ${ep} failed (${r.status}): ${txt}`);
    return JSON.parse(txt);
  };

  // Seed strictly isolated workstream & project-only memory (`personal` empty!) in `sandbox` space
  await apiPost(
    '/api/v1/workstreams/manage',
    {
      action: 'create',
      slug: 'sandbox-corp-ws',
      title: 'sandbox-corp-ws',
      goal: 'Isolated Corp Sandbox workstream',
      current_state: '# Sandbox Active',
    },
    { 'X-Kernel-Space': 'sandbox' }
  );
  await fetch(`${baseUrl}/api/v1/memories/checkout-svc.deploy-ops`, {
    method: 'PUT',
    headers: {
      Authorization: `Bearer ${token}`,
      'Content-Type': 'application/json',
      'X-Kernel-Space': 'sandbox',
    },
    body: JSON.stringify({
      title: 'CheckoutSvc Deploy Ops Router',
      description: 'Project-only init root when personal scope has zero memories',
      body: 'Verify All scopes navigate & locate return project memories even when personal is empty.',
      layer: 'abstract',
      is_init: true,
      scope_id: 'project:git.example.com/sandbox',
    }),
  });

  // Seed realistic Golden Fixtures:
  // 1. Older background workstream + active primary workstream + 2 chronological refs + 1 learning
  const bgWs = await apiPost('/api/v1/workstreams/manage', {
    action: 'create',
    slug: 'smoke-bg-stream',
    title: 'smoke-bg-stream',
    goal: 'Verifies composite max(ws, todo, timeline, ref) activity sorting',
    current_state: '# Status\nBackground stream.',
  });
  await sleep(25);
  const wsCreated = await apiPost('/api/v1/workstreams/manage', {
    action: 'create',
    slug: 'cf-core-server',
    title: 'cf-core-server',
    goal: 'Demo Rust memory server & analytical workbench',
    current_state: '# Status\nSQL workbench live verified.',
    cautions: ['Keep DataFusion schema backward-compatible'],
    decisions: ['Adopted embedded Apache DataFusion 55.3.0'],
    next_steps: ['Expand end-to-end verification suite'],
  });
  await apiPost('/api/v1/timeline', {
    summary: 'Delivered DataFusion SQL and Parquet preview',
    details: 'Full end-to-end verification passed.',
    kind: 'milestone',
    commit_sha: 'abc1234',
    files: ['crates/data/src/lib.rs'],
    workstream_id: wsCreated.workstream.id,
  });
  await apiPost('/api/v1/workstreams/manage', {
    action: 'add_ref',
    slug: 'cf-core-server',
    ref_name: 'design-v1.md',
    ref_description: 'Initial design notes',
    ref_content: '# Design v1',
  });
  await sleep(20);
  await apiPost('/api/v1/workstreams/manage', {
    action: 'add_ref',
    slug: 'cf-core-server',
    ref_name: 'design-latest.md',
    ref_description: 'Latest DataFusion design',
    ref_content: [
      '# Design Latest',
      '',
      'Inline math $E = mc^2$ and display formula:',
      '',
      '$$',
      '\\sum_{i=1}^{n} x_i = \\frac{n(n+1)}{2}',
      '$$',
      '',
      '```mermaid',
      'flowchart TD',
      '  subgraph Core["Core Service Cluster"]',
      '    Pool["Cache Node Pool 32GB"] -.->|"Sync Channel"| Cloud["Compute Scale-Out"]',
      '  end',
      '```',
    ].join('\n'),
  });
  await apiPost('/api/v1/data/manage', {
    action: 'put',
    workstream: 'cf-core-server',
    target: '@ws/smoke_scores',
    format: 'csv',
    description: 'Multi-version structured sweep artifact',
    content: 'svc,score\nAPI,1.25\nAUTH,1.85\n',
  });
  await apiPost('/api/v1/data/manage', {
    action: 'put',
    workstream: 'cf-core-server',
    target: '@ws/smoke_scores',
    format: 'csv',
    content: 'service,score\nALPHA,2.35\nBETA,1.85\nGAMMA,3.15\n',
  });
  const smokeRefRes = await apiPost('/api/v1/workstreams/manage', {
    action: 'add_ref',
    slug: 'cf-core-server',
    ref_name: 'gateway-smoke-slo.md',
    ref_description: 'SLO note linked from DynamicView DetailDrawer',
    ref_content: '# Gateway Smoke SLO\n\nTarget latency floor is **165.00**.',
  });
  const smokeSloRefId = smokeRefRes.refs.find((r) => r.name === 'gateway-smoke-slo.md').id;
  await apiPost('/api/v1/data/manage', {
    action: 'put',
    target: '@shared/ops/smoke_targets',
    format: 'csv',
    content: `service,owner,slo_low,slo_high,ws_slug,ref_id\nGW-API,Gateway Team,165.0,210.0,cf-core-server,${smokeSloRefId}\nAUTH-SVC,Auth Team,380.0,430.0,,\n`,
  });
  await apiPost('/api/v1/data/manage', {
    action: 'put',
    target: '@shared/ops/smoke_samples',
    format: 'csv',
    content: `service,p99_ms,sample_ts\nGW-API,145.0,${new Date().toISOString()}\nAUTH-SVC,455.0,${new Date().toISOString()}\n`,
  });
  await apiPost('/api/v1/data/manage', {
    action: 'put',
    target: '@shared/ops/smoke_ohlc',
    format: 'csv',
    content: [
      'service,svc_lbl,summary_txt,dt,open,high,low,close,ref_ms,rps,rmed,bar_tone,callout',
      'GW-API,Gateway GW-API,Steady 10d · Load 0.8x,01-15,150,154,146,148,152,42,50,emerald,',
      'GW-API,Gateway GW-API,Steady 10d · Load 0.8x,01-16,148,149,143,145,151,38,48,emerald,Signal',
      'AUTH-SVC,Auth AUTH-SVC,Load Up · Load 1.1x,01-15,440,452,438,448,435,30,28,rose,',
      'AUTH-SVC,Auth AUTH-SVC,Load Up · Load 1.1x,01-16,448,458,446,455,437,33,29,rose,Peak',
    ].join('\n') + '\n',
  });
  await apiPost('/api/v1/data/manage', {
    action: 'put',
    target: '@shared/ops/smoke_dist',
    format: 'csv',
    content: [
      'service,lo,hi,share_pct,bin_tone,cap',
      'GW-API,142,148,35,emerald,Above 65% / Below 35%',
      'GW-API,148,156,65,amber,',
      'AUTH-SVC,436,448,40,emerald,Above 60% / Below 40%',
      'AUTH-SVC,448,460,60,amber,',
    ].join('\n') + '\n',
  });
  await apiPost('/api/v1/views/manage', {
    action: 'put',
    target: '@shared/ops/smoke_monitor',
    content: JSON.stringify({
      schema_v: 1,
      title: 'Service Smoke Monitor',
      description: 'Live 3-layer Dynamic View verification',
      mount: 'nav',
      inputs: {
        t: 'data://shared/ops/smoke_targets',
        m: 'data://shared/ops/smoke_samples',
        b: 'data://shared/ops/smoke_ohlc',
        d: 'data://shared/ops/smoke_dist',
      },
      queries: {
        main: {
          sql: "SELECT t.service, t.owner, m.p99_ms, t.slo_low, t.slo_high, ROUND((m.p99_ms - t.slo_low) / t.slo_low, 4) AS vs_slo_pct, CASE WHEN m.p99_ms < t.slo_low THEN 'FAST_ZONE' ELSE 'SLO_BREACH' END AS status_code, t.ws_slug, t.ref_id FROM t LEFT JOIN m ON t.service = m.service",
          base_coverage: { input: 't' },
          assertions: [{ id: 'min2', severity: 'error', rule: { type: 'min_rows', value: 2 } }],
        },
        series_q: {
          sql: 'SELECT service, svc_lbl, summary_txt, dt, open, high, low, close, ref_ms, rps, rmed, bar_tone, callout FROM b ORDER BY service ASC, dt ASC',
        },
        levels_q: {
          sql: "SELECT service, slo_low AS lvl_val, 'SLO Floor' AS lvl_lbl, 'emerald' AS lvl_tone, 'dashed' AS lvl_style FROM t UNION ALL SELECT service, slo_high AS lvl_val, 'SLO Cap' AS lvl_lbl, 'rose' AS lvl_tone, 'dotted' AS lvl_style FROM t",
        },
        dist_q: {
          sql: 'SELECT service, lo, hi, share_pct, bin_tone, cap FROM d ORDER BY service ASC, lo ASC',
        },
      },
      blocks: [
        { id: 'b_health', type: 'assertion_banner', query: 'main' },
        {
          id: 'b_kpi',
          type: 'kpi_strip',
          query: 'main',
          items: [{ label: 'Fast Zone', agg: 'count_where', column: 'status_code', eq: 'FAST_ZONE', tone: 'emerald' }],
        },
        {
          id: 'b_tbl',
          type: 'data_table',
          query: 'main',
          title: 'Smoke Latency Grid',
          row_key: 'service',
          filters: [{ column: 'service', kind: 'search', label: 'Search' }],
          columns: [
            { key: 'service', label: 'Service', format: 'mono' },
            { key: 'owner', label: 'Team' },
            { key: 'p99_ms', label: 'p99 (ms)', format: 'number:2' },
            { key: 'vs_slo_pct', label: 'Vs SLO', format: 'percent:1', tone_rule: { lt: 0, tone: 'emerald', gt: 0.05, tone_hi: 'rose' } },
          ],
        },
        {
          id: 'b_composed',
          type: 'chart',
          query: 'series_q',
          title: 'Smoke Composed Range & Distribution',
          span: 2,
          x_field: 'dt',
          group_by: 'service',
          group_label_column: 'svc_lbl',
          subtitle_column: 'summary_txt',
          layers: [
            { kind: 'ohlc', open_field: 'open', high_field: 'high', low_field: 'low', close_field: 'close', up_tone: 'indigo', down_tone: 'amber', callout_column: 'callout' },
            { kind: 'line', label: 'Ref', y_field: 'ref_ms', tone: 'indigo', style: 'solid' },
          ],
          ref_lines_query: { query: 'levels_q', value_field: 'lvl_val', label_field: 'lvl_lbl', tone_field: 'lvl_tone', style_field: 'lvl_style' },
          sub_pane: {
            title: 'RPS vs Median',
            layers: [
              { kind: 'bar', y_field: 'rps', tone_column: 'bar_tone' },
              { kind: 'line', y_field: 'rmed', tone: 'amber', style: 'dashed' },
            ],
          },
          marginal_y: { query: 'dist_q', title: 'Y Density', y_low_field: 'lo', y_high_field: 'hi', value_field: 'share_pct', tone_field: 'bin_tone', caption_field: 'cap' },
        },
        { id: 'b_chart', type: 'chart', query: 'main', title: 'Smoke Gap Chart', span: 1, chart_type: 'bar', x_field: 'service', y_field: 'vs_slo_pct', color_by_sign: true },
        { id: 'b_hbar', type: 'chart', query: 'main', title: 'Smoke HBar Chart', span: 1, chart_type: 'hbar', x_field: 'service', y_field: 'vs_slo_pct', color_by_sign: true },
        {
          id: 'b_raw_collapsed',
          type: 'data_table',
          query: 'levels_q',
          title: 'Smoke Raw Levels (Collapsed)',
          default_collapsed: true,
          row_key: ['service', 'lvl_lbl'],
          columns: [
            { key: 'service', label: 'Service', format: 'mono' },
            { key: 'lvl_lbl', label: 'Level' },
            { key: 'lvl_val', label: 'Value', format: 'number:1' },
          ],
        },
      ],
      detail_drawer: {
        query: 'main',
        title_column: 'owner',
        subtitle_column: 'service',
        ref_link: { workstream_column: 'ws_slug', ref_id_column: 'ref_id' },
      },
    }),
  });

  // 2. Cross-domain memories (unrelated alpha-service vs relevant chaosfold)
  await fetch(`${baseUrl}/api/v1/memories/alpha-service.stream-metrics`, {
    method: 'PUT',
    headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({
      title: 'Alpha Service Stream Pipeline',
      description: 'Unrelated event stream workflow',
      body: 'Stream pipeline details',
      is_init: true,
    }),
  });
  await fetch(`${baseUrl}/api/v1/memories/chaosfold.architecture`, {
    method: 'PUT',
    headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({
      title: 'Chaosfold Rust Memory Server Architecture',
      description: 'Core Rust memory server & analytical workbench architecture',
      body: 'Chaosfold core architecture details',
      is_init: true,
    }),
  });
  await fetch(`${baseUrl}/api/v1/memories/personal.smoke-island`, {
    method: 'PUT',
    headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({
      title: 'Smoke Unreachable Island',
      description: 'Verifies unreachable island filter and one-click Attach Parent in real Chrome',
      body: 'Standalone mental model awaiting parent router attachment.',
      scope_id: 'personal',
      freshness_profile: 'conceptual',
      is_init: false,
    }),
  });
  const deepTranscriptPath = path.join(tmpData, 'deep-discussion.jsonl');
  const nowDate = new Date();
  const nowIso = nowDate.toISOString();
  const yesterdayIso = new Date(nowDate.getTime() - 24 * 60 * 60 * 1000).toISOString();
  const longProse =
    '---\n\n### Conceptual Taxonomy\n\n- **Graph Rule**: `init_set` reachability\n\n---\n\n' +
    'In systematic product architecture, memory graph connectivity determines whether an autonomous agent can traverse from init_set roots to conceptual frameworks without prior keyword recall. '.repeat(
      22
    );
  fs.writeFileSync(
    deepTranscriptPath,
    [
      JSON.stringify({ type: 'user', timestamp: yesterdayIso, message: { content: 'Yesterday kickoff before midnight' } }),
      JSON.stringify({ type: 'user', timestamp: nowIso, message: { content: 'Let us design the conceptual memory taxonomy for the demo service.' } }),
      JSON.stringify({ type: 'assistant', timestamp: nowIso, message: { content: longProse } }),
      JSON.stringify({ type: 'user', timestamp: nowIso, message: { content: 'Can we render Markdown turns in Daily?' } }),
    ].join('\n') + '\n'
  );
  await apiPost('/api/v1/transcripts/ingest', {
    path: deepTranscriptPath,
    host: 'claude',
    session_id: 'smoke-deep-discussion-1',
    cwd: '',
  });
  await apiPost('/api/v1/learnings', {
    summary: 'Smoke Inbox learning pending promotion',
    details: 'Verifies Memory Studio surfaces pending Inbox badge and links to Inbox & Evals',
    learning_type: 'correction',
    workstream_id: 'cf-core-server',
  });
  // Seed a diamond Workstream DAG under `cf-core-server` (W1 done, W2 active, W3 planned waiting on W2)
  await apiPost('/api/v1/workstreams/manage', {
    action: 'create',
    slug: 'smoke-dag-w1',
    title: 'Smoke DAG Wave 1 Done',
    status: 'completed',
    parent_workstream: 'cf-core-server',
    goal: 'Upstream completed stage',
  });
  await apiPost('/api/v1/workstreams/manage', {
    action: 'create',
    slug: 'smoke-dag-w2',
    title: 'Smoke DAG Wave 1 Active',
    status: 'active',
    parent_workstream: 'cf-core-server',
    goal: 'Upstream running stage',
  });
  await apiPost('/api/v1/workstreams/manage', {
    action: 'create',
    slug: 'smoke-dag-w3',
    title: 'Smoke DAG Wave 2 Merge',
    status: 'planned',
    parent_workstream: 'cf-core-server',
    depends_on: ['smoke-dag-w1', 'smoke-dag-w2'],
    goal: 'Downstream diamond merge stage',
  });

  // 3. Real CSV -> Materialized Parquet + Binary Blob
  const csvPath = path.join(tmpData, 'events.csv');
  fs.writeFileSync(csvPath, 'channel,event_count\nINGRESS,12168\nEGRESS,9314\n');
  const binPath = path.join(tmpData, 'sample.bin');
  fs.writeFileSync(binPath, Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x00, 0x00, 0x01]));
  const colDir = path.join(tmpData, 'event-collection');
  fs.mkdirSync(colDir, { recursive: true });
  fs.writeFileSync(path.join(colDir, 'part-001.csv'), 'service,p99_ms\nSVC.A1,128.4\n');
  await apiPost('/api/v1/assets/register', {
    source_url: `file://${colDir}/`,
    title: 'Smoke Event Collection Folder',
    virtual_path: 'Telemetry/Collections',
  });
  await apiPost('/api/v1/assets/register', {
    source_url: `file://${csvPath}`,
    title: 'Smoke Events CSV',
    virtual_path: 'Telemetry/Raw',
  });
  await apiPost('/api/v1/assets/register', {
    source_url: `file://${binPath}`,
    title: 'Smoke Binary File',
    virtual_path: 'Telemetry/Raw',
  });
  await apiPost('/api/v1/query', {
    action: 'materialize',
    sql: 'SELECT channel, event_count FROM smoke_events_csv ORDER BY event_count DESC',
    slug: 'smoke_parquet_summary',
    title: 'Smoke Parquet Summary',
    virtual_path: 'Crystallized/Telemetry',
    assertions: [{ type: 'min_rows', value: 2 }],
  });
  // Seed a multi-file portable Control Plane skill bundle (SKILL.md + scripts/ + references/)
  const smokeSkillDir = path.join(tmpData, 'smoke-quality-audit');
  fs.mkdirSync(path.join(smokeSkillDir, 'scripts'), { recursive: true });
  fs.mkdirSync(path.join(smokeSkillDir, 'references'), { recursive: true });
  fs.writeFileSync(
    path.join(smokeSkillDir, 'SKILL.md'),
    '---\nname: smoke-quality-audit\ndescription: Quality audit SOP for smoke verification\n---\n\n# Smoke Quality Audit\n\nExecute `scripts/audit.sh` before deploying.\n'
  );
  fs.writeFileSync(
    path.join(smokeSkillDir, 'scripts', 'audit.sh'),
    '#!/usr/bin/env bash\necho smoke-skill-ok\n'
  );
  fs.writeFileSync(
    path.join(smokeSkillDir, 'references', 'checklist.md'),
    '## Audit Checklist\n- Check latency stability\n'
  );
  await apiPost('/api/v1/skills/manage', {
    action: 'save',
    path: smokeSkillDir,
    title: 'Quality Audit Smoke',
    link_memory_ids: ['chaosfold.architecture'],
  });
  const retiredSkillDir = path.join(tmpData, 'smoke-retired-sop');
  fs.mkdirSync(retiredSkillDir, { recursive: true });
  fs.writeFileSync(
    path.join(retiredSkillDir, 'SKILL.md'),
    '---\nname: smoke-retired-sop\ndescription: Retired legacy SOP\n---\n\n# Smoke Retired SOP\n'
  );
  await apiPost('/api/v1/skills/manage', {
    action: 'save',
    path: retiredSkillDir,
    title: 'Smoke Retired SOP',
  });
  await apiPost('/api/v1/skills/manage', {
    action: 'deprecate',
    target: 'smoke-retired-sop',
    reason: 'Superseded by Quality Audit Smoke',
    replaced_by: 'skill://workspace/smoke-quality-audit',
  });
  // Seed 6 background hook sessions + 1 newest no-project Antigravity hook session so Active Agents (>6) auto-collapses while keeping `no project · 0 edits` in the visible top 6
  for (let i = 1; i <= 6; i += 1) {
    await apiPost('/api/v1/hooks', {
      host: i % 2 === 0 ? 'codex' : 'cursor',
      event: 'session_start',
      session_id: `smoke-extra-agent-${i}`,
      cwd: `/tmp/smoke-agent-repo-${i}`,
    });
  }
  await sleep(15);
  await apiPost('/api/v1/hooks', {
    host: 'antigravity',
    event: 'session_start',
    session_id: 'agy-smoke-no-project',
    cwd: '',
  });

  // Launch headless Chrome
  chromeProc = spawn(
    chromeBin,
    [
      '--headless=new',
      `--remote-debugging-port=${cdpPort}`,
      `--user-data-dir=${tmpChrome}`,
      '--no-first-run',
      '--no-default-browser-check',
      '--disable-gpu',
      '--window-size=1440,900',
      'about:blank',
    ],
    { stdio: 'ignore' }
  );

  const targets = await waitFor(async () => {
    try {
      const r = await fetch(`http://127.0.0.1:${cdpPort}/json/list`);
      const list = await r.json();
      return list.find((t) => t.type === 'page' && t.webSocketDebuggerUrl);
    } catch {
      return null;
    }
  }, 30000, 'Chrome CDP target');

  cdp = new CdpClient(targets.webSocketDebuggerUrl);
  await cdp.send('Page.enable');
  await cdp.send('Runtime.enable');
  await cdp.send('Network.enable');

  const pageUrl = `${baseUrl}/?token=${encodeURIComponent(token)}`;
  const rootHtmlRes = await fetch(`${baseUrl}/`);
  const rootCacheCtrl = rootHtmlRes.headers.get('cache-control') || '';
  const rootHtmlBody = await rootHtmlRes.text();
  if (rootCacheCtrl !== 'no-store, no-cache, must-revalidate') {
    throw new Error(`Expected no-store Cache-Control on /, got: ${rootCacheCtrl}`);
  }
  if (!rootHtmlBody.includes('cf-boot-splash')) {
    throw new Error('Expected index.html to include #cf-boot-splash fallback');
  }
  await cdp.send('Page.navigate', { url: pageUrl });
  await waitFor(
    () => cdp.eval(`(document.body?.innerText || '').includes('Today / Now') && !document.getElementById('cf-boot-splash')`),
    10000,
    'Now dashboard render'
  );

  const assertCleanDom = async (stageLabel) => {
    const check = await cdp.eval(`(() => {
      const text = document.body.innerText || '';
      const pres = Array.from(document.querySelectorAll('pre')).map(p => p.innerText || '');
      return {
        hasReplacement: text.includes('\\uFFFD'),
        hasNul: text.includes('\\u0000'),
        hasRawParquetInPre: pres.some(p => p.startsWith('PAR1') || p.includes('ARROW:schema')),
      };
    })()`);
    if (check.hasReplacement) throw new Error(`[${stageLabel}] Found garbled U+FFFD replacement char in DOM`);
    if (check.hasNul) throw new Error(`[${stageLabel}] Found NUL byte in DOM`);
    if (check.hasRawParquetInPre) throw new Error(`[${stageLabel}] Found raw Parquet binary dumped into <pre>`);
  };

  await assertCleanDom('Now');

  // Verify Chaosfold Glass Duotone 3D C-Fold brand icon in sidebar rail, favicon, and iOS apple-touch-icon
  const brandIconCheck = await cdp.eval(`(() => {
    const svg = document.querySelector('aside svg[data-testid="chaosfold-brand-mark"]');
    const rect = svg ? svg.getBoundingClientRect() : null;
    const iconHref = document.querySelector('link[rel="icon"]')?.getAttribute('href') || '';
    const pngIcons = Array.from(document.querySelectorAll('link[rel="icon"][type="image/png"]')).map((el) => ({
      sizes: el.getAttribute('sizes') || '',
      href: el.getAttribute('href') || '',
    }));
    const touchHref = document.querySelector('link[rel="apple-touch-icon"]')?.getAttribute('href') || '';
    const firstStopColor = svg?.querySelector('linearGradient stop')?.getAttribute('stop-color') || '';
    return {
      hasTopbarMark: !!svg,
      facets: svg ? svg.querySelectorAll('polygon').length : 0,
      creases: svg ? svg.querySelectorAll('path').length : 0,
      width: rect ? rect.width : 0,
      height: rect ? rect.height : 0,
      firstStopColor,
      iconHref,
      pngIcons,
      touchHref,
    };
  })()`);
  if (
    !brandIconCheck.hasTopbarMark ||
    brandIconCheck.facets !== 3 ||
    brandIconCheck.creases !== 3 ||
    brandIconCheck.width < 20 ||
    brandIconCheck.height < 20 ||
    brandIconCheck.firstStopColor !== '#4F46E5' ||
    !brandIconCheck.iconHref.startsWith('/favicon.svg') ||
    brandIconCheck.touchHref !== '/apple-touch-icon.png'
  ) {
    throw new Error(`[Now] Brand icon invariant failed: ${JSON.stringify(brandIconCheck)}`);
  }
  const faviconRes = await fetch(`${baseUrl}${brandIconCheck.iconHref}`);
  const faviconBody = await faviconRes.text();
  if (
    faviconRes.status !== 200 ||
    !(faviconRes.headers.get('content-type') || '').includes('image/svg+xml') ||
    !faviconBody.includes('cf-facet-top') ||
    !faviconBody.includes('cf-facet-left') ||
    !faviconBody.includes('cf-facet-bottom') ||
    faviconBody.includes('<rect') ||
    faviconBody.includes('cf-bg')
  ) {
    throw new Error(
      `[Now] ${brandIconCheck.iconHref} fetch/frameless-cube invariant failed: status=${faviconRes.status} ct=${faviconRes.headers.get('content-type')}`
    );
  }
  const touchRes = await fetch(`${baseUrl}/apple-touch-icon.png`);
  const touchBytes = new Uint8Array(await touchRes.arrayBuffer());
  const isPng =
    touchBytes.length > 100 &&
    touchBytes[0] === 0x89 &&
    touchBytes[1] === 0x50 &&
    touchBytes[2] === 0x4e &&
    touchBytes[3] === 0x47;
  if (
    touchRes.status !== 200 ||
    !(touchRes.headers.get('content-type') || '').includes('image/png') ||
    !isPng
  ) {
    throw new Error(
      `[Now] /apple-touch-icon.png fetch failed: status=${touchRes.status} ct=${touchRes.headers.get('content-type')} bytes=${touchBytes.length}`
    );
  }
  // Verify transparent RGBA PNG favicons for iOS/iPadOS Chrome & WebKit tab bars
  for (const expectedSize of [32, 192]) {
    const entry = (brandIconCheck.pngIcons || []).find((i) => i.sizes === `${expectedSize}x${expectedSize}`);
    if (!entry || !entry.href.startsWith(`/favicon-${expectedSize}x${expectedSize}.png`)) {
      throw new Error(`[Now] Missing PNG favicon link for ${expectedSize}x${expectedSize}: ${JSON.stringify(brandIconCheck.pngIcons)}`);
    }
    const pngRes = await fetch(`${baseUrl}${entry.href}`);
    const pngBuf = Buffer.from(await pngRes.arrayBuffer());
    const w = pngBuf.length >= 26 ? pngBuf.readUInt32BE(16) : 0;
    const h = pngBuf.length >= 26 ? pngBuf.readUInt32BE(20) : 0;
    const colorType = pngBuf.length >= 26 ? pngBuf[25] : -1;
    if (
      pngRes.status !== 200 ||
      !(pngRes.headers.get('content-type') || '').includes('image/png') ||
      w !== expectedSize ||
      h !== expectedSize ||
      colorType !== 6
    ) {
      throw new Error(
        `[Now] ${entry.href} transparent RGBA PNG invariant failed: status=${pngRes.status} dims=${w}x${h} colorType=${colorType}`
      );
    }
  }
  await waitFor(
    () =>
      cdp.events.some(
        (ev) =>
          ev.method === 'Network.requestWillBeSent' &&
          (ev.params?.request?.url || '').includes('/api/v1/assets?')
      ),
    5000,
    'NowDashboard /api/v1/assets request dispatched'
  );
  const nowAssetReqs = cdp.events
    .filter(
      (ev) =>
        ev.method === 'Network.requestWillBeSent' &&
        (ev.params?.request?.url || '').includes('/api/v1/assets')
    )
    .map((ev) => ev.params.request.url);
  if (nowAssetReqs.some((u) => !u.includes('exclude_skills=true'))) {
    throw new Error(
      `[Now] /api/v1/assets called without exclude_skills=true: ${JSON.stringify(nowAssetReqs)}`
    );
  }
  const nowCockpitCheck = await cdp.eval(`(() => {
    const tabs = document.querySelector('[role="tablist"][aria-label="Filter todos by status"]');
    const sort = document.querySelector('[aria-label="Sort todos"]');
    const group = document.querySelector('[aria-label="Group todos"]');
    const hasRemovedComposer =
      Boolean(document.querySelector('select[aria-label="New todo priority"]')) ||
      Boolean(document.querySelector('select[aria-label="New todo workstream"]')) ||
      Array.from(document.querySelectorAll('button')).some((b) => b.innerText.includes('Add Todo'));
    const hasRemovedNowEdit = Boolean(document.querySelector('button[title="Edit todo"]'));
    return {
      hasTabs: Boolean(tabs),
      hasSort: Boolean(sort),
      hasGroup: Boolean(group),
      hasRemovedComposer,
      hasRemovedNowEdit,
    };
  })()`);
  if (
    !nowCockpitCheck.hasTabs ||
    !nowCockpitCheck.hasSort ||
    !nowCockpitCheck.hasGroup ||
    nowCockpitCheck.hasRemovedComposer ||
    nowCockpitCheck.hasRemovedNowEdit
  ) {
    throw new Error(`[Now] Agent-First Now cockpit invariant failed: ${JSON.stringify(nowCockpitCheck)}`);
  }
  // Verify Now Todo sort toggle: default Recent (newest P2 above older P1), switch to Priority (P1 above newer P2), survives live SSE
  const sortOldP1 = await apiPost('/api/v1/todos/manage', {
    action: 'create',
    title: 'Smoke Older P1 Todo',
    description:
      '## Smoke Spec Heading\n\n- Detailed Markdown requirement one for testing summary truncation in narrow cards.\n- Detailed Markdown requirement two verifying full modal rendering with rich formatting and zero layout overflow across Now and Workstreams.',
    priority: 1,
    status: 'inbox',
    workstream_id: wsCreated.workstream.id,
  });
  await apiPost('/api/v1/workstreams/manage', {
    action: 'update',
    slug: 'smoke-dag-w2',
    parent_todo_id: sortOldP1.todo.id,
  });
  await sleep(30);
  const sortNewP2 = await apiPost('/api/v1/todos/manage', {
    action: 'create',
    title: 'Smoke Newest P2 Todo',
    priority: 2,
    status: 'inbox',
    workstream_id: wsCreated.workstream.id,
  });
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const recent = document.querySelector('[aria-label="Sort todos"] button[aria-pressed="true"]')?.innerText?.trim();
        const nodes = Array.from(document.querySelectorAll('div, span, button')).filter(el => el.childElementCount === 0);
        const newEl = nodes.find(el => el.textContent?.trim() === 'Smoke Newest P2 Todo');
        const oldEl = nodes.find(el => el.textContent?.trim() === 'Smoke Older P1 Todo');
        return recent === 'Recent' && !!(newEl && oldEl && (newEl.compareDocumentPosition(oldEl) & Node.DOCUMENT_POSITION_FOLLOWING));
      })()`),
    8000,
    'Now Todo list defaults to Recent sort with newest P2 above older P1'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('[aria-label="Sort todos"] button')).find(b => b.innerText.trim() === 'Priority').click()`);
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const active = document.querySelector('[aria-label="Sort todos"] button[aria-pressed="true"]')?.innerText?.trim();
        const nodes = Array.from(document.querySelectorAll('div, span, button')).filter(el => el.childElementCount === 0);
        const newEl = nodes.find(el => el.textContent?.trim() === 'Smoke Newest P2 Todo');
        const oldEl = nodes.find(el => el.textContent?.trim() === 'Smoke Older P1 Todo');
        return active === 'Priority' && !!(newEl && oldEl && (oldEl.compareDocumentPosition(newEl) & Node.DOCUMENT_POSITION_FOLLOWING));
      })()`),
    6000,
    'Now Todo list switches to Priority sort with P1 above newer P2'
  );
  const sseSortEventsBefore = cdp.events.length;
  const sseSortPulseSummary = 'Concurrent SSE pulse while Now Todo Priority sort is active';
  await apiPost('/api/v1/timeline', {
    summary: sseSortPulseSummary,
    kind: 'note',
    workstream_id: wsCreated.workstream.id,
  });
  await waitForSseNowRefresh(
    cdp,
    sseSortEventsBefore,
    'Live SSE triggered Now refresh while Todo Priority sort is active',
    sseSortPulseSummary
  );
  await waitFor(
    () =>
      cdp.eval(
        `document.querySelector('[aria-label="Sort todos"] button[aria-pressed="true"]')?.innerText?.trim() === 'Priority'`
      ),
    6000,
    'Now Todo Priority sort preserved across live SSE'
  );
  // Switch back to Recent, and verify `By Stream` collapsible todo grouping survives live SSE
  await cdp.eval(`Array.from(document.querySelectorAll('[aria-label="Sort todos"] button')).find(b => b.innerText.trim() === 'Recent').click()`);
  await cdp.eval(`Array.from(document.querySelectorAll('[aria-label="Group todos"] button')).find(b => b.innerText.trim() === 'By Stream').click()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.querySelector('[aria-label="Group todos"] button[aria-pressed="true"]')?.innerText?.trim() === 'By Stream' && document.body.innerText.includes('cf-core-server →')`
      ),
    6000,
    'Now Todo list switches to By Stream collapsible workstream grouping'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('[aria-label="Group todos"] button')).find(b => b.innerText.trim() === 'Flat').click()`);
  // Verify Todo compact summary preview + View Markdown Doc modal on Now dashboard (survives live SSE)
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.textContent?.includes('Smoke Older P1 Todo'))?.click()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Summary preview') && document.body.innerText.includes('View Markdown Doc')`),
    6000,
    'Now Todo expands to compact Summary preview with View Markdown Doc link'
  );
  await cdp.eval(`document.querySelector('button[aria-label="View markdown document for Smoke Older P1 Todo"]')?.click()`);
  await waitFor(
    () =>
      cdp.eval(
        `Boolean(document.querySelector('[role="dialog"] h2')) && document.querySelector('[role="dialog"]')?.innerText.includes('Smoke Spec Heading') && Boolean(document.querySelector('[role="dialog"] button[aria-label="Open handling workstream smoke-dag-w2"]'))`
      ),
    6000,
    'Now Todo View Markdown Doc opens rich Markdown modal with handling workstream badge'
  );
  const sseViewEventsBefore = cdp.events.length;
  const sseViewPulseSummary = 'Concurrent SSE pulse while Todo Markdown modal is open';
  await apiPost('/api/v1/timeline', {
    summary: sseViewPulseSummary,
    kind: 'note',
    workstream_id: wsCreated.workstream.id,
  });
  await waitForSseNowRefresh(
    cdp,
    sseViewEventsBefore,
    'Live SSE triggered Now refresh while Todo Markdown modal is open',
    sseViewPulseSummary
  );
  await waitFor(
    () => cdp.eval(`document.querySelector('[role="dialog"]')?.innerText.includes('Smoke Spec Heading')`),
    6000,
    'Todo Markdown modal survives live SSE update'
  );
  // Now Todo modal is inspect-only (no Edit button inside modal); close cleanly
  const nowModalInspectOnly = await cdp.eval(
    `!document.querySelector('[role="dialog"] button[aria-label="Edit todo from document modal"]')`
  );
  if (!nowModalInspectOnly) {
    throw new Error('[Now] Todo Markdown modal on Now must be inspect-only without Edit button');
  }
  await cdp.eval(`document.querySelector('button[aria-label="Close todo document"]')?.click()`);
  await waitFor(
    () => cdp.eval(`!document.querySelector('[role="dialog"]')`),
    4000,
    'Todo Markdown modal closes cleanly'
  );
  // Seed standalone P1 Todo via API to verify Now renders it without triggering P1 urgent / Advance, supports inline P0-P3 priority triage via CAS update, shows unassigned/handler badges, and deletes cleanly
  await apiPost('/api/v1/todos/manage', {
    action: 'create',
    title: 'Smoke Standalone API Todo',
    priority: 1,
    status: 'next',
    clear_workstream: true,
    source: 'agent',
  });
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const txt = document.body.innerText || '';
        return txt.includes('Smoke Standalone API Todo') && !txt.includes('P1 urgent') && !txt.includes('Advance');
      })()`),
    8000,
    'API-seeded P1 Todo renders on Now without triggering P1 urgent / Advance'
  );
  await waitFor(
    () =>
      cdp.eval(
        `document.querySelector('select[aria-label="Priority for Smoke Standalone API Todo"]')?.value === '1'`
      ),
    5000,
    'Inline priority select visible on Now TodoCard'
  );
  await cdp.eval(`(() => {
    const sel = document.querySelector('select[aria-label="Priority for Smoke Standalone API Todo"]');
    const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set;
    setter.call(sel, '0');
    sel.dispatchEvent(new Event('change', { bubbles: true }));
  })()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.querySelector('select[aria-label="Priority for Smoke Standalone API Todo"]')?.value === '0' && !document.querySelector('select[aria-label="Priority for Smoke Standalone API Todo"]')?.disabled`
      ),
    8000,
    'Inline priority select updated Smoke Standalone API Todo to P0 cleanly'
  );
  const nowTodoBadges = await cdp.eval(`(() => ({
    hasNoWorkstream: Boolean(document.querySelector('span[title="Not linked to any workstream"]')),
    hasNoSubStream: Boolean(document.querySelector('span[title="No child workstream is handling this todo yet"]')),
    hasRunningHandler: Boolean(document.querySelector('button[aria-label="Open handling workstream smoke-dag-w2"]')),
    titles: Array.from(document.querySelectorAll('span[title]')).map((el) => el.getAttribute('title')),
  }))()`);
  if (!nowTodoBadges.hasNoWorkstream || !nowTodoBadges.hasNoSubStream || !nowTodoBadges.hasRunningHandler) {
    throw new Error(`[Now] Todo handler/unassigned badges invariant failed: ${JSON.stringify(nowTodoBadges)}`);
  }
  await cdp.eval(`document.querySelector('button[aria-label="Delete todo Smoke Standalone API Todo"]')?.click()`);
  await waitFor(
    () => cdp.eval(`!(document.body.innerText || '').includes('Smoke Standalone API Todo')`),
    6000,
    'Now TodoCard delete button removes standalone todo cleanly'
  );
  const noProjAgentCheck = await cdp.eval(`(() => {
    const text = document.body.innerText || '';
    return {
      hasNoProjectLabel: text.includes('no project · 0 edits'),
      hasPluginPathLeak: text.includes('.gemini/config/plugins'),
    };
  })()`);
  if (!noProjAgentCheck.hasNoProjectLabel || noProjAgentCheck.hasPluginPathLeak) {
    throw new Error(`[Now] No-project active agent label invariant failed: ${JSON.stringify(noProjAgentCheck)}`);
  }
  // Verify Active Agents (>6) auto-collapses & expands cleanly AND 14-Day Cadence renders real daily rollup tiles
  const footerCheck = await cdp.eval(`(() => {
    const toggleBtn = document.querySelector('button[aria-label="Show all active agents"]');
    const tiles = document.querySelectorAll('button[aria-label^="Inspect "]');
    const txt = document.body.innerText || '';
    return {
      hasCollapseToggle: Boolean(toggleBtn && toggleBtn.getAttribute('aria-expanded') === 'false'),
      tileCount: tiles.length,
      hasActiveDaysSummary: /\\d+ events · \\d+\\/14d/.test(txt),
    };
  })()`);
  if (!footerCheck.hasCollapseToggle || footerCheck.tileCount !== 14 || !footerCheck.hasActiveDaysSummary) {
    throw new Error(`[Now] Active Agents auto-collapse / 14-Day Cadence invariant failed: ${JSON.stringify(footerCheck)}`);
  }
  await cdp.eval(`document.querySelector('button[aria-label="Show all active agents"]').click()`);
  await waitFor(
    () => cdp.eval(`document.querySelector('button[aria-label="Collapse active agents"]')?.getAttribute('aria-expanded') === 'true' && document.body.innerText.includes('/tmp/smoke-agent-repo-1')`),
    5000,
    'Active Agents expands to show collapsed sessions'
  );
  await cdp.eval(`document.querySelector('button[aria-label="Collapse active agents"]').click()`);
  await waitFor(
    () => cdp.eval(`document.querySelector('button[aria-label="Show all active agents"]')?.getAttribute('aria-expanded') === 'false'`),
    5000,
    'Active Agents collapses back cleanly'
  );
  // Verify composite Workstream activity sorting: adding a child Todo promotes smoke-bg-stream to #0, and a fresh Milestone on cf-core-server promotes it back to #0
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const wsHeading = Array.from(document.querySelectorAll('h2')).find(h => h.innerText.includes('Workstreams & Progress'));
        const txt = wsHeading?.closest('section')?.innerText || '';
        const iMain = txt.indexOf('cf-core-server');
        const iBg = txt.indexOf('smoke-bg-stream');
        return iMain !== -1 && iBg !== -1 && iMain < iBg;
      })()`),
    8000,
    'Initial Now Workstream order has cf-core-server above smoke-bg-stream'
  );
  await sleep(25);
  await apiPost('/api/v1/todos/manage', {
    action: 'create',
    title: 'Child todo promotes parent workstream',
    workstream_id: bgWs.workstream.id,
  });
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const wsHeading = Array.from(document.querySelectorAll('h2')).find(h => h.innerText.includes('Workstreams & Progress'));
        const txt = wsHeading?.closest('section')?.innerText || '';
        const iMain = txt.indexOf('cf-core-server');
        const iBg = txt.indexOf('smoke-bg-stream');
        return iMain !== -1 && iBg !== -1 && iBg < iMain;
      })()`),
    8000,
    'Child Todo promotes smoke-bg-stream above cf-core-server via composite activity sort'
  );
  await sleep(25);
  await apiPost('/api/v1/timeline', {
    summary: 'Delivered DataFusion SQL and Parquet preview (latest activity)',
    details: 'Restores primary workstream to rank #0 via composite activity sort.',
    kind: 'milestone',
    commit_sha: 'abc1234',
    workstream_id: wsCreated.workstream.id,
  });
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const wsHeading = Array.from(document.querySelectorAll('h2')).find(h => h.innerText.includes('Workstreams & Progress'));
        const txt = wsHeading?.closest('section')?.innerText || '';
        const iMain = txt.indexOf('cf-core-server');
        const iBg = txt.indexOf('smoke-bg-stream');
        return iMain !== -1 && iBg !== -1 && iMain < iBg;
      })()`),
    8000,
    'Milestone promotes cf-core-server back above smoke-bg-stream'
  );
  // Verify Now Tier 2 left & right cards have balanced equal height without bottom empty void, and Timeline button jumps to Overview & Timeline
  const nowLayoutCheck = await cdp.eval(`(() => {
    const wsHeading = Array.from(document.querySelectorAll('h2')).find(h => h.innerText.includes('Workstreams & Progress'));
    const todoHeading = Array.from(document.querySelectorAll('h2')).find(h => h.innerText.includes('Todo & Blocker List'));
    const wsSec = wsHeading?.closest('section');
    const todoSec = todoHeading?.closest('section');
    const wsScroll = wsSec?.querySelector('.overflow-y-auto');
    if (!wsSec || !todoSec || !wsScroll) return { ok: false };
    const wsRect = wsSec.getBoundingClientRect();
    const todoRect = todoSec.getBoundingClientRect();
    const scrollRect = wsScroll.getBoundingClientRect();
    return {
      ok: Math.abs(wsRect.height - todoRect.height) <= 2 && wsRect.bottom - scrollRect.bottom <= 24,
      wsHeight: wsRect.height,
      todoHeight: todoRect.height,
      bottomGap: wsRect.bottom - scrollRect.bottom,
    };
  })()`);
  if (!nowLayoutCheck.ok) {
    throw new Error(`[Now] Balanced 2-column card layout invariant failed: ${JSON.stringify(nowLayoutCheck)}`);
  }

  // Verify manual Workstream Mark Done + open-todo archive prompt surviving live SSE + Reopen + 0-open-todo 1-click Mark Done
  const retireWs = await apiPost('/api/v1/workstreams/manage', {
    action: 'create',
    slug: 'smoke-retire-ws',
    title: 'Smoke Retire Workstream',
    goal: 'Verify manual Mark Done with open-todo archive prompt and Reopen',
  });
  await apiPost('/api/v1/todos/manage', {
    action: 'create',
    title: 'Unfinished smoke retire todo',
    workstream_id: retireWs.workstream.id,
  });
  await waitFor(
    () =>
      cdp.eval(
        `Boolean(Array.from(document.querySelectorAll('button')).find(b => b.innerText.trim() === 'Smoke Retire Workstream')?.closest('div.rounded-xl')?.innerText.includes('0/1 todos'))`
      ),
    8000,
    'Smoke Retire Workstream card rendered with 0/1 todos'
  );
  await cdp.eval(`(() => {
    const card = Array.from(document.querySelectorAll('button')).find(b => b.innerText.trim() === 'Smoke Retire Workstream')?.closest('div.rounded-xl');
    const btn = Array.from(card?.querySelectorAll('button') || []).find(b => b.innerText.includes('Mark Done'));
    btn.click();
  })()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('1 open todo(s) unfinished — complete, cancel, or keep them?') && document.body.innerText.includes('Done + Complete Todos')`),
    5000,
    'Mark Done 3-way open-todo confirmation prompt opens'
  );
  // Concurrent backend SSE write MUST NOT wipe the open confirmation prompt!
  await apiPost('/api/v1/timeline', {
    summary: 'Concurrent SSE pulse while Mark Done prompt is open',
    kind: 'milestone',
    workstream_id: wsCreated.workstream.id,
  });
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Concurrent SSE pulse while Mark Done prompt is open') && document.body.innerText.includes('1 open todo(s) unfinished — complete, cancel, or keep them?')`),
    8000,
    'Mark Done confirmation prompt survives live EventSource SSE revalidation'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.trim() === 'Done + Cancel Todos').click()`);
  await waitFor(
    () => cdp.eval(`!document.body.innerText.includes('Smoke Retire Workstream') && !document.body.innerText.includes('Unfinished smoke retire todo')`),
    8000,
    'Done + Cancel Todos archives Smoke Retire Workstream out of Active and cancels its open todo'
  );
  // Switch Now Workstreams filter to `done` -> Reopen -> switch back to `active` -> 1-click Mark Done (now 0 open todos)
  await cdp.eval(`(() => {
    const wsSec = Array.from(document.querySelectorAll('h2')).find(h => h.innerText.includes('Workstreams & Progress'))?.closest('section');
    Array.from(wsSec.querySelectorAll('button')).find(b => b.innerText.trim().toLowerCase() === 'done').click();
  })()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Smoke Retire Workstream') && Array.from(document.querySelectorAll('button')).some(b => b.innerText.includes('Reopen'))`),
    6000,
    'Done filter displays Smoke Retire Workstream with Reopen action'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Reopen')).click()`);
  await cdp.eval(`(() => {
    const wsSec = Array.from(document.querySelectorAll('h2')).find(h => h.innerText.includes('Workstreams & Progress'))?.closest('section');
    Array.from(wsSec.querySelectorAll('button')).find(b => b.innerText.trim().toLowerCase() === 'active').click();
  })()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Smoke Retire Workstream')`),
    6000,
    'Reopened Smoke Retire Workstream returns to Active view'
  );
  await cdp.eval(`(() => {
    const card = Array.from(document.querySelectorAll('button')).find(b => b.innerText.trim() === 'Smoke Retire Workstream')?.closest('div.rounded-xl');
    Array.from(card?.querySelectorAll('button') || []).find(b => b.innerText.includes('Mark Done')).click();
  })()`);
  await waitFor(
    () => cdp.eval(`!document.body.innerText.includes('Smoke Retire Workstream')`),
    6000,
    '0-open-todo Smoke Retire Workstream marks Done in 1 click without prompt'
  );

  // Regression gate: inline Todo cards must NOT show raw tod_* ID pills, and "View all N ->" must open Workstreams with Status: All
  await waitFor(
    () => cdp.eval(`(() => {
      const todoSec = Array.from(document.querySelectorAll('h2')).find(h => h.innerText.includes('Todo & Blocker List'))?.closest('section');
      return !!todoSec && !/\\btod_[0-9A-Z]+\\b/.test(todoSec.innerText);
    })()`),
    5000,
    'Inline Todo cards hide raw tod_* ID pills'
  );
  await cdp.eval(`(() => {
    const btn = Array.from(document.querySelectorAll('button')).find(b => /^View all \\d+/.test(b.innerText.trim()));
    if (!btn) throw new Error('View all button not found');
    btn.click();
  })()`);
  await waitFor(
    () => cdp.eval(`(() => {
      const sel = document.querySelector('select[aria-label="Filter workstreams by status"]');
      return !!sel && sel.value === 'all' && window.location.search.includes('wsStatus=all') && document.body.innerText.includes('Smoke Retire Workstream');
    })()`),
    6000,
    'View all N button opens Workstreams with Status: All showing completed workstreams too'
  );
  await cdp.eval(`window.history.back()`);
  await waitFor(
    () => cdp.eval(`(() => {
      const wsSec = Array.from(document.querySelectorAll('h2')).find(h => h.innerText.includes('Workstreams & Progress'))?.closest('section');
      return !!wsSec && document.body.innerText.includes('Today / Now') && Array.from(wsSec.querySelectorAll('button')).some(b => b.innerText.trim() === 'Timeline');
    })()`),
    6000,
    'Return to Now with hydrated workstream cards after View all regression check'
  );

  await cdp.eval(`(() => {
    const wsSec = Array.from(document.querySelectorAll('h2')).find(h => h.innerText.includes('Workstreams & Progress'))?.closest('section');
    Array.from(wsSec.querySelectorAll('button')).find(b => b.innerText.trim() === 'Timeline').click();
  })()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('SQL workbench live verified') && window.location.search === '?tab=workstreams&ws=cf-core-server'`),
    6000,
    'Now card Timeline button jumps directly to Workstreams Overview & Timeline'
  );
  await cdp.eval(`window.history.back()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Today / Now')`),
    6000,
    'Return to Now before Daily smoke'
  );

  // Click Daily -> verify Episodic Daily Log renders today's milestone, Deep Discussion badge, and preserves unsaved Brief draft across live SSE
  await cdp.eval(`Array.from(document.querySelectorAll('nav button')).find(b => b.innerText.trim() === 'Daily').click()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Daily Episodic Log') && document.body.innerText.includes('Delivered DataFusion SQL') && document.body.innerText.includes('Deep Discussion')`),
    8000,
    'Daily tab episodic dossier + Deep Discussion badge render'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Edit Brief / Note')).click()`);
  await waitFor(
    () => cdp.eval(`!!document.querySelector('input[aria-label="Daily headline"]')`),
    5000,
    'Daily note editor open'
  );
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[aria-label="Daily headline"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'Browser Smoke Daily Brief');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await apiPost('/api/v1/timeline', {
    summary: 'Concurrent SSE milestone during Daily note edit',
    details: 'Verifies Daily editor survives SSE refreshTick',
    kind: 'milestone',
    workstream_id: wsCreated.workstream.id,
  });
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Concurrent SSE milestone during Daily note edit')`),
    8000,
    'Live SSE milestone reflected in Daily view'
  );
  const dailyDraftSurvived = await cdp.eval(`document.querySelector('input[aria-label="Daily headline"]')?.value === 'Browser Smoke Daily Brief'`);
  if (!dailyDraftSurvived) {
    throw new Error('[Daily] Live SSE event wiped unsaved Daily headline draft!');
  }
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Save Daily Note')).click()`);
  await waitFor(
    () => cdp.eval(`!document.querySelector('input[aria-label="Daily headline"]') && document.body.innerText.includes('Browser Smoke Daily Brief')`),
    8000,
    'Daily note persisted and rendered'
  );
  // Verify Archived Conversations card title displays latest prompt directly (not first prompt or "Latest:" sub-row), then expand Inspect turns and verify default newest-first reverse order!
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const sec = Array.from(document.querySelectorAll('section')).find(s => s.innerText.includes('Archived Conversations'));
        const txt = sec ? sec.innerText : '';
        return txt.includes('Can we render Markdown turns in Daily?') && !txt.includes('Latest:') && !txt.includes('Let us design the conceptual memory taxonomy for the demo service.');
      })()`),
    8000,
    'Daily Archived Conversations card title shows latest question directly'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Inspect turns')).click()`);
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const sec = Array.from(document.querySelectorAll('section')).find(s => s.innerText.includes('Archived Conversations'));
        const txt = sec ? sec.innerText : '';
        const i3 = txt.indexOf('#3');
        const i2 = txt.indexOf('#2');
        const i1 = txt.indexOf('#1');
        return document.querySelectorAll('.wb-prose h3').length === 0 && txt.includes('### Conceptual Taxonomy') && txt.includes('Let us design the conceptual memory taxonomy for the demo service.') && txt.includes('(of 4 total)') && !txt.includes('Yesterday kickoff before midnight') && i3 !== -1 && i2 !== -1 && i1 !== -1 && i3 < i2 && i2 < i1;
      })()`),
    8000,
    'Daily Inspect turns default newest-first (#3 -> #2 -> #1) day-scoped plain-text rendering'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Load all turns (4)')).click()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('Yesterday kickoff before midnight') && document.body.innerText.includes('Showing all 4 session turn(s)')`
      ),
    8000,
    'Daily Load all turns reveals yesterday turn'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Selected day only (3)')).click()`);
  await waitFor(
    () => cdp.eval(`!document.body.innerText.includes('Yesterday kickoff before midnight')`),
    8000,
    'Daily Selected day only scopes back to today'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.trim() === 'Markdown').click()`);
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const h3s = Array.from(document.querySelectorAll('.wb-prose h3')).map(el => el.innerText.trim());
        const codes = Array.from(document.querySelectorAll('.wb-prose code')).map(el => el.innerText.trim());
        const hrs = document.querySelectorAll('.wb-prose hr').length;
        return h3s.includes('Conceptual Taxonomy') && codes.includes('init_set') && hrs >= 2;
      })()`),
    8000,
    'Daily Inspect turns opt-in Markdown rendering'
  );
  // Append a new live turn to deepTranscriptPath and re-ingest -> verify live SSE updates expanded Daily turns without resetting Markdown toggle!
  fs.appendFileSync(
    deepTranscriptPath,
    JSON.stringify({ type: 'user', timestamp: new Date().toISOString(), message: { content: 'Live appended turn visible immediately in Daily!' } }) + '\n'
  );
  await apiPost('/api/v1/transcripts/ingest', {
    path: deepTranscriptPath,
    host: 'claude',
    session_id: 'smoke-deep-discussion-1',
    cwd: '',
  });
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const sec = Array.from(document.querySelectorAll('section')).find(s => s.innerText.includes('Archived Conversations'));
        const txt = sec ? sec.innerText : '';
        const i4 = txt.indexOf('#4');
        const i3 = txt.indexOf('#3');
        return txt.includes('Live appended turn visible immediately in Daily!') && document.querySelectorAll('.wb-prose h3').length >= 1 && i4 !== -1 && i3 !== -1 && i4 < i3;
      })()`),
    8000,
    'Live SSE appended turn rendered at top (#4 before #3) in expanded Daily Inspect turns while preserving Markdown mode'
  );
  await assertCleanDom('Daily');

  // Deep-link from Daily to Workstream -> verify no custom top-bar Back/Forward buttons, no numeric badges on top-bar nav buttons, URL query sync, full Page.reload preserving Workstreams view, and native history.back()/forward() across reloads!
  const customNavCheck = await cdp.eval(
    `(() => { const btns = Array.from(document.querySelectorAll('nav[aria-label="Primary navigation"] button')); return btns.length === 8 && !document.querySelector('button[aria-label="Go back"]') && !document.querySelector('button[aria-label="Go forward"]') && btns.every(b => !/\\d/.test(b.innerText)); })()`
  );
  if (!customNavCheck) {
    throw new Error('Top-bar must neither show custom Go back / Go forward buttons nor numeric count badges on nav tabs');
  }
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.trim() === 'cf-core-server').click()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('SQL workbench live verified') && window.location.search.includes('tab=workstreams') && window.location.search.includes('ws=cf-core-server')`
      ),
    8000,
    'Deep-link from Daily into Workstreams syncs URL query params (?tab=workstreams&ws=cf-core-server)'
  );
  await cdp.send('Page.reload');
  await waitFor(
    () =>
      cdp.eval(
        `(document.body?.innerText || '').includes('SQL workbench live verified') && window.location.search.includes('tab=workstreams') && window.location.search.includes('ws=cf-core-server') && !(document.body?.innerText || '').includes('Today / Now')`
      ),
    8000,
    'Full browser Page.reload stays on Workstreams (cf-core-server) instead of resetting to Now'
  );
  await cdp.eval(`window.history.back()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Daily Episodic Log') && window.location.search.includes('tab=daily')`),
    8000,
    'Native browser history.back() after reload returns to Daily'
  );
  await cdp.eval(`window.history.forward()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('SQL workbench live verified') && window.location.search.includes('tab=workstreams')`),
    8000,
    'Native browser history.forward() after reload returns to Workstreams'
  );
  await cdp.eval(`window.history.back()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Daily Episodic Log')`),
    8000,
    'Native browser history.back() returns to Daily before continuing smoke'
  );

  // Verify streamlined grouped sidebar navigation labels (Work: Now|Daily|Workstreams, Knowledge: Memory|Skills|Inbox, Data: Views|Assets) + zero horizontal overflow + pixel-aligned 48px chrome header
  const navLabelsOk = await cdp.eval(`(() => {
    const labels = Array.from(document.querySelectorAll('nav[aria-label="Primary navigation"] button')).map(b => b.innerText.trim());
    const noOverflow = document.documentElement.scrollWidth <= window.innerWidth;
    const header = document.querySelector('header');
    const brandBtn = document.querySelector('aside svg[data-testid="chaosfold-brand-mark"]')?.closest('div');
    const chromeAligned = header && brandBtn
      ? Math.abs(header.getBoundingClientRect().height - brandBtn.getBoundingClientRect().height) <= 1
      : false;
    return noOverflow && chromeAligned && JSON.stringify(labels) === JSON.stringify(['Now', 'Daily', 'Workstreams', 'Memory', 'Skills', 'Inbox', 'Views', 'Assets']);
  })()`);
  if (!navLabelsOk) {
    throw new Error('[SideNav] Expected exact streamlined nav labels Now|Daily|Workstreams|Memory|Skills|Inbox|Views|Assets with aligned chrome header and zero horizontal overflow');
  }

  // Click Memory -> must default to Full Constellation (<svg> with nodes), show Islands (1) + Inbox (1), and allow one-click Attach Parent
  await cdp.eval(`Array.from(document.querySelectorAll('nav button')).find(b => b.innerText.trim() === 'Memory').click()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Full Constellation') && document.querySelectorAll('svg circle').length >= 3 && document.body.innerText.includes('Inbox (1)') && document.body.innerText.includes('Islands (1)')`),
    8000,
    'Memory Studio default Full Constellation SVG + Islands (1) + Inbox (1) badges'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Islands (1)')).click()`);
  await waitFor(
    () => cdp.eval(`document.querySelectorAll('[data-node]').length === 1`),
    6000,
    'Islands filter shows single unreachable island node'
  );
  await cdp.eval(`document.querySelector('[data-node]').dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Unreachable Graph Island') && document.body.innerText.includes('act:') && document.body.innerText.includes('cited') && !!document.querySelector('select[aria-label="Attach parent router"]')`),
    6000,
    'MemoryInspector opens with Unreachable Graph Island banner and activation badge'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.trim() === 'Attach Parent').click()`);
  await waitFor(
    () => cdp.eval(`!document.body.innerText.includes('Unreachable Graph Island') && !document.body.innerText.includes('Islands (1)')`),
    8000,
    'One-click Attach Parent clears island banner and Islands (1) badge via live SSE'
  );
  await cdp.eval(`document.querySelector('.fixed.inset-0').click()`);
  await waitFor(
    () => cdp.eval(`!document.querySelector('.fixed.inset-0')`),
    5000,
    'MemoryInspector closed cleanly'
  );
  // Seed a superseding memory on `personal.smoke-island`, verify Recent Updates newest-first stream + live SSE filter preservation, then reopen via White-Box Search Lab!
  await sleep(25);
  await fetch(`${baseUrl}/api/v1/memories/personal.smoke-island-v2`, {
    method: 'PUT',
    headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({
      title: 'Smoke Island V2',
      description: 'Updated guardrail superseding smoke-island',
      body: 'V2 details',
      scope_id: 'personal',
      add_parents: ['chaosfold.architecture'],
      add_edges: [{ kind: 'supersedes', dst: 'personal.smoke-island' }],
    }),
  });
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Recent Updates')).click()`);
  await waitFor(
    () =>
      cdp.eval(
        `window.location.search.includes('memMode=recent') && (document.body.textContent || '').includes('Last 24 Hours') && document.querySelector('[data-recent-key]')?.getAttribute('data-recent-key') === 'personal.smoke-island-v2'`
      ),
    8000,
    'Recent Updates mode syncs URL memMode=recent and orders newest memory first'
  );
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[placeholder*="Filter recent memories"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'smoke-island');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
    const stSel = document.querySelector('select[aria-label="Filter recent memories by status"]');
    const selSetter = Object.getOwnPropertyDescriptor(window.HTMLSelectElement.prototype, 'value').set;
    selSetter.call(stSel, 'all');
    stSel.dispatchEvent(new Event('change', { bubbles: true }));
  })()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.querySelectorAll('[data-recent-key]').length === 2 && document.body.innerText.includes('superseded → personal.smoke-island-v2')`
      ),
    6000,
    'Recent Updates filters by search + Status: All showing superseded lineage'
  );
  await sleep(20);
  await fetch(`${baseUrl}/api/v1/memories/personal.smoke-island-v3`, {
    method: 'PUT',
    headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({
      title: 'Smoke Island V3 Live SSE',
      description: 'Live SSE chronological update verification',
      body: 'V3 live SSE details',
      scope_id: 'personal',
      add_parents: ['chaosfold.architecture'],
    }),
  });
  await waitFor(
    () =>
      cdp.eval(
        `document.querySelector('[data-recent-key]')?.getAttribute('data-recent-key') === 'personal.smoke-island-v3' && document.querySelectorAll('[data-recent-key]').length === 3 && document.querySelector('input[placeholder*="Filter recent memories"]')?.value === 'smoke-island'`
      ),
    8000,
    'Recent Updates preserves search & status filters across live SSE while prepending newest memory'
  );
  // Attach a 2nd parent router to `personal.smoke-island-v3`, walk into the leaf from Recent Updates, walk upward via `parents (2)`, and detach the 2nd parent in MemoryInspector!
  await fetch(`${baseUrl}/api/v1/memories/personal.smoke-island-v3`, {
    method: 'PUT',
    headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({
      scope_id: 'personal',
      add_parents: ['alpha-service.stream-metrics'],
    }),
  });
  await sleep(80);
  await cdp.eval(`Array.from(document.querySelector('[data-recent-key="personal.smoke-island-v3"]').querySelectorAll('button')).find(b => b.innerText.includes('Walk')).click()`);
  await waitFor(
    () =>
      cdp.eval(
        `(document.body.textContent || '').includes('parents (2)') && !!document.querySelector('button[title="Walk upward to parent chaosfold.architecture"]') && !!document.querySelector('button[title="Walk upward to parent alpha-service.stream-metrics"]')`
      ),
    8000,
    'Graph-First Walk leaf card renders multi-parent upward chips (parents (2))'
  );
  await cdp.eval(`document.querySelector('button[title="Walk upward to parent chaosfold.architecture"]').click()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('Chaosfold Rust Memory Server Architecture') && document.body.innerText.includes('Smoke Island V3 Live SSE')`
      ),
    8000,
    'Clicking upward parent chip expands parent router and sibling children cleanly'
  );
  await cdp.eval(`(() => {
    const cards = Array.from(document.querySelectorAll('.grid > div'));
    const leafCard = cards.find(c => c.innerText.includes('Smoke Island V3 Live SSE'));
    Array.from(leafCard.querySelectorAll('button')).find(b => b.innerText.includes('Full Details')).click();
  })()`);
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const drawer = document.querySelector('.fixed.inset-0');
        if (!drawer) return false;
        const txt = drawer.textContent || '';
        const btns = Array.from(drawer.querySelectorAll('button')).map((b) => (b.textContent || '').trim());
        return (
          txt.includes('Smoke Island V3 Live SSE') &&
          txt.includes('parents (2)') &&
          btns.some((t) => t.includes('chaosfold.architecture')) &&
          btns.some((t) => t.includes('alpha-service.stream-metrics')) &&
          !drawer.querySelector('button[title^="Detach parent"]') &&
          !drawer.querySelector('input[placeholder*="Target memory key"]') &&
          !drawer.querySelector('input[placeholder*="Add search alias"]')
        );
      })()`),
    8000,
    'MemoryInspector drawer renders read-only parents (2) navigation chips without manual alias/edge/detach CRUD forms'
  );
  await cdp.eval(`(() => {
    const drawer = document.querySelector('.fixed.inset-0');
    const parentBtn = Array.from(drawer.querySelectorAll('button')).find((b) =>
      (b.textContent || '').includes('alpha-service.stream-metrics')
    );
    parentBtn.click();
  })()`);
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const drawer = document.querySelector('.fixed.inset-0');
        return Boolean(drawer) && (drawer.textContent || '').includes('alpha-service.stream-metrics') && !(drawer.textContent || '').includes('Smoke Island V3 Live SSE');
      })()`),
    8000,
    'Clicking read-only parent chip inside MemoryInspector navigates to parent memory'
  );
  await cdp.eval(`document.querySelector('.fixed.inset-0').click()`);
  await waitFor(
    () => cdp.eval(`!document.querySelector('.fixed.inset-0')`),
    5000,
    'MemoryInspector closed after read-only parent verification'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('White-Box Search Lab')).click()`);
  await waitFor(
    () =>
      cdp.eval(
        `!!document.querySelector('input[placeholder*="Search memories, todos"]') && Array.from(document.querySelectorAll('button')).some(b => b.innerText.trim() === 'Locate' && !b.disabled)`
      ),
    6000,
    'White-Box Search Lab input and idle Locate button visible'
  );
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[placeholder*="Search memories, todos"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'Standalone mental model awaiting');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
    Array.from(document.querySelectorAll('button')).find(b => b.innerText.trim() === 'Locate').click();
  })()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Guardrail (') && document.body.innerText.includes('WARNING: superseded by personal.smoke-island-v2')`),
    8000,
    'White-Box Search Lab renders inline Governing Router Guardrail and superseded_by warning'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Inspect Memory')).click()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('Superseded by Newer Memory') && document.body.textContent.includes('Governing Router Guardrail')`
      ),
    8000,
    'MemoryInspector renders Superseded-By banner and Governing Router Guardrail card'
  );
  await apiPost('/api/v1/timeline', {
    summary: 'Concurrent SSE event while MemoryInspector shows Guardrail & Superseded banners',
    kind: 'note',
    workstream_id: wsCreated.workstream.id,
  });
  await sleep(250);
  const inspectorSurvivedSse = await cdp.eval(
    `document.body.innerText.includes('Superseded by Newer Memory') && document.body.textContent.includes('Governing Router Guardrail')`
  );
  if (!inspectorSurvivedSse) {
    throw new Error('[Memory Studio] Live SSE event closed or wiped MemoryInspector!');
  }
  await cdp.eval(`document.querySelector('.fixed.inset-0').click()`);
  await waitFor(
    () => cdp.eval(`!document.querySelector('.fixed.inset-0')`),
    5000,
    'MemoryInspector closed after Guardrail verification'
  );
  await assertCleanDom('Memory Studio');
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Inbox (1)')).click()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Smoke Inbox learning pending promotion')`),
    8000,
    'Clicking Inbox (1) pill navigates to Inbox & Evals'
  );
  await assertCleanDom('Inbox & Evals');

  // Global search -> navigate away -> click top-nav Memory -> resets cleanly to Full Constellation with cleared search input
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[placeholder="White-box locate… (Enter)"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'DataFusion');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
    inp.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  })()`);
  await waitFor(
    () =>
      cdp.eval(
        `window.location.search.includes('tab=memory') && window.location.search.includes('memMode=locate') && window.location.search.includes('q=DataFusion')`
      ),
    6000,
    'Global search opens Memory Studio in locate mode with URL query'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('nav button')).find(b => b.innerText.trim() === 'Daily').click()`);
  await waitFor(
    () => cdp.eval(`window.location.search.includes('tab=daily')`),
    5000,
    'Navigated away from Memory locate to Daily'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('nav button')).find(b => b.innerText.trim() === 'Memory').click()`);
  await waitFor(
    () =>
      cdp.eval(
        `window.location.search === '?tab=memory' && document.querySelector('input[placeholder="White-box locate… (Enter)"]')?.value === '' && document.querySelectorAll('svg circle').length >= 3`
      ),
    8000,
    'Clicking top-nav Memory resets sticky locate query and lands on Full Constellation'
  );
  // Verify genuine browser Back/Forward symmetry after Memory top-nav reset
  await cdp.eval(`window.history.back()`);
  await waitFor(
    () => cdp.eval(`window.location.search.includes('tab=daily')`),
    5000,
    'Browser Back returns from reset Memory to Daily'
  );
  await cdp.eval(`window.history.back()`);
  await waitFor(
    () =>
      cdp.eval(
        `window.location.search.includes('tab=memory') && window.location.search.includes('memMode=locate') && window.location.search.includes('q=DataFusion') && document.querySelector('input[placeholder*="Search memories, todos"]')?.value === 'DataFusion'`
      ),
    8000,
    'Browser Back restores locate mode and query DataFusion cleanly'
  );
  await cdp.eval(`window.history.forward()`);
  await waitFor(
    () => cdp.eval(`window.location.search.includes('tab=daily')`),
    5000,
    'Browser Forward returns to Daily'
  );
  await cdp.eval(`window.history.forward()`);
  await waitFor(
    () =>
      cdp.eval(
        `window.location.search === '?tab=memory' && document.querySelectorAll('svg circle').length >= 3`
      ),
    8000,
    'Browser Forward returns to reset Full Constellation Memory'
  );

  // Click Workstreams -> default Overview & Timeline -> verify compact collapsible Workstream Cautions + Goal + Done/Doing/Next + Todo Enter-no-submit, PNG upload/Lightbox, Split/Preview Edit (surviving live SSE), Delete, and Timeline, then Spatial Board
  await cdp.eval(`Array.from(document.querySelectorAll('nav button')).find(b => b.innerText.trim() === 'Workstreams').click()`);
  await waitFor(
    () => cdp.eval(`(document.body.textContent || '').includes('Overview & Timeline') && !/Updated \\d{4}-\\d{2}-\\d{2} \\d{2}:\\d{2}/.test(document.body.innerText) && Array.from(document.querySelectorAll('[title]')).some(el => /^Updated \\d{4}-\\d{2}-\\d{2} \\d{2}:\\d{2}/.test(el.getAttribute('title') || '') && /^(?:\\d+[mhd] ago|\\d{4}-\\d{2}-\\d{2})$/.test((el.textContent || '').trim())) && (document.body.textContent || '').includes('Execution DAG (3)') && document.body.innerText.includes('3 sub-streams') && document.body.innerText.includes('Wait: smoke-dag-w2') && (document.body.textContent || '').includes('Workstream Cautions (1/5)') && document.body.innerText.includes('1 caution') && document.body.innerText.includes('+1 pending dream') && document.body.innerText.includes('Keep DataFusion schema backward-compatible') && document.querySelector('button[aria-label="Toggle workstream cautions"]')?.getAttribute('aria-expanded') === 'false' && !document.querySelector('input[placeholder="Add workstream caution (max 5)…"]') && (document.body.textContent || '').includes('Iteration Timeline') && document.body.innerText.includes('Delivered DataFusion SQL') && document.body.innerText.includes('abc1234') && document.body.innerText.includes('Adopted embedded Apache DataFusion')`),
    8000,
    'Workstreams default Overview & Timeline with Execution DAG, sub-streams tucking, compact last-updated badge + hover tooltip, and collapsed Workstream Cautions bar'
  );
  // Expand Workstream Cautions dropdown and seed unsaved caution draft before firing live SSE milestone to verify SSE open-state & draft preservation
  await cdp.eval(`document.querySelector('button[aria-label="Toggle workstream cautions"]').click()`);
  await waitFor(
    () => cdp.eval(`document.querySelector('button[aria-label="Toggle workstream cautions"]')?.getAttribute('aria-expanded') === 'true' && document.body.innerText.includes('unreviewed correction') && !!document.querySelector('input[placeholder="Add workstream caution (max 5)…"]')`),
    5000,
    'Workstream Cautions dropdown expanded on click'
  );
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[placeholder="Add workstream caution (max 5)…"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'Smoke Live Caution Added');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  // Verify Agent-First Workstreams Todos card omits manual composer on populated workstream, then seed a PNG-attached todo via daemon API and verify thumbnail, Lightbox, Split/Preview inline Edit surviving live SSE, and Delete
  const wsTodoState = await cdp.eval(`(() => ({
    hasManualInput: Boolean(document.querySelector('input[placeholder="Add todo for this workstream…"]')),
    hasManualUpload: Boolean(document.querySelector('input[aria-label="Upload workstream todo image"]')),
    hasFilter: Boolean(document.querySelector('input[aria-label="Filter workstream todos"]')),
  }))()`);
  if (wsTodoState.hasManualInput || wsTodoState.hasManualUpload || !wsTodoState.hasFilter) {
    throw new Error(`[Workstreams] Populated Agent-First Todo card invariant failed, got ${JSON.stringify(wsTodoState)}`);
  }
  const uploadedImgRes = await apiPost('/api/v1/todos/images', {
    filename: 'smoke-shot.png',
    data_base64: 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
  });
  await apiPost('/api/v1/todos/manage', {
    action: 'create',
    title: 'Smoke Editable Todo',
    workstream_id: wsCreated.workstream.id,
    status: 'next',
    source: 'agent_extracted',
    attachments: [uploadedImgRes.attachment],
  });
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const btn = document.querySelector('button[title="Preview smoke-shot.png"]');
        const img = btn?.querySelector('img');
        return !!document.querySelector('button[aria-label="Edit todo Smoke Editable Todo"]') && !!img && img.complete && img.naturalWidth === 1;
      })()`),
    8000,
    'Workstream Todo seeded via agent API renders with loaded 1x1 PNG thumbnail'
  );
  await cdp.eval(`document.querySelector('button[title="Preview smoke-shot.png"]').click()`);
  await waitFor(
    () => cdp.eval(`!!document.querySelector('[role="dialog"][aria-label="Image preview: smoke-shot.png"]')`),
    5000,
    'Workstream Todo image Lightbox dialog opens'
  );
  await cdp.eval(`document.querySelector('button[aria-label="Close image preview"]').click()`);
  await waitFor(
    () => cdp.eval(`!document.querySelector('[role="dialog"][aria-label="Image preview: smoke-shot.png"]')`),
    5000,
    'Workstream Todo image Lightbox dialog closes'
  );
  await cdp.eval(`document.querySelector('button[aria-label="Edit todo Smoke Editable Todo"]').click()`);
  await waitFor(
    () =>
      cdp.eval(
        `!!document.querySelector('input[aria-label="Edit todo title"]') && document.querySelector('[role="dialog"]')?.innerText.toLowerCase().includes('live preview')`
      ),
    5000,
    'Workstream Todo spacious Split Markdown editor opens with Live Preview'
  );
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[aria-label="Edit todo title"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'Smoke Edited Todo Saved');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
    const area = document.querySelector('textarea[aria-label="Edit todo description"]');
    const areaSetter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set;
    areaSetter.call(area, '## Live Edited Heading\\n\\nExpandable detail body only shown on click');
    area.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await waitFor(
    () => cdp.eval(`document.querySelector('[role="dialog"]')?.innerText.includes('Live Edited Heading')`),
    5000,
    'Split Markdown live preview renders edited heading immediately'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('[aria-label="Todo editor view mode"] button')).find(b => b.innerText.trim() === 'Preview')?.click()`);
  await waitFor(
    () =>
      cdp.eval(
        `!document.querySelector('[role="dialog"] textarea[aria-label="Edit todo description"]') && document.querySelector('[role="dialog"]')?.innerText.includes('Live Edited Heading')`
      ),
    5000,
    'Preview tab switches Workstream Todo modal to full-width preview'
  );
  await apiPost('/api/v1/timeline', {
    summary: 'Concurrent SSE milestone during inline Todo edit',
    details: 'Verifies inline Todo draft & Preview mode survive SSE refreshTick',
    kind: 'milestone',
    workstream_id: wsCreated.workstream.id,
  });
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Concurrent SSE milestone during inline Todo edit')`),
    8000,
    'Live SSE milestone reflected while inline Todo editor stays open'
  );
  const todoDraftSurvived = await cdp.eval(
    `document.querySelector('input[aria-label="Edit todo title"]')?.value === 'Smoke Edited Todo Saved' && !document.querySelector('[role="dialog"] textarea[aria-label="Edit todo description"]') && document.querySelector('[role="dialog"]')?.innerText.includes('Live Edited Heading') && document.querySelector('input[placeholder="Add workstream caution (max 5)…"]')?.value === 'Smoke Live Caution Added'`
  );
  if (!todoDraftSurvived) {
    throw new Error('[Workstreams] Live SSE event wiped unsaved inline Todo Preview draft or Workstream Caution draft!');
  }
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.trim() === 'Add Caution').click()`);
  await waitFor(
    () => cdp.eval(`(document.body.textContent || '').includes('Workstream Cautions (2/5)') && document.body.innerText.includes('Smoke Live Caution Added')`),
    6000,
    'Workstream Caution added inline after surviving live SSE'
  );
  await cdp.eval(`document.querySelector('button[aria-label="Save todo changes"]').click()`);
  await waitFor(
    () => cdp.eval(`!!document.querySelector('button[aria-label="Delete todo Smoke Edited Todo Saved"]') && !!document.querySelector('[role="tablist"][aria-label="Filter workstream todos by status"]') && !document.body.innerText.includes('Expandable detail body only shown on click')`),
    6000,
    'Workstream inline Todo edit saved with description collapsed by default'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Smoke Edited Todo Saved')).click()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Expandable detail body only shown on click')`),
    5000,
    'Clicking Todo item expands detailed description inline'
  );
  await cdp.eval(`document.querySelector('button[aria-label="Delete todo Smoke Edited Todo Saved"]').click()`);
  await waitFor(
    () => cdp.eval(`!document.body.innerText.includes('Smoke Edited Todo Saved')`),
    6000,
    'Workstream Todo deleted cleanly'
  );
  // Verify Workstream Todo sort toggle + Master Todo handler/unassigned badges: default Recent (newest P2 above older P1) -> Priority (P1 above newer P2) -> survives SSE
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const active = document.querySelector('[aria-label="Sort workstream todos"] button[aria-pressed="true"]')?.innerText?.trim();
        const nodes = Array.from(document.querySelectorAll('div, span, button')).filter(el => el.childElementCount === 0);
        const newEl = nodes.find(el => el.textContent?.trim() === 'Smoke Newest P2 Todo');
        const oldEl = nodes.find(el => el.textContent?.trim() === 'Smoke Older P1 Todo');
        const txt = document.body.innerText || '';
        const hasBadges =
          txt.includes('1 claimed · 1 unassigned') &&
          txt.includes('No sub-stream') &&
          Boolean(document.querySelector('button[aria-label="Open handling workstream smoke-dag-w2"]'));
        return active === 'Recent' && hasBadges && !!(newEl && oldEl && (newEl.compareDocumentPosition(oldEl) & Node.DOCUMENT_POSITION_FOLLOWING));
      })()`),
    6000,
    'Workstream Todo list defaults to Recent sort with Master claimed/unassigned counts and handling workstream badge'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('[aria-label="Sort workstream todos"] button')).find(b => b.innerText.trim() === 'Priority').click()`);
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const active = document.querySelector('[aria-label="Sort workstream todos"] button[aria-pressed="true"]')?.innerText?.trim();
        const nodes = Array.from(document.querySelectorAll('div, span, button')).filter(el => el.childElementCount === 0);
        const newEl = nodes.find(el => el.textContent?.trim() === 'Smoke Newest P2 Todo');
        const oldEl = nodes.find(el => el.textContent?.trim() === 'Smoke Older P1 Todo');
        return active === 'Priority' && !!(newEl && oldEl && (oldEl.compareDocumentPosition(newEl) & Node.DOCUMENT_POSITION_FOLLOWING));
      })()`),
    6000,
    'Workstream Todo list switches to Priority sort with P1 above newer P2'
  );
  // Clean up seeded sort-check todos so downstream assertions stay isolated
  await apiPost('/api/v1/todos/manage', { action: 'delete', id: sortOldP1.todo.id });
  await apiPost('/api/v1/todos/manage', { action: 'delete', id: sortNewP2.todo.id });
  // Verify Structured Artifacts (@ws/*) multi-version preview & SSE state preservation
  await waitFor(
    () =>
      cdp.eval(
        `(document.body.textContent || '').includes('Structured Artifacts (1)') && document.body.innerText.includes('@ws/smoke_scores') && document.body.innerText.includes('3 rows')`
      ),
    6000,
    'Structured Artifacts (@ws/smoke_scores v2) card rendered in Workstreams Overview'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.trim() === 'Preview').click()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('3.15') && document.body.innerText.includes('Hide Preview')`),
    6000,
    'Structured Artifact v2 tabular preview rendered'
  );
  await cdp.eval(`(() => {
    const sel = document.querySelector('select[aria-label="Select version for @ws/smoke_scores"]');
    const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set;
    setter.call(sel, 'v1');
    sel.dispatchEvent(new Event('change', { bubbles: true }));
  })()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('1.25') && !document.body.innerText.includes('3.15')`),
    6000,
    'Structured Artifact version dropdown switched preview to v1'
  );
  await apiPost('/api/v1/timeline', {
    summary: 'Concurrent SSE milestone while inspecting @ws/smoke_scores v1',
    kind: 'note',
    workstream_id: wsCreated.workstream.id,
  });
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Concurrent SSE milestone while inspecting @ws/smoke_scores v1')`),
    8000,
    'Live SSE milestone reflected while Structured Artifact v1 preview is open'
  );
  const artifactPreviewSurvivedSse = await cdp.eval(
    `document.body.innerText.includes('1.25') && document.body.innerText.includes('Hide Preview') && document.querySelector('select[aria-label="Select version for @ws/smoke_scores"]')?.value === 'v1'`
  );
  if (!artifactPreviewSurvivedSse) {
    throw new Error('[Workstreams] Live SSE event wiped open Structured Artifact v1 preview!');
  }
  await assertCleanDom('Workstreams Overview & Timeline');
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Spatial Board')).click()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('design-latest.md') && document.body.innerText.includes('Chaosfold Rust Memory Server Architecture')`),
    8000,
    'Spatial Board newest ref + relevant memory'
  );
  await assertCleanDom('Workstreams Spatial Board');

  // Click References -> open design-latest.md -> fire REAL live SSE events concurrently -> doc MUST stay open!
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('References (')).click()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('design-latest.md')`),
    8000,
    'References list loaded'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('design-latest.md')).click()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('Design Latest') && !!document.querySelector('[data-testid="mermaid-diagram"] svg') && document.querySelectorAll('.katex').length >= 2 && document.querySelectorAll('.katex-display').length >= 1`
      ),
    10000,
    'Reference doc Markdown + Mermaid SVG + KaTeX math rendered'
  );
  await apiPost('/api/v1/timeline', {
    summary: 'Concurrent live SSE milestone during doc reading',
    details: 'Verifies SSE refreshTick never wipes activeRef',
    kind: 'milestone',
    workstream_id: wsCreated.workstream.id,
  });
  await apiPost('/api/v1/workstreams/manage', {
    action: 'add_ref',
    slug: 'cf-core-server',
    ref_name: 'design-live-sse.md',
    ref_description: 'Added live via SSE while reading design-latest.md',
    ref_content: '# Live SSE Ref',
  });
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('design-live-sse.md')`),
    8000,
    'SSE live refresh updated References list'
  );
  const refPreserved = await cdp.eval(`({
    hasOpenDoc: document.body.innerText.includes('Design Latest'),
    hasMermaidSvg: !!document.querySelector('[data-testid="mermaid-diagram"] svg'),
    hasKatexDisplay: !!document.querySelector('.katex-display'),
    hasEmptyPlaceholder: document.body.innerText.includes('Select a reference document on the left'),
  })`);
  if (
    !refPreserved.hasOpenDoc ||
    !refPreserved.hasMermaidSvg ||
    !refPreserved.hasKatexDisplay ||
    refPreserved.hasEmptyPlaceholder
  ) {
    throw new Error(`SSE refresh wiped open Reference doc or rich Markdown blocks: ${JSON.stringify(refPreserved)}`);
  }
  await assertCleanDom('Workstreams References Under Live SSE');

  // Click Workstreams Assets tab -> verify auto-aggregated `@ws/smoke_scores` (WS Data + DataTableExplorer), link catalog asset `Smoke Parquet Summary`, verify live SSE state preservation, and deep-link to Assets & SQL!
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => /^Assets \\(\\d+\\)$/.test(b.innerText.trim())).click()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('WS Data') && (document.body.textContent || '').includes('Live Asset Preview') && document.body.innerText.includes('3.15')`
      ),
    8000,
    'Workstreams Assets tab renders auto-aggregated @ws/smoke_scores with live DataTableExplorer preview'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Link Asset')).click()`);
  await waitFor(
    () => cdp.eval(`!!document.querySelector('button[aria-label="Bind Smoke Parquet Summary"]')`),
    6000,
    'Workstreams Assets Link Asset picker lists Smoke Parquet Summary'
  );
  await cdp.eval(`document.querySelector('button[aria-label="Bind Smoke Parquet Summary"]').click()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('Smoke Parquet Summary') && document.body.innerText.includes('12168') && Array.from(document.querySelectorAll('button')).some(b => b.innerText.trim() === 'Unlink')`
      ),
    8000,
    'Explicitly bound Smoke Parquet Summary renders live Parquet preview and Unlink button'
  );
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[aria-label="Filter workstream assets"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'Parquet');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await apiPost('/api/v1/timeline', {
    summary: 'Concurrent live SSE milestone while browsing Workstream Assets tab',
    kind: 'note',
    workstream_id: wsCreated.workstream.id,
  });
  await sleep(250);
  const wsAssetsSurvivedSse = await cdp.eval(
    `document.querySelector('input[aria-label="Filter workstream assets"]')?.value === 'Parquet' && document.body.innerText.includes('12168')`
  );
  if (!wsAssetsSurvivedSse) {
    throw new Error('[Workstreams Assets] Live SSE event wiped filter or selected asset preview!');
  }
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Open in Assets & SQL')).click()`);
  await waitFor(
    () =>
      cdp.eval(
        `window.location.search.includes('tab=assets') && window.location.search.includes('asset=') && document.body.innerText.includes('Smoke Parquet Summary') && document.body.innerText.includes('12168')`
      ),
    8000,
    'Open in Assets & SQL deep-links directly to selected Smoke Parquet Summary'
  );
  await assertCleanDom('Workstreams Assets Deep-Link');

  // Click Skills -> verify 3-column package hierarchy (SKILL.md + scripts/ + references/), script preview, and live SSE state preservation
  await cdp.eval(`Array.from(document.querySelectorAll('nav button')).find(b => b.innerText.trim() === 'Skills').click()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('Skills Studio') && document.body.innerText.includes('Quality Audit Smoke') && !document.body.innerText.includes('Smoke Retired SOP') && (document.body.textContent || '').includes('Package Files (3)') && document.body.innerText.includes('scripts/') && document.body.innerText.includes('references/') && document.body.innerText.includes('Smoke Quality Audit') && !/Updated \\d{4}-\\d{2}-\\d{2} \\d{2}:\\d{2}/.test(document.body.innerText) && Array.from(document.querySelectorAll('[title]')).some(el => /^Updated \\d{4}-\\d{2}-\\d{2} \\d{2}:\\d{2}/.test(el.getAttribute('title') || '') && /^(?:\\d+[mhd] ago|\\d{4}-\\d{2}-\\d{2})$/.test((el.textContent || '').trim()))`
      ),
    8000,
    'Skills Studio renders active skill catalog (hiding deprecated skills by default), internal folder hierarchy, compact updated timestamp + tooltip, and SKILL.md'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.trim() === 'Show inactive').click()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Smoke Retired SOP') && document.body.innerText.includes('Showing inactive')`),
    6000,
    'Skills Studio Show inactive filter reveals deprecated skill'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('audit.sh')).click()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('echo smoke-skill-ok')`),
    6000,
    'Skills Studio previews scripts/audit.sh without 501 error'
  );
  await apiPost('/api/v1/timeline', {
    summary: 'Concurrent SSE milestone while inspecting scripts/audit.sh in Skills Studio',
    kind: 'note',
    workstream_id: wsCreated.workstream.id,
  });
  await sleep(250);
  const skillsSurvivedSse = await cdp.eval(`document.body.innerText.includes('echo smoke-skill-ok') && document.body.innerText.includes('Showing inactive') && document.body.innerText.includes('Smoke Retired SOP')`);
  if (!skillsSurvivedSse) {
    throw new Error('[Skills Studio] Live SSE event wiped selected script preview or Show inactive filter!');
  }
  await assertCleanDom('Skills Studio');

  // Click Assets -> verify skills are excluded from Data Assets & click Smoke Parquet Summary -> MUST render <table> with INGRESS & 12168 (not <pre> PAR1!)
  await cdp.eval(`Array.from(document.querySelectorAll('nav button')).find(b => b.innerText.trim() === 'Assets').click()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Smoke Parquet Summary') && !document.body.innerText.includes('Quality Audit Smoke')`),
    8000,
    'Assets list loaded with Skills cleanly excluded'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Smoke Parquet Summary')).click()`);
  await waitFor(
    () => cdp.eval(`document.querySelectorAll('table th').length >= 2 && document.body.innerText.includes('12168') && document.body.innerText.includes('PARQUET · 2 loaded') && !/Updated \\d{4}-\\d{2}-\\d{2} \\d{2}:\\d{2}/.test(document.body.innerText) && Array.from(document.querySelectorAll('[title]')).some(el => /^Updated \\d{4}-\\d{2}-\\d{2} \\d{2}:\\d{2}/.test(el.getAttribute('title') || '') && /^(?:\\d+[mhd] ago|\\d{4}-\\d{2}-\\d{2})$/.test((el.textContent || '').trim()))`),
    8000,
    'Parquet DataTableExplorer preview and compact asset last-updated timestamp + tooltip rendered'
  );
  // Exercise native DataTableExplorer search, sort, and fullscreen Expand modal on Parquet asset
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[aria-label="Search Smoke Parquet Summary"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'EGRESS');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('9314') && !document.body.innerText.includes('12168')`),
    5000,
    'DataTableExplorer live search filters Parquet rows'
  );
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[aria-label="Search Smoke Parquet Summary"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, '');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await cdp.eval(`document.querySelector('button[aria-label="Expand Smoke Parquet Summary"]').click()`);
  await waitFor(
    () => cdp.eval(`!!document.querySelector('[role="dialog"][aria-label="Table explorer: Smoke Parquet Summary"]')`),
    5000,
    'DataTableExplorer fullscreen Expand modal opens'
  );
  await cdp.eval(`document.querySelector('button[aria-label="Close table explorer"]').click()`);
  await waitFor(
    () => cdp.eval(`!document.querySelector('[role="dialog"][aria-label="Table explorer: Smoke Parquet Summary"]')`),
    5000,
    'DataTableExplorer fullscreen Expand modal closes'
  );
  await assertCleanDom('Assets Parquet Preview');

  // Click Smoke Binary File -> MUST show binary fallback message, zero garbled chars
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Smoke Binary File')).click()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('cannot be rendered as plain text')`),
    8000,
    'Binary preview fallback card'
  );
  await assertCleanDom('Assets Binary Preview');

  // Click Smoke Event Collection Folder -> MUST NOT trigger HTTP 400; shows Browse Files guidance prompt, then previews selected subpath file
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Smoke Event Collection Folder')).click()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('This asset is a directory / cloud prefix collection') && document.body.innerText.includes('Browse Files')`
      ),
    8000,
    'Collection asset guidance prompt rendered without HTTP 400'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.trim() === 'Browse Files').click()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('part-001.csv')`),
    8000,
    'Collection Browse Files lists part-001.csv'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('part-001.csv')).click()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('(part-001.csv)') && document.body.innerText.includes('SVC.A1')`
      ),
    8000,
    'Collection subpath file preview rendered'
  );
  await assertCleanDom('Assets Collection Subpath Preview');

  // Verify Top-Bar `Views` (`DynamicView`) + `DetailDrawer` Markdown Ref + Live SSE State-Preservation!
  await cdp.eval(`Array.from(document.querySelectorAll('nav button')).find(b => b.innerText.trim() === 'Views').click()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('Service Smoke Monitor') && document.body.innerText.includes('145.00') && document.body.innerText.includes('All Checks Green') && document.body.innerText.includes('Smoke Composed Range & Distribution') && document.body.innerText.includes('Smoke HBar Chart') && !/Updated \\d{4}-\\d{2}-\\d{2} \\d{2}:\\d{2}/.test(document.body.innerText) && Array.from(document.querySelectorAll('[title]')).some(el => /^Updated \\d{4}-\\d{2}-\\d{2} \\d{2}:\\d{2}/.test(el.getAttribute('title') || '') && /^(?:\\d+[mhd] ago|\\d{4}-\\d{2}-\\d{2})$/.test((el.textContent || '').trim()))`
      ),
    8000,
    'DynamicView Service Smoke Monitor, compact last-updated timestamp + tooltip, & composable chart rendered in real Chrome'
  );
  // Verify default_collapsed secondary data_table starts collapsed, expands on click, and stays expanded across live SSE!
  await waitFor(
    () =>
      cdp.eval(
        `Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Smoke Raw Levels (Collapsed)'))?.getAttribute('aria-expanded') === 'false'`
      ),
    5000,
    'DynamicView default_collapsed secondary data_table starts collapsed'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Smoke Raw Levels (Collapsed)')).click()`);
  await waitFor(
    () =>
      cdp.eval(
        `Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Smoke Raw Levels (Collapsed)'))?.getAttribute('aria-expanded') === 'true' && document.body.innerText.includes('SLO Floor')`
      ),
    5000,
    'DynamicView secondary data_table expands on click'
  );
  // Switch composed chart group_by pill to Auth AUTH-SVC -> verify subtitle updates before SSE
  await cdp.eval(`Array.from(document.querySelectorAll('[aria-label="Chart group selector"] button')).find(b => b.innerText.includes('Auth AUTH-SVC')).click()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('Load Up · Load 1.1x') && Array.from(document.querySelectorAll('[aria-label="Chart group selector"] button')).find(b => b.innerText.includes('Auth AUTH-SVC'))?.getAttribute('aria-pressed') === 'true'`
      ),
    5000,
    'Composed chart group_by switched to Auth AUTH-SVC'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('td')).find(td => td.innerText.trim() === 'Gateway Team').click()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Gateway Smoke SLO') && !!document.querySelector('aside[aria-label="Row detail drawer"]')`),
    8000,
    'DynamicView DetailDrawer opened and loaded linked Workstream Markdown Ref'
  );
  // Concurrent backend `chaosfold data put` triggers real SSE `view_checked` -> updates p99_ms to 139.50 WITHOUT closing open DetailDrawer, collapsing expanded table, OR resetting active chart group_by pill!
  await apiPost('/api/v1/data/manage', {
    action: 'put',
    target: '@shared/ops/smoke_samples',
    format: 'csv',
    content: `service,p99_ms,sample_ts\nGW-API,139.5,${new Date().toISOString()}\nAUTH-SVC,455.0,${new Date().toISOString()}\n`,
  });
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('139.50') && document.body.innerText.includes('Gateway Smoke SLO') && !!document.querySelector('aside[aria-label="Row detail drawer"]') && Array.from(document.querySelectorAll('[aria-label="Chart group selector"] button')).find(b => b.innerText.includes('Auth AUTH-SVC'))?.getAttribute('aria-pressed') === 'true' && Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Smoke Raw Levels (Collapsed)'))?.getAttribute('aria-expanded') === 'true'`
      ),
    8000,
    'Live SSE view_checked updated DynamicView snapshot to 139.50 while preserving open DetailDrawer, expanded secondary table, and active chart group_by pill'
  );
  await assertCleanDom('DynamicView + Live SSE DetailDrawer Preservation');

  // Switch isolated Space to `sandbox` -> verify strict visual isolation + live `?space=sandbox` SSE
  await waitFor(
    () => cdp.eval(`!!document.querySelector('select[aria-label="Active space"]')`),
    8000,
    'Space switcher rendered in top bar'
  );
  await cdp.eval(`(() => {
    const sel = document.querySelector('select[aria-label="Active space"]');
    const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set;
    setter.call(sel, 'sandbox');
    sel.dispatchEvent(new Event('change', { bubbles: true }));
  })()`);
  await waitFor(
    () => cdp.eval(`window.location.search.includes('space=sandbox') && !document.body.innerText.includes('Smoke Parquet Summary')`),
    8000,
    'Space switched to sandbox with default assets strictly isolated'
  );
  // Keep in-document SPA navigation immediately after Space switch to verify live ?space=sandbox EventSource handoff without full page reload
  await cdp.eval(`Array.from(document.querySelectorAll('nav button')).find(b => b.innerText.includes('Workstreams')).click()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('sandbox-corp-ws') && !document.body.innerText.includes('cf-core-server') && Array.from(document.querySelectorAll('button')).some(b => b.innerText.trim().startsWith('References'))`
      ),
    8000,
    'Sandbox workstream detail visible and default workstream strictly hidden'
  );
  // Concurrent SSE write inside `sandbox` updates live References without error
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.trim().startsWith('References')).click()`);
  await apiPost(
    '/api/v1/workstreams/manage',
    {
      action: 'add_ref',
      slug: 'sandbox-corp-ws',
      ref_name: 'sandbox-live-sse.md',
      ref_description: 'Live SSE inside isolated sandbox space',
      ref_content: '# Sandbox Live SSE',
    },
    { 'X-Kernel-Space': 'sandbox' }
  );
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('sandbox-live-sse.md')`),
    8000,
    'Live SSE event delivered inside sandbox space'
  );
  // Verify Agent-First Now empty-state onboarding cards in empty sandbox project scope (after live Space-switch SSE verification)
  await cdp.send('Page.navigate', {
    url: `${baseUrl}/?space=sandbox&tab=now&scope=${encodeURIComponent('project:git.example.com/sandbox')}`,
  });
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('Agent-First Workstreams') && document.body.innerText.includes('Agent-First Todo Inbox') && document.body.innerText.includes('Record this plan as a Chaosfold todo')`
      ),
    8000,
    'Empty sandbox project scope renders Agent-First Workstreams and Todo onboarding cards'
  );
  await cdp.send('Page.navigate', { url: `${baseUrl}/?space=sandbox&tab=workstreams` });
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('sandbox-corp-ws')`),
    8000,
    'Returned to sandbox All scopes before Memory Studio check'
  );
  // Verify Memory Studio under `All scopes` when `personal` has 0 memories (only `project:git.example.com/sandbox` has memories)
  await cdp.eval(`Array.from(document.querySelectorAll('nav button')).find(b => b.innerText.trim() === 'Memory').click()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('1 init roots · 1 memories')`),
    8000,
    'Sandbox Memory Studio header counts project-only init root under All scopes'
  );
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('Graph-First Walk')).click()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('CheckoutSvc Deploy Ops Router')`),
    8000,
    'Sandbox Graph-First Walk renders project-only init root under All scopes when personal is empty'
  );
  const sandboxTodoRes = await apiPost(
    '/api/v1/todos/manage',
    {
      action: 'create',
      title: 'checkout_api BatchFetch parallel read smoke',
      description: 'Verify exact tod_* ID search in White-Box Search Lab',
      workstream_id: 'sandbox-corp-ws',
      priority: 1,
      status: 'open',
    },
    { 'X-Kernel-Space': 'sandbox' }
  );
  const sandboxTodoId = sandboxTodoRes.todo.id;

  await cdp.eval(`Array.from(document.querySelectorAll('button')).find(b => b.innerText.includes('White-Box Search Lab')).click()`);
  await waitFor(
    () =>
      cdp.eval(
        `!!document.querySelector('input[placeholder*="Search memories, todos"]') && Array.from(document.querySelectorAll('button')).some(b => b.innerText.trim() === 'Locate' && !b.disabled)`
      ),
    6000,
    'Sandbox White-Box Search Lab input and idle Locate button visible'
  );
  const leakedDomainText = await cdp.eval(
    `/DEMO_LEAK_CANARY|UNEXPECTED_FIXTURE_TOKEN/.test(document.body.innerText)`
  );
  if (leakedDomainText) {
    throw new Error('White-Box Search Lab leaked hardcoded domain fixture strings!');
  }
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[placeholder*="Search memories, todos"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'CheckoutSvc Deploy Ops');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
    Array.from(document.querySelectorAll('button')).find(b => b.innerText.trim() === 'Locate').click();
  })()`);
  await waitFor(
    () => cdp.eval(`document.body.innerText.includes('Project-only init root when personal scope has zero memories')`),
    8000,
    'Sandbox White-Box Search Lab locates project-only memory under All scopes when personal is empty'
  );
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[placeholder*="Search memories, todos"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, ${JSON.stringify(sandboxTodoId)});
    inp.dispatchEvent(new Event('input', { bubbles: true }));
    Array.from(document.querySelectorAll('button')).find(b => b.innerText.trim() === 'Locate').click();
  })()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('checkout_api BatchFetch parallel read smoke') && document.body.innerText.includes('Copy ID')`
      ),
    8000,
    'Sandbox White-Box Search Lab locates todo by exact tod_* ID'
  );
  await assertCleanDom('Isolated Sandbox Space Live SSE');

  // Mobile 390x844 (iPhone) viewport regression check: zero horizontal overflow & full-width Master <-> Detail drill-down
  await cdp.send('Emulation.setDeviceMetricsOverride', {
    width: 390,
    height: 844,
    deviceScaleFactor: 2,
    mobile: false,
  });
  await cdp.send('Page.navigate', { url: `${baseUrl}/?space=sandbox&tab=workstreams` });
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const aside = document.querySelector('main aside');
        return !!(aside && aside.innerText.includes('sandbox-corp-ws') && aside.getBoundingClientRect().width >= 370);
      })()`),
    8000,
    'Mobile Workstreams list fills full 390px viewport width without side-by-side sliver crush'
  );
  const mobileListCheck = await cdp.eval(`(() => {
    const aside = document.querySelector('main aside');
    const detail = aside?.nextElementSibling;
    const spaceSel = document.querySelector('select[aria-label="Active space"]');
    return {
      docScrollW: document.documentElement.scrollWidth,
      asideW: aside ? Math.round(aside.getBoundingClientRect().width) : 0,
      detailW: detail ? Math.round(detail.getBoundingClientRect().width) : -1,
      spaceVisible: !!(spaceSel && spaceSel.getBoundingClientRect().right <= 390),
    };
  })()`);
  if (
    mobileListCheck.docScrollW > 390 ||
    mobileListCheck.asideW < 370 ||
    mobileListCheck.detailW !== 0 ||
    !mobileListCheck.spaceVisible
  ) {
    throw new Error(
      `[Mobile 390x844] Workstreams list layout invariant failed: ${JSON.stringify(mobileListCheck)}`
    );
  }

  // Tap workstream item on mobile -> switches to full-width 390px detail pane with Back button
  await cdp.eval(`Array.from(document.querySelectorAll('main aside button')).find(b => b.innerText.includes('sandbox-corp-ws')).click()`);
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const backBtn = document.querySelector('button[aria-label="Back to workstreams list"]');
        const aside = document.querySelector('main aside');
        const detail = aside?.nextElementSibling;
        return !!(backBtn && backBtn.getBoundingClientRect().width > 0 && detail && detail.getBoundingClientRect().width >= 370);
      })()`),
    5000,
    'Mobile Workstreams detail pane fills full 390px viewport width'
  );
  await cdp.eval(`document.querySelector('button[aria-label="Back to workstreams list"]').click()`);
  await waitFor(
    () => cdp.eval(`document.querySelector('main aside')?.getBoundingClientRect().width >= 370`),
    5000,
    'Mobile Back button returns to full-width Workstreams list'
  );
  await cdp.send('Emulation.clearDeviceMetricsOverride');

  // Verify 60s single-use QR pairing flow (`POST /api/v1/auth/pair` -> `/?pair=<code>` -> `POST /auth/exchange` -> URL stripped -> replay rejected)
  const pairIssued = await apiPost('/api/v1/auth/pair', { ttl_secs: 60 });
  if (!pairIssued.ok || !String(pairIssued.code || '').startsWith('pair_')) {
    throw new Error(`POST /api/v1/auth/pair failed: ${JSON.stringify(pairIssued)}`);
  }
  await cdp.send('Network.clearBrowserCookies');
  await cdp.send('Page.navigate', { url: `${baseUrl}/?pair=${encodeURIComponent(pairIssued.code)}` });
  await waitFor(
    () =>
      cdp.eval(
        `!window.location.search.includes('pair=') && !!document.querySelector('aside svg[data-testid="chaosfold-brand-mark"]') && !!document.querySelector('nav[aria-label="Primary navigation"]') && !document.body.innerText.includes('Unlock Local Chaosfold Workbench')`
      ),
    8000,
    'Single-use ?pair=<code> exchanged via POST /auth/exchange, stripped from URL, and unlocked Workbench'
  );
  const replayRes = await fetch(`${baseUrl}/auth/exchange`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ code: pairIssued.code }),
  });
  if (replayRes.status !== 401) {
    throw new Error(`Expected 401 on replayed single-use pair code, got ${replayRes.status}`);
  }

  // Verify negotiated HTTP gzip compression in real Chrome (static JS bundle gzipped; SSE/healthz uncompressed)
  const gzippedJsAsset = cdp.events.find(
    (e) =>
      e.method === 'Network.responseReceived' &&
      /\/assets\/.*\.js(?:\?|$)/.test(String(e.params?.response?.url || '')) &&
      String(
        e.params?.response?.headers?.['content-encoding'] ||
          e.params?.response?.headers?.['Content-Encoding'] ||
          ''
      )
        .toLowerCase()
        .includes('gzip')
  );
  if (!gzippedJsAsset) {
    throw new Error('Expected Chrome to receive Content-Encoding: gzip for /assets/*.js bundle');
  }

  // Phase-1 zero-error check before starting intentional-409 concurrency regressions
  assertCdpClean(cdp.events, [], 'phase-1');
  const expectedHttpErrors = [];

  // Concurrent-edit optimistic concurrency regression:
  // Open Edit Doc -> edit goal -> mutate current_state remotely via API -> SSE delivers conflict warning ->
  // Save MUST hit 409 Conflict instead of silently clobbering remote current_state -> Reload Latest restores remote text.
  await cdp.send('Page.navigate', {
    url: `${baseUrl}/?space=default&tab=workstreams&ws=cf-core-server`,
  });
  await waitFor(
    () =>
      cdp.eval(
        `Array.from(document.querySelectorAll('button')).some((b) => b.innerText.includes('Edit Doc'))`
      ),
    8000,
    'Workstream detail ready for concurrent edit regression'
  );
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('Edit Doc')).click()`
  );
  await waitFor(
    () => cdp.eval(`Boolean(document.querySelector('input[placeholder="Workstream goal"]'))`),
    5000,
    'Edit Doc form opened'
  );
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[placeholder="Workstream goal"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'Local concurrent draft goal');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  const remoteStateMarker = '# Status\nRemote agent concurrent update preserved.';
  await apiPost('/api/v1/workstreams/manage', {
    action: 'update',
    slug: 'cf-core-server',
    current_state: remoteStateMarker,
  });
  await waitFor(
    () =>
      cdp.eval(
        `Boolean(document.querySelector('[role="alert"]')) && document.querySelector('input[placeholder="Workstream goal"]')?.value === 'Local concurrent draft goal'`
      ),
    8000,
    'SSE surfaced remote conflict banner while preserving local goal draft'
  );
  const wsConflictBeforeIdx = cdp.events.length;
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Save').click()`
  );
  await waitFor(
    () =>
      cdp.eval(
        `Boolean(document.querySelector('[role="alert"]')?.innerText.includes('409 Conflict')) && Array.from(document.querySelectorAll('button')).some((b) => b.innerText.trim() === 'Reload Latest' && !b.disabled)`
      ),
    6000,
    'Save rejected with 409 Conflict and enabled Reload Latest button'
  );
  recordExpectedHttpErrorAfter(cdp, wsConflictBeforeIdx, expectedHttpErrors, {
    method: 'POST',
    pathPattern: /^\/api\/v1\/workstreams\/manage$/,
    status: 409,
    label: 'Workstream concurrent Edit Doc 409',
  });
  const wsAfterConflict = await fetch(`${baseUrl}/api/v1/workstreams/cf-core-server`, {
    headers: { Authorization: `Bearer ${token}` },
  }).then((r) => r.json());
  if (wsAfterConflict.workstream?.current_state !== remoteStateMarker) {
    throw new Error(
      `Remote current_state was clobbered after Save: ${JSON.stringify(wsAfterConflict.workstream?.current_state)}`
    );
  }
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Reload Latest').click()`
  );
  await waitFor(
    () =>
      cdp.eval(
        `!document.querySelector('input[placeholder="Workstream goal"]') && document.body.innerText.includes('Remote agent concurrent update preserved.')`
      ),
    5000,
    'Reload Latest restored remote workstream state cleanly'
  );

  // In-flight SSE fetch race regression (P2):
  // Delay one genuine SSE-triggered GET /api/v1/workstreams/cf-core-server -> open Edit Doc and type
  // while that GET is pending -> release response -> editor MUST stay open & preserve draft!
  await cdp.eval(`(() => {
    const origFetch = window.fetch.bind(window);
    window.__deferredDetailPending = false;
    window.__releaseDeferredDetail = null;
    window.fetch = function(input, init) {
      const url = typeof input === 'string' ? input : (input && input.url) || '';
      if (url.includes('/api/v1/workstreams/cf-core-server') && (!init || !init.method || init.method === 'GET')) {
        window.fetch = origFetch;
        window.__deferredDetailPending = true;
        return origFetch(input, init).then((resp) => new Promise((resolve) => {
          window.__releaseDeferredDetail = () => resolve(resp);
        }));
      }
      return origFetch(input, init);
    };
  })()`);
  await apiPost('/api/v1/workstreams/manage', {
    action: 'update',
    slug: 'cf-core-server',
    current_state: '# Status\nIn-flight SSE remote state update.',
  });
  await waitFor(
    () => cdp.eval(`Boolean(window.__deferredDetailPending && window.__releaseDeferredDetail)`),
    8000,
    'Genuine SSE detail fetch intercepted while in flight'
  );
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('Edit Doc')).click()`
  );
  await waitFor(
    () => cdp.eval(`Boolean(document.querySelector('input[placeholder="Workstream goal"]'))`),
    5000,
    'Edit Doc opened while SSE fetch in flight'
  );
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[placeholder="Workstream goal"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'Unsaved in-flight draft');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await cdp.eval(`window.__releaseDeferredDetail()`);
  await waitFor(
    () =>
      cdp.eval(
        `Boolean(document.querySelector('[role="alert"]')) && document.querySelector('input[placeholder="Workstream goal"]')?.value === 'Unsaved in-flight draft'`
      ),
    5000,
    'Delayed SSE response preserved open editor and unsaved in-flight draft'
  );
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Cancel').click()`
  );

  // Delayed POST mutation callback after switching workstreams (P2):
  // Click Pin on cf-core-server with delayed POST response -> switch to smoke-bg-stream ->
  // release POST response -> URL AND detail heading MUST remain on smoke-bg-stream!
  await cdp.eval(`(() => {
    const origFetch = window.fetch.bind(window);
    window.__deferredPinPending = false;
    window.__releaseDeferredPin = null;
    window.fetch = function(input, init) {
      const url = typeof input === 'string' ? input : (input && input.url) || '';
      if (url.includes('/api/v1/workstreams/manage') && init && String(init.method || '').toUpperCase() === 'POST') {
        window.fetch = origFetch;
        window.__deferredPinPending = true;
        return origFetch(input, init).then((resp) => new Promise((resolve) => {
          window.__releaseDeferredPin = () => resolve(resp);
        }));
      }
      return origFetch(input, init);
    };
  })()`);
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Pin').click()`
  );
  await waitFor(
    () => cdp.eval(`Boolean(window.__deferredPinPending && window.__releaseDeferredPin)`),
    8000,
    'Delayed Pin POST intercepted while in flight'
  );
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('smoke-bg-stream')).click()`
  );
  await waitFor(
    () =>
      cdp.eval(
        `window.location.search.includes('ws=smoke-bg-stream') && document.querySelector('h1')?.innerText.includes('smoke-bg-stream')`
      ),
    8000,
    'Navigated to smoke-bg-stream while cf-core-server Pin POST pending'
  );
  await cdp.eval(`window.__releaseDeferredPin()`);
  await waitFor(
    () =>
      cdp.eval(
        `Array.from(document.querySelectorAll('button')).some((b) => b.innerText.includes('cf-core-server') && b.innerText.includes('pinned'))`
      ),
    8000,
    'Sidebar list refreshed with cf-core-server pinned badge'
  );
  await sleep(300);
  const postSwitchState = await cdp.eval(`({
    search: window.location.search,
    heading: document.querySelector('h1')?.innerText || ''
  })`);
  if (
    !postSwitchState.search.includes('ws=smoke-bg-stream') ||
    !postSwitchState.heading.includes('smoke-bg-stream')
  ) {
    throw new Error(
      `Delayed Pin POST overwrote newly selected workstream: ${JSON.stringify(postSwitchState)}`
    );
  }

  // Editor session generation regressions (P2):
  // (a) A -> Save (delayed) -> B -> A -> fresh Edit Doc -> release old Save -> fresh draft survives
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('cf-core-server')).click()`
  );
  await waitFor(
    () => cdp.eval(`document.querySelector('h1')?.innerText.includes('cf-core-server')`),
    8000,
    'Returned to cf-core-server for editor generation regression'
  );
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('Edit Doc')).click()`
  );
  await waitFor(
    () => cdp.eval(`Boolean(document.querySelector('input[placeholder="Workstream goal"]'))`),
    5000,
    'Edit Doc opened for A->B->A save test'
  );
  await cdp.eval(`(() => {
    const origFetch = window.fetch.bind(window);
    window.__deferredSave1Pending = false;
    window.__releaseDeferredSave1 = null;
    window.fetch = function(input, init) {
      const url = typeof input === 'string' ? input : (input && input.url) || '';
      if (url.includes('/api/v1/workstreams/manage') && init && String(init.method || '').toUpperCase() === 'POST') {
        window.fetch = origFetch;
        window.__deferredSave1Pending = true;
        return origFetch(input, init).then((resp) => new Promise((resolve) => {
          window.__releaseDeferredSave1 = () => resolve(resp);
        }));
      }
      return origFetch(input, init);
    };
  })()`);
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[placeholder="Workstream goal"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'Delayed save 1 goal');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Save').click()`
  );
  await waitFor(
    () => cdp.eval(`Boolean(window.__deferredSave1Pending && window.__releaseDeferredSave1)`),
    8000,
    'Delayed Save 1 POST intercepted'
  );
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('smoke-bg-stream')).click()`
  );
  await waitFor(
    () => cdp.eval(`document.querySelector('h1')?.innerText.includes('smoke-bg-stream')`),
    8000,
    'Switched to smoke-bg-stream during Save 1'
  );
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('cf-core-server')).click()`
  );
  await waitFor(
    () => cdp.eval(`document.querySelector('h1')?.innerText.includes('cf-core-server')`),
    8000,
    'Returned to cf-core-server during Save 1'
  );
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('Edit Doc')).click()`
  );
  await waitFor(
    () => cdp.eval(`Boolean(document.querySelector('input[placeholder="Workstream goal"]'))`),
    5000,
    'Fresh Edit Doc opened after returning to cf-core-server'
  );
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[placeholder="Workstream goal"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'Second fresh draft must survive');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await cdp.eval(`window.__releaseDeferredSave1()`);
  await sleep(350);
  const abaDraft = await cdp.eval(
    `document.querySelector('input[placeholder="Workstream goal"]')?.value || null`
  );
  if (abaDraft !== 'Second fresh draft must survive') {
    throw new Error(`Old Save 1 clobbered fresh A->B->A editor draft: ${JSON.stringify(abaDraft)}`);
  }

  // (b) Same workstream: Save (delayed) -> Cancel -> Edit Doc -> release old Save -> new draft survives
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Cancel').click()`
  );
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('Edit Doc')).click()`
  );
  await waitFor(
    () => cdp.eval(`Boolean(document.querySelector('input[placeholder="Workstream goal"]'))`),
    5000,
    'Edit Doc opened for Cancel->Reopen save test'
  );
  await cdp.eval(`(() => {
    const origFetch = window.fetch.bind(window);
    window.__deferredSave2Pending = false;
    window.__releaseDeferredSave2 = null;
    window.fetch = function(input, init) {
      const url = typeof input === 'string' ? input : (input && input.url) || '';
      if (url.includes('/api/v1/workstreams/manage') && init && String(init.method || '').toUpperCase() === 'POST') {
        window.fetch = origFetch;
        window.__deferredSave2Pending = true;
        return origFetch(input, init).then((resp) => new Promise((resolve) => {
          window.__releaseDeferredSave2 = () => resolve(resp);
        }));
      }
      return origFetch(input, init);
    };
  })()`);
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[placeholder="Workstream goal"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'Delayed save 2 goal');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Save').click()`
  );
  await waitFor(
    () => cdp.eval(`Boolean(window.__deferredSave2Pending && window.__releaseDeferredSave2)`),
    8000,
    'Delayed Save 2 POST intercepted'
  );
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Cancel').click()`
  );
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('Edit Doc')).click()`
  );
  await waitFor(
    () => cdp.eval(`Boolean(document.querySelector('input[placeholder="Workstream goal"]'))`),
    5000,
    'Reopened Edit Doc after Cancel'
  );
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[placeholder="Workstream goal"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'New editor draft after cancel');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await cdp.eval(`window.__releaseDeferredSave2()`);
  await sleep(350);
  const cancelReopenDraft = await cdp.eval(
    `document.querySelector('input[placeholder="Workstream goal"]')?.value || null`
  );
  if (cancelReopenDraft !== 'New editor draft after cancel') {
    throw new Error(
      `Old Save 2 clobbered Cancel->Reopen editor draft: ${JSON.stringify(cancelReopenDraft)}`
    );
  }
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Cancel').click()`
  );

  // (c) Same-slug reselection while refs GET is pending MUST NOT strand refs loading (P2)
  await cdp.eval(`(() => {
    const origFetch = window.fetch.bind(window);
    window.__deferredRefsPending = false;
    window.__releaseDeferredRefs = null;
    window.fetch = function(input, init) {
      const url = typeof input === 'string' ? input : (input && input.url) || '';
      if (url.includes('/api/v1/workstreams/cf-core-server/refs')) {
        window.fetch = origFetch;
        window.__deferredRefsPending = true;
        return origFetch(input, init).then((resp) => new Promise((resolve) => {
          window.__releaseDeferredRefs = () => resolve(resp);
        }));
      }
      return origFetch(input, init);
    };
  })()`);
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => /^References\\b/i.test(b.innerText.trim())).click()`
  );
  await waitFor(
    () => cdp.eval(`Boolean(window.__deferredRefsPending && window.__releaseDeferredRefs)`),
    8000,
    'Pending refs GET intercepted'
  );
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('cf-core-server')).click()`
  );
  await cdp.eval(`window.__releaseDeferredRefs()`);
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('design-latest.md') && !document.body.innerText.includes('Showing 0 of 0')`
      ),
    5000,
    'Same-slug sidebar click did not strand pending refs load'
  );

  // (d) Stale-switch render gate: switching to pending workstream hides stale detail ("Loading workstream…")
  await cdp.eval(`(() => {
    const origFetch = window.fetch.bind(window);
    window.__deferredBgDetail = null;
    window.fetch = function(input, init) {
      const url = typeof input === 'string' ? input : (input && input.url) || '';
      if (url.includes('/api/v1/workstreams/smoke-bg-stream') && (!init || !init.method || init.method === 'GET')) {
        window.fetch = origFetch;
        return origFetch(input, init).then((resp) => new Promise((resolve) => {
          window.__deferredBgDetail = () => resolve(resp);
        }));
      }
      return origFetch(input, init);
    };
  })()`);
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('smoke-bg-stream')).click()`
  );
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('Loading workstream…') && !document.querySelector('h1')?.innerText.includes('cf-core-server')`
      ),
    5000,
    'Switching to pending workstream hides previous workstream detail'
  );
  await waitFor(() => cdp.eval(`Boolean(window.__deferredBgDetail)`), 5000, 'Pending bg detail intercepted');
  await cdp.eval(`window.__deferredBgDetail()`);
  await waitFor(
    () => cdp.eval(`document.querySelector('h1')?.innerText.includes('smoke-bg-stream')`),
    5000,
    'Pending bg workstream rendered after release'
  );

  // (e) Todo 409 conflict draft preservation + live SSE todo_deleted removal (in Workstreams Todo editor)
  const occTodo = await apiPost('/api/v1/todos/manage', {
    action: 'create',
    title: 'Smoke OCC Delete Target',
    status: 'inbox',
    workstream_id: wsCreated.workstream.id,
  });
  await cdp.send('Page.navigate', {
    url: `${baseUrl}/?space=default&tab=workstreams&ws=cf-core-server`,
  });
  await waitFor(
    () => cdp.eval(`Boolean(document.querySelector('button[aria-label="Edit todo Smoke OCC Delete Target"]'))`),
    8000,
    'OCC Todo visible in Workstreams Todos card'
  );
  await cdp.eval(`document.querySelector('button[aria-label="Edit todo Smoke OCC Delete Target"]').click()`);
  await waitFor(
    () => cdp.eval(`Boolean(document.querySelector('input[aria-label="Edit todo title"]'))`),
    5000,
    'Todo edit modal opened'
  );
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[aria-label="Edit todo title"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'Local OCC Todo Draft');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await apiPost('/api/v1/todos/manage', {
    action: 'update',
    id: occTodo.todo.id,
    title: 'Remote OCC Todo Winner',
  });
  const todoConflictBeforeIdx = cdp.events.length;
  await cdp.eval(`document.querySelector('button[aria-label="Save todo changes"]').click()`);
  await waitFor(
    () =>
      cdp.eval(
        `Boolean(document.querySelector('[role="alert"]')?.innerText.includes('409 Conflict')) && document.querySelector('input[aria-label="Edit todo title"]')?.value === 'Local OCC Todo Draft' && Array.from(document.querySelectorAll('button')).some((b) => b.innerText.trim() === 'Overwrite with My Draft' && !b.disabled)`
      ),
    6000,
    'Todo 409 conflict alert preserved unsaved title draft with enabled Overwrite button'
  );
  recordExpectedHttpErrorAfter(cdp, todoConflictBeforeIdx, expectedHttpErrors, {
    method: 'POST',
    pathPattern: /^\/api\/v1\/todos\/manage$/,
    status: 409,
    label: 'Todo concurrent edit 409',
  });
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Overwrite with My Draft').click()`
  );
  await waitFor(
    () =>
      cdp.eval(
        `!document.querySelector('[role="dialog"]') && document.body.innerText.includes('Local OCC Todo Draft')`
      ),
    6000,
    'Todo overwrite succeeded with fresh revision'
  );
  await apiPost('/api/v1/todos/manage', { action: 'delete', id: occTodo.todo.id });
  await waitFor(
    () => cdp.eval(`!document.body.innerText.includes('Local OCC Todo Draft')`),
    6000,
    'Live SSE todo_deleted removed deleted todo without reload'
  );

  // (f) MemoryInspector 409 conflict draft preservation
  await cdp.send('Page.navigate', {
    url: `${baseUrl}/?space=default&tab=memory&inspect=chaosfold.architecture`,
  });
  await waitFor(
    () =>
      cdp.eval(
        `Array.from(document.querySelectorAll('button')).some((b) => b.innerText.trim() === 'Edit')`
      ),
    8000,
    'MemoryInspector opened for 409 draft preservation regression'
  );
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Edit').click()`
  );
  await waitFor(
    () => cdp.eval(`Boolean(document.querySelector('button')?.innerText !== undefined && Array.from(document.querySelectorAll('button')).some((b) => b.innerText.trim() === 'Save Changes'))`),
    5000,
    'MemoryInspector entered edit mode'
  );
  await cdp.eval(`(() => {
    const inp = document.querySelector('.fixed input:not([type="checkbox"])');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'Unsaved Memory Conflict Draft');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await fetch(`${baseUrl}/api/v1/memories/chaosfold.architecture`, {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${token}` },
    body: JSON.stringify({ title: 'Remote Memory Winner Title' }),
  });
  const memConflictBeforeIdx = cdp.events.length;
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Save Changes').click()`
  );
  await waitFor(
    () =>
      cdp.eval(
        `Boolean(document.querySelector('[role="alert"]')?.innerText.includes('409 Conflict')) && document.querySelector('.fixed input:not([type="checkbox"])')?.value === 'Unsaved Memory Conflict Draft' && Array.from(document.querySelectorAll('button')).some((b) => b.innerText.trim() === 'Reload Latest' && !b.disabled)`
      ),
    6000,
    'MemoryInspector 409 preserved local draft and surfaced enabled Reload Latest button'
  );
  recordExpectedHttpErrorAfter(cdp, memConflictBeforeIdx, expectedHttpErrors, {
    method: 'PUT',
    pathPattern: /^\/api\/v1\/memories\/chaosfold\.architecture$/,
    status: 409,
    label: 'MemoryInspector concurrent edit 409',
  });
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Reload Latest').click()`
  );
  await waitFor(
    () =>
      cdp.eval(
        `document.querySelector('.fixed input:not([type="checkbox"])')?.value === 'Remote Memory Winner Title'`
      ),
    5000,
    'MemoryInspector Reload Latest synced remote title'
  );

  // (g) DailyView 409 conflict draft preservation
  await cdp.send('Page.navigate', { url: `${baseUrl}/?space=default&tab=daily` });
  await waitFor(
    () =>
      cdp.eval(
        `Array.from(document.querySelectorAll('button')).some((b) => b.innerText.includes('Edit Brief / Note'))`
      ),
    8000,
    'DailyView ready for 409 draft preservation regression'
  );
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('Edit Brief / Note')).click()`
  );
  await waitFor(
    () => cdp.eval(`Boolean(document.querySelector('input[aria-label="Daily headline"]'))`),
    5000,
    'DailyView note editor opened'
  );
  await cdp.eval(`(() => {
    const inp = document.querySelector('input[aria-label="Daily headline"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    setter.call(inp, 'Unsaved Daily Conflict Draft');
    inp.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  const activeDailyDate = await cdp.eval(`document.querySelector('h1')?.innerText?.trim() || 'today'`);
  await fetch(`${baseUrl}/api/v1/daily/${encodeURIComponent(activeDailyDate)}`, {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${token}` },
    body: JSON.stringify({ headline: 'Remote Daily Winner Headline' }),
  });
  const dailyConflictBeforeIdx = cdp.events.length;
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('Save Daily Note')).click()`
  );
  await waitFor(
    () =>
      cdp.eval(
        `Boolean(document.querySelector('[role="alert"]')?.innerText.includes('409 Conflict')) && document.querySelector('input[aria-label="Daily headline"]')?.value === 'Unsaved Daily Conflict Draft' && Array.from(document.querySelectorAll('button')).some((b) => b.innerText.trim() === 'Overwrite with My Draft' && !b.disabled)`
      ),
    6000,
    'DailyView 409 preserved local headline draft and surfaced enabled Overwrite button'
  );
  recordExpectedHttpErrorAfter(cdp, dailyConflictBeforeIdx, expectedHttpErrors, {
    method: 'PUT',
    pathPattern: /^\/api\/v1\/daily\/[^/]+$/,
    status: 409,
    label: 'DailyView concurrent edit 409',
  });
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Overwrite with My Draft').click()`
  );
  await waitFor(
    () =>
      cdp.eval(
        `!document.querySelector('input[aria-label="Daily headline"]') && document.body.innerText.includes('Unsaved Daily Conflict Draft')`
      ),
    6000,
    'DailyView overwrite saved cleanly with refreshed revision'
  );

  // (h) AssetsSqlView live SSE selectedAsset reconciliation
  const listedAssets = await fetch(`${baseUrl}/api/v1/assets?exclude_skills=true&limit=20`, {
    headers: { Authorization: `Bearer ${token}` },
  }).then((r) => r.json());
  const firstAsset = listedAssets.assets[0];
  await cdp.send('Page.navigate', {
    url: `${baseUrl}/?space=default&tab=assets&asset=${encodeURIComponent(firstAsset.id)}`,
  });
  await waitFor(
    () =>
      cdp.eval(
        `window.location.search.includes('tab=assets') && document.querySelector('h2')?.innerText?.trim() === ${JSON.stringify(firstAsset.title)} && Boolean(document.querySelector('button[title="Replica status & Golden Invariant doctor"] .bg-emerald-500'))`
      ),
    8000,
    'AssetsSqlView loaded target asset with live SSE connected'
  );
  await apiPost('/api/v1/assets/manage', {
    action: 'describe',
    asset_id: firstAsset.id,
    title: 'Live SSE Reconciled Asset Title',
    description: 'Updated remotely via API while inspector open',
  });
  await waitFor(
    () =>
      cdp.eval(
        `document.querySelector('h2')?.innerText?.trim() === 'Live SSE Reconciled Asset Title' && document.body.innerText.includes('Updated remotely via API while inspector open')`
      ),
    8000,
    'AssetsSqlView reconciled selectedAsset metadata live via SSE'
  );

  // (i) W4 End-to-End Regressions: 422 Broken View Archive (SEAM_01), Canvas 409 Overwrite (S7_05),
  //     Promote Append without clobbering existing memory (S7_01), and Create WS 409 (S7_02)
  await apiPost('/api/v1/data/manage', {
    action: 'put',
    target: '@shared/ops/w4_smoke_metrics',
    format: 'csv',
    content: 'service,p99_ms\nSVC-A,110.5\nSVC-B,195.0\n',
  });
  await apiPost('/api/v1/views/manage', {
    action: 'put',
    target: '@shared/ops/w4_smoke_broken_view',
    content: JSON.stringify({
      schema_v: 1,
      title: 'W4 Smoke Broken View',
      inputs: { m: 'data://shared/ops/w4_smoke_metrics' },
      queries: {
        main: {
          sql: 'SELECT service, p99_ms FROM m',
          assertions: [{ id: 'min1', severity: 'error', rule: { type: 'min_rows', value: 1 } }],
        },
      },
      blocks: [{ id: 'b', type: 'assertion_banner', query: 'main' }],
    }),
  });
  await apiPost('/api/v1/assets/manage', {
    action: 'disable',
    asset_id: 'data://shared/ops/w4_smoke_metrics',
    reason: 'retired for W4 SEAM_01 smoke test',
  });
  const brokenViewBeforeIdx = cdp.events.length;
  await cdp.send('Page.navigate', {
    url: `${baseUrl}/?space=default&tab=views&view=${encodeURIComponent('view://shared/ops/w4_smoke_broken_view')}`,
  });
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('INACTIVE_INPUT_DATASET') && Array.from(document.querySelectorAll('button')).some((b) => b.innerText.trim() === 'Archive Broken View')`
      ),
    8000,
    'W4 SEAM_01: 422 broken view surfaced diagnostics and Archive Broken View button'
  );
  recordExpectedHttpErrorAfter(cdp, brokenViewBeforeIdx, expectedHttpErrors, {
    method: 'GET',
    pathPattern: /^\/api\/v1\/views\/run$/,
    status: 422,
    label: 'W4 SEAM_01 broken view 422 diagnostics',
  });
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Archive Broken View').click()`
  );
  await waitFor(
    async () => {
      const ls = await apiPost('/api/v1/views/manage', { action: 'ls', scope: 'all' });
      return !(ls.items || []).some((v) => v.uri === 'view://shared/ops/w4_smoke_broken_view');
    },
    8000,
    'W4 SEAM_01: Archive Broken View retired broken 422 view cleanly'
  );

  // W4 S7_05: WorkstreamCanvas 409 Conflict -> Reload Latest AND Overwrite recovery
  await apiPost('/api/v1/workstreams/manage', {
    action: 'create',
    slug: 'w4-canvas-ws',
    title: 'W4 Canvas Smoke',
    goal: 'Verify Canvas 409 recovery',
  });
  await cdp.send('Page.navigate', {
    url: `${baseUrl}/?space=default&tab=workstreams&ws=w4-canvas-ws&wsMode=canvas`,
  });
  await waitFor(
    () =>
      cdp.eval(
        `Array.from(document.querySelectorAll('button')).some((b) => b.innerText.includes('Sticky Note'))`
      ),
    8000,
    'W4 S7_05: WorkstreamCanvas loaded for w4-canvas-ws'
  );
  // Path 1: Reload Latest discards local draft and syncs to remote revision cleanly
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('Sticky Note')).click()`
  );
  await waitFor(
    () =>
      cdp.eval(
        `Array.from(document.querySelectorAll('button')).some((b) => b.innerText.includes('Save Canvas*'))`
      ),
    5000,
    'W4 S7_05: Canvas marked dirty before Reload Latest conflict'
  );
  await apiPost('/api/v1/workstreams/manage', {
    action: 'update',
    slug: 'w4-canvas-ws',
    goal: 'Concurrent remote update before reload',
    canvas_layout: {
      cards: [
        {
          id: 'remote-r2-card',
          kind: 'note',
          x: 80,
          y: 80,
          w: 280,
          h: 160,
          title: 'Remote R2 Card',
          body: 'Updated remotely before reload',
          color: 'indigo',
        },
      ],
      edges: [],
      viewport: { x: 0, y: 0, zoom: 0.92 },
    },
  });
  const canvasReloadConflictIdx = cdp.events.length;
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('Save Canvas*')).click()`
  );
  await waitFor(
    () =>
      cdp.eval(
        `Boolean(document.querySelector('[role="alert"]')?.innerText.includes('409 Conflict')) && Array.from(document.querySelectorAll('button')).some((b) => b.innerText.trim() === 'Reload Latest' && !b.disabled)`
      ),
    6000,
    'W4 S7_05: Canvas 409 surfaced enabled Reload Latest button'
  );
  recordExpectedHttpErrorAfter(cdp, canvasReloadConflictIdx, expectedHttpErrors, {
    method: 'POST',
    pathPattern: /^\/api\/v1\/workstreams\/manage$/,
    status: 409,
    label: 'W4 S7_05 Canvas Reload Latest 409',
  });
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Reload Latest').click()`
  );
  await waitFor(
    () =>
      cdp.eval(
        `!document.querySelector('[role="alert"]') && !Array.from(document.querySelectorAll('button')).some((b) => b.innerText.includes('Save Canvas*')) && Array.from(document.querySelectorAll('input')).some((i) => i.value === 'Remote R2 Card')`
      ),
    6000,
    'W4 S7_05: Reload Latest cleared dirty state, cleared 409 banner, and rendered remote R2 card'
  );
  // Path 2: Overwrite persists sticky note under latest revision while preserving remote goal
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('Sticky Note')).click()`
  );
  await waitFor(
    () =>
      cdp.eval(
        `Array.from(document.querySelectorAll('button')).some((b) => b.innerText.includes('Save Canvas*'))`
      ),
    5000,
    'W4 S7_05: Canvas marked dirty after adding sticky note for Overwrite'
  );
  await apiPost('/api/v1/workstreams/manage', {
    action: 'update',
    slug: 'w4-canvas-ws',
    goal: 'Concurrent remote workstream update',
  });
  const canvasConflictBeforeIdx = cdp.events.length;
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('Save Canvas*')).click()`
  );
  await waitFor(
    () =>
      cdp.eval(
        `Boolean(document.querySelector('[role="alert"]')?.innerText.includes('409 Conflict')) && Array.from(document.querySelectorAll('button')).some((b) => b.innerText.trim() === 'Reload Latest' && !b.disabled) && Array.from(document.querySelectorAll('button')).some((b) => b.innerText.trim() === 'Overwrite' && !b.disabled)`
      ),
    6000,
    'W4 S7_05: Canvas 409 surfaced enabled Reload Latest and Overwrite buttons'
  );
  recordExpectedHttpErrorAfter(cdp, canvasConflictBeforeIdx, expectedHttpErrors, {
    method: 'POST',
    pathPattern: /^\/api\/v1\/workstreams\/manage$/,
    status: 409,
    label: 'W4 S7_05 Canvas concurrent save 409',
  });
  await cdp.eval(
    `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Overwrite').click()`
  );
  await waitFor(
    () =>
      cdp.eval(
        `!document.querySelector('[role="alert"]') && Array.from(document.querySelectorAll('button')).some((b) => b.innerText.includes('Saved to OpLog'))`
      ),
    6000,
    'W4 S7_05: Canvas Overwrite saved cleanly with latest revision'
  );
  const postCanvasWs = await fetch(`${baseUrl}/api/v1/workstreams/w4-canvas-ws`, {
    headers: { Authorization: `Bearer ${token}` },
  }).then((r) => r.json());
  if (postCanvasWs.workstream?.goal !== 'Concurrent remote workstream update') {
    throw new Error(
      `W4 S7_05 regression: Overwrite clobbered remote goal: ${postCanvasWs.workstream?.goal}`
    );
  }
  const savedCards = postCanvasWs.workstream?.canvas_layout?.cards || [];
  const remoteCard = savedCards.find((c) => c.title === 'Remote R2 Card');
  const noteCard = savedCards.find((c) => c.kind === 'note' && c.title === 'Synthesis Note');
  if (!remoteCard?.id || !noteCard?.id || remoteCard.id === noteCard.id) {
    throw new Error(
      `W4 S7_05 regression: Canvas Overwrite missing distinct persisted card IDs (${JSON.stringify(savedCards)})`
    );
  }
  const remoteCardId = remoteCard.id;
  const noteCardId = noteCard.id;

  // Wave U Real-Pointer CDP Canvas Interaction Check (numeric pan delta, same-card header drag + dirty flag, real-pointer overlapping-card SVG edge delete + reload persistence)
  const canvasGeom = await cdp.eval(`(() => {
    const bg = document.querySelector('.canvas-dot-grid');
    const stage = bg?.firstElementChild;
    const headers = Array.from(document.querySelectorAll('.canvas-dot-grid .cursor-move'));
    const header = headers[0];
    if (!bg || !stage || !header) return null;
    window.__smokeDragCard = header.parentElement;
    const bgRect = bg.getBoundingClientRect();
    const emptyX = Math.round(bgRect.right - 40);
    const emptyY = Math.round(bgRect.bottom - 60);
    const hitBg = document.elementFromPoint(emptyX, emptyY);
    const m = /translate\\(([\\-0-9.]+)px,\\s*([\\-0-9.]+)px\\)/.exec(stage.style.transform || '');
    return {
      emptyX,
      emptyY,
      bgHitMatchesContainer: hitBg === bg,
      beforePanX: m ? Number(m[1]) : 0,
      beforePanY: m ? Number(m[2]) : 0,
      beforeTransform: stage.style.transform,
      cardCount: headers.length,
    };
  })()`);
  if (!canvasGeom || !canvasGeom.bgHitMatchesContainer || canvasGeom.cardCount < 2) {
    throw new Error(
      `Wave U Canvas hit-test regression: empty canvas background must not be intercepted by transformed stage (${JSON.stringify(canvasGeom)})`
    );
  }
  await cdp.send('Input.dispatchMouseEvent', {
    type: 'mousePressed',
    x: canvasGeom.emptyX,
    y: canvasGeom.emptyY,
    button: 'left',
    buttons: 1,
    clickCount: 1,
  });
  await cdp.send('Input.dispatchMouseEvent', {
    type: 'mouseMoved',
    x: canvasGeom.emptyX - 45,
    y: canvasGeom.emptyY - 25,
    button: 'left',
    buttons: 1,
  });
  await cdp.send('Input.dispatchMouseEvent', {
    type: 'mouseReleased',
    x: canvasGeom.emptyX - 45,
    y: canvasGeom.emptyY - 25,
    button: 'left',
    buttons: 0,
    clickCount: 1,
  });
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const tf = document.querySelector('.canvas-dot-grid')?.firstElementChild?.style.transform || '';
        const m = /translate\\(([\\-0-9.]+)px,\\s*([\\-0-9.]+)px\\)/.exec(tf);
        if (!m) return false;
        const dx = Number(m[1]) - (${canvasGeom.beforePanX});
        const dy = Number(m[2]) - (${canvasGeom.beforePanY});
        return dx <= -20 && dy <= -10;
      })()`),
    4000,
    'Wave U Canvas real-pointer pan shifted viewport transform by expected delta'
  );
  // Real-pointer card header drag moves the SAME connected card element and marks canvas dirty
  const hdrPos = await cdp.eval(`(() => {
    const card = window.__smokeDragCard;
    const header = card?.querySelector('.cursor-move');
    if (!card || !card.isConnected || !header) return null;
    const r = header.getBoundingClientRect();
    return {
      x: Math.round(r.left + Math.min(40, r.width / 2)),
      y: Math.round(r.top + r.height / 2),
      beforeLeft: parseFloat(card.style.left || '0'),
      beforeTop: parseFloat(card.style.top || '0'),
    };
  })()`);
  if (!hdrPos) {
    throw new Error('Wave U Canvas drag regression: tracked card element missing before drag');
  }
  await cdp.send('Input.dispatchMouseEvent', {
    type: 'mousePressed',
    x: hdrPos.x,
    y: hdrPos.y,
    button: 'left',
    buttons: 1,
    clickCount: 1,
  });
  await cdp.send('Input.dispatchMouseEvent', {
    type: 'mouseMoved',
    x: hdrPos.x + 36,
    y: hdrPos.y + 18,
    button: 'left',
    buttons: 1,
  });
  await cdp.send('Input.dispatchMouseEvent', {
    type: 'mouseReleased',
    x: hdrPos.x + 36,
    y: hdrPos.y + 18,
    button: 'left',
    buttons: 0,
    clickCount: 1,
  });
  await waitFor(
    () =>
      cdp.eval(`(() => {
        const card = window.__smokeDragCard;
        if (!card || !card.isConnected) return false;
        const dx = parseFloat(card.style.left || '0') - (${hdrPos.beforeLeft});
        const dy = parseFloat(card.style.top || '0') - (${hdrPos.beforeTop});
        const dirtyBtn = Array.from(document.querySelectorAll('button')).some((b) => b.innerText.includes('Save Canvas*'));
        return dx >= 15 && dy >= 8 && dirtyBtn;
      })()`),
    4000,
    'Wave U Canvas real-pointer card header drag moved same card by delta and marked Save Canvas*'
  );
  // Connect two cards via REAL CDP pointer clicks + elementFromPoint verification,
  // save & reload FIRST to prove exact directed edge & card persistence, THEN delete via REAL CDP pointer click & verify removal persists
  const clickButtonRealPointer = async (labelSubstring, desc) => {
    const geom = await cdp.eval(`(() => {
      const btn = Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes(${JSON.stringify(labelSubstring)}));
      if (!btn) return null;
      const r = btn.getBoundingClientRect();
      const x = Math.round(r.left + r.width / 2);
      const y = Math.round(r.top + r.height / 2);
      const hit = document.elementFromPoint(x, y);
      return { x, y, hitMatches: Boolean(hit && btn.contains(hit)), hitTag: hit?.tagName || null };
    })()`);
    if (!geom || !geom.hitMatches) {
      throw new Error(`Wave U Canvas toolbar hit-test regression for ${desc}: (${JSON.stringify(geom)})`);
    }
    await cdp.send('Input.dispatchMouseEvent', {
      type: 'mousePressed', x: geom.x, y: geom.y, button: 'left', buttons: 1, clickCount: 1,
    });
    await cdp.send('Input.dispatchMouseEvent', {
      type: 'mouseReleased', x: geom.x, y: geom.y, button: 'left', buttons: 0, clickCount: 1,
    });
  };
  const probeCardPoint = async (titleValue) =>
    cdp.eval(`(() => {
      const cards = Array.from(document.querySelectorAll('.canvas-dot-grid div.pointer-events-auto'));
      const card = cards.find((c) => Array.from(c.querySelectorAll('input')).some((i) => i.value === ${JSON.stringify(titleValue)}));
      if (!card) return null;
      const r = card.getBoundingClientRect();
      const candidates = [
        [Math.round(r.left + Math.min(28, r.width / 4)), Math.round(r.top + Math.min(18, r.height / 4))],
        [Math.round(r.right - Math.min(28, r.width / 4)), Math.round(r.top + Math.min(18, r.height / 4))],
        [Math.round(r.right - Math.min(28, r.width / 4)), Math.round(r.bottom - Math.min(18, r.height / 4))],
        [Math.round(r.left + r.width / 2), Math.round(r.bottom - Math.min(18, r.height / 4))],
      ];
      for (const [x, y] of candidates) {
        const hit = document.elementFromPoint(x, y);
        if (hit && card.contains(hit) && !hit.closest('button,input,textarea,a')) {
          return { x, y, hitMatchesCard: true, hitTag: hit.tagName };
        }
      }
      for (const [x, y] of candidates) {
        const hit = document.elementFromPoint(x, y);
        if (hit && card.contains(hit) && !hit.closest('button,a')) {
          return { x, y, hitMatchesCard: true, hitTag: hit.tagName };
        }
      }
      const [fx, fy] = candidates[0];
      const hit = document.elementFromPoint(fx, fy);
      return { x: fx, y: fy, hitMatchesCard: false, hitTag: hit?.tagName || null };
    })()`);

  await clickButtonRealPointer('Connect Cards', 'Connect Cards toggle');
  await waitFor(
    () =>
      cdp.eval(
        `Array.from(document.querySelectorAll('button')).some((b) => b.innerText.includes('Connect: pick source'))`
      ),
    4000,
    'Wave U Canvas entered Connect Mode'
  );
  const srcGeom = await probeCardPoint('Remote R2 Card');
  if (!srcGeom || !srcGeom.hitMatchesCard) {
    throw new Error(
      `Wave U Canvas Connect Mode source hit-test regression: source card obscured (${JSON.stringify(srcGeom)})`
    );
  }
  await cdp.send('Input.dispatchMouseEvent', {
    type: 'mousePressed', x: srcGeom.x, y: srcGeom.y, button: 'left', buttons: 1, clickCount: 1,
  });
  await cdp.send('Input.dispatchMouseEvent', {
    type: 'mouseReleased', x: srcGeom.x, y: srcGeom.y, button: 'left', buttons: 0, clickCount: 1,
  });
  await waitFor(
    () =>
      cdp.eval(
        `Array.from(document.querySelectorAll('button')).some((b) => b.innerText.includes('Click target card'))`
      ),
    4000,
    'Wave U Canvas picked source card via real pointer in Connect Mode'
  );
  // Recompute target hit-test AFTER source selection raises source card to z-10
  const dstGeom = await probeCardPoint('Synthesis Note');
  if (!dstGeom || !dstGeom.hitMatchesCard) {
    throw new Error(
      `Wave U Canvas Connect Mode target hit-test regression after source z-10 elevation (${JSON.stringify(dstGeom)})`
    );
  }
  await cdp.send('Input.dispatchMouseEvent', {
    type: 'mousePressed', x: dstGeom.x, y: dstGeom.y, button: 'left', buttons: 1, clickCount: 1,
  });
  await cdp.send('Input.dispatchMouseEvent', {
    type: 'mouseReleased', x: dstGeom.x, y: dstGeom.y, button: 'left', buttons: 0, clickCount: 1,
  });
  const expectedEdgeSelector = `[aria-label="Remove link from Remote R2 Card to Synthesis Note"]`;
  await waitFor(
    () => cdp.eval(`Boolean(document.querySelector(${JSON.stringify(expectedEdgeSelector)}))`),
    4000,
    'Wave U Canvas Connect Mode created exact directed SVG edge control via real pointer'
  );
  const preSaveEdgeMeta = await cdp.eval(`(() => {
    const all = Array.from(document.querySelectorAll('[data-edge-id]'));
    const ctrl = document.querySelector(${JSON.stringify(expectedEdgeSelector)});
    return { total: all.length, edgeId: ctrl?.getAttribute('data-edge-id') || null };
  })()`);
  if (!preSaveEdgeMeta || preSaveEdgeMeta.total !== 1 || !preSaveEdgeMeta.edgeId) {
    throw new Error(
      `Wave U Canvas pre-save edge identity regression: expected exactly 1 edge control with data-edge-id (${JSON.stringify(preSaveEdgeMeta)})`
    );
  }
  const preSaveEdgeId = preSaveEdgeMeta.edgeId;
  const exactEdgeSelector = `[data-edge-id="${preSaveEdgeId}"]${expectedEdgeSelector}`;
  await clickButtonRealPointer('Save Canvas*', 'Save Canvas* after edge connect');
  await waitFor(
    () =>
      cdp.eval(
        `Array.from(document.querySelectorAll('button')).some((b) => b.innerText.includes('Saved to OpLog'))`
      ),
    6000,
    'Wave U Canvas saved connected edge to OpLog'
  );
  await cdp.eval(`window.__smokePreReload = true`);
  await cdp.send('Page.navigate', {
    url: `${baseUrl}/?space=default&tab=workstreams&ws=w4-canvas-ws&wsMode=canvas`,
  });
  await waitFor(
    () =>
      cdp.eval(
        `!window.__smokePreReload && Array.from(document.querySelectorAll('input')).some((i) => i.value === 'Remote R2 Card') && Array.from(document.querySelectorAll('input')).some((i) => i.value === 'Synthesis Note') && Boolean(document.querySelector(${JSON.stringify(exactEdgeSelector)}))`
      ),
    6000,
    'Wave U Canvas exact directed edge and both cards persisted across reload'
  );
  const postConnectWs = await fetch(`${baseUrl}/api/v1/workstreams/w4-canvas-ws`, {
    headers: { Authorization: `Bearer ${token}` },
  }).then((r) => r.json());
  const postConnectCards = postConnectWs.workstream?.canvas_layout?.cards;
  const postConnectEdges = postConnectWs.workstream?.canvas_layout?.edges;
  if (
    !Array.isArray(postConnectCards) ||
    !Array.isArray(postConnectEdges) ||
    !postConnectCards.some((c) => c.id === remoteCardId) ||
    !postConnectCards.some((c) => c.id === noteCardId) ||
    postConnectEdges.length !== 1 ||
    postConnectEdges[0].id !== preSaveEdgeId ||
    postConnectEdges[0].from !== remoteCardId ||
    postConnectEdges[0].to !== noteCardId
  ) {
    throw new Error(
      `Wave U Canvas persisted edge identity regression: expected single edge (${preSaveEdgeId}: ${remoteCardId} -> ${noteCardId}) and preserved card IDs, got cards=${JSON.stringify(postConnectCards)} edges=${JSON.stringify(postConnectEdges)}`
    );
  }
  const edgeBtnGeom = await cdp.eval(`(() => {
    const ctrl = document.querySelector(${JSON.stringify(exactEdgeSelector)});
    if (!ctrl) return null;
    const r = ctrl.getBoundingClientRect();
    const cx = Math.round(r.left + r.width / 2);
    const cy = Math.round(r.top + r.height / 2);
    const hit = document.elementFromPoint(cx, cy);
    return {
      cx,
      cy,
      width: r.width,
      height: r.height,
      hitMatchesControl: Boolean(hit && ctrl.contains(hit)),
      hitTag: hit?.tagName || null,
    };
  })()`);
  if (!edgeBtnGeom || !edgeBtnGeom.hitMatchesControl) {
    throw new Error(
      `Wave U Canvas edge hit-test regression: edge delete control obscured from real pointer (${JSON.stringify(edgeBtnGeom)})`
    );
  }
  await cdp.send('Input.dispatchMouseEvent', {
    type: 'mousePressed', x: edgeBtnGeom.cx, y: edgeBtnGeom.cy, button: 'left', buttons: 1, clickCount: 1,
  });
  await cdp.send('Input.dispatchMouseEvent', {
    type: 'mouseReleased', x: edgeBtnGeom.cx, y: edgeBtnGeom.cy, button: 'left', buttons: 0, clickCount: 1,
  });
  await waitFor(
    () => cdp.eval(`!document.querySelector(${JSON.stringify(exactEdgeSelector)}) && !document.querySelector(${JSON.stringify(expectedEdgeSelector)}) && document.querySelectorAll('[data-edge-id]').length === 0`),
    4000,
    'Wave U Canvas real-pointer click on SVG edge control removed exact directed connection cleanly'
  );
  await clickButtonRealPointer('Save Canvas*', 'Save Canvas* after edge removal');
  await waitFor(
    () =>
      cdp.eval(
        `Array.from(document.querySelectorAll('button')).some((b) => b.innerText.includes('Saved to OpLog'))`
      ),
    6000,
    'Wave U Canvas saved edge removal to OpLog'
  );
  await cdp.eval(`window.__smokePreReload = true`);
  await cdp.send('Page.navigate', {
    url: `${baseUrl}/?space=default&tab=workstreams&ws=w4-canvas-ws&wsMode=canvas`,
  });
  await waitFor(
    () =>
      cdp.eval(
        `!window.__smokePreReload && Array.from(document.querySelectorAll('input')).some((i) => i.value === 'Remote R2 Card') && Array.from(document.querySelectorAll('input')).some((i) => i.value === 'Synthesis Note') && !document.querySelector(${JSON.stringify(exactEdgeSelector)}) && !document.querySelector(${JSON.stringify(expectedEdgeSelector)}) && document.querySelectorAll('[data-edge-id]').length === 0`
      ),
    6000,
    'Wave U Canvas edge removal persisted across reload while preserving both cards'
  );
  const postDeleteWs = await fetch(`${baseUrl}/api/v1/workstreams/w4-canvas-ws`, {
    headers: { Authorization: `Bearer ${token}` },
  }).then((r) => r.json());
  const postDeleteCards = postDeleteWs.workstream?.canvas_layout?.cards;
  const postDeleteEdges = postDeleteWs.workstream?.canvas_layout?.edges;
  if (
    !Array.isArray(postDeleteCards) ||
    !Array.isArray(postDeleteEdges) ||
    !postDeleteCards.some((c) => c.id === remoteCardId) ||
    !postDeleteCards.some((c) => c.id === noteCardId) ||
    postDeleteEdges.length !== 0
  ) {
    throw new Error(
      `Wave U Canvas persisted edge removal regression: expected 0 edges and preserved card IDs (${remoteCardId}, ${noteCardId}), got cards=${JSON.stringify(postDeleteCards)} edges=${JSON.stringify(postDeleteEdges)}`
    );
  }

  // Agent-First Learning Inbox (/chaosfold-dream guidance, no Promote/Curated buttons, Archive persistence, and lazy truthful sub-tab badges)
  // Seed 2 real Behavior Evals so Inbox badge MUST display exact "Behavior Evals (2)" before opening Evals tab
  await apiPost('/api/v1/evals/manage', {
    action: 'record',
    case_id: 'SMOKE-EVAL-01',
    question: 'Verify exact Inbox Behavior Evals badge count (1)',
    answer: 'Badge must match real seeded eval count.',
  });
  await apiPost('/api/v1/evals/manage', {
    action: 'record',
    case_id: 'SMOKE-EVAL-02',
    question: 'Verify exact Inbox Behavior Evals badge count (2)',
    answer: 'Never render hardcoded 750 or stale 0.',
  });
  await apiPost('/api/v1/learnings', {
    summary: 'Smoke Agent-First Learning',
    details: 'Triaged via Archive in Agent-First Inbox.',
    suggested_targets: ['chaosfold.architecture'],
    learning_type: 'insight',
  });
  await cdp.send('Page.navigate', { url: `${baseUrl}/?space=default&tab=inbox` });
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('Smoke Agent-First Learning') && document.body.innerText.includes('Behavior Evals (2)')`
      ),
    8000,
    'Learning inbox loaded smoke learning and exact Behavior Evals (2) badge before clicking Evals tab'
  );
  const inboxCheck = await cdp.eval(`(() => {
    const txt = document.body.innerText || '';
    const subBtns = Array.from(document.querySelectorAll('button')).map((b) => b.innerText.trim());
    const cardBtns = Array.from(document.querySelectorAll('.rounded-2xl'))
      .filter((c) => c.innerText.includes('Smoke Agent-First Learning'))
      .flatMap((c) => Array.from(c.querySelectorAll('button')).map((b) => b.innerText.trim()));
    return {
      hasFake750: txt.includes('Behavior Evals (750)'),
      hasPromoteBtn: subBtns.some((t) => t.includes('Promote to Memory')),
      hasCuratedBtn: cardBtns.some((t) => /Curated/i.test(t)),
      hasOpenEndedHostCopy: txt.includes('Claude Code, Codex, Cursor, Antigravity, or any connected agent'),
      hasDreamBanner: txt.includes('Consolidate inbox learnings with your coding agent') && subBtns.some((t) => t.includes('Copy /chaosfold-dream')),
      hasCopyForAgent: cardBtns.some((t) => t === 'Copy for Agent'),
      reflectionsExact: subBtns.includes('Reflections'),
      archiveExact: subBtns.includes('Cold Archive'),
      tracesExact: subBtns.includes('Recall Traces'),
      hasDishonestZero: subBtns.some((t) => /^(Reflections|Cold Archive|Recall Traces) \\(0\\)$/.test(t)),
    };
  })()`);
  if (
    inboxCheck.hasFake750 ||
    inboxCheck.hasPromoteBtn ||
    inboxCheck.hasCuratedBtn ||
    !inboxCheck.hasOpenEndedHostCopy ||
    !inboxCheck.hasDreamBanner ||
    !inboxCheck.hasCopyForAgent ||
    !inboxCheck.reflectionsExact ||
    !inboxCheck.archiveExact ||
    !inboxCheck.tracesExact ||
    inboxCheck.hasDishonestZero
  ) {
    throw new Error(`Inbox Agent-First & lazy badge invariant failed: ${JSON.stringify(inboxCheck)}`);
  }
  await cdp.eval(`(() => {
    const cards = Array.from(document.querySelectorAll('.rounded-2xl'));
    const card = cards.find((c) => c.innerText.includes('Smoke Agent-First Learning'));
    const btn = Array.from(card.querySelectorAll('button')).find((b) => (b.getAttribute('aria-label') || '').startsWith('Archive '));
    btn.click();
  })()`);
  await waitFor(
    async () => {
      const archivedList = await fetch(`${baseUrl}/api/v1/learnings?status=archived&limit=20`, {
        headers: { Authorization: `Bearer ${token}` },
      }).then((r) => r.json());
      return (archivedList.learnings || []).some(
        (l) => l.summary === 'Smoke Agent-First Learning' && l.status === 'archived'
      );
    },
    8000,
    'Archive triage mutation persists in backend API'
  );
  // Opening Reflections tab loads proposals and reveals truthful numeric badge
  await cdp.eval(`Array.from(document.querySelectorAll('button')).find((b) => b.innerText.trim() === 'Reflections').click()`);
  await waitFor(
    () =>
      cdp.eval(
        `Array.from(document.querySelectorAll('button')).some((b) => /^Reflections \\(\\d+\\+?\\)$/.test(b.innerText.trim()))`
      ),
    8000,
    'Visiting Reflections tab reveals truthful loaded badge count'
  );

  // Agent-First Workstreams sidebar omits manual '+ New' button and 0-todo card hides empty filters, while backend still refuses duplicate slug with 409 Conflict
  await cdp.send('Page.navigate', { url: `${baseUrl}/?space=default&tab=workstreams&ws=w4-canvas-ws` });
  await waitFor(
    () =>
      cdp.eval(
        `document.body.innerText.includes('WORKSTREAMS (') && !Array.from(document.querySelectorAll('button')).some((b) => b.innerText.trim() === 'New') && !document.querySelector('input[aria-label="Filter workstream todos"]') && document.body.innerText.includes('No todos linked yet — connected agents capture milestones and blockers automatically')`
      ),
    8000,
    'W4 S7_02: Workstreams sidebar omits + New and 0-todo workstream hides empty todo filters'
  );
  const dupWsRes = await fetch(`${baseUrl}/api/v1/workstreams/manage`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${token}` },
    body: JSON.stringify({
      action: 'create',
      slug: 'w4-canvas-ws',
      title: 'Duplicate Attempt',
      goal: 'Should not clobber',
      expected_revision: '',
    }),
  });
  const dupWsBody = await dupWsRes.json().catch(() => ({}));
  if (dupWsRes.status !== 409 || dupWsBody.error !== 'revision_conflict') {
    throw new Error(
      `W4 S7_02: duplicate workstream create expected 409 revision_conflict, got ${dupWsRes.status} ${JSON.stringify(dupWsBody)}`
    );
  }
  const postDupWs = await fetch(`${baseUrl}/api/v1/workstreams/w4-canvas-ws`, {
    headers: { Authorization: `Bearer ${token}` },
  }).then((r) => r.json());
  if (postDupWs.workstream?.goal !== 'Concurrent remote workstream update') {
    throw new Error(
      `W4 S7_02 regression: Duplicate workstream create altered existing goal: ${postDupWs.workstream?.goal}`
    );
  }

  // Wave U Interactive Closure Sweep: Real 2-Scope Isolation (project:demo-lab vs project:team-alpha) across Views, Assets, AND Skills
  const scopeAlpha = 'project:demo-lab';
  const scopeBeta = 'project:team-alpha';
  for (const [key, title, scope] of [
    ['demo-lab.scope-anchor', 'Demo Lab Scope Anchor', scopeAlpha],
    ['team-alpha.scope-anchor', 'Team Alpha Scope Anchor', scopeBeta],
  ]) {
    const r = await fetch(`${baseUrl}/api/v1/memories/${encodeURIComponent(key)}`, {
      method: 'PUT',
      headers: {
        Authorization: `Bearer ${token}`,
        'Content-Type': 'application/json',
        'X-Kernel-Scope': scope,
      },
      body: JSON.stringify({
        title,
        description: `Anchor memory for ${scope} scope isolation sweep`,
        body: `Anchor for ${scope}`,
        layer: 'abstract',
        is_init: true,
        scope_id: scope,
      }),
    });
    if (!r.ok) {
      throw new Error(`Failed seeding scope anchor memory ${key}: ${r.status} ${await r.text()}`);
    }
  }
  const alphaCsvPath = path.join(tmpData, 'scope-alpha.csv');
  const betaCsvPath = path.join(tmpData, 'scope-beta.csv');
  fs.writeFileSync(alphaCsvPath, 'svc,p99_ms\nALPHA_GW,12.5\n');
  fs.writeFileSync(betaCsvPath, 'svc,p99_ms\nBETA_GW,24.5\n');
  await apiPost(
    '/api/v1/assets/register',
    {
      source_url: `file://${alphaCsvPath}`,
      title: 'Scope Alpha Sentinel Asset',
      virtual_path: 'ScopeSweep/Alpha',
      scope_id: scopeAlpha,
    },
    { 'X-Kernel-Scope': scopeAlpha }
  );
  await apiPost(
    '/api/v1/assets/register',
    {
      source_url: `file://${betaCsvPath}`,
      title: 'Scope Beta Sentinel Asset',
      virtual_path: 'ScopeSweep/Beta',
      scope_id: scopeBeta,
    },
    { 'X-Kernel-Scope': scopeBeta }
  );
  await apiPost(
    '/api/v1/data/manage',
    {
      action: 'put',
      target: '@shared/ops/scope_alpha_tbl',
      format: 'csv',
      content: 'svc,p99_ms\nALPHA_GW,12.5\n',
      scope_id: scopeAlpha,
    },
    { 'X-Kernel-Scope': scopeAlpha }
  );
  await apiPost(
    '/api/v1/data/manage',
    {
      action: 'put',
      target: '@shared/ops/scope_beta_tbl',
      format: 'csv',
      content: 'svc,p99_ms\nBETA_GW,24.5\n',
      scope_id: scopeBeta,
    },
    { 'X-Kernel-Scope': scopeBeta }
  );
  await apiPost(
    '/api/v1/views/manage',
    {
      action: 'put',
      target: '@shared/ops/scope_alpha_view',
      scope_id: scopeAlpha,
      content: JSON.stringify({
        schema_v: 1,
        title: 'Scope Alpha Sentinel View',
        inputs: { a: 'data://shared/ops/scope_alpha_tbl' },
        queries: { main: { sql: 'SELECT svc, p99_ms FROM a' } },
        blocks: [
          {
            id: 'tbl',
            type: 'data_table',
            query: 'main',
            title: 'Alpha Grid',
            row_key: 'svc',
            columns: [{ key: 'svc', label: 'Service' }],
          },
        ],
      }),
    },
    { 'X-Kernel-Scope': scopeAlpha }
  );
  await apiPost(
    '/api/v1/views/manage',
    {
      action: 'put',
      target: '@shared/ops/scope_beta_view',
      scope_id: scopeBeta,
      content: JSON.stringify({
        schema_v: 1,
        title: 'Scope Beta Sentinel View',
        inputs: { b: 'data://shared/ops/scope_beta_tbl' },
        queries: { main: { sql: 'SELECT svc, p99_ms FROM b' } },
        blocks: [
          {
            id: 'tbl',
            type: 'data_table',
            query: 'main',
            title: 'Beta Grid',
            row_key: 'svc',
            columns: [{ key: 'svc', label: 'Service' }],
          },
        ],
      }),
    },
    { 'X-Kernel-Scope': scopeBeta }
  );
  const alphaSkillDir = path.join(tmpData, 'scope-alpha-skill');
  const betaSkillDir = path.join(tmpData, 'scope-beta-skill');
  fs.mkdirSync(alphaSkillDir, { recursive: true });
  fs.mkdirSync(betaSkillDir, { recursive: true });
  fs.writeFileSync(
    path.join(alphaSkillDir, 'SKILL.md'),
    '---\nname: scope-alpha-skill\ndescription: Scope Alpha Skill Sentinel\n---\n\n# Scope Alpha Sentinel Skill\n'
  );
  fs.writeFileSync(
    path.join(betaSkillDir, 'SKILL.md'),
    '---\nname: scope-beta-skill\ndescription: Scope Beta Skill Sentinel\n---\n\n# Scope Beta Sentinel Skill\n'
  );
  await apiPost(
    '/api/v1/skills/manage',
    {
      action: 'save',
      path: alphaSkillDir,
      title: 'Scope Alpha Sentinel Skill',
      scope: scopeAlpha,
    },
    { 'X-Kernel-Scope': scopeAlpha }
  );
  await apiPost(
    '/api/v1/skills/manage',
    {
      action: 'save',
      path: betaSkillDir,
      title: 'Scope Beta Sentinel Skill',
      scope: scopeBeta,
    },
    { 'X-Kernel-Scope': scopeBeta }
  );

  const selectTopScope = async (targetScope) => {
    await cdp.eval(`(() => {
      const sel = document.querySelector('select[aria-label="Active scope"]');
      if (!sel) throw new Error('Active scope selector missing');
      const setter = Object.getOwnPropertyDescriptor(window.HTMLSelectElement.prototype, 'value').set;
      setter.call(sel, ${JSON.stringify(targetScope)});
      sel.dispatchEvent(new Event('change', { bubbles: true }));
    })()`);
    await waitFor(
      () =>
        cdp.eval(
          `document.querySelector('select[aria-label="Active scope"]')?.value === ${JSON.stringify(targetScope)}`
        ),
      4000,
      `Wave U Scope Sweep: switched Active scope to ${targetScope}`
    );
  };

  const scopeSweepTabs = [
    { tab: 'views', alphaText: 'Scope Alpha Sentinel View', betaText: 'Scope Beta Sentinel View' },
    { tab: 'assets', alphaText: 'Scope Alpha Sentinel Asset', betaText: 'Scope Beta Sentinel Asset' },
    { tab: 'skills', alphaText: 'Scope Alpha Sentinel Skill', betaText: 'Scope Beta Sentinel Skill' },
  ];
  for (const spec of scopeSweepTabs) {
    await cdp.send('Page.navigate', { url: `${baseUrl}/?space=default&tab=${spec.tab}` });
    await waitFor(
      () =>
        cdp.eval(`(() => {
          const sel = document.querySelector('select[aria-label="Active scope"]');
          if (!sel) return false;
          const vals = Array.from(sel.options).map((o) => o.value);
          return vals.includes(${JSON.stringify(scopeAlpha)}) && vals.includes(${JSON.stringify(scopeBeta)});
        })()`),
      8000,
      `Wave U Scope Sweep (${spec.tab}): both ${scopeAlpha} and ${scopeBeta} present in Active scope selector`
    );
    // SEAM_02: Under default "All scopes", project-scoped views/assets/skills MUST all be visible!
    await selectTopScope('all');
    await waitFor(
      () =>
        cdp.eval(
          `document.body.innerText.includes(${JSON.stringify(spec.alphaText)}) && document.body.innerText.includes(${JSON.stringify(spec.betaText)})`
        ),
      8000,
      `SEAM_02 (${spec.tab}): default All Scopes shows both ${spec.alphaText} and ${spec.betaText}`
    );
    await selectTopScope(scopeAlpha);
    await waitFor(
      () =>
        cdp.eval(
          `document.body.innerText.includes(${JSON.stringify(spec.alphaText)}) && !document.body.innerText.includes(${JSON.stringify(spec.betaText)})`
        ),
      8000,
      `Wave U Scope Sweep (${spec.tab}): ${scopeAlpha} shows Alpha sentinel and excludes Beta sentinel`
    );
    await selectTopScope(scopeBeta);
    await waitFor(
      () =>
        cdp.eval(
          `document.body.innerText.includes(${JSON.stringify(spec.betaText)}) && !document.body.innerText.includes(${JSON.stringify(spec.alphaText)})`
        ),
      8000,
      `Wave U Scope Sweep (${spec.tab}): ${scopeBeta} shows Beta sentinel and excludes Alpha sentinel`
    );
    await selectTopScope(scopeAlpha);
    await waitFor(
      () =>
        cdp.eval(
          `document.body.innerText.includes(${JSON.stringify(spec.alphaText)}) && !document.body.innerText.includes(${JSON.stringify(spec.betaText)})`
        ),
      8000,
      `Wave U Scope Sweep (${spec.tab}): returning to ${scopeAlpha} restores Alpha and clears Beta`
    );
  }
  await selectTopScope('all');

  // End-of-suite CDP verification covering ALL concurrency/409/SSE regressions above
  assertCdpClean(cdp.events, expectedHttpErrors, 'full-suite');

  console.log('REAL-BROWSER SMOKE TEST PASSED (0 unexpected console/HTTP errors across full suite, 0 garbled DOM, Parquet table + Full Constellation + Canvas + Multi-Space Isolation + Concurrent Edit 409 [Workstream/Todo/Memory/Daily] + In-Flight SSE Race + Delayed POST Switch + Editor Generation + Stale-Switch Gate + Live todo_deleted & Asset SSE verified).');
} finally {
  if (cdp) cdp.close();
  if (chromeProc) chromeProc.kill('SIGKILL');
  if (daemonProc) daemonProc.kill('SIGKILL');
  await new Promise((r) => setTimeout(r, 150));
  const rmOpts = { recursive: true, force: true, maxRetries: 10, retryDelay: 100 };
  fs.rmSync(tmpHome, rmOpts);
  fs.rmSync(tmpData, rmOpts);
  fs.rmSync(tmpSandboxMem, rmOpts);
  fs.rmSync(tmpSandboxData, rmOpts);
  fs.rmSync(tmpChrome, rmOpts);
}

await runLargeScaleSmoke({ chromeBin, daemonBin, rootDir });
