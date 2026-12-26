// Rust governance checks: strict TOML clippy.toml sync, Cargo metadata topology,
// syn AST structural/exhaustiveness/escape/test-ref checks, and fail-closed Clippy
// stream + target-completeness + byte-span capability attribution.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { loadWorkspaceInventory } from '../workspace-inventory.mjs';

const VALID_TARGET_CFGS = new Set(['any', 'unix', 'not(windows)', 'windows', 'macos', 'linux']);
const CLIPPY_REQUIRED_TARGET_KINDS = new Set([
  'lib',
  'rlib',
  'cdylib',
  'dylib',
  'staticlib',
  'proc-macro',
  'bin',
  'custom-build',
]);

export function formatArchDiag({ code, file, line, layer, forbidden, soleOwner, replacement, inspectTarget }) {
  const loc = line ? `${file}:${line}` : file;
  return [
    `[${code}] ${loc}`,
    `  Layer:        ${layer}`,
    `  Forbidden:    ${forbidden}`,
    `  Sole Owner:   ${soleOwner}`,
    `  Replace With: ${replacement}`,
    `  Inspect:      node scripts/arch-guard.mjs inspect ${inspectTarget || code}`,
  ].join('\n');
}

/**
 * Strip `# ...` TOML comments outside quoted strings so commented-out entries
 * can NEVER satisfy clippy.toml synchronization.
 */
export function stripTomlComments(rawText) {
  let out = '';
  let inDouble = false;
  let inSingle = false;
  let i = 0;
  while (i < rawText.length) {
    const ch = rawText[i];
    if (inDouble) {
      out += ch;
      if (ch === '\\' && i + 1 < rawText.length) {
        out += rawText[i + 1];
        i += 2;
        continue;
      }
      if (ch === '"') inDouble = false;
      i++;
      continue;
    }
    if (inSingle) {
      out += ch;
      if (ch === "'") inSingle = false;
      i++;
      continue;
    }
    if (ch === '"') {
      inDouble = true;
      out += ch;
      i++;
      continue;
    }
    if (ch === "'") {
      inSingle = true;
      out += ch;
      i++;
      continue;
    }
    if (ch === '#') {
      while (i < rawText.length && rawText[i] !== '\n') i++;
      continue;
    }
    out += ch;
    i++;
  }
  return out;
}

function extractTomlArrayBody(cleanedToml, keyName) {
  const keyRe = new RegExp(`(?:^|\\n)\\s*${keyName}\\s*=\\s*\\[`, 'm');
  const m = keyRe.exec(cleanedToml);
  if (!m) return null;
  let i = m.index + m[0].length;
  let depth = 1;
  let inDouble = false;
  let inSingle = false;
  const start = i;
  while (i < cleanedToml.length && depth > 0) {
    const ch = cleanedToml[i];
    if (inDouble) {
      if (ch === '\\') { i += 2; continue; }
      if (ch === '"') inDouble = false;
    } else if (inSingle) {
      if (ch === "'") inSingle = false;
    } else if (ch === '"') {
      inDouble = true;
    } else if (ch === "'") {
      inSingle = true;
    } else if (ch === '[') {
      depth++;
    } else if (ch === ']') {
      depth--;
      if (depth === 0) return cleanedToml.slice(start, i);
    }
    i++;
  }
  throw new Error(`Unterminated TOML array for '${keyName}' in clippy.toml`);
}

function parseInlineTableEntries(arrayBody) {
  const entries = [];
  if (!arrayBody) return entries;
  let i = 0;
  while (i < arrayBody.length) {
    while (i < arrayBody.length && /[\s,]/.test(arrayBody[i])) i++;
    if (i >= arrayBody.length) break;
    if (arrayBody[i] === '{') {
      const start = i + 1;
      let depth = 1;
      let inDouble = false;
      let inSingle = false;
      i++;
      while (i < arrayBody.length && depth > 0) {
        const ch = arrayBody[i];
        if (inDouble) {
          if (ch === '\\') { i += 2; continue; }
          if (ch === '"') inDouble = false;
        } else if (inSingle) {
          if (ch === "'") inSingle = false;
        } else if (ch === '"') {
          inDouble = true;
        } else if (ch === "'") {
          inSingle = true;
        } else if (ch === '{') {
          depth++;
        } else if (ch === '}') {
          depth--;
        }
        i++;
      }
      const body = arrayBody.slice(start, i - 1);
      const pathMatch = body.match(/\bpath\s*=\s*"([^"]+)"/);
      const reasonMatch = body.match(/\breason\s*=\s*"([^"]+)"/);
      const allowInvalidMatch = body.match(/\ballow-invalid\s*=\s*(true|false)/);
      if (pathMatch) {
        const reason = reasonMatch ? reasonMatch[1] : '';
        const ruleMatch = reason.match(/^(ARCH-E\d{3})\|/);
        entries.push({
          path: pathMatch[1],
          reason,
          rule: ruleMatch ? ruleMatch[1] : null,
          allowInvalid: allowInvalidMatch ? allowInvalidMatch[1] === 'true' : false,
        });
      }
    } else if (arrayBody[i] === '"') {
      let j = i + 1;
      while (j < arrayBody.length && arrayBody[j] !== '"') {
        if (arrayBody[j] === '\\') j += 2;
        else j++;
      }
      entries.push({ path: arrayBody.slice(i + 1, j), reason: '', rule: null, allowInvalid: false });
      i = j + 1;
    } else {
      i++;
    }
  }
  return entries;
}

export function parseClippyTomlConfig(clippyTomlText) {
  const cleaned = stripTomlComments(clippyTomlText);
  const methodsBody = extractTomlArrayBody(cleaned, 'disallowed-methods');
  const typesBody = extractTomlArrayBody(cleaned, 'disallowed-types');
  return {
    methods: parseInlineTableEntries(methodsBody),
    types: parseInlineTableEntries(typesBody),
  };
}

export function findShadowClippyConfigs(rootDir) {
  const shadows = [];
  const skip = new Set(['.git', 'target', 'node_modules', 'dist']);
  const walk = (dir) => {
    for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
      if (skip.has(ent.name)) continue;
      const full = path.join(dir, ent.name);
      if (ent.isDirectory()) {
        walk(full);
      } else if (ent.isFile() && (ent.name === 'clippy.toml' || ent.name === '.clippy.toml')) {
        const rel = path.relative(rootDir, full).split(path.sep).join('/');
        if (rel !== 'clippy.toml') shadows.push(rel);
      }
    }
  };
  walk(rootDir);
  return shadows.sort();
}

export function verifyClippyTomlSync(clippyTomlText, contract, opts = {}) {
  const errors = [];
  let parsed;
  try {
    parsed = parseClippyTomlConfig(clippyTomlText);
  } catch (err) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E009',
        file: 'clippy.toml',
        layer: 'governance',
        forbidden: `Malformed clippy.toml: ${err.message}`,
        soleOwner: 'clippy.toml',
        replacement: 'Fix TOML syntax in root clippy.toml.',
        inspectTarget: 'clippy.toml',
      })
    );
    return errors;
  }

  if (opts.rootDir) {
    for (const shadow of findShadowClippyConfigs(opts.rootDir)) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E009',
          file: shadow,
          layer: 'governance',
          forbidden: `Shadow Clippy configuration file '${shadow}' overrides root clippy.toml`,
          soleOwner: 'clippy.toml (repo root only)',
          replacement: `Remove '${shadow}'; all Clippy capability rules live strictly in root clippy.toml.`,
          inspectTarget: 'clippy.toml',
        })
      );
    }
  }

  const checkBucket = (tomlEntries, contractField, kindLabel) => {
    const tomlMap = new Map();
    for (const e of tomlEntries) {
      if (tomlMap.has(e.path)) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E009',
            file: 'clippy.toml',
            layer: 'governance',
            forbidden: `Duplicate ${kindLabel} entry '${e.path}' in clippy.toml`,
            soleOwner: 'architecture/contract.json + clippy.toml',
            replacement: 'Keep exactly one entry per governed path synchronized with architecture/contract.json.',
            inspectTarget: 'clippy.toml',
          })
        );
      }
      tomlMap.set(e.path, e);
      if (!e.allowInvalid) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E009',
            file: 'clippy.toml',
            layer: 'governance',
            forbidden: `${kindLabel} entry '${e.path}' missing allow-invalid = true`,
            soleOwner: 'clippy.toml',
            replacement: 'Add allow-invalid = true so crates without optional external deps compile cleanly.',
            inspectTarget: 'clippy.toml',
          })
        );
      }
    }

    const contractMap = new Map();
    for (const [rule, spec] of Object.entries(contract.capability_ops || {})) {
      for (const targetPath of spec[contractField] || []) {
        contractMap.set(targetPath, rule);
        const entry = tomlMap.get(targetPath);
        if (!entry) {
          errors.push(
            formatArchDiag({
              code: 'ARCH-E009',
              file: 'clippy.toml',
              layer: 'governance',
              forbidden: `Contract ${kindLabel} '${targetPath}' (${rule}) missing or commented out in clippy.toml`,
              soleOwner: 'architecture/contract.json <-> clippy.toml',
              replacement: `Ensure active { path = "${targetPath}", reason = "${rule}|...", allow-invalid = true } in clippy.toml.`,
              inspectTarget: rule,
            })
          );
        } else if (entry.rule !== rule) {
          errors.push(
            formatArchDiag({
              code: 'ARCH-E009',
              file: 'clippy.toml',
              layer: 'governance',
              forbidden: `clippy.toml ${kindLabel} '${targetPath}' tagged '${entry.rule || 'none'}' instead of '${rule}'`,
              soleOwner: 'architecture/contract.json <-> clippy.toml',
              replacement: `Prefix reason in clippy.toml with "${rule}|".`,
              inspectTarget: rule,
            })
          );
        }
      }
    }

    for (const [targetPath, entry] of tomlMap.entries()) {
      if (!contractMap.has(targetPath)) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E009',
            file: 'clippy.toml',
            layer: 'governance',
            forbidden: `Unregistered ${kindLabel} entry '${targetPath}' (${entry.rule || 'no rule'}) in clippy.toml`,
            soleOwner: 'architecture/contract.json',
            replacement: 'Register the entry under capability_ops in architecture/contract.json or remove it.',
            inspectTarget: entry.rule || 'clippy.toml',
          })
        );
      }
    }
  };

  checkBucket(parsed.methods, 'clippy_methods', 'disallowed-methods');
  checkBucket(parsed.types, 'clippy_types', 'disallowed-types');
  return errors;
}

/**
 * Validate architecture/contract.json structural schema before running checks.
 */
export function validateContractSchema(contract) {
  const errors = [];
  const activePkgs = contract.packages?.active || {};
  const seenKeys = new Set();

  for (const [rule, spec] of Object.entries(contract.capability_ops || {})) {
    const buckets = [
      ['owners', spec.owners || []],
      ['classified_ephemeral_owners', spec.classified_ephemeral_owners || []],
      ['legacy_sites', spec.legacy_sites || []],
    ];
    for (const [bucketName, list] of buckets) {
      if (!Array.isArray(list)) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E008',
            file: 'architecture/contract.json',
            layer: 'governance',
            forbidden: `capability_ops.${rule}.${bucketName} must be an array`,
            soleOwner: 'architecture/contract.json',
            replacement: 'Provide a valid array of capability site records.',
            inspectTarget: rule,
          })
        );
        continue;
      }
      for (const entry of list) {
        if (typeof entry.expected_sites !== 'number' || !Number.isInteger(entry.expected_sites) || entry.expected_sites <= 0) {
          errors.push(
            formatArchDiag({
              code: 'ARCH-E008',
              file: 'architecture/contract.json',
              layer: 'governance',
              forbidden: `Invalid or missing positive integer expected_sites (${JSON.stringify(entry.expected_sites)}) on ${rule} ${entry.item}`,
              soleOwner: 'architecture/contract.json',
              replacement: 'Set expected_sites to a positive integer.',
              inspectTarget: rule,
            })
          );
        }
        if (
          entry.expected_sites_windows !== undefined &&
          (!Number.isInteger(entry.expected_sites_windows) || entry.expected_sites_windows <= 0)
        ) {
          errors.push(
            formatArchDiag({
              code: 'ARCH-E008',
              file: 'architecture/contract.json',
              layer: 'governance',
              forbidden: `Invalid expected_sites_windows (${JSON.stringify(entry.expected_sites_windows)}) on ${rule} ${entry.item}`,
              soleOwner: 'architecture/contract.json',
              replacement: 'Set expected_sites_windows to a positive integer or omit it.',
              inspectTarget: rule,
            })
          );
        }
        if (!VALID_TARGET_CFGS.has(entry.target_cfg)) {
          errors.push(
            formatArchDiag({
              code: 'ARCH-E008',
              file: 'architecture/contract.json',
              layer: 'governance',
              forbidden: `Unrecognized target_cfg '${entry.target_cfg}' on ${rule} ${entry.item}`,
              soleOwner: 'architecture/contract.json',
              replacement: `Use one of: ${[...VALID_TARGET_CFGS].join(', ')}.`,
              inspectTarget: rule,
            })
          );
        }
        const pkgMeta = activePkgs[entry.package];
        if (!pkgMeta || !entry.file?.startsWith(`${pkgMeta.dir_rel}/`)) {
          errors.push(
            formatArchDiag({
              code: 'ARCH-E008',
              file: 'architecture/contract.json',
              layer: 'governance',
              forbidden: `Mismatched package '${entry.package}' and file '${entry.file}' on ${rule} ${entry.item}`,
              soleOwner: 'architecture/contract.json',
              replacement: 'Ensure entry.file lives inside packages.active[entry.package].dir_rel.',
              inspectTarget: rule,
            })
          );
        }
        const key = `${rule}|${entry.file}|${entry.item}|${entry.callee}`;
        if (seenKeys.has(key)) {
          errors.push(
            formatArchDiag({
              code: 'ARCH-E008',
              file: 'architecture/contract.json',
              layer: 'governance',
              forbidden: `Duplicate capability authorization key: ${key}`,
              soleOwner: 'architecture/contract.json',
              replacement: 'Merge duplicate entries into a single capability record.',
              inspectTarget: rule,
            })
          );
        }
        seenKeys.add(key);
      }
    }
  }

  for (const [variant, spec] of Object.entries(contract.closed_variant_factories || {})) {
    const rule = spec.rule || 'ARCH-E028';
    const seenFactoryKeys = new Set();
    for (const entry of spec.allowed_factories || []) {
      if (typeof entry.expected_sites !== 'number' || !Number.isInteger(entry.expected_sites) || entry.expected_sites <= 0) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E008',
            file: 'architecture/contract.json',
            layer: 'governance',
            forbidden: `Invalid expected_sites on closed_variant_factories.${variant} (${entry.item})`,
            soleOwner: 'architecture/contract.json',
            replacement: 'Set expected_sites to a positive integer.',
            inspectTarget: rule,
          })
        );
      }
      const pkgMeta = activePkgs[entry.package];
      if (!pkgMeta || !entry.file?.startsWith(`${pkgMeta.dir_rel}/`)) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E008',
            file: 'architecture/contract.json',
            layer: 'governance',
            forbidden: `Mismatched package '${entry.package}' and file '${entry.file}' on closed_variant_factories.${variant}`,
            soleOwner: 'architecture/contract.json',
            replacement: 'Ensure entry.file lives inside packages.active[entry.package].dir_rel.',
            inspectTarget: rule,
          })
        );
      }
      const fkey = `${variant}|${entry.file}|${entry.item}`;
      if (seenFactoryKeys.has(fkey)) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E008',
            file: 'architecture/contract.json',
            layer: 'governance',
            forbidden: `Duplicate closed_variant_factories entry: ${fkey}`,
            soleOwner: 'architecture/contract.json',
            replacement: 'Merge duplicate closed_variant_factories entries.',
            inspectTarget: rule,
          })
        );
      }
      seenFactoryKeys.add(fkey);
    }
  }

  for (const [layer, spec] of Object.entries(contract.layer_forbidden_deps || {})) {
    if (!Array.isArray(spec?.deps) || spec.deps.length === 0 || typeof spec?.reason !== 'string') {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E008',
          file: 'architecture/contract.json',
          layer: 'governance',
          forbidden: `Invalid layer_forbidden_deps.${layer} entry (requires non-empty deps array and reason string)`,
          soleOwner: 'architecture/contract.json',
          replacement: 'Provide non-empty deps array and reason string for each layer_forbidden_deps entry.',
          inspectTarget: layer,
        })
      );
    }
  }
  return errors;
}

export function evaluateCargoTopology(inventory, contract) {
  const errors = [];
  const activePkgs = contract.packages?.active || {};
  const workspaceNames = new Set(inventory.packages.map((p) => p.name));
  const seenPkgs = new Set();

  for (const unlisted of inventory.unlisted_manifests || []) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E001',
        file: unlisted,
        layer: 'unclassified',
        forbidden: `Unlisted first-party manifest '${unlisted}' excluded from Cargo workspace`,
        soleOwner: 'Cargo.toml + architecture/contract.json',
        replacement: 'Add the crate to [workspace].members and classify it in architecture/contract.json.',
        inspectTarget: unlisted,
      })
    );
  }

  for (const pkg of inventory.packages) {
    seenPkgs.add(pkg.name);
    const meta = activePkgs[pkg.name];
    if (!meta) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E001',
          file: pkg.manifest_rel,
          layer: 'unclassified',
          forbidden: `Unclassified workspace package '${pkg.name}' (dir=${pkg.dir_rel})`,
          soleOwner: 'architecture/contract.json (packages.active)',
          replacement: 'Register this crate with its layer, kind, and allowed edges in architecture/contract.json.',
          inspectTarget: pkg.name,
        })
      );
      continue;
    }
    if (meta.kind !== pkg.kind || meta.dir_rel !== pkg.dir_rel) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E001',
          file: pkg.manifest_rel,
          layer: meta.layer,
          forbidden: `Package '${pkg.name}' metadata drift (kind=${pkg.kind}, dir=${pkg.dir_rel} vs contract kind=${meta.kind}, dir=${meta.dir_rel})`,
          soleOwner: 'architecture/contract.json (packages.active)',
          replacement: 'Update architecture/contract.json to match Cargo.toml workspace layout.',
          inspectTarget: pkg.name,
        })
      );
    }
  }

  for (const name of Object.keys(activePkgs)) {
    if (!seenPkgs.has(name)) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E001',
          file: 'architecture/contract.json',
          layer: activePkgs[name].layer,
          forbidden: `Stale active package '${name}' no longer exists in Cargo workspace`,
          soleOwner: 'architecture/contract.json (packages.active)',
          replacement: `Remove stale package '${name}' from packages.active.`,
          inspectTarget: name,
        })
      );
    }
  }

  const targetAllowed = contract.crate_edges?.target_allowed || {};
  const tempEdges = contract.crate_edges?.temporary_edges || [];
  const tempEdgeHits = new Set();

  for (const pkg of inventory.packages) {
    const pkgMeta = activePkgs[pkg.name];
    const allowedSpec = targetAllowed[pkg.name];
    if (!allowedSpec) continue;

    for (const dep of pkg.dependencies) {
      // Reject repo-local path dependencies outside workspace members
      if (dep.path && !workspaceNames.has(dep.name) && !dep.path.startsWith('..')) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E001',
            file: pkg.manifest_rel,
            layer: pkgMeta?.layer || 'unknown',
            forbidden: `First-party path dependency '${dep.name}' (${dep.path}) is not a governed workspace member`,
            soleOwner: 'Cargo.toml [workspace].members',
            replacement: 'Include local path crates in [workspace].members and classify them in architecture/contract.json.',
            inspectTarget: pkg.name,
          })
        );
        continue;
      }
      if (!workspaceNames.has(dep.name)) continue;
      const depKind = dep.kind === 'dev' ? 'dev' : dep.kind === 'build' ? 'build' : 'normal';
      const allowedList = allowedSpec[depKind] || [];
      if (allowedList.includes(dep.name)) continue;

      const tempIdx = tempEdges.findIndex(
        (t) => t.from === pkg.name && t.to === dep.name && (t.kind || 'normal') === depKind
      );
      if (tempIdx !== -1) {
        tempEdgeHits.add(tempIdx);
        continue;
      }

      errors.push(
        formatArchDiag({
          code: 'ARCH-E002',
          file: pkg.manifest_rel,
          layer: pkgMeta?.layer || 'unknown',
          forbidden: `Forbidden ${depKind} crate dependency ${pkg.name} -> ${dep.name}${dep.rename ? ` (renamed as '${dep.rename}')` : ''}`,
          soleOwner: 'architecture/contract.json (crate_edges)',
          replacement: `Depend only on allowed ${depKind} crates: [${allowedList.join(', ') || 'none'}].`,
          inspectTarget: pkg.name,
        })
      );
    }
  }

  for (let i = 0; i < tempEdges.length; i++) {
    if (!tempEdgeHits.has(i)) {
      const t = tempEdges[i];
      errors.push(
        formatArchDiag({
          code: 'ARCH-E003',
          file: 'architecture/contract.json',
          layer: 'governance',
          forbidden: `Stale temporary crate edge ${t.from} -> ${t.to} (${t.kind || 'normal'}) no longer present in Cargo`,
          soleOwner: 'architecture/contract.json (crate_edges.temporary_edges)',
          replacement: 'Remove resolved temporary edge to ratchet down architecture debt.',
          inspectTarget: t.from,
        })
      );
    }
  }

  const reportedForbiddenDeps = new Set();
  const exclusiveDeps = contract.exclusive_deps || {};
  for (const [extName, spec] of Object.entries(exclusiveDeps)) {
    const owners = new Set(spec.owners || []);
    const devAllowed = new Set([...(spec.owners || []), ...(spec.dev_allowed || [])]);
    const tempOwners = spec.temporary_owners || [];
    const tempOwnerMap = new Map(tempOwners.map((t) => [t.package, t]));
    const tempOwnerHits = new Set();

    for (const pkg of inventory.packages) {
      const matching = pkg.dependencies.filter((d) => d.name === extName);
      for (const dep of matching) {
        const depKind = dep.kind === 'dev' ? 'dev' : dep.kind === 'build' ? 'build' : 'normal';
        if (depKind === 'dev') {
          if (devAllowed.has(pkg.name) || tempOwnerMap.has(pkg.name)) continue;
        } else {
          if (owners.has(pkg.name)) continue;
          if (tempOwnerMap.has(pkg.name)) {
            tempOwnerHits.add(pkg.name);
            continue;
          }
        }
        reportedForbiddenDeps.add(`${pkg.name}|${depKind}|${extName}`);
        errors.push(
          formatArchDiag({
            code: 'ARCH-E004',
            file: pkg.manifest_rel,
            layer: activePkgs[pkg.name]?.layer || 'unknown',
            forbidden: `Unauthorized ${depKind} dependency on exclusive crate '${extName}' in '${pkg.name}'${dep.rename ? ` (aliased as '${dep.rename}')` : ''}`,
            soleOwner: `[${[...owners].join(', ')}]`,
            replacement: spec.reason,
            inspectTarget: pkg.name,
          })
        );
      }
    }

    for (const t of tempOwners) {
      if (!tempOwnerHits.has(t.package)) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E005',
            file: 'architecture/contract.json',
            layer: 'governance',
            forbidden: `Stale temporary owner '${t.package}' for exclusive dep '${extName}' (no longer in normal/build deps)`,
            soleOwner: 'architecture/contract.json (exclusive_deps)',
            replacement: `Remove '${t.package}' from exclusive_deps.${extName}.temporary_owners to lock in the improvement.`,
            inspectTarget: t.package,
          })
        );
      }
    }
  }

  const layerForbiddenDeps = contract.layer_forbidden_deps || {};
  for (const pkg of inventory.packages) {
    const layer = activePkgs[pkg.name]?.layer;
    const spec = layer ? layerForbiddenDeps[layer] : null;
    if (!spec || !Array.isArray(spec.deps)) continue;
    const forbiddenSet = new Set(spec.deps);
    for (const dep of pkg.dependencies) {
      if (!forbiddenSet.has(dep.name)) continue;
      const depKind = dep.kind === 'dev' ? 'dev' : dep.kind === 'build' ? 'build' : 'normal';
      const dedupKey = `${pkg.name}|${depKind}|${dep.name}`;
      if (reportedForbiddenDeps.has(dedupKey)) continue;
      reportedForbiddenDeps.add(dedupKey);
      errors.push(
        formatArchDiag({
          code: 'ARCH-E004',
          file: pkg.manifest_rel,
          layer,
          forbidden: `Layer '${layer}' forbids ${depKind} dependency '${dep.name}' in '${pkg.name}'${dep.rename ? ` (aliased as '${dep.rename}')` : ''}`,
          soleOwner: `architecture/contract.json (layer_forbidden_deps.${layer})`,
          replacement: spec.reason || `Remove '${dep.name}' from '${pkg.name}'.`,
          inspectTarget: pkg.name,
        })
      );
    }
  }

  return errors;
}

/**
 * Unconditionally let Cargo ensure freshness of chaosfold-arch-check and obtain
 * the authoritative executable path directly from Cargo's JSON artifact output.
 */
export function ensureArchCheckBinary(rootDir) {
  const out = execFileSync(
    'cargo',
    [
      'build',
      '--quiet',
      '--locked',
      '--message-format=json',
      '-p',
      'chaosfold-arch-check',
      '--bin',
      'chaosfold-arch-check',
    ],
    { cwd: rootDir, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 }
  );
  let binPath = null;
  for (const line of out.split(/\r?\n/)) {
    const t = line.trim();
    if (!t.startsWith('{')) continue;
    const msg = JSON.parse(t);
    if (
      msg.reason === 'compiler-artifact' &&
      msg.target?.name === 'chaosfold-arch-check' &&
      Array.isArray(msg.target?.kind) &&
      msg.target.kind.includes('bin') &&
      msg.executable
    ) {
      binPath = msg.executable;
    }
  }
  if (!binPath || !fs.existsSync(binPath)) {
    throw new Error('Failed to locate chaosfold-arch-check executable from cargo build --message-format=json');
  }
  return binPath;
}

export function runArchCheckAst(rootDir, inventory) {
  const binPath = ensureArchCheckBinary(rootDir);
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'cf-arch-ast-'));
  try {
    const invPath = path.join(tmpDir, 'inventory.json');
    fs.writeFileSync(invPath, JSON.stringify(inventory), 'utf8');
    const out = execFileSync(binPath, ['index', '--root', rootDir, '--inventory', invPath], {
      cwd: rootDir,
      encoding: 'utf8',
      maxBuffer: 64 * 1024 * 1024,
    });
    return JSON.parse(out);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

export function evaluateAstReport(ast, contract) {
  const errors = [];
  for (const err of ast.parse_errors || []) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E020',
        file: err.split(':')[0] || 'unknown',
        layer: 'ast',
        forbidden: `Rust AST parse error: ${err}`,
        soleOwner: 'tools/arch-check',
        replacement: 'Fix syntax error so syn AST governance audit can parse the file.',
        inspectTarget: 'ARCH-E020',
      })
    );
  }

  for (const esc of ast.lint_escapes || []) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E021',
        file: esc.file,
        line: esc.line,
        layer: 'rust-ast',
        forbidden: `Production lint/cfg escape '${esc.attr_kind}' (${esc.detail}) in ${esc.item_path}`,
        soleOwner: 'AGENTS.md (zero production allow/expect/cfg_divergence escapes)',
        replacement: 'Decompose or fix the underlying code instead of suppressing compiler/Clippy governance.',
        inspectTarget: esc.file,
      })
    );
  }

  for (const tr of ast.prod_test_file_refs || []) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E027',
        file: tr.file,
        line: tr.line,
        layer: contract.packages?.active?.[tr.package]?.layer || tr.package,
        forbidden: `Production module '${tr.mod_name}' loads test-named file '${tr.path_hint}' without #[cfg(test)]`,
        soleOwner: 'tools/arch-check (production/test file isolation)',
        replacement: 'Gate test modules with #[cfg(test)] or rename production modules away from tests.rs/*_tests.rs/tests/.',
        inspectTarget: tr.file,
      })
    );
  }

  for (const ex of ast.exhaustiveness_violations || []) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E022',
        file: ex.file,
        line: ex.line,
        layer: 'L0-exhaustiveness',
        forbidden: `Non-exhaustive match pattern in '${ex.function_name}': ${ex.reason}`,
        soleOwner: ex.file,
        replacement: 'Match directly on the governed parameter and enumerate every variant/field explicitly.',
        inspectTarget: ex.file,
      })
    );
  }

  const baseline = contract.module_graph_baseline || { max_unresolved_refs: 0, cyclic_edges: {} };
  const maxUnresolved = baseline.max_unresolved_refs ?? 0;
  const baselineCycles = baseline.cyclic_edges || {};
  const seenPackages = new Set();

  for (const mg of ast.module_graphs || []) {
    seenPackages.add(mg.package);
    if ((mg.unresolved_refs || []).length > maxUnresolved) {
      for (const u of mg.unresolved_refs) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E023',
            file: u.file,
            line: u.line,
            layer: contract.packages?.active?.[mg.package]?.layer || mg.package,
            forbidden: `Unresolved intra-crate module reference '${u.raw_path}' in ${mg.package}`,
            soleOwner: 'architecture/contract.json (module_graph_baseline)',
            replacement: 'Use explicit `crate::<module>::...` paths instead of ambiguous imports.',
            inspectTarget: mg.package,
          })
        );
      }
    }

    const allowedEdges = new Set(baselineCycles[mg.package] || []);
    const actualEdges = new Set(mg.cyclic_edges || []);

    for (const edge of [...actualEdges].sort()) {
      if (!allowedEdges.has(edge)) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E024',
            file: contract.packages?.active?.[mg.package]?.dir_rel || mg.package,
            layer: contract.packages?.active?.[mg.package]?.layer || mg.package,
            forbidden: `NEW intra-crate cyclic module edge: ${edge}`,
            soleOwner: 'architecture/contract.json (module_graph_baseline.cyclic_edges)',
            replacement: 'Break the module cycle by extracting shared types downward rather than growing SCC debt.',
            inspectTarget: mg.package,
          })
        );
      }
    }

    for (const edge of [...allowedEdges].sort()) {
      if (!actualEdges.has(edge)) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E025',
            file: 'architecture/contract.json',
            layer: contract.packages?.active?.[mg.package]?.layer || mg.package,
            forbidden: `Stale cyclic edge in baseline (already eliminated!): ${edge}`,
            soleOwner: 'architecture/contract.json (module_graph_baseline.cyclic_edges)',
            replacement: `Remove '${edge}' from module_graph_baseline.cyclic_edges.${mg.package} to lock in the cycle reduction.`,
            inspectTarget: mg.package,
          })
        );
      }
    }
  }

  for (const pkgName of Object.keys(baselineCycles)) {
    if (!seenPackages.has(pkgName) && baselineCycles[pkgName].length > 0) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E025',
          file: 'architecture/contract.json',
          layer: 'governance',
          forbidden: `Stale module_graph_baseline.cyclic_edges entry for unknown package '${pkgName}'`,
          soleOwner: 'architecture/contract.json',
          replacement: `Remove unknown package '${pkgName}' from module_graph_baseline.cyclic_edges.`,
          inspectTarget: pkgName,
        })
      );
    }
  }

  // Exact tokens + cardinality include! audit across ALL macro positions
  const allowedIncludes = contract.allowed_include_macros || [];
  const normTok = (t) => String(t || '').replace(/\s+/g, ' ').trim();
  const incCounts = new Map();
  for (const inc of ast.include_macros || []) {
    const key = `${inc.package}|${inc.file}|${inc.item_path}|${normTok(inc.tokens)}`;
    incCounts.set(key, (incCounts.get(key) || 0) + 1);
    const matched = allowedIncludes.find(
      (a) =>
        a.package === inc.package &&
        a.file === inc.file &&
        a.item_path === inc.item_path &&
        normTok(a.tokens) === normTok(inc.tokens)
    );
    if (!matched) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E026',
          file: inc.file,
          line: inc.line,
          layer: contract.packages?.active?.[inc.package]?.layer || inc.package,
          forbidden: `Unclassified include!(${inc.tokens}) macro in ${inc.item_path}`,
          soleOwner: 'architecture/contract.json (allowed_include_macros)',
          replacement: 'Avoid include!() in production Rust files or register exact audited tokens & count.',
          inspectTarget: inc.file,
        })
      );
    }
  }
  for (const a of allowedIncludes) {
    const key = `${a.package}|${a.file}|${a.item_path}|${normTok(a.tokens)}`;
    const expected = a.expected_count ?? 1;
    const actual = incCounts.get(key) || 0;
    if (actual !== expected) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E026',
          file: 'architecture/contract.json',
          layer: 'governance',
          forbidden: `Include macro count mismatch for ${a.file} (${a.item_path}): expected ${expected}, observed ${actual}`,
          soleOwner: 'architecture/contract.json (allowed_include_macros)',
          replacement: 'Keep allowed_include_macros exact in tokens and expected_count.',
          inspectTarget: a.file,
        })
      );
    }
  }

  // Closed variant construction audit (ARCH-E028): forbid raw governed OpPayload::*Upsert
  // construction outside designated factory functions (pattern matches & #[cfg(test)] ignored).
  const closedFactories = contract.closed_variant_factories || {};
  const observedByVariant = new Map();
  for (const site of ast.variant_constructions || []) {
    if (!observedByVariant.has(site.variant)) observedByVariant.set(site.variant, []);
    observedByVariant.get(site.variant).push(site);
  }
  for (const [variant, spec] of Object.entries(closedFactories)) {
    const rule = spec.rule || 'ARCH-E028';
    const allowedList = spec.allowed_factories || [];
    const allowedMap = new Map(
      allowedList.map((a) => [`${a.package}|${a.file}|${a.item}`, a])
    );
    const counts = new Map();
    for (const site of observedByVariant.get(variant) || []) {
      const key = `${site.package}|${site.file}|${site.item_path}`;
      if (!allowedMap.has(key)) {
        errors.push(
          formatArchDiag({
            code: rule,
            file: site.file,
            line: site.line,
            layer: contract.packages?.active?.[site.package]?.layer || site.package,
            forbidden: `Unauthorized direct ${variant} construction in ${site.item_path}`,
            soleOwner: spec.sole_owner,
            replacement: spec.replacement,
            inspectTarget: variant,
          })
        );
      } else {
        counts.set(key, (counts.get(key) || 0) + 1);
      }
    }
    for (const a of allowedList) {
      const key = `${a.package}|${a.file}|${a.item}`;
      const actual = counts.get(key) || 0;
      if (actual !== a.expected_sites) {
        errors.push(
          formatArchDiag({
            code: rule,
            file: a.file,
            layer: 'governance',
            forbidden: `Closed factory count mismatch for ${variant} in ${a.item}: expected ${a.expected_sites}, observed ${actual}`,
            soleOwner: spec.sole_owner,
            replacement: 'Update closed_variant_factories expected_sites in architecture/contract.json to match observed constructions.',
            inspectTarget: rule,
          })
        );
      }
    }
  }

  return errors;
}

export function runClippySinglePass(rootDir) {
  const env = { ...process.env, KERNEL_REQUIRE_EMBEDDED_UI: '1', CLIPPY_CONF_DIR: rootDir };
  let stdout = '';
  let stderr = '';
  let exitCode = 0;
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
        '-D',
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
      { cwd: rootDir, env, encoding: 'utf8', maxBuffer: 128 * 1024 * 1024 }
    );
  } catch (err) {
    exitCode = typeof err?.status === 'number' ? err.status : 1;
    stdout = String(err?.stdout || '');
    stderr = String(err?.stderr || err?.message || '');
  }
  return { stdout, stderr, exitCode };
}

function isWorkspaceRustPath(relFile) {
  return Boolean(relFile && (relFile.startsWith('crates/') || relFile.startsWith('tools/')));
}

function buildItemIndexByFile(ast) {
  const byFile = new Map();
  for (const item of ast.items || []) {
    if (!byFile.has(item.file)) byFile.set(item.file, []);
    byFile.get(item.file).push(item);
  }
  return byFile;
}

function findInnermostItem(byFile, relFile, byteStart, byteEnd) {
  const list = byFile.get(relFile) || [];
  let best = null;
  for (const item of list) {
    if (item.byte_start <= byteStart && byteEnd <= item.byte_end) {
      if (!best || item.byte_end - item.byte_start < best.byte_end - best.byte_start) {
        best = item;
      }
    }
  }
  return best;
}

function extractRuleAndCallee(msg) {
  const text = String(msg.message || '');
  const childrenText = (msg.children || []).map((c) => String(c.message || '')).join('\n');
  const full = `${text}\n${childrenText}`;
  const ruleMatch = full.match(/\b(ARCH-E\d{3})\|/);
  const calleeMatch = text.match(/`([^`]+)`/);
  return {
    rule: ruleMatch ? ruleMatch[1] : null,
    callee: calleeMatch ? calleeMatch[1] : 'unknown',
    text,
  };
}

function matchesTargetCfg(targetCfg, platform = process.platform) {
  if (targetCfg === 'any') return true;
  if (targetCfg === 'windows') return platform === 'win32';
  if (targetCfg === 'not(windows)' || targetCfg === 'unix') return platform !== 'win32';
  if (targetCfg === 'macos') return platform === 'darwin';
  if (targetCfg === 'linux') return platform === 'linux';
  return false;
}

function expectedSitesForPlatform(entry, platform = process.platform) {
  if (platform === 'win32' && typeof entry.expected_sites_windows === 'number') {
    return entry.expected_sites_windows;
  }
  return entry.expected_sites;
}

function expectedArtifactKeys(inventory) {
  const keys = [];
  if (!inventory?.packages) return keys;
  for (const pkg of inventory.packages) {
    for (const t of pkg.targets || []) {
      const kinds = [...(t.kind || [])].sort();
      if (kinds.some((k) => CLIPPY_REQUIRED_TARGET_KINDS.has(k))) {
        keys.push(`${pkg.id || pkg.name}|${kinds.join(',')}|${t.name}`);
      }
    }
  }
  return keys.sort();
}

export function evaluateClippyStream(clippyJsonText, ast, contract, opts = {}) {
  const platform = opts.platform || process.platform;
  const inventory = opts.inventory || null;
  const errors = [];
  const hits = [];
  const buildFinishedEvents = [];
  let nonJsonLines = 0;
  let malformedJsonLines = 0;
  const seenArtifacts = new Set();
  const byFile = buildItemIndexByFile(ast);

  const lines = String(clippyJsonText || '').split(/\r?\n/);
  for (const rawLine of lines) {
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
    if (msg.reason === 'compiler-artifact' && msg.package_id && msg.target?.name) {
      const kinds = [...(msg.target.kind || [])].sort().join(',');
      seenArtifacts.add(`${msg.package_id}|${kinds}|${msg.target.name}`);
      continue;
    }
    if (msg.reason !== 'compiler-message') continue;
    const inner = msg.message;
    const code = inner?.code?.code;
    if (inner?.level === 'error' && code !== 'clippy::disallowed_methods' && code !== 'clippy::disallowed_types') {
      const primary = (inner.spans || []).find((s) => s.is_primary) || inner.spans?.[0];
      const rel = primary?.file_name ? primary.file_name.replace(/\\/g, '/') : 'workspace';
      errors.push(
        formatArchDiag({
          code: 'ARCH-E017',
          file: rel,
          line: primary?.line_start,
          layer: 'compiler',
          forbidden: `Clippy/rustc error [${code || 'compile'}]: ${inner.message}`,
          soleOwner: 'cargo clippy --workspace',
          replacement: 'Resolve the compiler or Clippy error before architectural checks can pass.',
          inspectTarget: rel,
        })
      );
      continue;
    }
    if (code !== 'clippy::disallowed_methods' && code !== 'clippy::disallowed_types') continue;

    const primary = (inner.spans || []).find((s) => s.is_primary) || inner.spans?.[0];
    if (!primary || !primary.file_name) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E019',
          file: 'unknown',
          layer: 'compiler',
          forbidden: `Missing primary span on disallowed diagnostic: ${inner.message}`,
          soleOwner: 'tools/arch-check span index',
          replacement: 'Ensure Clippy emits a primary file span for every disallowed capability diagnostic.',
          inspectTarget: 'ARCH-E019',
        })
      );
      continue;
    }
    // Never drop a production-target Clippy diagnostic by test filename!
    const relFile = primary.file_name.replace(/\\/g, '/');
    if (!isWorkspaceRustPath(relFile)) continue;

    const { rule, callee, text } = extractRuleAndCallee(inner);
    if (!rule || !contract.capability_ops?.[rule]) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E019',
          file: relFile,
          line: primary.line_start,
          layer: 'governance',
          forbidden: `Unrecognized rule tag in Clippy diagnostic: ${text}`,
          soleOwner: 'clippy.toml <-> architecture/contract.json',
          replacement: 'Tag every disallowed-methods/types reason in clippy.toml with "ARCH-E0XX|...".',
          inspectTarget: 'clippy.toml',
        })
      );
      continue;
    }

    const ownerItem = findInnermostItem(byFile, relFile, primary.byte_start, primary.byte_end);
    if (!ownerItem) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E019',
          file: relFile,
          line: primary.line_start,
          layer: 'ast-span',
          forbidden: `Unmapped Clippy span [${primary.byte_start}..${primary.byte_end}) for ${rule} (${callee})`,
          soleOwner: 'tools/arch-check/src/span_index.rs',
          replacement: 'Extend span_index.rs to index the enclosing Rust item (or fix prod #[path="tests.rs"] escape).',
          inspectTarget: relFile,
        })
      );
      continue;
    }

    hits.push({
      rule,
      callee,
      file: relFile,
      line: primary.line_start,
      package: ownerItem.package,
      item: ownerItem.item_path,
    });
  }

  // Strict stream integrity & exact single build-finished + full target artifact coverage
  if (nonJsonLines > 0 || malformedJsonLines > 0) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E017',
        file: 'clippy-json',
        layer: 'compiler',
        forbidden: `Corrupted Clippy JSON stream (non_json_lines=${nonJsonLines}, malformed_json=${malformedJsonLines})`,
        soleOwner: 'scripts/arch-guard.mjs',
        replacement: 'Ensure cargo clippy --message-format=json stdout contains exclusively valid JSON records.',
        inspectTarget: 'ARCH-E017',
      })
    );
  }
  const buildFinished =
    buildFinishedEvents.length === 1 && buildFinishedEvents[0].success === true ? buildFinishedEvents[0] : null;
  if (!buildFinished) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E017',
        file: 'clippy-json',
        layer: 'compiler',
        forbidden: `Invalid Clippy completion state (events=${JSON.stringify(buildFinishedEvents)})`,
        soleOwner: 'scripts/arch-guard.mjs',
        replacement: 'Require exactly one build-finished event with success=true.',
        inspectTarget: 'ARCH-E017',
      })
    );
    return { errors, hits, buildFinished: null, seenArtifacts: [...seenArtifacts].sort() };
  }

  if (inventory && !opts.skipArtifactCoverageCheck) {
    for (const expectedKey of expectedArtifactKeys(inventory)) {
      if (!seenArtifacts.has(expectedKey)) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E017',
            file: 'clippy-json',
            layer: 'compiler',
            forbidden: `Missing expected workspace compiler-artifact in Clippy stream: ${expectedKey}`,
            soleOwner: 'cargo clippy --workspace --lib --bins',
            replacement: 'Every governed workspace lib/bin/build target must appear in the Clippy JSON stream.',
            inspectTarget: 'ARCH-E017',
          })
        );
      }
    }
  }

  // Validate hits against contract capability_ops
  const hitGroups = new Map();
  for (const h of hits) {
    const key = `${h.rule}|${h.file}|${h.item}|${h.callee}`;
    if (!hitGroups.has(key)) hitGroups.set(key, []);
    hitGroups.get(key).push(h);
  }

  const authorizedKeys = new Map();
  for (const [rule, spec] of Object.entries(contract.capability_ops || {})) {
    const buckets = [
      ['owner', spec.owners || []],
      ['ephemeral', spec.classified_ephemeral_owners || []],
      ['legacy', spec.legacy_sites || []],
    ];
    for (const [tier, list] of buckets) {
      for (const entry of list) {
        const key = `${rule}|${entry.file}|${entry.item}|${entry.callee}`;
        authorizedKeys.set(key, { rule, spec, tier, entry });
      }
    }
  }

  for (const [key, list] of hitGroups.entries()) {
    const first = list[0];
    const auth = authorizedKeys.get(key);
    const spec = contract.capability_ops[first.rule];
    const pkgLayer = contract.packages?.active?.[first.package]?.layer || first.package;
    if (!auth) {
      errors.push(
        formatArchDiag({
          code: first.rule,
          file: first.file,
          line: first.line,
          layer: `${pkgLayer} (${first.package})`,
          forbidden: `${first.callee} inside ${first.item} (${list.length} site(s))`,
          soleOwner: spec.sole_owner,
          replacement: spec.replacement,
          inspectTarget: first.rule,
        })
      );
      continue;
    }
    // Reject observed hits for inactive platform entries!
    if (!matchesTargetCfg(auth.entry.target_cfg, platform)) {
      errors.push(
        formatArchDiag({
          code: first.rule,
          file: first.file,
          line: first.line,
          layer: `${pkgLayer} (${first.package})`,
          forbidden: `Observed hit for ${first.item} (${first.callee}) whose target_cfg='${auth.entry.target_cfg}' is inactive on '${platform}'`,
          soleOwner: 'architecture/contract.json (capability_ops)',
          replacement: `Fix target_cfg on ${first.item} to match its real compilation condition.`,
          inspectTarget: first.rule,
        })
      );
      continue;
    }
    const expected = expectedSitesForPlatform(auth.entry, platform);
    if (list.length > expected) {
      errors.push(
        formatArchDiag({
          code: first.rule,
          file: first.file,
          line: list[list.length - 1].line,
          layer: `${pkgLayer} (${first.package})`,
          forbidden: `${first.callee} in ${first.item} grew from ${expected} to ${list.length} site(s)`,
          soleOwner: spec.sole_owner,
          replacement: spec.replacement,
          inspectTarget: first.rule,
        })
      );
    } else if (list.length < expected) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E018',
          file: 'architecture/contract.json',
          layer: 'governance',
          forbidden: `Stale site count for ${first.rule} ${first.item} (${first.callee}): expected ${expected}, observed ${list.length}`,
          soleOwner: 'architecture/contract.json (capability_ops)',
          replacement: `Lower expected_sites to ${list.length} in architecture/contract.json to lock in the reduction.`,
          inspectTarget: first.rule,
        })
      );
    }
  }

  for (const [key, { rule, entry }] of authorizedKeys.entries()) {
    if (!matchesTargetCfg(entry.target_cfg, platform)) continue;
    if (!hitGroups.has(key)) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E018',
          file: 'architecture/contract.json',
          layer: 'governance',
          forbidden: `Stale capability entry for ${rule}: ${entry.item} (${entry.callee} in ${entry.file}) had 0 hits`,
          soleOwner: 'architecture/contract.json (capability_ops)',
          replacement: 'Remove the retired entry from architecture/contract.json to prevent future regressions.',
          inspectTarget: rule,
        })
      );
    }
  }

  return { errors, hits, buildFinished, seenArtifacts: [...seenArtifacts].sort() };
}

export function loadInventory(rootDir) {
  return loadWorkspaceInventory(rootDir);
}
