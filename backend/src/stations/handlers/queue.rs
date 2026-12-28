use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::api::StreamersMap;
use crate::auth::middleware::AuthUser;
use crate::auth::permissions::Access;
use crate::config::Config;
use crate::errors::{AppError, DbResult};
use crate::playlists::access::check_use;
use crate::stations::models::*;
use crate::stations::queue_repo;
use crate::stations::repository;

use super::stream::{resolve_station_id, sync_streamer_songs, StationLifecycleLocks};

pub async fn list_queue(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
) -> Result<Json<Vec<QueueItemResponse>>, AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;
    repository::verify_station_exists(&db, station_id).await?;
    let items = queue_repo::find_queue_items(&db, station_id, None).await?;

    Ok(Json(items))
}

pub async fn add_songs_to_queue(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(config): State<Config>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path(station_id): Path<String>,
    Json(req): Json<AddToQueueRequest>,
) -> Result<(StatusCode, Json<Vec<QueueItemResponse>>), AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;
    repository::verify_station_exists(&db, station_id).await?;
    check_use(&db, &access, station_id, req.playlist_id).await?;

    for &song_id in &req.song_ids {
        let in_library = repository::check_song_in_library(&db, station_id, song_id).await?;
        if !in_library {
            return Err(AppError::bad_request(format!("Song {song_id} is not in this station's library")));
        }
    }
    let missing = crate::songs::repository::find_missing_song_ids(&db, &req.song_ids).await?;
    if let Some(song_id) = missing.first() {
        return Err(AppError::conflict(format!(
            "Song {song_id} has no file on disk and cannot be queued — restore the file, then retry"
        )));
    }

    queue_repo::trim_consumed_queue_items(&db, station_id).await?;
    let song_ids = match req.playlist_id {
        Some(playlist_id) => queue_repo::order_for_playlist(&db, playlist_id, &req.song_ids).await?,
        None => req.song_ids,
    };
    queue_repo::insert_queue_items_batch(&db, station_id, &song_ids, req.playlist_id).await?;

    for &song_id in &song_ids {
        crate::songs::analysis::spawn_analysis(&db, song_id, station_id, &config.music_dir);
    }

    let items = queue_repo::find_queue_items(&db, station_id, Some(&song_ids)).await?;

    sync_streamer_songs(&db, &streamers, &lifecycle, &config.music_dir, station_id, false).await?;

    Ok((StatusCode::CREATED, Json(items)))
}

pub async fn remove_song_from_queue(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(config): State<Config>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path((station_id, item_id)): Path<(String, Uuid)>,
) -> Result<StatusCode, AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;
    let mut tx = queue_repo::begin_queue_change(&db, station_id).await?;
    if queue_repo::queue_item_exists(&mut tx, station_id, item_id).await? {
        queue_repo::remove_queue_items(&mut tx, station_id, &[item_id]).await?;
    }
    tx.commit().await.db_error("failed to commit queue item removal")?;

    sync_streamer_songs(&db, &streamers, &lifecycle, &config.music_dir, station_id, true).await?;

    Ok(StatusCode::NO_CONTENT)
}

pub async fn reorder_queue(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(config): State<Config>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path(station_id): Path<String>,
    Json(req): Json<ReorderQueueRequest>,
) -> Result<Json<Vec<QueueItemResponse>>, AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;
    let mut tx = queue_repo::begin_queue_change(&db, station_id).await?;
    let charts = queue_repo::chart_sequences(&mut tx, station_id).await?;
    queue_repo::reorder_queue_items(&mut tx, station_id, &req.queue_item_ids).await?;
    queue_repo::settle_queue(&mut tx, station_id).await?;
    if queue_repo::chart_sequences(&mut tx, station_id).await? != charts {
        return Err(AppError::conflict("Songs of a chart playlist play in playlist order".into()).with_code("CHART_ORDER_LOCKED"));
    }
    tx.commit().await.db_error("failed to commit queue reorder")?;

    let items = queue_repo::find_queue_items(&db, station_id, None).await?;

    sync_streamer_songs(&db, &streamers, &lifecycle, &config.music_dir, station_id, true).await?;

    Ok(Json(items))
}

pub async fn insert_song_at_queue_position(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(config): State<Config>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path(station_id): Path<String>,
    Json(req): Json<InsertIntoQueueRequest>,
) -> Result<Json<Vec<QueueItemResponse>>, AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;

    if req.position < 0 {
        return Err(AppError::bad_request("Position must be non-negative".into()));
    }

    let in_library = repository::check_song_in_library(&db, station_id, req.song_id).await?;
    if !in_library {
        return Err(AppError::bad_request(format!(
            "Song {} is not in this station's library",
            req.song_id
        )));
    }
    let missing = crate::songs::repository::find_missing_song_ids(&db, &[req.song_id]).await?;
    if !missing.is_empty() {
        return Err(AppError::conflict(format!(
            "Song {} has no file on disk and cannot be queued — restore the file, then retry",
            req.song_id
        )));
    }

    let mut tx = queue_repo::begin_queue_change(&db, station_id).await?;
    queue_repo::insert_queue_item_at(&mut tx, station_id, req.song_id, req.position).await?;
    queue_repo::settle_queue(&mut tx, station_id).await?;
    tx.commit().await.db_error("failed to commit queue insert")?;

    crate::songs::analysis::spawn_analysis(&db, req.song_id, station_id, &config.music_dir);

    let items = queue_repo::find_queue_items(&db, station_id, None).await?;

    sync_streamer_songs(&db, &streamers, &lifecycle, &config.music_dir, station_id, true).await?;

    Ok(Json(items))
}

pub async fn remove_playlist_songs_from_queue(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(config): State<Config>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path((station_id, playlist_id)): Path<(String, Uuid)>,
) -> Result<StatusCode, AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;

    let mut tx = queue_repo::begin_queue_change(&db, station_id).await?;
    let item_ids = queue_repo::find_playlist_queue_ids(&mut tx, station_id, playlist_id).await?;
    queue_repo::remove_queue_items(&mut tx, station_id, &item_ids).await?;
    queue_repo::renumber_queue(&mut tx, station_id).await?;
    queue_repo::sync_current_song_index_after_renumber(&mut tx, station_id).await?;
    tx.commit().await.db_error("failed to commit playlist removal")?;

    sync_streamer_songs(&db, &streamers, &lifecycle, &config.music_dir, station_id, true).await?;

    Ok(StatusCode::NO_CONTENT)
}
