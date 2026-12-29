use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::models::StationMastering;
use crate::errors::{AppError, DbResult};

/// The defaults for a station without a row.
pub(crate) async fn find(db: impl sqlx::PgExecutor<'_>, station_id: Uuid) -> Result<StationMastering, AppError> {
    sqlx::query_as(
        "SELECT COALESCE(m.enabled, false) AS enabled, COALESCE(m.preset, 'music_general') AS preset,
                COALESCE(m.settings, '{}') AS settings, COALESCE(m.scope, 'unmeasured') AS scope,
                s.loudness_enabled, s.loudness_target
         FROM stations s LEFT JOIN station_master_me m ON m.station_id = s.id
         WHERE s.id = $1",
    )
    .bind(station_id)
    .fetch_optional(db)
    .await
    .db_error("failed to read the mastering of a station")?
    .ok_or_else(|| AppError::not_found("Station not found".into()))
}

/// Turns Stereo Tool off when this is turned on.
pub(crate) async fn save(conn: &mut PgConnection, station_id: Uuid, station: &StationMastering) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO station_master_me (station_id, enabled, preset, settings, scope) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (station_id) DO UPDATE SET enabled = $2, preset = $3, settings = $4, scope = $5",
    )
    .bind(station_id)
    .bind(station.enabled)
    .bind(&station.preset)
    .bind(&station.settings)
    .bind(station.scope)
    .execute(&mut *conn)
    .await
    .db_error("failed to save the mastering of a station")?;
    if station.enabled {
        sqlx::query("UPDATE station_stereo_tool SET enabled = false, updated_at = NOW() WHERE station_id = $1 AND enabled")
            .bind(station_id)
            .execute(conn)
            .await
            .db_error("failed to turn off Stereo Tool")?;
    }
    Ok(())
}

pub(crate) async fn turn_off(db: &PgPool, station_id: Uuid) -> Result<(), AppError> {
    sqlx::query("UPDATE station_master_me SET enabled = false WHERE station_id = $1 AND enabled")
        .bind(station_id)
        .execute(db)
        .await
        .db_error("failed to turn off the mastering of a station")?;
    Ok(())
}
