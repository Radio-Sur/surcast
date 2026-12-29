use std::sync::Arc;

use axum::extract::{Path, State};
use axum::Json;
use sqlx::PgPool;

use super::models::{Catalog, StationResponse, UpdateRequest};
use super::{repository, sync_station};
use crate::api::StreamersMap;
use crate::broadcast::mastering::Status;
use crate::config::Config;
use crate::errors::{AppError, DbResult};
use crate::stations::handlers::stream::{find_streamer, resolve_station_id, StationLifecycleLocks};
use crate::stereo_tool::{self, Installation};

pub(super) async fn get_catalog() -> Json<Catalog> {
    Json(Catalog::new())
}

pub(super) async fn get_station(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    Path(id): Path<String>,
) -> Result<Json<StationResponse>, AppError> {
    let station_id = resolve_station_id(&db, &id).await?;
    let station = repository::find(&db, station_id).await?;
    let status = find_streamer(&streamers, station_id).map_or(Status::Off, |streamer| streamer.mastering_status());
    Ok(Json(StationResponse::new(station, status)))
}

/// Is heard at once. Saving also gives a server another try that was too slow.
pub(super) async fn update_station(
    State(db): State<PgPool>,
    State(config): State<Config>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path(id): Path<String>,
    Json(request): Json<UpdateRequest>,
) -> Result<Json<StationResponse>, AppError> {
    let station_id = resolve_station_id(&db, &id).await?;
    let _guard = lifecycle.lock(station_id).await;
    let mut station = repository::find(&db, station_id).await?;
    station.apply(request)?;
    let mut tx = db.begin().await.db_error("failed to begin saving the mastering")?;
    repository::save(&mut tx, station_id, &station).await?;
    tx.commit().await.db_error("failed to commit the mastering")?;
    if station.enabled {
        let installation = Installation::new(config.stereo_tool_dir);
        stereo_tool::sync_station(&db, &streamers, &installation, station_id).await?;
    }
    sync_station(&db, &streamers, station_id).await?;
    let status = find_streamer(&streamers, station_id).map_or(Status::Off, |streamer| streamer.mastering_status());
    Ok(Json(StationResponse::new(station, status)))
}
