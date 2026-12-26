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

CHANGED="$(collect_changed_files | sort -u | sed '/^$/d')"
if [ -z "$CHANGED" ]; then
  echo "No changed files detected; running fixtures + architecture policy + arch-guard + structural ratchet."
  node scripts/check-fixtures.mjs
  node scripts/check-architecture-policy.mjs --self-test
  node scripts/check-architecture-policy.mjs
  node scripts/arch-guard.mjs --self-test
  node scripts/arch-guard.mjs check-map
  node scripts/arch-guard.mjs check --skip-clippy
  node scripts/check-size-ratchet.mjs --skip-clippy
  exit 0
fi

FILE_COUNT="$(printf '%s\n' "$CHANGED" | wc -l | tr -d ' ')"
echo "==> [check-changed] Detected ${FILE_COUNT} changed file(s)"

echo "==> [1/4] Canonical fixtures, architecture policy, arch-guard self-test & hygiene"
node scripts/check-fixtures.mjs
node scripts/check-architecture-policy.mjs --self-test
node scripts/check-architecture-policy.mjs
python3 scripts/check-rust-coverage.py --self-test
node scripts/arch-guard.mjs --self-test
node scripts/arch-guard.mjs check-map

if printf '%s\n' "$CHANGED" | grep -q '^scripts/install\.sh$'; then
  echo "==> [shell] Syntax checking scripts/install.sh"
  sh -n scripts/install.sh
fi

WEB_CHANGED=0
if printf '%s\n' "$CHANGED" | grep -q '^web-ui/'; then
  WEB_CHANGED=1
fi

TOUCHED_PKGS="$(printf '%s\n' "$CHANGED" | node scripts/workspace-inventory.mjs --packages-for-files)"
CARGO_ROOT_CHANGED=0
if printf '%s\n' "$CHANGED" | grep -qE '^(Cargo\.toml|Cargo\.lock|clippy\.toml|architecture/contract\.json|scripts/arch-guard\.mjs|scripts/arch_guard/|scripts/workspace-inventory\.mjs|scripts/check-size-ratchet\.mjs|scripts/check-rust-coverage\.py|tools/|.*/build\.rs$)'; then
  CARGO_ROOT_CHANGED=1
fi

if [ "$WEB_CHANGED" -eq 1 ]; then
  echo "==> [2/4] Web UI typecheck & Vitest"
  (cd web-ui && npx tsc -b && npx vitest run)
else
  echo "==> [2/4] Web UI unchanged (skipped)"
fi

if [ -n "$TOUCHED_PKGS" ] || [ "$CARGO_ROOT_CHANGED" -eq 1 ]; then
  if [ "$CARGO_ROOT_CHANGED" -eq 1 ]; then
    echo "==> [3/4] Root Cargo/governance config changed -> checking workspace"
    cargo test --workspace --no-run
  fi
  if [ -n "$TOUCHED_PKGS" ]; then
    PKG_ARGS=()
    for p in $TOUCHED_PKGS; do
      PKG_ARGS+=("-p" "$p")
    done
    echo "==> [3/4] Running Rust tests for touched packages: ${TOUCHED_PKGS//$'\n'/, }"
    if command -v cargo-nextest >/dev/null 2>&1; then
      cargo nextest run "${PKG_ARGS[@]}" --no-fail-fast --color never --show-progress none --no-input-handler
    else
      cargo test "${PKG_ARGS[@]}" -- --test-threads=4
    fi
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
  node scripts/arch-guard.mjs check --skip-clippy
else
  CLIPPY_JSON="$(mktemp "${TMPDIR:-/tmp}/cf-clippy-changed.XXXXXX")"
  trap 'rm -f "$CLIPPY_JSON"' EXIT
  node scripts/check-size-ratchet.mjs --dump-clippy-json "$CLIPPY_JSON"
  node scripts/arch-guard.mjs check --clippy-json "$CLIPPY_JSON"
fi

echo "INCREMENTAL CHECKS PASSED. Run ./scripts/check-coverage.sh before committing."
