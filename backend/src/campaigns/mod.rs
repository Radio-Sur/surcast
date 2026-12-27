//! Advertising: campaigns with their spots, the breaks they air in, and proof
//! of what was heard. Spots are jingles in a set that belongs to the campaign,
//! so uploads, playback and the queue are those of [`crate::jingles`] and
//! [`crate::blocks`].

pub(crate) mod breaks;
mod handlers;
pub mod models;
mod pacing;
pub mod plays;
mod repository;
#[cfg(test)]
mod tests;

use axum::extract::DefaultBodyLimit;
use axum::routing::{get, post, put};
use axum::Router;

use crate::api::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/stations/{id}/campaigns",
            get(handlers::list_campaigns).post(handlers::create_campaign),
        )
        .route("/api/stations/{id}/campaigns/plays", get(handlers::report))
        .route(
            "/api/stations/{id}/campaigns/{campaign_id}",
            put(handlers::update_campaign).delete(handlers::delete_campaign),
        )
        .route("/api/stations/{id}/campaigns/{campaign_id}/plays", get(handlers::list_plays))
        .route(
            "/api/stations/{id}/campaigns/{campaign_id}/plays/export",
            get(handlers::export_plays),
        )
        .route(
            "/api/stations/{id}/campaigns/{campaign_id}/spots",
            // Every file has a limit of its own, and only one is held at a time.
            post(handlers::upload_spots).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/stations/{id}/campaigns/{campaign_id}/spots/{spot_id}",
            put(handlers::update_spot).delete(handlers::delete_spot),
        )
        .route(
            "/api/stations/{id}/campaigns/{campaign_id}/spots/{spot_id}/file",
            get(handlers::serve_spot),
        )
        .route(
            "/api/stations/{id}/ad-breaks",
            get(handlers::list_breaks).post(handlers::create_break),
        )
        .route(
            "/api/stations/{id}/ad-breaks/{break_id}",
            put(handlers::update_break).delete(handlers::delete_break),
        )
}
