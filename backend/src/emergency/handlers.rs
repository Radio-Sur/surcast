use std::sync::Arc;

use axum::extract::{Path, State};
use axum::{Extension, Json};
use sqlx::PgPool;

use super::models::Emergency;
use super::repository;
use crate::api::StreamersMap;
use crate::auth::permissions::Access;
use crate::errors::AppError;
use crate::playlists::access::check_use;
use crate::scheduling::repository::find_playlist_name;
use crate::stations::handlers::stream::{find_streamer, resolve_station_id, StationLifecycleLocks};

pub(super) async fn get_emergency(State(db): State<PgPool>, Path(id): Path<String>) -> Result<Json<Emergency>, AppError> {
    let station_id = resolve_station_id(&db, &id).await?;
    repository::find(&db, station_id).await.map(Json)
}

pub(super) async fn update_emergency(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path(id): Path<String>,
    Json(setting): Json<Emergency>,
) -> Result<Json<Emergency>, AppError> {
    let station_id = resolve_station_id(&db, &id).await?;
    setting.check()?;
    check_use(&db, &access, station_id, setting.playlist_id).await?;
    // A station that starts meanwhile must not miss the change.
    let _guard = lifecycle.lock(station_id).await;
    repository::find(&db, station_id).await?;
    if let Some(playlist_id) = setting.playlist_id {
        if find_playlist_name(&db, playlist_id).await?.is_none() {
            return Err(AppError::not_found("Playlist not found".into()));
        }
    }
    repository::save(&db, station_id, &setting).await?;
    if let Some(streamer) = find_streamer(&streamers, station_id) {
        streamer.refresh_emergency();
    }
    Ok(Json(setting))
}
