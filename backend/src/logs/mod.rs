//! Logs in the panel: messages of the backend and of Icecast, and who changed
//! what.

pub mod audit;

use std::sync::Arc;

use axum::Router;
use tracing_subscriber::EnvFilter;

use crate::api::AppState;
use crate::config::Config;

pub fn routes() -> Router<AppState> {
    Router::new()
}

/// Recent messages of the backend.
pub struct LogStore {}

impl LogStore {
    /// Keeps nothing on disk and does not listen to `tracing`.
    pub fn detached() -> Arc<Self> {
        Arc::new(Self {})
    }
}

/// Installs the global subscriber: console output and the log of the panel.
pub fn init(_config: &Config) -> Arc<LogStore> {
    // Console shows info+ by default; debug stays opt-in via RUST_LOG
    // (e.g. RUST_LOG=surcast_backend=debug,tower_http=debug).
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("surcast_backend=info,tower_http=warn"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
    LogStore::detached()
}
