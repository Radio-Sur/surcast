//! How the panel and the streams are reached: public address and HTTPS.

pub(crate) mod certificate;
mod handlers;
mod https;
mod models;
mod redirect;
mod repository;
mod service;
#[cfg(test)]
mod tests;

use axum::routing::{get, post, put};
use axum::Router;

use crate::api::AppState;
pub use https::set_keepalive;
pub(crate) use models::normalize_public_url;
pub use redirect::redirect_to_https;
pub(crate) use service::starts_with_tls;
pub use service::TlsService;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/web", get(handlers::get_settings).put(handlers::update_settings))
        .route("/api/admin/web/certificate", put(handlers::upload_certificate))
        .route("/api/admin/web/certificate/self-signed", post(handlers::create_certificate))
}
