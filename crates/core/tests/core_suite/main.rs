use std::sync::Mutex;

pub static ENV_LOCK: Mutex<()> = Mutex::new(());

pub fn restore_env(key: &str, val: Option<String>) {
    match val {
        Some(v) => std::env::set_var(key, v),
        None => std::env::remove_var(key),
    }
}

mod config_tests;
mod models_tests;
mod redact_ops_tests;
mod scope_tests;
mod skill_bundle_tests;
mod space_tests;
mod trace_sanitizer_tests;
mod vault_tests;
