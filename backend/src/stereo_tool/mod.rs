//! Sound processing with Stereo Tool, a proprietary program the administrator
//! installs.

use axum::Router;

use crate::api::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
}
