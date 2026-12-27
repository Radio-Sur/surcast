use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use sqlx::PgPool;
use uuid::Uuid;

use super::crud::{unlink_song_files, visible_station_ids};
use crate::api::{AppState, StreamersMap};
use crate::auth::permissions::Access;
use crate::config::Config;
use crate::errors::AppError;
use crate::songs::duplicates::{self, DuplicatePage};
use crate::songs::merge::merge_songs;
use crate::songs::models::SongResponse;
use crate::songs::repository;
use crate::songs::tagging::LIBRARY_FILES;
use crate::stations::handlers::{sync_station_queues, StationLifecycleLocks};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/songs/duplicates", get(list_duplicates))
        .route("/api/songs/duplicates/merge", post(merge_duplicates))
        .route("/api/songs/duplicates/dismiss", post(dismiss_duplicates))
}

#[derive(Debug, Deserialize)]
struct PageParams {
    page: Option<i64>,
    per_page: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct MergeRequest {
    keep: Uuid,
    remove: Vec<Uuid>,
}

#[derive(Debug, Deserialize)]
struct DismissRequest {
    song_ids: Vec<Uuid>,
}

async fn list_duplicates(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    State(config): State<Config>,
    Query(params): Query<PageParams>,
) -> Result<Json<DuplicatePage>, AppError> {
    let page = params.page.unwrap_or(1).clamp(1, 1_000_000);
    let per_page = params.per_page.unwrap_or(20).clamp(1, 100);
    Ok(Json(duplicates::list(&db, &config.music_dir, &access, page, per_page).await?))
}

/// Answers with the kept song, which now is wherever the others were.
async fn merge_duplicates(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(config): State<Config>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Json(request): Json<MergeRequest>,
) -> Result<Json<SongResponse>, AppError> {
    let merged = {
        // The scanner would take a file whose song is gone for a new one.
        let _turn = LIBRARY_FILES.lock().await;
        let merged = merge_songs(&db, &streamers, &config.music_dir, request.keep, &request.remove).await?;
        for song in &merged.removed {
            // The songs are merged for good, so this is no failure of the request.
            if let Err(error) = unlink_song_files(&db, &config, song).await {
                tracing::error!(path = %song.file_path, %error, "the file of a merged song stays on the disk");
            }
        }
        merged
    };
    // An emergency playlist may be used by stations that have the songs nowhere
    // else.
    for streamer in streamers.lock().unwrap_or_else(|error| error.into_inner()).values() {
        streamer.refresh_emergency();
    }
    sync_station_queues(&db, &streamers, &lifecycle, &config.music_dir, merged.stations, true).await?;

    let song = repository::find_song_by_id(&db, request.keep)
        .await?
        .ok_or_else(|| AppError::not_found("Song not found".into()))?;
    let station_ids = visible_station_ids(&db, &access, song.id).await?;
    Ok(Json(SongResponse::from((song, station_ids))))
}

async fn dismiss_duplicates(State(db): State<PgPool>, Json(request): Json<DismissRequest>) -> Result<StatusCode, AppError> {
    duplicates::dismiss(&db, &request.song_ids).await?;
    Ok(StatusCode::NO_CONTENT)
}
