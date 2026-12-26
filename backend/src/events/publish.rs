//! Turns state changes from all over the backend into events.

use std::sync::Arc;

use sqlx::PgPool;

use super::EventBus;
use crate::api::StreamersMap;
use crate::listeners::ListenersState;
use crate::stations::handlers::stream::StationLifecycleLocks;

pub struct Sources {
    pub db: PgPool,
    pub streamers: StreamersMap,
    pub lifecycle: Arc<StationLifecycleLocks>,
    pub listeners: Arc<ListenersState>,
}

/// Watches the sources for the lifetime of the process.
pub fn spawn(_sources: Sources, _events: Arc<EventBus>) {}
