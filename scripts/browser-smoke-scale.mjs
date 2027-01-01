#!/usr/bin/env node
/**
 * Isolated L1-scale real-browser Chrome smoke test.
 * Spawns a separate disposable daemon (`chaosfold serve`), seeds:
 *   - 300 connected memory graph nodes (10 init routers x 29 linked children)
 *   - 30 active workstreams
 *   - 200 open todos
 * Drives real headless Chrome via CDP and asserts:
 *   - 0 console.error, 0 uncaught page exceptions, 0 HTTP 4xx/5xx responses
 *   - 0 garbled chars (\uFFFD / NUL)
 *   - NowDashboard renders 30 workstreams & 200 todos cleanly and preserves unsaved todo draft under live SSE
 *   - MemoryStudioView Full Constellation <svg> renders smoothly for 300 connected nodes
 *   - WorkstreamsView renders 30 workstreams and preserves unsaved Edit Doc draft under live SSE
 */
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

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

async function waitFor(fn, timeoutMs = 10000, desc = 'condition') {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    const val = await fn();
    if (val) return val;
    await sleep(120);
  }
  throw new Error(`[scale-smoke] Timed out waiting for: ${desc}`);
}

class ScaleCdpClient {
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
      throw new Error(`[scale-smoke] JS eval failed: ${JSON.stringify(res.exceptionDetails)}`);
    }
    return res.result?.value;
  }
  close() {
    this.ws.close();
  }
}

async function runBatched(items, concurrency, fn) {
  let idx = 0;
  const workers = Array.from({ length: concurrency }, async () => {
    while (idx < items.length) {
      const cur = items[idx++];
      await fn(cur);
    }
  });
  await Promise.all(workers);
}

export async function runLargeScaleSmoke({ chromeBin, daemonBin, rootDir }) {
  const tmpHome = fs.mkdtempSync(path.join(os.tmpdir(), 'cf-scale-home-'));
  const tmpChrome = fs.mkdtempSync(path.join(os.tmpdir(), 'cf-scale-chrome-'));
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
        return (await fetch(`${baseUrl}/healthz`)).ok;
      } catch {
        return false;
      }
    }, 15000, 'scale daemon /healthz');

    const token = fs.readFileSync(path.join(tmpHome, 'run/auth.token'), 'utf8').trim();
    const authHeaders = {
      Authorization: `Bearer ${token}`,
      'Content-Type': 'application/json',
    };
    const apiReq = async (method, ep, body) => {
      const r = await fetch(`${baseUrl}${ep}`, {
        method,
        headers: authHeaders,
        body: JSON.stringify(body),
      });
      const txt = await r.text();
      if (!r.ok) throw new Error(`[scale-smoke] ${method} ${ep} failed (${r.status}): ${txt}`);
      return JSON.parse(txt);
    };

    // 1. Seed 300 connected memory graph nodes (10 init routers + 290 linked leaves)
    const routerKeys = Array.from({ length: 10 }, (_, i) => `demo-lab.router-${String(i + 1).padStart(2, '0')}`);
    await runBatched(routerKeys, 10, async (key) => {
      await apiReq('PUT', `/api/v1/memories/${encodeURIComponent(key)}`, {
        title: `Service Router ${key.slice(-2)}`,
        description: `Operational router for demo-lab service_metrics cluster ${key.slice(-2)}.`,
        body: `# ${key}\nRoutes p99_ms and rollout runbooks for team-alpha.`,
        layer: 'abstract',
        is_init: true,
        scope_id: 'project:demo-lab',
      });
    });

    const leafSpecs = [];
    for (let r = 0; r < 10; r++) {
      for (let c = 1; c <= 29; c++) {
        leafSpecs.push({
          key: `demo-lab.svc-${String(r + 1).padStart(2, '0')}-note-${String(c).padStart(2, '0')}`,
          parent: routerKeys[r],
          r: r + 1,
          c,
        });
      }
    }
    await runBatched(leafSpecs, 16, async (spec) => {
      await apiReq('PUT', `/api/v1/memories/${encodeURIComponent(spec.key)}`, {
        title: `Metric Note ${spec.r}-${spec.c}`,
        description: `Latency check p99_ms <= 250ms for cluster ${spec.r} shard ${spec.c}.`,
        body: `Verified telemetry threshold for service_metrics shard ${spec.c}.`,
        layer: 'concrete',
        add_parents: [spec.parent],
        scope_id: 'project:demo-lab',
      });
    });

    // 2. Seed 30 active workstreams
    const wsIds = [];
    const wsIndices = Array.from({ length: 30 }, (_, i) => i + 1);
    await runBatched(wsIndices, 8, async (i) => {
      const slug = `scale-ws-${String(i).padStart(2, '0')}`;
      const created = await apiReq('POST', '/api/v1/workstreams/manage', {
        action: 'create',
        slug,
        title: `Scale Stream ${String(i).padStart(2, '0')}`,
        goal: `Verify p99_ms budget for team-alpha cohort ${i}`,
        current_state: `# Status\nCohort ${i} active on demo-lab.`,
        scope: 'project:demo-lab',
      });
      if (created.workstream.scope_id !== 'project:demo-lab') {
        throw new Error(`[scale-smoke] Expected workstream scope project:demo-lab, got ${created.workstream.scope_id}`);
      }
      wsIds.push({ index: i, slug, id: created.workstream.id });
    });
    wsIds.sort((a, b) => a.index - b.index);

    // 3. Seed 200 open todos across the 30 workstreams
    const todoIndices = Array.from({ length: 200 }, (_, i) => i + 1);
    await runBatched(todoIndices, 16, async (i) => {
      const ws = wsIds[(i - 1) % wsIds.length];
      const createdTodo = await apiReq('POST', '/api/v1/todos/manage', {
        action: 'create',
        workstream_id: ws.id,
        title: `Scale task ${String(i).padStart(3, '0')}: verify service_metrics shard`,
        priority: (i % 3) + 1,
        status: i % 5 === 0 ? 'in_progress' : 'next',
        scope: 'project:demo-lab',
      });
      if (createdTodo.todo.scope_id !== 'project:demo-lab') {
        throw new Error(`[scale-smoke] Expected todo scope project:demo-lab, got ${createdTodo.todo.scope_id}`);
      }
    });

    // Launch real headless Chrome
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

    const target = await waitFor(async () => {
      try {
        const list = await (await fetch(`http://127.0.0.1:${cdpPort}/json/list`)).json();
        return list.find((t) => t.type === 'page' && t.webSocketDebuggerUrl);
      } catch {
        return null;
      }
    }, 10000, 'scale Chrome CDP target');

    cdp = new ScaleCdpClient(target.webSocketDebuggerUrl);
    await cdp.send('Page.enable');
    await cdp.send('Runtime.enable');
    await cdp.send('Network.enable');

    const assertClean = async (label) => {
      const check = await cdp.eval(`(() => {
        const txt = document.body?.innerText || '';
        return { repl: txt.includes('\\uFFFD'), nul: txt.includes('\\u0000') };
      })()`);
      if (check.repl || check.nul) {
        throw new Error(`[scale-smoke:${label}] Garbled character detected in DOM`);
      }
    };

    // (A) NowDashboard with 30 active workstreams + 200 open todos + live SSE draft preservation
    await cdp.send('Page.navigate', { url: `${baseUrl}/?token=${encodeURIComponent(token)}` });
    await waitFor(
      () =>
        cdp.eval(
          `(document.body?.innerText || '').includes('Today / Now') && (document.body?.innerText || '').includes('30 active workstreams') && Boolean(document.querySelector('button[title="Replica status & Golden Invariant doctor"] .bg-emerald-500'))`
        ),
      12000,
      'NowDashboard scale render with 30 workstreams & SSE connected'
    );
    await assertClean('Now');

    await cdp.eval(`(() => {
      if (document.querySelector('input[placeholder*="Log a milestone"]')) {
        throw new Error('Milestone input should be collapsed behind Log note toggle by default');
      }
      const toggleBtn = Array.from(document.querySelectorAll('button')).find(
        (b) => (b.textContent || '').trim() === 'Log note'
      );
      if (!toggleBtn) throw new Error('Missing Log note toggle button on NowDashboard');
      toggleBtn.click();
    })()`);
    await waitFor(
      () => cdp.eval(`Boolean(document.querySelector('input[placeholder*="Log a milestone"]'))`),
      4000,
      'Milestone input expanded after clicking Log note'
    );
    await cdp.eval(`(() => {
      const inp = document.querySelector('input[placeholder*="Log a milestone"]');
      if (!inp) throw new Error('Missing milestone input on NowDashboard');
      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
      setter.call(inp, 'Scale Unsaved Milestone Draft');
      inp.dispatchEvent(new Event('input', { bubbles: true }));
    })()`);
    await apiReq('POST', '/api/v1/todos/manage', {
      action: 'create',
      workstream_id: wsIds[0].id,
      title: 'Live SSE background todo during scale check',
      priority: 2,
      status: 'next',
      scope: 'project:demo-lab',
    });
    await waitFor(
      () => cdp.eval(`(document.body?.innerText || '').includes('Live SSE background todo during scale check')`),
      8000,
      'NowDashboard received live SSE todo under 200-todo load'
    );
    const nowDraft = await cdp.eval(
      `document.querySelector('input[placeholder*="Log a milestone"]')?.value || ''`
    );
    if (nowDraft !== 'Scale Unsaved Milestone Draft') {
      throw new Error(`[scale-smoke] NowDashboard SSE clobbered unsaved draft: ${JSON.stringify(nowDraft)}`);
    }

    // (B) MemoryStudioView Full Constellation with 300 connected nodes
    await cdp.send('Page.navigate', { url: `${baseUrl}/?space=default&tab=memory` });
    const graphStats = await waitFor(async () => {
      return cdp.eval(`(() => {
        const svgs = Array.from(document.querySelectorAll('svg'));
        const constellation = svgs.find((s) => s.querySelectorAll('g[data-node="true"]').length >= 300);
        if (!constellation) return null;
        const rect = constellation.getBoundingClientRect();
        return {
          nodes: constellation.querySelectorAll('g[data-node="true"]').length,
          width: rect.width,
          height: rect.height,
        };
      })()`);
    }, 12000, 'MemoryStudioView Full Constellation rendered >= 300 g[data-node="true"] nodes');
    if (graphStats.width < 200 || graphStats.height < 200) {
      throw new Error(`[scale-smoke] Constellation SVG collapsed: ${JSON.stringify(graphStats)}`);
    }
    await assertClean('MemoryStudio');

    // (C) WorkstreamsView with 30 workstreams + Edit Doc draft preserved across live SSE
    await cdp.send('Page.navigate', { url: `${baseUrl}/?space=default&tab=workstreams&ws=scale-ws-01` });
    await waitFor(
      () =>
        cdp.eval(
          `document.querySelector('h1')?.innerText?.includes('Scale Stream 01') && Array.from(document.querySelectorAll('button')).some((b) => b.innerText.includes('Edit Doc')) && Boolean(document.querySelector('button[title="Replica status & Golden Invariant doctor"] .bg-emerald-500'))`
        ),
      10000,
      'WorkstreamsView loaded scale-ws-01 among 30 workstreams with live SSE connected'
    );
    await cdp.eval(
      `Array.from(document.querySelectorAll('button')).find((b) => b.innerText.includes('Edit Doc')).click()`
    );
    await waitFor(
      () => cdp.eval(`Boolean(document.querySelector('input[placeholder="Workstream goal"]'))`),
      6000,
      'WorkstreamsView Edit Doc opened under 30-workstream scale'
    );
    await cdp.eval(`(() => {
      const inp = document.querySelector('input[placeholder="Workstream goal"]');
      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
      setter.call(inp, 'Scale Unsaved Workstream Goal Draft');
      inp.dispatchEvent(new Event('input', { bubbles: true }));
    })()`);
    await apiReq('POST', '/api/v1/workstreams/manage', {
      action: 'update',
      slug: 'scale-ws-01',
      current_state: '# Status\nLive SSE remote mutation on edited scale-ws-01.',
    });
    await waitFor(
      () =>
        cdp.eval(
          `Boolean(document.querySelector('[role="alert"]')?.innerText?.includes('Updated remotely while you were editing'))`
        ),
      8000,
      'WorkstreamsView processed live SSE revision update on edited scale-ws-01'
    );
    const wsDraft = await cdp.eval(
      `document.querySelector('input[placeholder="Workstream goal"]')?.value || ''`
    );
    if (wsDraft !== 'Scale Unsaved Workstream Goal Draft') {
      throw new Error(`[scale-smoke] WorkstreamsView SSE clobbered Edit Doc draft: ${JSON.stringify(wsDraft)}`);
    }
    await assertClean('Workstreams');

    // Verify 0 console errors, 0 uncaught page exceptions, 0 HTTP 4xx/5xx responses
    const consoleErrors = cdp.events.filter(
      (e) =>
        (e.method === 'Runtime.consoleAPICalled' && e.params?.type === 'error') ||
        e.method === 'Runtime.exceptionThrown'
    );
    if (consoleErrors.length > 0) {
      throw new Error(`[scale-smoke] Browser console/page errors: ${JSON.stringify(consoleErrors.slice(0, 3))}`);
    }
    const badHttp = cdp.events.filter(
      (e) =>
        e.method === 'Network.responseReceived' &&
        Number(e.params?.response?.status || 0) >= 400 &&
        !(e.params?.response?.url || '').includes('favicon')
    );
    if (badHttp.length > 0) {
      throw new Error(
        `[scale-smoke] HTTP >=400 responses: ${JSON.stringify(
          badHttp.slice(0, 3).map((e) => ({ url: e.params?.response?.url, status: e.params?.response?.status }))
        )}`
      );
    }

    const urlByReqId = new Map();
    const methodByReqId = new Map();
    for (const e of cdp.events) {
      if (e.method === 'Network.requestWillBeSent' && e.params?.requestId) {
        urlByReqId.set(e.params.requestId, String(e.params.request?.url || ''));
        methodByReqId.set(
          e.params.requestId,
          e.params.request?.method ? String(e.params.request.method).toUpperCase() : 'UNKNOWN'
        );
      }
    }
    const loadingFailed = cdp.events.filter((e) => {
      if (e.method !== 'Network.loadingFailed') return false;
      const reqId = e.params?.requestId || '';
      const rawUrl = urlByReqId.get(reqId) || '';
      const method = methodByReqId.get(reqId) || 'UNKNOWN';
      let pathname = rawUrl;
      try {
        pathname = new URL(rawUrl).pathname;
      } catch {
        // keep rawUrl
      }
      const resourceType = String(e.params?.type || '');
      const canceled = Boolean(e.params?.canceled);
      const blockedReason = e.params?.blockedReason || null;
      const isReadMethod = method === 'GET' || method === 'HEAD';
      const expectedCancel =
        canceled &&
        !blockedReason &&
        isReadMethod &&
        (pathname === '/api/v1/events' ||
          (pathname.startsWith('/api/v1/') &&
            (resourceType === 'Fetch' || resourceType === 'XHR' || resourceType === 'EventSource')));
      return !expectedCancel;
    });
    if (loadingFailed.length > 0) {
      throw new Error(
        `[scale-smoke] Unexpected Network.loadingFailed: ${JSON.stringify(
          loadingFailed.slice(0, 3).map((e) => ({
            url: urlByReqId.get(e.params?.requestId || '') || '',
            type: e.params?.type,
            errorText: e.params?.errorText,
            canceled: e.params?.canceled,
            blockedReason: e.params?.blockedReason,
          }))
        )}`
      );
    }

    console.log(
      `LARGE-SCALE CHROME SMOKE PASSED (300 connected memory nodes [${graphStats.nodes} SVG nodes], 30 workstreams, 200+ todos, 0 console/HTTP errors, live SSE draft preservation verified).`
    );
  } finally {
    if (cdp) cdp.close();
    if (chromeProc) chromeProc.kill('SIGKILL');
    if (daemonProc) daemonProc.kill('SIGKILL');
    await sleep(150);
    const rmOpts = { recursive: true, force: true, maxRetries: 10, retryDelay: 100 };
    fs.rmSync(tmpHome, rmOpts);
    fs.rmSync(tmpChrome, rmOpts);
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] || '').href) {
  const rootDir = path.resolve(path.dirname(new URL(import.meta.url).pathname), '..');
  const chromeBin = [
    process.env.CHROME_BIN,
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
    '/Applications/Chromium.app/Contents/MacOS/Chromium',
    '/usr/bin/google-chrome',
    '/usr/bin/chromium',
  ]
    .filter(Boolean)
    .find((p) => fs.existsSync(p));
  const daemonBin =
    process.env.CHAOSFOLD_BIN && fs.existsSync(process.env.CHAOSFOLD_BIN)
      ? process.env.CHAOSFOLD_BIN
      : [
          path.join(rootDir, 'target/debug/chaosfold'),
          path.join(rootDir, 'target/release/chaosfold'),
        ].find((p) => fs.existsSync(p));
  if (!chromeBin || !daemonBin) {
    console.error('ERROR: chromeBin or daemonBin not found.');
    process.exit(1);
  }
  await runLargeScaleSmoke({ chromeBin, daemonBin, rootDir });
}
