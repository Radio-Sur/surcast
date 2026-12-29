//! Server-wide settings: how long statistics, recordings and logs are kept.

pub mod handlers;

use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::errors::{AppError, DbResult};
use crate::logs::{LogStore, Source};

/// A hundred years; more overflows the dates of PostgreSQL.
pub(crate) const MAX_DAYS: i32 = 36_500;

/// Retention periods in days. 0 keeps the data forever.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct SystemSettings {
    pub play_history_days: i32,
    pub listener_stats_days: i32,
    pub recordings_days: i32,
    /// Who changed what.
    pub audit_log_days: i32,
    /// Messages of the backend and of Icecast.
    pub log_days: i32,
}

impl SystemSettings {
    fn validate(&self) -> Result<(), AppError> {
        let periods = [
            self.play_history_days,
            self.listener_stats_days,
            self.recordings_days,
            self.audit_log_days,
            self.log_days,
        ];
        if periods.iter().all(|days| (0..=MAX_DAYS).contains(days)) {
            Ok(())
        } else {
            Err(AppError::bad_request(format!("Retention periods must be between 0 and {MAX_DAYS} days")).with_code("RETENTION_INVALID"))
        }
    }
}

pub async fn load<'e>(db: impl sqlx::PgExecutor<'e>) -> Result<SystemSettings, AppError> {
    sqlx::query_as(
        "SELECT play_history_days, listener_stats_days, recordings_days, audit_log_days, log_days FROM system_settings WHERE id = 1",
    )
    .fetch_one(db)
    .await
    .db_error("failed to load system settings")
}

async fn save(db: &PgPool, settings: &SystemSettings) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE system_settings SET play_history_days = $1, listener_stats_days = $2, recordings_days = $3, \
         audit_log_days = $4, log_days = $5, updated_at = NOW() WHERE id = 1",
    )
    .bind(settings.play_history_days)
    .bind(settings.listener_stats_days)
    .bind(settings.recordings_days)
    .bind(settings.audit_log_days)
    .bind(settings.log_days)
    .execute(db)
    .await
    .db_error("failed to save system settings")?;
    Ok(())
}

#[derive(Debug, Default, Serialize, sqlx::FromRow)]
struct TableUsage {
    rows: i64,
    /// Including indexes.
    bytes: i64,
}

#[derive(Debug, Default, Serialize, sqlx::FromRow)]
struct FilesUsage {
    files: i64,
    bytes: i64,
}

/// What the retention periods apply to.
#[derive(Debug, Serialize)]
struct Usage {
    play_history: TableUsage,
    listener_stats: TableUsage,
    recordings: FilesUsage,
    audit_log: TableUsage,
    logs: FilesUsage,
}

/// Above this many rows PostgreSQL's own estimate is good enough.
const COUNTED_ROWS: i64 = 100_000;

async fn table_usage(db: &PgPool, table: &'static str) -> Result<TableUsage, AppError> {
    let mut usage: TableUsage = sqlx::query_as(
        "SELECT reltuples::bigint AS rows, pg_total_relation_size(oid)::bigint AS bytes FROM pg_class WHERE oid = $1::text::regclass",
    )
    .bind(table)
    .fetch_one(db)
    .await
    .db_error("failed to read a table size")?;
    if usage.rows < COUNTED_ROWS {
        usage.rows = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(db)
            .await
            .db_error("failed to count rows")?;
    }
    Ok(usage)
}

fn logs_usage(logs: &LogStore) -> FilesUsage {
    // An unreadable directory is reported where the logs are shown.
    let files = Source::ALL.into_iter().flat_map(|source| logs.files(source).unwrap_or_default());
    files.fold(FilesUsage::default(), |usage, file| FilesUsage {
        files: usage.files + 1,
        bytes: usage.bytes + file.bytes as i64,
    })
}

async fn usage(db: &PgPool, logs: &LogStore) -> Result<Usage, AppError> {
    // One retention period covers samples and connections.
    let samples = table_usage(db, "listener_stats").await?;
    let sessions = table_usage(db, "listener_sessions").await?;
    Ok(Usage {
        play_history: table_usage(db, "play_history").await?,
        listener_stats: TableUsage {
            rows: samples.rows + sessions.rows,
            bytes: samples.bytes + sessions.bytes,
        },
        recordings: sqlx::query_as(
            "SELECT COUNT(*) AS files, COALESCE(SUM(recording_bytes), 0)::bigint AS bytes FROM live_broadcasts \
             WHERE recording_path IS NOT NULL",
        )
        .fetch_one(db)
        .await
        .db_error("failed to sum up recordings")?,
        audit_log: table_usage(db, "audit_log").await?,
        logs: logs_usage(logs),
    })
}
