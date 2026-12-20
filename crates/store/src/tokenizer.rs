use once_cell::sync::Lazy;
use regex::Regex;
use rust_stemmers::{Algorithm, Stemmer};
use std::collections::HashSet;

static TECH_TOKEN_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[A-Za-z0-9][A-Za-z0-9_./:-]{1,}").unwrap());
static CJK_RUN_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[\p{Han}\p{Hiragana}\p{Katakana}\p{Hangul}]+").unwrap());

fn is_stemmable_ascii_word(s: &str) -> bool {
    s.len() >= 3 && s.bytes().all(|b| b.is_ascii_alphabetic())
}

fn push_unique(tok: String, seen: &mut HashSet<String>, out: &mut Vec<String>) {
    if seen.insert(tok.clone()) {
        out.push(tok);
    }
}

fn push_cjk_bigrams(run: &str, seen: &mut HashSet<String>, out: &mut Vec<String>) {
    let chars: Vec<char> = run.chars().collect();
    if chars.len() == 1 {
        push_unique(run.to_string(), seen, out);
        return;
    }
    for w in chars.windows(2) {
        let bi: String = w.iter().collect();
        push_unique(bi, seen, out);
    }
}

/// Produce normalized, space-delimited search tokens suitable for SQLite FTS5.
/// - Preserves technical identifiers (`SVC.1001`, `sync_runner.py`, `APP_WEBHOOK_URL`)
/// - Splits identifier sub-parts (`compact`, `context`, `py`) and stems English words (`locking` -> `lock`)
/// - Segments CJK text (Han, Hiragana, Katakana, Hangul) with Unicode character bigrams
pub fn tokenize_text(input: &str) -> Vec<String> {
    let stemmer = Stemmer::create(Algorithm::English);
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    // 1. Technical / ASCII tokens
    for m in TECH_TOKEN_RE.find_iter(input) {
        let raw = m
            .as_str()
            .trim_matches(|c: char| matches!(c, '.' | ':' | '-' | '/'));
        let lower = raw.to_lowercase();
        push_unique(lower.clone(), &mut seen, &mut out);
        if is_stemmable_ascii_word(&lower) {
            let stemmed = stemmer.stem(&lower).to_string();
            if stemmed != lower {
                push_unique(stemmed, &mut seen, &mut out);
            }
        }
        // Also index split sub-tokens of dotted/underscored/slashed identifiers
        if lower.contains(['.', '_', '-', '/', ':']) {
            for part in lower.split(['.', '_', '-', '/', ':']) {
                if part.len() >= 2 {
                    push_unique(part.to_string(), &mut seen, &mut out);
                    if is_stemmable_ascii_word(part) {
                        let stemmed = stemmer.stem(part).to_string();
                        if stemmed != part {
                            push_unique(stemmed, &mut seen, &mut out);
                        }
                    }
                }
            }
        }
    }

    // 2. Unicode CJK runs via overlapping character bigrams (1-char runs emitted as unigrams)
    for m in CJK_RUN_RE.find_iter(input) {
        push_cjk_bigrams(m.as_str(), &mut seen, &mut out);
    }

    out
}

/// Tokenize a user search query into distinct terms matching `tokenize_text`.
pub fn tokenize_query_terms(query: &str) -> Vec<String> {
    let stemmer = Stemmer::create(Algorithm::English);
    let mut terms = Vec::new();
    let mut seen = HashSet::new();

    for m in TECH_TOKEN_RE.find_iter(query) {
        let raw = m
            .as_str()
            .trim_matches(|c: char| matches!(c, '.' | ':' | '-' | '/'));
        let lower = raw.to_lowercase();
        if lower.contains('/') {
            // Path-like queries (e.g. `workspace/project`, `crates/daemon/src/handlers.rs`)
            // split into indexed sub-segments so FTS5 queries match paths containing them.
            for part in lower.split(['/', '.', '_', '-', ':']) {
                if part.len() >= 2 {
                    if is_stemmable_ascii_word(part) {
                        push_unique(stemmer.stem(part).to_string(), &mut seen, &mut terms);
                    } else {
                        push_unique(part.to_string(), &mut seen, &mut terms);
                    }
                }
            }
        } else if is_stemmable_ascii_word(&lower) {
            push_unique(stemmer.stem(&lower).to_string(), &mut seen, &mut terms);
        } else {
            push_unique(lower, &mut seen, &mut terms);
        }
    }

    for m in CJK_RUN_RE.find_iter(query) {
        push_cjk_bigrams(m.as_str(), &mut seen, &mut terms);
    }

    terms
}

pub fn tokenize_to_fts_string(input: &str) -> String {
    tokenize_text(input).join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_cjk_bigrams_english_stems_and_symbols() {
        let tokens = tokenize_text("分散キャッシュ 검색 索引 locking SVC.1001 sync_runner.py");
        assert!(tokens.contains(&"分散".to_string()));
        assert!(tokens.contains(&"キャ".to_string()));
        assert!(tokens.contains(&"검색".to_string()));
        assert!(tokens.contains(&"索引".to_string()));
        assert!(tokens.contains(&"lock".to_string()));
        assert!(tokens.contains(&"svc.1001".to_string()));
        assert!(tokens.contains(&"sync_runner.py".to_string()));
        assert!(tokens.contains(&"sync".to_string()));

        // Path queries split `/` into indexed sub-tokens (skipping 1-char parts) while non-path identifiers remain intact
        let path_terms = tokenize_query_terms("workspace/project/alpha-service/a/v2 SVC.1001 eval_manage");
        assert!(path_terms.contains(&"workspac".to_string()));
        assert!(path_terms.contains(&"project".to_string()));
        assert!(path_terms.contains(&"alpha".to_string()));
        assert!(path_terms.contains(&"servic".to_string()));
        assert!(!path_terms.contains(&"a".to_string()));
        assert!(path_terms.contains(&"v2".to_string()));
        assert!(path_terms.contains(&"svc.1001".to_string()));
        assert!(path_terms.contains(&"eval_manage".to_string()));
    }
}
