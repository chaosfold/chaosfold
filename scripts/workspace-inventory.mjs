#!/usr/bin/env node
/**
 * Single authoritative Cargo workspace package & target inventory for Chaosfold.
 *
 * Backed directly by `cargo metadata --format-version 1 --no-deps` so every governance
 * script (coverage, size ratchet, arch-guard, incremental tests, CI LLVM export)
 * shares one normalized source of truth with zero hardcoded `crates/` assumptions.
 */
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
export const DEFAULT_ROOT_DIR = path.resolve(__dirname, '..');

const PROD_TARGET_KINDS = new Set([
  'lib',
  'rlib',
  'cdylib',
  'dylib',
  'staticlib',
  'proc-macro',
  'bin',
]);

export function toPosix(p) {
  return p.split(path.sep).join('/');
}

function relPosix(rootDir, absPath) {
  return toPosix(path.relative(rootDir, absPath));
}

function classifyPackageKind(dirRel) {
  if (dirRel.startsWith('crates/')) return 'prod';
  if (dirRel.startsWith('tools/')) return 'tooling';
  return 'other';
}

function deriveCoverageKey(pkgName, dirRel) {
  const parts = dirRel.split('/');
  if (parts.length === 2 && parts[0] === 'crates' && parts[1]) {
    return parts[1];
  }
  return pkgName;
}

function normalizeDepKind(rawKind) {
  if (rawKind === 'dev') return 'dev';
  if (rawKind === 'build') return 'build';
  return 'normal';
}

function findUnlistedFirstPartyManifests(rootDir, workspaceManifestSet) {
  const unlisted = [];
  for (const top of ['crates', 'tools']) {
    const base = path.join(rootDir, top);
    if (!fs.existsSync(base)) continue;
    for (const ent of fs.readdirSync(base, { withFileTypes: true })) {
      if (!ent.isDirectory()) continue;
      const manifestAbs = path.join(base, ent.name, 'Cargo.toml');
      if (!fs.existsSync(manifestAbs)) continue;
      const rel = relPosix(rootDir, manifestAbs);
      if (!workspaceManifestSet.has(rel)) {
        unlisted.push(rel);
      }
    }
  }
  return unlisted.sort();
}

export function loadWorkspaceInventory(rootDir = DEFAULT_ROOT_DIR, options = {}) {
  const { locked = true, includeResolve = false } = options;
  const args = ['metadata', '--format-version', '1'];
  if (!includeResolve) args.push('--no-deps');
  if (locked) args.push('--locked');

  const raw = execFileSync('cargo', args, {
    cwd: rootDir,
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
  });
  const meta = JSON.parse(raw);
  const memberIds = new Set(meta.workspace_members || []);
  const wsPackages = (meta.packages || []).filter((pkg) => memberIds.has(pkg.id));

  const seenCoverageKeys = new Map();
  const workspaceManifestSet = new Set();
  const packages = wsPackages
    .map((pkg) => {
      const manifestRel = relPosix(rootDir, pkg.manifest_path);
      workspaceManifestSet.add(manifestRel);
      const dirRel = relPosix(rootDir, path.dirname(pkg.manifest_path));
      const srcAbs = path.join(path.dirname(pkg.manifest_path), 'src');
      const srcRel = fs.existsSync(srcAbs) ? relPosix(rootDir, srcAbs) : null;
      const kind = classifyPackageKind(dirRel);
      const coverageKey = deriveCoverageKey(pkg.name, dirRel);

      if (seenCoverageKeys.has(coverageKey)) {
        throw new Error(
          `Duplicate coverage_key '${coverageKey}' for packages '${seenCoverageKeys.get(coverageKey)}' and '${pkg.name}'`
        );
      }
      seenCoverageKeys.set(coverageKey, pkg.name);

      const targets = (pkg.targets || [])
        .map((t) => ({
          name: t.name,
          kind: [...(t.kind || [])].sort(),
          src_rel: relPosix(rootDir, t.src_path),
        }))
        .sort((a, b) => a.src_rel.localeCompare(b.src_rel) || a.name.localeCompare(b.name));

      // Include both `src/` and any nonstandard prod target root (e.g. `[[bin]] path = "bin/extra.rs"`).
      const prodRoots = new Set();
      if (srcRel) prodRoots.add(srcRel);
      for (const t of targets) {
        if (t.kind.some((k) => PROD_TARGET_KINDS.has(k))) {
          const tDir = toPosix(path.dirname(t.src_rel));
          if (!srcRel || (tDir !== srcRel && !tDir.startsWith(`${srcRel}/`))) {
            prodRoots.add(tDir);
          }
        }
      }

      const dependencies = (pkg.dependencies || [])
        .map((d) => ({
          name: d.name,
          rename: d.rename || null,
          kind: normalizeDepKind(d.kind),
          optional: Boolean(d.optional),
          target: d.target || null,
          path: d.path ? relPosix(rootDir, d.path) : null,
        }))
        .sort(
          (a, b) =>
            a.kind.localeCompare(b.kind) ||
            a.name.localeCompare(b.name) ||
            String(a.rename || '').localeCompare(String(b.rename || '')) ||
            String(a.target || '').localeCompare(String(b.target || ''))
        );

      return {
        id: pkg.id,
        name: pkg.name,
        manifest_rel: manifestRel,
        dir_rel: dirRel,
        src_rel: srcRel,
        prod_source_roots: [...prodRoots].sort(),
        kind,
        coverage_key: coverageKey,
        targets,
        dependencies,
      };
    })
    .sort((a, b) => a.dir_rel.localeCompare(b.dir_rel) || a.name.localeCompare(b.name));

  const unlistedManifests = findUnlistedFirstPartyManifests(rootDir, workspaceManifestSet);

  return {
    schema_version: 2,
    packages,
    unlisted_manifests: unlistedManifests,
    resolve: includeResolve ? meta.resolve || null : null,
  };
}

export function validateBehavioralMatchPath(rawPath, rootDir = null) {
  if (typeof rawPath !== 'string') {
    return { ok: false, error: 'match_path must be a non-empty string' };
  }
  const s = rawPath.trim();
  if (!s || s !== rawPath) {
    return { ok: false, error: `match_path '${rawPath}' must not be empty or have surrounding whitespace` };
  }
  if (s.includes('\\') || s.startsWith('/') || s.includes('//')) {
    return { ok: false, error: `match_path '${s}' must be a canonical repo-relative POSIX path without leading '/' or '//'` };
  }
  const isDir = s.endsWith('/');
  const core = isDir ? s.slice(0, -1) : s;
  if (!core) {
    return { ok: false, error: `match_path '${s}' must target a specific file or subdirectory` };
  }
  const segs = core.split('/');
  if (segs.some((seg) => !seg || seg === '.' || seg === '..')) {
    return { ok: false, error: `match_path '${s}' must not contain empty, '.', or '..' path segments` };
  }
  if (rootDir) {
    const absRoot = path.resolve(rootDir);
    const abs = path.resolve(absRoot, core);
    const relCheck = path.relative(absRoot, abs);
    if (!relCheck || relCheck.startsWith('..') || path.isAbsolute(relCheck)) {
      return { ok: false, error: `match_path '${s}' escapes repository root` };
    }
    if (!fs.existsSync(abs)) {
      return { ok: false, error: `match_path '${s}' matches 0 files on disk` };
    }
    const st = fs.statSync(abs);
    if (isDir) {
      if (!st.isDirectory() || fs.readdirSync(abs).length === 0) {
        return { ok: false, error: `match_path '${s}' must reference a non-empty directory` };
      }
    } else if (!st.isFile()) {
      return {
        ok: false,
        error: `match_path '${s}' is a directory; append a single trailing '/' to match descendant files`,
      };
    }
  }
  return { ok: true, normalized: s, isDir };
}

export function matchBehavioralBindingPath(relFile, matchPath) {
  const normFile = toPosix(String(relFile || '').trim()).replace(/^\.\//, '');
  const normPat = toPosix(String(matchPath || '').trim()).replace(/^\.\//, '');
  if (!normFile || !normPat) return false;
  if (normPat.endsWith('/')) {
    return normFile.startsWith(normPat) || normFile === normPat.slice(0, -1);
  }
  return normFile === normPat;
}

export function resolveBehavioralBindings(contract, changedFiles) {
  const bindings = Array.isArray(contract?.behavioral_test_bindings)
    ? contract.behavioral_test_bindings
    : [];
  const matchedIds = new Set();
  const packages = new Set();
  const filterKeySeen = new Set();
  const testFilters = [];

  for (const rawFile of changedFiles || []) {
    const rel = toPosix(String(rawFile || '').trim()).replace(/^\.\//, '');
    if (!rel) continue;
    for (const b of bindings) {
      const pats = Array.isArray(b.match_paths) ? b.match_paths : [];
      if (!pats.some((p) => matchBehavioralBindingPath(rel, p))) continue;
      matchedIds.add(b.id);
      for (const tf of b.test_filters || []) {
        if (!tf?.package || !tf?.filter) continue;
        packages.add(tf.package);
        const key = `${tf.package}|${tf.filter}`;
        if (!filterKeySeen.has(key)) {
          filterKeySeen.add(key);
          testFilters.push({ package: tf.package, filter: tf.filter, binding_id: b.id });
        }
      }
    }
  }

  testFilters.sort(
    (a, b) => a.package.localeCompare(b.package) || a.filter.localeCompare(b.filter)
  );
  return {
    matched_binding_ids: [...matchedIds].sort(),
    packages: [...packages].sort(),
    test_filters: testFilters,
  };
}

export function loadContractIfPresent(rootDir = DEFAULT_ROOT_DIR) {
  const p = path.join(rootDir, 'architecture', 'contract.json');
  if (!fs.existsSync(p)) return null;
  return JSON.parse(fs.readFileSync(p, 'utf8'));
}

export function mapFilesToPackages(inventory, changedFiles, contract = null) {
  const matched = new Set();
  for (const rawFile of changedFiles) {
    const rel = toPosix(rawFile.trim());
    if (!rel) continue;
    for (const pkg of inventory.packages) {
      if (rel === pkg.dir_rel || rel.startsWith(`${pkg.dir_rel}/`)) {
        matched.add(pkg.name);
      }
    }
  }
  if (contract) {
    const bound = resolveBehavioralBindings(contract, changedFiles);
    for (const pkg of bound.packages) matched.add(pkg);
  }
  return [...matched].sort();
}

function runCli() {
  const args = process.argv.slice(2);
  let rootDir = DEFAULT_ROOT_DIR;
  let locked = true;
  let mode = 'json';

  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === '--root' && args[i + 1]) {
      rootDir = path.resolve(args[++i]);
    } else if (a === '--no-locked') {
      locked = false;
    } else if (a === '--src-roots') {
      mode = 'src-roots';
    } else if (a === '--packages-for-files') {
      mode = 'packages-for-files';
    } else if (a === '--bindings-for-files') {
      mode = 'bindings-for-files';
    } else if (a === '--json') {
      mode = 'json';
    } else {
      console.error(`Unknown argument: ${a}`);
      process.exit(2);
    }
  }

  const inv = loadWorkspaceInventory(rootDir, { locked });
  if (mode === 'src-roots') {
    const roots = new Set();
    for (const pkg of inv.packages) {
      for (const r of pkg.prod_source_roots || []) roots.add(r);
    }
    for (const r of [...roots].sort()) console.log(r);
  } else if (mode === 'packages-for-files') {
    const stdin = fs.readFileSync(0, 'utf8');
    const contract = loadContractIfPresent(rootDir);
    const pkgs = mapFilesToPackages(inv, stdin.split(/\r?\n/), contract);
    for (const p of pkgs) console.log(p);
  } else if (mode === 'bindings-for-files') {
    const stdin = fs.readFileSync(0, 'utf8');
    const files = stdin.split(/\r?\n/);
    const contract = loadContractIfPresent(rootDir);
    const directPackages = mapFilesToPackages(inv, files, null);
    const bound = resolveBehavioralBindings(contract, files);
    console.log(
      JSON.stringify(
        {
          direct_packages: directPackages,
          bound_packages: bound.packages,
          matched_binding_ids: bound.matched_binding_ids,
          test_filters: bound.test_filters,
        },
        null,
        2
      )
    );
  } else {
    console.log(JSON.stringify(inv, null, 2));
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === __filename) {
  runCli();
}
