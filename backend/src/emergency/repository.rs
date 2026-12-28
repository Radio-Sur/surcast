use std::time::Duration;

use chrono::Utc;
use sqlx::PgPool;
use uuid::Uuid;

use super::models::{Emergency, EmergencySong, SongRow};
use crate::errors::{AppError, DbResult};
use crate::scheduling::validity::air_date;
use crate::songs::artists::artists_sql;
use crate::streamer::pipeline::LoudnessConfig;

/// The defaults for a station without a row.
pub(super) async fn find(db: &PgPool, station_id: Uuid) -> Result<Emergency, AppError> {
    sqlx::query_as(
        "SELECT COALESCE(e.enabled, false) AS enabled, e.playlist_id, COALESCE(e.after_seconds, 10) AS after_seconds
         FROM stations s LEFT JOIN station_emergency e ON e.station_id = s.id
         WHERE s.id = $1",
    )
    .bind(station_id)
    .fetch_optional(db)
    .await
    .db_error("failed to read the emergency audio of a station")?
    .ok_or_else(|| AppError::not_found("Station not found".into()))
}

pub(super) async fn save(db: &PgPool, station_id: Uuid, setting: &Emergency) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO station_emergency (station_id, enabled, playlist_id, after_seconds) VALUES ($1, $2, $3, $4)
         ON CONFLICT (station_id) DO UPDATE SET enabled = $2, playlist_id = $3, after_seconds = $4",
    )
    .bind(station_id)
    .bind(setting.enabled)
    .bind(setting.playlist_id)
    .bind(setting.after_seconds)
    .execute(db)
    .await
    .db_error("failed to save the emergency audio of a station")?;
    Ok(())
}

/// What a started station keeps in memory.
#[derive(Debug, Default)]
pub(super) struct Standby {
    /// `None` when there is nothing to play today, or it is turned off.
    pub after: Option<Duration>,
    /// Always in the same order, also those that are not valid today.
    pub songs: Vec<EmergencySong>,
}

#[derive(sqlx::FromRow)]
struct StandbyRow {
    playlist_id: Uuid,
    after_seconds: i32,
    loudness_enabled: bool,
    loudness_target: f32,
}

pub(super) async fn find_standby(db: &PgPool, station_id: Uuid, music_dir: &str) -> Result<Standby, AppError> {
    let setting: Option<StandbyRow> = sqlx::query_as(
        "SELECT e.playlist_id, e.after_seconds, s.loudness_enabled, s.loudness_target
         FROM station_emergency e JOIN stations s ON s.id = e.station_id
         WHERE e.station_id = $1 AND e.enabled AND e.playlist_id IS NOT NULL",
    )
    .bind(station_id)
    .fetch_optional(db)
    .await
    .db_error("failed to read the emergency audio of a station")?;
    let Some(setting) = setting else {
        return Ok(Standby::default());
    };
    let songs: Vec<SongRow> = sqlx::query_as(&format!(
        "SELECT s.id AS song_id, s.title, s.artist, {} AS artists, s.album, s.duration, s.has_cover, s.file_path, s.cue_in, s.cue_out,
                s.loudness, s.true_peak_db, s.valid_from, s.valid_until
         FROM playlist_songs ps JOIN songs s ON s.id = ps.song_id
         WHERE ps.playlist_id = $1 AND s.missing_since IS NULL
         ORDER BY s.id",
        artists_sql("s")
    ))
    .bind(setting.playlist_id)
    .fetch_all(db)
    .await
    .db_error("failed to load the songs for an emergency")?;
    let loudness = LoudnessConfig {
        enabled: setting.loudness_enabled,
        target: setting.loudness_target,
    };
    let songs: Vec<_> = songs.into_iter().map(|song| song.into_song(music_dir, loudness)).collect();
    let after = Duration::from_secs(u64::from(setting.after_seconds.unsigned_abs()));
    let today = air_date(Utc::now());
    Ok(Standby {
        after: songs.iter().any(|song| song.validity.includes(today)).then_some(after),
        songs,
    })
}
