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

## Phase 2 — Host-by-Host Configuration Audit (Global & Project-Local)

Inspect whichever host(s) are installed globally or inside the current project workspace (`<project>`):

### A. Claude Code
- **Global dir**: `${CLAUDE_CONFIG_DIR:-~/.claude}` · **Project dir**: `<project>/.claude`
- **Checks**:
  1. `settings.json` (global) / `settings.local.json` (project): valid JSON containing `hooks.SessionStart`, `hooks.UserPromptSubmit`, `hooks.PostToolUse` (matcher `Edit|MultiEdit|Write|NotebookEdit|Read|Bash`), and `hooks.Stop`, each pointing to an executable `chaosfold hook claude <event>`.
  2. `CLAUDE.md` (global, or project if `--write-agents-md` used): contains balanced `<!-- chaosfold:start -->` .. `<!-- chaosfold:end -->` markers (not reversed or truncated).
  3. Skills: `skills/{chaosfold,chaosfold-dream,chaosfold-agent-doctor}/SKILL.md` all exist and are non-empty.
  4. Legacy cleanup: verify stale `~/.claude/plugins/chaosfold` directory and legacy `.mcp.json` `"chaosfold"` server entries are absent.
  5. GUI env split: if `CLAUDE_CONFIG_DIR` is set to a custom directory while `~/.claude` also exists, warn that GUI/IDE launches may read `~/.claude` instead.

### B. Codex (CLI & Desktop)
- **Global dir**: `${CODEX_HOME:-~/.codex}` · **Project dirs**: `<project>/.codex` and `<project>/.agents/skills`
- **Checks**:
  1. `config.toml`: valid TOML, `[features]` has `hooks = true` (not `false`, no duplicate `[features]` headers), and no legacy `[mcp_servers.chaosfold]` table.
  2. `hooks.json`: valid JSON containing `hooks.SessionStart`, `hooks.UserPromptSubmit`, `hooks.PostToolUse` (matcher `Bash|shell|apply_patch|exec_command`), and `hooks.Stop`, each pointing to an executable `chaosfold hook codex <event>`.
  3. `AGENTS.md` (global, or project if `--write-agents-md` used): balanced `<!-- chaosfold:start -->` .. `<!-- chaosfold:end -->` block.
  4. Skills: `skills/{chaosfold,chaosfold-dream,chaosfold-agent-doctor}/SKILL.md` exist (under `<project>/.agents/skills/` in project mode).
  5. **Codex Desktop hook trust**: inspect `[hooks.state.*]` entries in `config.toml`. If hooks were recently added/changed or trust entries are missing/untrusted, flag as **User Action Required**: open **Codex Desktop -> Settings -> Hooks**, verify the Chaosfold hook commands, trust the Chaosfold hooks, and restart Codex Desktop.
  6. GUI env split: if `CODEX_HOME` is set while `~/.codex` also exists, warn that Codex Desktop GUI defaults to `~/.codex` (fix with `env -u CODEX_HOME chaosfold install --codex` if targeting Codex Desktop).

### C. Cursor
- **Global dir**: `${CURSOR_CONFIG_DIR:-~/.cursor}` · **Project dir**: `<project>/.cursor`
- **Checks**:
  1. `hooks.json`: valid JSON with `"version": 1` and `hooks.{sessionStart,postToolUse,stop}` (`postToolUse` matcher `Write|StrReplace|Edit|ApplyPatch|Read|ReadFile|Shell`), each pointing to an executable `chaosfold hook cursor <event>`.
  2. `rules/chaosfold.mdc`: exists with `alwaysApply: true` YAML frontmatter and Chaosfold rules body.
  3. Skills: `skills/{chaosfold,chaosfold-dream,chaosfold-agent-doctor}/SKILL.md` exist and are non-empty.
  4. GUI env split: warn if `CURSOR_CONFIG_DIR` is set while `~/.cursor` exists; if the user uses Remote-SSH, check `[transcripts].cursor_ssh_probe` in `config.toml`.

### D. Antigravity
- **Global plugin dir**: `~/.gemini/config/plugins/chaosfold` · **Project plugin dir**: `<project>/.agents/plugins/chaosfold`
- **Checks**:
  1. `plugin.json`: valid JSON with `"name": "chaosfold"`.
  2. `hooks.json` **directly at plugin root**: valid JSON with `chaosfold.{SessionStart,PreInvocation,PostToolUse,Stop}`, `PostToolUse` matcher including `edit_file|write_file|...|read_file|...|run_command`, each pointing to an executable `chaosfold hook antigravity <event>`.
  3. `rules/AGENTS.md` and `skills/{chaosfold,chaosfold-dream,chaosfold-agent-doctor}/SKILL.md` exist and are non-empty.
  4. Legacy cleanup: stale `mcp_config.json` must not exist inside the plugin dir.
  5. Activation note: Antigravity requires starting a **new conversation** (or restarting Antigravity) after installing or repairing plugin hooks.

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
   - Missing/outdated hooks, rules, or built-in skills, stale binary paths, `features.hooks = false`, or legacy MCP leftovers:
     - Global host repair: `chaosfold install --<host>` (pass `--bin <stable_bin>` if PATH is shadowed; use `env -u <HOST_ENV_VAR>` only when the user intends to repair the default GUI dir).
     - Project-local repair: `chaosfold install --<host> --project <project_dir>` (add `--write-agents-md` only if project rules file is already managed).
   - Running daemon binary mismatch or stale dead PID/socket:
     - Restart a running daemon cleanly via its verified UDS endpoint: `chaosfold serve --restart-if-running` (or `chaosfold --home "$CHAOSFOLD_HOME" serve --restart-if-running` for a custom home; never send `kill -TERM` to an unverified PID from `daemon.pid`). If no daemon is running, run `chaosfold ws status` to auto-spawn the matching binary cleanly, then verify `"daemon_running": true` via `chaosfold status`.
2. **Manual user steps (report clearly, never fake)**:
   - Codex Desktop: restart Codex Desktop, open **Settings -> Hooks**, and verify/trust the Chaosfold hooks.
   - Antigravity: start a new conversation (or restart Antigravity if context injection still does not appear).
   - macOS quarantine/signature error on a local binary: prefer reinstalling from a verified release or Homebrew; only clear quarantine (`xattr -d com.apple.quarantine <bin>`) or ad-hoc sign (`codesign --force --sign - <bin>`) after confirming the binary origin/checksum with explicit user confirmation.
   - Malformed user JSON/TOML: show exact parse error and offer a minimal syntax fix after backing up the file.
3. **Re-verify after repairs**:
   - Re-run every previously failing check + the Phase 4 live hook probe + `chaosfold status`.
   - Report a concise table: **Check | Host/Scope | Before | After / Action Required**.
