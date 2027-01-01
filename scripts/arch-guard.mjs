#!/usr/bin/env node
// Unified compiler-backed architecture governance engine & living map generator for Chaosfold.
//
// Subcommands:
//   node scripts/arch-guard.mjs check [--clippy-json <path>] [--skip-clippy] [--check-map] [--json]
//   node scripts/arch-guard.mjs generate-map
//   node scripts/arch-guard.mjs check-map
//   node scripts/arch-guard.mjs view [--out <path>]
//   node scripts/arch-guard.mjs inspect <crate|file|ARCH-E0XX>
//   node scripts/arch-guard.mjs --self-test
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  evaluateAstReport,
  evaluateCargoTopology,
  evaluateClippyStream,
  loadInventory,
  runArchCheckAst,
  runClippySinglePass,
  validateContractSchema,
  verifyClippyTomlSync,
} from './arch_guard/rust_checks.mjs';
import { evaluateDocsPaths, evaluateWebUiBoundaries } from './arch_guard/ts_checks.mjs';
import { formatInspectReport, renderArchitectureMap, renderCockpitHtml } from './arch_guard/render.mjs';
import { runArchGuardSelfTest } from './arch_guard/self_test.mjs';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const ROOT_DIR = path.resolve(__dirname, '..');
const CONTRACT_PATH = path.join(ROOT_DIR, 'architecture', 'contract.json');
const CLIPPY_TOML_PATH = path.join(ROOT_DIR, 'clippy.toml');
const MAP_PATH = path.join(ROOT_DIR, 'docs', 'architecture-map.md');

function loadContract() {
  if (!fs.existsSync(CONTRACT_PATH)) {
    throw new Error(`Missing architecture/contract.json at ${CONTRACT_PATH}`);
  }
  return JSON.parse(fs.readFileSync(CONTRACT_PATH, 'utf8'));
}

function parseCliArgs(argv) {
  const flags = {
    clippyJson: null,
    skipClippy: false,
    checkMap: false,
    json: false,
    out: null,
    selfTest: false,
  };
  const positional = [];
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === '--self-test') flags.selfTest = true;
    else if (a === '--skip-clippy') flags.skipClippy = true;
    else if (a === '--check-map') flags.checkMap = true;
    else if (a === '--json') flags.json = true;
    else if (a === '--clippy-json' && i + 1 < argv.length) flags.clippyJson = argv[++i];
    else if (a === '--out' && i + 1 < argv.length) flags.out = argv[++i];
    else if (a === '-h' || a === '--help') positional.push('help');
    else positional.push(a);
  }
  return { cmd: flags.selfTest ? 'self-test' : positional[0] || 'check', args: positional.slice(1), flags };
}

function collectStaticSnapshot(contract) {
  const inventory = loadInventory(ROOT_DIR);
  const ast = runArchCheckAst(ROOT_DIR, inventory);
  const tsRes = evaluateWebUiBoundaries(ROOT_DIR, contract);
  return { inventory, ast, tsRes };
}

function emitEarlyFailure(flags, errors, label) {
  if (flags.json) {
    console.log(JSON.stringify({ ok: false, error_count: errors.length, errors }, null, 2));
  } else {
    console.error(`FAIL: ${label} (${errors.length} issue(s)):\n`);
    for (const err of errors) console.error(`${err}\n`);
  }
  process.exit(1);
}

function runCheck(flags) {
  let contract;
  try {
    contract = loadContract();
  } catch (err) {
    emitEarlyFailure(
      flags,
      [`[ARCH-E008] Failed to load/parse architecture/contract.json: ${err?.message || String(err)}`],
      'Architecture governance contract load failed'
    );
  }
  const schemaErrors = validateContractSchema(contract, { rootDir: ROOT_DIR });
  if (schemaErrors.length > 0) {
    emitEarlyFailure(flags, schemaErrors, 'Architecture governance schema violated');
  }
  const clippyToml = fs.readFileSync(CLIPPY_TOML_PATH, 'utf8');
  const { inventory, ast, tsRes } = collectStaticSnapshot(contract);

  const errors = [];
  errors.push(...verifyClippyTomlSync(clippyToml, contract, { rootDir: ROOT_DIR }));
  errors.push(...evaluateCargoTopology(inventory, contract));
  errors.push(...evaluateAstReport(ast, contract, { inventory }));
  errors.push(...tsRes.errors);
  errors.push(...evaluateDocsPaths(ROOT_DIR, contract));

  if (flags.checkMap) {
    const rendered = renderArchitectureMap(inventory, ast, tsRes.stats, contract);
    if (!fs.existsSync(MAP_PATH)) {
      errors.push('[ARCH-E040] docs/architecture-map.md is missing — run `node scripts/arch-guard.mjs generate-map`.');
    } else {
      const existing = fs.readFileSync(MAP_PATH, 'utf8');
      if (existing !== rendered) {
        errors.push(
          '[ARCH-E040] docs/architecture-map.md is out of date with live architecture state — run `node scripts/arch-guard.mjs generate-map`.'
        );
      }
    }
  }

  let clippyRes = null;
  if (flags.skipClippy) {
    if (!flags.json) {
      console.error('NOTICE: PARTIAL ARCHITECTURE VERIFICATION (Clippy capability span check skipped via --skip-clippy)');
    }
  } else {
    let rawStream = '';
    if (flags.clippyJson) {
      rawStream = fs.readFileSync(path.resolve(ROOT_DIR, flags.clippyJson), 'utf8');
    } else {
      const run = runClippySinglePass(ROOT_DIR);
      rawStream = run.stdout;
      // Never ignore non-zero exit code even if stdout is non-empty!
      if (run.exitCode !== 0) {
        errors.push(`[ARCH-E017] cargo clippy exited with code ${run.exitCode}:\n${run.stderr}`);
      }
    }
    clippyRes = evaluateClippyStream(rawStream, ast, contract, { inventory });
    errors.push(...clippyRes.errors);
  }

  const summary = {
    ok: errors.length === 0,
    error_count: errors.length,
    packages: inventory.packages.length,
    rust_files: ast.files_scanned,
    rust_items: ast.items.length,
    cyclic_edges: (ast.module_graphs || []).reduce((a, m) => a + (m.cyclic_edges?.length || 0), 0),
    clippy_sites: clippyRes ? clippyRes.hits.length : null,
    webui_files: tsRes.stats.prodFiles,
    webui_cycles: tsRes.stats.valueCycles,
    errors,
  };

  if (flags.json) {
    console.log(JSON.stringify(summary, null, 2));
  } else if (errors.length > 0) {
    console.error(`FAIL: Architecture governance violated (${errors.length} issue(s)):\n`);
    for (const e of errors.slice(0, 30)) {
      console.error(e + '\n');
    }
    if (errors.length > 30) {
      console.error(`... (${errors.length - 30} more issue(s))`);
    }
  } else {
    const clippyLabel = clippyRes ? `${clippyRes.hits.length} compiler-verified capability sites` : 'clippy=skipped';
    const mapLabel = flags.checkMap ? ', map=verified' : '';
    console.log(
      `ARCH-GUARD PASSED (crates=${summary.packages}, rust_files=${summary.rust_files}, ` +
        `cyclic_edges=${summary.cyclic_edges}, ${clippyLabel}, webui_files=${summary.webui_files}, webui_cycles=${summary.webui_cycles}${mapLabel}).`
    );
  }
  if (errors.length > 0) process.exit(1);
}

function runGenerateOrCheckMap(isCheck) {
  const contract = loadContract();
  const { inventory, ast, tsRes } = collectStaticSnapshot(contract);
  const rendered = renderArchitectureMap(inventory, ast, tsRes.stats, contract);
  if (isCheck) {
    if (!fs.existsSync(MAP_PATH)) {
      console.error('FAIL: Missing docs/architecture-map.md — run `node scripts/arch-guard.mjs generate-map`.');
      process.exit(1);
    }
    const existing = fs.readFileSync(MAP_PATH, 'utf8');
    if (existing !== rendered) {
      console.error(
        'FAIL: docs/architecture-map.md is out of date with live architecture state — run `node scripts/arch-guard.mjs generate-map`.'
      );
      process.exit(1);
    }
    console.log('ARCH-MAP CHECK PASSED (docs/architecture-map.md matches live compiler/AST/TS topology).');
    return;
  }
  fs.mkdirSync(path.dirname(MAP_PATH), { recursive: true });
  fs.writeFileSync(MAP_PATH, rendered, 'utf8');
  console.log(`Generated docs/architecture-map.md (${rendered.split('\n').length} lines).`);
}

function runView(flags) {
  const contract = loadContract();
  const { inventory, ast, tsRes } = collectStaticSnapshot(contract);
  const html = renderCockpitHtml(inventory, ast, tsRes.stats, contract);
  const outPath = flags.out
    ? path.resolve(flags.out)
    : path.join(os.tmpdir(), 'chaosfold-architecture-cockpit.html');
  fs.mkdirSync(path.dirname(outPath), { recursive: true });
  fs.writeFileSync(outPath, html, 'utf8');
  console.log(`Generated interactive Architecture Cockpit HTML: ${outPath}`);
}

function runInspect(target) {
  if (!target) {
    console.error('Usage: node scripts/arch-guard.mjs inspect <crate|file|ARCH-E0XX>');
    process.exit(2);
  }
  const contract = loadContract();
  const { inventory, ast, tsRes } = collectStaticSnapshot(contract);
  console.log(formatInspectReport(target, inventory, ast, tsRes.stats, contract));
}

const { cmd, args, flags } = parseCliArgs(process.argv.slice(2));
if (cmd === 'self-test') {
  runArchGuardSelfTest(ROOT_DIR);
} else if (cmd === 'check') {
  runCheck(flags);
} else if (cmd === 'generate-map') {
  runGenerateOrCheckMap(false);
} else if (cmd === 'check-map') {
  runGenerateOrCheckMap(true);
} else if (cmd === 'view') {
  runView(flags);
} else if (cmd === 'inspect') {
  runInspect(args[0]);
} else {
  console.log(
    [
      'Usage: node scripts/arch-guard.mjs <subcommand> [options]',
      '  check [--clippy-json <path>] [--skip-clippy] [--check-map] [--json]',
      '  generate-map',
      '  check-map',
      '  view [--out <path>]',
      '  inspect <crate|file|ARCH-E0XX>',
      '  --self-test',
    ].join('\n')
  );
}
