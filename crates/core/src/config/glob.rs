/// Match a normalized filesystem path against an `exclude_paths` rule.
/// - Plain rules without `*` or `?` keep backward-compatible prefix semantics.
/// - Glob rules support `*` (single segment), `?` (single non-`/` char), and `**`
///   (zero or more path segments/chars, e.g. `**/secrets/**`).
pub fn matches_exclude_path(target_path: &str, pattern: &str) -> bool {
    let raw_pat = pattern.trim();
    if raw_pat.is_empty() || target_path.is_empty() {
        return false;
    }
    let target = target_path.replace('\\', "/");
    let pat = raw_pat.replace('\\', "/");
    if !pat.contains('*') && !pat.contains('?') {
        return target.starts_with(&pat);
    }
    glob_match_path(&target, &pat)
}

fn glob_match_path(text: &str, pat: &str) -> bool {
    let t: Vec<char> = text.chars().collect();
    let p: Vec<char> = pat.chars().collect();
    let (tn, pn) = (t.len(), p.len());
    let mut dp = vec![vec![false; tn + 1]; pn + 1];
    dp[pn][tn] = true;

    for i in (0..pn).rev() {
        if i + 3 == pn && p[i] == '/' && p[i + 1] == '*' && p[i + 2] == '*' {
            // Trailing `/**` matches either the directory itself (end of path) or `/` + anything.
            for j in (0..=tn).rev() {
                dp[i][j] = j == tn || t[j] == '/';
            }
        } else if (i == 0 || p[i - 1] == '/')
            && i + 2 < pn
            && p[i] == '*'
            && p[i + 1] == '*'
            && p[i + 2] == '/'
        {
            for j in (0..=tn).rev() {
                let at_seg_boundary = j == 0 || t[j - 1] == '/';
                let skip_zero_segs = at_seg_boundary && dp[i + 3][j];
                let consume_char = j < tn && dp[i][j + 1];
                dp[i][j] = skip_zero_segs || consume_char;
            }
        } else if i + 1 < pn && p[i] == '*' && p[i + 1] == '*' {
            for j in (0..=tn).rev() {
                dp[i][j] = dp[i + 2][j] || (j < tn && dp[i][j + 1]);
            }
        } else if p[i] == '*' {
            for j in (0..=tn).rev() {
                dp[i][j] = dp[i + 1][j] || (j < tn && t[j] != '/' && dp[i][j + 1]);
            }
        } else {
            for j in (0..tn).rev() {
                let ch_ok = (p[i] == '?' && t[j] != '/') || p[i] == t[j];
                dp[i][j] = ch_ok && dp[i + 1][j + 1];
            }
        }
    }
    dp[0][0]
}
