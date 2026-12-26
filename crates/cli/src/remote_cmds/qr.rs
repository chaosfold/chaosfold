use anyhow::Result;

/// Render a high-contrast, terminal-theme-independent QR code using 256-color full-cell
/// background blocks (`#000000` black on `#ffffff` white, 2 spaces per module, 2-module
/// quiet zone). Cell backgrounds fill the entire line height without horizontal cracks
/// on light or dark terminals regardless of font metrics or line spacing.
pub fn render_terminal_qr(url: &str) -> Result<String> {
    const BG_DARK: &str = "\x1b[48;5;16m";
    const BG_LIGHT: &str = "\x1b[48;5;231m";
    const RESET: &str = "\x1b[0m";
    const QUIET: usize = 2;

    let code = qrcode::QrCode::with_error_correction_level(url.as_bytes(), qrcode::EcLevel::L)?;
    let w = code.width();
    let colors = code.to_colors();
    let total = w + QUIET * 2;
    let mut lines = Vec::with_capacity(total);

    for row in 0..total {
        let mut line = String::with_capacity(total * 4 + 16);
        let mut cur_dark: Option<bool> = None;
        for col in 0..total {
            let is_dark = row >= QUIET
                && row < QUIET + w
                && col >= QUIET
                && col < QUIET + w
                && colors[(row - QUIET) * w + (col - QUIET)] == qrcode::Color::Dark;
            if cur_dark != Some(is_dark) {
                line.push_str(if is_dark { BG_DARK } else { BG_LIGHT });
                cur_dark = Some(is_dark);
            }
            line.push_str("  ");
        }
        line.push_str(RESET);
        lines.push(line);
    }
    Ok(lines.join("\n"))
}
