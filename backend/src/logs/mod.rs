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
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::Interest;
use tracing::{Event, Metadata};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::{Context, Filter, SubscriberExt};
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
        .with(PanelLayer(logs.clone()).with_filter(AskAlways(filter)))
        .with(fmt::layer().with_filter(AskAlways(default_filter())))
        .init();
    logs
}

/// Has the filter asked for every message, also where the answer never changes.
///
/// `log::log_enabled!`, which sqlx calls for every notice of the database,
/// leaves its answer behind in the thread. A message that skips the question
/// would inherit it and be lost.
struct AskAlways<F>(F);

impl<S, F: Filter<S>> Filter<S> for AskAlways<F> {
    fn enabled(&self, metadata: &Metadata<'_>, context: &Context<'_, S>) -> bool {
        self.0.enabled(metadata, context)
    }

    fn callsite_enabled(&self, metadata: &'static Metadata<'static>) -> Interest {
        let interest = self.0.callsite_enabled(metadata);
        if interest.is_always() {
            Interest::sometimes()
        } else {
            interest
        }
    }

    fn event_enabled(&self, event: &Event<'_>, context: &Context<'_, S>) -> bool {
        self.0.event_enabled(event, context)
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        self.0.max_level_hint()
    }

    fn on_new_span(&self, attributes: &Attributes<'_>, id: &Id, context: Context<'_, S>) {
        self.0.on_new_span(attributes, id, context);
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, context: Context<'_, S>) {
        self.0.on_record(id, values, context);
    }

    fn on_enter(&self, id: &Id, context: Context<'_, S>) {
        self.0.on_enter(id, context);
    }

    fn on_exit(&self, id: &Id, context: Context<'_, S>) {
        self.0.on_exit(id, context);
    }

    fn on_close(&self, id: Id, context: Context<'_, S>) {
        self.0.on_close(id, context);
    }
}

/// Info and above by default; debug stays opt-in via RUST_LOG
/// (e.g. RUST_LOG=surcast_backend=debug,tower_http=debug).
fn default_filter() -> EnvFilter {
    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("surcast_backend=info,tower_http=warn"))
}
