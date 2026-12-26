#!/usr/bin/env node
/**
 * Mechanical L2 Architecture Policy Gate for Chaosfold.
 *
 * Enforces:
 * 1. Zero naked `fs::rename(` in production core/store/sync code outside explicit whitelist.
 * 2. Zero unwhitelisted unchecked `.commit_(scoped_)?ops(_with_outcome)?(` or literal `, None)`
 *    CAS bypass on `.commit_(scoped_)?ops_checked(_with_outcome)?(` in production daemon code.
 * 3. Zero unwhitelisted raw `.covered_frontier` reads in store/sync (must use FrontierState authority).
 * 4. Every audited Web UI editor/async hook retains its required draft/request/space guards.
 * 5. Every repo path cited in `docs/architecture.md` exists on disk.
 * 6. Zero stale whitelist entries (exact-match hygiene).
 *
 * Supports `--self-test` to verify all lexical scanners & failure branches deterministically.
 */
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const ROOT_DIR = path.resolve(SCRIPT_DIR, '..');
const POLICY_PATH = path.join(SCRIPT_DIR, 'architecture-policy.json');

function toPosix(relPath) {
  return relPath.split(path.sep).join('/');
}

function walkRustProdFiles(rootDir, relRoot) {
  const start = path.join(rootDir, relRoot);
  const out = [];
  if (!fs.existsSync(start)) return out;
  const visit = (dir) => {
    for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, ent.name);
      const rel = toPosix(path.relative(rootDir, full));
      if (ent.isDirectory()) {
        if (ent.name === 'tests' || ent.name === 'target') continue;
        visit(full);
      } else if (ent.isFile() && ent.name.endsWith('.rs')) {
        if (ent.name === 'tests.rs' || ent.name.endsWith('_tests.rs')) continue;
        out.push(rel);
      }
    }
  };
  visit(start);
  return out.sort();
}

/**
 * Strip line/block comments, string literals, and `#[cfg(test)]` items (brace-balanced)
 * so policy checks scan strictly production Rust code without false positives.
 */
function stripRustTestsAndComments(src) {
  const lines = src.split('\n');
  const out = [];
  let inBlockComment = false;
  let pendingCfgTest = false;
  let skippingCfgBlock = false;
  let braceDepth = 0;

  for (let i = 0; i < lines.length; i++) {
    let raw = lines[i];
    let cleaned = '';
    let idx = 0;
    while (idx < raw.length) {
      if (inBlockComment) {
        const end = raw.indexOf('*/', idx);
        if (end === -1) {
          idx = raw.length;
          break;
        }
        inBlockComment = false;
        idx = end + 2;
        continue;
      }
      if (raw[idx] === '/' && raw[idx + 1] === '/') {
        break;
      }
      if (raw[idx] === '/' && raw[idx + 1] === '*') {
        inBlockComment = true;
        idx += 2;
        continue;
      }
      if (raw[idx] === '"') {
        idx += 1;
        while (idx < raw.length) {
          if (raw[idx] === '\\') {
            idx += 2;
          } else if (raw[idx] === '"') {
            idx += 1;
            break;
          } else {
            idx += 1;
          }
        }
        cleaned += '""';
        continue;
      }
      cleaned += raw[idx];
      idx += 1;
    }

    const trimmed = cleaned.trim();
    if (!skippingCfgBlock && !pendingCfgTest && /^#\[\s*cfg\s*\(\s*test\s*\)\s*\]/.test(trimmed)) {
      pendingCfgTest = true;
      let rest = trimmed.replace(/^#\[\s*cfg\s*\(\s*test\s*\)\s*\]/, '').trim();
      while (rest.startsWith('#[')) {
        const closeAttr = rest.indexOf(']');
        if (closeAttr === -1) break;
        rest = rest.slice(closeAttr + 1).trim();
      }
      if (rest === '') {
        continue;
      }
      const { nextPending, nextSkipping, nextDepth, trailing } = consumePendingCfgItem(rest);
      pendingCfgTest = nextPending;
      skippingCfgBlock = nextSkipping;
      braceDepth = nextDepth;
      if (trailing.trim() !== '') {
        out.push({ lineNo: i + 1, text: trailing });
      }
      continue;
    }
    if (pendingCfgTest) {
      if (trimmed === '' || trimmed.startsWith('#[')) {
        continue;
      }
      const { nextPending, nextSkipping, nextDepth, trailing } = consumePendingCfgItem(cleaned);
      pendingCfgTest = nextPending;
      skippingCfgBlock = nextSkipping;
      braceDepth = nextDepth;
      if (trailing.trim() !== '') {
        out.push({ lineNo: i + 1, text: trailing });
      }
      continue;
    }
    if (skippingCfgBlock) {
      let trailing = '';
      for (let c = 0; c < cleaned.length; c += 1) {
        const ch = cleaned[c];
        if (ch === '{') braceDepth += 1;
        else if (ch === '}') {
          braceDepth -= 1;
          if (braceDepth <= 0) {
            skippingCfgBlock = false;
            braceDepth = 0;
            trailing = cleaned.slice(c + 1);
            break;
          }
        }
      }
      if (trailing.trim() !== '') {
        out.push({ lineNo: i + 1, text: trailing });
      }
      continue;
    }
    out.push({ lineNo: i + 1, text: cleaned });
  }
  return out;
}

function consumePendingCfgItem(segment) {
  let depth = 0;
  let sawBrace = false;
  for (let c = 0; c < segment.length; c += 1) {
    const ch = segment[c];
    if (ch === '{') {
      depth += 1;
      sawBrace = true;
    } else if (ch === '}') {
      if (sawBrace) {
        depth -= 1;
        if (depth <= 0) {
          return {
            nextPending: false,
            nextSkipping: false,
            nextDepth: 0,
            trailing: segment.slice(c + 1),
          };
        }
      }
    } else if (ch === ';' && !sawBrace) {
      return {
        nextPending: false,
        nextSkipping: false,
        nextDepth: 0,
        trailing: segment.slice(c + 1),
      };
    }
  }
  if (sawBrace) {
    return { nextPending: false, nextSkipping: true, nextDepth: depth, trailing: '' };
  }
  return { nextPending: true, nextSkipping: false, nextDepth: 0, trailing: '' };
}

function scanPatternInRoots(rootDir, scanRoots, regex, allowedFiles, ruleName) {
  const violations = [];
  const hitFiles = new Set();

  for (const scanRoot of scanRoots) {
    for (const rel of walkRustProdFiles(rootDir, scanRoot)) {
      const src = fs.readFileSync(path.join(rootDir, rel), 'utf8');
      const prodLines = stripRustTestsAndComments(src);
      for (const { lineNo, text } of prodLines) {
        if (regex.test(text)) {
          hitFiles.add(rel);
          if (!Object.prototype.hasOwnProperty.call(allowedFiles, rel)) {
            violations.push(`[${ruleName}] ${rel}:${lineNo}: disallowed pattern (${text.trim()})`);
          }
        }
      }
    }
  }

  for (const allowedRel of Object.keys(allowedFiles)) {
    const abs = path.join(rootDir, allowedRel);
    if (!fs.existsSync(abs)) {
      violations.push(`[${ruleName}] stale whitelist entry (file missing): ${allowedRel}`);
    } else if (!hitFiles.has(allowedRel)) {
      violations.push(`[${ruleName}] stale whitelist entry (pattern no longer present): ${allowedRel}`);
    }
  }

  return violations;
}

function checkWebUiHooks(rootDir, hooksPolicy) {
  const violations = [];
  for (const [rel, requiredTokens] of Object.entries(hooksPolicy)) {
    const abs = path.join(rootDir, rel);
    if (!fs.existsSync(abs)) {
      violations.push(`[webui_guard] missing audited hook file: ${rel}`);
      continue;
    }
    const src = fs.readFileSync(abs, 'utf8');
    for (const token of requiredTokens) {
      const callRe = new RegExp(`\\b${token}\\s*\\(`);
      if (!callRe.test(src)) {
        violations.push(`[webui_guard] ${rel}: missing required guard call '${token}(...)'`);
      }
    }
  }
  return violations;
}

function checkArchitectureDocPaths(rootDir, docFiles) {
  const violations = [];
  const pathRe = /`((?:crates|web-ui|scripts|fixtures|docs)\/[A-Za-z0-9_./-]+)`/g;
  for (const relDoc of docFiles) {
    const absDoc = path.join(rootDir, relDoc);
    if (!fs.existsSync(absDoc)) {
      violations.push(`[arch_docs] missing architecture document: ${relDoc}`);
      continue;
    }
    const text = fs.readFileSync(absDoc, 'utf8');
    const checked = new Set();
    let m;
    while ((m = pathRe.exec(text)) !== null) {
      const cited = m[1].replace(/[:#].*$/, '');
      if (cited.includes('*') || cited.includes('<') || checked.has(cited)) continue;
      checked.add(cited);
      const absCited = path.join(rootDir, cited);
      if (!fs.existsSync(absCited)) {
        violations.push(`[arch_docs] ${relDoc}: cited path does not exist: ${cited}`);
      }
    }
  }
  return violations;
}

export function evaluateArchitecturePolicy(rootDir, policy) {
  const violations = [];
  violations.push(
    ...scanPatternInRoots(
      rootDir,
      policy.atomic_fs_rename.scan_roots,
      /\b(?:std::)?fs::rename\s*\(/,
      policy.atomic_fs_rename.allowed_files,
      'atomic_fs_rename'
    )
  );
  violations.push(
    ...scanPatternInRoots(
      rootDir,
      policy.daemon_unchecked_commit_ops.scan_roots,
      /\.\s*commit_(?:scoped_)?ops(?:_with_outcome)?\s*\(|\.\s*commit_(?:scoped_)?ops_checked(?:_with_outcome)?\s*\([^)]*,\s*None\s*\)|\.\s*commit_(?:scoped_)?ops_checked_many(?:_with_outcome)?\s*\([^)]*,\s*&\s*\[\s*\]\s*\)/,
      policy.daemon_unchecked_commit_ops.allowed_files,
      'daemon_unchecked_commit_ops'
    )
  );
  if (policy.raw_covered_frontier_reads) {
    violations.push(
      ...scanPatternInRoots(
        rootDir,
        policy.raw_covered_frontier_reads.scan_roots,
        /\.\s*covered_frontier\b/,
        policy.raw_covered_frontier_reads.allowed_files,
        'raw_covered_frontier_reads'
      )
    );
  }
  violations.push(...checkWebUiHooks(rootDir, policy.webui_async_and_draft_guards.hooks));
  violations.push(...checkArchitectureDocPaths(rootDir, policy.architecture_docs.files));
  return violations;
}

function runSelfTest() {
  const tmp = fs.mkdtempSync(path.join(process.env.TMPDIR || '/tmp', 'cf-arch-policy-test-'));
  try {
    const write = (rel, body) => {
      const full = path.join(tmp, rel);
      fs.mkdirSync(path.dirname(full), { recursive: true });
      fs.writeFileSync(full, body, 'utf8');
    };
    write('crates/core/src/atomic_fs.rs', 'pub fn publish() { let _ = std::fs::rename("a", "b"); }\n');
    write(
      'crates/store/src/good.rs',
      'pub fn f() { /* fs::rename("comment") */ let s = "fs::rename(str)"; }\n#[cfg(test)]\nmod tests {\n fn t() { let _ = std::fs::rename("x", "y"); }\n}\n'
    );
    write('crates/store/src/frontier.rs', 'pub fn f(m: &M) { let _ = &m.covered_frontier; }\n');
    write('crates/daemon/src/checked.rs', 'pub fn ok() { s.commit_ops_checked(a, b, c, Some(&chk)); }\n');
    write('crates/daemon/src/append.rs', 'pub fn ok() { s.commit_ops(a, b, c); }\n');
    write('web-ui/src/h.ts', 'export function useH() { const g = useDraftSaveGuard(); return g; }\n');
    write('docs/architecture.md', 'Owner: `crates/core/src/atomic_fs.rs` and `web-ui/src/h.ts`.\n');

    const basePolicy = {
      atomic_fs_rename: {
        scan_roots: ['crates/core/src', 'crates/store/src'],
        allowed_files: { 'crates/core/src/atomic_fs.rs': 'owner' },
      },
      daemon_unchecked_commit_ops: {
        scan_roots: ['crates/daemon/src', 'crates/app/src'],
        allowed_files: { 'crates/daemon/src/append.rs': 'append-only' },
      },
      raw_covered_frontier_reads: {
        scan_roots: ['crates/store/src', 'crates/sync/src'],
        allowed_files: { 'crates/store/src/frontier.rs': 'owner' },
      },
      webui_async_and_draft_guards: {
        hooks: { 'web-ui/src/h.ts': ['useDraftSaveGuard'] },
      },
      architecture_docs: { files: ['docs/architecture.md'] },
    };

    const clean = evaluateArchitecturePolicy(tmp, basePolicy);
    if (clean.length !== 0) {
      throw new Error(`self-test clean fixture failed: ${clean.join('; ')}`);
    }

    // Inject violations across all 5 rules + commit_ops_with_outcome / None CAS bypass / one-line cfg(test)
    write('crates/store/src/bad_rename.rs', 'pub fn bad() { let _ = fs::rename("a", "b"); }\n');
    write(
      'crates/store/src/bad_after_oneline_cfg.rs',
      '#[cfg(test)] mod tests {}\npub fn publish() { let _ = std::fs::rename("a", "b"); }\n'
    );
    write('crates/daemon/src/bad_rmw.rs', 'pub fn bad() { store.commit_ops_with_outcome(a, b, c); }\n');
    write('crates/daemon/src/bad_none_cas.rs', 'pub fn bad() { store.commit_ops_checked(a, b, c, None); }\n');
    write('crates/daemon/src/bad_empty_many.rs', 'pub fn bad() { store.commit_scoped_ops_checked_many(a, ops, &[]); }\n');
    write('crates/app/src/bad_app_outcome_empty.rs', 'pub fn bad() { store.commit_scoped_ops_checked_many_with_outcome(a, ops, &[]); }\n');
    write('crates/sync/src/bad_frontier.rs', 'pub fn bad(m: &M) { let _ = &m.covered_frontier; }\n');
    write('web-ui/src/h.ts', 'export function useH() { return null; }\n');
    write('docs/architecture.md', 'Broken link: `crates/core/src/nonexistent.rs`.\n');

    const bad = evaluateArchitecturePolicy(tmp, basePolicy);
    const need = [
      '[atomic_fs_rename]',
      'bad_after_oneline_cfg.rs',
      '[daemon_unchecked_commit_ops]',
      'bad_none_cas.rs',
      'bad_empty_many.rs',
      'bad_app_outcome_empty.rs',
      '[raw_covered_frontier_reads]',
      '[webui_guard]',
      '[arch_docs]',
    ];
    for (const tag of need) {
      if (!bad.some((v) => v.includes(tag))) {
        throw new Error(`self-test missed expected violation ${tag}; got: ${bad.join('; ')}`);
      }
    }
    console.log('ARCHITECTURE POLICY SELF-TEST PASSED (5 rules + cfg(test)/comment stripping verified).');
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

if (process.argv.includes('--self-test')) {
  runSelfTest();
} else {
  const policy = JSON.parse(fs.readFileSync(POLICY_PATH, 'utf8'));
  const violations = evaluateArchitecturePolicy(ROOT_DIR, policy);
  if (violations.length > 0) {
    console.error(`FAIL: Architecture policy violated (${violations.length} issue(s)):`);
    for (const v of violations) {
      console.error(`  - ${v}`);
    }
    process.exit(1);
  }
  console.log(
    `ARCHITECTURE POLICY PASSED (atomic_fs_rename=${Object.keys(policy.atomic_fs_rename.allowed_files).length} allowed, ` +
      `daemon_unchecked_commit_ops=${Object.keys(policy.daemon_unchecked_commit_ops.allowed_files).length} allowed, ` +
      `webui_hooks=${Object.keys(policy.webui_async_and_draft_guards.hooks).length} guarded, docs verified).`
  );
}
