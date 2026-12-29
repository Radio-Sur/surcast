//! Backups of the database and the files, made in the panel or on a schedule.

mod archive;
mod cli;
mod create;
mod database;
mod error;
mod handlers;
mod models;
mod repository;
mod restore;
mod schedule;
mod service;
#[cfg(test)]
mod tests;

pub(crate) use archive::{free_bytes, PartialFile};
pub use cli::run_command;
pub(crate) use create::RESERVED_BYTES;
pub(crate) use error::BackupError;
pub(crate) use models::BackupSettings;
pub(crate) use repository::{load_settings, save_settings};
pub use restore::restore_pending;
pub(crate) use service::Lock;
pub use service::{spawn_schedule, BackupService};

use std::os::unix::process::CommandExt;

use axum::routing::{get, post, put};
use axum::Router;

use crate::api::AppState;

const RESTORE_ROUTE: &str = "/api/admin/backups/{file_name}/restore";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/backups", get(handlers::status).post(handlers::create))
        .route("/api/admin/backups/settings", put(handlers::update_settings))
        .route("/api/admin/backups/upload", post(handlers::upload))
        .route("/api/admin/backups/{file_name}", get(handlers::download).delete(handlers::delete))
        .route(RESTORE_ROUTE, post(handlers::restore))
}

/// Starts the program again in this process, as it was started before. Works
/// without a process manager, and in a container the container keeps running.
pub fn restart_process() -> ! {
    tracing::info!("Restarting to restore a backup");
    crate::logs::flush_console();
    let mut arguments = std::env::args_os();
    let name = arguments.next().unwrap_or_default();
    // The program file may have been replaced by an update in the meantime.
    let program = std::env::current_exe().ok().filter(|path| path.exists());
    let error = std::process::Command::new(program.unwrap_or_else(|| "/proc/self/exe".into()))
        .arg0(name)
        .args(arguments)
        .exec();
    tracing::error!("Restarting failed, start the server again: {error}");
    crate::logs::flush_console();
    std::process::exit(1);
}
