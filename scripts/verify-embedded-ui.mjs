#!/usr/bin/env node
/**
 * Isolated embedded-UI delivery smoke check.
 * Copies the compiled `chaosfold` binary into a clean temp directory (with zero
 * discoverable `web-ui/dist` in cwd or executable-relative paths), starts `serve`
 * without `--ui-dir`, and verifies `/` plus its referenced `/assets/*.js` load 200 OK.
 */
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';

const srcBin = process.env.CHAOSFOLD_BIN;
if (!srcBin || !fs.existsSync(srcBin)) {
  console.error(`ERROR: CHAOSFOLD_BIN not found: ${srcBin || '(unset)'}`);
  process.exit(1);
}

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address();
      srv.close(() => resolve(port));
    });
    srv.on('error', reject);
  });
}

async function waitFor(fn, timeoutMs, label) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await fn()) return;
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`Timed out waiting for ${label}`);
}

const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'cf-embedded-ui-'));
const isolatedBin = path.join(tmpRoot, path.basename(srcBin));
const isolatedHome = path.join(tmpRoot, 'home');
fs.mkdirSync(isolatedHome, { recursive: true });
fs.copyFileSync(srcBin, isolatedBin);
fs.chmodSync(isolatedBin, 0o755);

let proc = null;
try {
  const port = await freePort();
  const baseUrl = `http://127.0.0.1:${port}`;
  const childEnv = { ...process.env };
  delete childEnv.CHAOSFOLD_UI_DIR;
  proc = spawn(isolatedBin, ['serve', '--home', isolatedHome, '--http-port', String(port)], {
    cwd: tmpRoot,
    env: childEnv,
    stdio: ['ignore', 'pipe', 'pipe'],
  });

  await waitFor(
    async () => {
      try {
        const r = await fetch(`${baseUrl}/healthz`);
        return r.ok;
      } catch {
        return false;
      }
    },
    15000,
    'isolated embedded-UI daemon /healthz'
  );

  const indexResp = await fetch(`${baseUrl}/`, { redirect: 'manual' });
  if (indexResp.status !== 200) {
    throw new Error(`GET / failed with HTTP ${indexResp.status} (expected direct 200)`);
  }
  const indexMime = (indexResp.headers.get('content-type') || '').split(';')[0].trim().toLowerCase();
  if (indexMime !== 'text/html') {
    throw new Error(`GET / returned unexpected Content-Type '${indexMime || '(missing)'}' (expected text/html)`);
  }
  const html = await indexResp.text();
  if (!html.includes('<div id="root">') && !html.includes('Chaosfold')) {
    throw new Error('GET / did not return expected Chaosfold Workbench HTML');
  }

  const assetMatch = html.match(/<script\b[^>]*\bsrc="(\/assets\/[^"]+\.js)"/i);
  if (!assetMatch) {
    throw new Error('Embedded index.html is missing a <script ... src="/assets/*.js"> module tag');
  }
  const assetResp = await fetch(`${baseUrl}${assetMatch[1]}`, { redirect: 'manual' });
  if (assetResp.status !== 200) {
    throw new Error(`GET ${assetMatch[1]} failed with HTTP ${assetResp.status} (expected direct 200)`);
  }
  const assetMime = (assetResp.headers.get('content-type') || '').split(';')[0].trim().toLowerCase();
  const validJsMimes = new Set(['text/javascript', 'application/javascript']);
  if (!validJsMimes.has(assetMime)) {
    throw new Error(
      `GET ${assetMatch[1]} returned unexpected Content-Type '${assetMime || '(missing)'}' (expected text/javascript or application/javascript)`
    );
  }
  const jsBody = await assetResp.text();
  if (jsBody.length < 1024) {
    throw new Error(`Embedded JS asset ${assetMatch[1]} unexpectedly small (${jsBody.length} bytes)`);
  }

  console.log(
    `EMBEDDED UI SMOKE PASSED (isolated cwd, no --ui-dir: / [${html.length} B, ${indexMime}], ${assetMatch[1]} [${jsBody.length} B, ${assetMime}]).`
  );
} finally {
  if (proc) {
    proc.kill('SIGTERM');
    await new Promise((r) => setTimeout(r, 300));
    try {
      proc.kill('SIGKILL');
    } catch {
      // already exited
    }
  }
  fs.rmSync(tmpRoot, { recursive: true, force: true });
}
