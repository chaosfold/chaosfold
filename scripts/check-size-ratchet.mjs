#!/usr/bin/env node
// Unified structural size & modularity ratchet for Chaosfold.
// Enforces:
//   - Rust prod files (crates/<crate>/src, prod code before #[cfg(test)]): WARN > 600, FAIL > 1000 lines
//   - Web UI prod files (web-ui/src, excluding tests): FAIL > 600 physical lines
//   - Test files (Rust tests + *_tests.rs + Web UI *.test.*): WARN > 800 lines (advisory only, never blocks)
//   - Rust prod functions (--lib --bins --no-deps): <= 70 code lines via Clippy JSON
//   - TypeScript logic/hooks (.ts): <= 70 lines; React JSX (.tsx): <= 150 lines via TS Compiler API
//   - Zero Rust production `#[allow(...)]` / `#[expect(...)]` escapes (and `-D clippy::result_large_err`, `-D unused_imports`)
//   - Zero production `*ForTests` / `test_only` hooks
//   - Domain-named files (no `_partN`, `_group_NN`, `_pN`, `common`, `helpers`, `utils`, `misc`)
//   - Exhaustive `crates/core/src/redact_ops.rs` (zero `_ =>` and zero `..` field wildcards)
//   - Capability-gated `opendal::Operator` isolation (data_plane/, external_assets/cloud.rs, sync/opendal_remote/)
//
// Usage:
//   node scripts/check-size-ratchet.mjs                 # Verify against scripts/size-ratchet.json
//   node scripts/check-size-ratchet.mjs --init-baseline # Generate initial baseline ratchet
//   node scripts/check-size-ratchet.mjs --tighten       # Shrink ceilings after refactoring (never raises)
//   node scripts/check-size-ratchet.mjs --skip-clippy   # Fast file + TS AST check only (local dev)
import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { loadWorkspaceInventory } from './workspace-inventory.mjs';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const ROOT_DIR = path.resolve(__dirname, '..');
const RATCHET_PATH = path.join(ROOT_DIR, 'scripts', 'size-ratchet.json');
const CLIPPY_TOML_PATH = path.join(ROOT_DIR, 'clippy.toml');

const DEFAULT_LIMITS = {
  rust_prod_file_warn: 600,
  rust_prod_file_max: 1000,
  web_prod_file_max: 600,
  test_file_warn: 800,
  rust_fn: 70,
  ts_fn: 70,
  tsx_fn: 150,
};

const rawArgv = process.argv.slice(2);
const args = new Set(rawArgv);
const INIT_MODE = args.has('--init-baseline');
const TIGHTEN_MODE = args.has('--tighten');
const SKIP_CLIPPY = args.has('--skip-clippy');
let DUMP_CLIPPY_JSON = null;
for (let i = 0; i < rawArgv.length; i++) {
  if (rawArgv[i] === '--dump-clippy-json' && i + 1 < rawArgv.length) {
    DUMP_CLIPPY_JSON = path.resolve(ROOT_DIR, rawArgv[i + 1]);
  }
}

function loadRatchetConfig() {
  if (INIT_MODE && !fs.existsSync(RATCHET_PATH)) {
    return { baseline: null, limits: DEFAULT_LIMITS };
  }
  if (!fs.existsSync(RATCHET_PATH)) {
    console.error(`ERROR: Missing ${relPosix(RATCHET_PATH)}. Run with --init-baseline first.`);
    process.exit(1);
  }
  const baseline = JSON.parse(fs.readFileSync(RATCHET_PATH, 'utf8'));
  const limits = baseline?.limits;
  for (const key of Object.keys(DEFAULT_LIMITS)) {
    if (typeof limits?.[key] !== 'number' || limits[key] <= 0) {
      console.error(`ERROR: Invalid or missing limits.${key} in ${relPosix(RATCHET_PATH)}.`);
      process.exit(1);
    }
  }
  if (limits.rust_prod_file_warn > limits.rust_prod_file_max) {
    console.error(
      `ERROR: limits.rust_prod_file_warn (${limits.rust_prod_file_warn}) exceeds ` +
        `limits.rust_prod_file_max (${limits.rust_prod_file_max}) in ${relPosix(RATCHET_PATH)}.`
    );
    process.exit(1);
  }
  if (fs.existsSync(CLIPPY_TOML_PATH)) {
    const clippyToml = fs.readFileSync(CLIPPY_TOML_PATH, 'utf8');
    const m = clippyToml.match(/^\s*too-many-lines-threshold\s*=\s*(\d+)/m);
    if (!m || Number(m[1]) !== limits.rust_fn) {
      console.error(
        `ERROR: clippy.toml too-many-lines-threshold (${m ? m[1] : 'missing'}) does not match ` +
          `${relPosix(RATCHET_PATH)} limits.rust_fn (${limits.rust_fn}).`
      );
      process.exit(1);
    }
  }
  return { baseline, limits };
}

const { baseline, limits: LIMITS } = loadRatchetConfig();

function relPosix(absPath) {
  return path.relative(ROOT_DIR, absPath).split(path.sep).join('/');
}

function walkFiles(dir, predicate, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    if (ent.name === 'node_modules' || ent.name === 'dist' || ent.name === 'target' || ent.name === '.git') {
      continue;
    }
    const full = path.join(dir, ent.name);
    if (ent.isDirectory()) {
      walkFiles(full, predicate, out);
    } else if (ent.isFile() && predicate(full)) {
      out.push(full);
    }
  }
  return out;
}

function countLinesOfText(content) {
  if (content.length === 0) return 0;
  const lines = content.split(/\r?\n/);
  return content.endsWith('\n') ? lines.length - 1 : lines.length;
}

function countPhysicalLines(filePath) {
  return countLinesOfText(fs.readFileSync(filePath, 'utf8'));
}

function skipRustLineComment(src, i) {
  let j = i + 2;
  while (j < src.length && src[j] !== '\n') j++;
  return j;
}

function skipRustBlockComment(src, i) {
  let j = i + 2;
  let depth = 1;
  while (j < src.length && depth > 0) {
    if (src[j] === '/' && src[j + 1] === '*') {
      depth++;
      j += 2;
    } else if (src[j] === '*' && src[j + 1] === '/') {
      depth--;
      j += 2;
    } else {
      j++;
    }
  }
  return j;
}

function skipRustRawString(src, i) {
  let j = i;
  if (src[j] === 'b' || src[j] === 'c') j++;
  if (src[j] !== 'r') return i;
  j++;
  let hashes = 0;
  while (j < src.length && src[j] === '#') {
    hashes++;
    j++;
  }
  if (src[j] !== '"') return i;
  j++;
  const closer = '"' + '#'.repeat(hashes);
  const idx = src.indexOf(closer, j);
  return idx === -1 ? src.length : idx + closer.length;
}

function skipRustQuotedString(src, i) {
  let j = i;
  if ((src[j] === 'b' || src[j] === 'c') && src[j + 1] === '"') j++;
  if (src[j] !== '"') return i;
  j++;
  while (j < src.length) {
    if (src[j] === '\\') {
      j += 2;
    } else if (src[j] === '"') {
      return j + 1;
    } else {
      j++;
    }
  }
  return src.length;
}

function skipRustCharLiteral(src, i) {
  let j = i;
  if (src[j] === 'b' && src[j + 1] === "'") j++;
  if (src[j] !== "'") return i;
  if (src[j + 1] === '\\') {
    let k = j + 2;
    while (k < src.length && k < j + 16 && src[k] !== "'" && src[k] !== '\n') k++;
    return src[k] === "'" ? k + 1 : i;
  }
  if (j + 2 < src.length && src[j + 1] !== "'" && src[j + 1] !== '\n' && src[j + 2] === "'") {
    return j + 3;
  }
  return i;
}

function skipRustNonCode(src, i) {
  const ch = src[i];
  const next = src[i + 1];
  if (ch === '/' && next === '/') return skipRustLineComment(src, i);
  if (ch === '/' && next === '*') return skipRustBlockComment(src, i);
  if (ch === '"' || ((ch === 'b' || ch === 'c') && next === '"')) return skipRustQuotedString(src, i);
  if (
    (ch === 'r' && (next === '"' || next === '#')) ||
    ((ch === 'b' || ch === 'c') && next === 'r' && (src[i + 2] === '"' || src[i + 2] === '#'))
  ) {
    return skipRustRawString(src, i);
  }
  if (ch === "'" || (ch === 'b' && next === "'")) return skipRustCharLiteral(src, i);
  return i;
}

function skipBalancedBracket(src, i, openCh, closeCh) {
  if (src[i] !== openCh) return i;
  let j = i + 1;
  let depth = 1;
  while (j < src.length && depth > 0) {
    const skipped = skipRustNonCode(src, j);
    if (skipped > j) {
      j = skipped;
      continue;
    }
    if (src[j] === openCh) depth++;
    else if (src[j] === closeCh) depth--;
    j++;
  }
  return j;
}

function splitTopLevelCfgArgs(text) {
  const parts = [];
  let buf = '';
  let depth = 0;
  let inStr = false;
  let esc = false;
  for (const ch of text) {
    if (inStr) {
      buf += ch;
      if (esc) esc = false;
      else if (ch === '\\') esc = true;
      else if (ch === '"') inStr = false;
      continue;
    }
    if (ch === '"') {
      inStr = true;
      buf += ch;
    } else if (ch === '(') {
      depth++;
      buf += ch;
    } else if (ch === ')') {
      depth = Math.max(0, depth - 1);
      buf += ch;
    } else if (ch === ',' && depth === 0) {
      if (buf.trim()) parts.push(buf.trim());
      buf = '';
    } else {
      buf += ch;
    }
  }
  if (buf.trim()) parts.push(buf.trim());
  return parts;
}

function evalCfgTestExpr(expr) {
  const s = expr.trim();
  if (s === 'test') return true;
  const mAll = s.match(/^all\s*\(([\s\S]*)\)$/);
  if (mAll) return splitTopLevelCfgArgs(mAll[1]).some(evalCfgTestExpr);
  const mAny = s.match(/^any\s*\(([\s\S]*)\)$/);
  if (mAny) {
    const items = splitTopLevelCfgArgs(mAny[1]);
    return items.length > 0 && items.every(evalCfgTestExpr);
  }
  return false;
}

function isCfgTestAttrBody(body) {
  const m = body.match(/^\s*cfg\s*\(([\s\S]*)\)\s*$/);
  if (!m) return false;
  return evalCfgTestExpr(m[1]);
}

function skipRustCfgTestItemEnd(src, attrEnd) {
  let j = attrEnd;
  while (j < src.length) {
    while (j < src.length && /\s/.test(src[j])) j++;
    const skipped = skipRustNonCode(src, j);
    if (skipped > j) {
      j = skipped;
      continue;
    }
    if (src[j] === '#' && src[j + 1] === '[') {
      j = skipBalancedBracket(src, j + 1, '[', ']');
      continue;
    }
    break;
  }
  let parenDepth = 0;
  let bracketDepth = 0;
  let braceDepth = 0;
  while (j < src.length) {
    const skipped = skipRustNonCode(src, j);
    if (skipped > j) {
      j = skipped;
      continue;
    }
    const ch = src[j];
    if (ch === '(') parenDepth++;
    else if (ch === ')') parenDepth = Math.max(0, parenDepth - 1);
    else if (ch === '[') bracketDepth++;
    else if (ch === ']') bracketDepth = Math.max(0, bracketDepth - 1);
    else if (ch === '{') braceDepth++;
    else if (ch === '}') {
      braceDepth = Math.max(0, braceDepth - 1);
      if (braceDepth === 0 && parenDepth === 0 && bracketDepth === 0) {
        j++;
        if (src[j] === '\r' && src[j + 1] === '\n') j += 2;
        else if (src[j] === '\n') j++;
        return j;
      }
    } else if (ch === ';' && braceDepth === 0 && parenDepth === 0 && bracketDepth === 0) {
      j++;
      if (src[j] === '\r' && src[j + 1] === '\n') j += 2;
      else if (src[j] === '\n') j++;
      return j;
    }
    j++;
  }
  return src.length;
}

function rustProdRaw(raw) {
  let out = '';
  let i = 0;
  while (i < raw.length) {
    const skipped = skipRustNonCode(raw, i);
    if (skipped > i) {
      out += raw.slice(i, skipped);
      i = skipped;
      continue;
    }
    if (raw[i] === '#' && raw[i + 1] === '[') {
      const attrEnd = skipBalancedBracket(raw, i + 1, '[', ']');
      const body = raw.slice(i + 2, attrEnd - 1);
      if (isCfgTestAttrBody(body)) {
        i = skipRustCfgTestItemEnd(raw, attrEnd);
        continue;
      }
    }
    out += raw[i];
    i++;
  }
  return out;
}

function stripRustComments(src) {
  let out = '';
  let i = 0;
  while (i < src.length) {
    if (src[i] === '/' && src[i + 1] === '/') {
      i = skipRustLineComment(src, i);
      continue;
    }
    if (src[i] === '/' && src[i + 1] === '*') {
      i = skipRustBlockComment(src, i);
      continue;
    }
    const skipped = skipRustNonCode(src, i);
    if (skipped > i) {
      out += src.slice(i, skipped);
      i = skipped;
      continue;
    }
    out += src[i];
    i++;
  }
  return out;
}

function stripRustProdPart(raw) {
  return stripRustComments(rustProdRaw(raw));
}

function verifyRustCfgTestStripper() {
  const sampleMidFn = [
    'pub fn before() {}',
    '#[cfg(test)]',
    '#[allow(dead_code)]',
    'fn helper_for_tests() { let s = "}"; /* } */ }',
    '#[allow(clippy::too_many_lines)]',
    'pub fn after_for_tests() { let _ = zstd::decode_all(&[][..]); }',
  ].join('\n');
  const prodMidFn = stripRustProdPart(sampleMidFn);
  if (
    !prodMidFn.includes('after_for_tests') ||
    !prodMidFn.includes('#[allow(clippy::too_many_lines)]') ||
    !prodMidFn.includes('zstd::decode_all') ||
    prodMidFn.includes('helper_for_tests') ||
    prodMidFn.includes('dead_code')
  ) {
    throw new Error('Self-test failed: mid-file #[cfg(test)] fn stripped production code or missed test fn');
  }
  const sampleModDecl = [
    '#[cfg(test)]',
    'mod tests;',
    'pub fn prod_after_mod() { let s = "#[cfg(test)]"; let _ = s; }',
    '#[cfg(not(test))]',
    'pub fn prod_not_test() {}',
  ].join('\n');
  const prodModDecl = stripRustProdPart(sampleModDecl);
  if (!prodModDecl.includes('prod_after_mod') || !prodModDecl.includes('prod_not_test') || prodModDecl.includes('mod tests;')) {
    throw new Error('Self-test failed: #[cfg(test)] mod decl or #[cfg(not(test))] mishandled');
  }
  const sampleInlineMod = [
    'pub fn live() {}',
    '#[cfg(test)]',
    'mod tests {',
    '  #[allow(dead_code)]',
    '  fn make_for_tests() { let a = r#"}"#; }',
    '}',
  ].join('\n');
  const prodInline = stripRustProdPart(sampleInlineMod);
  if (!prodInline.includes('pub fn live()') || prodInline.includes('dead_code') || prodInline.includes('make_for_tests')) {
    throw new Error('Self-test failed: trailing #[cfg(test)] mod tests block not stripped cleanly');
  }
  const sampleAnyProd = [
    '#[cfg(any(target_os = "macos", test))]',
    'pub fn macos_prod() {}',
    '#[cfg(all(any(unix, test, windows)))]',
    'pub fn nested_prod() {}',
    '#[cfg(all(unix, test))]',
    'fn pure_test_helper() {}',
  ].join('\n');
  const prodAny = stripRustProdPart(sampleAnyProd);
  if (!prodAny.includes('macos_prod') || !prodAny.includes('nested_prod') || prodAny.includes('pure_test_helper')) {
    throw new Error('Self-test failed: cfg(any(macos, test)) or cfg(all(any(...))) stripped as test-only');
  }
}

verifyRustCfgTestStripper();

function stripTsComments(raw) {
  return raw.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(?<!:)\/\/.*$/gm, '');
}

function isRustProdFile(relPath) {
  return !relPath.endsWith('_tests.rs') && !relPath.endsWith('/tests.rs') && !relPath.includes('/tests/');
}

function collectFileViolations(inventory) {
  const rustSrc = [];
  const rustTests = [];
  const seenSrc = new Set();
  for (const pkg of inventory.packages) {
    for (const rootRel of pkg.prod_source_roots || (pkg.src_rel ? [pkg.src_rel] : [])) {
      for (const f of walkFiles(path.join(ROOT_DIR, rootRel), (p) => p.endsWith('.rs'))) {
        if (!seenSrc.has(f)) {
          seenSrc.add(f);
          rustSrc.push(f);
        }
      }
    }
    const testsDir = path.join(ROOT_DIR, pkg.dir_rel, 'tests');
    if (fs.existsSync(testsDir)) {
      walkFiles(testsDir, (p) => p.endsWith('.rs'), rustTests);
    }
  }
  rustSrc.sort();
  rustTests.sort();
  const webFiles = walkFiles(path.join(ROOT_DIR, 'web-ui', 'src'), (p) => /\.(ts|tsx)$/.test(p));

  const violations = {};
  const warnings = [];
  const allowEscapes = {};

  for (const p of rustSrc) {
    const r = relPosix(p);
    const raw = fs.readFileSync(p, 'utf8');
    if (isRustProdFile(r)) {
      const prodLines = countLinesOfText(rustProdRaw(raw));
      if (prodLines > LIMITS.rust_prod_file_max) {
        violations[r] = prodLines;
      } else if (prodLines > LIMITS.rust_prod_file_warn) {
        warnings.push(
          `[rust_prod_warn] ${r} (${prodLines} > ${LIMITS.rust_prod_file_warn}; hard limit ${LIMITS.rust_prod_file_max})`
        );
      }
      const prodCode = stripRustProdPart(raw);
      const escapeCount = (prodCode.match(/#!?\s*\[\s*(?:allow|expect)\s*\([^)]*\)/g) || []).length;
      if (escapeCount > 0) allowEscapes[r] = escapeCount;
    } else {
      const lines = countLinesOfText(raw);
      if (lines > LIMITS.test_file_warn) {
        warnings.push(`[test_file_warn] ${r} (${lines} > ${LIMITS.test_file_warn}; advisory only)`);
      }
    }
  }
  for (const p of rustTests) {
    const r = relPosix(p);
    const lines = countPhysicalLines(p);
    if (lines > LIMITS.test_file_warn) {
      warnings.push(`[test_file_warn] ${r} (${lines} > ${LIMITS.test_file_warn}; advisory only)`);
    }
  }
  for (const p of webFiles) {
    const r = relPosix(p);
    const isTest = /\.test\.(ts|tsx)$/.test(r) || r.startsWith('web-ui/src/test/');
    const lines = countPhysicalLines(p);
    if (isTest) {
      if (lines > LIMITS.test_file_warn) {
        warnings.push(`[test_file_warn] ${r} (${lines} > ${LIMITS.test_file_warn}; advisory only)`);
      }
    } else if (lines > LIMITS.web_prod_file_max) {
      violations[r] = lines;
    }
  }
  warnings.sort();
  return {
    violations,
    warnings,
    allowEscapes,
    rustSrc,
    rustTests,
    webFiles,
    webProdFiles: webFiles.filter((p) => {
      const r = relPosix(p);
      return !/\.test\.(ts|tsx)$/.test(r) && !r.startsWith('web-ui/src/test/');
    }),
  };
}

function checkCrateLayering(inventory, errors) {
  const contractPath = path.join(ROOT_DIR, 'architecture', 'contract.json');
  const contract = JSON.parse(fs.readFileSync(contractPath, 'utf8'));
  const workspaceNames = new Set(inventory.packages.map((p) => p.name));
  const targetAllowed = contract.crate_edges?.target_allowed || {};
  const tempEdges = contract.crate_edges?.temporary_edges || [];

  for (const unlisted of inventory.unlisted_manifests || []) {
    errors.push(`[crate_layering] Unlisted first-party manifest excluded from Cargo workspace: ${unlisted}`);
  }
  for (const pkg of inventory.packages) {
    const allowedSpec = targetAllowed[pkg.name];
    if (!allowedSpec) {
      errors.push(`[crate_layering] Unclassified crate '${pkg.name}' in ${pkg.manifest_rel}`);
      continue;
    }
    for (const dep of pkg.dependencies) {
      if (!workspaceNames.has(dep.name)) continue;
      const depKind = dep.kind === 'dev' ? 'dev' : dep.kind === 'build' ? 'build' : 'normal';
      const allowedList = allowedSpec[depKind] || [];
      if (allowedList.includes(dep.name)) continue;
      const isTemp = tempEdges.some(
        (t) => t.from === pkg.name && t.to === dep.name && (t.kind || 'normal') === depKind
      );
      if (!isTemp) {
        errors.push(
          `[crate_layering] Forbidden ${depKind} dependency ${pkg.name} -> ${dep.name} in ${pkg.manifest_rel}`
        );
      }
    }
  }
}

function checkBoundedDecompression(rustSrc, errors) {
  for (const absPath of rustSrc) {
    const r = relPosix(absPath);
    if (!isRustProdFile(r) || r === 'crates/core/src/limits.rs') continue;
    const prodCode = stripRustProdPart(fs.readFileSync(absPath, 'utf8'));
    if (/\bzstd::(?:stream::)?decode_all\s*\(/.test(prodCode)) {
      errors.push(
        `[bounded_codec] Unbounded zstd::decode_all in ${r} — use kernel_core::limits::zstd_decode_bounded`
      );
    }
    if (/\bzstd::(?:stream::)?encode_all\s*\(/.test(prodCode)) {
      errors.push(
        `[bounded_codec] Unbounded zstd::encode_all in ${r} — use kernel_core::limits::zstd_encode_bounded`
      );
    }
  }
}

const FORBIDDEN_FILE_PATTERNS = [
  { re: /(?:_part\d+|_group_\d+|_p\d+)\.(?:rs|tsx?)$/i, label: 'mechanical slice suffix (_partN / _group_NN / _pN)' },
  { re: /^(?:common|helpers?|utils?|misc)\.(?:rs|tsx?)$/i, label: 'generic module basename (common/helpers/utils/misc)' },
  { re: /(?:_helpers?|_utils?|Helpers?|Utils?)\.(?:rs|tsx?)$/i, label: 'generic helpers/utils suffix' },
];

function checkModuleNaming(allFiles, errors) {
  for (const absPath of allFiles) {
    const r = relPosix(absPath);
    const base = path.basename(r);
    for (const rule of FORBIDDEN_FILE_PATTERNS) {
      if (rule.re.test(base)) {
        errors.push(`[module_naming] Forbidden ${rule.label} in ${r} — name by concrete domain responsibility`);
        break;
      }
    }
  }
}

const TEST_ONLY_HOOK_RE = /\b[A-Za-z0-9_]*(?:ForTests?|TestOnly|for_tests?|test_only)\b/;

function checkTestOnlyHooks(rustSrc, webProdFiles, errors) {
  for (const absPath of rustSrc) {
    const r = relPosix(absPath);
    if (!isRustProdFile(r)) continue;
    const prodCode = stripRustProdPart(fs.readFileSync(absPath, 'utf8'));
    const m = prodCode.match(TEST_ONLY_HOOK_RE);
    if (m) {
      errors.push(`[test_only_hook] Forbidden test-only symbol '${m[0]}' in Rust production file ${r}`);
    }
  }
  for (const absPath of webProdFiles) {
    const r = relPosix(absPath);
    const prodCode = stripTsComments(fs.readFileSync(absPath, 'utf8'));
    const m = prodCode.match(TEST_ONLY_HOOK_RE);
    if (m) {
      errors.push(`[test_only_hook] Forbidden test-only symbol '${m[0]}' in Web UI production file ${r}`);
    }
  }
}

function checkExhaustiveRedactOps(errors) {
  const rel = 'crates/core/src/redact_ops.rs';
  const absPath = path.join(ROOT_DIR, rel);
  if (!fs.existsSync(absPath)) {
    errors.push(`[redact_ops] Missing exhaustive SecretGuard choke-point ${rel}`);
    return;
  }
  const prodCode = stripRustProdPart(fs.readFileSync(absPath, 'utf8'));
  if (/\b_\s*=>/.test(prodCode)) {
    errors.push(`[redact_ops] Forbidden catch-all '_ =>' wildcard in ${rel} — classify every OpPayload variant explicitly`);
  }
  if (/\{\s*\.\.\s*\}|,\s*\.\.\s*\}|\(\s*\.\.\s*\)|,\s*\.\.\s*\)/.test(prodCode)) {
    errors.push(`[redact_ops] Forbidden '..' field/tuple wildcard in ${rel} — classify every OpPayload field explicitly`);
  }
}

function isAllowedRawOperatorFile(relPath) {
  return relPath.startsWith('crates/remote/src/');
}

function checkCapabilityGatedOperator(rustSrc, errors) {
  for (const absPath of rustSrc) {
    const r = relPosix(absPath);
    if (!isRustProdFile(r) || isAllowedRawOperatorFile(r)) continue;
    const prodCode = stripRustProdPart(fs.readFileSync(absPath, 'utf8'));
    if (
      /\bopendal\s*::\s*Operator\b/.test(prodCode) ||
      /use\s+opendal\s*::[^;]*\bOperator\b/.test(prodCode) ||
      /\bbuild_hardened_fs_operator\b/.test(prodCode)
    ) {
      errors.push(
        `[capability_operator] Raw opendal::Operator referenced outside capability-gated modules in ${r} — use ReadDataPlane / TableUploadDataPlane / ReadOnlyCloudAsset`
      );
    }
  }
}

function collectRustFunctionViolations() {
  if (SKIP_CLIPPY) {
    return null;
  }
  const env = { ...process.env, KERNEL_REQUIRE_EMBEDDED_UI: '1', CLIPPY_CONF_DIR: ROOT_DIR };
  const lintFlag = INIT_MODE ? '-W' : '-D';
  let stdout = '';
  let clippyFailed = false;
  let clippyStderr = '';
  try {
    stdout = execFileSync(
      'cargo',
      [
        'clippy',
        '--workspace',
        '--lib',
        '--bins',
        '--no-deps',
        '--message-format=json',
        '--',
        lintFlag,
        'clippy::too_many_lines',
        '-D',
        'clippy::cognitive_complexity',
        '-D',
        'clippy::too_many_arguments',
        '-D',
        'clippy::result_large_err',
        '-D',
        'unused_imports',
        '-D',
        'unused_must_use',
        '--force-warn',
        'clippy::disallowed_methods',
        '--force-warn',
        'clippy::disallowed_types',
      ],
      { cwd: ROOT_DIR, env, encoding: 'utf8', maxBuffer: 128 * 1024 * 1024 }
    );
  } catch (err) {
    clippyFailed = true;
    stdout = String(err?.stdout || '');
    clippyStderr = String(err?.stderr || err?.message || '');
  }

  if (DUMP_CLIPPY_JSON) {
    fs.mkdirSync(path.dirname(DUMP_CLIPPY_JSON), { recursive: true });
    fs.writeFileSync(DUMP_CLIPPY_JSON, stdout, 'utf8');
  }

  const rawItems = [];
  const qualityViolations = [];
  const otherCompileErrors = [];
  let nonJsonLines = 0;
  let malformedJsonLines = 0;
  const buildFinishedEvents = [];

  for (const rawLine of stdout.split('\n')) {
    const line = rawLine.trim();
    if (!line) continue;
    if (!line.startsWith('{')) {
      nonJsonLines++;
      continue;
    }
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      malformedJsonLines++;
      continue;
    }
    if (msg.reason === 'build-finished') {
      buildFinishedEvents.push(msg);
      continue;
    }
    if (msg.reason !== 'compiler-message') continue;
    const code = msg.message?.code?.code;
    if (
      code === 'clippy::cognitive_complexity' ||
      code === 'clippy::too_many_arguments' ||
      code === 'clippy::result_large_err' ||
      code === 'unused_imports' ||
      code === 'unused_must_use'
    ) {
      const primary = (msg.message.spans || []).find((s) => s.is_primary) || msg.message.spans?.[0];
      const loc = primary?.file_name ? `${primary.file_name.replace(/\\/g, '/')}:${primary.line_start}` : 'unknown';
      qualityViolations.push(`[${code}] ${loc}: ${msg.message.message}`);
      continue;
    }
    if (code === 'clippy::too_many_lines') {
      const m = String(msg.message.message || '').match(/\((\d+)\/(\d+)\)/);
      if (!m) {
        throw new Error(`Malformed clippy::too_many_lines diagnostic: ${msg.message.message}`);
      }
      const actualLines = Number(m[1]);
      const primary = (msg.message.spans || []).find((s) => s.is_primary) || msg.message.spans?.[0];
      if (!primary || !primary.file_name) {
        throw new Error(`Missing span in clippy::too_many_lines diagnostic: ${msg.message.message}`);
      }
      const rel = primary.file_name.replace(/\\/g, '/');
      const fnText = (primary.text || []).map((t) => t.text).join(' ');
      const fnMatch = fnText.match(/\bfn\s+([a-zA-Z0-9_]+)/);
      const fnName = fnMatch ? fnMatch[1] : `line_${primary.line_start}`;
      rawItems.push({ rel, fnName, lineStart: primary.line_start, actualLines });
      continue;
    }
    if (msg.message?.level === 'error') {
      const primary = (msg.message.spans || []).find((s) => s.is_primary) || msg.message.spans?.[0];
      const loc = primary?.file_name ? `${primary.file_name.replace(/\\/g, '/')}:${primary.line_start}` : 'workspace';
      otherCompileErrors.push(`[${code || 'compile'}] ${loc}: ${msg.message.message}`);
    }
  }
  if (nonJsonLines > 0 || malformedJsonLines > 0) {
    throw new Error(
      `cargo clippy emitted corrupted stream (non_json=${nonJsonLines}, malformed_json=${malformedJsonLines}) — fail-closed.`
    );
  }
  if (qualityViolations.length > 0) {
    throw new Error(
      `Clippy complexity/signature guard violated (${qualityViolations.length} issue(s)):\n  - ${qualityViolations.join('\n  - ')}`
    );
  }
  if (otherCompileErrors.length > 0) {
    throw new Error(
      `cargo clippy reported compilation/lint error(s) (${otherCompileErrors.length}):\n  - ${otherCompileErrors.join('\n  - ')}`
    );
  }
  if (buildFinishedEvents.length !== 1) {
    throw new Error(
      `cargo clippy stream incomplete or duplicated build-finished events (${JSON.stringify(buildFinishedEvents)}):\n${clippyStderr}`
    );
  }
  const buildFinished = buildFinishedEvents[0];
  if (clippyFailed && (buildFinished.success !== false || rawItems.length === 0)) {
    throw new Error(`cargo clippy failed:\n${clippyStderr}`);
  }

  // Disambiguate duplicate fn names in the same file (e.g., impl methods) deterministically by source order
  rawItems.sort((a, b) => a.rel.localeCompare(b.rel) || a.lineStart - b.lineStart);
  const nameTotals = new Map();
  for (const item of rawItems) {
    const base = `${item.rel}::${item.fnName}`;
    nameTotals.set(base, (nameTotals.get(base) || 0) + 1);
  }
  const seenIdx = new Map();
  const violations = {};
  for (const item of rawItems) {
    const base = `${item.rel}::${item.fnName}`;
    let key = base;
    if (nameTotals.get(base) > 1) {
      const idx = (seenIdx.get(base) || 0) + 1;
      seenIdx.set(base, idx);
      key = `${base}#${idx}`;
    }
    violations[key] = item.actualLines;
  }
  return violations;
}

function collectTsFunctionViolations(webProdFiles) {
  const req = createRequire(import.meta.url);
  const ts = req(path.join(ROOT_DIR, 'web-ui', 'node_modules', 'typescript'));

  const violations = {};
  const anyAssertions = [];
  for (const absPath of webProdFiles.sort()) {
    const rel = relPosix(absPath);
    const isTsx = rel.endsWith('.tsx');
    const limit = isTsx ? LIMITS.tsx_fn : LIMITS.ts_fn;
    const srcText = fs.readFileSync(absPath, 'utf8');
    const sf = ts.createSourceFile(
      absPath,
      srcText,
      ts.ScriptTarget.Latest,
      true,
      isTsx ? ts.ScriptKind.TSX : ts.ScriptKind.TS
    );

    const found = [];
    const describeNode = (node, enclosing) => {
      if (node.name && ts.isIdentifier(node.name)) return node.name.text;
      if (node.parent && ts.isVariableDeclaration(node.parent) && ts.isIdentifier(node.parent.name)) {
        return node.parent.name.text;
      }
      if (node.parent && ts.isPropertyAssignment(node.parent) && ts.isIdentifier(node.parent.name)) {
        return node.parent.name.text;
      }
      return enclosing ? `${enclosing}.<anon>` : '<anon>';
    };

    const visit = (node, enclosing) => {
      let nextEnclosing = enclosing;
      if (
        (ts.isAsExpression(node) || ts.isTypeAssertionExpression(node)) &&
        node.type?.kind === ts.SyntaxKind.AnyKeyword
      ) {
        const line = sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1;
        anyAssertions.push(`${rel}:${line}`);
      }
      const isFnLike =
        ts.isFunctionDeclaration(node) ||
        ts.isMethodDeclaration(node) ||
        ts.isArrowFunction(node) ||
        ts.isFunctionExpression(node);
      if (isFnLike && node.body) {
        const name = describeNode(node, enclosing);
        nextEnclosing = name;
        const startLine = sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1;
        const endLine = sf.getLineAndCharacterOfPosition(node.getEnd()).line + 1;
        const spanLines = endLine - startLine + 1;
        if (spanLines > limit) {
          found.push({ name, startLine, spanLines });
        }
      }
      ts.forEachChild(node, (child) => visit(child, nextEnclosing));
    };
    visit(sf, '');

    found.sort((a, b) => a.startLine - b.startLine);
    const counts = new Map();
    for (const f of found) counts.set(f.name, (counts.get(f.name) || 0) + 1);
    const seen = new Map();
    for (const f of found) {
      let key = `${rel}::${f.name}`;
      if (counts.get(f.name) > 1) {
        const idx = (seen.get(f.name) || 0) + 1;
        seen.set(f.name, idx);
        key = `${key}#${idx}`;
      }
      violations[key] = f.spanLines;
    }
  }
  return { violations, anyAssertions };
}

function sortObj(obj) {
  const out = {};
  for (const k of Object.keys(obj).sort()) {
    out[k] = obj[k];
  }
  return out;
}

const workspaceInventory = loadWorkspaceInventory(ROOT_DIR);
const {
  violations: curFiles,
  warnings: advisoryWarnings,
  allowEscapes: curEscapes,
  rustSrc,
  rustTests,
  webFiles,
  webProdFiles,
} = collectFileViolations(workspaceInventory);
const curRustFns = collectRustFunctionViolations();
const { violations: curTsFns, anyAssertions: curAnyAssertions } = collectTsFunctionViolations(webProdFiles);

if (INIT_MODE) {
  if (SKIP_CLIPPY) {
    console.error('ERROR: --init-baseline cannot be combined with --skip-clippy');
    process.exit(1);
  }
  const payload = {
    schema_version: 2,
    limits: LIMITS,
    declarative_allowlist: {
      files: {},
      rust_functions: {},
      ts_functions: {},
    },
    ratchet: {
      files: sortObj(curFiles),
      rust_functions: sortObj(curRustFns),
      ts_functions: sortObj(curTsFns),
      allow_escapes: sortObj(curEscapes),
    },
  };
  fs.writeFileSync(RATCHET_PATH, JSON.stringify(payload, null, 2) + '\n', 'utf8');
  console.log(
    `Initialized ${relPosix(RATCHET_PATH)}: files=${Object.keys(curFiles).length}, ` +
      `rust_fns=${Object.keys(curRustFns).length}, ts_fns=${Object.keys(curTsFns).length}, ` +
      `allow_escapes=${Object.keys(curEscapes).length}`
  );
  process.exit(0);
}

const allow = baseline.declarative_allowlist || { files: {}, rust_functions: {}, ts_functions: {} };
const ratchet = baseline.ratchet || { files: {}, rust_functions: {}, ts_functions: {}, allow_escapes: {} };

function checkBucket(label, currentMap, ratchetMap, allowMap, errors, tightenedMap) {
  for (const [key, val] of Object.entries(currentMap)) {
    const allowEntry = allowMap?.[key];
    const allowedMax = typeof allowEntry === 'number' ? allowEntry : allowEntry?.max_lines;
    if (typeof allowedMax === 'number') {
      if (val > allowedMax) {
        errors.push(`[${label}] ${key}: ${val} exceeds declarative_allowlist ceiling ${allowedMax}`);
      }
      continue;
    }
    const ceiling = ratchetMap[key];
    if (ceiling === undefined) {
      errors.push(`[${label}] NEW violation ${key} (${val}) — decompose instead of growing debt`);
    } else if (val > ceiling) {
      errors.push(`[${label}] GREW ${key}: ${val} > ratchet ceiling ${ceiling}`);
    } else if (tightenedMap) {
      tightenedMap[key] = Math.min(ceiling, val);
    }
  }
}

const errors = [];
const nextRatchet = TIGHTEN_MODE
  ? {
      files: {},
      rust_functions: SKIP_CLIPPY ? ratchet.rust_functions : {},
      ts_functions: {},
      allow_escapes: {},
    }
  : null;

checkBucket('file', curFiles, ratchet.files || {}, allow.files || {}, errors, nextRatchet?.files);
checkBucket('ts_fn', curTsFns, ratchet.ts_functions || {}, allow.ts_functions || {}, errors, nextRatchet?.ts_functions);
checkBucket('allow_escape', curEscapes, ratchet.allow_escapes || {}, {}, errors, nextRatchet?.allow_escapes);
if (curRustFns !== null) {
  checkBucket(
    'rust_fn',
    curRustFns,
    ratchet.rust_functions || {},
    allow.rust_functions || {},
    errors,
    nextRatchet?.rust_functions
  );
}
checkCrateLayering(workspaceInventory, errors);
checkBoundedDecompression(rustSrc, errors);
checkModuleNaming([...rustSrc, ...rustTests, ...webFiles], errors);
checkTestOnlyHooks(rustSrc, webProdFiles, errors);
checkExhaustiveRedactOps(errors);
checkCapabilityGatedOperator(rustSrc, errors);
for (const loc of curAnyAssertions) {
  errors.push(`[ts_as_any] Forbidden \`as any\` type assertion in production code at ${loc}`);
}

if (errors.length > 0) {
  console.error(`FAIL: Structural size ratchet violated (${errors.length} issue(s)):`);
  for (const e of errors.slice(0, 40)) {
    console.error(`  - ${e}`);
  }
  if (errors.length > 40) {
    console.error(`  ... (${errors.length - 40} more)`);
  }
  process.exit(1);
}

if (TIGHTEN_MODE) {
  baseline.ratchet = {
    files: sortObj(nextRatchet.files),
    rust_functions: sortObj(nextRatchet.rust_functions),
    ts_functions: sortObj(nextRatchet.ts_functions),
    allow_escapes: sortObj(nextRatchet.allow_escapes),
  };
  fs.writeFileSync(RATCHET_PATH, JSON.stringify(baseline, null, 2) + '\n', 'utf8');
  console.log(
    `Tightened ${relPosix(RATCHET_PATH)}: files=${Object.keys(baseline.ratchet.files).length}, ` +
      `rust_fns=${Object.keys(baseline.ratchet.rust_functions).length}, ` +
      `ts_fns=${Object.keys(baseline.ratchet.ts_functions).length}, ` +
      `allow_escapes=${Object.keys(baseline.ratchet.allow_escapes).length}`
  );
  process.exit(0);
}

if (advisoryWarnings.length > 0) {
  console.log(
    `ADVISORY: ${advisoryWarnings.length} file(s) above soft size threshold (non-blocking; check domain cohesion before splitting):`
  );
  for (const w of advisoryWarnings.slice(0, 20)) {
    console.log(`  - ${w}`);
  }
  if (advisoryWarnings.length > 20) {
    console.log(`  ... (${advisoryWarnings.length - 20} more)`);
  }
}

const rustSummary = curRustFns === null ? 'skipped' : `${Object.keys(curRustFns).length}`;
console.log(
  `SIZE RATCHET PASSED (grandfathered debt: files=${Object.keys(curFiles).length}, ` +
    `rust_fns=${rustSummary}, ts_fns=${Object.keys(curTsFns).length}, ` +
    `allow_escapes=${Object.keys(curEscapes).length}, advisory_warnings=${advisoryWarnings.length}).`
);
