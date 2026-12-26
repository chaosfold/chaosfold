use kernel_core::models::EdgeKind;
use kernel_core::vault::*;
use serde_json::Value;

#[test]
fn enums_options_filenames_and_slugs_cover_all_branches() {
    assert_eq!(VaultLinkStyle::Markdown.as_str(), "markdown");
    assert_eq!(VaultLinkStyle::Wikilink.as_str(), "wikilink");
    assert_eq!(VaultLinkStyle::parse("md"), Some(VaultLinkStyle::Markdown));
    assert_eq!(VaultLinkStyle::parse("obsidian"), Some(VaultLinkStyle::Wikilink));
    assert_eq!(VaultLinkStyle::parse("bogus"), None);

    assert_eq!(VaultImportFormat::Obsidian.as_str(), "obsidian");
    assert_eq!(VaultImportFormat::ClaudeMemory.as_str(), "claude-memory");
    assert_eq!(VaultImportFormat::parse("markdown"), Some(VaultImportFormat::Obsidian));
    assert_eq!(VaultImportFormat::parse("claude"), Some(VaultImportFormat::ClaudeMemory));
    assert_eq!(VaultImportFormat::parse("other"), None);

    assert_eq!(VaultFolderRouterMode::parse("auto"), Some(VaultFolderRouterMode::Auto));
    assert_eq!(VaultFolderRouterMode::parse("flat"), Some(VaultFolderRouterMode::Flat));
    assert_eq!(VaultFolderRouterMode::parse("bad"), None);

    assert_eq!(VaultConflictPolicy::parse("skip"), Some(VaultConflictPolicy::Skip));
    assert_eq!(VaultConflictPolicy::parse("update"), Some(VaultConflictPolicy::Overwrite));
    assert_eq!(VaultConflictPolicy::parse("bad"), None);

    let exp = VaultExportOptions::default();
    assert_eq!(exp.scope, "all");
    assert_eq!(exp.space, "default");
    let imp = VaultImportOptions::default();
    assert_eq!(imp.freshness, "conceptual");
    assert!(!imp.preserve_init);

    assert_eq!(safe_vault_filename("domain/sub:key?*\"<>|\\"), "domain_sub_key_______");
    assert_eq!(yaml_single_quote("Bob's\r\nNote"), "'Bob''s  Note'");
    assert!(is_synthetic_export_tag("#kernel/layer/detailed"));
    assert!(is_synthetic_export_tag("kernel/scope/personal"));
    assert!(!is_synthetic_export_tag("architecture"));

    assert_eq!(slugify_segment("  ---  "), "note");
    assert_eq!(slugify_segment("αβ_Framework 2026!"), "αβ_framework-2026");
    assert_eq!(slugify_vault_key("obsidian", "Tech/Rust Guide"), "obsidian.tech.rust-guide");
    assert_eq!(slugify_vault_key("", ""), "obsidian.note");
}

#[test]
fn frontmatter_parser_and_value_helpers_cover_all_forms() {
    let raw = "\u{feff}---\r\n# comment\r\nnot_a_pair\r\n: empty_key\r\n\
title: \"Bob's \\\"Guide\\\"\\n\\r\\t\\\\\\x\"\r\n\
trailing_bs: \"abc\\\"\r\n\
single_q: 'it''s ok'\r\n\
plain: hello, world\r\n\
inline_list: ['a,b', '', \"c\", d]\r\n\
trailing_comma: [x, ]\r\n\
empty_inline: []\r\n\
tags:\r\n\
  - ''\r\n\
  - 'alpha'\r\n\
  - beta\r\n\
- orphan_item\r\n\
...\r\nBody line\n";
    let (fm, body) = parse_frontmatter(raw);
    assert_eq!(body, "Body line\n");
    assert_eq!(
        fm.get("title").and_then(FrontmatterValue::as_scalar),
        Some("Bob's \"Guide\"\n\r\t\\\\x")
    );
    assert_eq!(
        fm.get("trailing_bs").and_then(FrontmatterValue::as_scalar),
        Some("abc\\")
    );
    assert_eq!(
        fm.get("single_q").and_then(FrontmatterValue::as_scalar),
        Some("it's ok")
    );
    assert_eq!(fm.get("plain").unwrap().as_list(), vec!["hello", "world"]);
    assert_eq!(fm.get("inline_list").unwrap().as_list(), vec!["a,b", "c", "d"]);
    assert!(fm.get("inline_list").unwrap().as_scalar().is_none());
    assert!(fm.get("empty_inline").unwrap().as_list().is_empty());
    assert_eq!(fm.get("tags").unwrap().as_list(), vec!["alpha", "beta", "orphan_item"]);
    assert_eq!(
        fm.get("single_q").unwrap().to_json_value(),
        Value::String("it's ok".into())
    );
    assert_eq!(
        fm.get("inline_list").unwrap().to_json_value(),
        serde_json::json!(["a,b", "c", "d"])
    );

    let (m1, b1) = parse_frontmatter("plain body");
    assert!(m1.is_empty());
    assert_eq!(b1, "plain body");

    let (m2, b2) = parse_frontmatter("---\ntitle: unclosed\nbody");
    assert!(m2.is_empty());
    assert_eq!(b2, "---\ntitle: unclosed\nbody");

    let (m3, b3) = parse_frontmatter("---\n- stray\nesc: \"x\\\"\n---\nnext");
    assert_eq!(b3, "next");
    assert_eq!(m3.get("esc").and_then(FrontmatterValue::as_scalar), Some("x\\"));
}

#[test]
fn controlled_links_markdown_signals_and_summaries_cover_all_branches() {
    let with_links = "Intro\n\n<!-- kernel:links:begin -->\n## Graph Links\n\
- **Load Next**: [Child](./child.key.md), [](.md), [unclosed](no, [bare\n\
- **Related**: [[peer.key|Peer]], [[]], [[unclosed\n\
- **Supersedes**: [Old](./old.md)\n\
- **Abstracts**: [[detail.key]]\n\
- **Subsumed By**: [Root](./root.md)\n\
- **Governs Asset**: `data://shared/assets/a.parquet`, ``, `unclosed\n\
- **Routes Skill**: `my-skill`\n\
- **Unknown**: [[ignored]]\n\
plain line\n\
- **Malformed** no colon\n\
<!-- kernel:links:end -->\n\nFooter";
    let (clean, edges) = parse_controlled_links_block(with_links);
    assert_eq!(clean, "Intro\n\nFooter");
    assert_eq!(edges.len(), 7);
    assert_eq!(edges[0], (EdgeKind::LoadNext, "child.key".into()));
    assert_eq!(edges[1], (EdgeKind::Related, "peer.key".into()));
    assert_eq!(edges[5], (EdgeKind::GovernsAsset, "data://shared/assets/a.parquet".into()));
    assert_eq!(edges[6], (EdgeKind::RoutesSkill, "my-skill".into()));

    assert_eq!(parse_controlled_links_block("no block").0, "no block");
    assert_eq!(
        parse_controlled_links_block("<!-- kernel:links:begin -->unclosed").0,
        "<!-- kernel:links:begin -->unclosed"
    );
    assert_eq!(
        parse_controlled_links_block("<!-- kernel:links:begin --><!-- kernel:links:end -->").0,
        ""
    );
    assert_eq!(
        parse_controlled_links_block("<!-- kernel:links:begin --><!-- kernel:links:end -->\nTail").0,
        "Tail"
    );
    assert_eq!(
        parse_controlled_links_block("Head\n<!-- kernel:links:begin --><!-- kernel:links:end -->").0,
        "Head"
    );

    let body = "\
```rust\n\
let fake = \"[[in_fence]] #fake_tag [nope](./fence.md)\";\n\
```\n\
~~~\n\
[[in_tilde]] #tilde\n\
~~~\n\
Inline `[[in_code]] #code_tag` and unclosed `backtick\n\
Unicode [[Note A|Display]] [[Note A]] [[Folder/Note B#Sec]] ![[chart.png|300]] ![img](assets/pic%201.png) ![web](https://example.com/a.png)\n\
[Rel Doc](./sub/doc.md#h2) [Web](https://example.com) [Anchor](#top) [Query](?x=1)\n\
![[unclosed_embed\n\
![unclosed_img](no_close\n\
![bare_img\n\
[[unclosed_wiki\n\
[unclosed_md](no_close\n\
[bare_md\n\
#ops/infra #rust #123 #fff #1a2b3c #kernel/layer/detailed not#tag\n";
    let sig = extract_markdown_signals(body);
    assert_eq!(sig.wikilinks, vec!["Note A", "Folder/Note B"]);
    assert_eq!(sig.md_links, vec!["./sub/doc.md"]);
    assert_eq!(sig.embeds, vec!["chart.png", "assets/pic 1.png"]);
    assert_eq!(sig.tags, vec!["ops/infra", "rust"]);

    let md_doc = "```\n# Not H1\n```\n# ###\n# Real Title #\n\n<!-- c -->\n> First line.\nSecond line.\n\nThird.";
    assert_eq!(first_heading_title(md_doc).as_deref(), Some("Real Title"));
    assert_eq!(first_heading_title("no heading here"), None);
    assert_eq!(summarize_body_description(md_doc, 100), "First line. Second line.");
    assert_eq!(summarize_body_description(md_doc, 10), "First lin…");
    assert_eq!(summarize_body_description("para1\n# heading\npara2", 100), "para1");
    assert_eq!(summarize_body_description("```\ncode\n```\n\nplain", 100), "plain");
}
