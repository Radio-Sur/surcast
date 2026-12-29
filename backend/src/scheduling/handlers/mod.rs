pub mod auto_fill;
pub mod clocks;
pub mod events;
pub mod rotations;
pub mod schedule;

use axum::routing::{get, put};
use axum::Router;
use sqlx::PgPool;
use uuid::Uuid;

pub use auto_fill::*;
pub use events::*;
pub use schedule::*;

use crate::api::AppState;
use crate::auth::permissions::Access;
use crate::errors::AppError;
use crate::playlists::access::check_use;
use crate::scheduling::models::{SlotProgram, SourceType};
use crate::scheduling::repository;
use crate::stations::handlers::stream::resolve_station_id;
use crate::stations::repository::verify_station_exists;

const MAX_NAME_CHARS: usize = 255;
/// A fill queues all of them at once.
pub(crate) const MAX_SONGS_AHEAD: i32 = 500;
const MAX_SONG_GAP: i32 = 1000;

pub fn routes() -> Router<AppState> {
    Router::new()
        .merge(super::holidays::routes())
        .route("/api/stations/{id}/clocks", get(clocks::list_clocks).post(clocks::create_clock))
        .route(
            "/api/stations/{id}/clocks/{clock_id}",
            put(clocks::update_clock).delete(clocks::delete_clock),
        )
        .route(
            "/api/stations/{id}/rotations",
            get(rotations::list_rotations).post(rotations::create_rotation),
        )
        .route("/api/stations/{id}/rotations/order", put(rotations::reorder_rotations))
        .route(
            "/api/stations/{id}/rotations/{rotation_id}",
            put(rotations::update_rotation).delete(rotations::delete_rotation),
        )
}

async fn find_station(db: &PgPool, station: &str) -> Result<Uuid, AppError> {
    let station_id = resolve_station_id(db, station).await?;
    verify_station_exists(db, station_id).await?;
    Ok(station_id)
}

/// The clock to save: one of this station for the source `clock`, none for
/// every other source, so that a clock is only in use where it plays.
async fn checked_clock(db: &PgPool, station_id: Uuid, source_type: SourceType, clock_id: Option<Uuid>) -> Result<Option<Uuid>, AppError> {
    if source_type != SourceType::Clock {
        return Ok(None);
    }
    if let Some(clock_id) = clock_id {
        if repository::find_clock_name(db, station_id, clock_id).await?.is_some() {
            return Ok(Some(clock_id));
        }
    }
    Err(clocks::clock_invalid("clock_id must be a clock of this station"))
}

async fn check_playlist(db: &PgPool, playlist_id: Option<Uuid>) -> Result<(), AppError> {
    match playlist_id {
        Some(id) if repository::find_playlist_name(db, id).await?.is_none() => Err(AppError::not_found("Playlist not found".into())),
        _ => Ok(()),
    }
}

fn check_window(songs_ahead: Option<i32>, min_gap: Option<i32>) -> Result<(), AppError> {
    let within = |value: Option<i32>, max| value.is_none_or(|value| (0..=max).contains(&value));
    if !within(songs_ahead, MAX_SONGS_AHEAD) {
        return Err(AppError::bad_request(format!("songs ahead must be 0-{MAX_SONGS_AHEAD}")));
    }
    if !within(min_gap, MAX_SONG_GAP) {
        return Err(AppError::bad_request(format!(
            "the gap between songs of an artist must be 0-{MAX_SONG_GAP}"
        )));
    }
    Ok(())
}

async fn checked_program(db: &PgPool, access: &Access, station_id: Uuid, program: SlotProgram) -> Result<SlotProgram, AppError> {
    if program.source_type == SourceType::Playlist && program.playlist_id.is_none() {
        return Err(AppError::bad_request("playlist_id is required when source_type is playlist".into()).with_code("PLAYLIST_REQUIRED"));
    }
    check_playlist(db, program.playlist_id).await?;
    if program.source_type == SourceType::Playlist {
        check_use(db, access, station_id, program.playlist_id).await?;
    }
    check_window(program.auto_dj_songs_ahead, program.auto_dj_min_gap)?;
    Ok(SlotProgram {
        clock_id: checked_clock(db, station_id, program.source_type, program.clock_id).await?,
        ..program
    })
}
