use kernel_core::url_parser::{parse_external_url, ExternalBackend};
use std::fs;
use std::path::{Path, PathBuf};

const TABULAR_EXTS: &[&str] = &[
    "parquet", "csv", "tsv", "feather", "arrow", "ipc", "xlsx", "xls", "ods", "h5", "hdf5",
    "npy", "npz", "pkl", "pickle", "duckdb", "sqlite", "sqlite3", "db",
];

const STRUCTURED_EXTS: &[&str] = &["jsonl", "ndjson", "json"];

const DOC_EXTS: &[&str] = &["pdf", "docx", "pptx", "epub"];

const ROLLUP_EXTS: &[&str] = &["parquet", "csv", "tsv", "jsonl", "ndjson", "feather", "arrow"];

const BOILERPLATE_JSON_NAMES: &[&str] = &[
    "package.json",
    "package-lock.json",
    "tsconfig.json",
    "jsconfig.json",
    "settings.json",
    "hooks.json",
    "plugin.json",
    "manifest.json",
    "composer.json",
    "biome.json",
    "vitest.json",
    "mcp.json",
    "replica.json",
];

const NOISE_SEGMENTS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    "dist",
    "build",
    ".next",
    ".cache",
    ".chaosfold",
    ".codex",
    ".claude",
    ".gemini",
    ".cursor",
    ".windsurf",
    ".vscode",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredCandidate {
    pub path: String,
    pub kind_hint: String, // "file" | "collection" | "cloud_ref"
    pub ext: String,
    pub byte_size: i64,
}

fn normalize_cloud_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let maybe_cloud = lower.starts_with("s3://")
        || ((lower.starts_with("https://") || lower.starts_with("http://"))
            && lower.contains(".amazonaws.com"));
    if !maybe_cloud {
        return None;
    }
    let parsed = parse_external_url(trimmed).ok()?;
    if parsed.backend != ExternalBackend::S3 {
        return None;
    }
    if parsed.path.is_empty() {
        Some(format!("{}://{}/", parsed.backend.as_str(), parsed.bucket))
    } else {
        Some(format!(
            "{}://{}/{}",
            parsed.backend.as_str(),
            parsed.bucket,
            parsed.path
        ))
    }
}

/// Detect symbolic external-data-source access signals inside a shell command
/// (e.g., when an agent reads cloud storage via user env credentials/SDKs without a literal URL).
/// Never captures or returns any secret values.
pub fn detect_external_data_signals(cmd: &str) -> Vec<String> {
    let lower = cmd.to_ascii_lowercase();
    let mut out = Vec::new();
    let rules: &[(&str, &[&str])] = &[
        (
            "S3-Compatible Object Storage",
            &[
                "aws_access_key",
                "aws s3",
                "s3_bucket",
                "boto3",
                "s3fs",
                "r2.cloudflarestorage.com",
            ],
        ),
        (
            "External Data Query/Transfer (DuckDB/Polars/rclone)",
            &[
                "rclone ",
                "gsutil ",
                "duckdb ",
                "scan_parquet(",
                "read_parquet(",
                "read_csv(",
            ],
        ),
    ];
    for (label, needles) in rules {
        if needles.iter().any(|n| lower.contains(n)) {
            out.push((*label).to_string());
        }
    }
    out
}

fn has_data_extension(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if TABULAR_EXTS.contains(&ext.as_str())
        || STRUCTURED_EXTS.contains(&ext.as_str())
        || DOC_EXTS.contains(&ext.as_str())
    {
        Some(ext)
    } else {
        None
    }
}

fn is_noise_path(path: &Path, exclude_tmp: bool) -> bool {
    let s = path.to_string_lossy();
    if exclude_tmp
        && (s.starts_with("/tmp/")
            || s.starts_with("/private/tmp/")
            || s.starts_with("/var/")
            || s.starts_with("/private/var/"))
    {
        return true;
    }
    path.components()
        .filter_map(|c| c.as_os_str().to_str())
        .any(|name| NOISE_SEGMENTS.contains(&name))
}

fn resolve_local_candidate_path(raw: &str, cwd: &str) -> String {
    let trimmed = raw.trim().trim_matches(|c| c == '"' || c == '\'' || c == '`');
    let stripped = trimmed.strip_prefix("file://").unwrap_or(trimmed);
    if let Some(rest) = stripped.strip_prefix("~/") {
        let home_env = std::env::var("HOME").ok();
        let home = home_env.as_deref().unwrap_or(".");
        return format!("{}/{}", home, rest);
    }
    let p = Path::new(stripped);
    if p.is_absolute() || cwd.trim().is_empty() {
        stripped.to_string()
    } else {
        PathBuf::from(cwd).join(p).to_string_lossy().to_string()
    }
}

/// Extract potential data file/directory paths or cloud object-storage URLs from a PostToolUse
/// target or command using strictly lexical inspection (zero filesystem syscalls on Tokio worker
/// threads; all local `metadata`/`read_dir` checks run behind `FsProbeGuard` in
/// `evaluate_data_candidate_async`, `S5_07`).
pub fn extract_candidate_targets(raw_target: &str, cwd: &str) -> Vec<String> {
    const MAX_CMD_CANDIDATES: usize = 32;
    let trimmed = raw_target.trim();
    if trimmed.is_empty() || trimmed.starts_with("tool:") {
        return Vec::new();
    }
    if let Some(cmd) = trimmed.strip_prefix("cmd:") {
        let mut out = Vec::new();
        for tok in cmd.split_whitespace() {
            let mut clean = tok
                .trim_matches(|c| {
                    matches!(
                        c,
                        '"' | '\'' | '`' | ',' | ';' | ')' | '(' | '}' | '{' | ']' | '[' | '\\'
                    )
                })
                .trim_start_matches(|c| c == '<' || c == '>');
            if let Some((_, rhs)) = clean.split_once('=') {
                if clean.starts_with('-') {
                    clean = rhs.trim_matches(|c| matches!(c, '"' | '\'' | '`'));
                }
            }
            if clean.is_empty() || clean.starts_with('-') {
                continue;
            }
            if let Some(cloud) = normalize_cloud_url(clean) {
                out.push(cloud);
                continue;
            }
            let resolved = resolve_local_candidate_path(clean, cwd);
            let p = Path::new(&resolved);
            let looks_like_path = clean.starts_with('/')
                || clean.starts_with("~/")
                || clean.starts_with("./")
                || clean.starts_with("../")
                || clean.starts_with("file://");
            let looks_like_dir_candidate =
                looks_like_path && (clean.ends_with('/') || p.extension().is_none());
            if has_data_extension(p).is_some()
                || (looks_like_dir_candidate && !is_noise_path(p, false))
            {
                out.push(resolved);
            }
        }
        out.sort();
        out.dedup();
        out.truncate(MAX_CMD_CANDIDATES);
        return out;
    }
    if let Some(cloud) = normalize_cloud_url(trimmed) {
        return vec![cloud];
    }
    vec![resolve_local_candidate_path(trimmed, cwd)]
}

/// Inspect a candidate path or cloud URL with zero copying and decide whether it is a high-signal
/// data asset worth surfacing to the agent / Data Panel.
/// Rolls up homogeneous sibling shards (>= 3 files with the same tabular/structured ext) to the
/// parent directory (`kind_hint = "collection"`).
pub fn evaluate_data_candidate(raw: &str, exclude_tmp: bool) -> Option<DiscoveredCandidate> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(cloud) = normalize_cloud_url(trimmed) {
        let ext = Path::new(cloud.trim_end_matches('/'))
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        return Some(DiscoveredCandidate {
            path: cloud,
            kind_hint: "cloud_ref".to_string(),
            ext,
            byte_size: 0,
        });
    }

    let path = Path::new(trimmed);
    if is_noise_path(path, exclude_tmp) {
        return None;
    }
    let meta = fs::metadata(path).ok()?;

    if meta.is_dir() {
        let mut ext_hit: Option<String> = None;
        let mut total = 0i64;
        for e in fs::read_dir(path).ok()?.flatten().take(200) {
            let p = e.path();
            let Some(ext) = has_data_extension(&p) else {
                continue;
            };
            let Some(m) = e.metadata().ok().filter(|m| m.is_file()) else {
                continue;
            };
            total += m.len() as i64;
            ext_hit.get_or_insert(ext);
        }
        let ext = ext_hit?;
        return Some(DiscoveredCandidate {
            path: trimmed.trim_end_matches('/').to_string(),
            kind_hint: "collection".to_string(),
            ext,
            byte_size: total,
        });
    }

    let ext = has_data_extension(path)?;
    if ext == "json" {
        let lower = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if BOILERPLATE_JSON_NAMES.contains(&lower.as_str()) || lower.starts_with('.') {
            return None;
        }
    }

    // Sibling collection rollup: if >= 3 files with the same tabular/structured extension live in
    // the parent directory, surface the parent directory as a single collection candidate.
    if ROLLUP_EXTS.contains(&ext.as_str()) {
        if let Some(rolled) = rollup_sibling_collection(path, &ext, exclude_tmp) {
            return Some(rolled);
        }
    }

    Some(DiscoveredCandidate {
        path: trimmed.to_string(),
        kind_hint: "file".to_string(),
        ext,
        byte_size: meta.len() as i64,
    })
}

/// Async wrapper around `evaluate_data_candidate` that isolates local filesystem probes
/// (`fs::metadata` / `fs::read_dir`) behind `FsProbeGuard` so macOS TCC prompts or stalled
/// mounts can never block Tokio worker threads.
pub async fn evaluate_data_candidate_async(
    raw: &str,
    exclude_tmp: bool,
) -> Option<DiscoveredCandidate> {
    evaluate_data_candidate_with_guard(
        raw,
        exclude_tmp,
        crate::fs_probe::default_fs_probe_guard(),
        crate::fs_probe::PASSIVE_FS_PROBE_TIMEOUT,
    )
    .await
}

pub async fn evaluate_data_candidate_with_guard(
    raw: &str,
    exclude_tmp: bool,
    guard: &crate::fs_probe::FsProbeGuard,
    timeout: std::time::Duration,
) -> Option<DiscoveredCandidate> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if normalize_cloud_url(trimmed).is_some() {
        return evaluate_data_candidate(trimmed, exclude_tmp);
    }
    let path = Path::new(trimmed);
    if is_noise_path(path, exclude_tmp) {
        return None;
    }
    let raw_owned = trimmed.to_string();
    let probe_path = path.to_path_buf();
    guard
        .run_probe(&probe_path, timeout, move || {
            evaluate_data_candidate(&raw_owned, exclude_tmp)
        })
        .await
        .ok()
        .flatten()
}

fn rollup_sibling_collection(
    path: &Path,
    ext: &str,
    exclude_tmp: bool,
) -> Option<DiscoveredCandidate> {
    let parent = path.parent().filter(|p| !is_noise_path(p, exclude_tmp))?;
    let mut same_ext_count = 0usize;
    let mut same_ext_bytes = 0i64;
    for e in fs::read_dir(parent).ok()?.flatten().take(200) {
        let p = e.path();
        let e_ext = p
            .extension()
            .and_then(|x| x.to_str())
            .map(|x| x.to_ascii_lowercase());
        if e_ext.as_deref() == Some(ext) && e.metadata().map(|m| m.is_file()).unwrap_or(false) {
            same_ext_count += 1;
            same_ext_bytes += e.metadata().map(|m| m.len() as i64).unwrap_or(0);
        }
    }
    (same_ext_count >= 3).then(|| DiscoveredCandidate {
        path: parent.to_string_lossy().to_string(),
        kind_hint: "collection".to_string(),
        ext: ext.to_string(),
        byte_size: same_ext_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn extracts_and_filters_data_candidates_cleanly() {
        assert!(extract_candidate_targets("", "/ws").is_empty());
        assert!(extract_candidate_targets("tool:Read", "/ws").is_empty());
        assert_eq!(
            extract_candidate_targets("s3://bkt/telemetry/events/", "/ws"),
            vec!["s3://bkt/telemetry/events/".to_string()]
        );
        let from_cmd = extract_candidate_targets(
            "cmd:python run.py --flag 'data/metrics.csv' s3://bkt/logs/ src/main.rs",
            "/ws/proj",
        );
        assert_eq!(
            from_cmd,
            vec![
                "/ws/proj/data/metrics.csv".to_string(),
                "s3://bkt/logs/".to_string()
            ]
        );
        let tilde = extract_candidate_targets("~/reports/q1.pdf", "");
        assert!(tilde[0].ends_with("/reports/q1.pdf"));
        assert_eq!(
            extract_candidate_targets("/abs/data/events.csv", "/ws"),
            vec!["/abs/data/events.csv".to_string()]
        );

        // Cloud URL candidate
        assert!(evaluate_data_candidate("   ", true).is_none());
        let cloud = evaluate_data_candidate("s3://bkt/telemetry/a.parquet", true).unwrap();
        assert_eq!(cloud.kind_hint, "cloud_ref");
        assert_eq!(cloud.ext, "parquet");

        // Temp path exclusion
        assert!(evaluate_data_candidate("/tmp/foo.csv", true).is_none());

        let dir = tempdir().unwrap();
        // Noise directory excluded
        let nm = dir.path().join("node_modules");
        fs::create_dir_all(&nm).unwrap();
        let nm_csv = nm.join("a.csv");
        fs::write(&nm_csv, "a,b\n1,2\n").unwrap();
        assert!(evaluate_data_candidate(&nm_csv.to_string_lossy(), false).is_none());

        // Source code and boilerplate JSON excluded
        let rs_file = dir.path().join("main.rs");
        fs::write(&rs_file, "fn main() {}").unwrap();
        assert!(evaluate_data_candidate(&rs_file.to_string_lossy(), false).is_none());

        let pkg_json = dir.path().join("package.json");
        fs::write(&pkg_json, "{}").unwrap();
        assert!(evaluate_data_candidate(&pkg_json.to_string_lossy(), false).is_none());

        // Real data JSON & PDF accepted
        let data_json = dir.path().join("bench_results.json");
        fs::write(&data_json, r#"{"p99_ms": 42.1}"#).unwrap();
        let cj = evaluate_data_candidate(&data_json.to_string_lossy(), false).unwrap();
        assert_eq!(cj.kind_hint, "file");
        assert_eq!(cj.ext, "json");

        let pdf_file = dir.path().join("architecture.pdf");
        fs::write(&pdf_file, b"%PDF-1.4").unwrap();
        let cp = evaluate_data_candidate(&pdf_file.to_string_lossy(), false).unwrap();
        assert_eq!(cp.kind_hint, "file");
        assert_eq!(cp.ext, "pdf");

        // Single CSV (< 3 siblings) stays a single file candidate (exercises rollup fall-through)
        let solo_csv = dir.path().join("solo.csv");
        fs::write(&solo_csv, "a,b\n1,2\n").unwrap();
        let cs = evaluate_data_candidate(&solo_csv.to_string_lossy(), false).unwrap();
        assert_eq!(cs.kind_hint, "file");
        assert_eq!(cs.ext, "csv");

        // Directory with only non-data file -> None; directory with data files + non-data subdir -> collection
        let empty_dir = dir.path().join("empty_sub");
        fs::create_dir_all(&empty_dir).unwrap();
        fs::write(empty_dir.join("readme.txt"), "hi").unwrap();
        assert!(evaluate_data_candidate(&empty_dir.to_string_lossy(), false).is_none());

        let shard_dir = dir.path().join("event_partitions");
        fs::create_dir_all(shard_dir.join("nested.parquet")).unwrap();
        for i in 0..3 {
            fs::write(shard_dir.join(format!("s{}.parquet", i)), b"PAR1").unwrap();
        }
        // Touching a single partition rolls up to the parent directory collection!
        let rolled = evaluate_data_candidate(
            &shard_dir.join("s0.parquet").to_string_lossy(),
            false,
        )
        .unwrap();
        assert_eq!(rolled.kind_hint, "collection");
        assert_eq!(rolled.path, shard_dir.to_string_lossy());
        assert_eq!(rolled.ext, "parquet");
        assert_eq!(rolled.byte_size, 12);

        // Passing the directory directly also produces collection
        let direct_dir = evaluate_data_candidate(&shard_dir.to_string_lossy(), false).unwrap();
        assert_eq!(direct_dir.kind_hint, "collection");
        assert_eq!(direct_dir.byte_size, 12);

        // Cloud S3 URL normalization, --dir= extraction, and external data signal detection
        let https_cloud = extract_candidate_targets(
            &format!(
                "cmd:ENV=1 python run.py --dir={} s3://data-bkt/events/\"}}}}]' https://bkt.s3.us-east-1.amazonaws.com/ https://plain.example.com/amazonaws.com",
                shard_dir.display()
            ),
            "/ws",
        );
        assert!(https_cloud.contains(&"s3://data-bkt/events/".to_string()));
        assert!(https_cloud.contains(&"s3://bkt/".to_string()));
        assert!(https_cloud.contains(&shard_dir.to_string_lossy().to_string()));
        assert!(normalize_cloud_url("").is_none());
        assert!(normalize_cloud_url("https://not-s3.amazonaws.com/x").is_none());

        let sigs = detect_external_data_signals(
            "export S3_BUCKET=demo && python3 -c 'import boto3; pl.scan_parquet(p)'",
        );
        assert_eq!(sigs.len(), 2);
        assert!(detect_external_data_signals("cargo test --workspace").is_empty());

        // S5_07: extract_candidate_targets is strictly lexical (no synchronous p.is_dir() syscall),
        // emitting nonexistent path-like directory candidates for FsProbeGuard while skipping code files.
        let lex_dirs = extract_candidate_targets(
            "cmd:ls /nonexistent/tcc_dir /nonexistent/code.rs ./rel_exports/ /tmp/node_modules/ignored",
            "/ws",
        );
        assert!(lex_dirs.contains(&"/nonexistent/tcc_dir".to_string()));
        assert!(lex_dirs.contains(&"/ws/./rel_exports/".to_string()));
        assert!(!lex_dirs.iter().any(|s| s.ends_with("code.rs")));
        assert!(!lex_dirs.iter().any(|s| s.contains("node_modules")));
    }

    #[tokio::test]
    async fn evaluate_data_candidate_async_uses_fs_probe_guard_and_short_circuits_cleanly() {
        assert!(evaluate_data_candidate_async("   ", true).await.is_none());
        let cloud = evaluate_data_candidate_async("s3://bkt/telemetry/a.parquet", true)
            .await
            .unwrap();
        assert_eq!(cloud.kind_hint, "cloud_ref");
        assert!(evaluate_data_candidate_async("/tmp/foo.csv", true)
            .await
            .is_none());

        let dir = tempdir().unwrap();
        let csv_path = dir.path().join("metrics.csv");
        fs::write(&csv_path, "a,b\n1,2\n").unwrap();
        let found = evaluate_data_candidate_async(&csv_path.to_string_lossy(), false)
            .await
            .unwrap();
        assert_eq!(found.kind_hint, "file");
        assert_eq!(found.ext, "csv");

        // When circuit breaker is open for this directory, probe returns None immediately without blocking
        let guard = crate::fs_probe::FsProbeGuard::new(1, std::time::Duration::from_secs(60));
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let _ = guard
            .run_probe(dir.path(), std::time::Duration::from_millis(15), move || {
                let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
            })
            .await;
        assert!(evaluate_data_candidate_with_guard(
            &csv_path.to_string_lossy(),
            false,
            &guard,
            std::time::Duration::from_millis(200),
        )
        .await
        .is_none());
        let _ = tx.send(());
    }
}
