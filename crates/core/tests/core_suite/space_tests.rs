use crate::{restore_env, ENV_LOCK};
use kernel_core::branding::{DEFAULT_SPACE_ID, ENV_SPACE};
use kernel_core::config::{Config, SpaceConfig};
use kernel_core::models::new_ulid;
use kernel_core::space::*;
use std::path::{Path, PathBuf};
use std::process::Command;

struct TestDir(PathBuf);
impl TestDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("cf-sp-{}-{}", tag, new_ulid()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn validates_space_ids_and_tilde_expansion() {
    assert!(validate_space_id("corp").is_ok());
    assert!(validate_space_id("team_a-1").is_ok());
    assert!(validate_space_id("0-analytics").is_ok());

    assert!(validate_space_id("").is_err());
    assert!(validate_space_id(&"a".repeat(33)).is_err());
    assert!(validate_space_id("default").is_err());
    assert!(validate_space_id("-bad").is_err());
    assert!(validate_space_id("BadCase").is_err());
    assert!(validate_space_id("bad/slash").is_err());

    assert_eq!(expand_tilde_with_home("~", Some("/Users/dev")), PathBuf::from("/Users/dev"));
    assert_eq!(
        expand_tilde_with_home("~/work/corp", Some("/Users/dev")),
        PathBuf::from("/Users/dev/work/corp")
    );
    assert_eq!(
        expand_tilde_with_home("/abs/dir", Some("/Users/dev")),
        PathBuf::from("/abs/dir")
    );
    assert_eq!(expand_tilde_with_home("~/work", None), PathBuf::from("~/work"));

    let _ = expand_tilde("~/x");
    assert_eq!(
        normalize_path_comparable(Path::new("./nonexistent/a/b/../c")),
        PathBuf::from("nonexistent/a/c")
    );
}

#[test]
fn normalizes_git_remote_prefixes_and_enforces_segment_boundaries() {
    assert_eq!(normalize_remote_prefix("git.example.com").as_deref(), Some("git.example.com"));
    assert_eq!(
        normalize_remote_prefix("https://git.example.com").as_deref(),
        Some("git.example.com")
    );
    assert_eq!(
        normalize_remote_prefix("https://git.example.com/Platform-Eng/*").as_deref(),
        Some("git.example.com/platform-eng")
    );
    assert_eq!(
        normalize_remote_prefix("ssh://git@git.example.com:2222/Platform-Eng/sub/**").as_deref(),
        Some("git.example.com/platform-eng/sub")
    );
    assert_eq!(
        normalize_remote_prefix("git@git.example.com:Platform-Eng/Repo.git").as_deref(),
        Some("git.example.com/platform-eng/repo")
    );
    assert_eq!(
        normalize_remote_prefix("project:github.com/Example-Org/DemoApp").as_deref(),
        Some("github.com/example-org/demoapp")
    );
    assert_eq!(
        normalize_remote_prefix("git.example.com/*").as_deref(),
        Some("git.example.com")
    );
    assert_eq!(
        normalize_remote_prefix("git.example.com/org:colon/repo").as_deref(),
        Some("git.example.com/org:colon/repo")
    );
    assert_eq!(normalize_remote_prefix(""), None);
    assert_eq!(normalize_remote_prefix("/local/only"), None);
    assert_eq!(normalize_remote_prefix("https://bad host/a"), None);
    assert_eq!(normalize_remote_prefix(":empty-host"), None);

    assert!(remote_matches_prefix("git.example.com/ai/svc", "git.example.com"));
    assert!(remote_matches_prefix("git.example.com/ai/svc", "git.example.com/ai"));
    assert!(remote_matches_prefix("git.example.com/ai", "git.example.com/ai"));
    assert!(!remote_matches_prefix("git.example.com.untrusted.example.invalid/ai", "git.example.com"));
    assert!(!remote_matches_prefix("git.example.com/ai-ops/svc", "git.example.com/ai"));

    assert_eq!(
        normalize_path_pattern("~/work/corp/**", Some("/Users/u")),
        Some(PathBuf::from("/Users/u/work/corp"))
    );
    assert_eq!(
        normalize_path_pattern("/opt/repos/*/", Some("/Users/u")),
        Some(PathBuf::from("/opt/repos"))
    );
    assert_eq!(normalize_path_pattern("/", Some("/Users/u")), Some(PathBuf::from("/")));
    assert_eq!(normalize_path_pattern("   ", Some("/Users/u")), None);
    assert_eq!(normalize_path_pattern("/**", Some("/Users/u")), None);
}

#[test]
fn resolves_paths_and_rejects_overlapping_layouts() {
    let tmp = TestDir::new("layout");
    let global_home = tmp.path().join("cf-home");
    let mut cfg = Config::default();

    let mut corp = SpaceConfig::default();
    corp.label = "Corp Work".into();
    corp.root_dir = tmp.path().join("corp-root").to_string_lossy().to_string().into();
    corp.credentials_file = "corp-creds.toml".into();
    cfg.spaces.insert("corp".into(), corp);

    let mut analytics = SpaceConfig::default();
    analytics.memory_dir = tmp.path().join("analytics-mem").to_string_lossy().to_string().into();
    analytics.data_dir = tmp.path().join("analytics-data").to_string_lossy().to_string().into();
    analytics.credentials_file = tmp.path().join("a-creds.toml").to_string_lossy().to_string().into();
    cfg.spaces.insert("analytics".into(), analytics);

    cfg.spaces.insert("lab".into(), SpaceConfig::default());

    let all = validate_space_layouts(&global_home, &cfg).unwrap();
    assert_eq!(all.len(), 4);
    let mut with_invalid = cfg.clone();
    with_invalid.spaces.insert("BadKey".into(), SpaceConfig::default());
    let listed = list_space_configs(&global_home, &with_invalid);
    assert_eq!(listed.len(), 4);
    assert_eq!(listed["corp"].memory_dir, listed["corp"].data_dir);
    assert_eq!(
        listed["corp"].credentials_file,
        Some(global_home.join("corp-creds.toml"))
    );
    assert_ne!(listed["analytics"].memory_dir, listed["analytics"].data_dir);
    assert_eq!(listed["analytics"].label, "analytics");
    assert_eq!(listed["lab"].memory_dir, global_home.join("spaces/lab"));

    assert!(resolve_space_paths(&global_home, &cfg, "nope").is_err());

    let mut dup_mem = cfg.clone();
    dup_mem.spaces.get_mut("lab").unwrap().memory_dir =
        tmp.path().join("analytics-mem").to_string_lossy().to_string().into();
    assert!(validate_space_layouts_with_home(&global_home, &dup_mem, None).is_err());

    let mut dup_data = cfg.clone();
    dup_data.spaces.get_mut("lab").unwrap().data_dir =
        tmp.path().join("analytics-data").to_string_lossy().to_string().into();
    assert!(validate_space_layouts_with_home(&global_home, &dup_data, None).is_err());

    let mut inside_store = cfg.clone();
    inside_store.spaces.get_mut("lab").unwrap().memory_dir =
        global_home.join("store/ops").to_string_lossy().to_string().into();
    assert!(validate_space_layouts_with_home(&global_home, &inside_store, None).is_err());
}

#[test]
fn routes_precedence_longest_prefix_tiebreak_and_worktrees() {
    let tmp = TestDir::new("routing");
    let global_home = tmp.path().join("cf-home");
    let work_dir = tmp.path().join("work");
    let secret_dir = work_dir.join("secret");
    let work_other = tmp.path().join("work2");
    std::fs::create_dir_all(&secret_dir).unwrap();
    std::fs::create_dir_all(&work_other).unwrap();

    let mut cfg = Config::default();
    let mut corp = SpaceConfig::default();
    corp.label = "Corp".into();
    corp.priority = 1;
    corp.git_remotes = vec!["git.example.com".into(), "".into()];
    corp.paths = vec![format!("{}/**", work_dir.display()), "".into()];
    cfg.spaces.insert("corp".into(), corp);

    let mut plat = SpaceConfig::default();
    plat.label = "Platform Eng".into();
    plat.priority = 5;
    plat.git_remotes = vec!["git.example.com/platform-eng/*".into()];
    plat.paths = vec![secret_dir.to_string_lossy().to_string()];
    cfg.spaces.insert("platform-eng".into(), plat);

    let r_exp = resolve_space_from_inputs(
        &global_home,
        &cfg,
        &work_dir,
        &SpaceResolveInputs {
            explicit_space: Some("platform-eng"),
            env_space: Some("corp"),
            git_remotes: &["git@git.example.com:other/repo.git".into()],
            repo_root: Some(&work_dir),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r_exp.space, "platform-eng");
    assert_eq!(r_exp.source, "explicit");
    assert!(resolve_space_from_inputs(
        &global_home,
        &cfg,
        &work_dir,
        &SpaceResolveInputs {
            explicit_space: Some("unknown"),
            ..Default::default()
        },
    )
    .is_err());

    let r_env = resolve_space_from_inputs(
        &global_home,
        &cfg,
        &work_dir,
        &SpaceResolveInputs {
            env_space: Some("corp"),
            git_remotes: &["https://git.example.com/platform-eng/svc.git".into()],
            repo_root: Some(&secret_dir),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r_env.space, "corp");
    assert_eq!(r_env.source, "env");

    let mut z_host = SpaceConfig::default();
    z_host.git_remotes = vec!["git.example.com".into()];
    z_host.paths = vec![work_dir.to_string_lossy().to_string()];
    cfg.spaces.insert("z-corp".into(), z_host);

    let r_plat = resolve_space_from_inputs(
        &global_home,
        &cfg,
        &work_other,
        &SpaceResolveInputs {
            git_remotes: &["git@git.example.com:platform-eng/gateway.git".into()],
            repo_root: Some(&work_other),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r_plat.space, "platform-eng");
    assert_eq!(r_plat.source, "git_remote");

    let r_legacy = resolve_space_from_inputs(
        &global_home,
        &cfg,
        &work_other,
        &SpaceResolveInputs {
            git_remotes: &["https://git.example.com/platform-eng-legacy/app.git".into()],
            repo_root: Some(&work_other),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r_legacy.space, "corp");
    assert_eq!(r_legacy.source, "git_remote");

    let nested = secret_dir.join("sub");
    std::fs::create_dir_all(&nested).unwrap();
    let r_path = resolve_space_from_inputs(
        &global_home,
        &cfg,
        &nested,
        &SpaceResolveInputs {
            repo_root: Some(&secret_dir),
            git_common_parent: Some(&secret_dir),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r_path.space, "platform-eng");
    assert_eq!(r_path.source, "local_path");

    let r_wt = resolve_space_from_inputs(
        &global_home,
        &cfg,
        &work_other,
        &SpaceResolveInputs {
            repo_root: Some(&work_other),
            git_common_parent: Some(&work_dir),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r_wt.space, "corp");
    assert_eq!(r_wt.source, "local_path");

    let r_def = resolve_space_from_inputs(
        &global_home,
        &cfg,
        &work_other,
        &SpaceResolveInputs {
            git_remotes: &["https://github.com/someone/else.git".into()],
            repo_root: Some(&work_other),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r_def.space, "default");
    assert_eq!(r_def.source, "default");
}

#[test]
fn resolves_live_git_repo_worktree_and_multi_remote() {
    let _g = ENV_LOCK.lock().unwrap();
    let prev = std::env::var(ENV_SPACE).ok();
    std::env::remove_var(ENV_SPACE);

    let tmp = TestDir::new("live-git");
    let global_home = tmp.path().join("cf-home");
    let repo = tmp.path().join("corp-repo");
    std::fs::create_dir_all(&repo).unwrap();

    let empty_cfg = Config::default();
    let fast = resolve_space(&global_home, &empty_cfg, &repo, None).unwrap();
    assert_eq!(fast.space, "default");

    Command::new("git").current_dir(&repo).arg("init").output().unwrap();
    std::fs::write(repo.join("README.md"), "hi\n").unwrap();
    Command::new("git").current_dir(&repo).args(["add", "."]).output().unwrap();
    Command::new("git")
        .current_dir(&repo)
        .args(["-c", "user.name=T", "-c", "user.email=t@e", "commit", "-m", "init"])
        .output()
        .unwrap();

    let mut cfg = Config::default();
    let mut plat = SpaceConfig::default();
    plat.git_remotes = vec!["git.example.com/platform".into()];
    cfg.spaces.insert("platform-eng".into(), plat);

    std::env::set_var(ENV_SPACE, "platform-eng");
    assert_eq!(resolve_space(&global_home, &cfg, &repo, None).unwrap().space, "platform-eng");
    std::env::remove_var(ENV_SPACE);
    assert_eq!(resolve_space(&global_home, &cfg, &repo, None).unwrap().space, "default");

    Command::new("git")
        .current_dir(&repo)
        .args(["remote", "add", "upstream", "git@git.example.com:platform/core.git"])
        .output()
        .unwrap();
    let wt = tmp.path().join("detached-wt");
    Command::new("git")
        .current_dir(&repo)
        .args(["worktree", "add", "-b", "wt"])
        .arg(&wt)
        .output()
        .unwrap();

    let resolved_wt = resolve_space(&global_home, &cfg, &wt, None).unwrap();
    assert_eq!(resolved_wt.space, "platform-eng");
    assert_eq!(resolved_wt.source, "git_remote");

    Command::new("git")
        .current_dir(&repo)
        .args(["remote", "add", "origin", "git@git.example.com:platform/core.git"])
        .output()
        .unwrap();
    Command::new("git")
        .current_dir(&repo)
        .args(["remote", "add", "mirror", "https://git.example.com/platform/core-mirror.git"])
        .output()
        .unwrap();
    let resolved_origin = resolve_space(&global_home, &cfg, &repo, None).unwrap();
    assert_eq!(resolved_origin.space, "platform-eng");
    let rt_res: ResolvedSpace =
        serde_json::from_str(&serde_json::to_string(&resolved_origin).unwrap()).unwrap();
    assert_eq!(rt_res, resolved_origin);
    let paths_val = resolve_space_paths(&global_home, &cfg, "platform-eng").unwrap();
    let rt_paths: SpacePaths =
        serde_json::from_str(&serde_json::to_string(&paths_val).unwrap()).unwrap();
    assert_eq!(rt_paths, paths_val);

    let plain = tmp.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    assert_eq!(resolve_space(&global_home, &cfg, &plain, None).unwrap().space, "default");

    let empty_cfg = Config::default();
    assert_eq!(resolve_space(&global_home, &empty_cfg, &plain, Some("   ")).unwrap().space, "default");
    assert_eq!(resolve_space(&global_home, &empty_cfg, &plain, Some("default")).unwrap().space, "default");
    assert_eq!(
        resolve_space_for_cwd(&global_home, &cfg, &wt).unwrap().space,
        "platform-eng"
    );
    assert_eq!(resolve_space(&global_home, &cfg, Path::new(""), None).unwrap().space, "default");
    assert_eq!(
        resolve_space(&global_home, &cfg, Path::new(""), Some("platform-eng")).unwrap().space,
        "platform-eng"
    );

    let missing = tmp.path().join("missing-dir");
    assert_eq!(resolve_space(&global_home, &cfg, &missing, None).unwrap().space, "default");

    assert_eq!(normalize_remote_prefix("*"), None);
    assert_eq!(normalize_remote_prefix("***"), None);
    let corp_pat = normalize_remote_prefix("*git.corp.example*").unwrap();
    assert_eq!(corp_pat, "*git.corp.example*");
    for matching_url in [
        "git@git.corp.example:dept/proj.git",
        "https://git.corp.example/dept/proj.git",
        "https://sub.git.corp.example/dept/proj",
        "ssh://git@mirror.git.corp.example:2222/dept/proj.git",
        "https://git.corp.example.org/dept/proj.git",
        "git.corp.example",
    ] {
        let norm = normalize_remote_prefix(matching_url).unwrap();
        assert!(remote_matches_prefix(&norm, &corp_pat));
    }
    for non_matching_url in [
        "https://github.com/org/repo.git",
        "https://github.com/org/git.corp.example-mirror.git",
        "git@gitlab.com:git.corp.example/repo.git",
    ] {
        let norm = normalize_remote_prefix(non_matching_url).unwrap();
        assert!(!remote_matches_prefix(&norm, &corp_pat));
    }

    let sub_only = normalize_remote_prefix("*.git.corp.example").unwrap();
    assert!(remote_matches_prefix("mirror.git.corp.example/a/b", &sub_only));
    assert!(!remote_matches_prefix("git.corp.example/a/b", &sub_only));
    let anchored_pat = normalize_remote_prefix("git*corp*example").unwrap();
    assert!(remote_matches_prefix("git-sec-corp-prod-example/a", &anchored_pat));
    assert!(!remote_matches_prefix("github.com/a", &anchored_pat));
    assert!(!remote_matches_prefix("git-corp-net/a", &anchored_pat));
    assert!(!remote_matches_prefix("github.com/a", "alt*corp.example"));
    let scoped_corp = normalize_remote_prefix("*git.corp.example*/ai-team/*").unwrap();
    assert!(remote_matches_prefix("mirror.git.corp.example/ai-team/svc", &scoped_corp));
    assert!(!remote_matches_prefix("mirror.git.corp.example/other/svc", &scoped_corp));
    assert!(!remote_matches_prefix("mirror.git.corp.example", &scoped_corp));

    let mut corp_cfg = Config::default();
    corp_cfg.spaces.insert(
        "corp-work".into(),
        SpaceConfig {
            git_remotes: vec!["*git.corp.example*".into()],
            ..Default::default()
        },
    );
    corp_cfg.spaces.insert(
        "corp-primary".into(),
        SpaceConfig {
            git_remotes: vec!["git.corp.example".into()],
            ..Default::default()
        },
    );
    let r_sub = resolve_space_from_inputs(
        &global_home,
        &corp_cfg,
        Path::new("/tmp/x"),
        &SpaceResolveInputs {
            git_remotes: &["https://mirror.git.corp.example/group/svc.git".into()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r_sub.space, "corp-work");
    let r_exact = resolve_space_from_inputs(
        &global_home,
        &corp_cfg,
        Path::new("/tmp/x"),
        &SpaceResolveInputs {
            git_remotes: &["git@git.corp.example:group/svc.git".into()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r_exact.space, "corp-primary");

    let empty_cfg = Config::default();
    assert_eq!(
        resolve_space_for_cwd_and_remotes(
            &global_home,
            &empty_cfg,
            Path::new("/deleted/repo"),
            &["git@git.corp.example:team/svc.git".into()],
        )
        .unwrap()
        .space,
        DEFAULT_SPACE_ID
    );
    assert_eq!(
        resolve_space_for_cwd_and_remotes(
            &global_home,
            &corp_cfg,
            Path::new("/nonexistent/deleted/corp/repo"),
            &["git@mirror.git.corp.example:team/svc.git".into()],
        )
        .unwrap()
        .space,
        "corp-work"
    );
    let live_repo_dir = TestDir::new("embedded-rem-live");
    Command::new("git")
        .args(["init", "-q"])
        .current_dir(live_repo_dir.path())
        .status()
        .unwrap();
    Command::new("git")
        .args(["remote", "add", "origin", "https://github.com/org/pub.git"])
        .current_dir(live_repo_dir.path())
        .status()
        .unwrap();
    assert_eq!(
        resolve_space_for_cwd_and_remotes(
            &global_home,
            &corp_cfg,
            live_repo_dir.path(),
            &[
                "https://github.com/org/pub.git".into(),
                "   ".into(),
                "https://sub.git.corp.example/team/internal.git".into(),
            ],
        )
        .unwrap()
        .space,
        "corp-work"
    );

    // Unexpandable `~/...` in SpaceConfig fails closed cleanly when HOME is unavailable.
    let mut tilde_cfg = Config::default();
    tilde_cfg.spaces.insert(
        "tilde-sp".into(),
        SpaceConfig {
            root_dir: "~/corp-space".into(),
            ..Default::default()
        },
    );
    assert!(resolve_space_paths_with_home(&global_home, &tilde_cfg, "tilde-sp", None).is_err());
    assert_eq!(
        resolve_space_paths_with_home(&global_home, &tilde_cfg, "tilde-sp", Some("/Users/demo"))
            .unwrap()
            .memory_dir,
        PathBuf::from("/Users/demo/corp-space")
    );
    assert_eq!(normalize_path_pattern("~/work/corp/**", None), None);

    // Cross-role collision: A.data_dir == B.memory_dir must fail validate_space_layouts
    let mut cross_cfg = Config::default();
    cross_cfg.spaces.insert(
        "sp-a".into(),
        SpaceConfig {
            memory_dir: "/tmp/demo-lab/a-mem".into(),
            data_dir: "/tmp/demo-lab/shared-dir".into(),
            ..Default::default()
        },
    );
    cross_cfg.spaces.insert(
        "sp-b".into(),
        SpaceConfig {
            memory_dir: "/tmp/demo-lab/shared-dir".into(),
            data_dir: "/tmp/demo-lab/b-data".into(),
            ..Default::default()
        },
    );
    assert!(validate_space_layouts_with_home(&global_home, &cross_cfg, Some("/Users/demo")).is_err());

    // Reserved `[spaces.default]` must always be rejected across resolve, routing, and layout validation.
    let mut reserved_cfg = Config::default();
    reserved_cfg
        .spaces
        .insert(DEFAULT_SPACE_ID.into(), SpaceConfig::default());
    assert!(validate_space_layouts_with_home(&global_home, &reserved_cfg, Some("/Users/demo")).is_err());
    assert!(resolve_space_paths_with_home(&global_home, &reserved_cfg, DEFAULT_SPACE_ID, Some("/Users/demo")).is_err());
    assert!(
        resolve_space_from_inputs(
            &global_home,
            &reserved_cfg,
            Path::new("/tmp/demo-lab"),
            &SpaceResolveInputs {
                user_home: Some("/Users/demo"),
                ..Default::default()
            },
        )
        .is_err()
    );

    // Config::try_update_locked returning Ok(None) must not rewrite config.toml or strip user comments.
    let no_write_home = TestDir::new("try-update-no-write");
    let raw_commented = "# user comment preserved\nhttp_port = 7788\n";
    std::fs::write(no_write_home.path().join("config.toml"), raw_commented).unwrap();
    let skipped: Option<()> =
        Config::try_update_locked(no_write_home.path(), |_cfg| -> Result<Option<()>, kernel_core::error::CoreError> {
            Ok(None)
        })
        .unwrap();
    assert!(skipped.is_none());
    assert_eq!(
        std::fs::read_to_string(no_write_home.path().join("config.toml")).unwrap(),
        raw_commented
    );

    // ResolvedOpenDalSyncTarget::validate_control_plane enforces supported providers & required fields.
    let mut bad_http_cfg = Config::default();
    bad_http_cfg.mounts.insert(
        "docs".into(),
        kernel_core::config::MountConfig {
            backend: "http".into(),
            ..Default::default()
        },
    );
    bad_http_cfg.sync.opendal.mount_name = "docs".into();
    assert!(bad_http_cfg
        .sync
        .opendal
        .resolve_with_mounts(&bad_http_cfg.mounts)
        .unwrap()
        .validate_control_plane()
        .unwrap_err()
        .to_string()
        .contains("unsupported sync.opendal provider"));
    let mut bad_s3_cfg = Config::default();
    bad_s3_cfg.sync.opendal.provider = "s3".into();
    assert!(bad_s3_cfg
        .sync
        .opendal
        .resolve_with_mounts(&bad_s3_cfg.mounts)
        .unwrap()
        .validate_control_plane()
        .unwrap_err()
        .to_string()
        .contains("requires non-empty bucket"));

    // S1_04: read_only named mount is rejected by validate_control_plane, unknown access_mode fails resolve_with_mounts.
    let mut ro_sync = Config::default();
    ro_sync.mounts.insert(
        "ro_bkt".into(),
        kernel_core::config::MountConfig {
            backend: "s3".into(),
            bucket: "demo-bkt".into(),
            ..Default::default()
        },
    );
    ro_sync.sync.opendal.mount_name = "ro_bkt".into();
    assert!(ro_sync
        .sync
        .opendal
        .resolve_with_mounts(&ro_sync.mounts)
        .unwrap()
        .validate_control_plane()
        .unwrap_err()
        .to_string()
        .contains("read_only"));
    ro_sync.mounts.get_mut("ro_bkt").unwrap().access_mode = "invalid_mode".into();
    assert!(ro_sync
        .sync
        .opendal
        .resolve_with_mounts(&ro_sync.mounts)
        .unwrap_err()
        .to_string()
        .contains("unsupported mount access_mode"));

    // S1_08: normalize_path_comparable canonicalizes deepest existing symlinked ancestor for nonexistent paths.
    #[cfg(unix)]
    {
        let td = TestDir::new("norm-ancestor");
        let real_root = td.path().join("real-root");
        std::fs::create_dir_all(&real_root).unwrap();
        let sym_root = td.path().join("sym-root");
        std::os::unix::fs::symlink(&real_root, &sym_root).unwrap();
        let missing_via_sym = sym_root.join("deleted-wt").join("sub");
        let missing_via_real = real_root.join("deleted-wt").join("sub");
        assert_eq!(
            normalize_path_comparable(&missing_via_sym),
            normalize_path_comparable(&missing_via_real)
        );
        assert_eq!(
            normalize_path_comparable(Path::new("../nonexistent/file")),
            PathBuf::from("nonexistent/file")
        );
    }

    restore_env(ENV_SPACE, prev);
}

#[test]
fn physical_space_and_logical_scope_ignore_inherited_git_dir_and_work_tree() {
    let _g = ENV_LOCK.lock().unwrap();
    let prev_space = std::env::var(ENV_SPACE).ok();
    let prev_git_dir = std::env::var("GIT_DIR").ok();
    let prev_work_tree = std::env::var("GIT_WORK_TREE").ok();
    std::env::remove_var(ENV_SPACE);

    let root = TestDir::new("git-env-isolation");
    let global_home = root.path().join("cf_home");
    let repo_a = root.path().join("repo_a");
    let repo_b = root.path().join("repo_b");
    std::fs::create_dir_all(&repo_a).unwrap();
    std::fs::create_dir_all(&repo_b).unwrap();

    for (repo, remote) in [
        (&repo_a, "https://git.example.com/team-a/service-a.git"),
        (&repo_b, "https://git.example.com/team-b/service-b.git"),
    ] {
        assert!(Command::new("git").args(["init", "-q"]).current_dir(repo).status().unwrap().success());
        assert!(Command::new("git").args(["remote", "add", "origin", remote]).current_dir(repo).status().unwrap().success());
    }

    let mut cfg = Config::default();
    cfg.spaces.insert(
        "space-a".into(),
        SpaceConfig {
            label: "Space A".into(),
            git_remotes: vec!["git.example.com/team-a/*".into()],
            ..Default::default()
        },
    );
    cfg.spaces.insert(
        "space-b".into(),
        SpaceConfig {
            label: "Space B".into(),
            git_remotes: vec!["git.example.com/team-b/*".into()],
            ..Default::default()
        },
    );

    // Inject Repo A via GIT_DIR + GIT_WORK_TREE while querying Repo B.
    std::env::set_var("GIT_DIR", repo_a.join(".git"));
    std::env::set_var("GIT_WORK_TREE", &repo_a);

    let sp_b = resolve_space_for_cwd(&global_home, &cfg, &repo_b).unwrap();
    let sc_b = kernel_core::scope::resolve_project_scope_for_cwd(&repo_b).unwrap();

    restore_env("GIT_DIR", prev_git_dir);
    restore_env("GIT_WORK_TREE", prev_work_tree);
    restore_env(ENV_SPACE, prev_space);

    assert_eq!(sp_b.space, "space-b", "physical space must ignore inherited GIT_DIR/GIT_WORK_TREE");
    assert_eq!(sp_b.source, "git_remote");
    match sc_b {
        kernel_core::scope::CwdScopeResolution::ProjectScope(resolved) => {
            assert_eq!(resolved.scope_id, "project:git.example.com/team-b/service-b");
        }
        other => panic!("expected ProjectScope for repo_b, got {other:?}"),
    }
}
