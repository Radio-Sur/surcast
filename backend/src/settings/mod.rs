//! Server-wide settings: how long statistics and recordings are kept.

use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::errors::{AppError, DbResult};

/// Retention periods in days. 0 keeps the data forever.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct SystemSettings {
    pub play_history_days: i32,
    pub listener_stats_days: i32,
    pub recordings_days: i32,
}

pub async fn load(db: &PgPool) -> Result<SystemSettings, AppError> {
    sqlx::query_as("SELECT play_history_days, listener_stats_days, recordings_days FROM system_settings WHERE id = 1")
        .fetch_one(db)
        .await
        .db_error("failed to load system settings")
}
