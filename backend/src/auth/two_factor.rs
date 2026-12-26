//! One-time codes from an authenticator app as the second step of signing in.

use axum::Router;

use crate::api::AppState;

/// `/api/account/two-factor`: turning it on and off.
pub fn routes() -> Router<AppState> {
    Router::new()
}

/// The second step of a login; needs no session.
pub fn login_routes() -> Router<AppState> {
    Router::new()
}
