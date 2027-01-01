use crate::dream::dream_status;
use crate::state::AppState;
use kernel_core::scope::ScopeFilter;
use kernel_store::graph::OverloadedRouterSummary;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const OVERLOADED_ROUTER_MAX_LEAVES: usize = 25;
pub const AUTO_DREAM_COOLDOWN_MS: i64 = 24 * 3_600 * 1_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProbedRunner {
    pub kind: String, // "claude" | "codex"
    pub binary_path: String,
    pub args_prefix: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoDreamDecision {
    Noop(&'static str),
    BackgroundRunner(ProbedRunner),
    DesktopStopMicroTaxonomy(String),
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn push_candidate_runner(
    seen: &mut HashSet<String>,
    out: &mut Vec<ProbedRunner>,
    kind: &str,
    bin: PathBuf,
    args_prefix: &[&str],
) {
    if !is_executable_file(&bin) {
        return;
    }
    let canon = std::fs::canonicalize(&bin).unwrap_or(bin);
    let path_str = canon.to_string_lossy().to_string();
    if seen.insert(format!("{}:{}", kind, path_str)) {
        out.push(ProbedRunner {
            kind: kind.to_string(),
            binary_path: path_str,
            args_prefix: args_prefix.iter().map(|s| (*s).to_string()).collect(),
        });
    }
}

/// Probe deterministic candidate directories and desktop/extension roots for true headless
/// LLM CLI binaries (`claude`, `codex`), strictly excluding GUI window launchers (`agy`, `cursor`).
pub fn probe_headless_runners_in(
    bin_dirs: &[PathBuf],
    extension_roots: &[PathBuf],
) -> Vec<ProbedRunner> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    for dir in bin_dirs {
        push_candidate_runner(&mut seen, &mut out, "codex", dir.join("codex"), &["exec"]);
        push_candidate_runner(&mut seen, &mut out, "claude", dir.join("claude"), &["-p"]);
    }

    for root in extension_roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        let mut subdirs: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.is_dir())
            .collect();
        subdirs.sort();
        for sub in subdirs {
            let name = sub
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_lowercase();
            if name.contains("claude") {
                for rel in ["claude", "bin/claude", "resources/native-binary/claude"] {
                    push_candidate_runner(&mut seen, &mut out, "claude", sub.join(rel), &["-p"]);
                }
            }
            if name.contains("codex") {
                for rel in ["codex", "bin/codex", "resources/codex"] {
                    push_candidate_runner(&mut seen, &mut out, "codex", sub.join(rel), &["exec"]);
                }
            }
        }
    }

    out
}

/// Collect standard system, Homebrew, NVM/Volta, macOS App bundle, and IDE extension paths.
pub fn default_probe_locations(home: Option<&Path>, path_env: Option<&str>) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut bin_dirs = Vec::new();
    let mut ext_roots = Vec::new();

    if let Some(raw_path) = path_env {
        for seg in std::env::split_paths(raw_path) {
            if !seg.as_os_str().is_empty() {
                bin_dirs.push(seg);
            }
        }
    }
    for fixed in [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/Applications/Codex.app/Contents/Resources",
        "/Applications/Codex.app/Contents/MacOS",
    ] {
        bin_dirs.push(PathBuf::from(fixed));
    }

    if let Some(h) = home {
        bin_dirs.push(h.join(".local/bin"));
        bin_dirs.push(h.join(".volta/bin"));
        bin_dirs.push(h.join(".cargo/bin"));
        let nvm_versions = h.join(".nvm/versions/node");
        if let Ok(entries) = std::fs::read_dir(&nvm_versions) {
            let mut vers: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|x| x.path()))
                .filter(|p| p.is_dir())
                .collect();
            vers.sort();
            vers.reverse();
            for v in vers.into_iter().take(4) {
                bin_dirs.push(v.join("bin"));
            }
        }
        ext_roots.push(h.join(".vscode/extensions"));
        ext_roots.push(h.join(".cursor/extensions"));
    }

    (bin_dirs, ext_roots)
}

pub fn probe_system_headless_runners() -> Vec<ProbedRunner> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let path_env = std::env::var("PATH").ok();
    let (bins, exts) = default_probe_locations(home.as_deref(), path_env.as_deref());
    probe_headless_runners_in(&bins, &exts)
}

/// Resolve headless runners according to `DreamConfig::headless_runner`:
/// - `""` or `"none"`: returns empty (Desktop-safe default; falls back to Stop-hook micro-taxonomy)
/// - `"auto"`: probes local system `$PATH`, NVM/Homebrew, Codex.app, and IDE extensions
/// - explicit binary path: validates executable bit and wraps as `claude -p` or `codex exec`
pub fn resolve_configured_headless_runners(
    cfg: &kernel_core::config::DreamConfig,
) -> Vec<ProbedRunner> {
    let mode = cfg.headless_runner.trim();
    if mode.is_empty() || mode.eq_ignore_ascii_case("none") {
        return Vec::new();
    }
    if mode.eq_ignore_ascii_case("auto") {
        return probe_system_headless_runners();
    }
    let bin = PathBuf::from(mode);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let is_codex = bin
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .contains("codex");
    if is_codex {
        push_candidate_runner(&mut seen, &mut out, "codex", bin, &["exec"]);
    } else {
        push_candidate_runner(&mut seen, &mut out, "claude", bin, &["-p"]);
    }
    out
}

/// Build the silent detached headless consolidation command (`claude -p` / `codex exec`)
/// explicitly scoped to both the target daemon home and space (`S4_06`).
pub fn build_background_auto_dream_command(
    home: &Path,
    space: &str,
    runner: &ProbedRunner,
) -> std::process::Command {
    let eff_space = if space.trim().is_empty() {
        kernel_core::branding::DEFAULT_SPACE_ID
    } else {
        space.trim()
    };
    let cli = kernel_core::branding::CLI_BIN;
    let prompt = format!(
        "Run {0} background consolidation for space `{2}`: call `{1} --space {2} dream prepare --executor auto-bg`, group any overloaded_routers via `{1} --space {2} memory rebalance --plan-stdin`, organize uncategorized or fragmented Dynamic Views in `view_taxonomy` via `{1} --space {2} view classify --plan-stdin`, curate workstream_correction_candidates via `update_ws_cautions` (give new/repeated user corrections a standalone `cautions[0]` top slot; when 5/5 slots are full, evict resolved or low-frequency items rather than tacking onto unrelated tails), and commit proposals via `{1} --space {2} dream complete --json-stdin`.",
        kernel_core::branding::APP_NAME,
        cli,
        eff_space
    );
    let mut cmd = std::process::Command::new(&runner.binary_path);
    cmd.args(&runner.args_prefix)
        .arg(prompt)
        .env(kernel_core::branding::ENV_HOME, home)
        .env(kernel_core::branding::ENV_SPACE, eff_space)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd
}

/// Spawn a silent detached headless consolidation process (`claude -p` / `codex exec`)
/// bound to the target daemon home directory and active space (`S4_06`).
pub fn spawn_background_auto_dream(home: PathBuf, space: String, runner: ProbedRunner) {
    let mut cmd = build_background_auto_dream_command(&home, &space, &runner);
    std::thread::spawn(move || {
        let _ = cmd.status();
    });
}

/// Format a strictly bounded (`< 2KB`) Stop-hook semantic micro-taxonomy prompt for Desktop-only
/// hosts where no headless CLI binary is installed.
pub fn format_desktop_micro_taxonomy_nudge(overloaded: &OverloadedRouterSummary) -> String {
    let mut out = format!(
        "{} Root router `{}` has {} flat leaves (> {}). Before finishing, group cohesive subsets into 2-3 semantic `abstract` topic routers with distilled guardrail descriptions via one atomic call: `{} memory rebalance --plan-stdin` (`{{\"groups\":[{{\"router_key\":\"...\",\"parent_root_key\":\"{}\",\"title\":\"...\",\"description\":\"...\",\"member_keys\":[...]}}]}}`). Sample leaves:\n",
        kernel_core::branding::HOOK_MICRO_TAXONOMY_TAG,
        overloaded.router_key,
        overloaded.direct_leaf_count,
        OVERLOADED_ROUTER_MAX_LEAVES,
        kernel_core::branding::CLI_BIN,
        overloaded.router_key
    );
    for leaf in &overloaded.sample_leaves {
        let desc_short: String = leaf.description.chars().take(60).collect();
        let line = format!("- `{}` ({}) — {}\n", leaf.key, leaf.title, desc_short);
        if out.len() + line.len() > 1850 {
            break;
        }
        out.push_str(&line);
    }
    out
}

/// Evaluate the 3-tier AutoDream execution ladder on watermark & cooldown.
pub fn evaluate_auto_dream_ladder(
    state: &AppState,
    scope_filter: &ScopeFilter,
    runners: &[ProbedRunner],
    now_ms: i64,
) -> AutoDreamDecision {
    let Ok(status) = dream_status(state) else {
        return AutoDreamDecision::Noop("dream_status_error");
    };
    if status.active_lease.is_some() {
        return AutoDreamDecision::Noop("active_lease_in_progress");
    }
    if let Some(last) = &status.last_completed_run {
        let ref_ts = last.completed_at.as_deref().unwrap_or(&last.started_at);
        if kernel_store::activation::parse_ts_ms(ref_ts)
            .is_some_and(|last_ms| now_ms.saturating_sub(last_ms) < AUTO_DREAM_COOLDOWN_MS)
        {
            return AutoDreamDecision::Noop("within_24h_cooldown");
        }
    }

    let overloaded = state
        .store
        .graph()
        .overloaded_routers(scope_filter, OVERLOADED_ROUTER_MAX_LEAVES);
    let needs_dream = status.recommended || !overloaded.is_empty();
    if !needs_dream {
        return AutoDreamDecision::Noop("below_watermark");
    }

    if let Some(first_runner) = runners.first() {
        return AutoDreamDecision::BackgroundRunner(first_runner.clone());
    }

    if let Some(ov) = overloaded.first().filter(|ov| {
        state
            .cue_tracker
            .should_emit_taxonomy_nudge(&ov.router_key, now_ms, AUTO_DREAM_COOLDOWN_MS)
    }) {
        return AutoDreamDecision::DesktopStopMicroTaxonomy(
            format_desktop_micro_taxonomy_nudge(ov),
        );
    }

    AutoDreamDecision::Noop("no_runner_and_no_fresh_overload")
}

#[cfg(test)]
mod tests {
    use super::*;
    use kernel_core::models::now_utc_rfc3339;
    use kernel_core::ops::{ActorRef, OpPayload};
    use kernel_store::Store;
    use serde_json::json;
    use std::sync::Arc;
    use tempfile::TempDir;

    fn make_exec(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn runner_probe_discovers_bins_extensions_nvm_and_ignores_non_exec_or_gui_launchers() {
        let tmp = TempDir::new().unwrap();
        let bin_dir = tmp.path().join("bin");
        let ext_root = tmp.path().join(".vscode/extensions");
        let nvm_bin = tmp.path().join(".nvm/versions/node/v22.0.0/bin");

        // GUI launchers (`agy`, `cursor`) and non-executable files must be ignored
        make_exec(&bin_dir.join("agy"));
        make_exec(&bin_dir.join("cursor"));
        std::fs::write(bin_dir.join("codex"), "not-executable").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(bin_dir.join("codex"), std::fs::Permissions::from_mode(0o644))
                .unwrap();
        }
        // Directory named `claude` must also be ignored (`!meta.is_file()`)
        std::fs::create_dir_all(bin_dir.join("claude")).unwrap();

        // Extension binaries + NVM binary + duplicate symlink/path dedup
        make_exec(&ext_root.join("anthropic.claude-code-1.0/resources/native-binary/claude"));
        make_exec(&ext_root.join("openai.codex-0.5/bin/codex"));
        std::fs::write(ext_root.join("plain-file.txt"), "x").unwrap();
        make_exec(&nvm_bin.join("codex"));

        let (bins, exts) = default_probe_locations(
            Some(tmp.path()),
            Some(&format!("{}:", bin_dir.display())),
        );
        let (empty_bins, empty_exts) = default_probe_locations(None, None);
        assert!(empty_bins.len() >= 4);
        assert!(empty_exts.is_empty());
        let mut custom_bins = vec![bin_dir.clone(), nvm_bin.clone(), nvm_bin.clone()];
        custom_bins.retain(|p| p.exists());
        let probed = probe_headless_runners_in(
            &custom_bins,
            &[ext_root.clone(), tmp.path().join("missing-ext")],
        );
        let kinds: Vec<&str> = probed.iter().map(|r| r.kind.as_str()).collect();
        assert_eq!(kinds, vec!["codex", "claude", "codex"]);
        assert!(bins.iter().any(|p| p.ends_with("v22.0.0/bin")));
        assert_eq!(exts.len(), 2);

        // Configure DreamConfig::headless_runner modes: "", "none", "auto", explicit codex & claude
        let mut dcfg = kernel_core::config::DreamConfig::default();
        assert!(resolve_configured_headless_runners(&dcfg).is_empty());
        dcfg.headless_runner = "none".into();
        assert!(resolve_configured_headless_runners(&dcfg).is_empty());
        dcfg.headless_runner = "auto".into();
        let _ = resolve_configured_headless_runners(&dcfg);
        dcfg.headless_runner = nvm_bin.join("codex").to_string_lossy().to_string();
        assert_eq!(resolve_configured_headless_runners(&dcfg)[0].kind, "codex");
        dcfg.headless_runner = ext_root
            .join("anthropic.claude-code-1.0/resources/native-binary/claude")
            .to_string_lossy()
            .to_string();
        assert_eq!(resolve_configured_headless_runners(&dcfg)[0].kind, "claude");
    }

    #[test]
    fn auto_dream_ladder_covers_lease_cooldown_runner_desktop_fallback_and_2kb_cap() {
        let tmp = TempDir::new().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let state = AppState::new(store.clone(), 0).unwrap();
        let now_ms = kernel_store::activation::parse_ts_ms("2026-01-21T12:00:00Z").unwrap();

        // 1. Below watermark -> Noop
        assert_eq!(
            evaluate_auto_dream_ladder(&state, &ScopeFilter::All, &[], now_ms),
            AutoDreamDecision::Noop("below_watermark")
        );

        // 2. Seed root router + 27 long-description leaves (> 25 threshold, tests < 2KB truncation!)
        let mut ops = vec![OpPayload::MemoryUpsert {
            id: "r0".into(),
            key: "personal.root".into(),
            name: "personal-root".into(),
            title: "Personal Root".into(),
            layer: "abstract".into(),
            status: "active".into(),
            is_init: true,
            freshness_profile: "conceptual".into(),
            description: "Root".into(),
            body: "Body".into(),
            base_op_id: String::new(),
            causality: None,
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: now_utc_rfc3339(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        }];
        for i in 0..27 {
            let k = format!("personal.leaf-very-long-identifier-{:02}", i);
            ops.push(OpPayload::MemoryUpsert {
                id: format!("l_{}", i),
                key: k.clone(),
                name: k.clone(),
                title: format!("Detailed Research Finding Title Number {:02}", i),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "workflow".into(),
                description: "A".repeat(100),
                body: "Body".into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                last_updated_at: now_utc_rfc3339(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            });
            ops.push(OpPayload::EdgeAdd {
                src_id: "personal.root".into(),
                kind: kernel_core::models::EdgeKind::LoadNext,
                dst_id: k,
            });
        }
        store.commit_ops(ActorRef::default(), Some("personal"), ops).unwrap();

        // 3. With runner available -> BackgroundRunner
        let fake_runner = ProbedRunner {
            kind: "codex".into(),
            binary_path: "/usr/local/bin/codex".into(),
            args_prefix: vec!["exec".into()],
        };
        assert_eq!(
            evaluate_auto_dream_ladder(&state, &ScopeFilter::All, std::slice::from_ref(&fake_runner), now_ms),
            AutoDreamDecision::BackgroundRunner(fake_runner)
        );

        // 4. Desktop-only (no runners) -> first call emits <2KB DesktopStopMicroTaxonomy, second within 24h -> Noop
        let first_dec = evaluate_auto_dream_ladder(&state, &ScopeFilter::All, &[], now_ms);
        assert!(matches!(
            first_dec,
            AutoDreamDecision::DesktopStopMicroTaxonomy(ref msg)
                if msg.len() <= 1900 && msg.contains("chaosfold memory rebalance --plan-stdin")
        ));
        assert_eq!(
            evaluate_auto_dream_ladder(&state, &ScopeFilter::All, &[], now_ms + 1000),
            AutoDreamDecision::Noop("no_runner_and_no_fresh_overload")
        );

        // 5. Active lease blocks trigger; completed run within 24h hits cooldown
        store
            .commit_ops(
                ActorRef::default(),
                None,
                vec![OpPayload::DreamRunUpsert {
                    run_id: "drm_1".into(),
                    mode: "host_cli".into(),
                    status: "running".into(),
                    executor: "test".into(),
                    lease_expires_at: "2099-01-01T00:00:00Z".into(),
                    sessions_covered: Vec::new(),
                    session_watermarks: Default::default(),
                    turns_scanned: 0,
                    proposals_created: 0,
                    notes: String::new(),
                    started_at: "2026-01-21T11:00:00Z".into(),
                    completed_at: None,
                }],
            )
            .unwrap();
        assert_eq!(
            evaluate_auto_dream_ladder(&state, &ScopeFilter::All, &[], now_ms),
            AutoDreamDecision::Noop("active_lease_in_progress")
        );

        store
            .commit_ops(
                ActorRef::default(),
                None,
                vec![OpPayload::DreamRunUpsert {
                    run_id: "drm_1".into(),
                    mode: "host_cli".into(),
                    status: "completed".into(),
                    executor: "test".into(),
                    lease_expires_at: "2026-01-21T11:05:00Z".into(),
                    sessions_covered: Vec::new(),
                    session_watermarks: Default::default(),
                    turns_scanned: 0,
                    proposals_created: 0,
                    notes: String::new(),
                    started_at: "2026-01-21T11:00:00Z".into(),
                    completed_at: Some("2026-01-21T11:05:00Z".into()),
                }],
            )
            .unwrap();
        assert_eq!(
            evaluate_auto_dream_ladder(&state, &ScopeFilter::All, &[], now_ms),
            AutoDreamDecision::Noop("within_24h_cooldown")
        );
        // After >24h cooldown expires -> evaluates past cooldown check cleanly
        assert_eq!(
            evaluate_auto_dream_ladder(
                &state,
                &ScopeFilter::All,
                &[],
                now_ms + AUTO_DREAM_COOLDOWN_MS * 2
            ),
            AutoDreamDecision::DesktopStopMicroTaxonomy(format_desktop_micro_taxonomy_nudge(
                &state
                    .store
                    .graph()
                    .overloaded_routers(&ScopeFilter::All, OVERLOADED_ROUTER_MAX_LEAVES)[0]
            ))
        );

        // 6. Corrupted/missing transcript_sessions table returns clean Noop("dream_status_error")
        let conn = rusqlite::Connection::open(tmp.path().join("cache/index.db")).unwrap();
        conn.execute_batch("DROP TABLE transcript_sessions;").unwrap();
        drop(conn);
        assert_eq!(
            evaluate_auto_dream_ladder(&state, &ScopeFilter::All, &[], now_ms),
            AutoDreamDecision::Noop("dream_status_error")
        );
    }
}
