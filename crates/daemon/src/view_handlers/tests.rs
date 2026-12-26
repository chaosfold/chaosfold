use super::put::check_cross_mount_mirror_conflict;
use kernel_core::models::RecipeRecord;
use kernel_core::view::VIEW_TIER_V1;
use serde_json::json;

fn fake_view(uri: &str, title: &str, ws_id: Option<&str>, inputs: &[&str]) -> RecipeRecord {
    RecipeRecord {
        id: "rcp_test".into(),
        scope_id: "personal".into(),
        uri: uri.into(),
        title: title.into(),
        description: String::new(),
        tier: VIEW_TIER_V1.into(),
        version: 1,
        body: "{}".into(),
        input_assets: inputs.iter().map(|s| (*s).to_string()).collect(),
        output_asset: String::new(),
        assertions: json!([]),
        last_run_at: None,
        last_run_status: String::new(),
        provenance: json!({ "workstream_id": ws_id }),
        verification_status: "verified".into(),
        revision: "rev1".into(),
        updated_at: String::new(),
    }
}

#[test]
fn cross_mount_mirror_guard_blocks_mirrors_and_allows_distinct_slices() {
    let shared_cockpit = fake_view(
        "view://shared/ops/service_cockpit",
        "Service Ops Cockpit",
        Some("ws_ops"),
        &["data://shared/ops/metrics", "data://shared/ops/alerts"],
    );
    let shared_single = fake_view(
        "view://shared/ops/slo_summary",
        "SLO Board",
        None,
        &["data://shared/ops/slo_table"],
    );
    let ws_single = fake_view(
        "view://ws/alpha/board",
        "Alpha Board",
        Some("ws_alpha"),
        &["data://shared/ops/alpha_table"],
    );
    let peers = vec![shared_cockpit, shared_single, ws_single];

    // Self-update & same-namespace sibling are allowed
    assert!(check_cross_mount_mirror_conflict(
        "view://shared/ops/service_cockpit",
        "Service Ops Cockpit",
        Some("ws_ops"),
        &[
            "data://shared/ops/metrics".into(),
            "data://shared/ops/alerts".into()
        ],
        &peers,
    )
    .is_none());
    assert!(check_cross_mount_mirror_conflict(
        "view://shared/ops/service_v2",
        "Service Ops Cockpit",
        Some("ws_ops"),
        &[
            "data://shared/ops/metrics".into(),
            "data://shared/ops/alerts".into()
        ],
        &peers,
    )
    .is_none());

    // Distinct input set across mounts is allowed (soft warning handles primary overlap)
    assert!(check_cross_mount_mirror_conflict(
        "view://ws/ops/metrics_only",
        "Ops Metrics Study",
        Some("ws_ops"),
        &["data://shared/ops/metrics".into()],
        &peers,
    )
    .is_none());

    // Single-input @ws/* with distinct workstream & distinct title vs unlinked @shared/* is allowed
    assert!(check_cross_mount_mirror_conflict(
        "view://ws/other/deep_dive",
        "Q4 Deep Dive",
        Some("ws_other"),
        &["data://shared/ops/slo_table".into()],
        &peers,
    )
    .is_none());

    // Cross-mount exact mirror (@shared -> @ws) is blocked with classify fix hint
    let err_ws = check_cross_mount_mirror_conflict(
        "view://ws/ops/cockpit",
        "Ops Mirror",
        Some("ws_ops"),
        &[
            "data://shared/ops/alerts".into(),
            "data://shared/ops/metrics".into()
        ],
        &peers,
    )
    .expect("should block @shared -> @ws exact mirror");
    assert_eq!(err_ws.code, "CROSS_MOUNT_MIRROR_VIEW");
    assert!(err_ws.fix_hint.unwrap().contains("chaosfold view classify"));

    // Reverse cross-mount exact mirror (@ws -> @shared) is blocked with deprecate fix hint
    let err_shared = check_cross_mount_mirror_conflict(
        "view://shared/ops/alpha_board",
        "Alpha Board",
        Some("ws_alpha"),
        &["data://shared/ops/alpha_table".into()],
        &peers,
    )
    .expect("should block @ws -> @shared exact mirror");
    assert_eq!(err_shared.code, "CROSS_MOUNT_MIRROR_VIEW");
    assert!(err_shared
        .fix_hint
        .unwrap()
        .contains("chaosfold view deprecate"));
}
