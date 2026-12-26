//! Webhooks: tell other services about events.

use std::sync::Arc;

use axum::Router;
use sqlx::PgPool;

use crate::api::AppState;
use crate::events::EventBus;

pub fn routes() -> Router<AppState> {
    Router::new()
}

/// Delivers events for the lifetime of the process.
pub fn spawn(_db: PgPool, _events: Arc<EventBus>) {}
