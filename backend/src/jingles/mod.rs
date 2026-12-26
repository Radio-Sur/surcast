//! Jingles: short clips played between songs by rules, clocks or by hand.

use axum::Router;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::api::AppState;
use crate::errors::AppError;

pub fn routes() -> Router<AppState> {
    Router::new()
}

/// Appends the next jingle of a set to the end of the queue, for clocks. Expects
/// `lock_station_queue`. Returns false when the set has nothing to play.
pub(crate) async fn append_to_queue(_connection: &mut PgConnection, _station_id: Uuid, _set_id: Uuid) -> Result<bool, AppError> {
    Ok(false)
}
