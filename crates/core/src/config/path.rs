use crate::error::CoreError;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Component, Path, PathBuf};

/// Validated semantic wrapper for path-valued fields in `config.toml`.
///
/// Wire-compatible with plain TOML/JSON strings (`#[serde(transparent)]`), while deliberately
/// omitting `AsRef<Path>` and `Deref<Target = str>` so callers cannot pass raw unexpanded
/// `~/` strings directly into `Path::new`, `PathBuf::from`, or `std::fs` APIs.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ConfigPath(String);

impl ConfigPath {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn as_raw(&self) -> &str {
        &self.0
    }

    pub fn trimmed(&self) -> &str {
        self.0.trim()
    }

    pub fn is_empty(&self) -> bool {
        self.trimmed().is_empty()
    }

    pub fn starts_with_tilde(&self) -> bool {
        is_tilde_prefixed(self.trimmed())
    }

    pub fn into_raw(self) -> String {
        self.0
    }

    /// Expand a leading `~`, `~/`, or `~\` using the current process `HOME` (lossy fallback when
    /// `HOME` is unset; prefer `try_expand_tilde` on fail-closed filesystem paths).
    pub fn expand_tilde(&self) -> PathBuf {
        let home = std::env::var("HOME").ok();
        self.expand_tilde_with_home(home.as_deref())
    }

    pub fn expand_tilde_with_home(&self, home: Option<&str>) -> PathBuf {
        expand_tilde_str_with_home(&self.0, home)
    }

    /// Expand a leading `~`, `~/`, or `~\` using the current process `HOME`, failing closed if a
    /// tilde prefix cannot be expanded to an absolute path.
    pub fn try_expand_tilde(&self) -> Result<PathBuf, CoreError> {
        let home = std::env::var("HOME").ok();
        self.try_expand_tilde_with_home(home.as_deref())
    }

    pub fn try_expand_tilde_with_home(&self, home: Option<&str>) -> Result<PathBuf, CoreError> {
        try_expand_tilde_str_with_home(&self.0, home)
    }

    /// Expand leading `~` (failing closed if `HOME` is missing/relative) and anchor relative paths
    /// beneath `base_dir`.
    pub fn try_resolve_against(&self, base_dir: &Path) -> Result<PathBuf, CoreError> {
        let home = std::env::var("HOME").ok();
        self.try_resolve_against_with_home(base_dir, home.as_deref())
    }

    pub fn try_resolve_against_with_home(
        &self,
        base_dir: &Path,
        home: Option<&str>,
    ) -> Result<PathBuf, CoreError> {
        let expanded = self.try_expand_tilde_with_home(home)?;
        if expanded.is_absolute() {
            Ok(expanded)
        } else {
            Ok(base_dir.join(expanded))
        }
    }

    /// Normalize an object-storage key prefix (`""` or `"prefix/"`).
    pub fn to_object_prefix(&self) -> String {
        let trimmed = normalize_object_stem(&self.0);
        if trimmed.is_empty() {
            String::new()
        } else {
            format!("{trimmed}/")
        }
    }

    /// Canonicalize a local `fs` root path by expanding leading `~` (fail-closed when `HOME` is
    /// unavailable), lexically normalizing `.` / duplicate separators, and stripping trailing `/`
    /// while preserving `/`.
    pub fn try_to_fs_root_canonical(&self) -> Result<String, CoreError> {
        let home = std::env::var("HOME").ok();
        self.try_to_fs_root_canonical_with_home(home.as_deref())
    }

    pub fn try_to_fs_root_canonical_with_home(
        &self,
        home: Option<&str>,
    ) -> Result<String, CoreError> {
        if self.is_empty() {
            return Ok(String::new());
        }
        let expanded = normalize_lexical_fs_path(&self.try_expand_tilde_with_home(home)?);
        Ok(strip_trailing_slash_preserving_root(&expanded.to_string_lossy()))
    }

    /// Lossy `fs` root canonicalization strictly for non-mutating status/diagnostic display.
    pub fn to_fs_root_canonical_display(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        let expanded = normalize_lexical_fs_path(&self.expand_tilde());
        strip_trailing_slash_preserving_root(&expanded.to_string_lossy())
    }
}

impl From<String> for ConfigPath {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for ConfigPath {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

impl From<std::borrow::Cow<'_, str>> for ConfigPath {
    fn from(value: std::borrow::Cow<'_, str>) -> Self {
        Self(value.into_owned())
    }
}

impl fmt::Display for ConfigPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl PartialEq<&str> for ConfigPath {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl PartialEq<str> for ConfigPath {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<String> for ConfigPath {
    fn eq(&self, other: &String) -> bool {
        self.0 == *other
    }
}

pub(crate) fn is_tilde_prefixed(trimmed: &str) -> bool {
    trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\")
}

/// Single semantic authority for stripping leading/trailing slashes and whitespace around object
/// storage root prefixes so `combine_mount_roots`, `ConfigPath::to_object_prefix`, and remote key
/// prefix construction always produce identical spellings.
pub(crate) fn normalize_object_stem(raw: &str) -> &str {
    raw.trim_matches(|c: char| c == '/' || c.is_whitespace())
}

/// Lexically normalize `.` (`CurDir`) and duplicate separators in a filesystem path without
/// touching disk or resolving `..` (which is validated separately).
fn normalize_lexical_fs_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

pub(crate) fn strip_trailing_slash_preserving_root(raw: &str) -> String {
    let stripped = raw.trim_end_matches('/');
    if stripped.is_empty() && raw.starts_with('/') {
        "/".to_string()
    } else {
        stripped.to_string()
    }
}

/// Single semantic authority for tilde expansion across `ConfigPath`, `space`, `remote`, and `sync`.
pub fn expand_tilde_str_with_home(raw: &str, home: Option<&str>) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(h) = home.filter(|s| !s.is_empty()) {
        if trimmed == "~" {
            return PathBuf::from(h);
        }
        if let Some(rest) = trimmed
            .strip_prefix("~/")
            .or_else(|| trimmed.strip_prefix("~\\"))
        {
            let rel = rest.trim_start_matches(['/', '\\']);
            return if rel.is_empty() {
                PathBuf::from(h)
            } else {
                PathBuf::from(h).join(rel)
            };
        }
    }
    PathBuf::from(trimmed)
}

/// Fail-closed tilde expansion: rejects leading `~`, `~/`, or `~\` when `home` is missing,
/// empty, or relative so callers never silently create a literal `./~` directory or escape `$HOME`.
pub fn try_expand_tilde_str_with_home(raw: &str, home: Option<&str>) -> Result<PathBuf, CoreError> {
    let trimmed = raw.trim();
    if is_tilde_prefixed(trimmed) {
        let valid_home = home
            .filter(|s| !s.is_empty())
            .filter(|h| Path::new(h).is_absolute());
        if valid_home.is_none() {
            return Err(CoreError::Validation(format!(
                "cannot expand leading '~' in path '{}' because HOME is not set to an absolute path",
                trimmed
            )));
        }
    }
    let expanded = expand_tilde_str_with_home(trimmed, home);
    Ok(expanded)
}

/// Single semantic authority combining a named `[mounts.<name>].root` base with a consumer's
/// `sub_root` (`[sync.opendal].root` or `[data_plane].root`) for both `fs` and `s3`/`r2`.
pub fn combine_mount_roots(
    provider: &str,
    mount_root: &ConfigPath,
    sub_root: &ConfigPath,
) -> Result<String, CoreError> {
    let home = std::env::var("HOME").ok();
    combine_mount_roots_with_home(provider, mount_root, sub_root, home.as_deref())
}

pub fn combine_mount_roots_with_home(
    provider: &str,
    mount_root: &ConfigPath,
    sub_root: &ConfigPath,
    home: Option<&str>,
) -> Result<String, CoreError> {
    if provider.eq_ignore_ascii_case("fs") {
        if mount_root.is_empty() && sub_root.is_empty() {
            return Ok(String::new());
        }
        if sub_root.is_empty() {
            let base = mount_root.try_expand_tilde_with_home(home)?;
            if !base.is_absolute() {
                return Err(CoreError::Validation(format!(
                    "fs mount root '{}' must be an absolute path (or start with '~/')",
                    mount_root.trimmed()
                )));
            }
            let norm = normalize_lexical_fs_path(&base);
            return Ok(strip_trailing_slash_preserving_root(&norm.to_string_lossy()));
        }
        if mount_root.is_empty() || sub_root.starts_with_tilde() {
            return sub_root.try_to_fs_root_canonical_with_home(home);
        }
        let sub_path = Path::new(sub_root.trimmed());
        if sub_path.is_absolute() {
            return sub_root.try_to_fs_root_canonical_with_home(home);
        }
        if sub_path
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(CoreError::Validation(format!(
                "relative fs mount sub-root '{}' must not contain '..'",
                sub_root.trimmed()
            )));
        }
        let base = mount_root.try_expand_tilde_with_home(home)?;
        if !base.is_absolute() {
            return Err(CoreError::Validation(format!(
                "fs mount root '{}' must be an absolute path (or start with '~/')",
                mount_root.trimmed()
            )));
        }
        let joined = normalize_lexical_fs_path(&base.join(sub_path));
        return Ok(strip_trailing_slash_preserving_root(
            &joined.to_string_lossy(),
        ));
    }

    let m = normalize_object_stem(&mount_root.0);
    let s = normalize_object_stem(&sub_root.0);
    Ok(match (m.is_empty(), s.is_empty()) {
        (true, true) => String::new(),
        (false, true) => m.to_string(),
        (true, false) => s.to_string(),
        (false, false) => format!("{m}/{s}"),
    })
}

/// Non-failing root combination strictly for display/status formatting (`SyncConfig::display_target*`).
pub fn combine_mount_roots_display(
    provider: &str,
    mount_root: &ConfigPath,
    sub_root: &ConfigPath,
) -> String {
    let home = std::env::var("HOME").ok();
    if let Ok(combined) =
        combine_mount_roots_with_home(provider, mount_root, sub_root, home.as_deref())
    {
        return combined;
    }
    if provider.eq_ignore_ascii_case("fs") {
        if sub_root.is_empty() {
            return strip_trailing_slash_preserving_root(mount_root.trimmed());
        }
        if mount_root.is_empty()
            || sub_root.starts_with_tilde()
            || Path::new(sub_root.trimmed()).is_absolute()
        {
            return strip_trailing_slash_preserving_root(sub_root.trimmed());
        }
        let base = mount_root.trimmed().trim_end_matches('/');
        let sub = sub_root.trimmed().trim_matches('/');
        return format!("{base}/{sub}");
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_path_tilde_and_resolve_fail_closed() {
        let tilde = ConfigPath::from("~/demo-lab/sync.key");
        assert!(tilde.starts_with_tilde());
        assert_eq!(tilde, "~/demo-lab/sync.key");
        assert_eq!(tilde, "~/demo-lab/sync.key".to_string());
        assert_eq!(tilde.as_raw(), "~/demo-lab/sync.key");
        assert_eq!(tilde.to_string(), "~/demo-lab/sync.key");
        assert_eq!(
            tilde.try_expand_tilde_with_home(Some("/Users/demo")).unwrap(),
            PathBuf::from("/Users/demo/demo-lab/sync.key")
        );
        assert!(tilde.try_expand_tilde_with_home(None).is_err());
        assert!(tilde.try_expand_tilde_with_home(Some("")).is_err());
        assert!(tilde.try_expand_tilde_with_home(Some("relative-home")).is_err());

        // Double-slash / mixed-slash tilde paths stay inside HOME and never bypass relative HOME
        let double_tilde = ConfigPath::from("~//demo-lab/sync.key");
        assert_eq!(
            double_tilde
                .try_expand_tilde_with_home(Some("/Users/demo"))
                .unwrap(),
            PathBuf::from("/Users/demo/demo-lab/sync.key")
        );
        assert!(double_tilde
            .try_expand_tilde_with_home(Some("relative-home"))
            .is_err());
        let slash_only_tilde = ConfigPath::from("~///");
        assert_eq!(
            slash_only_tilde
                .try_expand_tilde_with_home(Some("/Users/demo"))
                .unwrap(),
            PathBuf::from("/Users/demo")
        );
        let mixed_tilde = ConfigPath::from("~\\/etc/passwd");
        assert_eq!(
            mixed_tilde
                .try_expand_tilde_with_home(Some("/Users/demo"))
                .unwrap(),
            PathBuf::from("/Users/demo/etc/passwd")
        );
        assert!(mixed_tilde
            .try_expand_tilde_with_home(Some("relative-home"))
            .is_err());

        let win_tilde = ConfigPath::from("~\\demo-lab\\sync.key");
        assert!(win_tilde.starts_with_tilde());
        assert_eq!(
            win_tilde
                .try_expand_tilde_with_home(Some("/Users/demo"))
                .unwrap(),
            PathBuf::from("/Users/demo/demo-lab\\sync.key")
        );

        let bare_tilde = ConfigPath::from("~");
        assert_eq!(
            bare_tilde
                .try_expand_tilde_with_home(Some("/Users/demo"))
                .unwrap(),
            PathBuf::from("/Users/demo")
        );

        let rel = ConfigPath::from("spaces/team-alpha");
        assert!(!rel.starts_with_tilde());
        assert_eq!(
            rel.try_resolve_against_with_home(Path::new("/var/cf"), None)
                .unwrap(),
            PathBuf::from("/var/cf/spaces/team-alpha")
        );
        let abs = ConfigPath::from("/opt/cf/sync.key");
        assert_eq!(
            abs.try_resolve_against_with_home(Path::new("/var/cf"), None)
                .unwrap(),
            PathBuf::from("/opt/cf/sync.key")
        );
        assert_eq!(ConfigPath::from(" /team-alpha/cp/ ").to_object_prefix(), "team-alpha/cp/");
        assert_eq!(ConfigPath::from("archive /").to_object_prefix(), "archive/");
        assert_eq!(ConfigPath::from(" / ").to_object_prefix(), "");
        assert_eq!(
            ConfigPath::from("/").try_to_fs_root_canonical_with_home(None).unwrap(),
            "/"
        );
        assert_eq!(
            ConfigPath::from("~/dp/./sub/.").try_to_fs_root_canonical_with_home(Some("/Users/demo")).unwrap(),
            "/Users/demo/dp/sub"
        );
        assert_eq!(
            ConfigPath::from(".").try_to_fs_root_canonical_with_home(None).unwrap(),
            "."
        );
        assert_eq!(
            ConfigPath::from("~/dp/").try_to_fs_root_canonical_with_home(Some("/Users/demo")).unwrap(),
            "/Users/demo/dp"
        );
        assert_eq!(
            ConfigPath::new("  ").try_to_fs_root_canonical_with_home(None).unwrap(),
            ""
        );
        assert_eq!(ConfigPath::from("abc").into_raw(), "abc");
    }

    #[test]
    fn combine_mount_roots_handles_fs_and_object_prefixes() {
        let m_fs = ConfigPath::from("~/Dropbox/cf/");
        let sub_rel = ConfigPath::from("control-plane/");
        assert_eq!(
            combine_mount_roots_with_home("fs", &m_fs, &sub_rel, Some("/Users/demo")).unwrap(),
            "/Users/demo/Dropbox/cf/control-plane"
        );
        assert_eq!(
            combine_mount_roots_with_home("fs", &m_fs, &ConfigPath::default(), Some("/Users/demo"))
                .unwrap(),
            "/Users/demo/Dropbox/cf"
        );
        assert_eq!(
            combine_mount_roots_with_home(
                "fs",
                &m_fs,
                &ConfigPath::from("/Volumes/DemoDrive/cp/"),
                Some("/Users/demo")
            )
            .unwrap(),
            "/Volumes/DemoDrive/cp"
        );
        assert!(
            combine_mount_roots_with_home(
                "fs",
                &m_fs,
                &ConfigPath::from("../escape"),
                Some("/Users/demo")
            )
            .is_err()
        );
        assert!(combine_mount_roots_with_home("fs", &m_fs, &sub_rel, None).is_err());
        // CurDir segments (./dp, dp/.) normalize lexically for fs destination parity
        assert_eq!(
            combine_mount_roots_with_home(
                "fs",
                &m_fs,
                &ConfigPath::from("./dp/."),
                Some("/Users/demo")
            )
            .unwrap(),
            "/Users/demo/Dropbox/cf/dp"
        );
        // Relative fs mount root is rejected (would depend on process CWD across CLI/daemon)
        assert!(combine_mount_roots_with_home(
            "fs",
            &ConfigPath::from("relative-backups"),
            &ConfigPath::from("cp"),
            Some("/Users/demo")
        )
        .is_err());
        assert!(combine_mount_roots_with_home(
            "fs",
            &ConfigPath::from("relative-backups"),
            &ConfigPath::default(),
            Some("/Users/demo")
        )
        .is_err());

        assert_eq!(
            combine_mount_roots_with_home(
                "r2",
                &ConfigPath::from("/chaosfold/"),
                &ConfigPath::from("/control-plane/"),
                None
            )
            .unwrap(),
            "chaosfold/control-plane"
        );
        assert_eq!(
            combine_mount_roots_with_home(
                "s3",
                &ConfigPath::default(),
                &ConfigPath::from("archive /"),
                None
            )
            .unwrap(),
            "archive"
        );
        assert_eq!(
            combine_mount_roots_with_home(
                "s3",
                &ConfigPath::from("chaosfold/"),
                &ConfigPath::default(),
                None
            )
            .unwrap(),
            "chaosfold"
        );
        assert_eq!(
            combine_mount_roots_with_home(
                "s3",
                &ConfigPath::default(),
                &ConfigPath::from("control-plane"),
                None
            )
            .unwrap(),
            "control-plane"
        );
    }
}
