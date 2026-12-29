//! Mastering with master_me: the settings of the stations. The processing is
//! in `broadcast::mastering`, the algorithm in the crate `master-me`.

mod handlers;
mod models;
pub(crate) mod repository;

use axum::routing::get;
use axum::Router;
use sqlx::PgPool;
use uuid::Uuid;

pub(crate) use models::Scope;

use crate::api::{AppState, StreamersMap};
use crate::errors::AppError;
use crate::stations::handlers::stream::find_streamer;

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/master-me", get(handlers::get_catalog)).route(
        "/api/stations/{id}/master-me",
        get(handlers::get_station).put(handlers::update_station),
    )
}

/// Hands the saved settings to the station's streamer, if it has one. The
/// caller holds the station's lifecycle lock, for the same reasons as in
/// `mounts::sync_outputs`.
pub(crate) async fn sync_station(db: &PgPool, streamers: &StreamersMap, station_id: Uuid) -> Result<(), AppError> {
    if let Some(streamer) = find_streamer(streamers, station_id) {
        streamer.configure_mastering(repository::find(db, station_id).await?.chain());
    }
    Ok(())
}
