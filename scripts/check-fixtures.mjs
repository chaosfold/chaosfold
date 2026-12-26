#!/usr/bin/env node
/**
 * Generic open-source fixture integrity and hygiene validator.
 * Runs in both CI (full tracked tree) and local pre-commit (`--staged`).
 * Intentionally contains only generic public rules — never personal denylists.
 */
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const ROOT = path.resolve(__dirname, '..');

const args = new Set(process.argv.slice(2));
const stagedOnly = args.has('--staged');
const includeUntracked = args.has('--include-untracked');

const SYNTHETIC_USERS = new Set([
  'dev',
  'alice',
  'bob',
  'u',
  'user',
  'users',
  'runner',
  'test',
  'demo',
  'example',
  'nobody',
  'ci',
  'agent',
  'me',
  'you',
  'yourname',
  'username',
  'name',
  'foo',
  'bar',
  'builder',
  'linuxbrew',
  'tester',
  'temp',
  'data',
  'mac_only',
]);

const SYNTHETIC_VOLUMES = new Set([
  'work',
  'nasshare',
  'syncdrive',
  'demodrive',
  'demo',
  'test',
  'example',
]);

const IGNORE_FILES = new Set([
  'Cargo.lock',
  'web-ui/package-lock.json',
  'scripts/check-fixtures.mjs',
]);

const ALLOWED_PNG_CHUNKS = new Set([
  'IHDR',
  'PLTE',
  'IDAT',
  'IEND',
  'tRNS',
  'sRGB',
  'gAMA',
  'cHRM',
  'pHYs',
  'bKGD',
]);

const ALLOWED_GITHUB_NOREPLY = new Set([
  '41898282+github-actions[bot]@users.noreply.github.com',
]);

function fail(msg) {
  console.error(`ERROR: ${msg}`);
  process.exitCode = 1;
}

function validateCanonicalFixtures() {
  const required = [
    'fixtures/README.md',
    'fixtures/services.csv',
    'fixtures/service_metrics.jsonl',
    'fixtures/sample_view.json',
    'fixtures/neutral_cases.json',
    'fixtures/compat_v2_oplog.jsonl',
  ];
  for (const rel of required) {
    const abs = path.join(ROOT, rel);
    if (!fs.existsSync(abs)) {
      fail(`Missing canonical fixture file: ${rel}`);
      return;
    }
  }

  const csvLines = fs
    .readFileSync(path.join(ROOT, 'fixtures/services.csv'), 'utf8')
    .trim()
    .split(/\r?\n/);
  if (csvLines.length < 3 || !csvLines[0].startsWith('service,')) {
    fail('fixtures/services.csv must have a header starting with `service,` and at least 2 rows');
  }

  const jsonlLines = fs
    .readFileSync(path.join(ROOT, 'fixtures/service_metrics.jsonl'), 'utf8')
    .trim()
    .split(/\r?\n/);
  if (jsonlLines.length < 2) {
    fail('fixtures/service_metrics.jsonl must have at least 2 JSON lines');
  }
  for (let i = 0; i < jsonlLines.length; i++) {
    try {
      const obj = JSON.parse(jsonlLines[i]);
      if (!obj.service || typeof obj.p99_ms !== 'number') {
        fail(`fixtures/service_metrics.jsonl:${i + 1} missing required service/p99_ms fields`);
      }
    } catch (err) {
      fail(`fixtures/service_metrics.jsonl:${i + 1} invalid JSON: ${err.message}`);
    }
  }

  for (const jsonRel of ['fixtures/sample_view.json', 'fixtures/neutral_cases.json']) {
    try {
      JSON.parse(fs.readFileSync(path.join(ROOT, jsonRel), 'utf8'));
    } catch (err) {
      fail(`${jsonRel} invalid JSON: ${err.message}`);
    }
  }

  const demoFiles = stagedOnly
    ? execFileSync('git', ['ls-files', '-z', '--cached', 'fixtures/demo'], { cwd: ROOT, encoding: 'utf8' })
        .split('\0')
        .filter(Boolean)
    : (() => {
        const demoRoot = path.join(ROOT, 'fixtures/demo');
        if (!fs.existsSync(demoRoot)) return [];
        const collected = [];
        const walkDemo = (dir) => {
          for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
            const abs = path.join(dir, ent.name);
            if (ent.isDirectory()) walkDemo(abs);
            else if (ent.isFile()) collected.push(path.relative(ROOT, abs));
          }
        };
        walkDemo(demoRoot);
        return collected;
      })();

  if (demoFiles.length === 0) {
    fail('fixtures/demo must contain embedded demo fixture files');
    return;
  }
  for (const rel of demoFiles) {
    const raw = readTargetContent(rel);
    if (raw === null || !raw.trim()) {
      fail(`${rel} must not be empty`);
      continue;
    }
    if (rel.endsWith('.json')) {
      try {
        JSON.parse(raw);
      } catch (err) {
        fail(`${rel} invalid JSON: ${err.message}`);
      }
    } else if (rel.endsWith('.jsonl')) {
      const lines = raw.trim().split(/\r?\n/);
      for (let i = 0; i < lines.length; i++) {
        try {
          JSON.parse(lines[i]);
        } catch (err) {
          fail(`${rel}:${i + 1} invalid JSONL: ${err.message}`);
        }
      }
    }
  }
}

function listAllTrackedFiles() {
  const gitArgs = stagedOnly
    ? ['diff', '-z', '--cached', '--name-only', '--diff-filter=ACMR']
    : includeUntracked
      ? ['ls-files', '-z', '--cached', '--others', '--exclude-standard']
      : ['ls-files', '-z'];
  const raw = execFileSync('git', gitArgs, { cwd: ROOT, encoding: 'utf8' });
  return raw.split('\0').filter(Boolean);
}

function listTargetFiles(allFiles) {
  return allFiles.filter(
    (f) => !IGNORE_FILES.has(f) && !/\.(png|jpg|jpeg|gif|ico|woff2?|pdf)$/i.test(f)
  );
}

function readTargetBuffer(rel) {
  if (stagedOnly) {
    return execFileSync('git', ['show', `:${rel}`], { cwd: ROOT, maxBuffer: 32 * 1024 * 1024 });
  }
  const abs = path.join(ROOT, rel);
  if (!fs.existsSync(abs)) return null;
  return fs.readFileSync(abs);
}

function validateLockfiles(allFiles) {
  if (allFiles.includes('Cargo.lock')) {
    const content = readTargetContent('Cargo.lock');
    if (content !== null) {
      const lines = content.split(/\r?\n/);
      for (let i = 0; i < lines.length; i++) {
        const m = /^\s*source\s*=\s*"([^"]+)"/.exec(lines[i]);
        if (m && m[1] !== 'registry+https://github.com/rust-lang/crates.io-index') {
          fail(`Cargo.lock:${i + 1}: Unexpected dependency source "${m[1]}" — only crates.io registry sources are allowed`);
        }
      }
    }
  }
  if (allFiles.includes('web-ui/package-lock.json')) {
    const content = readTargetContent('web-ui/package-lock.json');
    if (content !== null) {
      const lines = content.split(/\r?\n/);
      for (let i = 0; i < lines.length; i++) {
        const m = /^\s*"resolved"\s*:\s*"([^"]+)"/.exec(lines[i]);
        if (m && !m[1].startsWith('https://registry.npmjs.org/')) {
          fail(`web-ui/package-lock.json:${i + 1}: Unexpected npm registry URL "${m[1]}" — only registry.npmjs.org is allowed`);
        }
      }
    }
  }
}

function validatePngMetadata(allFiles) {
  const pngSig = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  for (const rel of allFiles) {
    if (!/\.png$/i.test(rel)) continue;
    let buf;
    try {
      buf = readTargetBuffer(rel);
    } catch (err) {
      fail(`${rel}: Unable to read PNG asset for metadata verification: ${err.message}`);
      continue;
    }
    if (!buf) continue;
    if (buf.length < 8 || !buf.subarray(0, 8).equals(pngSig)) {
      fail(`${rel}: Invalid PNG signature`);
      continue;
    }
    let off = 8;
    let sawIend = false;
    while (off + 8 <= buf.length) {
      const len = buf.readUInt32BE(off);
      const chunkType = buf.subarray(off + 4, off + 8).toString('ascii');
      const nextOff = off + 12 + len;
      if (nextOff > buf.length) {
        fail(`${rel}: Truncated PNG chunk "${chunkType}" at byte offset ${off}`);
        break;
      }
      if (!ALLOWED_PNG_CHUNKS.has(chunkType)) {
        fail(`${rel}: Disallowed PNG metadata/ancillary chunk "${chunkType}" at byte offset ${off} — strip EXIF/text/time chunks before committing`);
      }
      off = nextOff;
      if (chunkType === 'IEND') {
        sawIend = true;
        if (off !== buf.length) {
          fail(`${rel}: Unexpected ${buf.length - off} trailing byte(s) after PNG IEND chunk`);
        }
        break;
      }
    }
    if (!sawIend) {
      fail(`${rel}: Missing PNG IEND chunk`);
    }
  }
}

function readTargetContent(rel) {
  if (stagedOnly) {
    return execFileSync('git', ['show', `:${rel}`], {
      cwd: ROOT,
      encoding: 'utf8',
      maxBuffer: 32 * 1024 * 1024,
    });
  }
  const abs = path.join(ROOT, rel);
  if (!fs.existsSync(abs)) return null;
  return fs.readFileSync(abs, 'utf8');
}

function lineAllowsRule(line, rule) {
  return line.includes(`fixture-allow:${rule}`) || line.includes('fixture-allow: ');
}

function checkContent(rel, content) {
  const lines = content.split(/\r?\n/);
  const homePathRe = /(?:\/Users|\/home)\/([A-Za-z0-9._-]{2,32})(?:\/|["'`\s]|$)/g;
  const winUserPathRe = /\b[A-Za-z]:\\{1,2}Users\\{1,2}([A-Za-z0-9._-]{2,32})(?:\\|["'`\s]|$)/gi;
  const volumePathRe = /\/Volumes\/([A-Za-z0-9._-]{2,64})(?:\/|["'`\s]|$)/g;
  const mediaPathRe = /(?:\/run)?\/media\/([A-Za-z0-9._-]{2,32})(?:\/|["'`\s]|$)/g;
  const personalGitRe = /https?:\/\/github\.com\/personal\//i;
  const ghNoreplyRe = /\b\d{5,12}\+[A-Za-z0-9_.\[\]-]+@users\.noreply\.github\.com\b/gi;

  for (let idx = 0; idx < lines.length; idx++) {
    const line = lines[idx];

    if (!lineAllowsRule(line, 'home-path')) {
      homePathRe.lastIndex = 0;
      let m;
      while ((m = homePathRe.exec(line)) !== null) {
        const user = m[1].toLowerCase();
        if (!SYNTHETIC_USERS.has(user) && !user.startsWith('<') && !user.startsWith('$')) {
          fail(
            `${rel}:${idx + 1}: Non-synthetic home directory path — use a synthetic user (e.g. /Users/dev) or fixtures/`
          );
        }
      }

      winUserPathRe.lastIndex = 0;
      while ((m = winUserPathRe.exec(line)) !== null) {
        const user = m[1].toLowerCase();
        if (!SYNTHETIC_USERS.has(user) && !user.startsWith('<') && !user.startsWith('$')) {
          fail(
            `${rel}:${idx + 1}: Non-synthetic Windows user directory path — use a synthetic user (e.g. C:\\Users\\dev) or fixtures/`
          );
        }
      }
    }

    if (!lineAllowsRule(line, 'volume-path')) {
      volumePathRe.lastIndex = 0;
      let vm;
      while ((vm = volumePathRe.exec(line)) !== null) {
        const vol = vm[1].toLowerCase();
        if (
          !SYNTHETIC_VOLUMES.has(vol) &&
          !vol.startsWith('__cf_') &&
          !vol.startsWith('<') &&
          !vol.startsWith('$')
        ) {
          fail(
            `${rel}:${idx + 1}: Non-synthetic macOS volume path — use a synthetic volume name (e.g. /Volumes/DemoDrive)`
          );
        }
      }

      mediaPathRe.lastIndex = 0;
      let mm;
      while ((mm = mediaPathRe.exec(line)) !== null) {
        const user = mm[1].toLowerCase();
        if (!SYNTHETIC_USERS.has(user) && !user.startsWith('<') && !user.startsWith('$')) {
          fail(
            `${rel}:${idx + 1}: Non-synthetic Linux media path — use a synthetic user (e.g. /media/demo)`
          );
        }
      }
    }

    if (!lineAllowsRule(line, 'personal-git') && personalGitRe.test(line)) {
      fail(
        `${rel}:${idx + 1}: Avoid github.com/personal/ placeholder URLs — use RFC 2606 git.example.com/team/sync.git`
      );
    }

    if (!lineAllowsRule(line, 'github-noreply')) {
      ghNoreplyRe.lastIndex = 0;
      let ghm;
      while ((ghm = ghNoreplyRe.exec(line)) !== null) {
        const addr = ghm[0].toLowerCase();
        if (!ALLOWED_GITHUB_NOREPLY.has(addr)) {
          fail(
            `${rel}:${idx + 1}: Unexpected numeric GitHub noreply identity — use github-actions[bot] or remove account-linked UIDs`
          );
        }
      }
    }
  }
}

function validateReleaseDocParity() {
  const releaseYml = readRepoText('.github/workflows/release.yml');
  if (!releaseYml) return;
  const formulaHasService = /^\s*service\s+do\b/m.test(releaseYml);
  if (formulaHasService) return;
  for (const rel of [
    'README.md',
    'docs/configuration.md',
    'docs/features.md',
    'docs/agent-install.md',
    'crates/cli/src/installer/agent_doctor_skill.md',
  ]) {
    const text = readRepoText(rel);
    if (!text) continue;
    if (/\bbrew\s+services\b/.test(text)) {
      fail(
        `${rel}: mentions 'brew services' but .github/workflows/release.yml Homebrew Formula defines no 'service do' block`
      );
    }
  }
}

function readRepoText(rel) {
  if (stagedOnly) {
    try {
      return readTargetContent(rel);
    } catch {
      return null;
    }
  }
  const abs = path.join(ROOT, rel);
  return fs.existsSync(abs) ? fs.readFileSync(abs, 'utf8') : null;
}

function validateProtocolDocParity() {
  const specs = [
    ['SYNC_PROTOCOL_VERSION', 'crates/sync/src/transport.rs'],
    ['SNAPSHOT_FORMAT_VERSION', 'crates/store/src/snapshot/mod.rs'],
    ['OPLOG_SCHEMA_VERSION', 'crates/core/src/branding.rs'],
  ];
  const archText = readRepoText('docs/architecture.md');
  if (!archText || !archText.trim()) {
    fail('docs/architecture.md: required protocol parity document is missing or empty');
    return;
  }
  for (const [constName, srcRel] of specs) {
    const srcText = readRepoText(srcRel);
    if (!srcText || !srcText.trim()) {
      fail(`${srcRel}: required protocol authority file is missing or empty`);
      continue;
    }
    const cm = srcText.match(
      new RegExp(`^\\s*pub\\s+const\\s+${constName}\\s*:\\s*u\\d+\\s*=\\s*(\\d+);`, 'm')
    );
    if (!cm) {
      fail(`${srcRel}: unable to locate authoritative constant ${constName}`);
      continue;
    }
    const expected = cm[1];
    const docRe = new RegExp(`\\b${constName}\\s*=\\s*(\\d+)`, 'g');
    let dm;
    let found = 0;
    while ((dm = docRe.exec(archText)) !== null) {
      found += 1;
      if (dm[1] !== expected) {
        fail(
          `docs/architecture.md: documents ${constName}=${dm[1]} but ${srcRel} defines ${constName}=${expected}`
        );
      }
    }
    if (found === 0) {
      fail(`docs/architecture.md: missing ${constName}=${expected} parity reference`);
    }
  }
}

validateCanonicalFixtures();
validateReleaseDocParity();
validateProtocolDocParity();
const allFiles = listAllTrackedFiles();
validateLockfiles(allFiles);
validatePngMetadata(allFiles);
const files = listTargetFiles(allFiles);
for (const rel of files) {
  let content;
  try {
    content = readTargetContent(rel);
  } catch (err) {
    fail(`${rel}: Unable to read file for hygiene inspection: ${err.message}`);
    continue;
  }
  if (content !== null) {
    checkContent(rel, content);
  }
}

if (!process.exitCode) {
  console.log(
    `FIXTURE & GENERIC HYGIENE CHECKS PASSED (${stagedOnly ? 'staged' : 'repo'}: ${files.length} files, canonical fixtures valid).`
  );
}
