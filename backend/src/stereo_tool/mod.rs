//! Sound processing with Stereo Tool, a proprietary program the administrator
//! installs.
//!
//! Each started station that uses it runs one process. [`session`] keeps that
//! process alive and connects it to the audio thread, where
//! `broadcast::processing` decides what listeners hear; [`program`] knows the
//! command line.

mod handlers;
mod program;
mod repository;
pub(crate) mod session;
#[cfg(test)]
mod tests;
#[cfg(any(test, feature = "test-support"))]
pub mod testsupport;

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::DefaultBodyLimit;
use axum::routing::{get, post, put};
use axum::Router;
use sqlx::PgPool;
use uuid::Uuid;

use self::program::Software;
use self::session::Settings;
use crate::api::{AppState, StreamersMap};
use crate::errors::AppError;
use crate::stations::handlers::stream::{for_each_station, StationLifecycleLocks};
use crate::streamer::StationStreamer;

const MAX_PRESET_BYTES: usize = 2 * 1024 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/admin/stereo-tool",
            get(handlers::get_software).put(handlers::update_license_key),
        )
        .route(
            "/api/admin/stereo-tool/software",
            post(handlers::install_software).delete(handlers::remove_software),
        )
        .route(
            "/api/stations/{id}/stereo-tool",
            get(handlers::get_station).put(handlers::update_station),
        )
        .route(
            "/api/stations/{id}/stereo-tool/preset",
            put(handlers::upload_preset)
                .layer(DefaultBodyLimit::max(MAX_PRESET_BYTES))
                .delete(handlers::remove_preset),
        )
}

/// `Config::stereo_tool_dir`: the program and the presets.
#[derive(Clone, Debug)]
pub(crate) struct Installation {
    dir: PathBuf,
}

impl Installation {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn program(&self) -> PathBuf {
        self.dir.join("stereo_tool")
    }

    /// The program keeps files of its own.
    fn home(&self) -> PathBuf {
        self.dir.join("home")
    }

    fn preset(&self, station_id: Uuid) -> PathBuf {
        self.dir.join("presets").join(format!("{station_id}.sts"))
    }

    fn software(&self, program: PathBuf, license_key: String) -> Software {
        Software {
            program,
            home: self.home(),
            license_key,
        }
    }

    async fn is_installed(&self) -> bool {
        tokio::fs::try_exists(self.program()).await.unwrap_or(false)
    }

    /// Only the account of the server can look inside.
    async fn create(&self) -> io::Result<()> {
        for dir in [self.home(), self.dir.join("presets")] {
            tokio::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).await?;
        }
        Ok(())
    }

    pub async fn delete_preset(&self, station_id: Uuid) {
        remove(&self.preset(station_id)).await;
    }
}

async fn remove(path: &Path) {
    if let Err(error) = tokio::fs::remove_file(path).await {
        if error.kind() != ErrorKind::NotFound {
            tracing::warn!(path = %path.display(), %error, "failed to delete a file of Stereo Tool");
        }
    }
}

/// What the station's program should run with; `None` when it should not run.
pub(crate) async fn settings_for(db: &PgPool, installation: &Installation, station_id: Uuid) -> Result<Option<Settings>, AppError> {
    let station = repository::station(db, station_id).await?;
    if !station.enabled || !installation.is_installed().await {
        return Ok(None);
    }
    let settings = repository::settings(db).await?;
    Ok(Some(Settings {
        software: installation.software(installation.program(), settings.license_key),
        preset: (!station.preset_name.is_empty()).then(|| installation.preset(station_id)),
        installed_at: settings.installed_at,
        changed_at: station.updated_at,
    }))
}

/// Hands the saved settings to the station's streamer, if it has one. The
/// caller holds the station's lifecycle lock, for the same reasons as in
/// `mounts::sync_outputs`.
pub(crate) async fn sync_station(
    db: &PgPool,
    streamers: &StreamersMap,
    installation: &Installation,
    station_id: Uuid,
) -> Result<(), AppError> {
    if let Some(streamer) = running_streamer(streamers, station_id) {
        streamer.configure_processing(settings_for(db, installation, station_id).await?);
    }
    Ok(())
}

/// After the program or the licence key changed.
async fn sync_all(
    db: &PgPool,
    streamers: &StreamersMap,
    lifecycle: &Arc<StationLifecycleLocks>,
    installation: &Installation,
) -> Result<(), AppError> {
    let running: Vec<Uuid> = streamers
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .keys()
        .copied()
        .collect();
    for_each_station(running, "applying the Stereo Tool settings", |station_id| {
        let (db, streamers, lifecycle, installation) = (db.clone(), streamers.clone(), lifecycle.clone(), installation.clone());
        async move {
            let _guard = lifecycle.lock(station_id).await;
            sync_station(&db, &streamers, &installation, station_id).await
        }
    })
    .await
}

fn running_streamer(streamers: &StreamersMap, station_id: Uuid) -> Option<Arc<StationStreamer>> {
    let streamers = streamers.lock().unwrap_or_else(|error| error.into_inner());
    streamers.get(&station_id).cloned()
}
