//! Blocks: queue rows without a song, spoken (TTS) or jingles. Rules of both
//! kinds share their conditions, one planner and one worker, because gluing,
//! ordering and numbering of a queue have to be decided together.
pub(crate) mod bridge;
pub mod models;
pub(crate) mod plan;
pub mod queue;
pub(crate) mod repository;
pub mod worker;

use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::api::AppState;
use crate::errors::AppError;
use crate::stations::handlers::stream::{resolve_station_id, sync_streamer_songs};
use crate::stations::repository::verify_station_exists;

/// Answer to a block inserted by hand.
#[derive(Debug, Serialize)]
pub struct InsertedBlock {
    /// Of the queue row.
    pub id: Uuid,
}

pub(crate) async fn find_station(db: &PgPool, id_or_slug: &str) -> Result<Uuid, AppError> {
    let station_id = resolve_station_id(db, id_or_slug).await?;
    verify_station_exists(db, station_id).await?;
    Ok(station_id)
}

/// Shows playback a queue that handlers changed.
pub(crate) async fn sync_station(state: &AppState, station_id: Uuid) -> Result<(), AppError> {
    sync_streamer_songs(
        &state.db,
        &state.streamers,
        &state.lifecycle,
        &state.config.music_dir,
        station_id,
        true,
    )
    .await
}
