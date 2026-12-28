//! Live DJs: accounts, the server their software connects to, and the list of
//! shows with their recordings.

mod credentials;
mod decoder;
mod gate;
pub mod handlers;
mod harbor;
pub mod models;
pub(crate) mod portal;
mod protocol;
pub(crate) mod recorder;
pub(crate) mod recordings;
pub mod repository;
mod session;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) mod testsupport;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::api::StreamersMap;
use crate::config::Config;
use crate::errors::AppError;
use crate::events::EventBus;
use crate::web::TlsService;
pub use harbor::LiveServer;

/// The DJ on air, as every client sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LiveStatus {
    pub broadcast_id: Uuid,
    pub streamer_id: Uuid,
    pub streamer_name: String,
    /// The title sent by the DJ's software; empty when it sends none.
    pub title: String,
    pub started_at: DateTime<Utc>,
}

/// Longest title taken from DJ software, in characters.
const MAX_TITLE: usize = 500;

/// Joins what the software sent into one line of text.
fn format_title(artist: &str, title: &str) -> String {
    let clean = |text: &str| {
        let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        text.trim().to_owned()
    };
    let (artist, title) = (clean(artist), clean(title));
    let separator = if artist.is_empty() || title.is_empty() { "" } else { " - " };
    format!("{artist}{separator}{title}").chars().take(MAX_TITLE).collect()
}

/// Repairs what a crash left of shows. Must run before the first station
/// starts, because playlists have shows, too.
pub async fn recover(db: &PgPool, config: &Config) {
    if let Err(error) = recordings::recover(db, &PathBuf::from(&config.recordings_dir)).await {
        tracing::error!(%error, "failed to close interrupted shows");
    }
}

/// Starts everything live: opens the port for DJ software and deletes old
/// recordings from time to time. `None` when the port is not available; the
/// stations work without it.
pub async fn start(
    db: PgPool,
    streamers: StreamersMap,
    tls: Arc<TlsService>,
    events: Arc<EventBus>,
    config: &Config,
) -> Option<LiveServer> {
    tokio::spawn(retention(db.clone(), PathBuf::from(&config.recordings_dir)));

    let address = (config.server_host.as_str(), config.live_port);
    match tokio::net::TcpListener::bind(address).await {
        Ok(listener) => {
            tracing::info!(port = config.live_port, "waiting for DJ software");
            Some(LiveServer::start(listener, db, Arc::new(streamers), tls, events))
        }
        Err(error) => {
            tracing::error!(port = config.live_port, %error, "cannot open the port for DJ software; live broadcasts are unavailable");
            None
        }
    }
}

async fn retention(db: PgPool, recordings_dir: PathBuf) {
    let mut hourly = tokio::time::interval(Duration::from_secs(60 * 60));
    loop {
        hourly.tick().await;
        let pruned: Result<(), AppError> = async {
            let days = crate::settings::load(&db).await?.recordings_days;
            recordings::prune_recordings(&db, &recordings_dir, days).await
        }
        .await;
        if let Err(error) = pruned {
            tracing::warn!(%error, "failed to delete old recordings");
        }
    }
}
