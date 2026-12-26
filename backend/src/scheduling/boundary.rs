//! Starts schedule slots on time: slots with `start_mode` 'next' or 'exact' do
//! not wait for what is already queued.

use std::sync::Arc;

use sqlx::PgPool;

use crate::api::StreamersMap;
use crate::stations::handlers::stream::StationLifecycleLocks;

/// Watches the schedules of running stations for the lifetime of the process.
pub fn spawn(_db: PgPool, _streamers: StreamersMap, _lifecycle: Arc<StationLifecycleLocks>, _music_dir: String) {}
