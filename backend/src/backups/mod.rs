//! Backups of the database and the files, made in the panel or on a schedule.

use std::sync::Arc;

use axum::Router;
use sqlx::PgPool;

use crate::api::AppState;
use crate::config::Config;
use crate::events::EventBus;

pub fn routes() -> Router<AppState> {
    Router::new()
}

/// The one backup or restore that may run at a time.
pub struct BackupService {}

impl BackupService {
    pub fn new(_config: &Config) -> Arc<Self> {
        Arc::new(Self {})
    }
}

/// Applies a restore requested before the last shutdown. Must run before
/// anything else opens the database.
pub async fn restore_pending(_config: &Config) {}

/// Makes the scheduled backups for the lifetime of the process.
pub fn spawn_schedule(_db: PgPool, _backups: Arc<BackupService>, _events: Arc<EventBus>) {}
