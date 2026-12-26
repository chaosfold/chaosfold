#!/bin/sh
# Chaosfold installer for macOS (Apple Silicon / Intel) and Linux (x86_64 / arm64).
# Usage:
#   curl -fsSL https://github.com/chaosfold/chaosfold/releases/latest/download/install.sh | sh
# Optional enterprise mirror override:
#   CHAOSFOLD_RELEASE_REPO="org/mirror" CHAOSFOLD_RELEASE_TOKEN="github_pat_..." sh install.sh

set -eu

TOKEN="${CHAOSFOLD_RELEASE_TOKEN:-}"
REPO="${CHAOSFOLD_RELEASE_REPO:-chaosfold/chaosfold}"
BASE_URL="${CHAOSFOLD_RELEASE_BASE_URL:-https://github.com/${REPO}}"
API_BASE="${CHAOSFOLD_RELEASE_API_URL:-https://api.github.com/repos/${REPO}}"
INSTALL_DIR="${CHAOSFOLD_INSTALL_DIR:-${HOME}/.local/bin}"
CF_HOME="${CHAOSFOLD_HOME:-${HOME}/.chaosfold}"
TAG="${CHAOSFOLD_VERSION:-}"

detect_target() {
  os="$(uname -s)"
  arch="$(uname -m)"
  case "${os}:${arch}" in
    Darwin:arm64|Darwin:aarch64) echo "aarch64-apple-darwin" ;;
    Darwin:x86_64)               echo "x86_64-apple-darwin" ;;
    Linux:x86_64|Linux:amd64)    echo "x86_64-unknown-linux-gnu" ;;
    Linux:aarch64|Linux:arm64)   echo "aarch64-unknown-linux-gnu" ;;
    *)
      echo "Error: unsupported platform ${os}/${arch}" >&2
      exit 1
      ;;
  esac
}

sha256_file() {
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  elif command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    echo "Error: neither shasum nor sha256sum found" >&2
    exit 1
  fi
}

escape_toml_str() {
  printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'
}

TARGET="$(detect_target)"
ASSET_NAME="chaosfold-${TARGET}.tar.xz"
SHA_NAME="${ASSET_NAME}.sha256"

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/chaosfold-install.XXXXXX")"
trap 'rm -rf "$TMP_DIR"' EXIT INT TERM

echo "==> Installing Chaosfold (${TARGET}) from ${REPO} into ${INSTALL_DIR}"

if [ -n "$TOKEN" ]; then
  NL='
'
  CR="$(printf '\r')"
  case "$TOKEN" in
    *"$NL"*|*"$CR"*)
      echo "Error: CHAOSFOLD_RELEASE_TOKEN must not contain newline characters" >&2
      exit 1
      ;;
  esac
  if [ -n "$TAG" ]; then
    META_URL="${API_BASE}/releases/tags/${TAG}"
  else
    META_URL="${API_BASE}/releases/latest"
  fi
  CURL_AUTH_CFG="${TMP_DIR}/curl-auth.cfg"
  (
    umask 077
    printf 'header = "Authorization: Bearer %s"\n' "$(escape_toml_str "$TOKEN")" > "$CURL_AUTH_CFG"
  )
  REL_JSON="${TMP_DIR}/release.json"
  curl -fsSL \
    -K "$CURL_AUTH_CFG" \
    -H "Accept: application/vnd.github+json" \
    -H "X-GitHub-Api-Version: 2022-11-28" \
    "$META_URL" -o "$REL_JSON"

  extract_asset_url() {
    python3 - "$REL_JSON" "$1" <<'PY'
import json, sys
data = json.load(open(sys.argv[1], "r", encoding="utf-8"))
want = sys.argv[2]
for a in data.get("assets", []):
    if a.get("name") == want:
        print(a["url"])
        sys.exit(0)
sys.exit(1)
PY
  }

  TAR_API_URL="$(extract_asset_url "$ASSET_NAME")" || {
    echo "Error: asset ${ASSET_NAME} not found in release" >&2
    exit 1
  }
  SHA_API_URL="$(extract_asset_url "$SHA_NAME")" || {
    echo "Error: checksum ${SHA_NAME} not found in release" >&2
    exit 1
  }

  curl -fsSL \
    -K "$CURL_AUTH_CFG" \
    -H "Accept: application/octet-stream" \
    -H "X-GitHub-Api-Version: 2022-11-28" \
    "$TAR_API_URL" -o "${TMP_DIR}/${ASSET_NAME}"
  curl -fsSL \
    -K "$CURL_AUTH_CFG" \
    -H "Accept: application/octet-stream" \
    -H "X-GitHub-Api-Version: 2022-11-28" \
    "$SHA_API_URL" -o "${TMP_DIR}/${SHA_NAME}"
else
  if [ -n "$TAG" ]; then
    DL_PREFIX="${BASE_URL}/releases/download/${TAG}"
  else
    DL_PREFIX="${BASE_URL}/releases/latest/download"
  fi
  curl -fsSL "${DL_PREFIX}/${ASSET_NAME}" -o "${TMP_DIR}/${ASSET_NAME}"
  curl -fsSL "${DL_PREFIX}/${SHA_NAME}" -o "${TMP_DIR}/${SHA_NAME}"
fi

EXPECTED_SHA="$(awk '{print $1}' "${TMP_DIR}/${SHA_NAME}" | tr 'A-F' 'a-f')"
ACTUAL_SHA="$(sha256_file "${TMP_DIR}/${ASSET_NAME}" | tr 'A-F' 'a-f')"
if [ "$EXPECTED_SHA" != "$ACTUAL_SHA" ]; then
  echo "Error: SHA-256 mismatch (expected ${EXPECTED_SHA}, got ${ACTUAL_SHA})" >&2
  exit 1
fi

mkdir -p "${TMP_DIR}/extract"
tar -xf "${TMP_DIR}/${ASSET_NAME}" -C "${TMP_DIR}/extract"

mkdir -p "$INSTALL_DIR"
TMP_BIN="${INSTALL_DIR}/.chaosfold.install.$$"
rm -f "$TMP_BIN"
cp "${TMP_DIR}/extract/chaosfold" "$TMP_BIN"
chmod 0755 "$TMP_BIN"
if [ "$(uname -s)" = "Darwin" ]; then
  xattr -d com.apple.quarantine "$TMP_BIN" 2>/dev/null || true
  codesign -s - -f "$TMP_BIN"
fi
mv -f "$TMP_BIN" "${INSTALL_DIR}/chaosfold"

# Verify live PID identity before signaling or assuming a daemon is running (avoid stale PID reuse).
is_chaosfold_pid() {
  _pid="$1"
  [ -n "$_pid" ] && [ "$_pid" -gt 1 ] 2>/dev/null || return 1
  kill -0 "$_pid" 2>/dev/null || return 1
  _cmd="$(ps -p "$_pid" -o args= 2>/dev/null || true)"
  if [ -z "$_cmd" ]; then
    _cmd="$(ps -p "$_pid" -o comm= 2>/dev/null || true)"
  fi
  case "$_cmd" in
    *chaosfold*) return 0 ;;
    *) return 1 ;;
  esac
}

# Restart running local daemon after new signed binary is in place
PID_FILE="${CF_HOME}/run/daemon.pid"
WAS_RUNNING=0
if [ -f "$PID_FILE" ]; then
  OLD_PID="$(tr -d '[:space:]' < "$PID_FILE" || true)"
  if is_chaosfold_pid "$OLD_PID"; then
    if kill -TERM "$OLD_PID" 2>/dev/null; then
      WAS_RUNNING=1
      for _ in 1 2 3 4 5 6 7 8 9 10; do
        if ! is_chaosfold_pid "$OLD_PID"; then
          break
        fi
        sleep 0.5
      done
    fi
  fi
fi
if [ "$WAS_RUNNING" -eq 1 ]; then
  mkdir -p "${CF_HOME}/logs"
  NEED_START=1
  if [ -f "$PID_FILE" ]; then
    CUR_PID="$(tr -d '[:space:]' < "$PID_FILE" 2>/dev/null || true)"
    if is_chaosfold_pid "$CUR_PID"; then
      NEED_START=0
    fi
  fi
  if [ "$NEED_START" -eq 1 ]; then
    nohup "${INSTALL_DIR}/chaosfold" serve --home "$CF_HOME" >>"${CF_HOME}/logs/daemon.log" 2>&1 </dev/null &
  fi
fi

# Persist optional enterprise mirror repo/token into ~/.chaosfold/credentials.toml (mode 0600)
if [ -n "$TOKEN" ]; then
  mkdir -p "$CF_HOME"
  chmod 0700 "$CF_HOME"
  CRED_FILE="${CF_HOME}/credentials.toml"
  SAFE_REPO="$(escape_toml_str "$REPO")"
  SAFE_TOKEN="$(escape_toml_str "$TOKEN")"
  if [ ! -f "$CRED_FILE" ]; then
    umask 077
    printf 'release_repo = "%s"\nrelease_token = "%s"\n' "$SAFE_REPO" "$SAFE_TOKEN" > "$CRED_FILE"
  elif ! grep -q '^release_token[[:space:]]*=' "$CRED_FILE" 2>/dev/null; then
    TMP_CRED="${TMP_DIR}/credentials.toml"
    umask 077
    {
      if ! grep -q '^release_repo[[:space:]]*=' "$CRED_FILE" 2>/dev/null; then
        printf 'release_repo = "%s"\n' "$SAFE_REPO"
      fi
      printf 'release_token = "%s"\n' "$SAFE_TOKEN"
      cat "$CRED_FILE"
    } > "$TMP_CRED"
    chmod 0600 "$TMP_CRED"
    mv "$TMP_CRED" "$CRED_FILE"
  fi
fi

echo "==> Installed $("${INSTALL_DIR}/chaosfold" --version)"
case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) ;;
  *)
    echo "Note: add ${INSTALL_DIR} to your PATH (e.g. export PATH=\"${INSTALL_DIR}:\$PATH\")."
    ;;
esac
echo "Next: run 'chaosfold demo' to explore a disposable Workbench, 'chaosfold install' to connect coding agents, or 'chaosfold update' anytime to upgrade."
