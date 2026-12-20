use kernel_store::tokenizer::{tokenize_query_terms, tokenize_text, tokenize_to_fts_string};

#[test]
fn tokenizer_handles_empty_punctuation_and_short_tokens() {
    assert!(tokenize_text("").is_empty());
    assert!(tokenize_text("   \t\n  ").is_empty());
    assert!(tokenize_text("... --- /// ::: !!! ??? () []").is_empty());
    assert!(tokenize_text("a b 1").is_empty());

    assert!(tokenize_query_terms("").is_empty());
    assert!(tokenize_query_terms("... --- /// :::").is_empty());
    assert_eq!(tokenize_to_fts_string("..."), "");
}

#[test]
fn tokenizer_stems_splits_dedups_and_handles_unicode_cjk_bigrams() {
    // Stemmed standalone word ("locking" -> "lock"), unchanged stem ("cat"),
    // short 2-char token ("go"), trailing punctuation trimmed ("foo."),
    // duplicate token ("LOCKING"), dotted/underscored/slashed/colon/hyphen sub-tokens:
    // - single-char part skipped ("a_b")
    // - 2-char non-alpha part ("v2_3")
    // - >=3 alpha sub-token with stem change ("my_running_workers")
    // - >=3 alpha sub-token with unchanged stem ("foo/bar:baz-cat")
    let input = "locking LOCKING cat go foo. a_b v2_3 my_running_workers foo/bar:baz-cat";
    let tokens = tokenize_text(input);

    assert!(tokens.contains(&"locking".to_string()));
    assert!(tokens.contains(&"lock".to_string()));
    assert!(tokens.contains(&"cat".to_string()));
    assert!(tokens.contains(&"go".to_string()));
    assert!(tokens.contains(&"foo".to_string()));
    assert!(tokens.contains(&"a_b".to_string()));
    assert!(!tokens.contains(&"a".to_string()));
    assert!(tokens.contains(&"v2".to_string()));
    assert!(tokens.contains(&"running".to_string()));
    assert!(tokens.contains(&"run".to_string()));
    assert!(tokens.contains(&"workers".to_string()));
    assert!(tokens.contains(&"worker".to_string()));
    assert!(tokens.contains(&"bar".to_string()));
    assert!(tokens.contains(&"baz".to_string()));

    // Deduplication: "locking" appears once
    assert_eq!(tokens.iter().filter(|t| t.as_str() == "locking").count(), 1);

    // 1-char CJK run -> unigram emitted (deduped when repeated)
    let single_cjk = tokenize_text("木 木");
    assert_eq!(single_cjk, vec!["木".to_string()]);

    // Multi-script CJK runs (Han, Hiragana/Katakana, Hangul) -> overlapping bigrams without length cap
    let cjk_tokens = tokenize_text("分散キャッシュ 検索索引 데이터베이스");
    assert!(cjk_tokens.contains(&"分散".to_string()));
    assert!(cjk_tokens.contains(&"散キ".to_string()));
    assert!(cjk_tokens.contains(&"キャ".to_string()));
    assert!(cjk_tokens.contains(&"検索".to_string()));
    assert!(cjk_tokens.contains(&"索引".to_string()));
    assert!(cjk_tokens.contains(&"데이".to_string()));
    assert!(cjk_tokens.contains(&"베이".to_string()));

    // Long >32-char CJK run still emits bigrams cleanly (no artificial cap)
    let long_run = "あいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほまみむめもやゆよ";
    assert!(long_run.chars().count() > 32);
    let long_tokens = tokenize_text(long_run);
    assert!(long_tokens.contains(&"あい".to_string()));
    assert!(long_tokens.contains(&"ゆよ".to_string()));

    let fts = tokenize_to_fts_string("locking 検索");
    assert!(fts.contains("lock"));
    assert!(fts.contains("検索"));
}

#[test]
fn tokenize_query_terms_handles_stemming_non_alpha_cjk_and_dedup() {
    let q = "locking LOCKING lock go SVC.1001 sync_runner.py foo. 検索索引 検索 木";
    let terms = tokenize_query_terms(q);

    assert!(terms.contains(&"lock".to_string()));
    // "locking", "LOCKING", and "lock" all normalize to a single "lock"
    assert_eq!(terms.iter().filter(|t| t.as_str() == "lock").count(), 1);
    assert!(terms.contains(&"go".to_string()));
    assert!(terms.contains(&"svc.1001".to_string()));
    assert!(terms.contains(&"sync_runner.py".to_string()));
    assert!(terms.contains(&"foo".to_string()));
    assert!(terms.contains(&"検索".to_string()));
    assert!(terms.contains(&"索引".to_string()));
    assert!(terms.contains(&"木".to_string()));
    assert_eq!(terms.iter().filter(|t| t.as_str() == "検索").count(), 1);

    // Path `/` splitting in tokenize_query_terms (including short 1-char segment skipped & non-stemmable v2)
    let path_terms = tokenize_query_terms("workspace/project/a/v2 metrics");
    assert!(path_terms.contains(&"workspac".to_string()));
    assert!(path_terms.contains(&"project".to_string()));
    assert!(!path_terms.contains(&"a".to_string()));
    assert!(path_terms.contains(&"v2".to_string()));
    assert!(path_terms.contains(&"metric".to_string()));
}
