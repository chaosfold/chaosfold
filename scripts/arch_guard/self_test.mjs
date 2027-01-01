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
import { resolveBehavioralBindings } from '../workspace-inventory.mjs';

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

function makeAstReport(overrides = {}) {
  return {
    schema_version: 3,
    files_scanned: 0,
    items: [],
    parse_errors: [],
    lint_escapes: [],
    public_exports: [],
    include_macros: [],
    prod_test_file_refs: [],
    governed_variants: [],
    all_op_payload_variants: [],
    variant_constructions: [],
    unchecked_commit_calls: [],
    raw_covered_frontier_sites: [],
    raw_fs_rename_sites: [],
    files_with_prod_fn: [],
    module_graphs: [],
    exhaustiveness_violations: [],
    ...overrides,
  };
}

function testCargoTomlAndSchema(rootDir) {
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
    unchecked_commit_ops: {
      rule: 'ARCH-E029',
      scan_roots: ['crates/core/src'],
      allowed_files: {},
    },
    raw_covered_frontier_reads: {
      rule: 'ARCH-E046',
      scan_roots: ['crates/core/src'],
      allowed_files: {},
    },
    raw_fs_rename_source_guard: {
      rule: 'ARCH-E047',
      scan_roots: ['crates/core/src'],
      allowed_files: {},
    },
    op_payload_classification: {
      rule: 'ARCH-E045',
      unrestricted_variants: {},
    },
    webui_boundaries: {
      layer_order: ['types', 'lib', 'api', 'components', 'app'],
      raw_api_owners: [],
      legacy_tsx_api_callers: [],
      shared_component_domains: ['markdown'],
    },
  };

  assertClean(validateContractSchema(contract), 'valid contract schema');

  const missingWebUiContract = structuredClone(contract);
  delete missingWebUiContract.webui_boundaries;
  assertHasCode(validateContractSchema(missingWebUiContract), 'ARCH-E008', 'missing webui_boundaries fails closed');

  for (const sec of ['unchecked_commit_ops', 'raw_covered_frontier_reads', 'raw_fs_rename_source_guard', 'op_payload_classification']) {
    const missingSec = structuredClone(contract);
    delete missingSec[sec];
    assertHasCode(validateContractSchema(missingSec), 'ARCH-E008', `missing ${sec} fails closed`);
  }
  const badScanRoot = structuredClone(contract);
  badScanRoot.unchecked_commit_ops.scan_roots = ['crates/nonexistent/src'];
  assertHasCode(validateContractSchema(badScanRoot, { rootDir }), 'ARCH-E008', 'invalid scan_roots fails closed');

  // Missing expected_sites & bad target_cfg MUST fail schema validation
  const badSchema = structuredClone(contract);
  delete badSchema.capability_ops['ARCH-E010'].owners[0].expected_sites;
  badSchema.capability_ops['ARCH-E010'].owners[0].target_cfg = 'bogus';
  assertHasCode(validateContractSchema(badSchema), 'ARCH-E008', 'missing expected_sites & invalid target_cfg');

  // Behavioral test bindings: isolate every validation invariant independently
  // (positive binding, invalid package, prototype property, missing file, directory without /, control chars).
  const goodBindingContract = structuredClone(contract);
  goodBindingContract.behavioral_test_bindings = [
    {
      id: 'good_cfg_and_dir',
      match_paths: ['docs/config.example.toml', 'crates/core/src/skill_bundle/'],
      test_filters: [{ package: 'kernel-core', filter: 'docs_config' }],
      reason: 'valid file + directory binding',
    },
  ];
  assertClean(validateContractSchema(goodBindingContract, { rootDir }), 'valid behavioral_test_bindings');

  for (const [label, binding] of [
    [
      'nonexistent package',
      { id: 'b1', match_paths: ['docs/config.example.toml'], test_filters: [{ package: 'nonexistent-crate', filter: 'ok' }], reason: 'c' },
    ],
    [
      'prototype-chain package constructor',
      { id: 'b2', match_paths: ['docs/config.example.toml'], test_filters: [{ package: 'constructor', filter: 'ok' }], reason: 'c' },
    ],
    [
      'zero-match missing file',
      { id: 'b3', match_paths: ['docs/definitely_nonexistent_template.toml'], test_filters: [{ package: 'kernel-core', filter: 'ok' }], reason: 'c' },
    ],
    [
      'directory missing trailing slash',
      { id: 'b4', match_paths: ['crates/core/src/skill_bundle'], test_filters: [{ package: 'kernel-core', filter: 'ok' }], reason: 'c' },
    ],
    [
      'double trailing slash',
      { id: 'b5', match_paths: ['crates/core/src/skill_bundle//'], test_filters: [{ package: 'kernel-core', filter: 'ok' }], reason: 'c' },
    ],
    [
      'leading slash path',
      { id: 'b6', match_paths: ['/docs/config.example.toml'], test_filters: [{ package: 'kernel-core', filter: 'ok' }], reason: 'c' },
    ],
    [
      'tab in filter token',
      { id: 'b7', match_paths: ['docs/config.example.toml'], test_filters: [{ package: 'kernel-core', filter: 'a\tb' }], reason: 'c' },
    ],
    [
      'leading dash flag injection in filter',
      { id: 'b8', match_paths: ['docs/config.example.toml'], test_filters: [{ package: 'kernel-core', filter: '--nocapture' }], reason: 'c' },
    ],
  ]) {
    const bad = structuredClone(contract);
    bad.behavioral_test_bindings = [binding];
    assertHasCode(validateContractSchema(bad, { rootDir }), 'ARCH-E008', `behavioral_test_bindings: ${label}`);
  }
  const nonCodeBindingContract = {
    behavioral_test_bindings: [
      {
        id: 'cfg',
        match_paths: ['docs/config.example.toml'],
        test_filters: [{ package: 'kernel-core', filter: 'docs_config' }],
        reason: 'config parity',
      },
      {
        id: 'dir',
        match_paths: ['crates/core/src/skill_bundle/'],
        test_filters: [{ package: 'kernel-daemon', filter: 'skill' }],
        reason: 'skill bundle',
      },
    ],
  };
  const resolved = resolveBehavioralBindings(nonCodeBindingContract, [
    'docs/config.example.toml',
    'crates/core/src/skill_bundle/materialize.rs',
  ]);
  if (
    JSON.stringify(resolved.packages) !== JSON.stringify(['kernel-core', 'kernel-daemon']) ||
    resolved.test_filters.length !== 2
  ) {
    throw new Error(`SELF-TEST FAILED (behavioral_test_bindings resolution): got ${JSON.stringify(resolved)}`);
  }

  // Web UI contract schema invariants: complete layer_order + independent .tsx ban + zero legacy TSX + shared_component_domains
  const validLayerOrder = ['types', 'lib', 'api', 'components', 'app'];
  const badTsxOwnerContract = structuredClone(contract);
  badTsxOwnerContract.webui_boundaries = {
    layer_order: validLayerOrder,
    raw_api_owners: ['web-ui/src/components/BadView.tsx'],
    legacy_tsx_api_callers: [],
    shared_component_domains: ['markdown'],
  };
  assertHasCode(validateContractSchema(badTsxOwnerContract, { rootDir }), 'ARCH-E008', '.tsx banned in raw_api_owners');

  const badLegacyTsxContract = structuredClone(contract);
  badLegacyTsxContract.webui_boundaries = {
    layer_order: validLayerOrder,
    raw_api_owners: [],
    legacy_tsx_api_callers: ['web-ui/src/components/Legacy.tsx'],
    shared_component_domains: ['markdown'],
  };
  assertHasCode(validateContractSchema(badLegacyTsxContract, { rootDir }), 'ARCH-E008', 'non-empty legacy_tsx_api_callers banned');

  const badSharedDomainContract = structuredClone(contract);
  badSharedDomainContract.webui_boundaries = {
    layer_order: validLayerOrder,
    raw_api_owners: [],
    legacy_tsx_api_callers: [],
    shared_component_domains: ['nonexistent_domain_xyz'],
  };
  assertHasCode(validateContractSchema(badSharedDomainContract, { rootDir }), 'ARCH-E008', 'missing shared_component_domains dir');

  const missingLayerOrderContract = structuredClone(contract);
  missingLayerOrderContract.webui_boundaries = {
    raw_api_owners: [],
    legacy_tsx_api_callers: [],
    shared_component_domains: ['markdown'],
  };
  assertHasCode(validateContractSchema(missingLayerOrderContract, { rootDir }), 'ARCH-E008', 'omitted layer_order fails closed');

  const partialLayerOrderContract = structuredClone(contract);
  partialLayerOrderContract.webui_boundaries = {
    layer_order: ['types', 'lib'],
    raw_api_owners: [],
    legacy_tsx_api_callers: [],
    shared_component_domains: ['markdown'],
  };
  assertHasCode(validateContractSchema(partialLayerOrderContract, { rootDir }), 'ARCH-E008', 'incomplete layer_order fails closed');

  const dupRawOwnerContract = structuredClone(contract);
  dupRawOwnerContract.webui_boundaries = {
    layer_order: validLayerOrder,
    raw_api_owners: ['web-ui/src/lib/a.ts', 'web-ui/src/lib/a.ts'],
    legacy_tsx_api_callers: [],
    shared_component_domains: ['markdown'],
  };
  assertHasCode(validateContractSchema(dupRawOwnerContract, { rootDir }), 'ARCH-E008', 'duplicate raw_api_owners fails closed');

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
    const EXPECTED_GOVERNED_VARIANTS = [
      'OpPayload::AssetUpsert',
      'OpPayload::DailyNoteUpsert',
      'OpPayload::EvalCaseUpsert',
      'OpPayload::LearningUpdateStatus',
      'OpPayload::MemoryUpsert',
      'OpPayload::RecipeUpsert',
      'OpPayload::TodoUpsert',
      'OpPayload::WorkstreamUpsert',
    ];
    if (JSON.stringify([...(astRep.governed_variants || [])].sort()) !== JSON.stringify(EXPECTED_GOVERNED_VARIANTS)) {
      throw new Error(
        `SELF-TEST FAILED (real index governed_variants): expected ${JSON.stringify(EXPECTED_GOVERNED_VARIANTS)}, got ${JSON.stringify(astRep.governed_variants)}`
      );
    }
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

    // Fail-closed WorkspaceAstReport integrity canaries (schema_version, missing array fields, missing inventory package)
    const badVersionAst = makeAstReport({ schema_version: 99 });
    assertHasCode(evaluateAstReport(badVersionAst, { packages: { active: {} } }), 'ARCH-E020', 'unknown AST schema_version');

    const missingCommitFieldAst = makeAstReport();
    delete missingCommitFieldAst.unchecked_commit_calls;
    assertHasCode(evaluateAstReport(missingCommitFieldAst, { packages: { active: {} } }), 'ARCH-E020', 'missing unchecked_commit_calls field');

    const missingPkgGraphAst = makeAstReport({ module_graphs: [{ package: 'kernel-core', sccs: [], cyclic_edges: [], edge_sites: {}, unresolved_refs: [] }], all_op_payload_variants: ['OpPayload::WorkstreamUpsert'] });
    assertHasCode(
      evaluateAstReport(missingPkgGraphAst, { packages: { active: {} } }, {
        inventory: { packages: [{ name: 'kernel-core', dir_rel: 'crates/core' }, { name: 'kernel-app', dir_rel: 'crates/app' }] },
      }),
      'ARCH-E020',
      'missing kernel-app from module_graphs'
    );
    const incompleteGraphAst = makeAstReport({
      module_graphs: [{ package: 'kernel-core' }],
      all_op_payload_variants: ['OpPayload::WorkstreamUpsert'],
    });
    assertHasCode(
      evaluateAstReport(incompleteGraphAst, { packages: { active: {} } }, {
        inventory: { packages: [{ name: 'kernel-core', dir_rel: 'crates/core' }] },
      }),
      'ARCH-E020',
      'incomplete module_graphs entry missing required arrays fails closed'
    );

    // New cyclic edge even when SCC merges + exact file:line & symbol in ARCH-E024 diagnostic
    const cycleContract = {
      packages: { active: { 'kernel-store': { layer: 'L0', dir_rel: 'crates/store' } } },
      module_graph_baseline: {
        max_unresolved_refs: 0,
        cyclic_edges: { 'kernel-store': ['kernel-store::a -> b', 'kernel-store::b -> a'] },
      },
      allowed_include_macros: [],
    };
    const mergedSccAst = makeAstReport({
      module_graphs: [
        {
          package: 'kernel-store',
          sccs: [['a', 'b', 'c']],
          cyclic_edges: ['kernel-store::a -> b', 'kernel-store::b -> a', 'kernel-store::b -> c', 'kernel-store::c -> a'],
          edge_sites: {
            'kernel-store::b -> c': [{ file: 'crates/store/src/b.rs', line: 42, raw_path: 'crate::c::Helper' }],
          },
          unresolved_refs: [],
        },
      ],
    });
    const cycleErrors = evaluateAstReport(mergedSccAst, cycleContract);
    assertHasCode(cycleErrors, 'ARCH-E024', 'new cyclic edge');
    if (!cycleErrors.some((e) => e.includes('crates/store/src/b.rs:42') && e.includes('crate::c::Helper'))) {
      throw new Error(`SELF-TEST FAILED (ARCH-E024 source site): expected file:line & symbol, got:\n${cycleErrors.join('\n')}`);
    }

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
    if (JSON.stringify([...(badCtorOut.governed_variants || [])].sort()) !== JSON.stringify(EXPECTED_GOVERNED_VARIANTS)) {
      throw new Error(
        `SELF-TEST FAILED (real check-snippet governed_variants): expected ${JSON.stringify(EXPECTED_GOVERNED_VARIANTS)}, got ${JSON.stringify(badCtorOut.governed_variants)}`
      );
    }
    const allEightContract = {
      packages: { active: { 'kernel-daemon': { layer: 'L2-runtime', dir_rel: 'crates/daemon' } } },
      module_graph_baseline: { max_unresolved_refs: 0, cyclic_edges: {} },
      allowed_include_macros: [],
      closed_variant_factories: Object.fromEntries(
        EXPECTED_GOVERNED_VARIANTS.map((v) => [
          v,
          { rule: 'ARCH-E028', title: v, sole_owner: 'Owner', replacement: 'Use Owner', allowed_factories: [] },
        ])
      ),
    };
    assertHasCode(
      evaluateAstReport(
        makeAstReport({
          governed_variants: badCtorOut.governed_variants,
          variant_constructions: badCtorOut.variant_constructions.map((v) => ({ ...v, package: 'kernel-daemon' })),
        }),
        allEightContract
      ),
      'ARCH-E028',
      'unauthorized AssetUpsert construction (direct + aliased macro)'
    );

    // Bidirectional ARCH-E028 completeness canaries derived from real binary output (including zero-use variants):
    // 1. Detector declares a variant omitted from contract.closed_variant_factories -> ARCH-E028
    const omittedFromContract = structuredClone(allEightContract);
    delete omittedFromContract.closed_variant_factories['OpPayload::EvalCaseUpsert'];
    assertHasCode(
      evaluateAstReport(
        makeAstReport({
          governed_variants: astRep.governed_variants,
        }),
        omittedFromContract
      ),
      'ARCH-E028',
      'detector-declared zero-use variant omitted from contract'
    );
    // 2. Contract declares a variant omitted from detector GOVERNED_VARIANTS -> ARCH-E028
    const extraContract = structuredClone(allEightContract);
    extraContract.closed_variant_factories['OpPayload::GhostUpsert'] = {
      rule: 'ARCH-E028',
      title: 'Ghost',
      sole_owner: 'none',
      replacement: 'none',
      allowed_factories: [],
    };
    assertHasCode(
      evaluateAstReport(
        makeAstReport({
          governed_variants: astRep.governed_variants,
        }),
        extraContract
      ),
      'ARCH-E028',
      'contract variant omitted from detector GOVERNED_VARIANTS'
    );
    // 3. Missing governed_variants inventory altogether -> ARCH-E020 (strict report integrity)
    const missingGovAst = makeAstReport();
    delete missingGovAst.governed_variants;
    assertHasCode(
      evaluateAstReport(missingGovAst, allEightContract),
      'ARCH-E020',
      'missing governed_variants inventory in AST report'
    );

    // Exhaustive OpPayload all-variant classification canaries (ARCH-E045):
    const allVariantContract = {
      ...allEightContract,
      op_payload_classification: {
        rule: 'ARCH-E045',
        title: 'OpPayload Classification',
        sole_owner: 'ops.rs',
        replacement: 'Classify OpPayload variant',
        unrestricted_variants: { 'OpPayload::TimelineAppend': 'append-only' },
      },
    };
    assertClean(
      evaluateAstReport(
        makeAstReport({
          governed_variants: astRep.governed_variants,
          all_op_payload_variants: [...EXPECTED_GOVERNED_VARIANTS, 'OpPayload::TimelineAppend'],
        }),
        allVariantContract
      ),
      'exact OpPayload all-variant classification'
    );
    assertHasCode(
      evaluateAstReport(
        makeAstReport({
          governed_variants: astRep.governed_variants,
          all_op_payload_variants: [...EXPECTED_GOVERNED_VARIANTS, 'OpPayload::TimelineAppend', 'OpPayload::FutureRogueOp'],
        }),
        allVariantContract
      ),
      'ARCH-E045',
      'unclassified 29th OpPayload variant'
    );
    const overlapVariantContract = structuredClone(allVariantContract);
    overlapVariantContract.op_payload_classification.unrestricted_variants['OpPayload::AssetUpsert'] = 'overlap';
    assertHasCode(
      evaluateAstReport(
        makeAstReport({
          governed_variants: astRep.governed_variants,
          all_op_payload_variants: [...EXPECTED_GOVERNED_VARIANTS, 'OpPayload::TimelineAppend'],
        }),
        overlapVariantContract
      ),
      'ARCH-E045',
      'overlapping closed + unrestricted OpPayload variant'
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
        makeAstReport({
          governed_variants: okPatOut.governed_variants,
          variant_constructions: okPatOut.variant_constructions,
        }),
        allEightContract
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
      ['two-step bare variant rename', 'use kernel_core::ops::OpPayload::AssetUpsert;\nuse self::AssetUpsert as Sneaky;\npub fn f() -> OpPayload { Sneaky { id: "z".into() } }\n', 1],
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

    // Unchecked Store::commit_* CAS-bypass guard (ARCH-E029): covers daemon + app roots,
    // multiline rustfmt calls, nested parens, None/Option::None, &[]/vec![]/Vec::new(), and stale allowlist.
    const commitContract = {
      packages: {
        active: {
          'kernel-daemon': { layer: 'L2-runtime', dir_rel: 'crates/daemon' },
          'kernel-app': { layer: 'L1-application', dir_rel: 'crates/app' },
        },
      },
      module_graph_baseline: { max_unresolved_refs: 0, cyclic_edges: {} },
      allowed_include_macros: [],
      unchecked_commit_ops: {
        rule: 'ARCH-E029',
        title: 'Unchecked Commit Guard',
        sole_owner: 'commit_with_implicit_cas',
        replacement: 'Use commit_ops_checked with non-empty RevisionCheck',
        scan_roots: ['crates/daemon/src', 'crates/app/src'],
        allowed_files: {},
      },
    };
    const commitCases = [
      ['crates/daemon/src/bad_rmw.rs', 'kernel-daemon', 'pub fn bad() { store.commit_ops_with_outcome(a, b, c); }\n', true],
      ['crates/daemon/src/bad_empty_many.rs', 'kernel-daemon', 'pub fn bad() { store.commit_scoped_ops_checked_many(a, ops, &[]); }\n', true],
      ['crates/app/src/bad_app_outcome_empty.rs', 'kernel-app', 'pub fn bad() {\n  store.commit_scoped_ops_checked_many_with_outcome(\n    actor(),\n    ops,\n    &vec![],\n  );\n}\n', true],
      ['crates/app/src/bad_ufcs.rs', 'kernel-app', 'pub fn bad() { Store::commit_ops(&store, a, b, ops); }\n', true],
      ['crates/daemon/src/bad_macro.rs', 'kernel-daemon', 'pub fn bad() { tokio::select! { _ = fut => { store.commit_ops(a, b, ops); } } }\n', true],
      ['crates/daemon/src/ok_checked.rs', 'kernel-daemon', 'pub fn ok() {\n  store.commit_ops_checked(actor(), Some(&s), ops, &chk);\n  store.commit_scoped_ops_checked_many(actor(), ops, &[chk]);\n  edits::commit_ops(&store, change, &chk);\n}\n#[cfg(test)]\nmod tests {\n  fn t() { store.commit_ops(a, b, ops); }\n}\n', false],
      ['crates/store/src/ignored_root.rs', 'kernel-store', 'pub fn ok_store() { self.commit_ops(a, b, ops); }\n', false],
    ];
    for (const [relFile, pkgName, code, shouldFail] of commitCases) {
      const fpath = path.join(tmp, `commit_${relFile.replace(/[^a-z0-9]/gi, '_')}.rs`);
      fs.writeFileSync(fpath, code, 'utf8');
      const res = JSON.parse(execFileSync(binPath, ['check-snippet', relFile, fpath], { encoding: 'utf8' }));
      const errs = evaluateAstReport(
        makeAstReport({
          unchecked_commit_calls: (res.unchecked_commit_calls || []).map((c) => ({ ...c, package: pkgName })),
        }),
        commitContract
      );
      if (shouldFail) {
        assertHasCode(errs, 'ARCH-E029', `unchecked commit ${relFile}`);
      } else {
        assertClean(errs, `valid commit ${relFile}`);
      }
    }
    const staleCommitContract = structuredClone(commitContract);
    staleCommitContract.unchecked_commit_ops.allowed_files = { 'crates/daemon/src/nonexistent.rs': 'stale' };
    assertHasCode(
      evaluateAstReport(makeAstReport(), staleCommitContract),
      'ARCH-E029',
      'stale unchecked_commit_ops.allowed_files'
    );

    // Raw covered_frontier reads/destructuring (ARCH-E046) & source-level fs::rename (ARCH-E047) canaries
    const frontierAndRenameContract = {
      packages: {
        active: {
          'kernel-core': { layer: 'L0-foundation', dir_rel: 'crates/core' },
          'kernel-store': { layer: 'L0-storage', dir_rel: 'crates/store' },
          'kernel-sync': { layer: 'L1-engine', dir_rel: 'crates/sync' },
        },
      },
      module_graph_baseline: { max_unresolved_refs: 0, cyclic_edges: {} },
      allowed_include_macros: [],
      raw_covered_frontier_reads: {
        rule: 'ARCH-E046',
        title: 'Raw covered_frontier Guard',
        sole_owner: 'frontier.rs',
        replacement: 'Use FrontierState APIs',
        scan_roots: ['crates/store/src', 'crates/sync/src'],
        allowed_files: { 'crates/store/src/frontier.rs': 'owner' },
      },
      raw_fs_rename_source_guard: {
        rule: 'ARCH-E047',
        title: 'Source fs::rename Guard',
        sole_owner: 'atomic_fs.rs',
        replacement: 'Use atomic_write_bytes',
        scan_roots: ['crates/core/src', 'crates/store/src', 'crates/sync/src'],
        allowed_files: { 'crates/core/src/atomic_fs.rs': 'owner' },
      },
    };
    const badSourceGuardFile = path.join(tmp, 'bad_source_guard.rs');
    fs.writeFileSync(
      badSourceGuardFile,
      [
        '#[cfg(windows)]',
        'pub fn win_rename() { let _ = std::fs::rename("a", "b"); }',
        'pub fn sneak_destructure(m: M) { let M { covered_frontier: cf, .. } = m; let _ = cf; }',
      ].join('\n'),
      'utf8'
    );
    const sgOut = JSON.parse(
      execFileSync(binPath, ['check-snippet', 'crates/sync/src/rogue.rs', badSourceGuardFile], { encoding: 'utf8' })
    );
    const sgErrs = evaluateAstReport(
      makeAstReport({
        raw_covered_frontier_sites: [
          { package: 'kernel-store', file: 'crates/store/src/frontier.rs', item_path: 'kernel_store::frontier::ok', field: 'covered_frontier', kind: 'field_access', line: 1 },
          ...(sgOut.raw_covered_frontier_sites || []).map((s) => ({ ...s, package: 'kernel-sync' })),
        ],
        raw_fs_rename_sites: [
          { package: 'kernel-core', file: 'crates/core/src/atomic_fs.rs', item_path: 'kernel_core::atomic_fs::ok', callee: 'fs::rename', line: 1 },
          ...(sgOut.raw_fs_rename_sites || []).map((s) => ({ ...s, package: 'kernel-sync' })),
        ],
      }),
      frontierAndRenameContract
    );
    assertHasCode(sgErrs, 'ARCH-E046', 'raw covered_frontier destructure in sync');
    assertHasCode(sgErrs, 'ARCH-E047', 'uncompiled #[cfg(windows)] fs::rename in sync');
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
      'web-ui/src/components/markdown/sharedMd.ts',
      'export function renderMd(s: string) { return s; }\n'
    );
    write(
      'web-ui/src/components/beta/betaUtil.ts',
      'export interface BetaShape { id: string; }\nexport function betaHelper() { return 42; }\n'
    );
    write(
      'web-ui/src/components/alpha/alphaGood.ts',
      "import type { BetaShape } from '../beta/betaUtil';\nexport { type BetaShape } from '../beta/betaUtil';\nimport { renderMd } from '../markdown/sharedMd';\nexport function alphaGood(b: BetaShape) { return renderMd(b.id); }\n"
    );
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
        shared_component_domains: ['markdown'],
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
      'web-ui/src/lib/api/BadApiPanel.tsx',
      [
        "import { api } from '../api';",
        'export function BadApiPanel() {',
        '  return api.req("/raw-api-tsx");',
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
    // Cross-feature runtime imports (static & dynamic) MUST fail ARCH-E048!
    write(
      'web-ui/src/components/alpha/badCrossFeature.ts',
      [
        "import { betaHelper } from '../beta/betaUtil';",
        'export async function badCross() {',
        '  const dyn = await import("../beta/betaUtil");',
        '  return betaHelper() + dyn.betaHelper();',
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
    assertHasCode(
      bad.errors.filter((e) => e.includes('BadApiPanel.tsx')),
      'ARCH-E037',
      'bare api call in API-layer TSX file'
    );
    assertHasCode(bad.errors, 'ARCH-E039', 'shadowed local getActiveSpace fake');
    assertHasCode(
      bad.errors.filter((e) => e.includes('badCrossFeature.ts')),
      'ARCH-E048',
      'cross-feature runtime import alpha -> beta'
    );
    if ((bad.stats.featureCrossImports || 0) < 2) {
      throw new Error(`SELF-TEST FAILED (ARCH-E048 stats): expected >= 2 cross-feature imports (static + dynamic), got ${bad.stats.featureCrossImports}`);
    }

    // Independent .tsx raw api ban: verify BOTH contract-level diagnostic AND caller-level provenance on the .tsx file!
    const badTsxContract = structuredClone(contract);
    badTsxContract.webui_boundaries.raw_api_owners.push('web-ui/src/components/BadBypass.tsx');
    badTsxContract.webui_boundaries.legacy_tsx_api_callers.push('web-ui/src/components/BadDynApi.tsx');
    const badTsxRes = evaluateWebUiBoundaries(tmp, badTsxContract, { tsRootDir: rootDir });
    assertHasCode(
      badTsxRes.errors.filter((e) => e.startsWith('[ARCH-E037] web-ui/src/components/BadBypass.tsx')),
      'ARCH-E037',
      '.tsx mislisted in raw_api_owners fails caller-level ARCH-E037 on BadBypass.tsx'
    );
    assertHasCode(
      badTsxRes.errors.filter((e) => e.startsWith('[ARCH-E037] architecture/contract.json') && e.includes('BadBypass.tsx')),
      'ARCH-E037',
      '.tsx mislisted in raw_api_owners also emits contract-level ARCH-E037'
    );
    assertHasCode(
      badTsxRes.errors.filter((e) => e.startsWith('[ARCH-E037] web-ui/src/components/BadDynApi.tsx')),
      'ARCH-E037',
      '.tsx mislisted in legacy_tsx_api_callers fails caller-level ARCH-E037 on BadDynApi.tsx'
    );
    assertHasCode(
      badTsxRes.errors.filter((e) => e.startsWith('[ARCH-E038] architecture/contract.json') && e.includes('BadDynApi.tsx')),
      'ARCH-E038',
      'non-empty legacy_tsx_api_callers emits contract-level ARCH-E038'
    );

    assertHasCode(evaluateDocsPaths(tmp, contract), 'ARCH-E040', 'broken Markdown link + /tmp/ path');
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

export function runArchGuardSelfTest(rootDir) {
  testCargoTomlAndSchema(rootDir);
  testAstAndRealArchCheckBinary(rootDir);
  testClippyStreamCompletenessAndSpanOwnership();
  testTypeScriptBoundaries(rootDir);
  console.log(
    'ARCH-GUARD SELF-TEST PASSED (TOML comments, schema ceilings, Cargo dep-rename/unlisted, syn cfg/stmt/r#allow/dispatch/include/test-path, Clippy artifact completeness, TS ns.api/w.fetch/Reflect/dynamic-import/canonical-guard canaries verified).'
  );
}
