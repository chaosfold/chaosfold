pub(crate) static CLOUD_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

mod analytical_cov;
mod core_state_security_ui_cov;
mod daemon_lifecycle_cov;
mod dream_and_transcripts_cov;
mod external_assets_cov;
mod handlers_cov;
mod reflection_cov;
mod skill_and_data_cov;
mod core_api_e2e;
