---
name: chaosfold-agent-doctor
description: Audit and repair all Chaosfold coding-agent integrations (Claude Code, Codex CLI/Desktop, Cursor, Antigravity) whenever hooks fail to fire, context injection is missing, rules/skills drift, PATH/binary mismatches occur, or CHAOSFOLD_HOME/daemon configuration looks broken.
---

# Chaosfold Agent Configuration Doctor (`/chaosfold-agent-doctor`)

Use this playbook to systematically inspect **every** Chaosfold agent-side configuration item (binary, PATH, daemon, `CHAOSFOLD_HOME`, host hooks, rules/instructions, built-in skills, plugin manifests, and live hook execution), automatically fix safe drift, and clearly surface any manual host-UI step required.

## Safety Guardrails (Read First)

- **Never delete user data**: never remove `~/.chaosfold/store`, OpLog segments, `credentials.toml`, `sync.key`, third-party hooks, or user-authored rules outside `<!-- chaosfold:start -->` .. `<!-- chaosfold:end -->`.
- **Preserve Codex Desktop hook trust**: never delete or fabricate `[hooks.state.*]` entries in `config.toml`; avoid unnecessary rewrites to `hooks.json` when hook commands are already healthy (rewriting `hooks.json` can prompt Codex Desktop to re-trust hooks).
- **Fail closed on malformed user configs**: if a user's `settings.json`, `hooks.json`, or `config.toml` has invalid JSON/TOML syntax, back up the file first and explain the exact syntax error rather than clobbering it silently.

---

## Phase 1 — Binary, PATH Shadowing & Daemon Health

Run read-only probes first:

1. **Binary resolution & PATH shadowing**:
   - Check `command -v chaosfold`, `which -a chaosfold`, and `chaosfold --version`.
   - Flag shadowing if multiple binaries exist (e.g., `~/.local/bin/chaosfold` vs `/opt/homebrew/bin/chaosfold` or `/usr/local/bin/chaosfold`) with different versions.
   - Check every binary path embedded inside installed hook files:
     - Must exist and be executable (`test -x <bin>`).
     - On macOS, verify signature & quarantine (`codesign -v <bin>`; `xattr -l <bin>` must not have `com.apple.quarantine`).
     - Flag fragile versioned Homebrew Cellar paths (`.../Cellar/chaosfold/<ver>/bin/chaosfold`) — global hooks should point to a stable path (`~/.local/bin/chaosfold`, `/opt/homebrew/bin/chaosfold`, or `/opt/homebrew/opt/chaosfold/bin/chaosfold`).
2. **Home directory, GUI env alignment & daemon liveness**:
   - Check `echo "${CHAOSFOLD_HOME:-<unset>}"` vs `~/.chaosfold`.
   - If `CHAOSFOLD_HOME` is set to a non-default path, warn that GUI hosts (Antigravity, Cursor, Codex Desktop) launched from Finder/Dock do **not** inherit shell-only `.zshrc`/`.bashrc` variables and will default to `~/.chaosfold` unless configured in system/launchd env or symlinked.
   - Inspect `${CHAOSFOLD_HOME:-$HOME/.chaosfold}/run/{daemon.pid,daemon.sock,daemon.lock,daemon.instance.lock}`:
     - Verify whether PID is alive (`ps -o pid,command -p <pid>`) and whether the running daemon binary path/version matches the CLI binary on `PATH`.
     - If startup failed or socket is unreachable, inspect the tail of `${CHAOSFOLD_HOME:-$HOME/.chaosfold}/logs/daemon.log`.
   - Run `chaosfold status`, `chaosfold space resolve`, `chaosfold scope resolve` (from the active workspace `cwd`), and `chaosfold doctor` (verifying `ok: true`, zero `count_mismatches`).
3. **Hook & transcript config posture** (`${CHAOSFOLD_HOME:-$HOME/.chaosfold}/config.toml`):
   - Inspect `[hooks].stop_nudge` (`edits_only` default | `all` | `off`). If the user reports "Stop hook never reminds on chat-only turns", explain `edits_only` vs `all`; if `off`, explain that Stop nudges are intentionally silenced while background transcript ingest still runs.
   - Inspect `[transcripts].enabled` (must be `true` for Layer 0 archiving) and `exclude_paths` (check whether current workspace is excluded).

---

## Phase 2 — Host-by-Host Global Configuration Audit

Chaosfold uses **global-only** host installation (`chaosfold install --<host>`), resolving each project's scope automatically from the workspace `cwd`. Inspect whichever host(s) are installed globally:

### A. Claude Code
- **Global dir**: `${CLAUDE_CONFIG_DIR:-~/.claude}`
- **Checks**:
  1. `settings.json`: valid JSON containing `hooks.SessionStart`, `hooks.UserPromptSubmit`, `hooks.PostToolUse` (matcher `Edit|MultiEdit|Write|NotebookEdit|Read|Bash`), and `hooks.Stop`, each pointing to an executable `chaosfold hook claude <event>`.
  2. `CLAUDE.md`: contains balanced `<!-- chaosfold:start -->` .. `<!-- chaosfold:end -->` markers (not reversed or truncated).
  3. Skills: `skills/{chaosfold,chaosfold-dream,chaosfold-agent-doctor}/SKILL.md` all exist and are non-empty.
  4. Legacy cleanup: verify stale `~/.claude/plugins/chaosfold` directory is absent.
  5. GUI env split: if `CLAUDE_CONFIG_DIR` is set to a custom directory while `~/.claude` also exists, warn that GUI/IDE launches may read `~/.claude` instead.

### B. Codex (CLI & Desktop)
- **Global dir**: `${CODEX_HOME:-~/.codex}`
- **Checks**:
  1. `config.toml`: valid TOML, `[features]` has `hooks = true` (not `false`, no duplicate `[features]` headers), and no legacy `[mcp_servers.chaosfold]` table.
  2. `hooks.json`: valid JSON containing `hooks.SessionStart`, `hooks.UserPromptSubmit`, `hooks.PostToolUse` (matcher `Bash|shell|apply_patch|exec_command`), and `hooks.Stop`, each pointing to an executable `chaosfold hook codex <event>`.
  3. `AGENTS.md`: balanced `<!-- chaosfold:start -->` .. `<!-- chaosfold:end -->` block.
  4. Skills: `skills/{chaosfold,chaosfold-dream,chaosfold-agent-doctor}/SKILL.md` exist and are non-empty.
  5. **Codex Desktop hook trust**: inspect `[hooks.state.*]` entries in `config.toml`. If hooks were recently added/changed or trust entries are missing/untrusted, flag as **User Action Required**: open **Codex Desktop -> Settings -> Hooks**, verify the Chaosfold hook commands, trust the Chaosfold hooks, and restart Codex Desktop.
  6. GUI env split: if `CODEX_HOME` is set while `~/.codex` also exists, warn that Codex Desktop GUI defaults to `~/.codex` (fix with `env -u CODEX_HOME chaosfold install --codex` if targeting Codex Desktop).

### C. Cursor
- **Global dir**: `${CURSOR_CONFIG_DIR:-~/.cursor}`
- **Checks**:
  1. `hooks.json`: valid JSON with `"version": 1` and `hooks.{sessionStart,postToolUse,stop}` (`postToolUse` matcher `Write|StrReplace|Edit|ApplyPatch|Read|ReadFile|Shell`), each pointing to an executable `chaosfold hook cursor <event>`.
  2. `rules/chaosfold.mdc`: exists with `alwaysApply: true` YAML frontmatter and Chaosfold rules body.
  3. Skills: `skills/{chaosfold,chaosfold-dream,chaosfold-agent-doctor}/SKILL.md` exist and are non-empty.
  4. GUI env split: warn if `CURSOR_CONFIG_DIR` is set while `~/.cursor` exists; if the user uses Remote-SSH, check `[transcripts].cursor_ssh_probe` in `config.toml`.

### D. Antigravity
- **Global plugin dir**: `~/.gemini/config/plugins/chaosfold`
- **Checks**:
  1. `plugin.json`: valid JSON with `"name": "chaosfold"`.
  2. `hooks.json` **directly at plugin root**: valid JSON with `chaosfold.{SessionStart,PreInvocation,PostToolUse,Stop}`, `PostToolUse` matcher including `edit_file|write_file|...|read_file|...|run_command`, each pointing to an executable `chaosfold hook antigravity <event>`.
  3. `rules/AGENTS.md` and `skills/{chaosfold,chaosfold-dream,chaosfold-agent-doctor}/SKILL.md` exist and are non-empty.
  4. Legacy cleanup: stale `mcp_config.json` must not exist inside the plugin dir.
  5. Activation note: Antigravity requires starting a **new conversation** (or restarting Antigravity) after installing or repairing plugin hooks.

### E. Legacy Project-Local Leftover Audit (Deprecated Repo-Scoped Installs)
Older Chaosfold versions supported repo-scoped installs inside `<project>`, which can shadow global hooks, fire duplicate hooks, or pin stale `--scope` values.

- **Mandatory Global-Overlap Preflight (Read First)**: Before inspecting or modifying ANY path below, resolve canonical paths (`realpath` / `cd -P`) for `<project>`, `$HOME`, and **all** protected global host roots — **both** every standard default root (`~/.claude`, `~/.codex`, `~/.cursor`, `~/.gemini/config/plugins/chaosfold`, `~/.gemini/config/skills`) **and** every non-empty env-overridden or explicitly configured global target (`$CLAUDE_CONFIG_DIR`, `$CODEX_HOME`, `$CURSOR_CONFIG_DIR`, and any custom Antigravity home/plugin directory). **Skip Phase 2E completely if `<project>` resolves to `$HOME` OR resolves to/lies inside any protected global host root**, and **skip any individual candidate file/directory whose canonical path equals or lies inside any protected global host root** (escalate ambiguous or symlinked ownership for manual review — never delete active global integrations).

Inspect the current workspace `<project>` (read-only audit; apply changes only in Phase 5 after preflight passes) to identify legacy Chaosfold artifacts where **only** Chaosfold entries should be stripped (always preserving unrelated user hooks, user text outside managed markers, and shared settings):
- **Claude Code**:
  - `<project>/.claude/settings.local.json`: remove Chaosfold hook entries only (preserve all third-party hooks and non-hook keys; delete file only if empty afterward).
  - `<project>/.claude/skills/{chaosfold,chaosfold-dream,chaosfold-agent-doctor}`: remove managed `SKILL.md` (and empty dir only; preserve any user-authored extra files).
  - `<project>/CLAUDE.md`: strip only the `<!-- chaosfold:start -->` .. `<!-- chaosfold:end -->` managed block (preserve all surrounding project rules).
  - `<project>/.mcp.json`: remove only a legacy `"chaosfold"` entry under `mcpServers` (preserve all other MCP servers).
- **Codex**:
  - `<project>/.codex/hooks.json`: remove Chaosfold hook entries only (preserve third-party hooks).
  - `<project>/.codex/config.toml`: remove only Chaosfold-owned entries — legacy `[mcp_servers.chaosfold]`, `[features] # chaosfold` / `hooks = true # chaosfold` (only when no third-party hooks remain, pruning `[features] # chaosfold` only if that header becomes empty), and bare `# chaosfold:start` / `# chaosfold:end` marker comment lines themselves (**never** bulk-delete unrelated tables such as `[hooks.state.*]` inserted between markers, and **preserve** all unrelated settings and shared `[features]` / `hooks = true`).
  - `<project>/.agents/skills/{chaosfold,chaosfold-dream,chaosfold-agent-doctor}`: remove managed `SKILL.md` (and empty dir only; preserve any user-authored extra files).
  - `<project>/AGENTS.md`: strip only the `<!-- chaosfold:start -->` .. `<!-- chaosfold:end -->` managed block (preserve all surrounding project rules).
- **Cursor**:
  - `<project>/.cursor/hooks.json`: remove Chaosfold hook entries only (preserve third-party hooks).
  - `<project>/.cursor/rules/chaosfold.mdc`: verify it contains only Chaosfold-generated rule content before deleting (if customized with user rules, preserve user prose or escalate for manual review).
  - `<project>/.cursor/skills/{chaosfold,chaosfold-dream,chaosfold-agent-doctor}`: remove managed `SKILL.md` (and empty dir only; preserve any user-authored extra files).
- **Antigravity**:
  - `<project>/.agents/plugins/chaosfold/`: remove known Chaosfold-generated plugin files (`plugin.json`, `hooks.json`, `mcp_config.json`, `rules/AGENTS.md`, and managed `skills/chaosfold*/SKILL.md`), deleting directories only when empty so any user-added files are preserved (escalate ambiguous files for manual review).

---

## Phase 3 — Built-in Skills & Context-Pollution Audit

1. Confirm all 3 built-in skills (`chaosfold`, `chaosfold-dream`, `chaosfold-agent-doctor`) are present and current for every installed host.
2. Scan host auto-loaded skill dirs (`~/.claude/skills`, `~/.codex/skills`, `~/.cursor/skills`, `~/.gemini/config/skills`, `<project>/.agents/skills`) for:
   - Duplicate/stale `chaosfold*` copies outside the expected host plugin/skill location.
   - Non-bootstrap domain skills accidentally copied/symlinked into host auto-loaded dirs (violating Chaosfold's Zero-Context-Pollution rule). Recommend migrating them via `chaosfold skill save <dir> --link-memory <router_key> --detach-host`.

---

## Phase 4 — Safe Live Hook & Session Probe

1. Extract the exact `session-start` hook command configured for the active host, verify that it points to the expected `chaosfold` binary with `hook <host> session-start` (never execute an unverified command), and run a non-destructive stdin probe in the current workspace:
   ```sh
   printf '{"session_id":"diag-probe","cwd":"%s"}\n' "$PWD" | <extracted_hook_command>
   ```
   - Confirm exit code `0`, fast completion, and valid non-empty JSON context injection output.
   - Clean up the probe session cleanly if desired (`chaosfold session ack --session-id diag-probe --reason "agent-doctor probe"`).
2. Confirm live CLI reads work from the workspace `cwd`: `chaosfold ws status` and `chaosfold navigate`.

---

## Phase 5 — Automated Repair & Verification

Classify every finding into **Auto-Fixable** vs **Manual User Action**:

1. **Auto-fix safe configuration drift**:
   - Missing/outdated global hooks, rules, or built-in skills, stale binary paths, `features.hooks = false`, or legacy MCP leftovers:
     - Global host repair: `chaosfold install --<host>` (preserve any intentional `--scope`/`--bin` overrides already configured; pass `--bin <stable_bin>` if PATH is shadowed; use `env -u <HOST_ENV_VAR>` only when the user intends to repair the default GUI dir).
   - Legacy project-local Chaosfold leftovers found in Phase 2E (strictly after enforcing the exact Phase 2E Mandatory Global-Overlap Preflight — confirming via canonical path resolution that `<project>` neither resolves to `$HOME` nor resolves to/lies inside any default or env-overridden global host root, and that no individual target resolves to or lies inside any protected global host root; escalate unresolved/symlinked ownership for manual review): cleanly strip only Chaosfold hooks, managed instruction blocks, managed `SKILL.md` files, and verified generated files under `.agents/plugins/chaosfold/` without touching third-party hooks or user prose; verify the cleanup with read-only Phase 2 checks (run `chaosfold install --<host>` only if the user intends to install or repair that global host, preserving explicit `--scope`/`--bin` overrides).
   - Running daemon binary mismatch or stale dead PID/socket:
     - Restart a running daemon cleanly via its verified UDS endpoint: `chaosfold serve --restart-if-running` (or `chaosfold --home "$CHAOSFOLD_HOME" serve --restart-if-running` for a custom home; never send `kill -TERM` to an unverified PID from `daemon.pid`). If no daemon is running, run `chaosfold ws status` to auto-spawn the matching binary cleanly, then verify `"daemon_running": true` via `chaosfold status`.
2. **Manual user steps (report clearly, never fake)**:
   - Codex Desktop: restart Codex Desktop, open **Settings -> Hooks**, and verify/trust the Chaosfold hooks.
   - Antigravity: start a new conversation (or restart Antigravity if context injection still does not appear).
   - macOS quarantine/signature error on a local binary: inspect with read-only checks (`xattr -l`, `codesign -dv`), then reinstall from Homebrew (`brew reinstall chaosfold`), the verified GitHub release installer (`install.sh`, which verifies `.sha256` checksums), or build from source — never clear macOS quarantine attributes or ad-hoc sign an unverified binary.
   - Malformed user JSON/TOML: show exact parse error and offer a minimal syntax fix after backing up the file.
3. **Re-verify after repairs**:
   - Re-run every previously failing check + the Phase 4 live hook probe + `chaosfold status`.
   - Report a concise table: **Check | Host/Scope | Before | After / Action Required**.
