#!/usr/bin/env bash
# Fast incremental local verification gate for Chaosfold iteration.
# Runs fixtures, structural/boundary ratchets, and tests scoped to changed Rust crates / Web UI.
# Always run `./scripts/check-coverage.sh` before committing or marking a task complete.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

BASE_REF=""
SKIP_CLIPPY=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    --base)
      shift
      BASE_REF="${1:-}"
      [ -n "$BASE_REF" ] || { echo "ERROR: --base requires a git ref" >&2; exit 2; }
      shift
      ;;
    --skip-clippy)
      SKIP_CLIPPY=1
      shift
      ;;
    -h|--help)
      echo "Usage: $(basename "$0") [--base <git-ref>] [--skip-clippy]"
      exit 0
      ;;
    *)
      echo "ERROR: Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

if [ -n "$BASE_REF" ]; then
  if ! git rev-parse --verify "${BASE_REF}^{commit}" >/dev/null 2>&1; then
    echo "ERROR: Invalid --base git ref: $BASE_REF" >&2
    exit 2
  fi
fi

collect_changed_files() {
  if [ -n "$BASE_REF" ]; then
    git diff --name-only "$BASE_REF"
    git ls-files --others --exclude-standard
  else
    local dirty_tracked dirty_untracked
    dirty_tracked="$(git diff --name-only HEAD)"
    dirty_untracked="$(git ls-files --others --exclude-standard)"
    if [ -n "$dirty_tracked" ] || [ -n "$dirty_untracked" ]; then
      if [ -n "$dirty_tracked" ]; then
        printf '%s\n' "$dirty_tracked"
      fi
      if [ -n "$dirty_untracked" ]; then
        printf '%s\n' "$dirty_untracked"
      fi
    elif git rev-parse --verify HEAD~1 >/dev/null 2>&1; then
      git diff --name-only HEAD~1..HEAD
    fi
  fi
}

DIFF_RANGE=""
if [ -n "$BASE_REF" ]; then
  DIFF_RANGE="$BASE_REF"
elif [ -n "$(git diff --name-only HEAD)" ] || [ -n "$(git ls-files --others --exclude-standard)" ]; then
  DIFF_RANGE="HEAD"
elif git rev-parse --verify HEAD~1 >/dev/null 2>&1; then
  DIFF_RANGE="HEAD~1..HEAD"
fi

CHANGED="$(collect_changed_files | sort -u | sed '/^$/d')"
if [ -z "$CHANGED" ]; then
  echo "No changed files detected; running fixtures + arch-guard + structural ratchet."
  node scripts/check-fixtures.mjs --include-untracked
  node scripts/arch-guard.mjs --self-test
  node scripts/arch-guard.mjs check --check-map --skip-clippy
  node scripts/check-size-ratchet.mjs --skip-clippy
  exit 0
fi

FILE_COUNT="$(printf '%s\n' "$CHANGED" | wc -l | tr -d ' ')"
echo "==> [check-changed] Detected ${FILE_COUNT} changed file(s)"

echo "==> [1/4] Canonical fixtures, coverage-policy & arch-guard self-tests"
node scripts/check-fixtures.mjs --include-untracked
python3 scripts/check-rust-coverage.py --self-test
node scripts/arch-guard.mjs --self-test

if grep -q '^scripts/install\.sh$' <<< "$CHANGED"; then
  echo "==> [shell] Syntax checking scripts/install.sh"
  sh -n scripts/install.sh
fi

WEB_CHANGED=0
if grep -q '^web-ui/' <<< "$CHANGED"; then
  WEB_CHANGED=1
fi

BINDINGS_JSON="$(printf '%s\n' "$CHANGED" | node scripts/workspace-inventory.mjs --bindings-for-files)"
NON_BRANDING_PROD_CHANGED="$(printf '%s\n' "$CHANGED" | grep -vE '^(crates/core/src/branding\.rs|.*(/tests\.rs|_tests\.rs))$' || true)"
if [ -n "$NON_BRANDING_PROD_CHANGED" ]; then
  if [ "$NON_BRANDING_PROD_CHANGED" = "$CHANGED" ]; then
    UPGRADE_BINDING_JSON="$BINDINGS_JSON"
  else
    UPGRADE_BINDING_JSON="$(printf '%s\n' "$NON_BRANDING_PROD_CHANGED" | node scripts/workspace-inventory.mjs --bindings-for-files)"
  fi
  UPGRADE_BINDING_HIT="$(printf '%s' "$UPGRADE_BINDING_JSON" | node -e 'const d = JSON.parse(require("fs").readFileSync(0,"utf8")); console.log((d.matched_binding_ids || []).includes("store_projection_warm_cache_upgrade") ? "1" : "0");')"
  if [ "$UPGRADE_BINDING_HIT" = "1" ]; then
    SCHEMA_VER_BUMPED=0
    if [ -n "$DIFF_RANGE" ]; then
      SCHEMA_VER_BUMPED="$(git diff --no-ext-diff --no-color "$DIFF_RANGE" -- crates/core/src/branding.rs | node -e '
        const lines = require("fs").readFileSync(0, "utf8").split(/\r?\n/);
        const re = /^([+-])\s*pub const SQLITE_SCHEMA_VERSION:\s*u32\s*=\s*(\d[\d_]*)(?:u32)?;/;
        let oldVer = null, newVer = null;
        for (const line of lines) {
          const m = re.exec(line);
          if (!m) continue;
          const parsed = Number(m[2].replace(/_/g, ""));
          if (m[1] === "-") oldVer = parsed;
          if (m[1] === "+") newVer = parsed;
        }
        console.log(oldVer !== null && newVer !== null && newVer > oldVer ? "1" : "0");
      ')"
    fi
    if [ "$SCHEMA_VER_BUMPED" -eq 0 ]; then
      echo "NOTICE [UPGRADE CHECK]: Files governed by store_projection_warm_cache_upgrade changed without bumping SQLITE_SCHEMA_VERSION in crates/core/src/branding.rs."
      echo "  Verify 100% doctor_verify() digest parity against frozen warm cache/index.db rows, or bump SQLITE_SCHEMA_VERSION (keeping OPLOG/SNAPSHOT frozen)."
    fi
  fi
fi
DIRECT_PKGS="$(printf '%s' "$BINDINGS_JSON" | node -e 'const d = JSON.parse(require("fs").readFileSync(0,"utf8")); for (const p of d.direct_packages || []) console.log(p);')"
BOUND_FILTERS="$(printf '%s' "$BINDINGS_JSON" | node -e 'const d = JSON.parse(require("fs").readFileSync(0,"utf8")); const direct = new Set(d.direct_packages || []); for (const tf of d.test_filters || []) { if (!direct.has(tf.package)) console.log(`${tf.package}\t${tf.filter}\t${tf.binding_id}`); }')"
ALL_MATCHED_FILTERS="$(printf '%s' "$BINDINGS_JSON" | node -e 'const d = JSON.parse(require("fs").readFileSync(0,"utf8")); for (const tf of d.test_filters || []) { console.log(`${tf.package}\t${tf.filter}\t${tf.binding_id}`); }')"
CONTRACT_CHANGED=0
CONTRACT_WEB_CHANGED=0
CONTRACT_NON_WEB_CHANGED=0
if grep -q '^architecture/contract\.json$' <<< "$CHANGED"; then
  CONTRACT_CHANGED=1
  BASE_CONTRACT_REF="${BASE_REF:-HEAD}"
  if [ "$DIFF_RANGE" = "HEAD~1..HEAD" ]; then
    BASE_CONTRACT_REF="HEAD~1"
  fi
  CONTRACT_SCOPE_FLAGS="$({ git show "${BASE_CONTRACT_REF}:architecture/contract.json" 2>/dev/null || true; } | node -e '
    const fs = require("fs");
    try {
      const oldRaw = fs.readFileSync(0, "utf8");
      if (!oldRaw.trim()) { console.log("1 1"); process.exit(0); }
      const oldObj = JSON.parse(oldRaw);
      const curObj = JSON.parse(fs.readFileSync("architecture/contract.json", "utf8"));
      const keys = new Set([...Object.keys(oldObj), ...Object.keys(curObj)]);
      let webChanged = false;
      let nonWebChanged = false;
      for (const k of keys) {
        if (JSON.stringify(oldObj[k]) !== JSON.stringify(curObj[k])) {
          if (k === "webui_boundaries") webChanged = true;
          else nonWebChanged = true;
        }
      }
      console.log(`${webChanged ? 1 : 0} ${nonWebChanged ? 1 : 0}`);
    } catch {
      console.log("1 1");
    }
  ')"
  read -r CONTRACT_WEB_CHANGED CONTRACT_NON_WEB_CHANGED <<< "$CONTRACT_SCOPE_FLAGS"
  if [ "$CONTRACT_WEB_CHANGED" -eq 1 ]; then
    WEB_CHANGED=1
  fi
fi
TOUCHED_PKGS="$(printf '%s' "$BINDINGS_JSON" | node -e 'const d = JSON.parse(require("fs").readFileSync(0,"utf8")); const s = new Set([...(d.direct_packages || []), ...(d.bound_packages || [])]); for (const p of [...s].sort()) console.log(p);')"
CARGO_ROOT_CHANGED=0
if [ "$CONTRACT_NON_WEB_CHANGED" -eq 1 ] || grep -qE '^(Cargo\.toml|Cargo\.lock|clippy\.toml|scripts/arch-guard\.mjs|scripts/arch_guard/|scripts/workspace-inventory\.mjs|scripts/check-size-ratchet\.mjs|scripts/check-rust-coverage\.py|tools/|.*/build\.rs$)' <<< "$CHANGED"; then
  CARGO_ROOT_CHANGED=1
fi

if [ "$WEB_CHANGED" -eq 1 ]; then
  echo "==> [2/4] Web UI typecheck & Vitest"
  (cd web-ui && npx tsc -b && npx vitest run)
else
  echo "==> [2/4] Web UI unchanged (skipped)"
fi

verify_binding_filters_batched() {
  local filters_tsv="$1"
  local pkgs
  pkgs="$(printf '%s\n' "$filters_tsv" | awk -F'\t' 'NF >= 3 {print $1}' | sort -u)"
  local pkg
  for pkg in $pkgs; do
    local out_file
    out_file="$(mktemp "${TMPDIR:-/tmp}/cf-bound-list.XXXXXX")"
    local mode="cargo"
    if command -v cargo-nextest >/dev/null 2>&1; then
      mode="nextest"
      if ! cargo nextest list -p "$pkg" --run-ignored default --message-format json --color never </dev/null >"$out_file"; then
        rm -f "$out_file"
        return 1
      fi
    else
      if ! cargo test -p "$pkg" -- --list </dev/null >"$out_file"; then
        rm -f "$out_file"
        return 1
      fi
    fi
    if ! printf '%s\n' "$filters_tsv" | node -e '
      const fs = require("fs");
      const pkg = process.argv[1];
      const mode = process.argv[2];
      const listPath = process.argv[3];
      const rawText = fs.readFileSync(listPath, "utf8");
      let tests = [];
      if (mode === "nextest") {
        const parsed = JSON.parse(rawText);
        for (const suite of Object.values(parsed["rust-suites"] || {})) {
          if (suite["package-name"] && suite["package-name"] !== pkg) continue;
          for (const [name, meta] of Object.entries(suite.testcases || {})) {
            if (meta?.["filter-match"]?.status === "matches") {
              tests.push(name);
            }
          }
        }
      } else {
        tests = rawText
          .split(/\r?\n/)
          .filter((l) => l.endsWith(": test"))
          .map((l) => l.slice(0, -6).trim());
      }
      const rows = fs.readFileSync(0, "utf8").split(/\r?\n/).filter(Boolean);
      const failures = [];
      for (const row of rows) {
        const [rPkg, filter, bindingId] = row.split("\t");
        if (rPkg !== pkg) continue;
        if (!tests.some((t) => t.includes(filter))) {
          failures.push(`ERROR: behavioral_test_bindings[${bindingId}] (${pkg} :: ${filter}) discovered 0 tests under ${mode}!`);
        }
      }
      if (failures.length > 0) {
        console.error(failures.join("\n"));
        process.exit(1);
      }
    ' "$pkg" "$mode" "$out_file"; then
      rm -f "$out_file"
      return 1
    fi
    rm -f "$out_file"
  done
}

run_filtered_binding_test() {
  local pkg="$1"
  local filter="$2"
  local binding_id="$3"
  echo "==> [3/4] Running bound behavioral test [${binding_id}]: ${pkg} :: ${filter}"
  if command -v cargo-nextest >/dev/null 2>&1; then
    cargo nextest run -p "$pkg" --no-tests=fail --no-fail-fast --color never --show-progress none --no-input-handler -- "$filter" </dev/null
  else
    local out_file
    out_file="$(mktemp "${TMPDIR:-/tmp}/cf-bound-test.XXXXXX")"
    if ! cargo test -p "$pkg" "$filter" -- --test-threads=4 </dev/null | tee "$out_file"; then
      rm -f "$out_file"
      return 1
    fi
    if ! grep -Eq 'test result: ok\. [1-9][0-9]* passed;' "$out_file"; then
      echo "ERROR: behavioral_test_bindings[${binding_id}] (${pkg} :: ${filter}) executed 0 passing tests under cargo test!" >&2
      rm -f "$out_file"
      return 1
    fi
    rm -f "$out_file"
  fi
}

if [ -n "$DIRECT_PKGS" ] || [ -n "$BOUND_FILTERS" ] || [ "$CARGO_ROOT_CHANGED" -eq 1 ]; then
  if [ "$CARGO_ROOT_CHANGED" -eq 1 ]; then
    echo "==> [3/4] Root Cargo/governance config changed -> checking workspace"
    cargo test --workspace --no-run
  fi
  if [ "$CONTRACT_NON_WEB_CHANGED" -eq 1 ]; then
    ALL_CONTRACT_FILTERS="$(node -e 'const c = JSON.parse(require("fs").readFileSync("architecture/contract.json","utf8")); for (const b of c.behavioral_test_bindings || []) for (const tf of b.test_filters || []) console.log(`${tf.package}\t${tf.filter}\t${b.id}`);')"
    if [ -n "$ALL_CONTRACT_FILTERS" ]; then
      echo "==> [3/4] Verifying all declared behavioral_test_bindings filters discover live tests (batched per package)"
      verify_binding_filters_batched "$ALL_CONTRACT_FILTERS"
    fi
  elif [ -n "$ALL_MATCHED_FILTERS" ]; then
    verify_binding_filters_batched "$ALL_MATCHED_FILTERS"
  fi
  if [ -n "$DIRECT_PKGS" ]; then
    PKG_ARGS=()
    for p in $DIRECT_PKGS; do
      PKG_ARGS+=("-p" "$p")
    done
    echo "==> [3/4] Running Rust tests for touched packages: ${DIRECT_PKGS//$'\n'/, }"
    if command -v cargo-nextest >/dev/null 2>&1; then
      cargo nextest run "${PKG_ARGS[@]}" --no-fail-fast --color never --show-progress none --no-input-handler
    else
      cargo test "${PKG_ARGS[@]}" -- --test-threads=4
    fi
  fi
  FILTERS_TO_RUN="$BOUND_FILTERS"
  if ! command -v cargo-nextest >/dev/null 2>&1 && [ -n "$ALL_MATCHED_FILTERS" ]; then
    FILTERS_TO_RUN="$ALL_MATCHED_FILTERS"
  fi
  if [ -n "$FILTERS_TO_RUN" ]; then
    while IFS=$'\t' read -r b_pkg b_filter b_id <&3; do
      [ -n "$b_pkg" ] || continue
      run_filtered_binding_test "$b_pkg" "$b_filter" "$b_id"
    done 3<<< "$FILTERS_TO_RUN"
  fi
else
  echo "==> [3/4] Rust packages unchanged (skipped)"
fi

echo "==> [4/4] Structural size & compiler-enforced architecture guard"
if [ "$SKIP_CLIPPY" -eq 1 ] || { [ -z "$TOUCHED_PKGS" ] && [ "$CARGO_ROOT_CHANGED" -eq 0 ]; }; then
  if [ "$SKIP_CLIPPY" -eq 1 ]; then
    echo "NOTICE: PARTIAL VERIFICATION (clippy skipped via --skip-clippy; forbidden in check-coverage.sh/CI)"
  fi
  node scripts/check-size-ratchet.mjs --skip-clippy
  node scripts/arch-guard.mjs check --check-map --skip-clippy
else
  CLIPPY_JSON="$(mktemp "${TMPDIR:-/tmp}/cf-clippy-changed.XXXXXX")"
  trap 'rm -f "$CLIPPY_JSON"' EXIT
  node scripts/check-size-ratchet.mjs --dump-clippy-json "$CLIPPY_JSON"
  node scripts/arch-guard.mjs check --check-map --clippy-json "$CLIPPY_JSON"
fi

echo "INCREMENTAL CHECKS PASSED. Run ./scripts/check-coverage.sh before committing."
