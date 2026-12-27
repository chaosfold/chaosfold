# Chaosfold Agent Install Guide

> **For AI coding agents (Claude Code, Codex, Cursor, Antigravity)**: Follow these steps in order to install, connect, and verify Chaosfold for the user safely and non-destructively.

---

## Safety & Default Boundaries

- **100% local by default**: Everything stays under `~/.chaosfold`; do **not** enable remote sync, cloud mounts, or multi-space routing unless the user explicitly asks.
- **Non-destructive**: `chaosfold install` adds only Chaosfold hooks, rules, and built-in skills; it preserves all existing third-party hooks, MCP servers, and settings.
- **Never fake security approvals**: Never bypass macOS Gatekeeper/quarantine on an unverified binary, and never instruct the user to blanket-trust unrelated hooks.

---

## Step 1 — Install or Verify the `chaosfold` Binary

Check whether `chaosfold` is already installed on `PATH`:

```bash
which chaosfold && chaosfold --version
```

If missing, install using **Homebrew** (preferred on Apple Silicon macOS `arm64` & Linux when `brew` is available), the **official standalone installer** (Apple Silicon macOS `arm64` & Linux `x86_64`/`arm64`, glibc 2.35+), or build from source on Intel Mac (`Darwin x86_64`):

```bash
# Option A: Homebrew (preferred on Apple Silicon macOS / Linux when `command -v brew` succeeds)
brew install chaosfold/tap/chaosfold

# Option B: Official standalone installer (installs to ~/.local/bin/chaosfold; verifies release .sha256 checksum automatically)
curl -fsSL https://github.com/chaosfold/chaosfold/releases/latest/download/install.sh | sh

# Option C: Intel Mac (`uname -s` == Darwin && `uname -m` == x86_64) — build from source with embedded Web UI
# Requires Rust (stable) and Node.js 22+ (>= 22.12); installs to ~/.cargo/bin/chaosfold
rm -rf /tmp/chaosfold-src && git clone --depth 1 https://github.com/chaosfold/chaosfold.git /tmp/chaosfold-src && \
  (cd /tmp/chaosfold-src/web-ui && npm ci && npm run build) && \
  (cd /tmp/chaosfold-src && KERNEL_REQUIRE_EMBEDDED_UI=1 cargo install --path crates/cli --locked) && \
  rm -rf /tmp/chaosfold-src
```

*(Check `uname -sm` first: on Intel Mac `Darwin x86_64`, use Option C because prebuilt binaries target Apple Silicon `arm64` and Linux only; ensure `~/.cargo/bin` is on `PATH`. For manual provenance/signature verification details before installing, see [SECURITY.md](../SECURITY.md).)*

Confirm the installed binary works:

```bash
chaosfold --version
```

*(If installed to `~/.local/bin/chaosfold` and `~/.local/bin` is not yet on `PATH`, inform the user to add `export PATH="$HOME/.local/bin:$PATH"` to their shell profile, and use the full `~/.local/bin/chaosfold` path for the remaining steps.)*

---

## Step 2 — Detect Installed Coding Agents & Connect Hooks

Detect which supported host config directories exist on this machine (or install only for the specific agent(s) the user requested):

```bash
for d in "${CLAUDE_CONFIG_DIR:-$HOME/.claude}" "${CODEX_HOME:-$HOME/.codex}" "${CURSOR_CONFIG_DIR:-$HOME/.cursor}" "$HOME/.gemini/config"; do
  [ -d "$d" ] && echo "FOUND: $d"
done
```

Install Chaosfold hooks, rules, and built-in skills for the detected (or user-requested) host(s):

```bash
# Pass only the flags matching the user's installed/requested agent(s):
chaosfold install --claude --codex --cursor --antigravity
```

- **Project-local mode**: Only pass `--project <repo_dir>` if the user explicitly asks for a repo-scoped install rather than a global daily install.
- **macOS GUI env-var caveat**: If `CODEX_HOME`, `CLAUDE_CONFIG_DIR`, or `CURSOR_CONFIG_DIR` is set in the shell while the default GUI directory (`~/.codex`, `~/.claude`, `~/.cursor`) also exists, ask whether the user uses that desktop app—if so, also install to the corresponding default GUI directory:
  - Codex Desktop: `env -u CODEX_HOME chaosfold install --codex`
  - Claude Code: `env -u CLAUDE_CONFIG_DIR chaosfold install --claude`
  - Cursor: `env -u CURSOR_CONFIG_DIR chaosfold install --cursor`

---

## Step 3 — Verify Live Local Daemon & CLI

Run a non-destructive read check from the current workspace directory (`ws status` starts the local background daemon on demand over `~/.chaosfold/run/daemon.sock`, `navigate` verifies Memory Graph recall, and `status` confirms the daemon is live):

```bash
chaosfold ws status
chaosfold navigate
chaosfold status
```

Confirm:
- `chaosfold ws status` and `chaosfold navigate` return valid JSON with exit code `0`.
- `chaosfold status` reports `"daemon_running": true`.

---

## Step 4 — Report Next Steps to the User

Summarize what was installed (binary path, version, connected host(s), and verification result) and clearly report any required manual host activation step:

- **Codex Desktop**: Restart Codex Desktop, open **Settings → Hooks**, review the Chaosfold hook commands, and trust the Chaosfold hooks. *(Codex CLI: start a new CLI session.)*
- **Antigravity**: Start a **new conversation** (or restart Antigravity) so the plugin hooks take effect.
- **Claude Code / Cursor**: Hooks activate automatically on the next session/prompt.

Share these handy commands with the user:
- Open the local Workbench UI: `chaosfold ui --open`
- Try a disposable demo workspace anytime: `chaosfold demo`
- Diagnose hook/config/PATH issues later: run `/chaosfold-agent-doctor` in any connected agent
- Cleanly remove all Chaosfold hooks & skills anytime: `chaosfold uninstall --claude --codex --cursor --antigravity` *(add `--project <repo_dir>` for project-local installs)*
