use super::ProjectUninstallOutcome;
use anyhow::Result;
use kernel_core::branding::{APP_NAME, CLI_INSTRUCTIONS, PLUGIN_NAME};
use serde_json::{Map, Value};
use std::fs;
use std::path::Path;

pub(super) fn write_if_changed(path: &Path, content: impl AsRef<[u8]>) -> Result<()> {
    let bytes = content.as_ref();
    if fs::read(path).ok().as_deref() == Some(bytes) {
        return Ok(());
    }
    kernel_core::atomic_fs::atomic_write_bytes_preserving_permissions(path, bytes)?;
    Ok(())
}

pub(super) fn write_pretty_json(path: &Path, value: &Value) -> Result<()> {
    let text = serde_json::to_string_pretty(value)?;
    write_if_changed(path, text)
}

pub(super) fn read_json_object_strict(path: &Path) -> Result<Map<String, Value>> {
    if !path.exists() {
        return Ok(Map::new());
    }
    let raw = fs::read_to_string(path)?;
    if raw.trim().is_empty() {
        return Ok(Map::new());
    }
    let val: Value = serde_json::from_str(&raw).map_err(|e| {
        anyhow::anyhow!(
            "refusing to modify malformed JSON at {}: {}",
            path.display(),
            e
        )
    })?;
    val.as_object()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("expected top-level JSON object at {}", path.display()))
}

fn shell_quote_arg(s: &str) -> String {
    if !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b':' | b'@')
        })
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

pub(super) fn hook_command(bin: &str, host: &str, event: &str, scope_id: Option<&str>) -> String {
    let quoted_bin = shell_quote_arg(bin.trim());
    match scope_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(scope) => format!(
            "{} hook {} {} --scope {}",
            quoted_bin,
            host,
            event,
            shell_quote_arg(scope)
        ),
        None => format!("{} hook {} {}", quoted_bin, host, event),
    }
}

pub(super) fn marked_instructions_block() -> (String, String, String) {
    let start_m = format!("<!-- {}:start -->", PLUGIN_NAME);
    let end_m = format!("<!-- {}:end -->", PLUGIN_NAME);
    let block = format!(
        "{0}\n## {1}\n{2}\n{3}\n",
        start_m, APP_NAME, CLI_INSTRUCTIONS, end_m
    );
    (start_m, end_m, block)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MarkerSpan {
    Absent,
    Unique(usize, usize),
    Malformed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContainerFrame {
    Blockquote,
    ListItem { width: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActiveFence {
    ch: u8,
    len: usize,
    depth: usize,
}

#[derive(Clone, Copy)]
struct LineCursor<'a> {
    raw: &'a str,
    pos: usize,
    col: usize,
    virtual_spaces: usize,
}

impl<'a> LineCursor<'a> {
    fn new(raw: &'a str) -> Self {
        Self {
            raw,
            pos: 0,
            col: 0,
            virtual_spaces: 0,
        }
    }

    fn leading_ws_cols(&self) -> (usize, &'a str) {
        let mut ws = self.virtual_spaces;
        let mut col = self.col + self.virtual_spaces;
        for (rel, &b) in self.raw.as_bytes()[self.pos..].iter().enumerate() {
            match b {
                b' ' => {
                    ws += 1;
                    col += 1;
                }
                b'\t' => {
                    let w = 4 - (col % 4);
                    ws += w;
                    col += w;
                }
                _ => return (ws, &self.raw[self.pos + rel..]),
            }
        }
        (ws, "")
    }

    fn skip_indent_up_to(&mut self, max_cols: usize) -> usize {
        let mut consumed = 0usize;
        if self.virtual_spaces > 0 {
            let take = self.virtual_spaces.min(max_cols);
            self.virtual_spaces -= take;
            self.col += take;
            consumed += take;
        }
        let bytes = self.raw.as_bytes();
        while consumed < max_cols && self.pos < bytes.len() {
            match bytes[self.pos] {
                b' ' => {
                    self.pos += 1;
                    self.col += 1;
                    consumed += 1;
                }
                b'\t' => {
                    let tab_w = 4 - (self.col % 4);
                    let rem = max_cols - consumed;
                    self.pos += 1;
                    if tab_w <= rem {
                        self.col += tab_w;
                        consumed += tab_w;
                    } else {
                        self.col += rem;
                        self.virtual_spaces = tab_w - rem;
                        consumed = max_cols;
                    }
                }
                _ => break,
            }
        }
        consumed
    }

    fn peel_blockquote(&mut self) -> bool {
        let mut tmp = *self;
        let (ws, rest) = tmp.leading_ws_cols();
        if ws > 3 || !rest.starts_with('>') {
            return false;
        }
        tmp.skip_indent_up_to(ws);
        tmp.pos += 1;
        tmp.col += 1;
        tmp.skip_indent_up_to(1);
        *self = tmp;
        true
    }

    fn peel_list_marker(&mut self) -> Option<usize> {
        let start_col = self.col;
        let mut tmp = *self;
        let (ws, rest) = tmp.leading_ws_cols();
        if ws > 3 || is_thematic_break(rest) {
            return None;
        }
        let rbytes = rest.as_bytes();
        let marker_len = if matches!(rbytes.first(), Some(b'-' | b'+' | b'*')) {
            1
        } else {
            let digits = rbytes.iter().take_while(|b| b.is_ascii_digit()).count();
            if digits == 0 || digits > 9 || !matches!(rbytes.get(digits), Some(b'.' | b')')) {
                return None;
            }
            digits + 1
        };
        tmp.skip_indent_up_to(ws);
        tmp.pos += marker_len;
        tmp.col += marker_len;
        if tmp.pos == tmp.raw.len() {
            *self = tmp;
            return Some((tmp.col - start_col) + 1);
        }
        let next = tmp.raw.as_bytes()[tmp.pos];
        if next != b' ' && next != b'\t' {
            return None;
        }
        let (after_ws, after_rest) = tmp.leading_ws_cols();
        if after_rest.is_empty() || after_ws >= 5 {
            tmp.skip_indent_up_to(1);
        } else {
            tmp.skip_indent_up_to(after_ws);
        }
        let width = tmp.col - start_col;
        *self = tmp;
        Some(width)
    }
}

fn is_thematic_break(rest: &str) -> bool {
    let Some(&ch) = rest.as_bytes().first() else {
        return false;
    };
    if !matches!(ch, b'-' | b'_' | b'*') {
        return false;
    }
    let mut count = 0usize;
    for &b in rest.as_bytes() {
        if b == ch {
            count += 1;
        } else if b != b' ' && b != b'\t' {
            return false;
        }
    }
    count >= 3
}

fn fence_delimiter_from_content(content: &str) -> Option<(u8, usize)> {
    let first = *content.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = content.bytes().take_while(|&b| b == first).count();
    if count < 3 {
        return None;
    }
    if first == b'`' && content[count..].contains('`') {
        return None;
    }
    Some((first, count))
}

fn match_open_containers<'a>(
    line_no_nl: &'a str,
    containers: &mut Vec<ContainerFrame>,
    active_fence: &mut Option<ActiveFence>,
) -> LineCursor<'a> {
    let mut cur = LineCursor::new(line_no_nl);
    let mut matched = 0usize;
    while matched < containers.len() {
        match containers[matched] {
            ContainerFrame::Blockquote => {
                if !cur.peel_blockquote() {
                    break;
                }
            }
            ContainerFrame::ListItem { width } => {
                let (ws, rest) = cur.leading_ws_cols();
                if rest.is_empty() {
                    cur.skip_indent_up_to(width);
                } else if ws >= width {
                    cur.skip_indent_up_to(width);
                } else {
                    break;
                }
            }
        }
        matched += 1;
    }
    if matched < containers.len() {
        containers.truncate(matched);
        if active_fence.is_some_and(|f| f.depth > matched) {
            *active_fence = None;
        }
    }
    cur
}

fn step_line_for_markers(
    line_no_nl: &str,
    containers: &mut Vec<ContainerFrame>,
    active_fence: &mut Option<ActiveFence>,
) -> bool {
    let mut cur = match_open_containers(line_no_nl, containers, active_fence);
    if let Some(f) = *active_fence {
        let (ws, rest) = cur.leading_ws_cols();
        if ws <= 3 {
            let count = rest.bytes().take_while(|&b| b == f.ch).count();
            if count >= f.len && rest[count..].trim().is_empty() {
                *active_fence = None;
            }
        }
        return true;
    }
    if !cur.leading_ws_cols().1.is_empty() {
        loop {
            if cur.peel_blockquote() {
                containers.push(ContainerFrame::Blockquote);
            } else if let Some(width) = cur.peel_list_marker() {
                containers.push(ContainerFrame::ListItem { width });
            } else {
                break;
            }
        }
        let (ws, rest) = cur.leading_ws_cols();
        if ws <= 3 {
            if let Some((ch, len)) = fence_delimiter_from_content(rest) {
                *active_fence = Some(ActiveFence {
                    ch,
                    len,
                    depth: containers.len(),
                });
                return true;
            }
        }
    }
    false
}

fn inspect_marker_span(existing: &str, start_marker: &str, end_marker: &str) -> MarkerSpan {
    let mut start_pos: Option<usize> = None;
    let mut end_pos: Option<usize> = None;
    let mut containers: Vec<ContainerFrame> = Vec::new();
    let mut active_fence: Option<ActiveFence> = None;
    let mut offset = 0usize;
    for raw_line in existing.split_inclusive('\n') {
        let line_no_nl = raw_line.trim_end_matches(['\r', '\n']);
        let handled = step_line_for_markers(line_no_nl, &mut containers, &mut active_fence);
        if !handled && containers.is_empty() {
            if line_no_nl.trim_end() == start_marker {
                if start_pos.is_some() {
                    return MarkerSpan::Malformed;
                }
                start_pos = Some(offset);
            } else if line_no_nl.trim_end() == end_marker {
                if end_pos.is_some() {
                    return MarkerSpan::Malformed;
                }
                end_pos = Some(offset + line_no_nl.len());
            }
        }
        offset += raw_line.len();
    }
    if active_fence.is_some() {
        return MarkerSpan::Malformed;
    }
    match (start_pos, end_pos) {
        (None, None) => MarkerSpan::Absent,
        (Some(s), Some(e)) if s < e => MarkerSpan::Unique(s, e),
        _ => MarkerSpan::Malformed,
    }
}

fn strip_marked_block(existing: &str, start_marker: &str, end_marker: &str) -> String {
    if let MarkerSpan::Unique(s, after) = inspect_marker_span(existing, start_marker, end_marker) {
        let prefix = existing[..s].trim_end_matches(['\r', '\n']);
        let suffix = existing[after..]
            .trim_start_matches(['\r', '\n'])
            .trim_end_matches(['\r', '\n']);
        return match (prefix.trim().is_empty(), suffix.trim().is_empty()) {
            (true, true) => String::new(),
            (false, true) => format!("{}\n", prefix),
            (true, false) => format!("{}\n", suffix),
            (false, false) => format!("{}\n\n{}\n", prefix, suffix),
        };
    }
    existing.to_string()
}

pub(super) fn remove_marked_block_from_file(
    path: &Path,
    start_marker: &str,
    end_marker: &str,
    out: &mut ProjectUninstallOutcome,
) -> Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    let existing = fs::read_to_string(path)?;
    let stripped = strip_marked_block(&existing, start_marker, end_marker);
    if stripped != existing {
        if stripped.trim().is_empty() {
            fs::remove_file(path)?;
            out.removed.push(path.to_path_buf());
        } else {
            write_if_changed(path, stripped)?;
            out.updated.push(path.to_path_buf());
        }
    }
    Ok(())
}

pub(super) fn upsert_marked_file(
    path: &Path,
    start_marker: &str,
    end_marker: &str,
    block: &str,
) -> Result<()> {
    if path.exists() {
        let existing = fs::read_to_string(path)?;
        match inspect_marker_span(&existing, start_marker, end_marker) {
            MarkerSpan::Unique(s, after) => {
                let mut next = String::new();
                next.push_str(&existing[..s]);
                next.push_str(block.trim_end());
                next.push_str(&existing[after..]);
                return write_if_changed(path, next);
            }
            MarkerSpan::Malformed => {
                anyhow::bail!(
                    "refusing to modify {}: malformed, reversed, orphan, or duplicate `{}` / `{}` markers",
                    path.display(),
                    start_marker,
                    end_marker
                );
            }
            MarkerSpan::Absent => {}
        }
        let sep = if existing.ends_with('\n') || existing.is_empty() {
            "\n"
        } else {
            "\n\n"
        };
        write_if_changed(path, format!("{}{}{}", existing, sep, block))?;
    } else {
        write_if_changed(path, block)?;
    }
    Ok(())
}
