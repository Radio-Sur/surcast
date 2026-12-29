//! Jingles: short clips played between songs by rules, clocks or by hand.
//! How they get into the queue is shared with TTS, see [`crate::blocks`]. The
//! [`deck`] plays them without the queue.

pub(crate) mod deck;
mod handlers;
pub mod models;
pub(crate) mod pool;
pub(crate) mod repository;
mod upload;

use axum::extract::DefaultBodyLimit;
use axum::routing::{get, post, put};
use axum::Router;
use chrono::NaiveDate;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::api::AppState;
use crate::blocks::models::PlaySettings;
use crate::blocks::plan::Content;
use crate::blocks::queue::insert_manual;
use crate::errors::AppError;

pub(crate) use handlers::send_audio;
pub(crate) use repository::{remove_from_queue, NewJingle};
pub(crate) use upload::{delete_station_jingles, finish_deletion, store_files};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/stations/{id}/jingles/sets",
            get(handlers::list_sets).post(handlers::create_set),
        )
        .route(
            "/api/stations/{id}/jingles/sets/{set_id}",
            put(handlers::update_set).delete(handlers::delete_set),
        )
        .route(
            "/api/stations/{id}/jingles/sets/{set_id}/jingles",
            // Every file has a limit of its own, and only one is held at a time.
            post(upload::upload_jingles).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/stations/{id}/jingles/sets/{set_id}/order", put(handlers::order_jingles))
        .route(
            "/api/stations/{id}/jingles/items/{jingle_id}",
            put(handlers::update_jingle).delete(handlers::delete_jingle),
        )
        .route("/api/stations/{id}/jingles/items/{jingle_id}/file", get(handlers::serve_jingle))
        .route(
            "/api/stations/{id}/jingles/rules",
            get(handlers::list_rules).post(handlers::create_rule),
        )
        .route(
            "/api/stations/{id}/jingles/rules/{rule_id}",
            put(handlers::update_rule).delete(handlers::delete_rule),
        )
        .route("/api/stations/{id}/jingles/queue", post(handlers::queue_jingle))
        .route("/api/stations/{id}/jingles/play", post(handlers::play_on_deck))
        .route("/api/stations/{id}/jingles/stop", post(handlers::stop_deck))
}

/// Appends the next jingle of a set to the end of the queue, for clocks. Expects
/// `lock_station_queue`. Returns false when the set has nothing to play on
/// this date.
pub async fn append_to_queue(connection: &mut PgConnection, station_id: Uuid, set_id: Uuid, airs_on: NaiveDate) -> Result<bool, AppError> {
    let Some(jingle) = pool::take_next(&mut *connection, station_id, set_id, airs_on).await? else {
        return Ok(false);
    };
    insert_manual(connection, station_id, None, None, PlaySettings::default(), Content::Jingle(jingle)).await?;
    Ok(true)
}
