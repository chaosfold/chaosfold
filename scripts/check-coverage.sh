#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

echo "==> [1/4] Rust workspace tests & 100% line/function coverage gate"
cd "$ROOT_DIR"
if command -v cargo-llvm-cov >/dev/null 2>&1; then
  if [ "${CHAOSFOLD_DISABLE_NEXTEST:-0}" != "1" ] && command -v cargo-nextest >/dev/null 2>&1; then
    cargo llvm-cov nextest --workspace --fail-under-lines 100 --fail-under-functions 100 --summary-only
  else
    cargo llvm-cov --workspace --fail-under-lines 100 --fail-under-functions 100 --summary-only
  fi
else
  SYSROOT="$(rustc --print sysroot)"
  HOST_TRIPLE="$(rustc -vV | awk '/^host:/ {print $2}')"
  LLVM_BIN_DIR="$SYSROOT/lib/rustlib/$HOST_TRIPLE/bin"
  if [ ! -x "$LLVM_BIN_DIR/llvm-profdata" ] || [ ! -x "$LLVM_BIN_DIR/llvm-cov" ]; then
    echo "ERROR: Neither cargo-llvm-cov nor rustc llvm-tools ($LLVM_BIN_DIR/llvm-cov, llvm-profdata) is available." >&2
    echo "Install via: rustup component add llvm-tools-preview  (or cargo install cargo-llvm-cov)" >&2
    exit 1
  fi

  COV_PROF_DIR="$(mktemp -d "${TMPDIR:-/tmp}/cf-llvm-cov-prof.XXXXXX")"
  COV_TARGET_DIR="${CHAOSFOLD_COV_TARGET_DIR:-${TMPDIR:-/tmp}/cf-llvm-cov-target}"
  trap 'rm -rf "$COV_PROF_DIR"' EXIT

  echo "    (using LLVM toolchain at $LLVM_BIN_DIR; target=$COV_TARGET_DIR)"
  RUSTFLAGS="-C instrument-coverage" \
    LLVM_PROFILE_FILE="$COV_PROF_DIR/build-%p-%m.profraw" \
    CARGO_TARGET_DIR="$COV_TARGET_DIR" \
    cargo test --workspace --no-run --message-format=json > "$COV_PROF_DIR/build.jsonl"

  rm -f "$COV_PROF_DIR"/build-*.profraw

  if [ "${CHAOSFOLD_DISABLE_NEXTEST:-0}" != "1" ] && command -v cargo-nextest >/dev/null 2>&1; then
    echo "    (running tests via cargo-nextest)"
    RUSTFLAGS="-C instrument-coverage" \
      LLVM_PROFILE_FILE="$COV_PROF_DIR/run-%p-%m.profraw" \
      CARGO_TARGET_DIR="$COV_TARGET_DIR" \
      cargo nextest run --workspace --no-fail-fast --color never --show-progress none --no-input-handler
  else
    RUSTFLAGS="-C instrument-coverage" \
      LLVM_PROFILE_FILE="$COV_PROF_DIR/run-%p-%m.profraw" \
      CARGO_TARGET_DIR="$COV_TARGET_DIR" \
      cargo test --workspace -- --test-threads=4
  fi

  # Collect all instrumented test & workspace binary executables (needed for subprocess CLI tests too)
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

  "$LLVM_BIN_DIR/llvm-profdata" merge -sparse "$COV_PROF_DIR"/run-*.profraw -o "$COV_PROF_DIR/merged.profdata"

  OBJ_ARGS=()
  while IFS= read -r obj; do
    [ -n "$obj" ] || continue
    if [ "${#OBJ_ARGS[@]}" -eq 0 ]; then
      OBJ_ARGS+=("$obj")
    else
      OBJ_ARGS+=("-object" "$obj")
    fi
  done < "$COV_PROF_DIR/objects.txt"

  "$LLVM_BIN_DIR/llvm-cov" report \
    --instr-profile="$COV_PROF_DIR/merged.profdata" \
    --ignore-filename-regex='(\.cargo|/rustc/|/tests/|/target/|_tests\.rs$)' \
    "${OBJ_ARGS[@]}" "$ROOT_DIR/crates"

  "$LLVM_BIN_DIR/llvm-cov" export \
    --summary-only \
    --instr-profile="$COV_PROF_DIR/merged.profdata" \
    --ignore-filename-regex='(\.cargo|/rustc/|/tests/|/target/|_tests\.rs$)' \
    "${OBJ_ARGS[@]}" "$ROOT_DIR/crates" > "$COV_PROF_DIR/summary.json"

  python3 - "$COV_PROF_DIR/summary.json" "$ROOT_DIR" "$COV_PROF_DIR/fail_files.txt" <<'PY'
import json, sys
with open(sys.argv[1], 'r', encoding='utf-8') as f:
    data = json.load(f)
root = sys.argv[2].rstrip('/') + '/crates/'
entry = data['data'][0]
totals = entry['totals']
lines_not = totals['lines']['count'] - totals['lines']['covered']
funcs_not = totals['functions']['count'] - totals['functions']['covered']
lines_pct = totals['lines']['percent']
funcs_pct = totals['functions']['percent']
print(f"Rust LLVM coverage totals: lines={lines_pct:.2f}% ({totals['lines']['covered']}/{totals['lines']['count']}), functions={funcs_pct:.2f}% ({totals['functions']['covered']}/{totals['functions']['count']})")
failed = []
if lines_not > 0 or funcs_not > 0:
    print("FAIL: Rust workspace coverage below 100%:", file=sys.stderr)
    for fi in entry.get('files', []):
        fn = fi['filename']
        if not fn.startswith(root):
            continue
        ls = fi['summary']['lines']
        fs = fi['summary']['functions']
        if ls['covered'] < ls['count'] or fs['covered'] < fs['count']:
            print(f"  {fn[len(sys.argv[2])+1:]}: lines={ls['covered']}/{ls['count']} ({ls['percent']:.2f}%), funcs={fs['covered']}/{fs['count']} ({fs['percent']:.2f}%)", file=sys.stderr)
            failed.append(fn)
with open(sys.argv[3], 'w', encoding='utf-8') as out:
    for fn in failed:
        out.write(fn + '\n')
PY
  if [ -s "$COV_PROF_DIR/fail_files.txt" ]; then
    while IFS= read -r fpath; do
      [ -n "$fpath" ] || continue
      echo "  --- uncovered functions in ${fpath#$ROOT_DIR/} ---" >&2
      "$LLVM_BIN_DIR/llvm-cov" report --show-functions \
        --instr-profile="$COV_PROF_DIR/merged.profdata" \
        "${OBJ_ARGS[@]}" "$fpath" | awk 'NR<=3 || ($6 ~ /^[1-9]/ && $7 != "0.00%")' >&2
    done < "$COV_PROF_DIR/fail_files.txt"
    exit 1
  fi
fi

PROFRAWS="$(find "$ROOT_DIR" -maxdepth 4 -name '*.profraw' -not -path "$ROOT_DIR/target/*")"
if [ -n "$PROFRAWS" ]; then
  echo "ERROR: Found stray .profraw files in workspace:" >&2
  echo "$PROFRAWS" >&2
  exit 1
fi

echo "==> [2/4] Web UI 100% stmts/branch/funcs/lines coverage gate (Vitest + V8)"
cd "$ROOT_DIR/web-ui"
npm run test:cov

echo "==> [3/4] Web UI TypeScript + Vite production build"
npm run build

echo "==> [4/4] Real-server headless Chrome E2E smoke test"
cd "$ROOT_DIR"
cargo build -p kernel-cli --bin chaosfold
CHAOSFOLD_BIN="$ROOT_DIR/target/debug/chaosfold" node "$ROOT_DIR/scripts/browser-smoke.mjs"

echo "ALL COVERAGE, CONTRACT & BROWSER SMOKE GATES PASSED."
