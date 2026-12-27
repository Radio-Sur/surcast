//! Records everything a station broadcasts: songs, speech, jingles and DJs, as
//! listeners hear them. Off until someone turns it on for a station.

mod files;
mod handlers;
mod models;
mod repository;
#[cfg(test)]
mod tests;
mod worker;

use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::routing::{delete, get};
use axum::Router;
use sqlx::PgPool;
use uuid::Uuid;

use crate::api::AppState;
use crate::config::Config;
use crate::errors::AppError;
pub(crate) use files::is_program_file;
pub(crate) use worker::{ProgramRecording, Report, Setup};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/stations/{id}/program-recording",
            get(handlers::get_settings).put(handlers::update_settings),
        )
        .route("/api/stations/{id}/program-recordings", get(handlers::list))
        .route("/api/stations/{id}/program-recordings/{recording_id}", delete(handlers::delete))
        .route(
            "/api/stations/{id}/program-recordings/{recording_id}/file",
            get(handlers::serve_file),
        )
}

/// What a station that starts has to record; `None` when it is off.
pub(crate) async fn setup_for(db: &PgPool, recordings_dir: &Path, station_id: Uuid) -> Result<Option<Setup>, AppError> {
    let settings = repository::load_settings(db, station_id).await?;
    Ok(settings.enabled.then(|| Setup {
        root: recordings_dir.to_owned(),
        settings,
    }))
}

/// Completes the files a crash interrupted, and deletes old ones from time to
/// time. Must run before the first station starts.
pub async fn start(db: PgPool, config: &Config) {
    let recordings_dir = PathBuf::from(&config.recordings_dir);
    if let Err(error) = files::recover(&db, &recordings_dir).await {
        tracing::error!(%error, "failed to complete interrupted program recordings");
    }
    tokio::spawn(retention(db, recordings_dir));
}

/// Stations that record look after their own files, but others may have old
/// ones, too.
async fn retention(db: PgPool, recordings_dir: PathBuf) {
    let mut hourly = tokio::time::interval(Duration::from_secs(60 * 60));
    loop {
        hourly.tick().await;
        let pruned: Result<(), AppError> = async {
            for station_id in repository::stations(&db).await? {
                files::prune(&db, &recordings_dir, station_id).await?;
            }
            Ok(())
        }
        .await;
        if let Err(error) = pruned {
            tracing::warn!(%error, "failed to delete old program recordings");
        }
    }
}
