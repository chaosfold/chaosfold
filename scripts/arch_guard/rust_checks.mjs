// Rust governance checks: strict TOML clippy.toml sync, Cargo metadata topology,
// syn AST structural/exhaustiveness/escape/test-ref checks, and fail-closed Clippy
// stream + target-completeness + byte-span capability attribution.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { loadWorkspaceInventory, validateBehavioralMatchPath } from '../workspace-inventory.mjs';

const EXPECTED_AST_SCHEMA_VERSION = 3;
const REQUIRED_AST_ARRAY_FIELDS = [
  'items',
  'parse_errors',
  'lint_escapes',
  'public_exports',
  'include_macros',
  'prod_test_file_refs',
  'governed_variants',
  'all_op_payload_variants',
  'variant_constructions',
  'unchecked_commit_calls',
  'raw_covered_frontier_sites',
  'raw_fs_rename_sites',
  'files_with_prod_fn',
  'module_graphs',
  'exhaustiveness_violations',
];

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
export function validateContractSchema(contract, opts = {}) {
  const errors = [];
  if (!contract || typeof contract !== 'object' || Array.isArray(contract)) {
    return [
      formatArchDiag({
        code: 'ARCH-E008',
        file: 'architecture/contract.json',
        layer: 'governance',
        forbidden: 'architecture/contract.json root must be a JSON object',
        soleOwner: 'architecture/contract.json',
        replacement: 'Restore architecture/contract.json as a valid JSON object.',
        inspectTarget: 'architecture/contract.json',
      }),
    ];
  }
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

  for (const [section, defaultRule] of [
    ['unchecked_commit_ops', 'ARCH-E029'],
    ['raw_covered_frontier_reads', 'ARCH-E046'],
    ['raw_fs_rename_source_guard', 'ARCH-E047'],
  ]) {
    if (!contract[section] || typeof contract[section] !== 'object' || Array.isArray(contract[section])) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E008',
          file: 'architecture/contract.json',
          layer: 'governance',
          forbidden: `Missing mandatory rule section '${section}' in architecture/contract.json`,
          soleOwner: 'architecture/contract.json',
          replacement: `Declare mandatory governance section '${section}' with scan_roots and allowed_files.`,
          inspectTarget: defaultRule,
        })
      );
    } else {
      validateRootAllowedFilesRule(contract[section], section, defaultRule, errors, opts.rootDir, activePkgs);
    }
  }
  if (!contract.op_payload_classification || typeof contract.op_payload_classification !== 'object' || Array.isArray(contract.op_payload_classification)) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E008',
        file: 'architecture/contract.json',
        layer: 'governance',
        forbidden: "Missing mandatory rule section 'op_payload_classification' in architecture/contract.json",
        soleOwner: 'architecture/contract.json',
        replacement: 'Declare op_payload_classification.unrestricted_variants so every OpPayload variant is explicitly classified.',
        inspectTarget: 'ARCH-E045',
      })
    );
  } else {
    const spec = contract.op_payload_classification;
    const rule = spec.rule || 'ARCH-E045';
    if (!spec.unrestricted_variants || typeof spec.unrestricted_variants !== 'object' || Array.isArray(spec.unrestricted_variants)) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E008',
          file: 'architecture/contract.json',
          layer: 'governance',
          forbidden: 'op_payload_classification.unrestricted_variants must be an object map',
          soleOwner: 'architecture/contract.json',
          replacement: 'Provide unrestricted_variants as a `{ "OpPayload::Variant": "rationale" }` map.',
          inspectTarget: rule,
        })
      );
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

  if (contract.behavioral_test_bindings !== undefined) {
    if (!Array.isArray(contract.behavioral_test_bindings)) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E008',
          file: 'architecture/contract.json',
          layer: 'governance',
          forbidden: 'behavioral_test_bindings must be an array',
          soleOwner: 'architecture/contract.json',
          replacement: 'Define behavioral_test_bindings as an array of binding objects.',
          inspectTarget: 'behavioral_test_bindings',
        })
      );
    } else {
      const seenBindingIds = new Set();
      const SAFE_TOKEN_RE = /^[A-Za-z0-9_.:/-]+$/;
      for (const b of contract.behavioral_test_bindings) {
        const id = typeof b?.id === 'string' ? b.id : '';
        if (!id || id.startsWith('-') || !SAFE_TOKEN_RE.test(id) || seenBindingIds.has(id)) {
          errors.push(
            formatArchDiag({
              code: 'ARCH-E008',
              file: 'architecture/contract.json',
              layer: 'governance',
              forbidden: `Invalid or duplicate behavioral_test_bindings id '${b?.id}'`,
              soleOwner: 'architecture/contract.json',
              replacement: 'Assign a unique token id (no whitespace/control chars or leading -) to every binding.',
              inspectTarget: 'behavioral_test_bindings',
            })
          );
          continue;
        }
        seenBindingIds.add(id);
        if (!Array.isArray(b.match_paths) || b.match_paths.length === 0) {
          errors.push(
            formatArchDiag({
              code: 'ARCH-E008',
              file: 'architecture/contract.json',
              layer: 'governance',
              forbidden: `behavioral_test_bindings.${id} must define a non-empty match_paths array`,
              soleOwner: 'architecture/contract.json',
              replacement: 'Add at least one existing repo-relative file or directory prefix to match_paths.',
              inspectTarget: id,
            })
          );
        } else {
          for (const mp of b.match_paths) {
            const check = validateBehavioralMatchPath(mp, opts.rootDir || null);
            if (!check.ok) {
              errors.push(
                formatArchDiag({
                  code: 'ARCH-E008',
                  file: 'architecture/contract.json',
                  layer: 'governance',
                  forbidden: `behavioral_test_bindings.${id}: ${check.error}`,
                  soleOwner: 'architecture/contract.json',
                  replacement: 'Use canonical repo-relative file paths or directory prefixes ending with a single /.',
                  inspectTarget: id,
                })
              );
            }
          }
        }
        if (!Array.isArray(b.test_filters) || b.test_filters.length === 0) {
          errors.push(
            formatArchDiag({
              code: 'ARCH-E008',
              file: 'architecture/contract.json',
              layer: 'governance',
              forbidden: `behavioral_test_bindings.${id} must define a non-empty test_filters array`,
              soleOwner: 'architecture/contract.json',
              replacement: 'Specify at least one { package, filter } entry.',
              inspectTarget: id,
            })
          );
        } else {
          for (const tf of b.test_filters) {
            const pkgValid = typeof tf?.package === 'string' && Object.hasOwn(activePkgs, tf.package);
            const filterValid =
              typeof tf?.filter === 'string' &&
              tf.filter.length > 0 &&
              !tf.filter.startsWith('-') &&
              SAFE_TOKEN_RE.test(tf.filter);
            if (!pkgValid || !filterValid) {
              errors.push(
                formatArchDiag({
                  code: 'ARCH-E008',
                  file: 'architecture/contract.json',
                  layer: 'governance',
                  forbidden: `behavioral_test_bindings.${id} has invalid test_filter (${JSON.stringify(tf)})`,
                  soleOwner: 'architecture/contract.json',
                  replacement: 'Reference an active package and a safe non-empty test filter token (no whitespace/control chars or leading -).',
                  inspectTarget: id,
                })
              );
            }
          }
        }
      }
    }
  }

  if (!contract.webui_boundaries || typeof contract.webui_boundaries !== 'object' || Array.isArray(contract.webui_boundaries)) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E008',
        file: 'architecture/contract.json',
        layer: 'governance',
        forbidden: 'Missing or invalid webui_boundaries object in contract.json',
        soleOwner: 'architecture/contract.json (webui_boundaries)',
        replacement: 'Define webui_boundaries as a JSON object with layer_order, file_classification, and boundary lists.',
        inspectTarget: 'web-ui',
      })
    );
  } else {
    const wb = contract.webui_boundaries;
    const requiredLayers = ['types', 'lib', 'api', 'components', 'app'];
    const validLayerOrder =
      Array.isArray(wb.layer_order) &&
      wb.layer_order.length === requiredLayers.length &&
      new Set(wb.layer_order).size === requiredLayers.length &&
      requiredLayers.every((l) => wb.layer_order.includes(l));
    if (!validLayerOrder) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E008',
          file: 'architecture/contract.json',
          layer: 'governance',
          forbidden: `webui_boundaries.layer_order must be a complete, unique permutation of [${requiredLayers.join(', ')}]`,
          soleOwner: 'architecture/contract.json (webui_boundaries.layer_order)',
          replacement: 'Define layer_order with all 5 recognized layers (e.g. ["types", "lib", "api", "components", "app"]).',
          inspectTarget: 'web-ui',
        })
      );
    }
    for (const [field, opts] of [
      ['raw_api_owners', { forbidTsx: true, requireTs: true }],
      ['fetch_owners', { forbidTsx: false, requireTs: false }],
      ['sse_owners', { forbidTsx: false, requireTs: false }],
    ]) {
      const val = wb[field];
      if (val !== undefined && !Array.isArray(val)) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E008',
            file: 'architecture/contract.json',
            layer: 'governance',
            forbidden: `webui_boundaries.${field} must be an array of repo-relative file paths`,
            soleOwner: `architecture/contract.json (webui_boundaries.${field})`,
            replacement: `Set ${field} to an array of unique non-empty repo-relative file paths.`,
            inspectTarget: 'web-ui',
          })
        );
      } else if (Array.isArray(val)) {
        const seen = new Set();
        for (const entry of val) {
          const invalidEntry =
            typeof entry !== 'string' ||
            entry.trim().length === 0 ||
            seen.has(entry) ||
            (opts.forbidTsx && entry.endsWith('.tsx')) ||
            (opts.requireTs && !entry.endsWith('.ts'));
          if (invalidEntry) {
            let renderedEntry;
            try {
              renderedEntry = JSON.stringify(entry);
            } catch {
              renderedEntry = '[unserializable]';
            }
            errors.push(
              formatArchDiag({
                code: 'ARCH-E008',
                file: 'architecture/contract.json',
                layer: 'governance',
                forbidden: `Invalid or duplicate webui_boundaries.${field} entry ${renderedEntry}${opts.forbidTsx ? ' (.tsx views are permanently banned from raw api access)' : ''}`,
                soleOwner: `architecture/contract.json (webui_boundaries.${field})`,
                replacement: opts.requireTs
                  ? `Allow only unique repo-relative .ts hook paths in ${field}; never register .tsx views or duplicates.`
                  : `Allow only unique non-empty repo-relative paths in ${field}.`,
                inspectTarget: 'web-ui',
              })
            );
          } else {
            seen.add(entry);
          }
        }
      }
    }
    for (const mapField of ['guard_owners', 'required_hook_guards']) {
      const mapVal = wb[mapField];
      if (mapVal !== undefined) {
        if (!mapVal || typeof mapVal !== 'object' || Array.isArray(mapVal)) {
          errors.push(
            formatArchDiag({
              code: 'ARCH-E008',
              file: 'architecture/contract.json',
              layer: 'governance',
              forbidden: `webui_boundaries.${mapField} must be an object mapping keys to string arrays`,
              soleOwner: `architecture/contract.json (webui_boundaries.${mapField})`,
              replacement: `Define ${mapField} as a map from key to non-empty array of strings.`,
              inspectTarget: 'web-ui',
            })
          );
        } else {
          for (const [k, arr] of Object.entries(mapVal)) {
            if (!Array.isArray(arr) || arr.length === 0 || !arr.every((s) => typeof s === 'string' && s.trim().length > 0)) {
              errors.push(
                formatArchDiag({
                  code: 'ARCH-E008',
                  file: 'architecture/contract.json',
                  layer: 'governance',
                  forbidden: `webui_boundaries.${mapField}.${k} must be a non-empty array of non-empty strings`,
                  soleOwner: `architecture/contract.json (webui_boundaries.${mapField})`,
                  replacement: `Provide at least one non-empty string for ${mapField}.${k}.`,
                  inspectTarget: 'web-ui',
                })
              );
            }
          }
        }
      }
    }
    if (
      wb.legacy_tsx_api_callers !== undefined &&
      (!Array.isArray(wb.legacy_tsx_api_callers) || wb.legacy_tsx_api_callers.length > 0)
    ) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E008',
          file: 'architecture/contract.json',
          layer: 'governance',
          forbidden: Array.isArray(wb.legacy_tsx_api_callers)
            ? `webui_boundaries.legacy_tsx_api_callers must remain empty (found ${wb.legacy_tsx_api_callers.length} entry/entries)`
            : 'webui_boundaries.legacy_tsx_api_callers must be an empty array []',
          soleOwner: 'architecture/contract.json (webui_boundaries.legacy_tsx_api_callers)',
          replacement: 'Keep legacy_tsx_api_callers empty and extract daemon API calls into guarded .ts hooks.',
          inspectTarget: 'web-ui',
        })
      );
    }
    if (wb.shared_component_domains !== undefined) {
      if (!Array.isArray(wb.shared_component_domains)) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E008',
            file: 'architecture/contract.json',
            layer: 'governance',
            forbidden: 'webui_boundaries.shared_component_domains must be an array of component subdirectory names',
            soleOwner: 'architecture/contract.json (webui_boundaries.shared_component_domains)',
            replacement: 'Set shared_component_domains to an array of directory names (e.g. ["markdown"]).',
            inspectTarget: 'ARCH-E048',
          })
        );
      } else {
        const seenDomains = new Set();
        for (const dom of wb.shared_component_domains) {
          if (typeof dom !== 'string' || !/^[A-Za-z0-9_-]+$/.test(dom) || seenDomains.has(dom)) {
            errors.push(
              formatArchDiag({
                code: 'ARCH-E008',
                file: 'architecture/contract.json',
                layer: 'governance',
                forbidden: `Invalid or duplicate shared_component_domains entry '${dom}'`,
                soleOwner: 'architecture/contract.json (webui_boundaries.shared_component_domains)',
                replacement: 'Use unique plain directory names under web-ui/src/components/.',
                inspectTarget: 'ARCH-E048',
              })
            );
            continue;
          }
          seenDomains.add(dom);
          if (opts.rootDir) {
            const absDom = path.join(opts.rootDir, 'web-ui', 'src', 'components', dom);
            if (!fs.existsSync(absDom) || !fs.statSync(absDom).isDirectory()) {
              errors.push(
                formatArchDiag({
                  code: 'ARCH-E008',
                  file: 'architecture/contract.json',
                  layer: 'governance',
                  forbidden: `shared_component_domains entry '${dom}' does not exist at web-ui/src/components/${dom}`,
                  soleOwner: 'architecture/contract.json (webui_boundaries.shared_component_domains)',
                  replacement: 'Remove stale shared_component_domains entries or restore the directory.',
                  inspectTarget: 'ARCH-E048',
                })
              );
            }
          }
        }
      }
    }
  }
  return errors;
}

function validateRootAllowedFilesRule(spec, sectionName, defaultRule, errors, rootDir, activePkgs) {
  const rule = spec.rule || defaultRule;
  const knownSrcRoots = new Set(
    Object.values(activePkgs || {})
      .map((p) => (typeof p?.dir_rel === 'string' ? `${p.dir_rel.replace(/\/+$/, '')}/src` : null))
      .filter(Boolean)
  );
  if (!Array.isArray(spec.scan_roots) || spec.scan_roots.length === 0) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E008',
        file: 'architecture/contract.json',
        layer: 'governance',
        forbidden: `${sectionName}.scan_roots must be a non-empty array`,
        soleOwner: 'architecture/contract.json',
        replacement: `Declare governed scan_roots for ${sectionName}.`,
        inspectTarget: rule,
      })
    );
  } else {
    for (const rawRoot of spec.scan_roots) {
      const norm = typeof rawRoot === 'string' ? rawRoot.replace(/\\/g, '/').replace(/^\.\//, '').replace(/\/+$/, '') : '';
      const validKnown = knownSrcRoots.size === 0 || knownSrcRoots.has(norm);
      const validOnDisk = !rootDir || (norm && fs.existsSync(path.join(rootDir, norm)));
      if (!norm || !validKnown || !validOnDisk) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E008',
            file: 'architecture/contract.json',
            layer: 'governance',
            forbidden: `${sectionName}.scan_roots entry '${rawRoot}' does not match a canonical workspace source root`,
            soleOwner: 'architecture/contract.json',
            replacement: 'Use exact `<package.dir_rel>/src` paths matching packages.active in architecture/contract.json.',
            inspectTarget: rule,
          })
        );
      }
    }
  }
  if (!spec.allowed_files || typeof spec.allowed_files !== 'object' || Array.isArray(spec.allowed_files)) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E008',
        file: 'architecture/contract.json',
        layer: 'governance',
        forbidden: `${sectionName}.allowed_files must be an object map`,
        soleOwner: 'architecture/contract.json',
        replacement: `Provide ${sectionName}.allowed_files as a \`{ "path": "justification" }\` map.`,
        inspectTarget: rule,
      })
    );
  }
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

function validateAstReportIntegrity(ast, inventory, errors) {
  if (!ast || typeof ast !== 'object' || Array.isArray(ast)) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E020',
        file: 'tools/arch-check',
        layer: 'governance',
        forbidden: 'WorkspaceAstReport is null or not a JSON object',
        soleOwner: 'tools/arch-check/src/lib.rs',
        replacement: 'Ensure chaosfold-arch-check emits a valid WorkspaceAstReport JSON object.',
        inspectTarget: 'ARCH-E020',
      })
    );
    return false;
  }
  let ok = true;
  if (ast.schema_version !== EXPECTED_AST_SCHEMA_VERSION) {
    ok = false;
    errors.push(
      formatArchDiag({
        code: 'ARCH-E020',
        file: 'tools/arch-check/src/lib.rs',
        layer: 'governance',
        forbidden: `Unsupported WorkspaceAstReport schema_version=${JSON.stringify(ast.schema_version)} (expected ${EXPECTED_AST_SCHEMA_VERSION})`,
        soleOwner: 'tools/arch-check/src/lib.rs <-> scripts/arch_guard/rust_checks.mjs',
        replacement: `Rebuild chaosfold-arch-check so emitted schema_version matches ${EXPECTED_AST_SCHEMA_VERSION}.`,
        inspectTarget: 'ARCH-E020',
      })
    );
  }
  for (const field of REQUIRED_AST_ARRAY_FIELDS) {
    if (!Array.isArray(ast[field])) {
      ok = false;
      errors.push(
        formatArchDiag({
          code: 'ARCH-E020',
          file: 'tools/arch-check/src/lib.rs',
          layer: 'governance',
          forbidden: `WorkspaceAstReport is missing required array field '${field}'`,
          soleOwner: 'tools/arch-check/src/lib.rs',
          replacement: `Emit '${field}' as an array from WorkspaceAstReport (never silently default missing AST fields).`,
          inspectTarget: 'ARCH-E020',
        })
      );
    }
  }
  if (Array.isArray(ast.module_graphs)) {
    for (const mg of ast.module_graphs) {
      const pkgLabel = typeof mg?.package === 'string' && mg.package ? mg.package : '<unknown>';
      if (!mg || typeof mg !== 'object' || typeof mg.package !== 'string' || !mg.package || !Array.isArray(mg.unresolved_refs) || !Array.isArray(mg.cyclic_edges)) {
        ok = false;
        errors.push(
          formatArchDiag({
            code: 'ARCH-E020',
            file: pkgLabel,
            layer: 'governance',
            forbidden: `WorkspaceAstReport module_graphs entry for '${pkgLabel}' is missing required array fields ('unresolved_refs', 'cyclic_edges')`,
            soleOwner: 'tools/arch-check/src/lib.rs',
            replacement: 'Emit complete ModuleGraphReport objects with package, unresolved_refs, and cyclic_edges arrays.',
            inspectTarget: 'ARCH-E020',
          })
        );
      }
    }
  }
  if (inventory && Array.isArray(inventory.packages) && Array.isArray(ast.module_graphs)) {
    const graphPkgs = new Set(ast.module_graphs.map((m) => m?.package));
    for (const pkg of inventory.packages) {
      if (!graphPkgs.has(pkg.name)) {
        ok = false;
        errors.push(
          formatArchDiag({
            code: 'ARCH-E020',
            file: pkg.dir_rel || pkg.name,
            layer: 'governance',
            forbidden: `WorkspaceAstReport module_graphs is missing workspace package '${pkg.name}'`,
            soleOwner: 'tools/arch-check/src/lib.rs',
            replacement: 'Ensure analyze_workspace emits a ModuleGraphReport for every package in workspace inventory.',
            inspectTarget: pkg.name,
          })
        );
      }
    }
    const hasCore = inventory.packages.some((p) => p.name === 'kernel-core');
    if (hasCore && Array.isArray(ast.all_op_payload_variants) && ast.all_op_payload_variants.length === 0) {
      ok = false;
      errors.push(
        formatArchDiag({
          code: 'ARCH-E020',
          file: 'crates/core/src/ops.rs',
          layer: 'governance',
          forbidden: 'WorkspaceAstReport all_op_payload_variants is empty while kernel-core is in workspace inventory',
          soleOwner: 'tools/arch-check/src/source_guards.rs',
          replacement: 'Verify crates/core/src/ops.rs defines enum OpPayload and arch-check extracts its variants.',
          inspectTarget: 'ARCH-E045',
        })
      );
    }
  }
  return ok;
}

function evaluateRootScopedSites(sites, spec, defaultRule, formatForbidden, errors) {
  const rule = spec.rule || defaultRule;
  const normRoot = (r) =>
    path.posix
      .normalize(String(r || '').replace(/\\/g, '/'))
      .replace(/^\.\//, '')
      .replace(/\/+$/, '');
  const scanRoots = (spec.scan_roots || []).map((r) => `${normRoot(r)}/`);
  const allowedFiles = Object.fromEntries(
    Object.entries(spec.allowed_files || {}).map(([k, v]) => [normRoot(k), v])
  );
  const hitFiles = new Set();
  for (const site of sites) {
    const filePosix = normRoot(site.file);
    if (!scanRoots.some((prefix) => filePosix.startsWith(prefix))) continue;
    hitFiles.add(filePosix);
    if (!Object.prototype.hasOwnProperty.call(allowedFiles, filePosix)) {
      errors.push(
        formatArchDiag({
          code: rule,
          file: filePosix,
          line: site.line,
          layer: site.package || 'rust-ast',
          forbidden: formatForbidden(site),
          soleOwner: spec.sole_owner,
          replacement: spec.replacement,
          inspectTarget: rule,
        })
      );
    }
  }
  for (const allowedRel of Object.keys(allowedFiles)) {
    if (!hitFiles.has(allowedRel)) {
      errors.push(
        formatArchDiag({
          code: rule,
          file: 'architecture/contract.json',
          layer: 'governance',
          forbidden: `Stale ${rule} allowed_files entry (no matching AST sites observed): ${allowedRel}`,
          soleOwner: `architecture/contract.json (${rule})`,
          replacement: `Remove '${allowedRel}' from allowed_files to lock in the tightening.`,
          inspectTarget: rule,
        })
      );
    }
  }
}

export function evaluateAstReport(ast, contract, opts = {}) {
  const errors = [];
  if (!validateAstReportIntegrity(ast, opts.inventory || null, errors)) {
    return errors;
  }
  for (const err of ast.parse_errors) {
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
        const sampleSites = (mg.edge_sites && mg.edge_sites[edge]) || [];
        const firstSite = sampleSites[0] || null;
        const siteDetail =
          sampleSites.length > 0
            ? ` (e.g. ${sampleSites.map((s) => `${s.file}:${s.line} [${s.raw_path}]`).join(', ')})`
            : '';
        errors.push(
          formatArchDiag({
            code: 'ARCH-E024',
            file: firstSite ? firstSite.file : contract.packages?.active?.[mg.package]?.dir_rel || mg.package,
            line: firstSite ? firstSite.line : undefined,
            layer: contract.packages?.active?.[mg.package]?.layer || mg.package,
            forbidden: `NEW intra-crate cyclic module edge: ${edge}${siteDetail}`,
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

  // Closed variant construction audit (ARCH-E028): enforce bidirectional completeness
  // between tools/arch-check's declared GOVERNED_VARIANTS inventory (including zero-use variants)
  // and architecture/contract.json closed_variant_factories, and forbid unauthorized constructions.
  const closedFactories = contract.closed_variant_factories || {};
  const contractVariantKeys = Object.keys(closedFactories);
  const hasDeclaredList = Array.isArray(ast.governed_variants);
  const declaredVariantSet = new Set(hasDeclaredList ? ast.governed_variants : []);
  const contractVariantSet = new Set(contractVariantKeys);

  if (contractVariantKeys.length > 0 && !hasDeclaredList) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E028',
        file: 'tools/arch-check/src/variant_guard.rs',
        layer: 'governance',
        forbidden: 'AST report is missing declared governed_variants inventory required for bidirectional ARCH-E028 completeness',
        soleOwner: 'tools/arch-check/src/variant_guard.rs <-> architecture/contract.json',
        replacement: 'Emit governed_variants from tools/arch-check WorkspaceAstReport and keep it synchronized with closed_variant_factories.',
        inspectTarget: 'ARCH-E028',
      })
    );
  } else if (hasDeclaredList && (contractVariantKeys.length > 0 || declaredVariantSet.size > 0)) {
    for (const declared of [...declaredVariantSet].sort()) {
      if (!contractVariantSet.has(declared)) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E028',
            file: 'architecture/contract.json',
            layer: 'governance',
            forbidden: `Governed variant '${declared}' declared in tools/arch-check/src/variant_guard.rs is missing from closed_variant_factories`,
            soleOwner: 'tools/arch-check/src/variant_guard.rs <-> architecture/contract.json',
            replacement: `Register '${declared}' under closed_variant_factories in architecture/contract.json or remove it from GOVERNED_VARIANTS.`,
            inspectTarget: 'ARCH-E028',
          })
        );
      }
    }
    for (const configured of [...contractVariantSet].sort()) {
      if (!declaredVariantSet.has(configured)) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E028',
            file: 'tools/arch-check/src/variant_guard.rs',
            layer: 'governance',
            forbidden: `Contract closed_variant_factories entry '${configured}' is not declared in tools/arch-check/src/variant_guard.rs GOVERNED_VARIANTS`,
            soleOwner: 'tools/arch-check/src/variant_guard.rs <-> architecture/contract.json',
            replacement: `Add '${configured}' to GOVERNED_VARIANTS in tools/arch-check/src/variant_guard.rs so AST detection actually scans it.`,
            inspectTarget: 'ARCH-E028',
          })
        );
      }
    }
  }

  const observedByVariant = new Map();
  for (const site of ast.variant_constructions || []) {
    if (!observedByVariant.has(site.variant)) observedByVariant.set(site.variant, []);
    observedByVariant.get(site.variant).push(site);
    if (!contractVariantSet.has(site.variant)) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E028',
          file: site.file,
          line: site.line,
          layer: contract.packages?.active?.[site.package]?.layer || site.package,
          forbidden: `Observed construction of unregistered governed variant '${site.variant}' in ${site.item_path}`,
          soleOwner: 'architecture/contract.json (closed_variant_factories)',
          replacement: `Register '${site.variant}' in architecture/contract.json closed_variant_factories.`,
          inspectTarget: 'ARCH-E028',
        })
      );
    }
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

  // Exhaustive OpPayload all-variant classification audit (ARCH-E045): every variant declared
  // in crates/core/src/ops.rs MUST be explicitly classified in EITHER closed_variant_factories
  // OR op_payload_classification.unrestricted_variants (zero unclassified future 29th+ variants).
  if (contract.op_payload_classification) {
    const spec = contract.op_payload_classification;
    const rule = spec.rule || 'ARCH-E045';
    const unrestrictedMap = spec.unrestricted_variants || {};
    const unrestrictedSet = new Set(Object.keys(unrestrictedMap));
    const observedAll = new Set(ast.all_op_payload_variants);
    for (const v of [...contractVariantSet].sort()) {
      if (unrestrictedSet.has(v)) {
        errors.push(
          formatArchDiag({
            code: rule,
            file: 'architecture/contract.json',
            layer: 'governance',
            forbidden: `OpPayload variant '${v}' is classified in BOTH closed_variant_factories and op_payload_classification.unrestricted_variants`,
            soleOwner: spec.sole_owner || 'architecture/contract.json',
            replacement: `Keep '${v}' exclusively in closed_variant_factories or unrestricted_variants.`,
            inspectTarget: rule,
          })
        );
      }
    }
    if (observedAll.size > 0) {
      for (const v of [...observedAll].sort()) {
        if (!contractVariantSet.has(v) && !unrestrictedSet.has(v)) {
          errors.push(
            formatArchDiag({
              code: rule,
              file: 'crates/core/src/ops.rs',
              layer: 'L0-foundation',
              forbidden: `Unclassified OpPayload variant '${v}' added to crates/core/src/ops.rs`,
              soleOwner: spec.sole_owner || 'crates/core/src/ops.rs <-> architecture/contract.json',
              replacement:
                spec.replacement ||
                `Classify '${v}' under closed_variant_factories (with variant_guard.rs) or op_payload_classification.unrestricted_variants.`,
              inspectTarget: rule,
            })
          );
        }
      }
      for (const v of [...unrestrictedSet].sort()) {
        if (!observedAll.has(v)) {
          errors.push(
            formatArchDiag({
              code: rule,
              file: 'architecture/contract.json',
              layer: 'governance',
              forbidden: `Stale op_payload_classification.unrestricted_variants entry '${v}' not found in crates/core/src/ops.rs`,
              soleOwner: spec.sole_owner || 'architecture/contract.json',
              replacement: `Remove stale variant '${v}' from op_payload_classification.unrestricted_variants.`,
              inspectTarget: rule,
            })
          );
        }
      }
      for (const v of [...contractVariantSet].sort()) {
        if (!observedAll.has(v)) {
          errors.push(
            formatArchDiag({
              code: rule,
              file: 'architecture/contract.json',
              layer: 'governance',
              forbidden: `Stale closed_variant_factories entry '${v}' not found in crates/core/src/ops.rs`,
              soleOwner: spec.sole_owner || 'architecture/contract.json',
              replacement: `Remove stale variant '${v}' from closed_variant_factories.`,
              inspectTarget: rule,
            })
          );
        }
      }
    }
  }

  // Unchecked Store::commit_* CAS-bypass audit (ARCH-E029): syn-AST verified across governed roots.
  if (contract.unchecked_commit_ops) {
    evaluateRootScopedSites(
      ast.unchecked_commit_calls,
      contract.unchecked_commit_ops,
      'ARCH-E029',
      (site) => `Unchecked ${site.method}(...) call in ${site.item_path}: ${site.reason}`,
      errors
    );
  }

  // Raw SnapshotManifest.covered_frontier reads/destructuring guard (ARCH-E046).
  if (contract.raw_covered_frontier_reads) {
    evaluateRootScopedSites(
      ast.raw_covered_frontier_sites,
      contract.raw_covered_frontier_reads,
      'ARCH-E046',
      (site) => `Raw covered_frontier ${site.kind} in ${site.item_path}`,
      errors
    );
  }

  // Source-level fs::rename guard across uncompiled target_cfgs & --skip-clippy paths (ARCH-E047).
  if (contract.raw_fs_rename_source_guard) {
    evaluateRootScopedSites(
      ast.raw_fs_rename_sites,
      contract.raw_fs_rename_source_guard,
      'ARCH-E047',
      (site) => `Raw ${site.callee} call in ${site.item_path}`,
      errors
    );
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
