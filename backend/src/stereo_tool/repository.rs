use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::errors::{AppError, DbResult};

#[derive(sqlx::FromRow)]
pub(super) struct ToolSettings {
    pub license_key: String,
    pub key_rejected: bool,
    pub version: String,
    pub installed_at: Option<DateTime<Utc>>,
}

pub(super) async fn settings(db: &PgPool) -> Result<ToolSettings, AppError> {
    sqlx::query_as("SELECT license_key, key_rejected, version, installed_at FROM stereo_tool_settings")
        .fetch_one(db)
        .await
        .db_error("failed to read the Stereo Tool settings")
}

pub(super) async fn set_license_key(db: &PgPool, license_key: &str) -> Result<(), AppError> {
    sqlx::query("UPDATE stereo_tool_settings SET license_key = $1, key_rejected = false")
        .bind(license_key)
        .execute(db)
        .await
        .db_error("failed to save the Stereo Tool licence key")?;
    Ok(())
}

pub(super) async fn set_installed(db: &PgPool, version: &str, key_rejected: bool) -> Result<(), AppError> {
    sqlx::query("UPDATE stereo_tool_settings SET version = $1, key_rejected = $2, installed_at = NOW()")
        .bind(version)
        .bind(key_rejected)
        .execute(db)
        .await
        .db_error("failed to save the version of Stereo Tool")?;
    Ok(())
}

pub(super) async fn set_removed(db: &PgPool) -> Result<(), AppError> {
    sqlx::query("UPDATE stereo_tool_settings SET version = '', key_rejected = false, installed_at = NULL")
        .execute(db)
        .await
        .db_error("failed to save the removal of Stereo Tool")?;
    Ok(())
}

#[derive(sqlx::FromRow)]
pub(super) struct StationSettings {
    pub enabled: bool,
    pub preset_name: String,
    /// When something was changed last.
    pub updated_at: DateTime<Utc>,
}

/// The defaults for a station without a row.
pub(super) async fn station(db: &PgPool, station_id: Uuid) -> Result<StationSettings, AppError> {
    sqlx::query_as(
        "SELECT COALESCE(tool.enabled, false) AS enabled, COALESCE(tool.preset_name, '') AS preset_name,
                COALESCE(tool.updated_at, station.created_at) AS updated_at
         FROM stations station LEFT JOIN station_stereo_tool tool ON tool.station_id = station.id
         WHERE station.id = $1",
    )
    .bind(station_id)
    .fetch_optional(db)
    .await
    .db_error("failed to read the Stereo Tool settings of a station")?
    .ok_or_else(|| AppError::not_found("Station not found".into()))
}

/// Without a change the time stays, so a running program is not restarted.
pub(super) async fn set_enabled(db: &PgPool, station_id: Uuid, enabled: bool) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO station_stereo_tool AS tool (station_id, enabled) VALUES ($1, $2)
         ON CONFLICT (station_id) DO UPDATE SET enabled = $2, updated_at = NOW() WHERE tool.enabled <> $2",
    )
    .bind(station_id)
    .bind(enabled)
    .execute(db)
    .await
    .db_error("failed to save the Stereo Tool settings of a station")?;
    Ok(())
}

pub(super) async fn set_preset(db: &PgPool, station_id: Uuid, preset_name: &str) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO station_stereo_tool (station_id, preset_name) VALUES ($1, $2)
         ON CONFLICT (station_id) DO UPDATE SET preset_name = $2, updated_at = NOW()",
    )
    .bind(station_id)
    .bind(preset_name)
    .execute(db)
    .await
    .db_error("failed to save the Stereo Tool preset of a station")?;
    Ok(())
}
