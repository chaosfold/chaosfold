// Deterministic architecture map Markdown generator, interactive HTML cockpit renderer,
// and compact agent `inspect` formatter. Renders OBSERVED Cargo metadata edges,
// derives cockpit nodes dynamically from inventory, and labels contract-verified counts explicitly.
import { matchBehavioralBindingPath } from '../workspace-inventory.mjs';

function escapeHtml(str) {
  return String(str ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function summarizeCapabilities(contract) {
  const rows = [];
  for (const [rule, spec] of Object.entries(contract.capability_ops || {})) {
    const owners = spec.owners || [];
    const ephemeral = spec.classified_ephemeral_owners || [];
    const legacy = spec.legacy_sites || [];
    const sumSites = (arr) => arr.reduce((acc, x) => acc + (x.expected_sites || 0), 0);
    rows.push({
      rule,
      title: spec.title,
      soleOwner: spec.sole_owner,
      replacement: spec.replacement,
      methods: spec.clippy_methods || [],
      ownerEntries: owners.length,
      ownerSites: sumSites(owners),
      ephemeralEntries: ephemeral.length,
      ephemeralSites: sumSites(ephemeral),
      legacyEntries: legacy.length,
      legacySites: sumSites(legacy),
      totalSites: sumSites(owners) + sumSites(ephemeral) + sumSites(legacy),
      entries: [
        ...owners.map((e) => ({ ...e, tier: 'owner', rule })),
        ...ephemeral.map((e) => ({ ...e, tier: 'ephemeral', rule })),
        ...legacy.map((e) => ({ ...e, tier: 'legacy', rule })),
      ],
    });
  }
  return rows;
}

function extractObservedInternalEdges(inventory) {
  const wsNames = new Set((inventory.packages || []).map((p) => p.name));
  const byPkg = {};
  for (const pkg of inventory.packages || []) {
    const normal = new Set();
    const dev = new Set();
    const build = new Set();
    for (const d of pkg.dependencies || []) {
      if (!wsNames.has(d.name)) continue;
      if (d.kind === 'dev') dev.add(d.name);
      else if (d.kind === 'build') build.add(d.name);
      else normal.add(d.name);
    }
    byPkg[pkg.name] = {
      normal: [...normal].sort(),
      dev: [...dev].sort(),
      build: [...build].sort(),
    };
  }
  return byPkg;
}

export function renderArchitectureMap(inventory, ast, tsStats, contract) {
  const lines = [];
  const active = contract.packages?.active || {};
  const planned = contract.packages?.planned || {};
  const observedEdges = extractObservedInternalEdges(inventory);
  const pkgNames = (inventory.packages || []).map((p) => p.name).sort();
  const caps = summarizeCapabilities(contract);
  const totalCapSites = caps.reduce((a, r) => a + r.totalSites, 0);
  const totalLegacySites = caps.reduce((a, r) => a + r.legacySites, 0);

  const mgByPkg = new Map((ast.module_graphs || []).map((m) => [m.package, m]));
  const totalCyclicEdges = (ast.module_graphs || []).reduce((a, m) => a + (m.cyclic_edges?.length || 0), 0);

  lines.push('# Chaosfold Compiler-Enforced Architecture Map');
  lines.push('');
  lines.push('> Auto-generated deterministically from observed Cargo metadata (`scripts/workspace-inventory.mjs`), `tools/arch-check` (`syn` AST), the TypeScript `TypeChecker`, and `architecture/contract.json`.');
  lines.push('> Never hand-edit this file. Regenerate via `node scripts/arch-guard.mjs generate-map` and verify via `node scripts/arch-guard.mjs check-map`.');
  lines.push('');
  lines.push('## 1. Global Snapshot');
  lines.push('');
  lines.push('| Dimension | Status / Count | Provenance & Authority Gate |');
  lines.push('|---|---:|---|');
  lines.push(`| Workspace packages | ${inventory.packages.length} (${inventory.packages.filter((p) => p.kind === 'prod').length} prod, ${inventory.packages.filter((p) => p.kind !== 'prod').length} tooling) | **[Observed]** \`cargo metadata --locked\` via \`scripts/workspace-inventory.mjs\` |`);
  lines.push(`| Contract capability call sites | ${totalCapSites} declared (${totalLegacySites} legacy debt) | **[Declared]** verified in \`arch-guard check\` via \`clippy.toml\` + \`--force-warn clippy::disallowed_methods\` |`);
  lines.push(`| Intra-crate cyclic module edges | ${totalCyclicEdges} | **[Observed]** \`tools/arch-check\` Tarjan SCC exact edge set |`);
  lines.push(`| Web UI static boundary graph | ${tsStats.valueCycles} cycles, ${tsStats.reverseLayerEdges ?? 0} reverse edges, ${tsStats.prodToTestImports ?? 0} prod->test, ${tsStats.featureCrossImports ?? 0} cross-feature, ${tsStats.legacyTsxApiCallers.length} legacy TSX | **[Observed]** TypeScript \`TypeChecker\` |`);
  lines.push(`| Production lint escapes / exhaustiveness gaps | ${(ast.lint_escapes || []).length} / ${(ast.exhaustiveness_violations || []).length} | **[Observed]** \`tools/arch-check\` (\`cfg_eval\` + \`exhaustiveness\`) |`);
  lines.push('');

  lines.push('## 2. Observed Rust Workspace Topology (`[compiler-confirmed]` from Cargo metadata)');
  lines.push('');
  lines.push('```mermaid');
  lines.push('flowchart BT');
  for (const name of pkgNames) {
    const info = active[name] || { layer: 'unclassified' };
    const id = name.replace(/-/g, '_');
    lines.push(`  ${id}["${name} (${info.layer})"]`);
  }
  for (const from of pkgNames) {
    const fromId = from.replace(/-/g, '_');
    const obs = observedEdges[from] || { normal: [], dev: [], build: [] };
    for (const to of obs.normal) {
      lines.push(`  ${fromId} --> ${to.replace(/-/g, '_')}`);
    }
    for (const to of obs.dev) {
      lines.push(`  ${fromId} -. dev .-> ${to.replace(/-/g, '_')}`);
    }
    for (const to of obs.build) {
      lines.push(`  ${fromId} -. build .-> ${to.replace(/-/g, '_')}`);
    }
  }
  lines.push('```');
  lines.push('');
  lines.push('| Crate | Layer | Path | Exclusive External Deps Owned | Role |');
  lines.push('|---|---|---|---|---|');
  const ownedExtByPkg = new Map();
  for (const [ext, spec] of Object.entries(contract.exclusive_deps || {})) {
    for (const o of spec.owners || []) {
      if (!ownedExtByPkg.has(o)) ownedExtByPkg.set(o, []);
      ownedExtByPkg.get(o).push(ext);
    }
    for (const t of spec.temporary_owners || []) {
      if (!ownedExtByPkg.has(t.package)) ownedExtByPkg.set(t.package, []);
      ownedExtByPkg.get(t.package).push(`${ext} (temp:${t.remove_in_wave})`);
    }
  }
  for (const name of pkgNames) {
    const info = active[name] || { layer: 'unclassified', dir_rel: '?', role: '' };
    const exts = (ownedExtByPkg.get(name) || []).sort().join(', ') || '—';
    lines.push(`| \`${name}\` | \`${info.layer}\` | \`${info.dir_rel}\` | ${exts} | ${info.role} |`);
  }
  lines.push('');
  if (Object.keys(planned).length > 0) {
    lines.push('**Planned Workspace Crates (Roadmap)**:');
    for (const [name, info] of Object.entries(planned).sort()) {
      lines.push(`- \`${name}\` (${info.planned_wave}, \`${info.layer}\`): ${info.role}`);
    }
    lines.push('');
  }

  lines.push('## 3. Single-Owner Capability Matrix (`[contract-declared, Clippy & syn-AST verified in check]`)');
  lines.push('');
  lines.push('| Rule | Capability | Sole Authoritative Owner | Owners | Ephemeral | Legacy Debt |');
  lines.push('|---|---|---|---:|---:|---:|');
  for (const row of caps) {
    lines.push(`| \`${row.rule}\` | ${row.title} | ${row.soleOwner} | ${row.ownerSites} | ${row.ephemeralSites} | ${row.legacySites} |`);
  }
  for (const [variant, spec] of Object.entries(contract.closed_variant_factories || {})) {
    const sites = (spec.allowed_factories || []).reduce((acc, x) => acc + (x.expected_sites || 0), 0);
    lines.push(`| \`${spec.rule || 'ARCH-E028'}\` | ${spec.title || variant} | ${spec.sole_owner} | ${sites} | 0 | 0 |`);
  }
  if (contract.unchecked_commit_ops) {
    const spec = contract.unchecked_commit_ops;
    const allowedCount = Object.keys(spec.allowed_files || {}).length;
    lines.push(
      `| \`${spec.rule || 'ARCH-E029'}\` | ${spec.title || 'Unchecked Store::commit_* CAS Guard'} (syn-AST) | ${spec.sole_owner} | ${allowedCount} | 0 | 0 |`
    );
  }
  if (contract.op_payload_classification) {
    const spec = contract.op_payload_classification;
    const totalClassified =
      Object.keys(contract.closed_variant_factories || {}).length +
      Object.keys(spec.unrestricted_variants || {}).length;
    lines.push(
      `| \`${spec.rule || 'ARCH-E045'}\` | ${spec.title || 'Exhaustive OpPayload Variant Classification'} (syn-AST) | ${spec.sole_owner} | ${totalClassified} | 0 | 0 |`
    );
  }
  if (contract.raw_covered_frontier_reads) {
    const spec = contract.raw_covered_frontier_reads;
    const allowedCount = Object.keys(spec.allowed_files || {}).length;
    lines.push(
      `| \`${spec.rule || 'ARCH-E046'}\` | ${spec.title || 'Raw covered_frontier Read/Destructure Guard'} (syn-AST) | ${spec.sole_owner} | ${allowedCount} | 0 | 0 |`
    );
  }
  if (contract.raw_fs_rename_source_guard) {
    const spec = contract.raw_fs_rename_source_guard;
    const allowedCount = Object.keys(spec.allowed_files || {}).length;
    lines.push(
      `| \`${spec.rule || 'ARCH-E047'}\` | ${spec.title || 'Source-Level fs::rename Cross-Platform Guard'} (syn-AST) | ${spec.sole_owner} | ${allowedCount} | 0 | 0 |`
    );
  }
  lines.push('');
  lines.push('### Legacy Capability Debt Ledger (Ratcheted to Shrink Only)');
  lines.push('');
  lines.push('| Rule | Target Wave | File | Item | Callee | Sites |');
  lines.push('|---|---|---|---|---|---:|');
  for (const row of caps) {
    for (const e of row.entries.filter((x) => x.tier === 'legacy')) {
      lines.push(`| \`${row.rule}\` | \`${e.remove_in_wave || 'tbd'}\` | \`${e.file}\` | \`${e.item}\` | \`${e.callee}\` | ${e.expected_sites} |`);
    }
  }
  lines.push('');

  lines.push('## 4. Intra-Crate Module SCC Debt Ledger (`[source-inferred]` via `tools/arch-check`)');
  lines.push('');
  lines.push('| Package | Top Modules | Cyclic Edges (Observed) | Non-Trivial SCCs | Unresolved Refs |');
  lines.push('|---|---:|---:|---|---:|');
  for (const name of pkgNames) {
    const mg = mgByPkg.get(name);
    if (!mg) continue;
    const sccDesc =
      (mg.sccs || []).length === 0
        ? 'none (acyclic)'
        : mg.sccs.map((c) => `${c.length}-mod SCC: ${c.join(', ')}`).join('; ');
    lines.push(`| \`${name}\` | ${(mg.top_modules || []).length} | ${(mg.cyclic_edges || []).length} | ${sccDesc} | ${(mg.unresolved_refs || []).length} |`);
  }
  lines.push('');

  lines.push('## 5. Web UI 5-Layer Topology (`[observed]` via TypeScript `TypeChecker`)');
  lines.push('');
  lines.push(
    `Strict unidirectional value-import order: \`${(contract.webui_boundaries?.layer_order || []).join(' -> ')}\` ` +
      `(observed: ${tsStats.valueCycles} cycles, ${tsStats.reverseLayerEdges ?? 0} reverse edges, ${tsStats.prodToTestImports ?? 0} prod->test imports, ${tsStats.featureCrossImports ?? 0} cross-feature imports; shared component domains: \`${(contract.webui_boundaries?.shared_component_domains || []).join(', ') || 'none'}\`; independent \`.tsx\` raw-API ban enforced).`
  );
  lines.push('');
  lines.push('| Layer | Boundary Owners / Policy |');
  lines.push('|---|---|');
  const layerNotes = {
    types: 'Pure TypeScript domain contracts (`web-ui/src/types.ts`, `web-ui/src/types/`).',
    lib: 'Pure UI utilities & race/draft guards (`useDraftSaveGuard`, `useLatestRequest`).',
    api: `Sole owners of \`fetch\` (${(contract.webui_boundaries.fetch_owners || []).map((f) => `\`${f}\``).join(', ')}) and \`EventSource\` (${(contract.webui_boundaries.sse_owners || []).map((f) => `\`${f}\``).join(', ')}); external callers must import \`${contract.webui_boundaries.api_barrel}\`.`,
    components: `React views & guarded feature hooks (${(contract.webui_boundaries.raw_api_owners || []).length} registered \`.ts\` API hooks; \`.tsx\` views permanently banned from raw \`api\`; sibling feature slices isolated under \`ARCH-E048\`).`,
    app: 'Top-level application shell, daemon session orchestration, and entrypoint (`App.tsx`, `main.tsx`, `web-ui/src/app/`).',
  };
  for (const layer of contract.webui_boundaries?.layer_order || []) {
    lines.push(`| \`${layer}\` | ${layerNotes[layer] || ''} |`);
  }
  lines.push('');

  lines.push('## 6. Agent & Maintainer Commands');
  lines.push('');
  lines.push('- Full verification gate: `node scripts/arch-guard.mjs check`');
  lines.push('- Governance canary self-test: `node scripts/arch-guard.mjs --self-test`');
  lines.push('- Inspect local neighborhood before editing: `node scripts/arch-guard.mjs inspect <crate|file|ARCH-E0XX>`');
  lines.push('- Open interactive HTML Architecture Cockpit: `node scripts/arch-guard.mjs view`');
  lines.push('');
  return lines.join('\n');
}

export function formatInspectReport(target, inventory, ast, tsStats, contract) {
  const active = contract.packages?.active || {};
  const observedEdges = extractObservedInternalEdges(inventory);
  const lines = [];

  if (contract.capability_ops?.[target]) {
    const spec = contract.capability_ops[target];
    lines.push(`=== INSPECT RULE ${target}: ${spec.title} [compiler-confirmed] ===`);
    lines.push(`Sole Owner:   ${spec.sole_owner}`);
    lines.push(`Replace With: ${spec.replacement}`);
    lines.push(`Methods:      ${(spec.clippy_methods || []).join(', ')}`);
    lines.push(`Owners (${(spec.owners || []).length}):`);
    for (const e of (spec.owners || []).slice(0, 8)) {
      lines.push(`  - ${e.file} :: ${e.item} [${e.callee} x${e.expected_sites}]`);
    }
    if ((spec.owners || []).length > 8) lines.push(`  ... (+${spec.owners.length - 8} more owners)`);
    lines.push(`Ephemeral (${(spec.classified_ephemeral_owners || []).length}), Legacy (${(spec.legacy_sites || []).length}):`);
    for (const e of (spec.legacy_sites || []).slice(0, 6)) {
      lines.push(`  - [legacy ${e.remove_in_wave || 'tbd'}] ${e.file} :: ${e.item} [${e.callee} x${e.expected_sites}]`);
    }
    return lines.join('\n');
  }

  const closedMatches = Object.entries(contract.closed_variant_factories || {}).filter(
    ([variant, spec]) => (spec.rule || 'ARCH-E028') === target || variant === target
  );
  if (closedMatches.length > 0) {
    for (const [variant, spec] of closedMatches) {
      lines.push(`=== INSPECT RULE ${spec.rule || 'ARCH-E028'}: ${spec.title} (${variant}) [syn-AST confirmed] ===`);
      lines.push(`Sole Owner:   ${spec.sole_owner}`);
      lines.push(`Replace With: ${spec.replacement}`);
      lines.push(`Allowed Factories (${(spec.allowed_factories || []).length}):`);
      for (const e of spec.allowed_factories || []) {
        lines.push(`  - ${e.file} :: ${e.item} [x${e.expected_sites}] — ${e.purpose}`);
      }
    }
    return lines.join('\n');
  }

  for (const [keyName, defaultRule] of [
    ['unchecked_commit_ops', 'ARCH-E029'],
    ['raw_covered_frontier_reads', 'ARCH-E046'],
    ['raw_fs_rename_source_guard', 'ARCH-E047'],
  ]) {
    const spec = contract[keyName];
    if (spec && ((spec.rule || defaultRule) === target || target === keyName)) {
      lines.push(`=== INSPECT RULE ${spec.rule || defaultRule}: ${spec.title} [syn-AST confirmed] ===`);
      lines.push(`Sole Owner:   ${spec.sole_owner}`);
      lines.push(`Replace With: ${spec.replacement}`);
      lines.push(`Scan Roots:   ${(spec.scan_roots || []).join(', ')}`);
      const allowed = Object.entries(spec.allowed_files || {});
      lines.push(`Allowed Files (${allowed.length}):`);
      for (const [file, reason] of allowed) {
        lines.push(`  - ${file} — ${reason}`);
      }
      return lines.join('\n');
    }
  }
  if (
    contract.op_payload_classification &&
    ((contract.op_payload_classification.rule || 'ARCH-E045') === target || target === 'op_payload_classification')
  ) {
    const spec = contract.op_payload_classification;
    lines.push(`=== INSPECT RULE ${spec.rule || 'ARCH-E045'}: ${spec.title} [syn-AST confirmed] ===`);
    lines.push(`Sole Owner:   ${spec.sole_owner}`);
    lines.push(`Replace With: ${spec.replacement}`);
    lines.push(`Closed Variants (${Object.keys(contract.closed_variant_factories || {}).length}): ${Object.keys(contract.closed_variant_factories || {}).sort().join(', ')}`);
    const unres = Object.entries(spec.unrestricted_variants || {});
    lines.push(`Unrestricted Variants (${unres.length}):`);
    for (const [v, reason] of unres) {
      lines.push(`  - ${v} — ${reason}`);
    }
    return lines.join('\n');
  }

  if (target === 'ARCH-E048' || target === 'shared_component_domains') {
    const wb = contract.webui_boundaries || {};
    lines.push('=== INSPECT RULE ARCH-E048: Web UI Feature Slice Horizontal Isolation [compiler-confirmed] ===');
    lines.push(`Shared Domains: [${(wb.shared_component_domains || []).join(', ') || 'none'}]`);
    lines.push(`Cross-Feature:  ${tsStats.featureCrossImports ?? 0} observed violation(s)`);
    lines.push('Policy:         Sibling web-ui/src/components/<domain>/ feature slices may not runtime-import each other unless target domain is listed in shared_component_domains.');
    lines.push('Replace With:   Move shared pure helpers to web-ui/src/lib/ or shared types to web-ui/src/types/ (or use import type).');
    return lines.join('\n');
  }

  const normTarget = String(target || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^\.\//, '')
    .replace(/\/+$/, '');

  const pkgEntry = active[normTarget]
    ? [normTarget, active[normTarget]]
    : Object.entries(active).find(([, v]) => normTarget.startsWith(`${v.dir_rel}/`) || normTarget === v.dir_rel);

  if (pkgEntry) {
    const [pkgName, pkgInfo] = pkgEntry;
    const obs = observedEdges[pkgName] || { normal: [], dev: [], build: [] };
    const mg = (ast.module_graphs || []).find((m) => m.package === pkgName);
    const exts = Object.entries(contract.exclusive_deps || {})
      .filter(([, s]) => (s.owners || []).includes(pkgName) || (s.temporary_owners || []).some((t) => t.package === pkgName))
      .map(([k, s]) => ((s.owners || []).includes(pkgName) ? k : `${k}(temp)`));

    const capHits = [];
    for (const [rule, spec] of Object.entries(contract.capability_ops || {})) {
      for (const [tier, arr] of [
        ['owner', spec.owners || []],
        ['ephemeral', spec.classified_ephemeral_owners || []],
        ['legacy', spec.legacy_sites || []],
      ]) {
        for (const e of arr) {
          if (e.package === pkgName && (normTarget === pkgName || normTarget === pkgInfo.dir_rel || e.file === normTarget)) {
            capHits.push(`[${rule}:${tier}] ${e.file} :: ${e.item} (${e.callee} x${e.expected_sites})`);
          }
        }
      }
    }

    lines.push(`=== INSPECT ${normTarget} -> crate '${pkgName}' (${pkgInfo.layer}) ===`);
    lines.push(`Role:            ${pkgInfo.role}`);
    lines.push(`[compiler-confirmed] Observed normal deps: [${obs.normal.join(', ') || 'none'}]`);
    lines.push(`[compiler-confirmed] Observed dev deps:    [${obs.dev.join(', ') || 'none'}]`);
    lines.push(`[compiler-confirmed] Exclusive ext deps:   [${exts.join(', ') || 'none'}]`);
    lines.push(`[source-inferred]    Intra-crate cycles:   ${(mg?.cyclic_edges || []).length} edge(s), ${(mg?.sccs || []).length} SCC(s)`);
    if (mg && (mg.cyclic_edges || []).length > 0 && mg.edge_sites) {
      const relevantCycles = mg.cyclic_edges.filter((edge) => {
        if (normTarget === pkgName || normTarget === pkgInfo.dir_rel) return true;
        return (mg.edge_sites[edge] || []).some((s) => s.file === normTarget);
      });
      for (const edge of relevantCycles.slice(0, 6)) {
        const sites = mg.edge_sites[edge] || [];
        const matched =
          normTarget === pkgName || normTarget === pkgInfo.dir_rel
            ? sites[0]
            : sites.find((s) => s.file === normTarget) || sites[0];
        if (matched) {
          lines.push(`  - [cycle] ${edge} @ ${matched.file}:${matched.line} (${matched.raw_path})`);
        }
      }
      if (relevantCycles.length > 6) {
        lines.push(`  ... (+${relevantCycles.length - 6} more cyclic edges)`);
      }
    }
    if (capHits.length > 0) {
      lines.push(`[contract-verified]  Authorized capability sites (${capHits.length}):`);
      for (const h of capHits.slice(0, 12)) lines.push(`  - ${h}`);
      if (capHits.length > 12) lines.push(`  ... (+${capHits.length - 12} more)`);
    } else {
      lines.push('[contract-verified]  Authorized capability sites: 0 (use kernel_core::atomic_fs / limits / Store)');
    }
    const bindings = (contract.behavioral_test_bindings || []).filter((b) =>
      (b.match_paths || []).some((mp) =>
        normTarget === pkgName || normTarget === pkgInfo.dir_rel
          ? mp.startsWith(`${pkgInfo.dir_rel}/`) || mp === pkgInfo.dir_rel
          : matchBehavioralBindingPath(normTarget, mp)
      )
    );
    if (bindings.length > 0) {
      lines.push(`[contract-verified]  Behavioral test bindings (${bindings.length}):`);
      for (const b of bindings) {
        const filters = (b.test_filters || []).map((tf) => `${tf.package}::${tf.filter}`).join(', ');
        lines.push(`  - ${b.id} [${b.match_paths.join(', ')}] -> ${filters}`);
      }
    }
    return lines.join('\n');
  }

  if (normTarget.startsWith('web-ui/') || normTarget === 'web-ui') {
    const wb = contract.webui_boundaries;
    const isApiOwner = (wb.raw_api_owners || []).includes(normTarget);
    const isLegacyTsx = (wb.legacy_tsx_api_callers || []).includes(normTarget);
    const guards = wb.required_hook_guards?.[normTarget] || [];
    lines.push(`=== INSPECT WEB-UI ${normTarget} [compiler-confirmed] ===`);
    lines.push(`Layer Order:    ${wb.layer_order.join(' -> ')}`);
    lines.push(`fetch owners:   ${wb.fetch_owners.join(', ')}`);
    lines.push(`SSE owners:     ${wb.sse_owners.join(', ')}`);
    lines.push(`API access:     ${isApiOwner ? 'authorized .ts hook owner' : isLegacyTsx ? 'legacy TSX caller (banned)' : 'must route via guarded .ts hook (.tsx raw api permanently banned)'}`);
    lines.push(`Shared domains: [${(wb.shared_component_domains || []).join(', ') || 'none'}] (ARCH-E048 cross-feature isolation: ${tsStats.featureCrossImports ?? 0} observed)`);
    lines.push(`AST UI guards:  [${guards.join(', ') || 'none required for this file'}]`);
    lines.push(`Workspace Web:  ${tsStats.prodFiles} prod files, ${tsStats.valueCycles} cycles`);
    const webBindings = (contract.behavioral_test_bindings || []).filter((b) =>
      (b.match_paths || []).some((mp) => matchBehavioralBindingPath(normTarget, mp))
    );
    if (webBindings.length > 0) {
      lines.push(`Behavioral bindings (${webBindings.length}):`);
      for (const b of webBindings) {
        const filters = (b.test_filters || []).map((tf) => `${tf.package}::${tf.filter}`).join(', ');
        lines.push(`  - ${b.id} [${b.match_paths.join(', ')}] -> ${filters}`);
      }
    }
    return lines.join('\n');
  }

  const matchedBindings = (contract.behavioral_test_bindings || []).filter(
    (b) =>
      b.id === normTarget ||
      normTarget === 'behavioral_test_bindings' ||
      (b.match_paths || []).some((mp) => matchBehavioralBindingPath(normTarget, mp))
  );
  if (matchedBindings.length > 0) {
    lines.push(`=== INSPECT BEHAVIORAL TEST BINDINGS FOR '${normTarget}' [contract-verified] ===`);
    for (const b of matchedBindings) {
      lines.push(`- ${b.id}:`);
      lines.push(`  Paths:   ${(b.match_paths || []).join(', ')}`);
      lines.push(`  Tests:   ${(b.test_filters || []).map((tf) => `${tf.package}::${tf.filter}`).join(', ')}`);
      lines.push(`  Reason:  ${b.reason}`);
    }
    return lines.join('\n');
  }

  return [
    `No exact crate/file/rule match for '${target}'.`,
    `Try a crate (${Object.keys(active).sort().join(', ')}), a rule (${Object.keys(contract.capability_ops || {}).join(', ')}), or a repo-relative file path.`,
  ].join('\n');
}

export function renderCockpitHtml(inventory, ast, tsStats, contract) {
  const caps = summarizeCapabilities(contract);
  const observedEdges = extractObservedInternalEdges(inventory);
  const dynamicPackages = (inventory.packages || []).map((p) => ({
    name: p.name,
    kind: p.kind,
    dir_rel: p.dir_rel,
    layer: contract.packages?.active?.[p.name]?.layer || 'unclassified',
    role: contract.packages?.active?.[p.name]?.role || '',
  }));

  const payload = {
    inventory_packages: dynamicPackages,
    observed_edges: observedEdges,
    exclusive_deps: contract.exclusive_deps,
    capabilities: caps,
    module_graphs: ast.module_graphs || [],
    webui: {
      layer_order: contract.webui_boundaries?.layer_order || [],
      layers: tsStats.layers || {},
      prodFiles: tsStats.prodFiles || 0,
      valueCycles: tsStats.valueCycles || 0,
      featureCrossImports: tsStats.featureCrossImports || 0,
      sharedComponentDomains: contract.webui_boundaries?.shared_component_domains || [],
      fetchOwners: contract.webui_boundaries?.fetch_owners || [],
      sseOwners: contract.webui_boundaries?.sse_owners || [],
      rawApiOwners: contract.webui_boundaries?.raw_api_owners || [],
      legacyTsxApiCallers: contract.webui_boundaries?.legacy_tsx_api_callers || [],
      requiredGuards: contract.webui_boundaries?.required_hook_guards || {},
    },
    totals: {
      packages: inventory.packages.length,
      rustFiles: ast.files_scanned,
      rustItems: ast.items.length,
      capSites: caps.reduce((a, r) => a + r.totalSites, 0),
      legacyCapSites: caps.reduce((a, r) => a + r.legacySites, 0),
      cyclicEdges: (ast.module_graphs || []).reduce((a, m) => a + (m.cyclic_edges?.length || 0), 0),
      lintEscapes: (ast.lint_escapes || []).length,
      exhaustivenessViolations: (ast.exhaustiveness_violations || []).length,
    },
  };
  const safeJson = JSON.stringify(payload).replace(/</g, '\\u003c').replace(/>/g, '\\u003e');

  return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>Chaosfold Architecture Cockpit</title>
<style>
  :root {
    --bg: #0c1118; --panel: #131b26; --panel-2: #192332; --border: #263447;
    --text: #e6edf5; --muted: #93a4ba; --accent: #4ea8de; --ok: #38b000;
    --warn: #f59e0b; --danger: #ef4444; --purple: #a78bfa;
  }
  * { box-sizing: border-box; }
  body { margin: 0; font-family: ui-sans-serif, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; background: var(--bg); color: var(--text); line-height: 1.5; }
  header { padding: 20px 28px; border-bottom: 1px solid var(--border); background: linear-gradient(135deg, #111926, #0c1118); display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 16px; }
  h1 { margin: 0; font-size: 20px; letter-spacing: -0.02em; }
  .subtitle { color: var(--muted); font-size: 13px; margin-top: 4px; }
  .pill-row { display: flex; flex-wrap: wrap; gap: 8px; }
  .pill { background: var(--panel-2); border: 1px solid var(--border); border-radius: 999px; padding: 4px 12px; font-size: 12px; color: var(--muted); }
  .pill strong { color: var(--text); }
  .pill.ok strong { color: var(--ok); }
  .pill.warn strong { color: var(--warn); }
  main { max-width: 1360px; margin: 0 auto; padding: 24px 28px 60px; display: grid; gap: 22px; }
  .card { background: var(--panel); border: 1px solid var(--border); border-radius: 12px; padding: 18px 20px; }
  .card h2 { margin: 0 0 12px; font-size: 15px; display: flex; align-items: center; justify-content: space-between; gap: 8px; }
  .badge { font-size: 11px; padding: 2px 8px; border-radius: 999px; font-weight: 600; }
  .b-compiler { background: rgba(78,168,222,0.16); color: var(--accent); border: 1px solid rgba(78,168,222,0.35); }
  .b-ast { background: rgba(167,139,250,0.16); color: var(--purple); border: 1px solid rgba(167,139,250,0.35); }
  .b-owner { background: rgba(56,176,0,0.16); color: #7ae582; }
  .b-ephemeral { background: rgba(78,168,222,0.16); color: var(--accent); }
  .b-legacy { background: rgba(245,158,11,0.18); color: var(--warn); }
  .grid-2 { display: grid; grid-template-columns: repeat(auto-fit, minmax(420px, 1fr)); gap: 20px; }
  .controls { display: flex; flex-wrap: wrap; gap: 10px; margin-bottom: 12px; }
  input, select { background: var(--panel-2); color: var(--text); border: 1px solid var(--border); border-radius: 8px; padding: 7px 10px; font-size: 13px; }
  input { flex: 1; min-width: 220px; }
  table { width: 100%; border-collapse: collapse; font-size: 12.5px; }
  th, td { text-align: left; padding: 8px 10px; border-bottom: 1px solid var(--border); vertical-align: top; }
  th { color: var(--muted); font-weight: 600; font-size: 11.5px; text-transform: uppercase; letter-spacing: 0.04em; }
  code { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 11.5px; color: #c7e0f4; }
  .svg-wrap { width: 100%; overflow-x: auto; background: #0a0f16; border: 1px solid var(--border); border-radius: 10px; padding: 10px; }
  .node-box { cursor: pointer; transition: opacity 0.15s; }
  .node-box:hover { opacity: 0.9; }
  .detail-box { margin-top: 12px; padding: 12px 14px; border-radius: 8px; background: var(--panel-2); border: 1px solid var(--border); font-size: 13px; }
  .muted { color: var(--muted); }
  .bar { height: 8px; border-radius: 999px; background: var(--panel-2); overflow: hidden; margin-top: 6px; }
  .bar > span { display: block; height: 100%; background: linear-gradient(90deg, var(--accent), var(--warn)); }
  .edge-list { max-height: 220px; overflow-y: auto; display: flex; flex-wrap: wrap; gap: 6px; margin-top: 8px; }
  .edge-chip { background: var(--panel-2); border: 1px solid var(--border); border-radius: 6px; padding: 3px 8px; font-family: ui-monospace, monospace; font-size: 11px; }
</style>
</head>
<body>
<header>
  <div>
    <h1>Chaosfold Compiler-Enforced Architecture Cockpit</h1>
    <div class="subtitle">Observed Cargo metadata topology, contract-verified Clippy capability spans, syn AST SCCs, and TypeScript TypeChecker layers</div>
  </div>
  <div class="pill-row">
    <span class="pill ok"><strong>${escapeHtml(payload.totals.packages)}</strong> Crates</span>
    <span class="pill ok"><strong>${escapeHtml(payload.totals.rustFiles)}</strong> Rust Prod Files</span>
    <span class="pill ok"><strong>${escapeHtml(payload.totals.capSites)}</strong> Declared Sites</span>
    <span class="pill warn"><strong>${escapeHtml(payload.totals.legacyCapSites)}</strong> Legacy Sites</span>
    <span class="pill warn"><strong>${escapeHtml(payload.totals.cyclicEdges)}</strong> Observed Cyclic Edges</span>
    <span class="pill ok"><strong>${escapeHtml(payload.webui.prodFiles)}</strong> Web UI Files (${escapeHtml(payload.webui.valueCycles)} cycles)</span>
  </div>
</header>
<main>
  <section class="card">
    <h2>1. Observed Rust Workspace Topology <span class="badge b-compiler">compiler-confirmed (Cargo metadata)</span></h2>
    <div class="svg-wrap" id="crate-graph"></div>
    <div class="detail-box" id="crate-detail">Click any crate node above to inspect its layer, observed Cargo edges, exclusive external dependencies, and capability sites.</div>
  </section>

  <section class="card">
    <h2>2. Single-Owner Capability Authority Explorer <span class="badge b-compiler">contract-declared, Clippy-verified</span></h2>
    <div class="controls">
      <input id="cap-search" type="search" placeholder="Filter by file, Rust item, callee, crate, or rule (e.g. ARCH-E010, atomic_fs, rusqlite)..." />
      <select id="cap-rule"><option value="all">All Rules</option></select>
      <select id="cap-tier">
        <option value="all">All Tiers</option>
        <option value="owner">Sole Owners</option>
        <option value="ephemeral">Classified Ephemeral</option>
        <option value="legacy">Legacy Debt</option>
      </select>
    </div>
    <div style="overflow-x:auto">
      <table>
        <thead><tr><th>Rule</th><th>Tier</th><th>Package</th><th>Item / File</th><th>Callee</th><th>Sites</th><th>Purpose</th></tr></thead>
        <tbody id="cap-tbody"></tbody>
      </table>
    </div>
  </section>

  <div class="grid-2">
    <section class="card">
      <h2>3. Intra-Crate Module SCC Debt Heatmap <span class="badge b-ast">source-inferred (syn AST)</span></h2>
      <div id="scc-panel"></div>
    </section>
    <section class="card">
      <h2>4. Web UI 5-Layer Topology &amp; Guard Matrix <span class="badge b-compiler">compiler-confirmed (TS TypeChecker)</span></h2>
      <div id="webui-panel"></div>
    </section>
  </div>
</main>
<script id="arch-data" type="application/json">${safeJson}</script>
<script>
(() => {
  const data = JSON.parse(document.getElementById('arch-data').textContent);
  const esc = (s) => String(s ?? '').replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;');

  // Dynamically group packages from inventory by layer rank
  const layerGroup = (layer) => {
    if (layer.startsWith('L2')) return 0;
    if (layer.startsWith('L1')) return 1;
    if (layer.startsWith('L0')) return 2;
    return 3;
  };
  const groupLabels = ['L2 Frontends & Runtime', 'L1 Engines & Edges', 'L0 Frozen Storage & Core', 'Build-Time Governance & Other'];
  const rows = groupLabels.map((label) => ({ label, pkgs: [] }));
  const pkgByName = {};
  data.inventory_packages.forEach((p) => {
    pkgByName[p.name] = p;
    rows[layerGroup(p.layer)].pkgs.push(p);
  });
  const activeRows = rows.filter((r) => r.pkgs.length > 0);
  const pos = {};
  const W = 1040, rowH = 92;
  activeRows.forEach((row, rIdx) => {
    const y = 30 + rIdx * rowH;
    const step = (W - 220) / Math.max(1, row.pkgs.length);
    row.pkgs.forEach((p, cIdx) => {
      const x = 210 + step * cIdx + step / 2 - 78;
      pos[p.name] = { x, y, w: 156, h: 48 };
    });
  });

  let svg = '<svg viewBox="0 0 ' + W + ' ' + (activeRows.length * rowH + 30) + '" width="100%" height="' + (activeRows.length * rowH + 30) + '">';
  svg += '<defs><marker id="arr" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M0,1 L10,5 L0,9 z" fill="#4ea8de"/></marker></defs>';
  activeRows.forEach((row, rIdx) => {
    const y = 30 + rIdx * rowH;
    svg += '<text x="16" y="' + (y + 28) + '" fill="#93a4ba" font-size="12" font-weight="600">' + esc(row.label) + '</text>';
  });
  Object.entries(data.observed_edges || {}).forEach(([from, spec]) => {
    const a = pos[from]; if (!a) return;
    (spec.normal || []).forEach((to) => {
      const b = pos[to]; if (!b) return;
      svg += '<line x1="' + (a.x + a.w/2) + '" y1="' + (a.y + a.h) + '" x2="' + (b.x + b.w/2) + '" y2="' + b.y + '" stroke="rgba(78,168,222,0.35)" stroke-width="1.5" marker-end="url(#arr)"/>';
    });
  });
  Object.entries(pos).forEach(([name, p]) => {
    const info = pkgByName[name] || {};
    const fill = info.layer.startsWith('L0') ? '#132a1e' : info.layer === 'tooling' ? '#241b35' : '#162436';
    const stroke = info.layer.startsWith('L0') ? '#38b000' : info.layer === 'tooling' ? '#a78bfa' : '#4ea8de';
    svg += '<g class="node-box" data-crate="' + esc(name) + '"><rect x="' + p.x + '" y="' + p.y + '" width="' + p.w + '" height="' + p.h + '" rx="9" fill="' + fill + '" stroke="' + stroke + '" stroke-width="1.5"/>';
    svg += '<text x="' + (p.x + p.w/2) + '" y="' + (p.y + 22) + '" text-anchor="middle" fill="#e6edf5" font-size="12.5" font-weight="700">' + esc(name) + '</text>';
    svg += '<text x="' + (p.x + p.w/2) + '" y="' + (p.y + 38) + '" text-anchor="middle" fill="#93a4ba" font-size="10.5">' + esc(info.layer || '') + '</text></g>';
  });
  svg += '</svg>';
  const graphEl = document.getElementById('crate-graph');
  graphEl.innerHTML = svg;
  graphEl.querySelectorAll('.node-box').forEach((g) => {
    g.addEventListener('click', () => {
      const name = g.getAttribute('data-crate');
      const info = pkgByName[name] || {};
      const edges = (data.observed_edges || {})[name] || { normal: [], dev: [] };
      const mg = (data.module_graphs || []).find((m) => m.package === name);
      const exts = Object.entries(data.exclusive_deps || {})
        .filter(([, s]) => (s.owners || []).includes(name) || (s.temporary_owners || []).some((t) => t.package === name))
        .map(([k, s]) => (s.owners || []).includes(name) ? k : k + ' (temp)');
      document.getElementById('crate-detail').innerHTML =
        '<strong>' + esc(name) + '</strong> <span class="muted">(' + esc(info.dir_rel) + ', ' + esc(info.layer) + ')</span><br/>' +
        esc(info.role) + '<br/>' +
        '<code>observed normal deps:</code> ' + esc((edges.normal || []).join(', ') || 'none') +
        ' &nbsp;|&nbsp; <code>dev deps:</code> ' + esc((edges.dev || []).join(', ') || 'none') +
        ' &nbsp;|&nbsp; <code>exclusive ext:</code> ' + esc(exts.join(', ') || 'none') +
        ' &nbsp;|&nbsp; <code>observed cyclic edges:</code> ' + esc(mg ? mg.cyclic_edges.length : 0);
    });
  });

  const ruleSel = document.getElementById('cap-rule');
  const tierSel = document.getElementById('cap-tier');
  const searchEl = document.getElementById('cap-search');
  const allEntries = [];
  data.capabilities.forEach((c) => {
    const opt = document.createElement('option');
    opt.value = c.rule;
    opt.textContent = c.rule + ' — ' + c.title + ' (' + c.totalSites + ')';
    ruleSel.appendChild(opt);
    c.entries.forEach((e) => allEntries.push(e));
  });
  function renderCaps() {
    const q = searchEl.value.trim().toLowerCase();
    const r = ruleSel.value;
    const t = tierSel.value;
    const filtered = allEntries.filter((e) => {
      if (r !== 'all' && e.rule !== r) return false;
      if (t !== 'all' && e.tier !== t) return false;
      if (q) {
        const hay = (e.rule + ' ' + e.package + ' ' + e.file + ' ' + e.item + ' ' + e.callee + ' ' + e.purpose).toLowerCase();
        if (!hay.includes(q)) return false;
      }
      return true;
    });
    document.getElementById('cap-tbody').innerHTML = filtered.map((e) =>
      '<tr><td><code>' + esc(e.rule) + '</code></td>' +
      '<td><span class="badge b-' + esc(e.tier) + '">' + esc(e.tier) + (e.remove_in_wave ? ' (' + esc(e.remove_in_wave) + ')' : '') + '</span></td>' +
      '<td><code>' + esc(e.package) + '</code></td>' +
      '<td><code>' + esc(e.item) + '</code><br/><span class="muted">' + esc(e.file) + '</span></td>' +
      '<td><code>' + esc(e.callee) + '</code></td>' +
      '<td>' + esc(e.expected_sites) + '</td>' +
      '<td>' + esc(e.purpose) + '</td></tr>'
    ).join('') || '<tr><td colspan="7" class="muted">No matching capability entries.</td></tr>';
  }
  searchEl.addEventListener('input', renderCaps);
  ruleSel.addEventListener('change', renderCaps);
  tierSel.addEventListener('change', renderCaps);
  renderCaps();

  const sccSorted = [...data.module_graphs].sort((a, b) => b.cyclic_edges.length - a.cyclic_edges.length);
  const maxEdges = Math.max(1, ...sccSorted.map((m) => m.cyclic_edges.length));
  document.getElementById('scc-panel').innerHTML = sccSorted.map((m) => {
    const pct = Math.round((m.cyclic_edges.length / maxEdges) * 100);
    const chips = m.cyclic_edges.length > 0
      ? '<div class="edge-list">' + m.cyclic_edges.map((e) => '<span class="edge-chip">' + esc(e.replace(m.package + '::', '')) + '</span>').join('') + '</div>'
      : '<div class="muted" style="font-size:12px;margin-top:4px">Acyclic (0 cyclic edges)</div>';
    return '<div style="margin-bottom:14px"><div><strong>' + esc(m.package) + '</strong> <span class="muted">(' + m.top_modules.length + ' top mods, ' + m.cyclic_edges.length + ' cyclic edges)</span></div><div class="bar"><span style="width:' + pct + '%"></span></div>' + chips + '</div>';
  }).join('');

  const w = data.webui;
  let wHtml = '<div style="margin-bottom:12px">Strict layer order: <code>' + esc(w.layer_order.join(' -> ')) + '</code> &nbsp; (<strong>' + esc(w.valueCycles) + '</strong> value cycles, <strong>' + esc(w.featureCrossImports || 0) + '</strong> cross-feature imports; shared domains: <code>' + esc((w.sharedComponentDomains || []).join(', ') || 'none') + '</code>)</div>';
  wHtml += '<table><thead><tr><th>Layer</th><th>Files</th><th>Policy</th></tr></thead><tbody>';
  const notes = {
    types: 'Pure TypeScript types',
    lib: 'Pure helpers & draft/request guards',
    api: 'Sole fetch (' + w.fetchOwners.length + ') & SSE (' + w.sseOwners.length + ') owners',
    components: w.rawApiOwners.length + ' API hooks + ' + w.legacyTsxApiCallers.length + ' legacy TSX callers',
    app: 'Root shell & daemon session'
  };
  w.layer_order.forEach((l) => {
    wHtml += '<tr><td><code>' + esc(l) + '</code></td><td>' + esc(w.layers[l] || 0) + '</td><td>' + esc(notes[l] || '') + '</td></tr>';
  });
  wHtml += '</tbody></table>';
  wHtml += '<div class="detail-box"><strong>Legacy TSX API Callers (' + w.legacyTsxApiCallers.length + ')</strong><br/>' + w.legacyTsxApiCallers.map((f) => '<code>' + esc(f) + '</code>').join('<br/>') + '</div>';
  document.getElementById('webui-panel').innerHTML = wHtml;
})();
</script>
</body>
</html>
`;
}
