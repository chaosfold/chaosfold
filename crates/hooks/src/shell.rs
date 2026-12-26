use crate::ToolTouchKind;

pub fn classify_tool_call(tool_name: Option<&str>, raw_command: Option<&str>) -> ToolTouchKind {
    let Some(name) = tool_name else {
        return ToolTouchKind::Mutation;
    };
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "read_file"
            | "readfile"
            | "view_file"
            | "view_file_outline"
            | "view_code_item"
            | "read"
            | "list_dir"
            | "ls"
            | "find_by_name"
            | "find_files"
            | "grep_search"
            | "glob"
            | "grep"
            | "search_web"
            | "manage_task"
            | "updatecurrentstep"
            | "getdynamictools"
            | "await"
            | "awaitshell"
    ) {
        return ToolTouchKind::None;
    }
    if matches!(
        lower.as_str(),
        "run_command" | "bash" | "shell" | "exec_command" | "terminal"
    ) {
        return raw_command
            .map(classify_shell_command)
            .unwrap_or(ToolTouchKind::Exploration);
    }
    ToolTouchKind::Mutation
}

/// Strip heredoc bodies (`<<EOF`, `<<'EOF'`, `<<"EOF"`, `<<-EOF`) from a multi-line shell script
/// so Markdown tables, `->` arrows, and quoted payloads inside heredocs never confuse shell parsing.
pub fn strip_heredocs(cmd: &str) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    let mut pending_delims: Vec<String> = Vec::new();

    for line in cmd.lines() {
        if let Some(delim) = pending_delims.first() {
            if line.trim() == delim.as_str() {
                pending_delims.remove(0);
            }
            continue;
        }
        let cleaned = strip_heredoc_markers_on_line(line, &mut pending_delims);
        out_lines.push(cleaned);
    }
    out_lines.join("\n")
}

fn parse_heredoc_delimiter(line: &str, start: usize) -> Option<(String, usize)> {
    let bytes = line.as_bytes();
    let mut j = start;
    if j < bytes.len() && bytes[j] == b'-' {
        j += 1;
    }
    while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
        j += 1;
    }
    let mut delim = String::new();
    while j < bytes.len() {
        let ch = line[j..].chars().next().expect("valid utf8 boundary");
        if matches!(ch, ' ' | '\t' | ';' | '|' | '&' | ')' | '>' | '<') {
            break;
        }
        if ch != '\'' && ch != '"' && ch != '\\' {
            delim.push(ch);
        }
        j += ch.len_utf8();
    }
    (!delim.is_empty()).then_some((delim, j))
}

fn strip_heredoc_markers_on_line(line: &str, pending_delims: &mut Vec<String>) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && q == b'"' && i + 1 < bytes.len() {
                out.push('\\');
                i += 1;
                let ch = line[i..].chars().next().expect("valid utf8 boundary");
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
            if b == q {
                quote = None;
            }
            let ch = line[i..].chars().next().expect("valid utf8 boundary");
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if b == b'\'' || b == b'"' {
            quote = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }
        if b == b'<' && i + 1 < bytes.len() && bytes[i + 1] == b'<' {
            if i + 2 < bytes.len() && bytes[i + 2] == b'<' {
                out.push_str("<<<");
                i += 3;
                continue;
            }
            if let Some((delim, next_idx)) = parse_heredoc_delimiter(line, i + 2) {
                pending_delims.push(delim);
                out.push(' ');
                i = next_idx;
                continue;
            }
        }
        let ch = line[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn harmless_redirection_len(bytes: &[u8], gt_idx: usize) -> Option<usize> {
    let rest = std::str::from_utf8(&bytes[gt_idx..]).ok()?;
    for prefix in [">&1", ">&2", ">/dev/null", "> /dev/null"] {
        if rest.starts_with(prefix) {
            return Some(prefix.len());
        }
    }
    None
}

fn push_pipeline(pipelines: &mut Vec<Vec<String>>, current: &mut Vec<String>) {
    if !current.is_empty() {
        pipelines.push(std::mem::take(current));
    }
}

fn split_shell_pipelines(cmd: &str) -> (Vec<Vec<String>>, bool) {
    let mut pipelines: Vec<Vec<String>> = Vec::new();
    let mut current_pipeline: Vec<String> = Vec::new();
    let bytes = cmd.as_bytes();
    let mut quote: Option<u8> = None;
    let mut start = 0usize;
    let mut i = 0usize;
    let mut has_file_redirect = false;

    let flush_stage = |seg_raw: &str, cur_pipe: &mut Vec<String>| {
        let s = seg_raw.trim();
        if !s.is_empty() {
            cur_pipe.push(s.to_string());
        }
    };

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && q == b'"' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' | b'"' => {
                quote = Some(b);
                i += 1;
            }
            b'>' => {
                if let Some(skip) = harmless_redirection_len(bytes, i) {
                    i += skip;
                } else {
                    has_file_redirect = true;
                    i += 1;
                }
            }
            b'|' => {
                flush_stage(&cmd[start..i], &mut current_pipeline);
                if i + 1 < bytes.len() && bytes[i + 1] == b'|' {
                    push_pipeline(&mut pipelines, &mut current_pipeline);
                    i += 2;
                } else {
                    i += 1;
                }
                start = i;
            }
            b';' | b'\n' => {
                flush_stage(&cmd[start..i], &mut current_pipeline);
                push_pipeline(&mut pipelines, &mut current_pipeline);
                i += 1;
                start = i;
            }
            b'&' if i + 1 < bytes.len() && bytes[i + 1] == b'&' => {
                flush_stage(&cmd[start..i], &mut current_pipeline);
                push_pipeline(&mut pipelines, &mut current_pipeline);
                i += 2;
                start = i;
            }
            _ => i += 1,
        }
    }
    flush_stage(&cmd[start..], &mut current_pipeline);
    push_pipeline(&mut pipelines, &mut current_pipeline);
    (pipelines, has_file_redirect)
}

fn extract_stage_bin_and_args(stage: &str) -> Option<(&str, Vec<&str>)> {
    let tokens: Vec<&str> = stage.split_whitespace().collect();
    let mut idx = 0usize;
    while idx < tokens.len() {
        let tok = tokens[idx];
        if matches!(tok, "do" | "then" | "else" | "elif" | "!") {
            idx += 1;
            continue;
        }
        if tok.contains('=') && !tok.starts_with('-') {
            if tok.contains("$(") && !tok.contains(')') {
                idx += 1;
                while idx < tokens.len() && !tokens[idx].contains(')') {
                    idx += 1;
                }
            }
            idx += 1;
            continue;
        }
        break;
    }
    let raw_bin = *tokens.get(idx)?;
    if matches!(raw_bin, "for" | "in" | "done" | "fi" | "if" | "while") {
        return None;
    }
    let clean_bin = raw_bin.trim_matches(|c| c == '"' || c == '\'');
    let bin = clean_bin.rsplit('/').next().unwrap_or(clean_bin);
    Some((bin, tokens[idx + 1..].to_vec()))
}

fn is_cli_control_pipeline(stages: &[String]) -> bool {
    let mut has_cli = false;
    for stage in stages {
        let Some((bin, _)) = extract_stage_bin_and_args(stage) else {
            continue;
        };
        if bin == kernel_core::branding::CLI_BIN {
            has_cli = true;
            continue;
        }
        if !matches!(
            bin,
            "cat" | "echo" | "printf" | "jq" | "head" | "tail" | "python" | "python3" | "set"
                | "export" | "unset" | "true" | "false"
        ) {
            return false;
        }
    }
    has_cli
}

fn is_read_only_sqlite(stage: &str) -> bool {
    let upper = stage.to_ascii_uppercase();
    let has_read = upper.contains("SELECT ")
        || upper.contains(".SCHEMA")
        || upper.contains(".TABLES")
        || upper.contains("PRAGMA ");
    let has_write = upper.contains("INSERT ")
        || upper.contains("UPDATE ")
        || upper.contains("DELETE ")
        || upper.contains("DROP ")
        || upper.contains("ALTER ")
        || upper.contains("CREATE ")
        || upper.contains("REPLACE ");
    has_read && !has_write
}

fn classify_special_bin(bin: &str, rest: &[&str], stage: &str) -> ToolTouchKind {
    const CURL_MUTATE: &[&str] = &[
        "-X", "--request", "-d", "--data", "--data-raw", "-F", "--form", "-T", "-o", "-O",
    ];
    const PKG_MUTATE: &[&str] = &[
        "install", "uninstall", "add", "remove", "build", "publish", "update", "upgrade",
    ];
    match bin {
        "git" if is_read_only_git_subcommand(rest) => ToolTouchKind::None,
        "git" if is_mutating_git_subcommand(rest) => ToolTouchKind::Mutation,
        "git" => ToolTouchKind::Exploration,
        "curl" => {
            if rest.iter().any(|t| CURL_MUTATE.contains(t)) {
                ToolTouchKind::Mutation
            } else {
                ToolTouchKind::None
            }
        }
        "launchctl" => {
            if rest.first().is_some_and(|s| matches!(*s, "list" | "print" | "print-disabled")) {
                ToolTouchKind::None
            } else {
                ToolTouchKind::Mutation
            }
        }
        "crontab" => {
            if rest.contains(&"-l") && !rest.iter().any(|s| matches!(*s, "-e" | "-r")) {
                ToolTouchKind::None
            } else {
                ToolTouchKind::Mutation
            }
        }
        "sqlite3" => {
            if is_read_only_sqlite(stage) {
                ToolTouchKind::None
            } else {
                ToolTouchKind::Mutation
            }
        }
        _ => {
            if rest.first().is_some_and(|s| PKG_MUTATE.contains(s)) {
                ToolTouchKind::Mutation
            } else {
                ToolTouchKind::Exploration
            }
        }
    }
}

fn classify_shell_stage(stage: &str) -> (ToolTouchKind, bool) {
    let Some((bin, rest)) = extract_stage_bin_and_args(stage) else {
        return (ToolTouchKind::None, false);
    };
    let kind = match bin {
        "ls" | "ll" | "pwd" | "cat" | "head" | "tail" | "wc" | "grep" | "egrep" | "fgrep"
        | "rg" | "ag" | "find" | "fd" | "stat" | "file" | "du" | "df" | "mount" | "which"
        | "whereis" | "type" | "echo" | "printf" | "env" | "printenv" | "whoami" | "id"
        | "uname" | "uptime" | "sw_vers" | "date" | "ps" | "pgrep" | "lsof" | "jq" | "cut"
        | "sort" | "uniq" | "tr" | "awk" | "sed" | "diff" | "cmp" | "shasum" | "sha256sum"
        | "md5" | "tree" | "realpath" | "dirname" | "basename" | "readlink" | "test" | "["
        | "true" | "false" | "set" | "export" | "unset" => ToolTouchKind::None,
        b if b == kernel_core::branding::CLI_BIN => ToolTouchKind::None,
        "rm" | "mv" | "cp" | "mkdir" | "rmdir" | "touch" | "chmod" | "chown" | "ln" | "tee"
        | "kill" | "pkill" | "killall" => ToolTouchKind::Mutation,
        "git" | "curl" | "launchctl" | "crontab" | "sqlite3" | "cargo" | "npm" | "pnpm"
        | "yarn" | "brew" | "pip" | "pip3" => classify_special_bin(bin, &rest, stage),
        _ => ToolTouchKind::Exploration,
    };
    (kind, true)
}

/// Classify a shell command into `None` (pure read-only or CLI control-plane),
/// `Exploration` (diagnostic/test/script without obvious writes), or `Mutation` (writes/edits).
pub fn classify_shell_command(cmd: &str) -> ToolTouchKind {
    let stripped = strip_heredocs(cmd);
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        return ToolTouchKind::Exploration;
    }
    if stripped.contains("sed -i") {
        return ToolTouchKind::Mutation;
    }
    let (pipelines, has_file_redirect) = split_shell_pipelines(trimmed);
    if has_file_redirect {
        return ToolTouchKind::Mutation;
    }
    let mut worst = ToolTouchKind::None;
    let mut saw_command = false;
    for stages in &pipelines {
        if is_cli_control_pipeline(stages) {
            saw_command = true;
            continue;
        }
        for stage in stages {
            let (kind, is_cmd) = classify_shell_stage(stage);
            if is_cmd {
                saw_command = true;
            }
            match (worst, kind) {
                (ToolTouchKind::Mutation, _) | (_, ToolTouchKind::Mutation) => {
                    worst = ToolTouchKind::Mutation;
                }
                (ToolTouchKind::Exploration, _) | (_, ToolTouchKind::Exploration) => {
                    worst = ToolTouchKind::Exploration;
                }
                _ => {}
            }
        }
    }
    if !saw_command {
        return ToolTouchKind::Exploration;
    }
    worst
}

/// Conservative heuristic classifying purely observational shell commands & CLI control-plane
/// commands (including heredoc payloads) as read-only so Stop hooks do not falsely count them
/// as modified workspace items.
pub fn is_read_only_shell_command(cmd: &str) -> bool {
    classify_shell_command(cmd) == ToolTouchKind::None
}

fn first_git_subcommand<'a>(args: &[&'a str]) -> Option<&'a str> {
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i];
        if a == "-C" || a == "--git-dir" || a == "--work-tree" {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        return Some(a);
    }
    None
}

fn is_mutating_git_subcommand(args: &[&str]) -> bool {
    const MUTATING: &[&str] = &[
        "add",
        "commit",
        "push",
        "pull",
        "merge",
        "rebase",
        "checkout",
        "switch",
        "reset",
        "stash",
        "cherry-pick",
        "apply",
        "rm",
        "mv",
        "clean",
    ];
    first_git_subcommand(args).is_some_and(|a| MUTATING.contains(&a))
}

fn is_read_only_git_subcommand(args: &[&str]) -> bool {
    first_git_subcommand(args).is_some_and(|a| {
        matches!(
            a,
            "status"
                | "log"
                | "diff"
                | "show"
                | "branch"
                | "remote"
                | "rev-parse"
                | "ls-files"
                | "ls-tree"
                | "ls-remote"
                | "describe"
                | "tag"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_utf8_heredoc_line_preserving_multibyte_escapes() {
        let mut delims = Vec::new();
        let stripped = strip_heredoc_markers_on_line("echo \"\\αβ\" 'テスト'", &mut delims);
        assert_eq!(stripped, "echo \"\\αβ\" 'テスト'");
        assert!(delims.is_empty());
    }
}
