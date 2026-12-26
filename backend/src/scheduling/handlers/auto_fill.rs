use std::sync::Arc;

use axum::extract::Extension;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{NaiveTime, Timelike};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::{check_playlist, check_window, checked_clock, find_station};
use crate::api::StreamersMap;
use crate::auth::middleware::AuthUser;
use crate::config::Config;
use crate::errors::AppError;
use crate::scheduling::models::*;
use crate::scheduling::repository;
use crate::scheduling::service::fill_queue_from_schedule;
use crate::stations::handlers::stream::StationLifecycleLocks;

/// A week.
const MAX_SEPARATION_MINUTES: i32 = 7 * 24 * 60;
/// Weights are added up when a playlist is drawn.
const MAX_WEIGHT: i32 = 1000;

pub fn time_to_sec(t: NaiveTime) -> i32 {
    t.hour() as i32 * 3600 + t.minute() as i32 * 60 + t.second() as i32
}

pub fn times_overlap(a_start: NaiveTime, a_end: NaiveTime, b_start: NaiveTime, b_end: NaiveTime) -> bool {
    let a_s = time_to_sec(a_start);
    let a_e = time_to_sec(a_end);
    let b_s = time_to_sec(b_start);
    let b_e = time_to_sec(b_end);

    let a_overnight = a_e <= a_s;
    let b_overnight = b_e <= b_s;

    match (a_overnight, b_overnight) {
        (false, false) => a_s < b_e && a_e > b_s,
        (true, false) => b_s < a_e || b_e > a_s,
        (false, true) => a_s < b_e || a_e > b_s,
        (true, true) => true,
    }
}

async fn get_auto_fill_response(db: &PgPool, station_id: Uuid) -> Result<AutoFillResponse, AppError> {
    let config = repository::find_auto_fill_config(db, station_id).await?.unwrap_or_default();

    let source_playlist_name = if let Some(pid) = config.source_playlist_id {
        repository::find_playlist_name(db, pid).await?
    } else {
        None
    };
    let clock_name = if let Some(clock_id) = config.clock_id {
        repository::find_clock_name(db, station_id, clock_id).await?
    } else {
        None
    };

    let weighted = repository::find_auto_fill_playlists(db, station_id).await?;
    let mut weighted_playlists = Vec::new();
    for row in weighted {
        let playlist_name = repository::find_playlist_name_string(db, row.playlist_id).await?;

        weighted_playlists.push(AutoFillPlaylistResponse {
            id: row.id,
            playlist_id: row.playlist_id,
            playlist_name,
            weight: row.weight,
        });
    }

    Ok(AutoFillResponse {
        station_id,
        enabled: config.enabled,
        mode: config.mode,
        source_type: config.source_type,
        source_playlist_id: config.source_playlist_id,
        source_playlist_name,
        clock_id: config.clock_id,
        clock_name,
        avoid_artist_repeat: config.avoid_artist_repeat,
        min_song_gap: config.min_song_gap,
        songs_ahead: config.songs_ahead,
        song_separation_minutes: config.song_separation_minutes,
        artist_separation_minutes: config.artist_separation_minutes,
        album_separation_minutes: config.album_separation_minutes,
        weighted_playlists,
    })
}

pub async fn get_auto_fill(
    Extension(_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
) -> Result<Json<AutoFillResponse>, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    Ok(Json(get_auto_fill_response(&db, station_id).await?))
}

pub async fn update_auto_fill(
    Extension(_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
    Json(req): Json<UpdateAutoFillRequest>,
) -> Result<Json<AutoFillResponse>, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    check_window(req.songs_ahead, req.min_song_gap)?;
    check_playlist(&db, req.source_playlist_id.flatten()).await?;
    let current = repository::find_auto_fill_config(&db, station_id).await?.unwrap_or_default();
    let source_type = req.source_type.unwrap_or(current.source_type);
    let config = StationAutoFill {
        enabled: req.enabled.unwrap_or(current.enabled),
        mode: req.mode.unwrap_or(current.mode),
        source_type,
        source_playlist_id: req.source_playlist_id.unwrap_or(current.source_playlist_id),
        clock_id: checked_clock(&db, station_id, source_type, req.clock_id.unwrap_or(current.clock_id)).await?,
        avoid_artist_repeat: req.avoid_artist_repeat.unwrap_or(current.avoid_artist_repeat),
        min_song_gap: req.min_song_gap.unwrap_or(current.min_song_gap),
        songs_ahead: req.songs_ahead.unwrap_or(current.songs_ahead),
        song_separation_minutes: req.song_separation_minutes.unwrap_or(current.song_separation_minutes),
        artist_separation_minutes: req.artist_separation_minutes.unwrap_or(current.artist_separation_minutes),
        album_separation_minutes: req.album_separation_minutes.unwrap_or(current.album_separation_minutes),
    };
    for minutes in [
        config.song_separation_minutes,
        config.artist_separation_minutes,
        config.album_separation_minutes,
    ] {
        if !(0..=MAX_SEPARATION_MINUTES).contains(&minutes) {
            return Err(AppError::bad_request("separation must be 0-10080 minutes".into()));
        }
    }
    repository::upsert_auto_fill_config(&db, station_id, &config).await?;

    Ok(Json(get_auto_fill_response(&db, station_id).await?))
}

/// 0 keeps a playlist in the list without playing it.
fn checked_weight(weight: Option<i32>) -> Result<i32, AppError> {
    let weight = weight.unwrap_or(1);
    if !(0..=MAX_WEIGHT).contains(&weight) {
        return Err(AppError::bad_request(format!("weight must be 0-{MAX_WEIGHT}")));
    }
    Ok(weight)
}

pub async fn add_auto_fill_playlist(
    Extension(_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
    Json(req): Json<AddAutoFillPlaylistRequest>,
) -> Result<(StatusCode, Json<AutoFillPlaylistResponse>), AppError> {
    let station_id = find_station(&db, &station_id).await?;
    let weight = checked_weight(req.weight)?;
    check_playlist(&db, Some(req.playlist_id)).await?;

    let row = repository::insert_auto_fill_playlist(&db, station_id, req.playlist_id, weight).await?;

    let playlist_name = repository::find_playlist_name_string(&db, row.playlist_id).await?;

    Ok((
        StatusCode::CREATED,
        Json(AutoFillPlaylistResponse {
            id: row.id,
            playlist_id: row.playlist_id,
            playlist_name,
            weight: row.weight,
        }),
    ))
}

fn entry_not_found() -> AppError {
    AppError::not_found("Auto-fill playlist not found".into())
}

/// Permissions are checked for the station in the path, so the entry must be its own.
async fn check_station_entry(db: &PgPool, station_id: Uuid, entry_id: Uuid) -> Result<(), AppError> {
    let entries = repository::find_auto_fill_playlists(db, station_id).await?;
    if entries.iter().any(|entry| entry.id == entry_id) {
        Ok(())
    } else {
        Err(entry_not_found())
    }
}

pub async fn update_auto_fill_playlist(
    Extension(_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path((station_id, entry_id)): Path<(String, Uuid)>,
    Json(req): Json<UpdateAutoFillPlaylistRequest>,
) -> Result<Json<AutoFillPlaylistResponse>, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    let weight = checked_weight(req.weight)?;
    check_station_entry(&db, station_id, entry_id).await?;
    let row = repository::update_auto_fill_playlist_weight(&db, entry_id, weight)
        .await?
        .ok_or_else(entry_not_found)?;

    let playlist_name = repository::find_playlist_name_string(&db, row.playlist_id).await?;

    Ok(Json(AutoFillPlaylistResponse {
        id: row.id,
        playlist_id: row.playlist_id,
        playlist_name,
        weight: row.weight,
    }))
}

pub async fn delete_auto_fill_playlist(
    Extension(_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path((station_id, entry_id)): Path<(String, Uuid)>,
) -> Result<StatusCode, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    check_station_entry(&db, station_id, entry_id).await?;
    repository::delete_auto_fill_playlist(&db, entry_id).await?;

    Ok(StatusCode::NO_CONTENT)
}

pub async fn trigger_auto_fill(
    Extension(_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(config): State<Config>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path(station_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    fill_queue_from_schedule(&db, station_id, &config.music_dir).await?;
    // The refill above writes rows straight into the DB; a live streamer keeps
    // its own in-memory queue copy, so reload it or the new tracks are never
    // picked up by the running pipeline.
    crate::stations::handlers::sync_streamer_songs(&db, &streamers, &lifecycle, &config.music_dir, station_id, false).await?;
    Ok(Json(json!({ "status": "ok" })))
}
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveTime;

    #[test]
    fn test_time_to_sec_midnight() {
        let t = NaiveTime::from_hms_opt(0, 0, 0).unwrap();
        assert_eq!(time_to_sec(t), 0);
    }

    #[test]
    fn test_time_to_sec_one_thirty() {
        let t = NaiveTime::from_hms_opt(1, 30, 0).unwrap();
        assert_eq!(time_to_sec(t), 5400);
    }

    #[test]
    fn test_time_to_sec_almost_midnight() {
        let t = NaiveTime::from_hms_opt(23, 59, 0).unwrap();
        assert_eq!(time_to_sec(t), 86340);
    }

    #[test]
    fn test_times_overlap_full() {
        let a_s = NaiveTime::from_hms_opt(10, 0, 0).unwrap();
        let a_e = NaiveTime::from_hms_opt(12, 0, 0).unwrap();
        let b_s = NaiveTime::from_hms_opt(10, 30, 0).unwrap();
        let b_e = NaiveTime::from_hms_opt(11, 0, 0).unwrap();
        assert!(times_overlap(a_s, a_e, b_s, b_e));
    }

    #[test]
    fn test_times_overlap_partial() {
        let a_s = NaiveTime::from_hms_opt(10, 0, 0).unwrap();
        let a_e = NaiveTime::from_hms_opt(12, 0, 0).unwrap();
        let b_s = NaiveTime::from_hms_opt(11, 0, 0).unwrap();
        let b_e = NaiveTime::from_hms_opt(13, 0, 0).unwrap();
        assert!(times_overlap(a_s, a_e, b_s, b_e));
    }

    #[test]
    fn test_times_overlap_non_overlapping() {
        let a_s = NaiveTime::from_hms_opt(10, 0, 0).unwrap();
        let a_e = NaiveTime::from_hms_opt(12, 0, 0).unwrap();
        let b_s = NaiveTime::from_hms_opt(12, 0, 0).unwrap();
        let b_e = NaiveTime::from_hms_opt(14, 0, 0).unwrap();
        assert!(!times_overlap(a_s, a_e, b_s, b_e));
    }

    #[test]
    fn test_times_overlap_overnight_a() {
        let a_s = NaiveTime::from_hms_opt(22, 0, 0).unwrap();
        let a_e = NaiveTime::from_hms_opt(2, 0, 0).unwrap();
        let b_s = NaiveTime::from_hms_opt(0, 0, 0).unwrap();
        let b_e = NaiveTime::from_hms_opt(1, 0, 0).unwrap();
        assert!(times_overlap(a_s, a_e, b_s, b_e));
    }

    #[test]
    fn test_times_overlap_overnight_b() {
        let a_s = NaiveTime::from_hms_opt(0, 0, 0).unwrap();
        let a_e = NaiveTime::from_hms_opt(1, 0, 0).unwrap();
        let b_s = NaiveTime::from_hms_opt(22, 0, 0).unwrap();
        let b_e = NaiveTime::from_hms_opt(2, 0, 0).unwrap();
        assert!(times_overlap(a_s, a_e, b_s, b_e));
    }
}
