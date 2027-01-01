use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

const PROBE_READ_BYTES: usize = 65_536;
const JSON_INLINE_MAX_BYTES: u64 = 262_144;

pub(super) fn local_file_etag(meta: &fs::Metadata) -> String {
    format!(
        "mtime:{}:size:{}",
        meta.modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0),
        meta.len()
    )
}

fn read_prefix_utf8(path: &Path, max_bytes: usize) -> String {
    File::open(path)
        .ok()
        .map(|mut f| {
            let mut buf = vec![0u8; max_bytes];
            let n = f.read(&mut buf).unwrap_or(0);
            buf.truncate(n);
            String::from_utf8_lossy(&buf).into_owned()
        })
        .unwrap_or_default()
}

fn probe_delimited_schema(path: &Path, ext: &str, byte_size: u64) -> Value {
    let text = read_prefix_utf8(path, PROBE_READ_BYTES);
    let delim = if ext == "tsv" { '\t' } else { ',' };
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let columns: Vec<String> = lines
        .first()
        .map(|hdr| {
            hdr.split(delim)
                .map(|c| c.trim().trim_matches('"').to_string())
                .collect()
        })
        .unwrap_or_default();
    let sample_rows: Vec<Vec<String>> = lines
        .iter()
        .skip(1)
        .take(3)
        .map(|row| {
            row.split(delim)
                .map(|c| c.trim().trim_matches('"').to_string())
                .collect()
        })
        .collect();
    let estimated_rows = if byte_size <= PROBE_READ_BYTES as u64 {
        lines.len().saturating_sub(1) as u64
    } else {
        let avg = (text.len() / lines.len().max(1)).max(1) as u64;
        (byte_size / avg).saturating_sub(1)
    };
    json!({
        "format": ext,
        "delimiter": delim.to_string(),
        "columns": columns,
        "sample_rows": sample_rows,
        "estimated_rows": estimated_rows,
    })
}

fn probe_jsonl_schema(path: &Path) -> Value {
    let text = read_prefix_utf8(path, PROBE_READ_BYTES);
    let mut keys = BTreeSet::new();
    let mut sampled = 0usize;
    for line in text.lines().filter(|l| !l.trim().is_empty()).take(5) {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(line) {
            keys.extend(map.keys().cloned());
            sampled += 1;
        }
    }
    json!({
        "format": "jsonl",
        "keys": keys.into_iter().collect::<Vec<_>>(),
        "sampled_records": sampled,
    })
}

fn probe_json_schema(path: &Path, byte_size: u64) -> Value {
    if byte_size > JSON_INLINE_MAX_BYTES {
        return json!({ "format": "json", "oversized_for_inline_parse": true });
    }
    let text = read_prefix_utf8(path, JSON_INLINE_MAX_BYTES as usize);
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => json!({
            "format": "json",
            "root_type": "object",
            "keys": map.keys().take(40).cloned().collect::<Vec<_>>(),
        }),
        Ok(Value::Array(arr)) => {
            let keys = arr
                .first()
                .and_then(|v| v.as_object())
                .map(|m| m.keys().take(40).cloned().collect::<Vec<_>>())
                .unwrap_or_default();
            json!({
                "format": "json",
                "root_type": "array",
                "array_len": arr.len(),
                "keys": keys,
            })
        }
        _ => json!({ "format": "json", "root_type": "other" }),
    }
}

fn probe_markdown_schema(path: &Path) -> Value {
    let text = read_prefix_utf8(path, PROBE_READ_BYTES);
    let mut detected_title = String::new();
    let mut headings = Vec::new();
    let mut line_count = 0usize;
    for line in text.lines() {
        line_count += 1;
        let t = line.trim();
        if let Some(h1) = t.strip_prefix("# ") {
            if detected_title.is_empty() {
                detected_title = h1.trim().to_string();
            }
        }
        if (t.starts_with("# ") || t.starts_with("## ") || t.starts_with("### "))
            && headings.len() < 12
        {
            headings.push(t.to_string());
        }
    }
    json!({
        "format": "markdown",
        "detected_title": detected_title,
        "headings": headings,
        "line_count": line_count,
    })
}

/// Zero-copy bounded header/schema probe directly from a local file without copying bytes.
pub(super) fn probe_local_file_schema(path: &Path, byte_size: u64) -> Value {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "csv" | "tsv" => probe_delimited_schema(path, &ext, byte_size),
        "jsonl" | "ndjson" => probe_jsonl_schema(path),
        "json" => probe_json_schema(path, byte_size),
        "md" | "markdown" => probe_markdown_schema(path),
        "parquet" => json!({ "format": "parquet" }),
        "duckdb" => json!({ "format": "duckdb" }),
        "sqlite" | "sqlite3" | "db" => json!({ "format": "sqlite" }),
        "pdf" | "xlsx" | "xls" | "feather" | "arrow" => json!({ "format": ext }),
        _ => json!({}),
    }
}

pub(super) fn summarize_prefix_entries(rel_paths: &[String], parquet_count: i64) -> Value {
    let mut sample_files: Vec<String> = Vec::new();
    let mut ext_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut partition_keys: BTreeSet<String> = BTreeSet::new();
    let mut top_subdirs: BTreeSet<String> = BTreeSet::new();

    for rel in rel_paths {
        let norm = rel.trim_start_matches('/');
        if sample_files.len() < 20 {
            sample_files.push(norm.to_string());
        }
        let segs: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
        if segs.len() >= 2 && top_subdirs.len() < 20 {
            top_subdirs.insert(segs[0].to_string());
        }
        for seg in &segs[..segs.len().saturating_sub(1)] {
            if let Some((k, v)) = seg.split_once('=') {
                if !k.is_empty() && !v.is_empty() && k.len() <= 32 {
                    partition_keys.insert(k.to_string());
                }
            }
        }
        if let Some(ext) = Path::new(norm).extension().and_then(|e| e.to_str()) {
            *ext_counts.entry(ext.to_ascii_lowercase()).or_insert(0) += 1;
        }
    }

    json!({
        "sample_files": sample_files,
        "parquet_files": parquet_count,
        "extension_counts": ext_counts,
        "partition_keys": partition_keys.into_iter().collect::<Vec<_>>(),
        "top_subdirs": top_subdirs.into_iter().collect::<Vec<_>>(),
    })
}

/// Sanitize a relative `subpath`/`sub_prefix`, rejecting NUL bytes, absolute paths, or `..` traversal.
pub fn validate_relative_subpath(raw: &str) -> Result<String> {
    if raw.contains('\0') {
        return Err(anyhow!("invalid relative subpath containing NUL byte"));
    }
    let trimmed = raw.trim().trim_start_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let mut clean = Vec::new();
    for seg in trimmed.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(anyhow!("invalid relative subpath containing '..'"));
        }
        clean.push(seg);
    }
    Ok(clean.join("/"))
}

/// Validated cloud object-storage key confined strictly within a registered asset prefix (`S5_01`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfinedCloudKey(String);

impl ConfinedCloudKey {
    /// Join an optional caller-supplied relative subpath onto `base_prefix`, rejecting traversal
    /// (`..`, NUL bytes, prefix escape) fail-closed before any cloud `stat`/`read`/`list` call.
    pub fn join(base_prefix: &str, raw_subpath: Option<&str>) -> Result<Self> {
        let base_trimmed = base_prefix.trim().trim_start_matches('/');
        if base_trimmed.contains('\0') || base_trimmed.split(['/', '\\']).any(|seg| seg == "..") {
            return Err(anyhow!("invalid cloud base prefix containing traversal"));
        }
        let clean_sub = match raw_subpath {
            Some(raw) => validate_relative_subpath(raw)?,
            None => String::new(),
        };
        let joined = if clean_sub.is_empty() {
            base_trimmed.to_string()
        } else if base_trimmed.is_empty() || base_trimmed.ends_with('/') {
            format!("{}{}", base_trimmed, clean_sub)
        } else {
            format!("{}/{}", base_trimmed, clean_sub)
        };
        if !base_trimmed.is_empty() {
            let confined = joined == base_trimmed
                || (base_trimmed.ends_with('/') && joined.starts_with(base_trimmed))
                || joined
                    .strip_prefix(base_trimmed)
                    .is_some_and(|rest| rest.starts_with('/'));
            if !confined {
                return Err(anyhow!(
                    "cloud subpath '{}' escapes registered prefix '{}'",
                    clean_sub,
                    base_trimmed
                ));
            }
        }
        Ok(Self(joined))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

/// Canonicalize `base` and `base.join(clean_sub)` and reject any symlink escape outside `base`.
pub fn resolve_confined_local_path(base: &Path, clean_sub: &str) -> Result<PathBuf> {
    let canon_base = fs::canonicalize(base)
        .map_err(|_| anyhow!("local path does not exist: {}", base.display()))?;
    let candidate = if clean_sub.is_empty() {
        canon_base.clone()
    } else {
        canon_base.join(clean_sub)
    };
    let canon_target = fs::canonicalize(&candidate)
        .map_err(|_| anyhow!("local subpath does not exist: {}", candidate.display()))?;
    if !canon_target.starts_with(&canon_base) {
        return Err(anyhow!(
            "path '{}' escapes registered asset root via symlink",
            clean_sub
        ));
    }
    Ok(canon_target)
}

/// Read at most `max_bytes` from a local file, returning an error if the file exceeds the preview cap.
pub fn read_bounded_local_file(path: &Path, max_bytes: u64) -> Result<Vec<u8>> {
    let file = File::open(path)?;
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(anyhow!(
            "local file exceeds {} MiB inline preview limit",
            max_bytes / (1024 * 1024)
        ));
    }
    Ok(buf)
}

#[doc(hidden)]
pub fn walk_dir_bounded(
    dir: &Path,
    max_entries: usize,
    cb: &mut dyn FnMut(&Path, u64),
) -> Result<()> {
    let mut stack = vec![dir.to_path_buf()];
    let mut seen = 0usize;
    while let Some(cur) = stack.pop() {
        for entry in fs::read_dir(&cur)? {
            if seen >= max_entries {
                return Ok(());
            }
            let entry = entry?;
            let path = entry.path();
            let meta = entry.metadata()?;
            if meta.is_dir() {
                stack.push(path);
            } else {
                seen += 1;
                cb(&path, meta.len());
            }
        }
    }
    Ok(())
}

pub fn guess_mime(path: &str) -> String {
    let lower = path.to_lowercase();
    if lower.ends_with(".md") {
        "text/markdown"
    } else if lower.ends_with(".json") || lower.ends_with(".jsonl") || lower.ends_with(".ndjson") {
        "application/json"
    } else if lower.ends_with(".pdf") {
        "application/pdf"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".csv") || lower.ends_with(".tsv") {
        "text/csv"
    } else if lower.ends_with(".parquet") {
        "application/vnd.apache.parquet"
    } else if lower.ends_with(".py") {
        "text/x-python"
    } else if lower.ends_with(".sh") {
        "text/x-shellscript"
    } else if lower.ends_with(".yaml") || lower.ends_with(".yml") {
        "text/yaml"
    } else if lower.ends_with(".toml") {
        "application/toml"
    } else if lower.ends_with(".txt") {
        "text/plain"
    } else {
        "application/octet-stream"
    }
    .to_string()
}
