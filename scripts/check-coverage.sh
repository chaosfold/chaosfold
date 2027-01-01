#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
POLICY_FILE="$ROOT_DIR/scripts/coverage-policy.json"

echo "==> [1/5] Canonical fixtures, coverage-policy & arch-guard self-tests"
cd "$ROOT_DIR"
node "$ROOT_DIR/scripts/check-fixtures.mjs" --include-untracked
python3 "$ROOT_DIR/scripts/check-rust-coverage.py" --self-test
node "$ROOT_DIR/scripts/arch-guard.mjs" --self-test

echo "==> [2/5] Web UI tiered coverage (Vitest + V8), production build, single-pass Clippy ratchet & arch-guard"
cd "$ROOT_DIR/web-ui"
npm run test:cov
npm run build
cd "$ROOT_DIR"
CLIPPY_JSON="$(mktemp "${TMPDIR:-/tmp}/cf-clippy-stream.XXXXXX")"
COV_PROF_DIR=""
cleanup_tmp() {
  rm -f "$CLIPPY_JSON"
  if [ -n "$COV_PROF_DIR" ]; then
    rm -rf "$COV_PROF_DIR"
  fi
}
trap cleanup_tmp EXIT
node "$ROOT_DIR/scripts/check-size-ratchet.mjs" --dump-clippy-json "$CLIPPY_JSON"
node "$ROOT_DIR/scripts/arch-guard.mjs" check --check-map --clippy-json "$CLIPPY_JSON"

echo "==> [3/5] Rust workspace tests & tiered LLVM line/function coverage gate"
cd "$ROOT_DIR"
COV_PROF_DIR="$(mktemp -d "${TMPDIR:-/tmp}/cf-llvm-cov-prof.XXXXXX")"
SUMMARY_JSON="$COV_PROF_DIR/summary.json"
FAIL_FILES="$COV_PROF_DIR/fail_files.txt"

if command -v cargo-llvm-cov >/dev/null 2>&1; then
  if [ "${CHAOSFOLD_DISABLE_NEXTEST:-0}" != "1" ] && command -v cargo-nextest >/dev/null 2>&1; then
    echo "    (using cargo-llvm-cov + cargo-nextest)"
    KERNEL_REQUIRE_EMBEDDED_UI=1 cargo llvm-cov nextest \
      --workspace \
      --ignore-filename-regex '(\.cargo|/rustc/|/tests/|/target/|_tests\.rs$|/tests\.rs$)' \
      --json \
      --summary-only \
      --output-path "$SUMMARY_JSON"
  else
    echo "    (using cargo-llvm-cov)"
    KERNEL_REQUIRE_EMBEDDED_UI=1 cargo llvm-cov \
      --workspace \
      --ignore-filename-regex '(\.cargo|/rustc/|/tests/|/target/|_tests\.rs$|/tests\.rs$)' \
      --json \
      --summary-only \
      --output-path "$SUMMARY_JSON"
  fi
  python3 "$ROOT_DIR/scripts/check-rust-coverage.py" "$SUMMARY_JSON" "$ROOT_DIR" "$POLICY_FILE" "$FAIL_FILES"
else
  SYSROOT="$(rustc --print sysroot)"
  HOST_TRIPLE="$(rustc -vV | awk '/^host:/ {print $2}')"
  LLVM_BIN_DIR="$SYSROOT/lib/rustlib/$HOST_TRIPLE/bin"
  if [ ! -x "$LLVM_BIN_DIR/llvm-profdata" ] || [ ! -x "$LLVM_BIN_DIR/llvm-cov" ]; then
    echo "ERROR: Neither cargo-llvm-cov nor rustc llvm-tools ($LLVM_BIN_DIR/llvm-cov, llvm-profdata) is available." >&2
    echo "Install via: rustup component add llvm-tools-preview  (or cargo install cargo-llvm-cov)" >&2
    exit 1
  fi

  COV_TARGET_DIR="${CHAOSFOLD_COV_TARGET_DIR:-${TMPDIR:-/tmp}/cf-llvm-cov-target}"
  COV_JOBS="${CHAOSFOLD_COV_JOBS:-$(sysctl -n hw.ncpu 2>/dev/null || nproc 2>/dev/null || echo 4)}"
  echo "    (using LLVM toolchain at $LLVM_BIN_DIR; target=$COV_TARGET_DIR; jobs=$COV_JOBS)"
  KERNEL_REQUIRE_EMBEDDED_UI=1 \
    RUSTFLAGS="-C instrument-coverage" \
    LLVM_PROFILE_FILE="$COV_PROF_DIR/build-%4m.profraw" \
    CARGO_TARGET_DIR="$COV_TARGET_DIR" \
    cargo test --workspace --no-run --message-format=json-render-diagnostics > "$COV_PROF_DIR/build.jsonl"

  rm -f "$COV_PROF_DIR"/build-*.profraw

  if [ "${CHAOSFOLD_DISABLE_NEXTEST:-0}" != "1" ] && command -v cargo-nextest >/dev/null 2>&1; then
    echo "    (running tests via cargo-nextest)"
    KERNEL_REQUIRE_EMBEDDED_UI=1 \
      RUSTFLAGS="-C instrument-coverage" \
      LLVM_PROFILE_FILE="$COV_PROF_DIR/run-%8m.profraw" \
      CARGO_TARGET_DIR="$COV_TARGET_DIR" \
      cargo nextest run --workspace --no-fail-fast --color never --show-progress none --no-input-handler
  else
    KERNEL_REQUIRE_EMBEDDED_UI=1 \
      RUSTFLAGS="-C instrument-coverage" \
      LLVM_PROFILE_FILE="$COV_PROF_DIR/run-%8m.profraw" \
      CARGO_TARGET_DIR="$COV_TARGET_DIR" \
      cargo test --workspace -- --test-threads=4
  fi

  python3 - "$COV_PROF_DIR/build.jsonl" "$COV_PROF_DIR/objects.txt" <<'PY'
import json, os, sys
seen = set()
objs = []
with open(sys.argv[1], 'r', encoding='utf-8') as f:
    for line in f:
        line = line.strip()
        if not line.startswith('{'):
            continue
        try:
            msg = json.loads(line)
        except Exception:
            continue
        if msg.get('reason') == 'compiler-artifact':
            exe = msg.get('executable')
            if exe and os.path.isfile(exe) and exe not in seen:
                seen.add(exe)
                objs.append(exe)
with open(sys.argv[2], 'w', encoding='utf-8') as out:
    for o in objs:
        out.write(o + '\n')
PY

  "$LLVM_BIN_DIR/llvm-profdata" merge --num-threads="$COV_JOBS" -sparse "$COV_PROF_DIR"/run-*.profraw -o "$COV_PROF_DIR/merged.profdata"

  OBJ_ARGS=()
  while IFS= read -r obj; do
    [ -n "$obj" ] || continue
    if [ "${#OBJ_ARGS[@]}" -eq 0 ]; then
      OBJ_ARGS+=("$obj")
    else
      OBJ_ARGS+=("-object" "$obj")
    fi
  done < "$COV_PROF_DIR/objects.txt"

  SRC_ROOT_ARGS=()
  while IFS= read -r src_rel; do
    [ -n "$src_rel" ] || continue
    SRC_ROOT_ARGS+=("$ROOT_DIR/$src_rel")
  done < <(node "$ROOT_DIR/scripts/workspace-inventory.mjs" --src-roots)

  "$LLVM_BIN_DIR/llvm-cov" export \
    --num-threads="$COV_JOBS" \
    --summary-only \
    --instr-profile="$COV_PROF_DIR/merged.profdata" \
    --ignore-filename-regex='(\.cargo|/rustc/|/tests/|/target/|_tests\.rs$|/tests\.rs$)' \
    "${OBJ_ARGS[@]}" "${SRC_ROOT_ARGS[@]}" > "$SUMMARY_JSON"

  if ! python3 "$ROOT_DIR/scripts/check-rust-coverage.py" "$SUMMARY_JSON" "$ROOT_DIR" "$POLICY_FILE" "$FAIL_FILES"; then
    if [ -s "$FAIL_FILES" ]; then
      FAIL_FILE_ARGS=()
      while IFS= read -r fpath; do
        [ -n "$fpath" ] || continue
        FAIL_FILE_ARGS+=("$fpath")
      done < "$FAIL_FILES"
      if [ "${#FAIL_FILE_ARGS[@]}" -gt 0 ]; then
        echo "  --- uncovered functions in ${#FAIL_FILE_ARGS[@]} file(s) ---" >&2
        "$LLVM_BIN_DIR/llvm-cov" report --show-functions \
          --num-threads="$COV_JOBS" \
          --instr-profile="$COV_PROF_DIR/merged.profdata" \
          "${OBJ_ARGS[@]}" "${FAIL_FILE_ARGS[@]}" \
          | awk '/^File / || /^Name / || /^---/ || /^TOTAL / || ($6 ~ /^[1-9]/ && $7 != "0.00%")' >&2
      fi
    fi
    exit 1
  fi
fi

PROFRAWS="$(find "$ROOT_DIR" \( -path "$ROOT_DIR/.git" -o -path "$ROOT_DIR/target" -o -path "$ROOT_DIR/web-ui/node_modules" \) -prune -o -name '*.profraw' -print)"
if [ -n "$PROFRAWS" ]; then
  echo "ERROR: Found stray .profraw files in workspace:" >&2
  echo "$PROFRAWS" >&2
  exit 1
fi

echo "==> [4/5] Real-server headless Chrome E2E smoke test"
cd "$ROOT_DIR"
SMOKE_BUILD_JSON="$COV_PROF_DIR/smoke-build.jsonl"
KERNEL_REQUIRE_EMBEDDED_UI=1 cargo build -p kernel-cli --bin chaosfold --message-format=json-render-diagnostics > "$SMOKE_BUILD_JSON"
SMOKE_BIN="$(python3 - "$SMOKE_BUILD_JSON" <<'PY'
import json, os, sys
exe = ""
with open(sys.argv[1], "r", encoding="utf-8") as f:
    for line in f:
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            msg = json.loads(line)
        except Exception:
            continue
        target = msg.get("target") or {}
        if (
            msg.get("reason") == "compiler-artifact"
            and target.get("name") == "chaosfold"
            and "bin" in (target.get("kind") or [])
            and msg.get("executable")
        ):
            exe = msg["executable"]
if not exe or not os.path.isfile(exe):
    raise SystemExit("ERROR: Failed to locate built chaosfold binary from cargo build --message-format=json")
print(exe)
PY
)"
CHAOSFOLD_BIN="$SMOKE_BIN" node "$ROOT_DIR/scripts/browser-smoke.mjs"

echo "==> [5/5] Isolated embedded-UI delivery smoke check (no --ui-dir)"
CHAOSFOLD_BIN="$SMOKE_BIN" node "$ROOT_DIR/scripts/verify-embedded-ui.mjs"

echo "ALL TIERED COVERAGE, CONTRACT, EMBEDDED-UI & BROWSER SMOKE GATES PASSED."
