#!/bin/sh
# Chaosfold installer for macOS (Apple Silicon) and Linux (x86_64 / arm64).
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
    Darwin:x86_64)
      echo "Error: prebuilt macOS binaries require Apple Silicon (arm64); on Intel Macs, build from source (https://github.com/chaosfold/chaosfold)" >&2
      exit 1
      ;;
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
    raw_sum="$(shasum -a 256 "$1")" || return 1
  elif command -v sha256sum >/dev/null 2>&1; then
    raw_sum="$(sha256sum "$1")" || return 1
  else
    echo "Error: neither shasum nor sha256sum found" >&2
    return 1
  fi
  printf '%s\n' "$raw_sum" | awk 'NR == 1 {print $1}'
}

is_valid_sha256() {
  case "$1" in
    ""|*[!0123456789abcdef]*) return 1 ;;
  esac
  [ "${#1}" -eq 64 ]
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

EXPECTED_SHA_RAW="$(awk 'NF > 0 { n++; if (n == 1) h = $1 } END { if (n == 1) print h }' "${TMP_DIR}/${SHA_NAME}")"
EXPECTED_SHA="$(printf '%s' "$EXPECTED_SHA_RAW" | tr 'A-F' 'a-f')"
ACTUAL_SHA_RAW="$(sha256_file "${TMP_DIR}/${ASSET_NAME}")"
ACTUAL_SHA="$(printf '%s' "$ACTUAL_SHA_RAW" | tr 'A-F' 'a-f')"
if ! is_valid_sha256 "$EXPECTED_SHA"; then
  echo "Error: invalid expected SHA-256 in ${SHA_NAME}: '${EXPECTED_SHA}'" >&2
  exit 1
fi
if ! is_valid_sha256 "$ACTUAL_SHA"; then
  echo "Error: failed to compute valid SHA-256 for ${ASSET_NAME}: '${ACTUAL_SHA}'" >&2
  exit 1
fi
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

# Persist optional enterprise mirror repo/token into ~/.chaosfold/credentials.toml (mode 0600)
# before restarting any live daemon so mirror credentials survive an older-daemon restart error.
if [ -n "$TOKEN" ]; then
  mkdir -p "$CF_HOME"
  chmod 0700 "$CF_HOME"
  CRED_FILE="${CF_HOME}/credentials.toml"
  SAFE_REPO="$(escape_toml_str "$REPO")"
  SAFE_TOKEN="$(escape_toml_str "$TOKEN")"
  if [ ! -f "$CRED_FILE" ]; then
    (
      umask 077
      printf 'release_repo = "%s"\nrelease_token = "%s"\n' "$SAFE_REPO" "$SAFE_TOKEN" > "$CRED_FILE"
    )
  elif ! grep -q '^release_token[[:space:]]*=' "$CRED_FILE" 2>/dev/null; then
    TMP_CRED="${TMP_DIR}/credentials.toml"
    (
      umask 077
      {
        if ! grep -q '^release_repo[[:space:]]*=' "$CRED_FILE" 2>/dev/null; then
          printf 'release_repo = "%s"\n' "$SAFE_REPO"
        fi
        printf 'release_token = "%s"\n' "$SAFE_TOKEN"
        cat "$CRED_FILE"
      } > "$TMP_CRED"
    )
    chmod 0600 "$TMP_CRED"
    mv "$TMP_CRED" "$CRED_FILE"
  fi
fi

# Safely stop and restart any running daemon bound to CF_HOME via verified UDS shutdown & /healthz identity check
if "${INSTALL_DIR}/chaosfold" serve --help 2>&1 | grep -q -- '--restart-if-running'; then
  "${INSTALL_DIR}/chaosfold" --home "$CF_HOME" serve --restart-if-running
fi

INSTALLED_VERSION="$("${INSTALL_DIR}/chaosfold" --version)"
echo "==> Installed ${INSTALLED_VERSION}"
case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) ;;
  *)
    echo "Note: add ${INSTALL_DIR} to your PATH (e.g. export PATH=\"${INSTALL_DIR}:\$PATH\")."
    ;;
esac
echo "Next: run 'chaosfold demo' to explore a disposable Workbench, 'chaosfold install --claude --codex --cursor --antigravity' (picking only the agents you use) to connect coding agents, or 'chaosfold update' anytime to upgrade."
