use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use super::error::BackupError;
use super::models::{BackupSettings, FinishedRun, Trigger};
use crate::errors::{AppError, DbResult};

pub async fn load_settings(db: impl PgExecutor<'_>) -> Result<BackupSettings, AppError> {
    sqlx::query_as("SELECT enabled, days, time, keep_count, include_music, include_recordings FROM backup_settings WHERE id = 1")
        .fetch_one(db)
        .await
        .db_error("failed to load the backup settings")
}

pub async fn save_settings(db: impl PgExecutor<'_>, settings: &BackupSettings) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE backup_settings SET enabled = $1, days = $2, time = $3, keep_count = $4, include_music = $5, include_recordings = $6, \
         schedule_changed_at = CASE WHEN (enabled, days, time) IS DISTINCT FROM ($1, $2, $3) THEN $7 ELSE schedule_changed_at END \
         WHERE id = 1",
    )
    .bind(settings.enabled)
    .bind(&settings.days)
    .bind(settings.time)
    .bind(settings.keep_count)
    .bind(settings.include_music)
    .bind(settings.include_recordings)
    .bind(Utc::now())
    .execute(db)
    .await
    .db_error("failed to save the backup settings")?;
    Ok(())
}

/// Scheduled times up to this one need no backup any more: the last one
/// started then, or the schedule is newer.
pub async fn schedule_done_until(db: &PgPool) -> Result<DateTime<Utc>, AppError> {
    // GREATEST ignores NULL.
    sqlx::query_scalar(
        "SELECT GREATEST(schedule_changed_at, (SELECT MAX(started_at) FROM backup_runs WHERE trigger = 'schedule')) \
         FROM backup_settings WHERE id = 1",
    )
    .fetch_one(db)
    .await
    .db_error("failed to load the last scheduled backup")
}

pub async fn insert_run(db: &PgPool, id: Uuid, trigger: Trigger, started_at: DateTime<Utc>) -> Result<(), AppError> {
    sqlx::query("INSERT INTO backup_runs (id, trigger, started_at) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(trigger)
        .bind(started_at)
        .execute(db)
        .await
        .db_error("failed to record a backup")?;
    Ok(())
}

pub async fn finish_run(db: &PgPool, id: Uuid, result: Result<(&str, u64), &BackupError>) -> Result<(), AppError> {
    let (state, file_name, bytes) = match result {
        Ok((file_name, bytes)) => ("completed", Some(file_name), bytes as i64),
        Err(_) => ("failed", None, 0),
    };
    sqlx::query(
        "UPDATE backup_runs SET state = $2, file_name = $3, bytes = $4, error = $5, error_code = $6, finished_at = $7 WHERE id = $1",
    )
    .bind(id)
    .bind(state)
    .bind(file_name)
    .bind(bytes)
    .bind(result.err().map(ToString::to_string))
    .bind(result.err().map(BackupError::code))
    .bind(Utc::now())
    .execute(db)
    .await
    .db_error("failed to record a backup")?;
    Ok(())
}

/// Closes what a crash before `since` left open.
pub async fn close_interrupted(db: &PgPool, since: DateTime<Utc>) -> Result<u64, AppError> {
    let error = BackupError::Interrupted;
    let closed = sqlx::query(
        "UPDATE backup_runs SET state = 'failed', error = $2, error_code = $3, finished_at = NOW() \
         WHERE state = 'running' AND started_at < $1",
    )
    .bind(since)
    .bind(error.to_string())
    .bind(error.code())
    .execute(db)
    .await
    .db_error("failed to close interrupted backups")?;
    Ok(closed.rows_affected())
}

/// Records a restore, also over an earlier result of the same one.
pub async fn save_restore(conn: &mut PgConnection, run: &FinishedRun) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO backup_runs (id, trigger, state, file_name, error, error_code, started_at, finished_at) \
         VALUES ($1, 'restore', $2, $3, $4, $5, $6, $6) \
         ON CONFLICT (id) DO UPDATE SET state = EXCLUDED.state, error = EXCLUDED.error, error_code = EXCLUDED.error_code, \
         finished_at = EXCLUDED.finished_at",
    )
    .bind(run.id)
    .bind(&run.state)
    .bind(&run.file_name)
    .bind(&run.error)
    .bind(&run.error_code)
    .bind(run.finished_at)
    .execute(conn)
    .await?;
    Ok(())
}

/// Whether the activity log has the accepted request of a restore.
pub async fn restore_is_logged(db: &PgPool, since: DateTime<Utc>) -> Result<bool, AppError> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM audit_log WHERE created_at >= $1 AND route = $2 AND status = 202)")
        .bind(since)
        .bind(super::RESTORE_ROUTE)
        .fetch_one(db)
        .await
        .db_error("failed to look for a restore in the activity log")
}

pub async fn last_run(db: &PgPool, restores: bool) -> Result<Option<FinishedRun>, AppError> {
    sqlx::query_as(
        "SELECT id, state, file_name, error, error_code, finished_at FROM backup_runs \
         WHERE finished_at IS NOT NULL AND (trigger = 'restore') = $1 ORDER BY finished_at DESC LIMIT 1",
    )
    .bind(restores)
    .fetch_optional(db)
    .await
    .db_error("failed to load the last backup")
}

/// File names of scheduled backups, newest first.
pub async fn scheduled_files(db: &PgPool) -> Result<Vec<String>, AppError> {
    sqlx::query_scalar("SELECT file_name FROM backup_runs WHERE trigger = 'schedule' AND file_name IS NOT NULL ORDER BY started_at DESC")
        .fetch_all(db)
        .await
        .db_error("failed to list scheduled backups")
}

/// Notes that a file is gone. A file uploaded later under the same name is
/// then not taken for a scheduled one.
pub async fn forget_file(db: &PgPool, file_name: &str) -> Result<(), AppError> {
    sqlx::query("UPDATE backup_runs SET file_name = NULL WHERE file_name = $1 AND trigger <> 'restore'")
        .bind(file_name)
        .execute(db)
        .await
        .db_error("failed to record the deletion of a backup")?;
    Ok(())
}

/// Deletes old entries that no file belongs to.
pub async fn prune_runs(db: &PgPool) -> Result<(), AppError> {
    sqlx::query(
        "DELETE FROM backup_runs WHERE started_at < NOW() - INTERVAL '90 days' AND state <> 'running' \
         AND (file_name IS NULL OR trigger = 'restore')",
    )
    .execute(db)
    .await
    .db_error("failed to delete old backup entries")?;
    Ok(())
}
