use super::vault_tests::test_actor;
use kernel_core::models::{now_utc_rfc3339, CompactToolCall, EdgeKind};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::vault::{VaultFolderRouterMode, VaultImportFormat, VaultImportOptions};
use kernel_store::transcript_parser::{
    inspect_transcript_dialogue_delta, parse_transcript_lines, ParseTranscriptInput,
    TranscriptHostFormat,
};
use kernel_store::{import_vault, Store, TranscriptIngestInput};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use tempfile::{tempdir, TempDir};

#[test]
fn s3_02_vault_import_handles_multibyte_utf8_wikilinks_without_panic() {
    let home = TempDir::new().unwrap();
    let store = Store::open(home.path()).unwrap();
    let vault = TempDir::new().unwrap();

    // Includes multibyte UTF-8 wikilinks where `s.len() >= 3` and `s.len() - 3` falls
    // inside a multi-byte character (e.g. "中a" len=4 -> 4-3=1 mid-char; "🚀" len=4 -> 1).
    fs::write(
        vault.path().join("alpha.md"),
        "---\ntitle: Alpha\n---\nLinks: [[中a]] [[🚀]] [[é]] [[中文]] [[笔记.MD]] [[target.md]]\n",
    )
    .unwrap();
    fs::write(vault.path().join("target.md"), "# Target\n\nBody.\n").unwrap();
    fs::write(vault.path().join("笔记.md"), "# Note\n\nBody.\n").unwrap();

    let report = import_vault(
        &store,
        vault.path(),
        &VaultImportOptions {
            format: VaultImportFormat::Obsidian,
            ..Default::default()
        },
        test_actor(),
    )
    .unwrap();
    assert!(report.memories_created >= 3);
    let g = store.graph();
    let alpha_key = g
        .nodes_by_key
        .values()
        .find(|n| n.title == "Alpha")
        .map(|n| n.key.clone())
        .expect("alpha note imported");
    let alpha_node = &g.nodes_by_key[&alpha_key];
    assert!(
        alpha_node.related.len() >= 2,
        "resolved ASCII .md and UTF-8 .MD links without panicking: {:?}",
        alpha_node.related
    );
}

#[test]
fn s3_05_vault_import_reserves_note_keys_against_synthesized_folder_routers() {
    let home = TempDir::new().unwrap();
    let store = Store::open(home.path()).unwrap();
    let vault = TempDir::new().unwrap();
    fs::create_dir_all(vault.path().join("guides/nested")).unwrap();

    // `root.md` collides with synthesized root router `vault.demo.root`, and `guides.md` collides
    // with synthesized folder router `vault.demo.guides` (from `guides/alpha.md`).
    fs::write(
        vault.path().join("root.md"),
        "---\ntitle: Root Collision Note\n---\n\nNote body.\n",
    )
    .unwrap();
    fs::write(
        vault.path().join("guides.md"),
        "---\ntitle: Guides Collision Note\n---\n\nNote body.\n",
    )
    .unwrap();
    fs::write(
        vault.path().join("guides/router.md"),
        "---\ntitle: Guides Router Collision Note\n---\n\nNote body.\n",
    )
    .unwrap();
    fs::write(
        vault.path().join("guides/router-2.md"),
        "---\ntitle: Guides Router-2 Collision Note\n---\n\nNote body.\n",
    )
    .unwrap();
    fs::write(
        vault.path().join("guides/alpha.md"),
        "---\ntitle: Alpha Guide\n---\n\nAlpha body.\n",
    )
    .unwrap();
    fs::write(
        vault.path().join("guides/nested/README.md"),
        "---\ntitle: Nested Index\n---\n\nNested index body.\n",
    )
    .unwrap();
    fs::write(
        vault.path().join("guides/nested/leaf.md"),
        "---\ntitle: Nested Leaf\n---\n\nNested leaf body.\n",
    )
    .unwrap();

    let report = import_vault(
        &store,
        vault.path(),
        &VaultImportOptions {
            format: VaultImportFormat::Obsidian,
            key_prefix: Some("vault.demo".into()),
            folder_routers: VaultFolderRouterMode::Auto,
            ..Default::default()
        },
        test_actor(),
    )
    .unwrap();
    assert!(report.memories_created >= 9);

    let g = store.graph();
    assert_eq!(g.nodes_by_key["vault.demo.root"].title, "Root Collision Note");
    assert_eq!(
        g.nodes_by_key["vault.demo.guides"].title,
        "Guides Collision Note"
    );
    // Synthesized routers received distinct `.router` / `.router-3` keys with zero self-edges.
    assert!(g.nodes_by_key.contains_key("vault.demo.root.router"));
    assert!(g.nodes_by_key.contains_key("vault.demo.guides.router-3"));
    assert_eq!(g.nodes_by_key["vault.demo.guides.nested.readme"].layer, "abstract");
    for node in g.nodes_by_key.values() {
        assert!(
            !node.load_next.contains(&node.key),
            "node {} must not have a self-edge in load_next",
            node.key
        );
    }

    // Flat mode with explicit `parent` colliding with `root.md` must also emit zero self-edges.
    let home_flat = TempDir::new().unwrap();
    let store_flat = Store::open(home_flat.path()).unwrap();
    store_flat
        .commit_ops(
            test_actor(),
            Some("personal"),
            vec![OpPayload::MemoryUpsert {
                id: "mem_flat_root".into(),
                key: "vault.demo.root".into(),
                name: "root".into(),
                title: "Existing Root".into(),
                layer: "abstract".into(),
                status: "active".into(),
                is_init: true,
                freshness_profile: "conceptual".into(),
                description: "Existing router".into(),
                body: "Body".into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: "note".into(),
                stage: String::new(),
                actionability: "medium".into(),
                recurrence_count: 1,
                last_updated_at: now_utc_rfc3339(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
        )
        .unwrap();
    import_vault(
        &store_flat,
        vault.path(),
        &VaultImportOptions {
            format: VaultImportFormat::Obsidian,
            key_prefix: Some("vault.demo".into()),
            parent: Some("vault.demo.root".into()),
            folder_routers: VaultFolderRouterMode::Flat,
            on_conflict: kernel_core::vault::VaultConflictPolicy::Overwrite,
            ..Default::default()
        },
        test_actor(),
    )
    .unwrap();
    let g_flat = store_flat.graph();
    assert!(!g_flat.nodes_by_key["vault.demo.root"]
        .load_next
        .contains(&"vault.demo.root".to_string()));

    // Explicit `opts.parent` matching a synthesized `.router` fallback key must be reserved so
    // `Overwrite` never clobbers the parent memory or emits a self-edge.
    let home_parent = TempDir::new().unwrap();
    let store_parent = Store::open(home_parent.path()).unwrap();
    let vault_parent = TempDir::new().unwrap();
    fs::create_dir_all(vault_parent.path().join("guides")).unwrap();
    fs::write(vault_parent.path().join("guides.md"), "# Guides Note\n\nBody.\n").unwrap();
    fs::write(vault_parent.path().join("guides/alpha.md"), "# Alpha\n\nBody.\n").unwrap();
    store_parent
        .commit_ops(
            test_actor(),
            Some("personal"),
            vec![OpPayload::MemoryUpsert {
                id: "mem_explicit_parent".into(),
                key: "vault.demo.guides.router".into(),
                name: "guides-router".into(),
                title: "Preserved Parent Title".into(),
                layer: "abstract".into(),
                status: "active".into(),
                is_init: true,
                freshness_profile: "conceptual".into(),
                description: "Must not be overwritten".into(),
                body: "Original parent body".into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: "note".into(),
                stage: String::new(),
                actionability: "medium".into(),
                recurrence_count: 1,
                last_updated_at: now_utc_rfc3339(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
        )
        .unwrap();
    import_vault(
        &store_parent,
        vault_parent.path(),
        &VaultImportOptions {
            format: VaultImportFormat::Obsidian,
            key_prefix: Some("vault.demo".into()),
            parent: Some("vault.demo.guides.router".into()),
            folder_routers: VaultFolderRouterMode::Auto,
            on_conflict: kernel_core::vault::VaultConflictPolicy::Overwrite,
            ..Default::default()
        },
        test_actor(),
    )
    .unwrap();
    let g_parent = store_parent.graph();
    assert_eq!(
        g_parent.nodes_by_key["vault.demo.guides.router"].title,
        "Preserved Parent Title"
    );
    assert!(g_parent.nodes_by_key.contains_key("vault.demo.guides.router-2"));
    assert!(!g_parent.nodes_by_key["vault.demo.guides.router"]
        .load_next
        .contains(&"vault.demo.guides.router".to_string()));
}

#[test]
fn s3_04_memory_graph_omits_tombstoned_natural_key_and_aliased_inactive_assets() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let now = now_utc_rfc3339();

    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::MemoryUpsert {
                    id: "mem_s304".into(),
                    key: "workspace.s304".into(),
                    name: "s304".into(),
                    title: "S3_04 Graph Status".into(),
                    layer: "detail".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "conceptual".into(),
                    description: "Checks tombstoned natural_key and asset_id_aliases".into(),
                    body: "Body".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: "note".into(),
                    stage: String::new(),
                    actionability: "medium".into(),
                    recurrence_count: 1,
                    last_updated_at: now.clone(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::AssetUpsert {
                    id: "ast_tomb_01".into(),
                    uri: "data://demo-lab/tomb-metrics".into(),
                    title: "Tomb Metrics".into(),
                    description: "Will be tombstoned".into(),
                    kind: "structured_table".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: String::new(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 0,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_canon_disabled".into(),
                    uri: "data://demo-lab/disabled-metrics".into(),
                    title: "Disabled Canon".into(),
                    description: "Disabled canonical asset".into(),
                    kind: "structured_table".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: String::new(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 0,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "disabled".into(),
                    timestamp: now.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_canon_active".into(),
                    uri: "data://demo-lab/active-metrics".into(),
                    title: "Active Canon".into(),
                    description: "Active canonical asset".into(),
                    kind: "structured_table".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: String::new(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 0,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now.clone(),
                },
                OpPayload::EdgeAdd {
                    src_id: "workspace.s304".into(),
                    kind: EdgeKind::GovernsAsset,
                    dst_id: "data://demo-lab/tomb-metrics".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "workspace.s304".into(),
                    kind: EdgeKind::GovernsAsset,
                    dst_id: "ast_alias_disabled".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "workspace.s304".into(),
                    kind: EdgeKind::GovernsAsset,
                    dst_id: "ast_alias_active".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "workspace.s304".into(),
                    kind: EdgeKind::GovernsAsset,
                    dst_id: "ast_hop1_disabled".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "workspace.s304".into(),
                    kind: EdgeKind::GovernsAsset,
                    dst_id: "ast_tomb_active_alias".into(),
                },
            ],
        )
        .unwrap();

    // Tombstone `ast_tomb_01` (recording natural_key), alias multi-hop disabled chain, and
    // tombstone an alias whose canonical target is active.
    {
        let conn = rusqlite::Connection::open(store.cache_dir().join("index.db")).unwrap();
        conn.execute("DELETE FROM assets WHERE id = 'ast_tomb_01'", [])
            .unwrap();
        conn.execute(
            "INSERT INTO entity_tombstones(entity_kind, entity_id, natural_key, hlc_sort, source_op_id, updated_at)
             VALUES ('asset', 'ast_tomb_01', 'data://demo-lab/tomb-metrics', '9999', 'op_tomb', '2026-02-10T00:00:00Z'),
                    ('asset', 'ast_tomb_active_alias', '', '9999', 'op_tomb2', '2026-02-10T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO asset_id_aliases(alias_id, canonical_id)
             VALUES ('ast_hop1_disabled', 'ast_hop2_disabled'),
                    ('ast_hop2_disabled', 'ast_canon_disabled'),
                    ('ast_alias_disabled', 'ast_canon_disabled'),
                    ('ast_alias_active', 'ast_canon_active'),
                    ('ast_tomb_active_alias', 'ast_canon_active'),
                    ('ast_cyc_a', 'ast_cyc_b'),
                    ('ast_cyc_b', 'ast_cyc_a'),
                    ('', 'ast_canon_active')",
            [],
        )
        .unwrap();
    }

    let rebuilt = {
        let conn = super::open_ro_index(&store);
        kernel_store::graph::MemoryGraph::build_from_db(&conn).unwrap()
    };
    let node = &rebuilt.nodes_by_key["workspace.s304"];
    assert!(
        !node
            .linked_assets
            .contains(&"data://demo-lab/tomb-metrics".to_string()),
        "tombstoned natural_key must be omitted from forward linked_assets: {:?}",
        node.linked_assets
    );
    assert!(
        !node
            .linked_assets
            .contains(&"ast_alias_disabled".to_string()),
        "alias of disabled asset must be omitted from forward linked_assets: {:?}",
        node.linked_assets
    );
    assert!(
        !node
            .linked_assets
            .contains(&"ast_hop1_disabled".to_string()),
        "multi-hop alias of disabled asset must be omitted regardless of row order: {:?}",
        node.linked_assets
    );
    assert!(
        node.linked_assets.contains(&"ast_alias_active".to_string()),
        "alias of active asset must remain visible in forward linked_assets: {:?}",
        node.linked_assets
    );
    assert!(
        node.linked_assets
            .contains(&"ast_tomb_active_alias".to_string()),
        "tombstoned alias resolving to active canonical asset must remain visible: {:?}",
        node.linked_assets
    );
    // Exercise RFC3339 instant ordering in `effective_freshness_ts` & `is_timestamp_not_after`.
    assert_eq!(node.effective_freshness_ts(), node.last_updated_at.as_str());
    let mut confirmed_node = (**node).clone();
    confirmed_node.last_updated_at = "2026-01-10T03:00:00Z".into();
    // Earlier UTC instant with positive offset (+02:00 == 02:00:00Z) must NOT override 03:00:00Z.
    confirmed_node.last_confirmed_at = Some("2026-01-10T04:00:00+02:00".into());
    assert_eq!(confirmed_node.effective_freshness_ts(), "2026-01-10T03:00:00Z");
    // Sub-second later timestamp (.500Z) MUST override Z despite '.' < 'Z' lexicographically.
    confirmed_node.last_confirmed_at = Some("2026-01-10T03:00:00.500Z".into());
    assert_eq!(
        confirmed_node.effective_freshness_ts(),
        "2026-01-10T03:00:00.500Z"
    );
    assert!(!kernel_store::graph::is_timestamp_not_after(
        "2026-01-10T03:00:00.500Z",
        "2026-01-10T03:00:00Z"
    ));
    // Malformed frontmatter string must be ignored in favor of `last_updated_at`.
    confirmed_node.last_confirmed_at = Some("verified".into());
    assert_eq!(confirmed_node.effective_freshness_ts(), "2026-01-10T03:00:00Z");
    // Valid confirmation overrides unparseable `last_updated_at`, and non-RFC3339 fallback works.
    confirmed_node.last_updated_at = "invalid-ts".into();
    confirmed_node.last_confirmed_at = Some("2026-01-10T03:00:00Z".into());
    assert_eq!(confirmed_node.effective_freshness_ts(), "2026-01-10T03:00:00Z");
    assert!(kernel_store::graph::is_timestamp_not_after("alpha", "beta"));
    // Sentinel far-future RFC3339 date beyond i64 nanosecond year 2262 must not wrap/invert.
    confirmed_node.last_updated_at = "2026-01-10T03:00:00Z".into();
    confirmed_node.last_confirmed_at = Some("9999-12-31T23:59:59Z".into());
    assert_eq!(confirmed_node.effective_freshness_ts(), "9999-12-31T23:59:59Z");
    assert!(!kernel_store::graph::is_timestamp_not_after(
        "9999-12-31T23:59:59Z",
        "2026-01-10T03:00:00Z"
    ));
    assert!(rebuilt
        .by_asset_uri
        .contains_key("data://demo-lab/tomb-metrics"));
}

#[test]
fn s3_08_dialogue_delta_skips_oversized_jsonl_line_and_recovers_retraction_cues() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("oversized.jsonl");
    let user_line = format!(
        "{}\n",
        json!({"type": "response_item", "ordinal": 1, "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Should we keep short polling for sync?"}]}})
    );
    let huge_blob = "X".repeat(620 * 1024);
    let oversized_line = format!(
        "{}\n",
        json!({"type": "response_item", "ordinal": 2, "payload": {"type": "function_call_output", "output": huge_blob}})
    );
    let retract_line = format!(
        "{}\n",
        json!({"type": "response_item", "ordinal": 3, "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Good catch — I retract my earlier advice, switch to SSE push."}]}})
    );
    fs::write(
        &path,
        format!("{}{}{}", user_line, oversized_line, retract_line),
    )
    .unwrap();
    let full_len = fs::metadata(&path).unwrap().len() as i64;

    let (added_chars, next_off, saw_retraction) = inspect_transcript_dialogue_delta(&path, 0);
    assert_eq!(next_off, full_len);
    assert!(added_chars > 0);
    assert!(
        saw_retraction,
        "oversized >512KiB line must not wedge subsequent self-retraction cue detection"
    );

    // An incomplete <512KiB partial line without trailing newline does NOT advance offset.
    let small_partial = dir.path().join("small-partial.jsonl");
    fs::write(&small_partial, "{\"role\":\"user\",\"content\":\"in progress").unwrap();
    assert_eq!(inspect_transcript_dialogue_delta(&small_partial, 0), (0, 0, false));

    // An incomplete >512KiB line without a trailing newline at EOF must NOT advance the offset.
    let incomplete_line = format!("{{\"role\":\"tool\",\"content\":\"{}\"", "Y".repeat(600 * 1024));
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(incomplete_line.as_bytes()).unwrap();
    }
    let (added2, off2, retracted2) = inspect_transcript_dialogue_delta(&path, next_off);
    assert_eq!(added2, 0);
    assert_eq!(off2, next_off);
    assert!(!retracted2);

    // A >16.5 MiB single line without newline triggers BudgetExceeded and still advances monotonically.
    let giant_path = dir.path().join("giant-line.jsonl");
    let giant = vec![b'A'; 17 * 1024 * 1024];
    fs::write(&giant_path, &giant).unwrap();
    let (added_giant, off_giant, retracted_giant) = inspect_transcript_dialogue_delta(&giant_path, 0);
    assert_eq!(added_giant, 0);
    assert!(!retracted_giant);
    assert!(off_giant >= 512 * 1024, "must make monotonic forward progress on >16MiB lines");

    // Nonexistent path, unchanged EOF offset, and out-of-range offset reset cleanly.
    assert_eq!(
        inspect_transcript_dialogue_delta(&dir.path().join("missing.jsonl"), 42),
        (0, 42, false)
    );
    assert_eq!(
        inspect_transcript_dialogue_delta(&path, fs::metadata(&path).unwrap().len() as i64),
        (0, fs::metadata(&path).unwrap().len() as i64, false)
    );
    let (re_added, re_off) = kernel_store::transcript_parser::measure_transcript_dialogue_delta(
        &path,
        fs::metadata(&path).unwrap().len() as i64 + 999,
    );
    assert!(re_added > 0 && re_off == next_off);
}

#[test]
fn s3_15_incremental_codex_ingest_retains_pending_function_call_until_assistant_turn() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let path = dir.path().join("codex-split.jsonl");

    // Unit-level consumed_lines check: [user, function_call, function_call_output] consumes only line 0.
    let l0 = json!({"type": "response_item", "ordinal": 1, "timestamp": "2026-02-10T01:00:00Z", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Run cargo test"}]}}).to_string();
    let l1 = json!({"type": "response_item", "ordinal": 2, "timestamp": "2026-02-10T01:00:01Z", "payload": {"type": "function_call", "name": "exec_command", "arguments": "{\"cmd\":\"cargo test\"}"}}).to_string();
    let l2 = json!({"type": "response_item", "ordinal": 3, "timestamp": "2026-02-10T01:00:02Z", "payload": {"type": "function_call_output", "output": "ok"}}).to_string();
    let parsed_partial = parse_transcript_lines(ParseTranscriptInput {
        lines: &[l0.as_str(), l1.as_str(), l2.as_str()],
        format: TranscriptHostFormat::Auto,
        session_id: "ses_s315",
        workstream_id: None,
        start_line_no: 0,
        start_turn_index: 0,
        max_turn_chars: 4096,
        secret_guard: None,
        custom_signal_cues: None,
    });
    assert_eq!(parsed_partial.turns.len(), 1);
    assert_eq!(parsed_partial.consumed_lines, 1);

    // Step 1: Ingest before assistant message arrives -> commits user turn, holds back lines 1..2.
    fs::write(&path, format!("{}\n{}\n{}\n", l0, l1, l2)).unwrap();
    let rep1 = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &path,
            host_hint: "auto",
            session_id_override: Some("ses_s315"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert_eq!(rep1.new_turns, 1);
    assert_eq!(rep1.byte_offset, (l0.len() + 1) as i64);

    // Immediate re-ingest without assistant turn skips without advancing byte_offset.
    let rep_wait = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &path,
            host_hint: "auto",
            session_id_override: Some("ses_s315"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert!(rep_wait.skipped);
    assert_eq!(rep_wait.byte_offset, (l0.len() + 1) as i64);

    // Step 2: Append assistant turn -> re-ingest attaches retained function_call to assistant turn.
    let l3 = json!({"type": "response_item", "ordinal": 4, "timestamp": "2026-02-10T01:00:05Z", "payload": {"type": "message", "role": "assistant", "phase": "final_answer", "content": [{"type": "output_text", "text": "All tests pass."}]}}).to_string();
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(f, "{}", l3).unwrap();
    }
    let full_len = fs::metadata(&path).unwrap().len() as i64;
    let rep2 = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &path,
            host_hint: "auto",
            session_id_override: Some("ses_s315"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert_eq!(rep2.new_turns, 1);
    assert_eq!(rep2.byte_offset, full_len);

    let turns = store.read_transcript_turns("ses_s315", 0, 10).unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1].role, "assistant");
    assert_eq!(
        turns[1].tool_calls,
        vec![CompactToolCall {
            name: "exec_command".into(),
            target: "cargo test".into(),
        }]
    );

    // Step 2b: Partial trailing assistant line at EOF must NOT drop pending function_call, AND
    // initial pending-only ingest with `session_id_override` must bind the cursor session ID.
    let partial_eof_path = dir.path().join("codex-partial-eof.jsonl");
    fs::write(
        &partial_eof_path,
        format!("{}\n{}\n{{\"type\":\"response_item\",\"partial\":", l1, l2),
    )
    .unwrap();
    let rep_p1 = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &partial_eof_path,
            host_hint: "auto",
            session_id_override: Some("ses_s315_partial_eof"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert!(rep_p1.skipped);
    assert_eq!(rep_p1.byte_offset, 0);
    // Now finish writing the assistant turn and re-ingest WITHOUT session_id_override:
    // cursor must preserve `ses_s315_partial_eof` AND retain `exec_command` tool call!
    fs::write(&partial_eof_path, format!("{}\n{}\n{}\n", l1, l2, l3)).unwrap();
    let rep_p2 = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &partial_eof_path,
            host_hint: "auto",
            session_id_override: None,
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert_eq!(rep_p2.session_id, "ses_s315_partial_eof");
    assert_eq!(rep_p2.new_turns, 1);
    let partial_turns = store
        .read_transcript_turns("ses_s315_partial_eof", 0, 10)
        .unwrap();
    assert_eq!(
        partial_turns[0].tool_calls,
        vec![CompactToolCall {
            name: "exec_command".into(),
            target: "cargo test".into(),
        }]
    );

    // Step 2c: Whitespace override does not lock a derived cursor, and a provisional 0-offset
    // cursor bound to session A cleanly rebinds to explicit override B on a replacement transcript.
    let prov_path = dir.path().join("codex-provisional.jsonl");
    fs::write(&prov_path, format!("{}\n", l1)).unwrap();
    let rep_ws = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &prov_path,
            host_hint: "auto",
            session_id_override: Some("   "),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert!(rep_ws.skipped);
    let rep_a = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &prov_path,
            host_hint: "auto",
            session_id_override: Some("ses_prov_a"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert!(rep_a.skipped && rep_a.session_id == "ses_prov_a");
    fs::write(&prov_path, format!("{}\n{}\n", l1, l3)).unwrap();
    let rep_b = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &prov_path,
            host_hint: "auto",
            session_id_override: Some("ses_prov_b"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert_eq!(rep_b.session_id, "ses_prov_b");
    assert_eq!(rep_b.new_turns, 1);

    // Step 3: When a >2 MiB tool-output span fills the entire ingest window with more bytes
    // waiting after it, ingest forces forward progress instead of livelocking, and resolves scope
    // from `workstream_id` when no session record exists.
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:team-alpha/ws-scope"),
            vec![OpPayload::WorkstreamUpsert {
                id: "ws_s315".into(),
                slug: "ws-s315".into(),
                title: "S315 WS".into(),
                status: "active".into(),
                goal: "Goal".into(),
                current_state: String::new(),
                next_steps: vec![],
                decisions: vec![],
                open_questions: vec![],
                cautions: vec![],
                blockers: vec![],
                repo_refs: vec![],
                touched_files: vec![],
                canvas_layout: json!({}),
                provenance: json!({}),
                timestamp: "2026-02-10T00:00:00Z".into(),
            }],
        )
        .unwrap();
    let big_path = dir.path().join("codex-big-tool-span.jsonl");
    let big_out = "Z".repeat(300 * 1024);
    let mut big_buf = format!("{}\n", l1);
    for idx in 0..8 {
        big_buf.push_str(&format!(
            "{}\n",
            json!({"type": "response_item", "ordinal": 10 + idx, "payload": {"type": "function_call_output", "output": big_out}})
        ));
    }
    big_buf.push_str(&format!("{}\n", l3));
    fs::write(&big_path, big_buf).unwrap();
    let big_rep = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &big_path,
            host_hint: "auto",
            session_id_override: Some("ses_s315_big"),
            workstream_id: Some("ws_s315"),
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert_eq!(big_rep.new_turns, 1);
    let big_sess = store.get_transcript_session("ses_s315_big").unwrap().unwrap();
    assert_eq!(big_sess.scope_id, "project:team-alpha/ws-scope");

    // Step 4: Single >2 MiB oversized line in ingest skips cleanly and ingests the trailing turn.
    let huge_single_path = dir.path().join("single-huge-line.jsonl");
    let huge_single = format!(
        "{{\"type\":\"blob\",\"data\":\"{}\"}}\n{}\n",
        "B".repeat(2 * 1024 * 1024 + 4096),
        l0
    );
    fs::write(&huge_single_path, huge_single).unwrap();
    let huge_rep = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &huge_single_path,
            host_hint: "auto",
            session_id_override: Some("ses_s315_huge"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert_eq!(huge_rep.new_turns, 1);

    // Step 5: Session scope takes precedence over workstream/default scope; partial tail,
    // file replacement, user-after-pending-tool-call, and purged sessions behave safely.
    store
        .upsert_session(
            "ses_s315_scoped",
            "codex",
            "/demo-lab",
            "/demo-lab",
            "project:team-alpha/session-scope",
        )
        .unwrap();
    let scoped_path = dir.path().join("scoped.jsonl");
    fs::write(&scoped_path, "{\"role\":\"user\",\"content\":\"incomplete").unwrap();
    let rep_incomplete = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &scoped_path,
            host_hint: "auto",
            session_id_override: Some("ses_s315_scoped"),
            workstream_id: Some("ws_s315"),
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert!(rep_incomplete.skipped);

    // User turn following an unattached function_call commits cleanly without wedging.
    fs::write(&scoped_path, format!("{}\n{}\n", l1, l0)).unwrap();
    let rep_scoped = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &scoped_path,
            host_hint: "auto",
            session_id_override: Some("ses_s315_scoped"),
            workstream_id: Some("ws_s315"),
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert_eq!(rep_scoped.new_turns, 1);
    let scoped_sess = store
        .get_transcript_session("ses_s315_scoped")
        .unwrap()
        .unwrap();
    assert_eq!(scoped_sess.scope_id, "project:team-alpha/session-scope");

    // Replacing/truncating the transcript file resets cursor to 0 instead of stalling.
    fs::write(&scoped_path, format!("{}\n", l0)).unwrap();
    let rep_replaced = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &scoped_path,
            host_hint: "auto",
            session_id_override: Some("ses_s315_scoped"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert_eq!(rep_replaced.byte_offset, (l0.len() + 1) as i64);

    // Purging the session causes subsequent ingests to skip cleanly.
    store
        .purge_transcript_session("ses_s315_scoped", ActorRef::default())
        .unwrap();
    let rep_purged = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &scoped_path,
            host_hint: "auto",
            session_id_override: Some("ses_s315_scoped"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert!(rep_purged.skipped);

    // Nonexistent source file returns an error cleanly.
    assert!(store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &dir.path().join("does-not-exist.jsonl"),
            host_hint: "auto",
            session_id_override: Some("ses_missing"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .is_err());

    // >8,000-line file spans multiple bounded delta passes without dropping the final turn.
    let many_lines_path = dir.path().join("many-lines.jsonl");
    let mut many_buf = String::with_capacity(9_000 * 3);
    for _ in 0..8_005 {
        many_buf.push_str("{}\n");
    }
    many_buf.push_str(&format!("{}\n", l0));
    fs::write(&many_lines_path, many_buf).unwrap();
    let rep_many = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &many_lines_path,
            host_hint: "auto",
            session_id_override: Some("ses_s315_many"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert_eq!(rep_many.new_turns, 1);

    // Exercise scoped transcript FTS session_id + time window + empty allowed_scopes guard.
    let session = store.open_search_session().unwrap();
    let empty_other = session
        .count_other_scope_memory_fts(
            "cargo",
            &[],
            &kernel_store::MemoryFtsFilter {
                scope: &kernel_core::scope::ScopeFilter::All,
                include_inactive: false,
                from_ts: None,
                to_ts: None,
            },
        )
        .unwrap();
    assert!(empty_other.is_empty());
    let hits = session
        .search_transcript_turns_fts(
            "cargo",
            "cargo",
            &kernel_core::scope::ScopeFilter::Exact {
                scope_id: "personal".into(),
            },
            Some("ses_s315_many"),
            (Some("2026-01-01T00:00:00Z"), Some("2027-01-01T00:00:00Z")),
            10,
        )
        .unwrap();
    assert_eq!(hits.len(), 1);
}

#[test]
fn s4_12_session_scoped_signaled_turn_query_avoids_starvation_and_orders_by_turn_index() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // Old session with 210 signaled turns (would fill a global LIMIT 200 query).
    let old_path = dir.path().join("old.jsonl");
    let mut old_buf = String::new();
    for i in 0..210 {
        old_buf.push_str(&format!(
            "{}\n",
            json!({
                "role": "user",
                "timestamp": format!("2026-01-01T00:{:02}:{:02}Z", i / 60, i % 60),
                "content": format!("Must always enforce old invariant {}", i)
            })
        ));
    }
    fs::write(&old_path, old_buf).unwrap();
    store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &old_path,
            host_hint: "generic",
            session_id_override: Some("ses_old_flood"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();

    // Newer session with inverted timestamps: turn_index 0 has LATER timestamp than turn_index 1.
    let new_path = dir.path().join("new.jsonl");
    fs::write(
        &new_path,
        format!(
            "{}\n{}\n",
            json!({"role": "user", "timestamp": "2026-02-01T10:05:00Z", "content": "Must always verify turn zero first"}),
            json!({"role": "user", "timestamp": "2026-02-01T10:00:00Z", "content": "Must always verify turn one second"}),
        ),
    )
    .unwrap();
    store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &new_path,
            host_hint: "generic",
            session_id_override: Some("ses_new_skewed"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();

    let mut bounds = BTreeMap::new();
    bounds.insert("ses_new_skewed".into(), 1);
    let turns = store
        .list_undreamed_signaled_turns_for_sessions(&bounds, 200)
        .unwrap();
    let indices: Vec<i64> = turns.iter().map(|t| t.turn_index).collect();
    assert_eq!(indices, vec![0, 1]);

    // Limit cap stops early cleanly.
    let capped = store
        .list_undreamed_signaled_turns_for_sessions(&bounds, 1)
        .unwrap();
    assert_eq!(capped.len(), 1);
    assert_eq!(capped[0].turn_index, 0);

    let all_idx = store
        .list_undreamed_signaled_turn_indices_in_range("ses_new_skewed", -1, 1)
        .unwrap();
    assert_eq!(all_idx, vec![0, 1]);

    // Empty bounds, upper-bound filtering, and empty range return cleanly.
    assert!(store
        .list_undreamed_signaled_turns_for_sessions(&BTreeMap::new(), 10)
        .unwrap()
        .is_empty());
    let mut tighter = BTreeMap::new();
    tighter.insert("ses_new_skewed".into(), 0);
    let only_zero = store
        .list_undreamed_signaled_turns_for_sessions(&tighter, 10)
        .unwrap();
    assert_eq!(
        only_zero.iter().map(|t| t.turn_index).collect::<Vec<_>>(),
        vec![0]
    );
    assert!(store
        .list_undreamed_signaled_turn_indices_in_range("ses_new_skewed", 1, 1)
        .unwrap()
        .is_empty());
}
