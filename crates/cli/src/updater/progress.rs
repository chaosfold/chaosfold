use std::io::Write;

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

pub fn format_eta(secs: f64) -> String {
    let rounded = secs.max(0.0).round() as u64;
    if rounded >= 60 {
        format!("{}m{:02}s", rounded / 60, rounded % 60)
    } else {
        format!("{}s", rounded)
    }
}

pub fn format_download_progress(
    downloaded: u64,
    total: Option<u64>,
    elapsed_secs: f64,
    bar_width: usize,
) -> String {
    let rate = if elapsed_secs > 0.05 {
        downloaded as f64 / elapsed_secs
    } else {
        0.0
    };
    let rate_str = if rate > 0.0 {
        format!("{}/s", format_bytes(rate.round() as u64))
    } else {
        "-- B/s".to_string()
    };
    if let Some(tot) = total.filter(|&t| t > 0) {
        let frac = (downloaded as f64 / tot as f64).clamp(0.0, 1.0);
        let filled = ((frac * bar_width as f64).round() as usize).min(bar_width);
        let bar = format!("{}{}", "█".repeat(filled), "░".repeat(bar_width - filled));
        let eta_part = if rate > 0.0 && downloaded < tot {
            format!("  ETA {}", format_eta((tot - downloaded) as f64 / rate))
        } else {
            String::new()
        };
        format!(
            "[{}] {:5.1}%  {} / {}  {}{}",
            bar,
            frac * 100.0,
            format_bytes(downloaded),
            format_bytes(tot),
            rate_str,
            eta_part
        )
    } else {
        format!("{} downloaded  {}", format_bytes(downloaded), rate_str)
    }
}

pub fn should_emit_progress(
    is_tty: bool,
    downloaded: u64,
    total: Option<u64>,
    last_bytes: u64,
    since_last_ms: u128,
) -> bool {
    if downloaded <= last_bytes {
        return false;
    }
    if is_tty {
        return since_last_ms >= 80;
    }
    since_last_ms >= 2000
        || total.is_some_and(|t| t > 0 && downloaded.saturating_sub(last_bytes) * 5 >= t)
}

pub fn format_progress_frame(is_tty: bool, line: &str, finished: bool) -> String {
    if is_tty {
        if finished {
            format!("\r\x1b[2K  {}\n", line)
        } else {
            format!("\r\x1b[2K  {}", line)
        }
    } else {
        format!("  {}\n", line)
    }
}

pub fn format_progress_abort_newline(is_tty: bool, emitted: bool) -> &'static str {
    if is_tty && emitted {
        "\n"
    } else {
        ""
    }
}

pub(super) fn emit_status_line(msg: &str) {
    let mut err = std::io::stderr();
    let _ = writeln!(err, "{}", msg);
    let _ = err.flush();
}
