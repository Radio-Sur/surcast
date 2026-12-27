use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use super::models::{ProgramFile, ProgramSettings};
use crate::errors::{AppError, DbResult};
use crate::live::repository::PARTIAL_SUFFIX;

const SETTINGS_COLUMNS: &str = "enabled, format, bitrate_kbps, segment_minutes, keep_days, max_gb";
const FILE_COLUMNS: &str = "id, station_id, path, format, started_at, ended_at, bytes, missing_ms, error";

pub(super) async fn load_settings(db: &PgPool, station_id: Uuid) -> Result<ProgramSettings, AppError> {
    sqlx::query_as(&format!(
        "SELECT {SETTINGS_COLUMNS} FROM station_program_recording_settings WHERE station_id = $1"
    ))
    .bind(station_id)
    .fetch_optional(db)
    .await
    .db_error("failed to load the settings of program recordings")
    .map(Option::unwrap_or_default)
}

pub(super) async fn save_settings(db: &PgPool, station_id: Uuid, settings: &ProgramSettings) -> Result<(), AppError> {
    sqlx::query(&format!(
        "INSERT INTO station_program_recording_settings (station_id, {SETTINGS_COLUMNS}) VALUES ($1, $2, $3, $4, $5, $6, $7) \
         ON CONFLICT (station_id) DO UPDATE SET (updated_at, {SETTINGS_COLUMNS}) = (NOW(), $2, $3, $4, $5, $6, $7)"
    ))
    .bind(station_id)
    .bind(settings.enabled)
    .bind(settings.format)
    .bind(settings.bitrate_kbps)
    .bind(settings.segment_minutes)
    .bind(settings.keep_days)
    .bind(settings.max_gb)
    .execute(db)
    .await
    .db_error("failed to save the settings of program recordings")?;
    Ok(())
}

/// Adds a file or replaces what is known about it.
pub(super) async fn save(db: &PgPool, file: &ProgramFile) -> Result<(), AppError> {
    sqlx::query(&format!(
        "INSERT INTO station_program_recordings ({FILE_COLUMNS}) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
         ON CONFLICT (id) DO UPDATE SET path = $3, ended_at = $6, bytes = $7, missing_ms = $8, error = $9"
    ))
    .bind(file.id)
    .bind(file.station_id)
    .bind(&file.path)
    .bind(file.format)
    .bind(file.started_at)
    .bind(file.ended_at)
    .bind(file.bytes)
    .bind(file.missing_ms)
    .bind(&file.error)
    .execute(db)
    .await
    .db_error("failed to save a program recording")?;
    Ok(())
}

/// How far a file has grown that is still being written.
pub(super) async fn save_size(db: &PgPool, id: Uuid, bytes: i64) -> Result<(), AppError> {
    sqlx::query("UPDATE station_program_recordings SET bytes = $2 WHERE id = $1 AND ended_at IS NULL")
        .bind(id)
        .bind(bytes)
        .execute(db)
        .await
        .db_error("failed to save the size of a program recording")?;
    Ok(())
}

pub(super) async fn forget(db: &PgPool, id: Uuid) -> Result<(), AppError> {
    sqlx::query("DELETE FROM station_program_recordings WHERE id = $1")
        .bind(id)
        .execute(db)
        .await
        .db_error("failed to forget a program recording")?;
    Ok(())
}

pub(super) async fn find(db: &PgPool, station_id: Uuid, id: Uuid) -> Result<Option<ProgramFile>, AppError> {
    sqlx::query_as(&format!(
        "SELECT {FILE_COLUMNS} FROM station_program_recordings WHERE station_id = $1 AND id = $2"
    ))
    .bind(station_id)
    .bind(id)
    .fetch_optional(db)
    .await
    .db_error("failed to look up a program recording")
}

/// Files that begin within a period, from its first moment to before its last.
pub(super) type Period = Option<(DateTime<Utc>, DateTime<Utc>)>;

const IN_PERIOD: &str = "station_id = $1 AND ($2::timestamptz IS NULL OR started_at >= $2) \
                         AND ($3::timestamptz IS NULL OR started_at < $3)";

pub(super) async fn list(db: &PgPool, station_id: Uuid, period: Period, limit: i64, offset: i64) -> Result<Vec<ProgramFile>, AppError> {
    sqlx::query_as(&format!(
        "SELECT {FILE_COLUMNS} FROM station_program_recordings WHERE {IN_PERIOD} ORDER BY started_at DESC, id LIMIT $4 OFFSET $5"
    ))
    .bind(station_id)
    .bind(period.map(|(from, _)| from))
    .bind(period.map(|(_, to)| to))
    .bind(limit)
    .bind(offset)
    .fetch_all(db)
    .await
    .db_error("failed to list program recordings")
}

pub(super) async fn count(db: &PgPool, station_id: Uuid, period: Period) -> Result<i64, AppError> {
    sqlx::query_scalar(&format!("SELECT COUNT(*) FROM station_program_recordings WHERE {IN_PERIOD}"))
        .bind(station_id)
        .bind(period.map(|(from, _)| from))
        .bind(period.map(|(_, to)| to))
        .fetch_one(db)
        .await
        .db_error("failed to count program recordings")
}

pub(super) async fn used_bytes(db: &PgPool, station_id: Uuid) -> Result<i64, AppError> {
    sqlx::query_scalar("SELECT COALESCE(SUM(bytes), 0)::bigint FROM station_program_recordings WHERE station_id = $1")
        .bind(station_id)
        .fetch_one(db)
        .await
        .db_error("failed to sum up program recordings")
}

/// Finished files beyond a limit: too old, or too much together with every
/// newer one. The file that is being written counts, but is never returned.
pub(super) async fn find_surplus(db: &PgPool, station_id: Uuid, keep_days: i32, max_bytes: i64) -> Result<Vec<(Uuid, String)>, AppError> {
    sqlx::query_as(
        "SELECT id, path FROM ( \
             SELECT id, path, started_at, ended_at, SUM(bytes) OVER (ORDER BY started_at DESC, id) AS together \
             FROM station_program_recordings WHERE station_id = $1 \
         ) files \
         WHERE ended_at IS NOT NULL \
           AND (($2 > 0 AND ended_at < NOW() - make_interval(days => $2)) OR ($3 > 0 AND together > $3)) \
         ORDER BY started_at",
    )
    .bind(station_id)
    .bind(keep_days)
    .bind(max_bytes)
    .fetch_all(db)
    .await
    .db_error("failed to list surplus program recordings")
}

/// Files that were not finished properly, because the server stopped.
pub(super) async fn find_unfinished(db: &PgPool) -> Result<Vec<ProgramFile>, AppError> {
    sqlx::query_as(&format!(
        "SELECT {FILE_COLUMNS} FROM station_program_recordings WHERE ended_at IS NULL OR right(path, length($1)) = $1"
    ))
    .bind(PARTIAL_SUFFIX)
    .fetch_all(db)
    .await
    .db_error("failed to list unfinished program recordings")
}

pub(super) async fn stations(db: &PgPool) -> Result<Vec<Uuid>, AppError> {
    sqlx::query_scalar("SELECT id FROM stations")
        .fetch_all(db)
        .await
        .db_error("failed to list stations")
}

pub(super) async fn paths(db: &PgPool, station_id: Uuid) -> Result<Vec<String>, AppError> {
    sqlx::query_scalar("SELECT path FROM station_program_recordings WHERE station_id = $1")
        .bind(station_id)
        .fetch_all(db)
        .await
        .db_error("failed to list the files of program recordings")
}
