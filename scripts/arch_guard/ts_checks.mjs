// TypeScript 5.9.3 TypeChecker Web UI architecture boundary verifier + docs path check.
// Enforces transport isolation (property/alias/namespace/Reflect/template-literal access),
// canonical declaration-provenance for required UI guards,
// dynamic import() graph & barrel governance, and Markdown link/path validation.
import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { formatArchDiag } from './rust_checks.mjs';

function toPosix(p) {
  return p.split(path.sep).join('/');
}

function loadTypeScript(rootDir) {
  const req = createRequire(import.meta.url);
  const tsPath = path.join(rootDir, 'web-ui', 'node_modules', 'typescript');
  return req(tsPath);
}

export function classifyWebUiLayer(relPath, contract) {
  const cls = contract.webui_boundaries?.file_classification || {};
  for (const [layer, patterns] of Object.entries(cls)) {
    for (const pat of patterns) {
      if (!pat.includes('*') && relPath === pat) return layer;
    }
  }
  for (const [layer, patterns] of Object.entries(cls)) {
    for (const pat of patterns) {
      if (pat.endsWith('/**')) {
        const prefix = pat.slice(0, -2);
        if (relPath.startsWith(prefix)) return layer;
      } else if (pat.endsWith('/*.ts') || pat.endsWith('/*.tsx')) {
        const dir = pat.slice(0, pat.lastIndexOf('/') + 1);
        const ext = pat.slice(pat.lastIndexOf('.'));
        if (relPath.startsWith(dir) && !relPath.slice(dir.length).includes('/') && relPath.endsWith(ext)) {
          return layer;
        }
      }
    }
  }
  return null;
}

function isWebUiTestFile(rel) {
  return /\.test\.(ts|tsx)$/.test(rel) || rel.startsWith('web-ui/src/test/');
}

function extractComponentFeatureDomain(rel) {
  const prefix = 'web-ui/src/components/';
  if (!rel.startsWith(prefix)) return null;
  const rest = rel.slice(prefix.length);
  const slash = rest.indexOf('/');
  if (slash <= 0) return null;
  return rest.slice(0, slash);
}

function tarjanSccs(adj) {
  let idx = 0;
  const index = new Map();
  const low = new Map();
  const onStack = new Set();
  const stack = [];
  const sccs = [];

  function strongconnect(v) {
    index.set(v, idx);
    low.set(v, idx);
    idx++;
    stack.push(v);
    onStack.add(v);
    for (const w of adj.get(v) || []) {
      if (!index.has(w)) {
        strongconnect(w);
        low.set(v, Math.min(low.get(v), low.get(w)));
      } else if (onStack.has(w)) {
        low.set(v, Math.min(low.get(v), index.get(w)));
      }
    }
    if (low.get(v) === index.get(v)) {
      const comp = [];
      while (true) {
        const w = stack.pop();
        onStack.delete(w);
        comp.push(w);
        if (w === v) break;
      }
      if (comp.length > 1 || (adj.get(v) && adj.get(v).has(v))) {
        sccs.push(comp.sort());
      }
    }
  }

  for (const v of [...adj.keys()].sort()) {
    if (!index.has(v)) strongconnect(v);
  }
  return sccs;
}

function resolveCanonicalSymbol(ts, checker, node) {
  let sym = checker.getSymbolAtLocation(node);
  if (!sym) return null;
  if (sym.flags & ts.SymbolFlags.Alias) {
    try {
      sym = checker.getAliasedSymbol(sym);
    } catch {
      return sym;
    }
  }
  return sym;
}

function getConstStringValue(ts, expr) {
  if (!expr) return null;
  if (ts.isStringLiteral(expr) || ts.isNoSubstitutionTemplateLiteral(expr)) {
    return expr.text;
  }
  return null;
}

function isDomGlobalReceiver(ts, checker, expr) {
  if (!expr) return false;
  if (ts.isIdentifier(expr) && (expr.text === 'window' || expr.text === 'globalThis' || expr.text === 'self')) {
    return true;
  }
  const ty = checker.getTypeAtLocation(expr);
  if (!ty) return false;
  const tyStr = checker.typeToString(ty);
  if (tyStr === 'Window' || tyStr === 'typeof globalThis' || /\bWindow\b/.test(tyStr)) {
    return true;
  }
  const fetchProp = ty.getProperty('fetch');
  if (fetchProp) {
    const decls = fetchProp.getDeclarations() || [];
    if (decls.some((d) => d.getSourceFile().isDeclarationFile)) return true;
  }
  return false;
}

function isApiModuleNamespace(ts, checker, expr, apiBarrelRel, relFromRoot, compilerOptions) {
  let target = expr;
  while (ts.isParenthesizedExpression(target) || ts.isAwaitExpression(target)) {
    target = target.expression;
  }
  if (ts.isCallExpression(target) && target.expression.kind === ts.SyntaxKind.ImportKeyword) {
    const ty = checker.getTypeAtLocation(expr);
    const sym = ty?.getSymbol?.();
    const decls = sym?.getDeclarations?.() || [];
    if (decls.some((d) => relFromRoot(d.getSourceFile().fileName) === apiBarrelRel)) {
      return true;
    }
    const lit = getConstStringValue(ts, target.arguments[0]);
    if (lit !== null && compilerOptions) {
      const resolved = ts.resolveModuleName(
        lit,
        expr.getSourceFile().fileName,
        compilerOptions,
        ts.sys
      );
      const targetAbs = resolved.resolvedModule?.resolvedFileName;
      if (targetAbs && relFromRoot(targetAbs) === apiBarrelRel) return true;
    }
    return false;
  }
  const sym = resolveCanonicalSymbol(ts, checker, target);
  if (!sym) return false;
  const decls = sym.getDeclarations() || [];
  return decls.some((d) => relFromRoot(d.getSourceFile().fileName) === apiBarrelRel);
}

function symbolIsDomFetchOrSse(sym) {
  if (!sym) return null;
  const name = sym.getName();
  if (name !== 'fetch' && name !== 'EventSource') return null;
  const decls = sym.getDeclarations() || [];
  if (decls.some((d) => d.getSourceFile().isDeclarationFile)) return name;
  return null;
}

function symbolIsCanonicalApi(sym, apiSymbols, apiBarrelRel, relFromRoot) {
  if (!sym) return false;
  if (apiSymbols.has(sym)) return true;
  const decls = sym.getDeclarations() || [];
  return decls.some((d) => relFromRoot(d.getSourceFile().fileName) === apiBarrelRel && sym.getName() === 'api');
}

export function evaluateWebUiBoundaries(rootDir, contract, opts = {}) {
  const ts = opts.tsModule || loadTypeScript(opts.tsRootDir || rootDir);
  const tsconfigPath = path.join(rootDir, 'web-ui', 'tsconfig.json');
  const errors = [];

  if (!fs.existsSync(tsconfigPath)) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E030',
        file: 'web-ui/tsconfig.json',
        layer: 'web-ui',
        forbidden: 'Missing web-ui/tsconfig.json',
        soleOwner: 'web-ui/tsconfig.json',
        replacement: 'Restore web-ui/tsconfig.json so TypeScript TypeChecker boundary analysis can run.',
        inspectTarget: 'web-ui',
      })
    );
    return { errors, stats: { prodFiles: 0, layers: {}, fetchSites: [], sseSites: [], apiCallers: [] } };
  }

  const cfgRead = ts.readConfigFile(tsconfigPath, ts.sys.readFile);
  const parsed = ts.parseJsonConfigFileContent(cfgRead.config, ts.sys, path.dirname(tsconfigPath));
  const program = ts.createProgram({ rootNames: parsed.fileNames, options: parsed.options });
  const checker = program.getTypeChecker();

  const relFromRoot = (abs) => toPosix(path.relative(rootDir, abs));
  const prodSfs = program
    .getSourceFiles()
    .filter((sf) => {
      if (sf.isDeclarationFile) return false;
      const r = relFromRoot(sf.fileName);
      return r.startsWith('web-ui/src/') && !isWebUiTestFile(r);
    })
    .sort((a, b) => relFromRoot(a.fileName).localeCompare(relFromRoot(b.fileName)));

  const wb = contract.webui_boundaries;
  const layerOrder = Array.isArray(wb.layer_order) ? wb.layer_order : [];
  const layerRank = Object.fromEntries(layerOrder.map((l, i) => [l, i]));
  const fetchOwners = new Set(Array.isArray(wb.fetch_owners) ? wb.fetch_owners : []);
  const sseOwners = new Set(Array.isArray(wb.sse_owners) ? wb.sse_owners : []);
  const rawApiOwners = new Set(Array.isArray(wb.raw_api_owners) ? wb.raw_api_owners : []);
  const legacyTsxApiCallers = new Set(Array.isArray(wb.legacy_tsx_api_callers) ? wb.legacy_tsx_api_callers : []);
  const sharedComponentDomains = new Set(
    Array.isArray(wb.shared_component_domains) ? wb.shared_component_domains : []
  );
  const apiBarrelRel = wb.api_barrel || 'web-ui/src/lib/api.ts';
  const apiInternalPrefix = wb.api_internal_prefix || 'web-ui/src/lib/api/';
  const guardOwners = wb.guard_owners || {
    useDraftSaveGuard: ['web-ui/src/lib/useDraftSaveGuard.ts'],
    useLatestRequest: ['web-ui/src/lib/useLatestRequest.ts'],
    getActiveSpace: ['web-ui/src/lib/api/client.ts', 'web-ui/src/lib/api.ts'],
  };

  // Resolve canonical `api` export symbol from api_barrel
  const apiSymbols = new Set();
  const apiSf = prodSfs.find((sf) => relFromRoot(sf.fileName) === apiBarrelRel);
  if (apiSf) {
    const modSym = checker.getSymbolAtLocation(apiSf);
    if (modSym) {
      for (const ex of checker.getExportsOfModule(modSym)) {
        if (ex.getName() === 'api') {
          apiSymbols.add(ex);
          if (ex.flags & ts.SymbolFlags.Alias) {
            apiSymbols.add(checker.getAliasedSymbol(ex));
          }
        }
      }
    }
  }

  const adj = new Map();
  const layerCounts = {};
  const fileLayerMap = {};
  const fetchSites = [];
  const sseSites = [];
  const apiCallerFiles = new Set();
  const apiSites = [];
  let reverseLayerEdges = 0;
  let prodToTestImports = 0;
  let featureCrossImports = 0;

  const checkRuntimeModuleRef = (sf, rel, layer, specText, line) => {
    const resolved = ts.resolveModuleName(specText, sf.fileName, parsed.options, ts.sys);
    const targetAbs = resolved.resolvedModule?.resolvedFileName;
    if (!targetAbs) return;
    const targetRel = relFromRoot(targetAbs);
    if (!targetRel.startsWith('web-ui/src/')) return;

    if (isWebUiTestFile(targetRel)) {
      prodToTestImports += 1;
      errors.push(
        formatArchDiag({
          code: 'ARCH-E033',
          file: rel,
          line,
          layer: `web-ui:${layer}`,
          forbidden: `Production Web UI file imports test file '${targetRel}'`,
          soleOwner: 'web-ui/src (production isolation)',
          replacement: 'Move shared runtime logic out of test files into lib/ or types/.',
          inspectTarget: rel,
        })
      );
      return;
    }

    adj.get(rel).add(targetRel);
    const dstLayer = classifyWebUiLayer(targetRel, contract);
    if (dstLayer && (typeof layerRank[layer] !== 'number' || typeof layerRank[dstLayer] !== 'number')) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E008',
          file: 'architecture/contract.json',
          layer: 'governance',
          forbidden: `Missing numeric rank in webui_boundaries.layer_order for layer '${layer}' or '${dstLayer}'`,
          soleOwner: 'architecture/contract.json (webui_boundaries.layer_order)',
          replacement: 'Declare every classified Web UI layer in webui_boundaries.layer_order.',
          inspectTarget: 'web-ui',
        })
      );
    } else if (dstLayer && layerRank[layer] < layerRank[dstLayer]) {
      reverseLayerEdges += 1;
      errors.push(
        formatArchDiag({
          code: 'ARCH-E032',
          file: rel,
          line,
          layer: `web-ui:${layer}`,
          forbidden: `Reverse layer import '${rel}' (${layer}) -> '${targetRel}' (${dstLayer})`,
          soleOwner: `Web UI layer order: ${wb.layer_order.join(' -> ')}`,
          replacement: `Import only from equal or lower layers (<= ${layer}) or use 'import type'.`,
          inspectTarget: rel,
        })
      );
    }
    if (targetRel.startsWith(apiInternalPrefix) && layer !== 'api') {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E034',
          file: rel,
          line,
          layer: `web-ui:${layer}`,
          forbidden: `Direct import of internal API module '${targetRel}' from outside api layer`,
          soleOwner: apiBarrelRel,
          replacement: `Import public API helpers from '${apiBarrelRel}' instead of '${apiInternalPrefix}*'.`,
          inspectTarget: rel,
        })
      );
    }
    const srcDomain = extractComponentFeatureDomain(rel);
    const dstDomain = extractComponentFeatureDomain(targetRel);
    if (srcDomain && dstDomain && srcDomain !== dstDomain && !sharedComponentDomains.has(dstDomain)) {
      featureCrossImports += 1;
      errors.push(
        formatArchDiag({
          code: 'ARCH-E048',
          file: rel,
          line,
          layer: `web-ui:components:${srcDomain}`,
          forbidden: `Cross-feature runtime import '${rel}' (feature '${srcDomain}') -> '${targetRel}' (feature '${dstDomain}')`,
          soleOwner: `Feature slice isolation (shared_component_domains: [${[...sharedComponentDomains].sort().join(', ') || 'none'}])`,
          replacement:
            "Move shared pure logic into web-ui/src/lib/ or types into web-ui/src/types/ (or use 'import type'), instead of importing across sibling feature slices.",
          inspectTarget: rel,
        })
      );
    }
  };

  for (const sf of prodSfs) {
    const rel = relFromRoot(sf.fileName);
    const layer = classifyWebUiLayer(rel, contract);
    if (!layer) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E030',
          file: rel,
          layer: 'unclassified',
          forbidden: `Unclassified Web UI production file '${rel}'`,
          soleOwner: 'architecture/contract.json (webui_boundaries.file_classification)',
          replacement: 'Place the file inside a governed layer (types, lib, lib/api, components, app) or classify it explicitly.',
          inspectTarget: rel,
        })
      );
      continue;
    }
    fileLayerMap[rel] = layer;
    layerCounts[layer] = (layerCounts[layer] || 0) + 1;
    adj.set(rel, new Set());

    // 1. Static imports & re-exports
    for (const stmt of sf.statements) {
      let spec = null;
      let isTypeOnly = false;
      if (ts.isImportDeclaration(stmt) && ts.isStringLiteral(stmt.moduleSpecifier)) {
        spec = stmt.moduleSpecifier.text;
        const clause = stmt.importClause;
        isTypeOnly =
          Boolean(clause?.isTypeOnly) ||
          Boolean(
            clause?.namedBindings &&
              ts.isNamedImports(clause.namedBindings) &&
              clause.namedBindings.elements.length > 0 &&
              clause.namedBindings.elements.every((el) => el.isTypeOnly) &&
              !clause.name
          );
      } else if (ts.isExportDeclaration(stmt) && stmt.moduleSpecifier && ts.isStringLiteral(stmt.moduleSpecifier)) {
        spec = stmt.moduleSpecifier.text;
        isTypeOnly =
          Boolean(stmt.isTypeOnly) ||
          Boolean(
            stmt.exportClause &&
              ts.isNamedExports(stmt.exportClause) &&
              stmt.exportClause.elements.length > 0 &&
              stmt.exportClause.elements.every((el) => el.isTypeOnly)
          );
      }
      if (!spec || isTypeOnly) continue;
      const line = sf.getLineAndCharacterOfPosition(stmt.getStart(sf)).line + 1;
      checkRuntimeModuleRef(sf, rel, layer, spec, line);
    }

    // 2. Full AST walk: dynamic import(), destructured globals, TypeChecker property/element/Reflect access
    const localFetchHits = [];
    const localSseHits = [];

    const visit = (node) => {
      // Dynamic import() expressions
      if (ts.isCallExpression(node) && node.expression.kind === ts.SyntaxKind.ImportKeyword) {
        const line = sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1;
        const firstArg = node.arguments[0];
        const lit = getConstStringValue(ts, firstArg);
        if (lit !== null) {
          checkRuntimeModuleRef(sf, rel, layer, lit, line);
        } else {
          errors.push(
            formatArchDiag({
              code: 'ARCH-E034',
              file: rel,
              line,
              layer: `web-ui:${layer}`,
              forbidden: `Non-literal dynamic import(${node.arguments[0]?.getText(sf) || ''}) bypasses static layer graph`,
              soleOwner: 'web-ui/src (static module graph)',
              replacement: 'Use static ES imports or string-literal dynamic imports.',
              inspectTarget: rel,
            })
          );
        }
      }

      // Destructuring from any DOM global receiver (const { fetch } = w) or api namespace
      if (ts.isVariableDeclaration(node) && ts.isObjectBindingPattern(node.name) && node.initializer) {
        const isGlobal = isDomGlobalReceiver(ts, checker, node.initializer);
        const isApiNs = isApiModuleNamespace(ts, checker, node.initializer, apiBarrelRel, relFromRoot, parsed.options);
        if (isGlobal || isApiNs) {
          for (const el of node.name.elements) {
            const propName = el.propertyName
              ? ts.isIdentifier(el.propertyName) || ts.isStringLiteral(el.propertyName)
                ? el.propertyName.text
                : null
              : ts.isIdentifier(el.name)
                ? el.name.text
                : null;
            const line = sf.getLineAndCharacterOfPosition(el.getStart(sf)).line + 1;
            if (isGlobal && propName === 'fetch') localFetchHits.push({ line, expr: node.getText(sf) });
            if (isGlobal && propName === 'EventSource') localSseHits.push({ line, expr: node.getText(sf) });
            if (isApiNs && propName === 'api' && (layer !== 'api' || rel.endsWith('.tsx'))) {
              apiCallerFiles.add(rel);
              apiSites.push({ file: rel, line });
            }
          }
        }
      }

      // PropertyAccessExpression resolved via TypeChecker (catches w.fetch, g.EventSource, ns.api!)
      if (ts.isPropertyAccessExpression(node)) {
        const sym = resolveCanonicalSymbol(ts, checker, node.name);
        const domKind = symbolIsDomFetchOrSse(sym);
        const line = sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1;
        if (domKind === 'fetch') {
          localFetchHits.push({ line, expr: node.getText(sf) });
        } else if (domKind === 'EventSource') {
          localSseHits.push({ line, expr: node.getText(sf) });
        } else if (symbolIsCanonicalApi(sym, apiSymbols, apiBarrelRel, relFromRoot)) {
          if (layer !== 'api' || rel.endsWith('.tsx')) {
            apiCallerFiles.add(rel);
            apiSites.push({ file: rel, line });
          }
        }
      }

      // ElementAccessExpression with string OR template literal (`fetch`) checked against receiver type!
      if (ts.isElementAccessExpression(node)) {
        const key = getConstStringValue(ts, node.argumentExpression);
        const line = sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1;
        const isGlobal = isDomGlobalReceiver(ts, checker, node.expression);
        const isApiNs = isApiModuleNamespace(ts, checker, node.expression, apiBarrelRel, relFromRoot, parsed.options);
        if (isGlobal && key === 'fetch') {
          localFetchHits.push({ line, expr: node.getText(sf) });
        } else if (isGlobal && key === 'EventSource') {
          localSseHits.push({ line, expr: node.getText(sf) });
        } else if (isApiNs && key === 'api' && (layer !== 'api' || rel.endsWith('.tsx'))) {
          apiCallerFiles.add(rel);
          apiSites.push({ file: rel, line });
        } else if (isGlobal && key === null && !fetchOwners.has(rel) && !sseOwners.has(rel)) {
          // Non-literal dynamic indexing on globalThis/window is forbidden outside transport owners
          localFetchHits.push({ line, expr: node.getText(sf) });
        }
      }

      // Reflect.get(target, key) on DOM global or api namespace
      if (
        ts.isCallExpression(node) &&
        ts.isPropertyAccessExpression(node.expression) &&
        ts.isIdentifier(node.expression.expression) &&
        node.expression.expression.text === 'Reflect' &&
        node.expression.name.text === 'get' &&
        node.arguments.length >= 2
      ) {
        const targetExpr = node.arguments[0];
        const keyVal = getConstStringValue(ts, node.arguments[1]);
        const line = sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1;
        const isGlobal = isDomGlobalReceiver(ts, checker, targetExpr);
        const isApiNs = isApiModuleNamespace(ts, checker, targetExpr, apiBarrelRel, relFromRoot, parsed.options);
        if (isGlobal && (keyVal === 'fetch' || keyVal === null)) {
          localFetchHits.push({ line, expr: node.getText(sf) });
        } else if (isGlobal && keyVal === 'EventSource') {
          localSseHits.push({ line, expr: node.getText(sf) });
        } else if (isApiNs && (keyVal === 'api' || keyVal === null) && (layer !== 'api' || rel.endsWith('.tsx'))) {
          apiCallerFiles.add(rel);
          apiSites.push({ file: rel, line });
        }
      }

      // Shorthand object literal references (`const t = { fetch };` / `const o = { api };`)
      if (ts.isShorthandPropertyAssignment(node)) {
        const rawSym = checker.getShorthandAssignmentValueSymbol(node);
        const sym =
          rawSym && (rawSym.flags & ts.SymbolFlags.Alias)
            ? checker.getAliasedSymbol(rawSym)
            : rawSym;
        const domKind = symbolIsDomFetchOrSse(sym);
        const line = sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1;
        if (domKind === 'fetch') {
          localFetchHits.push({ line, expr: node.getText(sf) });
        } else if (domKind === 'EventSource') {
          localSseHits.push({ line, expr: node.getText(sf) });
        } else if (symbolIsCanonicalApi(sym, apiSymbols, apiBarrelRel, relFromRoot)) {
          if (layer !== 'api' || rel.endsWith('.tsx')) {
            apiCallerFiles.add(rel);
            apiSites.push({ file: rel, line });
          }
        }
      }

      // Bare identifier references (fetch, EventSource, api, aliases)
      if (ts.isIdentifier(node)) {
        const parent = node.parent;
        const skipNode =
          (ts.isPropertyAccessExpression(parent) && parent.name === node) ||
          (ts.isPropertyAssignment(parent) && parent.name === node) ||
          ts.isImportSpecifier(parent) ||
          ts.isImportClause(parent) ||
          ts.isNamespaceImport(parent) ||
          ts.isExportSpecifier(parent) ||
          ts.isTypeReferenceNode(parent) ||
          ts.isInterfaceDeclaration(parent) ||
          ts.isTypeAliasDeclaration(parent) ||
          (ts.isParameter(parent) && parent.name === node) ||
          (ts.isVariableDeclaration(parent) && parent.name === node) ||
          (ts.isFunctionDeclaration(parent) && parent.name === node);

        if (!skipNode) {
          const sym = resolveCanonicalSymbol(ts, checker, node);
          const domKind = symbolIsDomFetchOrSse(sym);
          const line = sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1;
          if (domKind === 'fetch') {
            localFetchHits.push({ line, expr: node.text });
          } else if (domKind === 'EventSource') {
            localSseHits.push({ line, expr: node.text });
          } else if (symbolIsCanonicalApi(sym, apiSymbols, apiBarrelRel, relFromRoot)) {
            if (layer !== 'api' || rel.endsWith('.tsx')) {
              apiCallerFiles.add(rel);
              apiSites.push({ file: rel, line });
            }
          }
        }
      }
      ts.forEachChild(node, visit);
    };
    visit(sf);

    for (const fh of localFetchHits) {
      fetchSites.push({ file: rel, line: fh.line, expr: fh.expr });
      if (!fetchOwners.has(rel)) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E035',
            file: rel,
            line: fh.line,
            layer: `web-ui:${layer}`,
            forbidden: `Direct/aliased/reflective fetch access '${fh.expr}' outside authorized API transport layer`,
            soleOwner: `[${[...fetchOwners].join(', ')}]`,
            replacement: 'Route HTTP requests through web-ui/src/lib/api.ts so auth, space headers, and error handling stay unified.',
            inspectTarget: rel,
          })
        );
      }
    }

    for (const sh of localSseHits) {
      sseSites.push({ file: rel, line: sh.line, expr: sh.expr });
      if (!sseOwners.has(rel)) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E036',
            file: rel,
            line: sh.line,
            layer: `web-ui:${layer}`,
            forbidden: `Direct/aliased/reflective EventSource access '${sh.expr}' outside authorized SSE owner`,
            soleOwner: `[${[...sseOwners].join(', ')}]`,
            replacement: 'Use subscribeEvents() from web-ui/src/lib/api.ts instead of opening raw EventSource handles.',
            inspectTarget: rel,
          })
        );
      }
    }
  }

  // 3. Value import cycles (must be 0)
  const sccs = tarjanSccs(adj);
  for (const comp of sccs) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E031',
        file: comp[0],
        layer: 'web-ui',
        forbidden: `Cyclic value import chain in Web UI: ${comp.join(' <-> ')}`,
        soleOwner: 'web-ui/src (acyclic module graph)',
        replacement: 'Break the import cycle by extracting shared types into types/ or pure helpers into lib/.',
        inspectTarget: comp[0],
      })
    );
  }

  // 4. Raw `api` singleton caller boundary (independent hard ban on .tsx views)
  for (const owner of [...rawApiOwners].sort()) {
    if (owner.endsWith('.tsx')) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E037',
          file: 'architecture/contract.json',
          layer: 'governance',
          forbidden: `React view component '${owner}' (.tsx) is permanently banned from webui_boundaries.raw_api_owners`,
          soleOwner: 'Non-TSX hooks/state owners in webui_boundaries.raw_api_owners',
          replacement: `Remove '${owner}' from raw_api_owners and extract daemon API calls into a guarded .ts hook.`,
          inspectTarget: owner,
        })
      );
    } else if (!apiCallerFiles.has(owner)) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E038',
          file: 'architecture/contract.json',
          layer: 'governance',
          forbidden: `Stale raw_api_owners entry '${owner}' no longer calls raw api`,
          soleOwner: 'architecture/contract.json (webui_boundaries.raw_api_owners)',
          replacement: `Remove '${owner}' from raw_api_owners to ratchet down direct api singleton callers.`,
          inspectTarget: owner,
        })
      );
    }
  }
  for (const legacy of [...legacyTsxApiCallers].sort()) {
    errors.push(
      formatArchDiag({
        code: 'ARCH-E038',
        file: 'architecture/contract.json',
        layer: 'governance',
        forbidden: `Legacy TSX API caller allowlist is permanently closed at 0 (found '${legacy}')`,
        soleOwner: 'architecture/contract.json (webui_boundaries.legacy_tsx_api_callers)',
        replacement: `Keep legacy_tsx_api_callers empty and extract daemon API calls from '${legacy}' into a guarded .ts hook.`,
        inspectTarget: legacy,
      })
    );
  }
  for (const caller of [...apiCallerFiles].sort()) {
    const isTsx = caller.endsWith('.tsx');
    if (!isTsx && rawApiOwners.has(caller)) continue;
    errors.push(
      formatArchDiag({
        code: 'ARCH-E037',
        file: caller,
        layer: `web-ui:${fileLayerMap[caller] || 'unknown'}`,
        forbidden: isTsx
          ? `Direct 'api' transport call in React view component '${caller}' (.tsx views are unconditionally banned from raw api)`
          : `Unregistered 'api' transport caller '${caller}'`,
        soleOwner: 'Guarded .ts hooks in architecture/contract.json (webui_boundaries.raw_api_owners)',
        replacement: isTsx
          ? 'Extract daemon API calls into a dedicated guarded .ts hook (useLatestRequest / useDraftSaveGuard) instead of calling api inside .tsx views.'
          : 'Register the new .ts state hook in webui_boundaries.raw_api_owners after adding space/race guards.',
        inspectTarget: caller,
      })
    );
  }

  // 5. Canonical declaration-provenance verification for required_hook_guards!
  const reqGuards = wb.required_hook_guards || {};
  const sfByRel = new Map(prodSfs.map((sf) => [relFromRoot(sf.fileName), sf]));
  for (const [rel, guards] of Object.entries(reqGuards)) {
    const sf = sfByRel.get(rel);
    if (!sf) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E039',
          file: rel,
          layer: 'web-ui:components',
          forbidden: `Missing audited Web UI hook file '${rel}'`,
          soleOwner: 'architecture/contract.json (webui_boundaries.required_hook_guards)',
          replacement: 'Restore the guarded hook or update required_hook_guards after explicit review.',
          inspectTarget: rel,
        })
      );
      continue;
    }
    const verifiedCanonicalGuards = new Set();
    const visitCalls = (node) => {
      if (ts.isCallExpression(node)) {
        const calleeNode = ts.isPropertyAccessExpression(node.expression) ? node.expression.name : node.expression;
        const sym = resolveCanonicalSymbol(ts, checker, calleeNode);
        if (sym) {
          const canonicalName = sym.getName();
          const expectedOwners = guardOwners[canonicalName];
          if (expectedOwners) {
            const decls = sym.getDeclarations() || [];
            const matchesOwner = decls.some((d) => expectedOwners.includes(relFromRoot(d.getSourceFile().fileName)));
            if (matchesOwner) {
              verifiedCanonicalGuards.add(canonicalName);
            }
          }
        }
      }
      ts.forEachChild(node, visitCalls);
    };
    visitCalls(sf);

    for (const guardName of guards) {
      if (!verifiedCanonicalGuards.has(guardName)) {
        const expectedFiles = (guardOwners[guardName] || []).join(' | ') || 'canonical guard owner';
        errors.push(
          formatArchDiag({
            code: 'ARCH-E039',
            file: rel,
            layer: 'web-ui:components',
            forbidden: `Missing canonical call to '${guardName}(...)' declared in [${expectedFiles}] (local/shadowed fakes rejected)`,
            soleOwner: expectedFiles,
            replacement: `Import and call canonical ${guardName}(...) from ${expectedFiles}.`,
            inspectTarget: rel,
          })
        );
      }
    }
  }

  return {
    errors,
    stats: {
      tsVersion: ts.version,
      prodFiles: prodSfs.length,
      layers: layerCounts,
      fetchSites,
      sseSites,
      apiCallers: [...apiCallerFiles].sort(),
      legacyTsxApiCallers: [...legacyTsxApiCallers].sort(),
      valueCycles: sccs.length,
      reverseLayerEdges,
      prodToTestImports,
      featureCrossImports,
    },
  };
}

export function evaluateDocsPaths(rootDir, contract) {
  const errors = [];
  const docFiles = contract.docs_checked || [];
  const backtickPathRe = /`((?:crates|tools|web-ui|scripts|fixtures|docs|architecture)\/[A-Za-z0-9_./-]+)`/g;
  const mdLinkRe = /\[[^\]]+\]\(([^)\s]+)\)/g;
  for (const relDoc of docFiles) {
    const absDoc = path.join(rootDir, relDoc);
    if (!fs.existsSync(absDoc)) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E040',
          file: relDoc,
          layer: 'docs',
          forbidden: `Missing governed architecture document '${relDoc}'`,
          soleOwner: 'architecture/contract.json (docs_checked)',
          replacement:
            relDoc === 'docs/architecture-map.md'
              ? 'Run `node scripts/arch-guard.mjs generate-map` to regenerate docs/architecture-map.md.'
              : `Restore '${relDoc}'.`,
          inspectTarget: relDoc,
        })
      );
      continue;
    }
    const text = fs.readFileSync(absDoc, 'utf8');
    // Reject any local absolute path (including /tmp/, /Users/, /home/, file:///)
    if (/(?:file:\/\/\/|(?:^|[\s(`"'])(?:\/Users\/|\/home\/|\/tmp\/|\/var\/)|[A-Z]:\\)/m.test(text)) {
      errors.push(
        formatArchDiag({
          code: 'ARCH-E040',
          file: relDoc,
          layer: 'docs',
          forbidden: `Absolute local filesystem path leaked into ${relDoc}`,
          soleOwner: relDoc,
          replacement: 'Use strictly repo-relative POSIX paths in tracked documentation.',
          inspectTarget: relDoc,
        })
      );
    }

    const checked = new Set();
    let m;
    while ((m = backtickPathRe.exec(text)) !== null) {
      const cited = m[1].replace(/[:#].*$/, '');
      if (cited.includes('*') || cited.includes('<') || checked.has(cited)) continue;
      checked.add(cited);
      if (!fs.existsSync(path.join(rootDir, cited))) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E040',
            file: relDoc,
            layer: 'docs',
            forbidden: `Cited repo path does not exist: '${cited}'`,
            soleOwner: relDoc,
            replacement: 'Fix or remove the stale path reference.',
            inspectTarget: relDoc,
          })
        );
      }
    }

    // Validate Markdown links `[label](relative/path)` too
    const docDir = path.dirname(absDoc);
    while ((m = mdLinkRe.exec(text)) !== null) {
      const target = m[1].replace(/#.*$/, '');
      if (!target || /^(?:https?:|mailto:|#)/.test(target)) continue;
      const resolvedAbs = path.resolve(docDir, target);
      if (!fs.existsSync(resolvedAbs)) {
        errors.push(
          formatArchDiag({
            code: 'ARCH-E040',
            file: relDoc,
            layer: 'docs',
            forbidden: `Broken Markdown link target '${m[1]}' in ${relDoc}`,
            soleOwner: relDoc,
            replacement: 'Fix or remove the broken relative Markdown link.',
            inspectTarget: relDoc,
          })
        );
      }
    }
  }
  return errors;
}
