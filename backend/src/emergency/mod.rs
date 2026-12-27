//! Emergency audio: songs of a playlist that listeners hear when a station
//! that should play delivers nothing.
//!
//! [`supply`] keeps the songs of a started station in memory and hands them to
//! the audio thread, where `broadcast::emergency` decides when they are heard.

mod handlers;
mod models;
mod repository;
pub(crate) mod supply;
#[cfg(test)]
mod tests;

use axum::routing::get;
use axum::Router;

use crate::api::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/stations/{id}/emergency",
        get(handlers::get_emergency).put(handlers::update_emergency),
    )
}
