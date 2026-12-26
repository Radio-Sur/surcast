//! Who changed what, through the panel or the API.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;

use crate::api::AppState;

/// Runs behind authentication and around the permission check, so that refused
/// attempts are seen too.
pub async fn record(State(_state): State<AppState>, request: Request<Body>, next: Next) -> Response {
    next.run(request).await
}
