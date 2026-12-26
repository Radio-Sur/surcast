pub mod controller;
mod driver;
pub mod gstreamer;
pub mod pipeline;
pub mod queue_manager;
pub mod queue_repository;
pub mod queue_state;
pub mod runtime;

#[cfg(test)]
pub(crate) mod testsupport;

use serde::Serialize;
use sqlx::PgPool;
use std::sync::Arc;
use tokio::sync::broadcast;
use uuid::Uuid;

use self::controller::StationController;
use self::pipeline::{PipelineError, PlaybackPipelineFactory, StationPlaybackConfig};
use self::queue_manager::QueueManager;
use self::queue_state::QueueCursor;
use self::runtime::StationRuntime;

/// One row of the station queue: a song or a TTS block.
#[derive(Clone, Serialize, Debug, sqlx::FromRow)]
pub struct SongInfo {
    pub queue_item_id: Uuid,
    /// The queue item id for TTS blocks, which have no song.
    pub song_id: Uuid,
    pub title: String,
    pub artist: String,
    pub duration: i32,
    pub file_path: String,
    pub position: i32,
    pub cue_in: f64,
    pub cue_out: f64,
    pub cross_start_next: f64,
    pub analyzed: bool,
    pub is_tts: bool,
    /// False while a TTS block has no audio. Such rows stay in the queue
    /// state (clients address the current item by index), but playback
    /// passes over them.
    pub playable: bool,
}

#[derive(Clone, Serialize, Debug)]
#[serde(tag = "type", content = "data")]
pub enum StatusEvent {
    #[serde(rename = "state")]
    State {
        playing: bool,
        /// The current queue row. `song_index` shifts whenever rows before it
        /// are removed, and queue updates are sent separately.
        queue_item_id: Option<Uuid>,
        song_index: usize,
        total: usize,
        elapsed: u64,
        title: String,
        artist: String,
        duration: i32,
    },
    #[serde(rename = "song_change")]
    SongChange {
        queue_item_id: Option<Uuid>,
        song_index: usize,
        total: usize,
        elapsed: u64,
        title: String,
        artist: String,
        duration: i32,
    },
}

pub struct StationStreamer {
    runtime: StationRuntime,
    queue: Arc<QueueManager>,
    status_tx: broadcast::Sender<StatusEvent>,
    queue_tx: broadcast::Sender<String>,
}

impl StationStreamer {
    pub(crate) async fn new(
        songs: Vec<SongInfo>,
        mount: &str,
        station_id: Uuid,
        db: PgPool,
        prebuffer_bytes: i32,
        music_dir: &str,
        factory: Arc<dyn PlaybackPipelineFactory>,
    ) -> Result<Arc<Self>, PipelineError> {
        let (status_tx, _) = broadcast::channel(64);
        let (queue_tx, _) = broadcast::channel(64);
        let cursor_row = sqlx::query_as::<_, (Option<Uuid>, Vec<Uuid>, i32, i16)>(
            "SELECT current_queue_item_id, consumed_queue_item_ids, current_song_index, current_queue_cursor_format FROM stations WHERE id = $1",
        )
        .bind(station_id)
        .fetch_optional(&db)
        .await
        .map_err(|error| PipelineError::Pipeline(error.to_string()))?;
        let cursor = match cursor_row {
            Some((current_queue_item_id, consumed_queue_item_ids, legacy_position, 1)) => QueueCursor {
                current_queue_item_id,
                consumed_queue_item_ids,
                legacy_position,
            },
            Some((_, _, legacy_position, _)) => QueueCursor::from_position(&songs, legacy_position),
            None => QueueCursor::default(),
        };
        let queue = Arc::new(QueueManager::new_with_cursor(
            db.clone(),
            station_id,
            music_dir.into(),
            songs,
            cursor,
        ));
        let (controller, events) = StationController::new(
            queue.clone(),
            db,
            mount,
            prebuffer_bytes,
            factory,
            status_tx.clone(),
            queue_tx.clone(),
        )
        .await?;
        let runtime = StationRuntime::spawn(controller, events);
        Ok(Arc::new(Self {
            runtime,
            queue,
            status_tx,
            queue_tx,
        }))
    }

    pub(crate) async fn skip(&self) -> Result<(), PipelineError> {
        self.runtime.skip().await
    }
    pub(crate) async fn play(&self) -> Result<(), PipelineError> {
        self.runtime.play().await
    }
    pub(crate) async fn pause(&self) -> Result<(), PipelineError> {
        self.runtime.pause().await
    }
    /// Phase A of the terminal shutdown: enqueues the `Shutdown` command
    /// and returns its completion barrier (see
    /// [`StationRuntime::begin_shutdown`]). Successful return = the
    /// runtime is terminal from here on; the caller must hand the receiver
    /// to a cancellation-independent cleanup task, without awaiting
    /// anything in between.
    pub(crate) async fn begin_shutdown(&self) -> Result<tokio::sync::oneshot::Receiver<Result<(), PipelineError>>, PipelineError> {
        self.runtime.begin_shutdown().await
    }

    pub(crate) async fn reconnect(&self) -> Result<(), PipelineError> {
        self.runtime.reconnect().await
    }

    pub async fn shutdown(&self) {
        let _ = self.runtime.shutdown().await;
    }
    pub(crate) async fn status(&self) -> Result<StatusEvent, PipelineError> {
        self.runtime.status().await
    }
    pub(crate) async fn status_json(&self) -> Result<serde_json::Value, PipelineError> {
        match self.status().await? {
            StatusEvent::State {
                playing,
                queue_item_id,
                song_index,
                total,
                elapsed,
                title,
                artist,
                duration,
            } => Ok(serde_json::json!({
                "playing": playing, "queue_item_id": queue_item_id, "song_index": song_index, "total": total, "elapsed": elapsed,
                "title": title, "artist": artist, "duration": duration,
            })),
            StatusEvent::SongChange { .. } => unreachable!(),
        }
    }
    pub(crate) fn current_song_index(&self) -> usize {
        self.queue.current_song_index()
    }
    pub(crate) fn current_song_info(&self) -> Option<SongInfo> {
        self.queue.current_song_info()
    }
    pub(crate) fn subscribe_status(&self) -> broadcast::Receiver<StatusEvent> {
        self.status_tx.subscribe()
    }
    pub(crate) fn subscribe_queue(&self) -> broadcast::Receiver<String> {
        self.queue_tx.subscribe()
    }
    pub(crate) async fn push_queue_update(&self) -> Result<(), PipelineError> {
        self.runtime.push_queue_update().await
    }
    pub(crate) async fn trim_played_items(&self) -> Result<(), PipelineError> {
        self.runtime.trim_played_items().await
    }
    pub(crate) async fn reload_songs(&self, songs: Vec<SongInfo>, align_next: bool) -> Result<(), PipelineError> {
        self.runtime.reload(songs, align_next).await
    }

    pub(crate) async fn update_config(&self, config: StationPlaybackConfig) -> Result<(), PipelineError> {
        self.runtime.update_config(config).await
    }
}
