//! Imports backups of AzuraCast.
//!
//! Such a backup is an archive (`archive`) with a SQL dump of MariaDB (`dump`)
//! and the folders of the stations. `reader` turns the dump into `source`,
//! whatever version made it. An import first unpacks files (`media`), which
//! can take hours and is safe to repeat, and then saves everything else in one
//! transaction (`stations`, `programming`, `accounts`, `server`,
//! `statistics`), so that it appears as a whole or not at all.

mod accounts;
mod archive;
mod dump;
mod error;
mod handlers;
mod inventory;
mod job;
mod media;
mod models;
mod program;
mod programming;
mod reader;
mod server;
mod service;
mod source;
mod stations;
mod statistics;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod testsupport;

pub use service::AzuracastService;

use axum::routing::{delete, get, post};
use axum::Router;

use crate::api::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/azuracast", get(handlers::status))
        .route("/api/admin/azuracast/upload", post(handlers::upload))
        .route("/api/admin/azuracast/cancel", post(handlers::cancel))
        .route("/api/admin/azuracast/{file_name}", delete(handlers::delete))
        .route("/api/admin/azuracast/{file_name}/contents", get(handlers::contents))
        .route("/api/admin/azuracast/{file_name}/import", post(handlers::import))
}
