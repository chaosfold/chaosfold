// Positive and negative mutation canary suite for scripts/arch-guard.mjs --self-test.
// Covers schema validation, AST lint/exhaustiveness/factory guards, Clippy stream checks, and TS boundary checks.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import {
  ensureArchCheckBinary,
  evaluateAstReport,
  evaluateCargoTopology,
  evaluateClippyStream,
  validateContractSchema,
  verifyClippyTomlSync,
} from './rust_checks.mjs';
import { evaluateDocsPaths, evaluateWebUiBoundaries } from './ts_checks.mjs';

function assertHasCode(errors, code, label) {
  if (!errors.some((e) => e.includes(`[${code}]`))) {
    throw new Error(`SELF-TEST FAILED (${label}): expected [${code}], got:\n${errors.join('\n') || '(none)'}`);
  }
}

function assertClean(errors, label) {
  if (errors.length > 0) {
    throw new Error(`SELF-TEST FAILED (${label}): expected 0 errors, got:\n${errors.join('\n')}`);
  }
}

function testCargoTomlAndSchema() {
  const contract = {
    packages: {
      active: {
        'kernel-core': { kind: 'prod', dir_rel: 'crates/core', layer: 'L0' },
        'kernel-store': { kind: 'prod', dir_rel: 'crates/store', layer: 'L0' },
        'kernel-app': { kind: 'prod', dir_rel: 'crates/app', layer: 'L1-application' },
        'kernel-daemon': { kind: 'prod', dir_rel: 'crates/daemon', layer: 'L2' },
      },
    },
    crate_edges: {
      target_allowed: {
        'kernel-core': { normal: [], dev: [], build: [] },
        'kernel-store': { normal: ['kernel-core'], dev: [], build: [] },
        'kernel-app': { normal: ['kernel-core', 'kernel-store'], dev: [], build: [] },
        'kernel-daemon': { normal: ['kernel-core', 'kernel-store', 'kernel-app'], dev: [], build: [] },
      },
      temporary_edges: [],
    },
    exclusive_deps: {
      rusqlite: { owners: ['kernel-store'], temporary_owners: [], dev_allowed: [], reason: 'SQLite in store only' },
    },
    layer_forbidden_deps: {
      'L1-application': {
        deps: ['actix-web', 'axum', 'axum-core', 'http', 'http-body', 'hyper', 'hyper-util', 'reqwest', 'tower', 'tower-http', 'ureq'],
        reason: 'L1-application crates must stay strictly HTTP-free.',
      },
    },
    capability_ops: {
      'ARCH-E010': {
        title: 'Publish',
        sole_owner: 'atomic_fs',
        replacement: 'use atomic_fs',
        clippy_methods: ['std::fs::rename'],
        clippy_types: [],
        owners: [
          {
            package: 'kernel-core',
            file: 'crates/core/src/atomic_fs.rs',
            item: 'kernel_core::atomic_fs::publish',
            callee: 'std::fs::rename',
            expected_sites: 1,
            target_cfg: 'any',
          },
        ],
        classified_ephemeral_owners: [],
        legacy_sites: [],
      },
    },
  };

  assertClean(validateContractSchema(contract), 'valid contract schema');

  // Missing expected_sites & bad target_cfg MUST fail schema validation
  const badSchema = structuredClone(contract);
  delete badSchema.capability_ops['ARCH-E010'].owners[0].expected_sites;
  badSchema.capability_ops['ARCH-E010'].owners[0].target_cfg = 'bogus';
  assertHasCode(validateContractSchema(badSchema), 'ARCH-E008', 'missing expected_sites & invalid target_cfg');

  const cleanInv = {
    unlisted_manifests: [],
    packages: [
      { id: 'core', name: 'kernel-core', kind: 'prod', dir_rel: 'crates/core', manifest_rel: 'crates/core/Cargo.toml', dependencies: [] },
      {
        id: 'store',
        name: 'kernel-store',
        kind: 'prod',
        dir_rel: 'crates/store',
        manifest_rel: 'crates/store/Cargo.toml',
        dependencies: [
          { name: 'kernel-core', kind: 'normal', rename: null, path: 'crates/core' },
          { name: 'rusqlite', kind: 'normal', rename: null, path: null },
        ],
      },
      {
        id: 'app',
        name: 'kernel-app',
        kind: 'prod',
        dir_rel: 'crates/app',
        manifest_rel: 'crates/app/Cargo.toml',
        dependencies: [{ name: 'kernel-core', kind: 'normal', rename: null, path: 'crates/core' }],
      },
      {
        id: 'daemon',
        name: 'kernel-daemon',
        kind: 'prod',
        dir_rel: 'crates/daemon',
        manifest_rel: 'crates/daemon/Cargo.toml',
        dependencies: [{ name: 'kernel-core', kind: 'normal', rename: null, path: 'crates/core' }],
      },
    ],
  };
  assertClean(evaluateCargoTopology(cleanInv, contract), 'clean cargo topology');

  // Renamed Cargo dep
  const renamedDepInv = structuredClone(cleanInv);
  renamedDepInv.packages[3].dependencies.push({ name: 'rusqlite', kind: 'normal', rename: 'my_sql', path: null });
  assertHasCode(evaluateCargoTopology(renamedDepInv, contract), 'ARCH-E004', 'renamed rusqlite dependency');

  // Layer-forbidden HTTP/transport crates in kernel-app MUST fail ARCH-E004
  for (const httpDep of ['http', 'http-body', 'hyper', 'hyper-util', 'reqwest', 'tower-http', 'axum-core', 'ureq', 'actix-web']) {
    const httpDepInv = structuredClone(cleanInv);
    httpDepInv.packages[2].dependencies.push({ name: httpDep, kind: 'normal', rename: null, path: null });
    assertHasCode(evaluateCargoTopology(httpDepInv, contract), 'ARCH-E004', `forbidden ${httpDep} in kernel-app`);
  }

  // Unlisted excluded first-party manifest
  const unlistedInv = structuredClone(cleanInv);
  unlistedInv.unlisted_manifests = ['crates/excluded/Cargo.toml'];
  assertHasCode(evaluateCargoTopology(unlistedInv, contract), 'ARCH-E001', 'unlisted first-party manifest');

  // Reverse crate edge
  const badEdgeInv = structuredClone(cleanInv);
  badEdgeInv.packages[0].dependencies.push({ name: 'kernel-store', kind: 'normal', rename: null, path: 'crates/store' });
  assertHasCode(evaluateCargoTopology(badEdgeInv, contract), 'ARCH-E002', 'reverse crate edge');

  // Commented-out clippy.toml rule MUST fail!
  const goodToml = 'disallowed-methods = [\n  { path = "std::fs::rename", reason = "ARCH-E010|ok", allow-invalid = true },\n]\n';
  assertClean(verifyClippyTomlSync(goodToml, contract), 'clean clippy.toml');
  const commentedToml = 'disallowed-methods = [\n  # { path = "std::fs::rename", reason = "ARCH-E010|ok", allow-invalid = true },\n]\n';
  assertHasCode(verifyClippyTomlSync(commentedToml, contract), 'ARCH-E009', 'commented-out clippy.toml rule');
}

function testAstAndRealArchCheckBinary(rootDir) {
  const binPath = ensureArchCheckBinary(rootDir);
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'cf-arch-selftest-ast-'));
  try {
    // Statement-level cfg_attr, r#allow, cfg(not(debug_assertions)), expr include!, prod #[path="tests.rs"]
    const trickyFile = path.join(tmp, 'tricky.rs');
    fs.writeFileSync(
      trickyFile,
      [
        '#[cfg_attr(not(test), allow(unused_imports))]',
        'use std::fs::File;',
        '#[path = "tests.rs"]',
        'pub mod sneaky;',
        'pub const V: usize = include!("v.in");',
        '#[cfg(not(debug_assertions))]',
        'pub fn release_only() {}',
        'pub fn probe() {',
        '  #[cfg_attr(unix, allow(unused_must_use))]',
        '  let _ = std::fs::read("a");',
        '}',
      ].join('\n'),
      'utf8'
    );
    const out = JSON.parse(execFileSync(binPath, ['check-snippet', 'crates/core/src/tricky.rs', trickyFile], { encoding: 'utf8' }));
    if ((out.lint_escapes || []).length < 3) {
      throw new Error(`SELF-TEST FAILED (lint_escapes): expected >=3 escapes, got ${JSON.stringify(out.lint_escapes)}`);
    }
    if ((out.prod_test_file_refs || []).length !== 1) {
      throw new Error(`SELF-TEST FAILED (prod_test_file_refs): expected prod_test_file_refs, got ${JSON.stringify(out.prod_test_file_refs)}`);
    }
    if ((out.includes || []).length !== 1) {
      throw new Error(`SELF-TEST FAILED (include_macros): expected expr-position include!, got ${JSON.stringify(out.includes)}`);
    }

    // Helper-delegation wrapper with no `match rec` MUST fail exhaustiveness!
    const exFile = path.join(tmp, 'crates/store/src/snapshot/apply_records.rs');
    fs.mkdirSync(path.dirname(exFile), { recursive: true });
    fs.writeFileSync(exFile, 'pub fn apply_snapshot_record(rec: u8) { delegate(rec); }\n', 'utf8');
    const invPath = path.join(tmp, 'inv.json');
    fs.writeFileSync(
      invPath,
      JSON.stringify({
        packages: [{ name: 'kernel-store', dir_rel: 'crates/store', src_rel: 'crates/store/src', targets: [] }],
      }),
      'utf8'
    );
    const astRep = JSON.parse(execFileSync(binPath, ['index', '--root', tmp, '--inventory', invPath], { encoding: 'utf8' }));
    assertHasCode(
      evaluateAstReport(astRep, {
        packages: { active: {} },
        module_graph_baseline: { max_unresolved_refs: 0, cyclic_edges: {} },
        allowed_include_macros: [],
      }),
      'ARCH-E022',
      'helper delegation bypass'
    );
    // Missing governed exhaustive file (projection.rs / command.rs omitted) MUST fail ARCH-E022
    if (!astRep.exhaustiveness_violations.some((v) => v.file === 'crates/store/src/dataset/projection.rs' && v.reason.includes('was not found'))) {
      throw new Error(`SELF-TEST FAILED (missing governed file): expected missing governed file violation for projection.rs, got ${JSON.stringify(astRep.exhaustiveness_violations)}`);
    }

    // New cyclic edge even when SCC merges + stale cyclic edge
    const cycleContract = {
      packages: { active: { 'kernel-store': { layer: 'L0', dir_rel: 'crates/store' } } },
      module_graph_baseline: {
        max_unresolved_refs: 0,
        cyclic_edges: { 'kernel-store': ['kernel-store::a -> b', 'kernel-store::b -> a'] },
      },
      allowed_include_macros: [],
    };
    const mergedSccAst = {
      parse_errors: [],
      lint_escapes: [],
      prod_test_file_refs: [],
      exhaustiveness_violations: [],
      include_macros: [],
      module_graphs: [
        {
          package: 'kernel-store',
          sccs: [['a', 'b', 'c']],
          cyclic_edges: ['kernel-store::a -> b', 'kernel-store::b -> a', 'kernel-store::b -> c', 'kernel-store::c -> a'],
          unresolved_refs: [],
        },
      ],
    };
    assertHasCode(evaluateAstReport(mergedSccAst, cycleContract), 'ARCH-E024', 'new cyclic edge');

    // Closed variant factories (ARCH-E028): Unauthorized direct/aliased/macro OpPayload::AssetUpsert construction MUST fail,
    // while pattern matching & matches!() MUST pass!
    const factoryContract = {
      packages: { active: { 'kernel-daemon': { layer: 'L2-runtime', dir_rel: 'crates/daemon' } } },
      module_graph_baseline: { max_unresolved_refs: 0, cyclic_edges: {} },
      allowed_include_macros: [],
      closed_variant_factories: {
        'OpPayload::AssetUpsert': {
          rule: 'ARCH-E028',
          title: 'Closed AssetUpsert',
          sole_owner: 'DatasetCommand',
          replacement: 'Use DatasetCommand',
          allowed_factories: [],
        },
      },
    };
    const badCtorFile = path.join(tmp, 'bad_ctor.rs');
    fs.writeFileSync(
      badCtorFile,
      [
        'use kernel_core::ops::OpPayload::{self, AssetUpsert as SneakyUpsert};',
        'pub fn rogue_direct() -> OpPayload { OpPayload::AssetUpsert { id: "x".into() } }',
        'pub fn rogue_macro() -> Vec<OpPayload> { vec![SneakyUpsert { id: "y".into() }] }',
      ].join('\n'),
      'utf8'
    );
    const badCtorOut = JSON.parse(execFileSync(binPath, ['check-snippet', 'crates/daemon/src/rogue.rs', badCtorFile], { encoding: 'utf8' }));
    assertHasCode(
      evaluateAstReport(
        {
          parse_errors: [],
          lint_escapes: [],
          prod_test_file_refs: [],
          exhaustiveness_violations: [],
          include_macros: [],
          module_graphs: [],
          variant_constructions: badCtorOut.variant_constructions.map((v) => ({ ...v, package: 'kernel-daemon' })),
        },
        factoryContract
      ),
      'ARCH-E028',
      'unauthorized AssetUpsert construction (direct + aliased macro)'
    );

    const okPatFile = path.join(tmp, 'ok_pat.rs');
    fs.writeFileSync(
      okPatFile,
      [
        'pub fn inspect(op: OpPayload) -> bool {',
        '  let _ = matches!(op, OpPayload::AssetUpsert { .. });',
        '  match op { OpPayload::AssetUpsert { id, .. } => !id.is_empty(), _ => false }',
        '}',
      ].join('\n'),
      'utf8'
    );
    const okPatOut = JSON.parse(execFileSync(binPath, ['check-snippet', 'crates/daemon/src/ok.rs', okPatFile], { encoding: 'utf8' }));
    assertClean(
      evaluateAstReport(
        {
          parse_errors: [],
          lint_escapes: [],
          prod_test_file_refs: [],
          exhaustiveness_violations: [],
          include_macros: [],
          module_graphs: [],
          variant_constructions: okPatOut.variant_constructions,
        },
        factoryContract
      ),
      'pattern matching on AssetUpsert allowed'
    );

    // AST counterexamples (trailing renamed use, raw r#AssetUpsert,
    // matches! subject constructor, nested debug_assert!(matches!), unrelated struct AssetUpsert)
    const variantCtorCases = [
      ['trailing renamed use', 'pub fn f() -> OpPayload { TrailingAlias { id: "x".into() } }\nuse kernel_core::ops::OpPayload::AssetUpsert as TrailingAlias;\n', 1],
      ['raw r#AssetUpsert', 'pub fn f() -> OpPayload { OpPayload::r#AssetUpsert { id: "x".into() } }\n', 1],
      ['re-exported ops::AssetUpsert', 'pub fn f() -> OpPayload { ops::AssetUpsert { id: "x".into() } }\n', 1],
      ['grouped self alias', 'use kernel_core::ops::OpPayload::{self as P};\npub fn f() -> P { P::AssetUpsert { id: "x".into() } }\n', 1],
      ['matches! subject ctor', 'pub fn f() -> bool { matches!(send(OpPayload::AssetUpsert { id: "x".into() }), Ok(_)) }\n', 1],
      ['matches! guard ctor', 'pub fn f(op: OpPayload) -> bool { matches!(op, OpPayload::AssetUpsert { .. } if send(OpPayload::AssetUpsert { id: "x".into() })) }\n', 1],
      ['debug_assert!(matches!)', 'pub fn f(op: OpPayload) { debug_assert!(matches!(op, OpPayload::AssetUpsert { .. })); }\n', 0],
      ['unrelated struct AssetUpsert', 'pub struct AssetUpsert { x: i32 }\npub fn f() -> AssetUpsert { AssetUpsert { x: 1 } }\n', 0],
      ['WorkstreamUpsert ctor', 'pub fn f() -> OpPayload { OpPayload::WorkstreamUpsert { id: "w".into() } }\n', 1],
      ['TodoUpsert ctor', 'use kernel_core::ops::OpPayload::TodoUpsert as T;\npub fn f() -> Vec<OpPayload> { vec![T { id: "t".into() }] }\n', 1],
      ['WorkstreamUpsert pattern only', 'pub fn f(op: OpPayload) -> bool { matches!(op, OpPayload::WorkstreamUpsert { .. } | OpPayload::TodoUpsert { .. }) }\n', 0],
    ];
    for (const [label, code, expectedCount] of variantCtorCases) {
      const fpath = path.join(tmp, `ctor_${label.replace(/[^a-z0-9]/gi, '_')}.rs`);
      fs.writeFileSync(fpath, code, 'utf8');
      const res = JSON.parse(execFileSync(binPath, ['check-snippet', 'crates/daemon/src/ctor.rs', fpath], { encoding: 'utf8' }));
      const got = (res.variant_constructions || []).length;
      if (got !== expectedCount) {
        throw new Error(`SELF-TEST FAILED (variant_constructions ${label}): expected ${expectedCount} variant_constructions, got ${got} (${JSON.stringify(res.variant_constructions)})`);
      }
    }
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

function testClippyStreamCompletenessAndSpanOwnership() {
  const contract = {
    packages: {
      active: {
        'kernel-core': { layer: 'L0', dir_rel: 'crates/core' },
        'kernel-hooks': { layer: 'L1', dir_rel: 'crates/hooks' },
        'kernel-daemon': { layer: 'L2', dir_rel: 'crates/daemon' },
      },
    },
    capability_ops: {
      'ARCH-E010': {
        title: 'Publish',
        sole_owner: 'crates/core/src/atomic_fs.rs',
        replacement: 'Use atomic_write_bytes',
        clippy_methods: ['std::fs::rename'],
        owners: [
          {
            package: 'kernel-core',
            file: 'crates/core/src/atomic_fs.rs',
            item: 'kernel_core::atomic_fs::publish',
            callee: 'std::fs::rename',
            expected_sites: 1,
            target_cfg: 'any',
          },
        ],
        classified_ephemeral_owners: [],
        legacy_sites: [],
      },
    },
  };
  const inv = {
    packages: [
      { id: 'pkg-core', name: 'kernel-core', targets: [{ name: 'kernel_core', kind: ['lib'] }] },
      { id: 'pkg-hooks', name: 'kernel-hooks', targets: [{ name: 'kernel_hooks', kind: ['lib'] }] },
    ],
  };
  const ast = {
    items: [
      { package: 'kernel-core', file: 'crates/core/src/atomic_fs.rs', item_path: 'kernel_core::atomic_fs::publish', byte_start: 0, byte_end: 200 },
      { package: 'kernel-daemon', file: 'crates/daemon/src/rogue.rs', item_path: 'kernel_daemon::rogue::bad', byte_start: 0, byte_end: 200 },
    ],
  };

  const art = (pkg, name) => JSON.stringify({ reason: 'compiler-artifact', package_id: pkg, target: { name, kind: ['lib'] } });
  const diag = (file, bStart, bEnd) =>
    JSON.stringify({
      reason: 'compiler-message',
      message: {
        level: 'warning',
        code: { code: 'clippy::disallowed_methods' },
        message: 'use of a disallowed method `std::fs::rename`',
        spans: [{ file_name: file, byte_start: bStart, byte_end: bEnd, line_start: 10, is_primary: true }],
        children: [{ message: 'ARCH-E010|Use atomic_write_bytes' }],
      },
    });
  const okFinish = JSON.stringify({ reason: 'build-finished', success: true });
  const badFinish = JSON.stringify({ reason: 'build-finished', success: false });

  // Clean complete stream
  const cleanStream = [art('pkg-core', 'kernel_core'), art('pkg-hooks', 'kernel_hooks'), diag('crates/core/src/atomic_fs.rs', 20, 40), okFinish].join('\n');
  assertClean(evaluateClippyStream(cleanStream, ast, contract, { inventory: inv }).errors, 'clean complete clippy stream');

  // Zero artifacts / missing kernel-hooks artifact MUST fail!
  const missingArtStream = [art('pkg-core', 'kernel_core'), diag('crates/core/src/atomic_fs.rs', 20, 40), okFinish].join('\n');
  assertHasCode(evaluateClippyStream(missingArtStream, ast, contract, { inventory: inv }).errors, 'ARCH-E017', 'missing target artifact');

  // Failed build-finished followed by success build-finished MUST fail!
  const doubleFinishStream = [art('pkg-core', 'kernel_core'), art('pkg-hooks', 'kernel_hooks'), diag('crates/core/src/atomic_fs.rs', 20, 40), badFinish, okFinish].join('\n');
  assertHasCode(evaluateClippyStream(doubleFinishStream, ast, contract, { inventory: inv }).errors, 'ARCH-E017', 'double build-finished');

  // Non-JSON corruption MUST fail!
  const corruptStream = ['CORRUPTED NON-JSON LINE', cleanStream].join('\n');
  assertHasCode(evaluateClippyStream(corruptStream, ast, contract, { inventory: inv }).errors, 'ARCH-E017', 'non-JSON corruption');

  // Diagnostic inside test-named file during prod Clippy compilation MUST NOT be ignored!
  const testNamedProdDiag = [art('pkg-core', 'kernel_core'), art('pkg-hooks', 'kernel_hooks'), diag('crates/core/src/atomic_fs.rs', 20, 40), diag('crates/hooks/src/tests.rs', 10, 30), okFinish].join('\n');
  assertHasCode(evaluateClippyStream(testNamedProdDiag, ast, contract, { inventory: inv }).errors, 'ARCH-E019', 'prod Clippy hit in tests.rs');

  // Hit matching inactive platform target_cfg MUST fail!
  const winOnlyContract = structuredClone(contract);
  winOnlyContract.capability_ops['ARCH-E010'].owners[0].target_cfg = 'windows';
  assertHasCode(
    evaluateClippyStream(cleanStream, ast, winOnlyContract, { inventory: inv, platform: 'darwin' }).errors,
    'ARCH-E010',
    'hit on inactive target_cfg'
  );
}

function testTypeScriptBoundaries(rootDir) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'cf-arch-selftest-ts-'));
  try {
    const write = (rel, body) => {
      const abs = path.join(tmp, rel);
      fs.mkdirSync(path.dirname(abs), { recursive: true });
      fs.writeFileSync(abs, body, 'utf8');
    };
    write(
      'web-ui/tsconfig.json',
      JSON.stringify({
        compilerOptions: {
          target: 'ES2022',
          module: 'ESNext',
          moduleResolution: 'bundler',
          jsx: 'react-jsx',
          lib: ['ES2022', 'DOM'],
          strict: true,
          noEmit: true,
        },
        include: ['src'],
      })
    );
    write('web-ui/src/types.ts', 'export interface Item { id: string; }\n');
    write('web-ui/src/lib/useDraftSaveGuard.ts', 'export function useDraftSaveGuard() { return true; }\n');
    write('web-ui/src/lib/api/client.ts', 'export function getActiveSpace() { return "default"; }\nexport async function req(u: string) { return fetch(u); }\n');
    write('web-ui/src/lib/api/events.ts', 'export function openSse(u: string) { return new EventSource(u); }\n');
    write('web-ui/src/lib/api.ts', "import { req, getActiveSpace } from './api/client';\nexport { getActiveSpace };\nexport const api = { req };\n");
    write(
      'web-ui/src/components/useGoodHook.ts',
      "import { api, getActiveSpace } from '../lib/api';\nimport { useDraftSaveGuard } from '../lib/useDraftSaveGuard';\nexport function useGoodHook() { useDraftSaveGuard(); const s = getActiveSpace(); const local = { fetch: () => s }; void local['fetch'](); return api.req('/x'); }\n"
    );
    write('web-ui/src/App.tsx', "import { useGoodHook } from './components/useGoodHook';\nexport function App() { useGoodHook(); return null; }\n");
    write('docs/architecture.md', 'Owner: `web-ui/src/lib/api.ts` and [types](../web-ui/src/types.ts).\n');

    const contract = {
      webui_boundaries: {
        layer_order: ['types', 'lib', 'api', 'components', 'app'],
        file_classification: {
          types: ['web-ui/src/types.ts', 'web-ui/src/types/**'],
          lib: ['web-ui/src/lib/*.ts'],
          api: ['web-ui/src/lib/api.ts', 'web-ui/src/lib/api/**'],
          components: ['web-ui/src/components/**'],
          app: ['web-ui/src/App.tsx', 'web-ui/src/app/**'],
        },
        fetch_owners: ['web-ui/src/lib/api/client.ts'],
        sse_owners: ['web-ui/src/lib/api/events.ts'],
        api_barrel: 'web-ui/src/lib/api.ts',
        api_internal_prefix: 'web-ui/src/lib/api/',
        raw_api_owners: ['web-ui/src/components/useGoodHook.ts'],
        legacy_tsx_api_callers: [],
        guard_owners: {
          useDraftSaveGuard: ['web-ui/src/lib/useDraftSaveGuard.ts'],
          getActiveSpace: ['web-ui/src/lib/api/client.ts', 'web-ui/src/lib/api.ts'],
        },
        required_hook_guards: {
          'web-ui/src/components/useGoodHook.ts': ['useDraftSaveGuard', 'getActiveSpace'],
        },
      },
      docs_checked: ['docs/architecture.md'],
    };

    // Clean fixture ALSO proves local `local['fetch']()` does NOT false-positive!
    assertClean(evaluateWebUiBoundaries(tmp, contract, { tsRootDir: rootDir }).errors, 'clean TS fixture + local obj["fetch"]');
    assertClean(evaluateDocsPaths(tmp, contract), 'clean docs fixture');

    // Namespace import `ns.api`, aliased `const w = window; w.fetch`, `const g = globalThis; new g.EventSource`, Reflect.get, template literal `fetch`, dynamic import destructuring, shorthand `{ fetch }`
    write(
      'web-ui/src/components/BadBypass.tsx',
      [
        "import * as ns from '../lib/api';",
        'const w = window;',
        'const g = globalThis;',
        'export async function BadBypass() {',
        '  void ns.api.req("/a");',
        '  void w.fetch("/b");',
        '  new g.EventSource("/c");',
        '  void (Reflect.get(window, "fetch") as typeof fetch)("/d");',
        '  void globalThis[`fetch`]("/e");',
        '  await import("../lib/api/client");',
        '  await import("../App");',
        '  await import("./BadBypass");',
        '  return null;',
        '}',
      ].join('\n')
    );
    write(
      'web-ui/src/components/BadDynApi.tsx',
      [
        'export async function BadDynApi() {',
        '  const { api } = await import("../lib/api");',
        '  return api.req("/dyn");',
        '}',
      ].join('\n')
    );
    write(
      'web-ui/src/components/BadShorthandFetch.tsx',
      [
        'export function BadShorthandFetch() {',
        '  const transport = { fetch };',
        '  return transport.fetch("/short");',
        '}',
      ].join('\n')
    );

    // Local fake `function getActiveSpace()` MUST fail canonical provenance!
    write(
      'web-ui/src/components/useGoodHook.ts',
      "import { api } from '../lib/api';\nimport { useDraftSaveGuard } from '../lib/useDraftSaveGuard';\nfunction getActiveSpace() { return 'demo-lab'; }\nexport function useGoodHook() { useDraftSaveGuard(); void getActiveSpace(); return api.req('/x'); }\n"
    );

    // Broken Markdown link + /tmp/ path in docs
    write('docs/architecture.md', 'See [missing](../web-ui/src/nope.ts) and /tmp/leak.txt\n');

    const bad = evaluateWebUiBoundaries(tmp, contract, { tsRootDir: rootDir });
    assertHasCode(bad.errors, 'ARCH-E031', 'dynamic import self-cycle');
    assertHasCode(bad.errors, 'ARCH-E032', 'dynamic import reverse layer');
    assertHasCode(bad.errors, 'ARCH-E034', 'dynamic import internal api/client');
    assertHasCode(bad.errors, 'ARCH-E035', 'w.fetch / Reflect.get / template fetch');
    assertHasCode(
      bad.errors.filter((e) => e.includes('BadShorthandFetch.tsx')),
      'ARCH-E035',
      'shorthand { fetch } object literal'
    );
    assertHasCode(bad.errors, 'ARCH-E036', 'g.EventSource');
    assertHasCode(bad.errors, 'ARCH-E037', 'ns.api in TSX');
    assertHasCode(
      bad.errors.filter((e) => e.includes('BadDynApi.tsx')),
      'ARCH-E037',
      'dynamic import destructured api in TSX'
    );
    assertHasCode(bad.errors, 'ARCH-E039', 'shadowed local getActiveSpace fake');
    assertHasCode(evaluateDocsPaths(tmp, contract), 'ARCH-E040', 'broken Markdown link + /tmp/ path');
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

export function runArchGuardSelfTest(rootDir) {
  testCargoTomlAndSchema();
  testAstAndRealArchCheckBinary(rootDir);
  testClippyStreamCompletenessAndSpanOwnership();
  testTypeScriptBoundaries(rootDir);
  console.log(
    'ARCH-GUARD SELF-TEST PASSED (TOML comments, schema ceilings, Cargo dep-rename/unlisted, syn cfg/stmt/r#allow/dispatch/include/test-path, Clippy artifact completeness, TS ns.api/w.fetch/Reflect/dynamic-import/canonical-guard canaries verified).'
  );
}
