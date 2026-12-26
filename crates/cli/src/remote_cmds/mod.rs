mod actions;
mod qr;
mod tailscale;

#[cfg(test)]
mod tests;

use clap::Subcommand;

pub use actions::run_remote_action;
pub use qr::render_terminal_qr;
pub use tailscale::{
    build_remote_snippets, default_tailscale_candidates, inspect_tailscale_node,
    legacy_allowed_hosts_overlap, parse_tailscale_status_json, probe_tailscale_binary_in,
    TailscaleNodeInfo,
};

#[derive(Subcommand, Debug, Clone)]
pub enum RemoteAction {
    /// Manage local Tailscale Serve (auto L7 HTTPS or zero-CT L4 TCP over WireGuard)
    Tailscale {
        #[command(subcommand)]
        action: TailscaleAction,
    },
    /// Mint a 60-second single-use QR pairing link for iPad / iPhone Workbench login
    Pair {
        /// Pairing link TTL in seconds (clamped to 15..=300, default: 60)
        #[arg(long, default_value_t = 60)]
        ttl: u64,
        /// Explicit base URL override (default: active remote URL or http://127.0.0.1:<port>)
        #[arg(long)]
        url: Option<String>,
        /// Skip rendering the terminal QR code
        #[arg(long)]
        no_qr: bool,
        /// Output structured JSON instead of human-readable text + QR
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug, Clone)]
pub enum TailscaleAction {
    /// Enable Tailscale Serve for local Chaosfold Workbench and write run/remote.state.json
    On {
        /// Mode: `auto` (HTTPS if CertDomains ready, else TCP), `https`, or `tcp`
        #[arg(long, default_value = "auto")]
        mode: String,
        /// Override local Chaosfold HTTP port (default: config.toml http_port)
        #[arg(long)]
        port: Option<u16>,
        /// Output structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Disable Chaosfold's managed Tailscale Serve rule and clear run/remote.state.json
    Off {
        /// Output structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Inspect managed Tailscale status, active URL, and routing / split-DNS guidance
    Status {
        /// Output structured JSON
        #[arg(long)]
        json: bool,
    },
}
