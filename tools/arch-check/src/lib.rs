pub mod cfg_eval;
pub mod commit_guard;
pub mod exhaustiveness;
pub mod module_graph;
pub mod source_guards;
pub mod span_index;
mod variant_guard;

#[cfg(test)]
mod tests;

use cfg_eval::LintEscape;
use commit_guard::UncheckedCommitSite;
use exhaustiveness::{check_exhaustive_functions, ExhaustivenessViolation};
use module_graph::{ModuleGraphReport, PackageModuleCollector};
use serde::{Deserialize, Serialize};
use source_guards::{extract_op_payload_variants, SourceFieldSite, SourceRenameSite};
use span_index::{
    index_parsed_file, is_excluded_test_filename, IncludeSite, ItemSpan, ProdTestFileRef,
    PublicExport, VariantConstructSite,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
pub struct WorkspaceInventoryInput {
    pub packages: Vec<PackageInput>,
}

#[derive(Deserialize)]
pub struct PackageInput {
    pub name: String,
    pub dir_rel: String,
    pub src_rel: Option<String>,
    pub targets: Vec<TargetInput>,
}

#[derive(Deserialize)]
pub struct TargetInput {
    pub name: String,
    pub kind: Vec<String>,
    pub src_rel: String,
}

#[derive(Serialize)]
pub struct WorkspaceAstReport {
    pub schema_version: u32,
    pub files_scanned: usize,
    pub items: Vec<ItemSpan>,
    pub lint_escapes: Vec<LintEscape>,
    pub public_exports: Vec<PublicExport>,
    pub include_macros: Vec<IncludeSite>,
    pub prod_test_file_refs: Vec<ProdTestFileRef>,
    pub governed_variants: Vec<String>,
    pub all_op_payload_variants: Vec<String>,
    pub variant_constructions: Vec<VariantConstructSite>,
    pub unchecked_commit_calls: Vec<UncheckedCommitSite>,
    pub raw_covered_frontier_sites: Vec<SourceFieldSite>,
    pub raw_fs_rename_sites: Vec<SourceRenameSite>,
    pub files_with_prod_fn: Vec<String>,
    pub module_graphs: Vec<ModuleGraphReport>,
    pub exhaustiveness_violations: Vec<ExhaustivenessViolation>,
    pub parse_errors: Vec<String>,
}

const GOVERNED_EXHAUSTIVE_FILES: &[(&str, &str, &[(&str, &str)])] = &[
    (
        "kernel-core",
        "crates/core/src/redact_ops.rs",
        &[
            ("strip_local_only_op_fields", "payload"),
            ("sanitize_op_payload", "payload"),
        ],
    ),
    (
        "kernel-store",
        "crates/store/src/snapshot/apply_records.rs",
        &[("apply_snapshot_record", "rec")],
    ),
    (
        "kernel-store",
        "crates/store/src/dataset/command.rs",
        &[("compile_dataset_command", "cmd")],
    ),
    (
        "kernel-store",
        "crates/store/src/dataset/projection.rs",
        &[("project_content_state", "state")],
    ),
];

pub fn analyze_workspace(
    root_dir: &Path,
    inventory: &WorkspaceInventoryInput,
) -> WorkspaceAstReport {
    let mut report = WorkspaceAstReport {
        schema_version: 3,
        files_scanned: 0,
        items: Vec::new(),
        lint_escapes: Vec::new(),
        public_exports: Vec::new(),
        include_macros: Vec::new(),
        prod_test_file_refs: Vec::new(),
        governed_variants: variant_guard::declared_governed_variants(),
        all_op_payload_variants: Vec::new(),
        variant_constructions: Vec::new(),
        unchecked_commit_calls: Vec::new(),
        raw_covered_frontier_sites: Vec::new(),
        raw_fs_rename_sites: Vec::new(),
        files_with_prod_fn: Vec::new(),
        module_graphs: Vec::new(),
        exhaustiveness_violations: Vec::new(),
        parse_errors: Vec::new(),
    };

    let mut scanned_pkgs = BTreeSet::new();
    let mut seen_gov_files = BTreeSet::new();
    for pkg in &inventory.packages {
        scanned_pkgs.insert(pkg.name.as_str());
        scan_package(root_dir, pkg, &mut seen_gov_files, &mut report);
    }
    for (gov_pkg, gov_file, specs) in GOVERNED_EXHAUSTIVE_FILES {
        if scanned_pkgs.contains(*gov_pkg) && !seen_gov_files.contains(*gov_file) {
            for (fn_name, _) in *specs {
                report.exhaustiveness_violations.push(ExhaustivenessViolation {
                    file: (*gov_file).to_string(),
                    function_name: (*fn_name).to_string(),
                    line: 1,
                    reason: format!(
                        "governed exhaustive dispatch file '{}' was not found in '{}' inventory (moved or deleted?)",
                        gov_file, gov_pkg
                    ),
                });
            }
        }
    }
    report.items.sort_by(|a, b| a.file.cmp(&b.file).then(a.byte_start.cmp(&b.byte_start)));
    report.files_with_prod_fn.sort();
    report
}

fn is_prod_target_kind(kinds: &[String]) -> bool {
    kinds.iter().any(|k| {
        matches!(k.as_str(), "lib" | "rlib" | "cdylib" | "dylib" | "staticlib" | "proc-macro" | "bin")
    })
}

fn scan_package(
    root_dir: &Path,
    pkg: &PackageInput,
    seen_gov_files: &mut BTreeSet<&'static str>,
    report: &mut WorkspaceAstReport,
) {
    let mut parsed_files: Vec<(String, String, Vec<String>, String, syn::File)> = Vec::new();
    let mut seen_files = BTreeSet::new();
    let mut top_mods = BTreeSet::new();

    if let Some(src_rel) = &pkg.src_rel {
        let src_abs = root_dir.join(src_rel);
        for rel in walk_prod_rust_files(&src_abs, root_dir, &mut report.parse_errors) {
            if seen_files.insert(rel.clone()) {
                let mod_segs = derive_mod_segments(src_rel, &rel);
                if let Some(first) = mod_segs.first() {
                    top_mods.insert(first.clone());
                }
                parse_and_collect(root_dir, &rel, "src", mod_segs, &mut parsed_files, report);
            }
        }
    }

    for target in &pkg.targets {
        if target.kind.iter().any(|k| k == "custom-build") {
            let rel = target.src_rel.clone();
            if seen_files.insert(rel.clone()) {
                parse_and_collect(root_dir, &rel, "custom-build", vec!["build_script".into()], &mut parsed_files, report);
            }
        } else if is_prod_target_kind(&target.kind) {
            let rel = target.src_rel.clone();
            if seen_files.insert(rel.clone()) {
                parse_and_collect(root_dir, &rel, "target", vec![target.name.replace('-', "_")], &mut parsed_files, report);
            }
        }
    }

    let mut graph = PackageModuleCollector::new(&pkg.name, top_mods);
    for (_, _, mod_segs, _, ast) in &parsed_files {
        if mod_segs.is_empty() {
            graph.register_root_symbols(ast);
        }
    }

    for (rel, target_kind, mod_segs, src, ast) in &parsed_files {
        report.files_scanned += 1;
        let idx = index_parsed_file(&pkg.name, target_kind, rel, mod_segs, src, ast);
        if idx.has_prod_fn && target_kind != "custom-build" {
            report.files_with_prod_fn.push(rel.clone());
        }
        report.items.extend(idx.items);
        report.lint_escapes.extend(idx.escapes);
        report.public_exports.extend(idx.exports);
        report.include_macros.extend(idx.includes);
        report.prod_test_file_refs.extend(idx.prod_test_refs);
        report.variant_constructions.extend(idx.variant_constructions);
        report.unchecked_commit_calls.extend(idx.unchecked_commit_calls);
        report
            .raw_covered_frontier_sites
            .extend(idx.raw_covered_frontier_sites);
        report.raw_fs_rename_sites.extend(idx.raw_fs_rename_sites);
        if pkg.name == "kernel-core" && rel == "crates/core/src/ops.rs" {
            report.all_op_payload_variants = extract_op_payload_variants(ast);
        }
        if target_kind == "src" {
            graph.scan_file(rel, mod_segs, ast);
        }
        for (gov_pkg, gov_file, specs) in GOVERNED_EXHAUSTIVE_FILES {
            if pkg.name == *gov_pkg && rel == gov_file {
                seen_gov_files.insert(*gov_file);
                report.exhaustiveness_violations.extend(check_exhaustive_functions(rel, ast, specs));
            }
        }
    }

    report.module_graphs.push(graph.finish());
}

fn parse_and_collect(
    root_dir: &Path,
    rel: &str,
    target_kind: &str,
    mod_segs: Vec<String>,
    out: &mut Vec<(String, String, Vec<String>, String, syn::File)>,
    report: &mut WorkspaceAstReport,
) {
    let abs = root_dir.join(rel);
    match fs::read_to_string(&abs) {
        Ok(src) => match syn::parse_file(&src) {
            Ok(ast) => out.push((rel.to_string(), target_kind.to_string(), mod_segs, src, ast)),
            Err(err) => report.parse_errors.push(format!("{rel}: syn parse failed: {err}")),
        },
        Err(err) => report.parse_errors.push(format!("{rel}: read failed: {err}")),
    }
}

fn walk_prod_rust_files(
    src_dir: &Path,
    root_dir: &Path,
    parse_errors: &mut Vec<String>,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![src_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let dir_label = dir
            .strip_prefix(root_dir)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| dir.display().to_string());
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(err) => {
                parse_errors.push(format!("{dir_label}: read_dir failed: {err}"));
                continue;
            }
        };
        let mut children: Vec<PathBuf> = Vec::new();
        for entry in entries {
            match entry {
                Ok(e) => children.push(e.path()),
                Err(err) => parse_errors.push(format!("{dir_label}: dir entry failed: {err}")),
            }
        }
        children.sort();
        for p in children {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if p.is_dir() {
                if name != "tests" && name != "target" {
                    stack.push(p);
                }
            } else if name.ends_with(".rs") && !is_excluded_test_filename(name) {
                match p.strip_prefix(root_dir) {
                    Ok(rel) => out.push(rel.to_string_lossy().replace('\\', "/")),
                    Err(err) => parse_errors.push(format!("{}: strip_prefix failed: {err}", p.display())),
                }
            }
        }
    }
    out.sort();
    out
}

fn derive_mod_segments(src_rel: &str, file_rel: &str) -> Vec<String> {
    let prefix = format!("{}/", src_rel.trim_end_matches('/'));
    let sub = file_rel.strip_prefix(&prefix).unwrap_or(file_rel);
    let trimmed = sub.strip_suffix(".rs").unwrap_or(sub);
    if trimmed == "lib" || trimmed == "main" {
        return Vec::new();
    }
    let mut segs: Vec<String> = trimmed.split('/').map(|s| s.to_string()).collect();
    if segs.last().map(|s| s.as_str()) == Some("mod") {
        segs.pop();
    }
    segs
}

pub fn run_cli_args(args: &[String]) -> Result<String, String> {
    let cmd = args.first().map(String::as_str).unwrap_or("");
    if cmd == "index" {
        let mut root_dir: Option<PathBuf> = None;
        let mut inv_path: Option<PathBuf> = None;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--root" if i + 1 < args.len() => { root_dir = Some(PathBuf::from(&args[i + 1])); i += 2; }
                "--inventory" if i + 1 < args.len() => { inv_path = Some(PathBuf::from(&args[i + 1])); i += 2; }
                other => return Err(format!("unknown argument: {other}")),
            }
        }
        let Some(root) = root_dir else { return Err("missing --root <dir>".to_string()); };
        let Some(inv_file) = inv_path else { return Err("missing --inventory <json>".to_string()); };
        let raw = match fs::read_to_string(&inv_file) {
            Ok(v) => v,
            Err(e) => return Err(format!("read inventory: {e}")),
        };
        let inv: WorkspaceInventoryInput = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => return Err(format!("parse inventory: {e}")),
        };
        let report = analyze_workspace(&root, &inv);
        return Ok(serde_json::to_string_pretty(&report).expect("serialize WorkspaceAstReport"));
    }
    if cmd == "check-snippet" && args.len() >= 3 {
        let file_label = &args[1];
        let src_path = PathBuf::from(&args[2]);
        let src = match fs::read_to_string(&src_path) {
            Ok(v) => v,
            Err(e) => return Err(format!("read snippet: {e}")),
        };
        let ast = match syn::parse_file(&src) {
            Ok(v) => v,
            Err(e) => return Err(format!("parse snippet: {e}")),
        };
        let idx = index_parsed_file("snippet", "src", file_label, &[], &src, &ast);
        let mut out = BTreeMap::new();
        out.insert("lint_escapes", serde_json::to_value(&idx.escapes).expect("serialize escapes"));
        out.insert("items", serde_json::to_value(&idx.items).expect("serialize items"));
        out.insert("includes", serde_json::to_value(&idx.includes).expect("serialize includes"));
        out.insert("prod_test_file_refs", serde_json::to_value(&idx.prod_test_refs).expect("serialize prod_test_refs"));
        out.insert("governed_variants", serde_json::to_value(variant_guard::declared_governed_variants()).expect("serialize governed_variants"));
        out.insert("all_op_payload_variants", serde_json::to_value(extract_op_payload_variants(&ast)).expect("serialize all_op_payload_variants"));
        out.insert("variant_constructions", serde_json::to_value(&idx.variant_constructions).expect("serialize variant_constructions"));
        out.insert("unchecked_commit_calls", serde_json::to_value(&idx.unchecked_commit_calls).expect("serialize unchecked_commit_calls"));
        out.insert("raw_covered_frontier_sites", serde_json::to_value(&idx.raw_covered_frontier_sites).expect("serialize raw_covered_frontier_sites"));
        out.insert("raw_fs_rename_sites", serde_json::to_value(&idx.raw_fs_rename_sites).expect("serialize raw_fs_rename_sites"));
        return Ok(serde_json::to_string_pretty(&out).expect("serialize check-snippet"));
    }
    let label = if cmd.is_empty() { "<none>" } else { cmd };
    Err(format!("Usage: chaosfold-arch-check index --root <dir> --inventory <json> (got '{label}')"))
}
