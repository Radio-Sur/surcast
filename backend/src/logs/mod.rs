//! Logs in the panel: messages of the backend and of Icecast, and who changed
//! what.

pub mod audit;
mod entry;
mod files;
mod handlers;
pub mod icecast;
mod layer;
mod level;
mod mask;
mod store;

use std::sync::Arc;

use axum::routing::get;
use axum::Router;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{fmt, reload, EnvFilter, Layer};

use crate::api::AppState;
use crate::config::Config;
use layer::PanelLayer;
use level::LevelControl;

pub use entry::{Entry, Level, Source};
pub use store::LogStore;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/logs", get(handlers::list))
        .route("/api/admin/logs/stream", get(handlers::stream))
        .route("/api/admin/logs/days", get(handlers::days))
        .route("/api/admin/logs/download", get(handlers::download))
        .route("/api/admin/logs/level", get(handlers::get_level).put(handlers::set_level))
        .merge(audit::routes())
}

/// Installs the global subscriber: console output and the log of the panel.
pub fn init(config: &Config) -> Arc<LogStore> {
    let (filter, handle) = reload::Layer::new(default_filter());
    let logs = Arc::new(LogStore::new(Some(config.log_dir.clone().into())).with_level(LevelControl::new(handle, default_filter)));
    tracing_subscriber::registry()
        .with(PanelLayer(logs.clone()).with_filter(filter))
        .with(fmt::layer().with_filter(default_filter()))
        .init();
    logs
}

/// Info and above by default; debug stays opt-in via RUST_LOG
/// (e.g. RUST_LOG=surcast_backend=debug,tower_http=debug).
fn default_filter() -> EnvFilter {
    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("surcast_backend=info,tower_http=warn"))
}
