use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::api::StreamersMap;
use crate::auth::middleware::AuthUser;
use crate::auth::permissions::{Access, StationPermission};
use crate::config::Config;
use crate::errors::AppError;
use crate::songs::models::*;
use crate::songs::repository;
use crate::stations::handlers::{resolve_station_id, sync_streamer_songs, StationLifecycleLocks};
use crate::stations::queue_repo;
use std::sync::Arc;

pub(super) async fn assign_song_to_stations(db: &PgPool, song_id: Uuid, station_ids: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
    for &sid in station_ids {
        repository::assign_song_to_station(db, sid, song_id).await?;
    }
    Ok(station_ids.to_vec())
}

/// The stations new songs may be assigned to. Every id the client names needs
/// `station.programming`; "all" means all the account may program.
pub(super) async fn assignable_stations(
    db: &PgPool,
    access: &Access,
    station_ids: Vec<Uuid>,
    assign_to_all: bool,
) -> Result<Vec<Uuid>, AppError> {
    if assign_to_all {
        let stations = crate::stations::repository::find_all_station_ids(db).await?;
        return Ok(stations
            .into_iter()
            .map(|(id,)| id)
            .filter(|id| access.allows_station(*id, StationPermission::Programming))
            .collect());
    }
    for &id in &station_ids {
        access.require_station(id, StationPermission::Programming)?;
    }
    Ok(station_ids)
}

pub async fn add_song_stations(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    Path(song_id): Path<Uuid>,
    Json(req): Json<AssignStationsRequest>,
) -> Result<Json<Vec<Uuid>>, AppError> {
    let station_ids = assignable_stations(&db, &access, req.station_ids, false).await?;
    repository::find_song_by_id(&db, song_id)
        .await?
        .ok_or_else(|| AppError::not_found("Song not found".into()))?;

    let assigned = assign_song_to_stations(&db, song_id, &station_ids).await?;
    Ok(Json(assigned))
}

pub async fn remove_song_station(
    Extension(_auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(config): State<Config>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path((song_id, station_id)): Path<(Uuid, String)>,
) -> Result<StatusCode, AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;
    queue_repo::remove_song_from_station(&db, station_id, song_id).await?;

    // Same removal semantics as `remove_station_song` (station library
    // removal): reload a live runtime's queue and notify no-runtime
    // observers — a stopped subscriber must see the queue shrink.
    sync_streamer_songs(&db, &streamers, &lifecycle, &config.music_dir, station_id, true).await?;

    Ok(StatusCode::NO_CONTENT)
}
