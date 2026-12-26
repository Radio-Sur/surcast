//! The WebSocket gateway for programs: `GET /api/v1/gateway`.

use axum::Router;

use crate::api::AppState;

/// Needs no session: the client identifies itself with a token.
pub fn routes() -> Router<AppState> {
    Router::new()
}
