mod plan;
mod render;
mod vault;

pub use render::render_memory_markdown;
pub use vault::export_vault;

use kernel_core::vault::safe_vault_filename;
use std::path::{Component, Path};

#[derive(Debug, Clone)]
pub(super) struct ExportedSkillMeta {
    pub(super) uri: String,
    pub(super) title: String,
    pub(super) description: String,
    pub(super) version: String,
    pub(super) file_count: usize,
    pub(super) entry_rel: String,
}

pub(super) fn is_safe_manifest_rel_path(rel: &str) -> bool {
    let p = Path::new(rel);
    if p.is_absolute()
        || rel.is_empty()
        || rel.contains('\0')
        || rel.contains('\\')
        || rel.starts_with(".obsidian")
    {
        return false;
    }
    p.components().all(|c| matches!(c, Component::Normal(_)))
}

pub(super) fn safe_export_segment(raw: &str, fallback: &str) -> String {
    let cleaned: String = safe_vault_filename(raw)
        .replace('\0', "_")
        .trim()
        .to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        fallback.to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::plan::{preflight_validate_plan, publish_plan_files, ExportPlan};
    use super::*;

    #[test]
    fn vault_export_guards_reject_traversal_and_disambiguate_collisions() {
        let dir = tempfile::tempdir().unwrap();
        let mut plan = ExportPlan::default();
        assert!(plan.stage_file("../escape.md".into(), "x".into(), false).is_err());
        assert!(plan.stage_file("/abs/escape.md".into(), "x".into(), false).is_err());
        assert!(plan.stage_file("a\\b.md".into(), "x".into(), false).is_err());
        let first = plan.allocate_unique_rel("notes/", "demo", ".md", "id_1");
        plan.stage_file(first, "one".into(), false).unwrap();
        let second = plan.allocate_unique_rel("notes/", "demo", ".md", "id_1");
        plan.stage_file(second, "two".into(), false).unwrap();
        let third = plan.allocate_unique_rel("notes/", "demo", ".md", "id_1");
        assert!(third.ends_with("-2.md"));
        assert!(plan.stage_file("ok/run.sh".into(), "#!/bin/sh\n".into(), true).is_ok());
        assert!(plan.stage_file("OK/RUN.SH".into(), "dup".into(), false).is_err());
        preflight_validate_plan(dir.path(), &plan, None).unwrap();
        let digests = publish_plan_files(dir.path(), &plan).unwrap();
        assert!(digests.contains_key("ok/run.sh"));
        assert_eq!(safe_export_segment("..", "ws_fb"), "ws_fb");
        assert_eq!(safe_export_segment(".", "ws_fb"), "ws_fb");
        assert_eq!(safe_export_segment("  ", "ws_fb"), "ws_fb");
        assert_eq!(safe_export_segment("../evil/ref.md", "ref_fb"), ".._evil_ref.md");
    }
}
