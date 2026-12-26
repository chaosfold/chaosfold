use super::is_safe_manifest_rel_path;
use anyhow::{bail, Context, Result};
use kernel_core::atomic_fs::atomic_write_bytes;
use kernel_core::vault::{
    VaultExportManifest, VAULT_MANIFEST_FILENAME, VAULT_MANIFEST_FORMAT_VERSION,
};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};

pub(super) struct PlannedFile {
    pub(super) content: String,
    pub(super) executable: bool,
}

#[derive(Default)]
pub(super) struct ExportPlan {
    pub(super) files: BTreeMap<String, PlannedFile>,
    lower_paths: HashMap<String, String>,
}

impl ExportPlan {
    pub(super) fn contains_path_ci(&self, rel: &str) -> bool {
        self.files.contains_key(rel) || self.lower_paths.contains_key(&rel.to_ascii_lowercase())
    }

    pub(super) fn allocate_unique_rel(
        &self,
        prefix: &str,
        safe_stem: &str,
        ext: &str,
        identity: &str,
    ) -> String {
        let base = format!("{}{}{}", prefix, safe_stem, ext);
        if !self.contains_path_ci(&base) {
            return base;
        }
        let h = blake3::hash(identity.as_bytes()).to_hex();
        let hashed = format!("{}{}-{}{}", prefix, safe_stem, &h[..8], ext);
        if !self.contains_path_ci(&hashed) {
            return hashed;
        }
        let mut idx = 2usize;
        loop {
            let candidate = format!("{}{}-{}-{}{}", prefix, safe_stem, &h[..8], idx, ext);
            if !self.contains_path_ci(&candidate) {
                return candidate;
            }
            idx += 1;
        }
    }

    pub(super) fn stage_file(
        &mut self,
        rel_posix: String,
        content: String,
        executable: bool,
    ) -> Result<()> {
        if !is_safe_manifest_rel_path(&rel_posix) {
            bail!("unsafe vault export path '{}'", rel_posix);
        }
        let lower = rel_posix.to_ascii_lowercase();
        if let Some(prev) = self.lower_paths.get(&lower) {
            bail!(
                "vault export path collision between '{}' and '{}'",
                prev,
                rel_posix
            );
        }
        self.lower_paths.insert(lower, rel_posix.clone());
        self.files
            .insert(rel_posix, PlannedFile { content, executable });
        Ok(())
    }
}

fn ensure_not_symlink(path: &Path, label: &str) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!("refusing vault export: {} '{}' is a symlink", label, path.display());
            }
            Ok(Some(meta))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).context("inspect vault export path"),
    }
}

fn check_rel_path_components_no_symlinks(
    out_dir: &Path,
    rel_posix: &str,
) -> Result<Option<fs::Metadata>> {
    let mut cur = PathBuf::from(out_dir);
    let components: Vec<_> = Path::new(rel_posix).components().collect();
    let mut last_meta = None;
    for (idx, comp) in components.iter().enumerate() {
        let Component::Normal(seg) = comp else {
            bail!("unsafe vault export path '{}'", rel_posix);
        };
        cur.push(seg);
        let is_last = idx + 1 == components.len();
        let meta =
            ensure_not_symlink(&cur, if is_last { "target file" } else { "parent directory" })?;
        if is_last {
            last_meta = meta;
        } else if let Some(m) = meta {
            if !m.is_dir() {
                bail!(
                    "refusing vault export: parent '{}' for '{}' is not a directory",
                    cur.display(),
                    rel_posix
                );
            }
        }
    }
    Ok(last_meta)
}

fn ensure_valid_output_dir(out_dir: &Path) -> Result<()> {
    if let Some(meta) = ensure_not_symlink(out_dir, "output directory")? {
        if !meta.is_dir() {
            bail!(
                "refusing vault export: output path '{}' is not a directory",
                out_dir.display()
            );
        }
    }
    Ok(())
}

pub(super) fn load_verified_existing_manifest(
    out_dir: &Path,
    expected_space: &str,
) -> Result<Option<VaultExportManifest>> {
    ensure_valid_output_dir(out_dir)?;
    let manifest_path = out_dir.join(VAULT_MANIFEST_FILENAME);
    let Some(meta) = ensure_not_symlink(&manifest_path, "manifest")? else {
        return Ok(None);
    };
    if !meta.is_file() {
        bail!(
            "refusing vault export: manifest path '{}' is not a regular file",
            manifest_path.display()
        );
    }
    let raw = fs::read_to_string(&manifest_path).context("read existing vault manifest")?;
    let man: VaultExportManifest = serde_json::from_str(&raw).map_err(|e| {
        anyhow::anyhow!(
            "refusing vault export: existing manifest '{}' is corrupt ({}); refusing to overwrite or clean target directory",
            manifest_path.display(),
            e
        )
    })?;
    if man.format_version == 0 || man.format_version > VAULT_MANIFEST_FORMAT_VERSION {
        bail!(
            "refusing vault export: unsupported manifest format_version {} in '{}'",
            man.format_version,
            manifest_path.display()
        );
    }
    if man.space != expected_space {
        bail!(
            "refusing vault export: target directory belongs to space '{}', cannot export space '{}' into it",
            man.space,
            expected_space
        );
    }
    Ok(Some(man))
}

fn check_existing_file_overwrite_allowed(
    out_dir: &Path,
    rel_posix: &str,
    prev: Option<&VaultExportManifest>,
) -> Result<()> {
    let Some(meta) = check_rel_path_components_no_symlinks(out_dir, rel_posix)? else {
        return Ok(());
    };
    if !meta.is_file() {
        bail!(
            "refusing vault export: target path '{}' already exists and is not a regular file",
            rel_posix
        );
    }
    let Some(man) = prev else {
        bail!(
            "refusing vault export: unmanaged existing file '{}' would be overwritten (export into a fresh directory or move existing file)",
            rel_posix
        );
    };
    let Some(expected_digest) = man.file_digests.get(rel_posix) else {
        bail!(
            "refusing vault export: existing file '{}' has no trusted digest in manifest (legacy v1 or unmanaged file); refusing to overwrite",
            rel_posix
        );
    };
    let existing_bytes =
        fs::read(out_dir.join(rel_posix)).context("read existing vault target file")?;
    let actual_digest = blake3::hash(&existing_bytes).to_hex().to_string();
    if actual_digest != *expected_digest {
        bail!(
            "refusing vault export: managed file '{}' was modified externally since last export; preserving user edits",
            rel_posix
        );
    }
    Ok(())
}

pub(super) fn preflight_validate_plan(
    out_dir: &Path,
    plan: &ExportPlan,
    prev: Option<&VaultExportManifest>,
) -> Result<()> {
    ensure_valid_output_dir(out_dir)?;
    for rel_posix in plan.files.keys() {
        check_existing_file_overwrite_allowed(out_dir, rel_posix, prev)?;
    }
    Ok(())
}

pub(super) fn publish_plan_files(
    out_dir: &Path,
    plan: &ExportPlan,
) -> Result<BTreeMap<String, String>> {
    fs::create_dir_all(out_dir)?;
    let mut digests = BTreeMap::new();
    for (rel_posix, planned) in &plan.files {
        let _ = check_rel_path_components_no_symlinks(out_dir, rel_posix)?;
        let full = out_dir.join(rel_posix);
        let bytes = planned.content.as_bytes();
        atomic_write_bytes(&full, bytes).context("atomically publish vault file")?;
        #[cfg(unix)]
        if planned.executable {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&full, fs::Permissions::from_mode(0o755));
        }
        digests.insert(rel_posix.clone(), blake3::hash(bytes).to_hex().to_string());
    }
    Ok(digests)
}

fn is_unmodified_managed_file(out_dir: &Path, rel: &str, expected_digest: &str) -> bool {
    if !is_safe_manifest_rel_path(rel) {
        return false;
    }
    let Ok(Some(meta)) = check_rel_path_components_no_symlinks(out_dir, rel) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let Ok(bytes) = fs::read(out_dir.join(rel)) else {
        return false;
    };
    blake3::hash(&bytes).to_hex().as_str() == expected_digest
}

pub(super) fn prune_stale_vault_files_verified(
    out_dir: &Path,
    prev: Option<&VaultExportManifest>,
    written_digests: &BTreeMap<String, String>,
) -> usize {
    let Some(man) = prev.filter(|m| m.format_version >= VAULT_MANIFEST_FORMAT_VERSION) else {
        return 0;
    };
    let mut removed = 0usize;
    for old_rel in &man.files {
        if written_digests.contains_key(old_rel) {
            continue;
        }
        let Some(expected_digest) = man.file_digests.get(old_rel) else {
            continue;
        };
        if is_unmodified_managed_file(out_dir, old_rel, expected_digest)
            && fs::remove_file(out_dir.join(old_rel)).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

pub(super) fn carry_forward_unmodified_managed_digests(
    out_dir: &Path,
    prev: Option<&VaultExportManifest>,
    written_digests: &mut BTreeMap<String, String>,
) {
    let Some(man) = prev.filter(|m| m.format_version >= VAULT_MANIFEST_FORMAT_VERSION) else {
        return;
    };
    for old_rel in &man.files {
        if written_digests.contains_key(old_rel) {
            continue;
        }
        if let Some(expected_digest) = man.file_digests.get(old_rel) {
            if is_unmodified_managed_file(out_dir, old_rel, expected_digest) {
                written_digests.insert(old_rel.clone(), expected_digest.clone());
            }
        }
    }
}

pub(super) fn write_manifest_atomic(
    manifest_path: &Path,
    manifest: &VaultExportManifest,
) -> Result<()> {
    let json = serde_json::to_string_pretty(manifest)?;
    atomic_write_bytes(manifest_path, json.as_bytes()).context("atomically publish vault manifest")
}
