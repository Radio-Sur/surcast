//! Webhooks: tell other services about events.

mod handlers;
mod message;
mod models;
mod repository;
mod sender;
mod target;
#[cfg(test)]
mod tests;
mod worker;

use std::sync::Arc;

use axum::routing::{get, post, put};
use axum::Router;
use sqlx::PgPool;

use crate::api::AppState;
use crate::events::EventBus;
pub(crate) use models::{ConfigChanges, Kind, SaveWebhookRequest};
pub(crate) use repository::insert;

/// Webhooks of a station and of the whole server differ only in their address.
pub fn routes() -> Router<AppState> {
    ["/api/stations/{id}/webhooks", "/api/admin/webhooks"]
        .into_iter()
        .fold(Router::new(), |router, base| {
            router
                .route(base, get(handlers::list).post(handlers::create))
                .route(&format!("{base}/preview"), post(handlers::preview))
                .route(&format!("{base}/{{webhook_id}}"), put(handlers::update).delete(handlers::delete))
                .route(&format!("{base}/{{webhook_id}}/test"), post(handlers::test))
                .route(&format!("{base}/{{webhook_id}}/deliveries"), get(handlers::list_deliveries))
        })
}

/// Delivers events for the lifetime of the process.
pub fn spawn(db: PgPool, events: Arc<EventBus>) {
    worker::Worker::new(db, sender::shared()).start(&events);
}
