pub mod controller;
mod driver;
mod file_check;
pub mod gstreamer;
mod on_air;
mod overlays;
pub mod pipeline;
pub mod queue_manager;
pub mod queue_repository;
pub mod queue_state;
mod recovery;
pub mod runtime;
mod watched;

#[cfg(test)]
pub(crate) mod testsupport;

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use sqlx::PgPool;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, oneshot, watch, Notify};
use tokio::task::JoinHandle;
use uuid::Uuid;

use self::controller::StationController;
use self::on_air::{Logged, OnAir};
use self::pipeline::{PipelineError, PlaybackPipelineFactory, StationPlaybackConfig};
use self::queue_manager::QueueManager;
use self::queue_state::QueueCursor;
use self::runtime::StationRuntime;
use crate::blocks::models::{Placement, PlaySettings};
use crate::broadcast::capture;
use crate::broadcast::clip::ClipSource;
use crate::broadcast::emergency::EmergencyTrack;
use crate::broadcast::engine::{LiveInput, LiveRefused, LiveSession, ProgramEngine};
use crate::broadcast::mastering;
use crate::broadcast::output::{MountOutput, OutputSet, OutputStatus};
use crate::broadcast::processing::delayed;
use crate::campaigns::plays::AdLog;
use crate::emergency::supply::Supply;
use crate::events::{watch_queue, Announcer, EventData, SharedOnAir, StationEvents};
use crate::live::LiveStatus;
use crate::program_recording::{ProgramRecording, Report, Setup};
use crate::shows::ShowRecorder;
use crate::stations::models::QueueItemKind;
use crate::stats::history::PlayHistory;
use crate::stereo_tool::session::{Processing, ProcessingStatus, Settings};

/// The DJ on air. Written by [`on_air`], read wherever a status is
/// published.
pub(crate) type SharedLive = Arc<RwLock<Option<LiveStatus>>>;

/// The title listeners see, and since when. A jingle that hides its title
/// leaves the one of the item before in place.
#[derive(Clone, Debug)]
pub(crate) struct Announced {
    pub item: SongInfo,
    pub since: DateTime<Utc>,
}

/// Written by [`on_air`]. `None` while a DJ or nothing is on air.
pub(crate) type SharedAnnounced = Arc<RwLock<Option<Announced>>>;

/// The song that stands in for the queue, and since when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EmergencyStatus {
    #[serde(flatten)]
    pub track: EmergencyTrack,
    pub started_at: DateTime<Utc>,
}

/// Written by [`on_air`], read wherever a status is published.
pub(crate) type SharedEmergency = Arc<RwLock<Option<EmergencyStatus>>>;

/// One row of the station queue: a song, a TTS block or a jingle.
#[derive(Clone, Serialize, Debug, sqlx::FromRow)]
pub struct SongInfo {
    pub queue_item_id: Uuid,
    /// The queue item id for blocks, which have no song.
    pub song_id: Uuid,
    pub title: String,
    pub artist: String,
    /// The names behind `artist`; empty for blocks.
    pub artists: Vec<String>,
    pub duration: i32,
    pub file_path: String,
    pub position: i32,
    pub cue_in: f64,
    pub cue_out: f64,
    pub cross_start_next: f64,
    pub analyzed: bool,
    pub kind: QueueItemKind,
    /// Speech, or a row of an ad break. No bridge lies over it.
    #[serde(skip)]
    pub is_spoken: bool,
    /// False for jingles that leave the title of the song before in place.
    pub show_title: bool,
    /// Whether it stays in a recording without jingles and speech. True for
    /// songs, never for a row of an ad break.
    #[serde(skip)]
    pub keep_in_recordings: bool,
    /// LUFS and dBTP; `None` until analyzed.
    pub loudness: Option<f32>,
    pub true_peak_db: Option<f32>,
    /// False while a TTS block has no audio, and for overlays. Such rows stay
    /// in the queue state (clients address the current item by index), but
    /// playback passes over them.
    pub playable: bool,
    /// Set for blocks that are heard over the program instead of taking a turn.
    pub overlay: Option<Json<OverlayPlace>>,
}

/// Where and how an overlay is heard.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OverlayPlace {
    pub anchor_item_id: Option<Uuid>,
    pub placement: Placement,
    #[serde(flatten)]
    pub play: PlaySettings,
    /// Set without an anchor: over whatever plays then.
    pub airs_at: Option<DateTime<Utc>>,
    pub by_rule: bool,
    /// Whether its audio exists.
    pub ready: bool,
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
        /// Empty for blocks and DJs.
        artists: Vec<String>,
        duration: i32,
        /// Set while a DJ is on air instead of the queue.
        live: Option<LiveStatus>,
        /// Playback broke down and is started again by itself.
        recovering: bool,
        /// Set while the queue delivers nothing and this is heard instead.
        emergency: Option<EmergencyStatus>,
    },
    #[serde(rename = "song_change")]
    SongChange {
        queue_item_id: Option<Uuid>,
        song_index: usize,
        total: usize,
        elapsed: u64,
        title: String,
        artist: String,
        artists: Vec<String>,
        duration: i32,
        /// Set while a DJ is on air instead of the queue.
        live: Option<LiveStatus>,
    },
}

impl StatusEvent {
    /// The controller knows only the queue.
    fn with_emergency(mut self, shared: &SharedEmergency) -> Self {
        if let Self::State { emergency, .. } = &mut self {
            emergency.clone_from(&shared.read().unwrap_or_else(|error| error.into_inner()));
        }
        self
    }
}

/// How the item on air ends, by itself or with a skip that fades it out.
#[derive(Clone, Debug)]
pub(crate) struct Outlook {
    pub item: Uuid,
    /// Staged to follow by itself.
    pub next: Option<Uuid>,
    /// When what follows by itself begins; negative during a crossfade.
    pub ends_in: TimeDelta,
    /// Mixed already, but not heard yet. A skip cannot change it.
    pub ahead: Duration,
    /// How long a skip fades the item out.
    pub fade_out: Duration,
}

impl Outlook {
    /// How long after a skip the next item is heard.
    pub fn lead(&self) -> Duration {
        self.ahead + self.fade_out
    }

    /// Whether the staged item will be mixed `within` that time, or has been.
    /// Listeners will hear it then, whatever happens to the queue.
    pub fn next_is_mixed(&self, within: Duration) -> bool {
        self.next.is_some() && self.ends_in <= TimeDelta::from_std(self.ahead + within).unwrap_or(TimeDelta::MAX)
    }
}

pub struct StationStreamer {
    runtime: StationRuntime,
    queue: Arc<QueueManager>,
    status_tx: broadcast::Sender<StatusEvent>,
    queue_tx: broadcast::Sender<String>,
    engine: Arc<ProgramEngine>,
    outputs: Arc<OutputSet>,
    processing: Processing,
    recording: ProgramRecording,
    shows: ShowRecorder,
    live: SharedLive,
    announced: SharedAnnounced,
    emergency: SharedEmergency,
    emergency_supply: Supply,
    /// Asks [`OnAir`] to publish the status.
    refresh: Arc<Notify>,
    pauses: mpsc::UnboundedSender<bool>,
    events: StationEvents,
    now_playing: SharedOnAir,
    /// Ends once the play history is complete. Taken by the shutdown.
    on_air: Mutex<Option<JoinHandle<()>>>,
    /// The DJ disconnected last from the panel, and when.
    dismissed: Mutex<Option<(Uuid, Instant)>>,
}

/// DJ software reconnects by itself within seconds, so a DJ who was
/// disconnected from the panel is refused for this long.
const DISMISSAL: Duration = Duration::from_secs(60);

impl StationStreamer {
    /// Without mounts, see [`Self::configure_outputs`]. Broadcasts silence
    /// until something plays.
    pub(crate) async fn new(
        songs: Vec<SongInfo>,
        events: StationEvents,
        db: PgPool,
        prebuffer_bytes: i32,
        music_dir: &str,
        factory: Arc<dyn PlaybackPipelineFactory>,
    ) -> Result<Arc<Self>, PipelineError> {
        let station_id = events.station_id;
        let (status_tx, _) = broadcast::channel(64);
        let (queue_tx, queue_updates) = broadcast::channel(64);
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
            Some((_, heard_overlays, legacy_position, _)) => {
                let mut cursor = QueueCursor::from_position(&songs, legacy_position);
                cursor.consumed_queue_item_ids.extend(heard_overlays);
                cursor
            }
            None => QueueCursor::default(),
        };
        let queue = Arc::new(QueueManager::new_with_cursor(
            db.clone(),
            station_id,
            music_dir.into(),
            songs,
            cursor,
        ));
        let live = SharedLive::default();
        let announced = SharedAnnounced::default();
        let emergency = SharedEmergency::default();
        let (playout_status_tx, playout_status) = broadcast::channel(64);
        let (controller, playout) = StationController::new(
            queue.clone(),
            db.clone(),
            prebuffer_bytes,
            factory,
            playout_status_tx,
            queue_tx.clone(),
            live.clone(),
            events.clone(),
        )
        .await?;
        let (title, title_rx) = watch::channel(playout.metadata.borrow().clone());
        let (processing, mut processor) = Processing::new(station_id);
        let outputs = OutputSet::new(delayed(title_rx, processing.heard()), events.clone());
        let (recording, mut tap) = ProgramRecording::new(station_id, db.clone());
        let (captured, pieces) = capture::channel();
        let (engine, engine_events) = ProgramEngine::start(playout.program, captured, move |samples| processor.process(samples), {
            let outputs = outputs.clone();
            move |block| {
                tap.push(block, Utc::now());
                outputs.push(block);
            }
        })
        .map_err(PipelineError::Initialization)?;
        let engine = Arc::new(engine);
        let shows = ShowRecorder::new(events.clone(), db.clone(), pieces);
        let emergency_supply = Supply::start(engine.clone(), db.clone(), station_id, music_dir.into());
        let runtime = StationRuntime::spawn(controller, playout.events, engine.clone());
        let refresh = Arc::new(Notify::new());
        let (history, entries) = mpsc::unbounded_channel();
        let (pauses, pauses_rx) = mpsc::unbounded_channel();
        tokio::spawn(watch_queue(queue.clone(), queue_updates, events.clone()));
        let on_air = OnAir {
            playback: runtime.clone(),
            engine: engine.clone(),
            queue: queue.clone(),
            live: live.clone(),
            announced: announced.clone(),
            emergency: emergency.clone(),
            published: events.clone(),
            events: engine_events,
            playout_status,
            playout_title: playout.metadata,
            refresh: refresh.clone(),
            pauses: pauses_rx,
            paused: false,
            status: status_tx.clone(),
            title,
            history,
            shows: shows.notices(),
            logged: Logged::Nothing,
            overlays: Vec::new(),
            deck: None,
            release: None,
        };
        let now_playing = SharedOnAir::default();
        let announcer = Announcer::new(db.clone(), events.clone(), now_playing.clone());
        let ads = AdLog::new(db.clone(), station_id);
        let history = PlayHistory::new(db, station_id);
        let on_air = tokio::spawn(async move {
            tokio::join!(on_air.run(), on_air::write_history(history, ads, announcer, entries));
        });
        Ok(Arc::new(Self {
            runtime,
            queue,
            status_tx,
            queue_tx,
            engine,
            outputs,
            processing,
            recording,
            shows,
            live,
            announced,
            emergency,
            emergency_supply,
            refresh,
            pauses,
            events,
            now_playing,
            on_air: Mutex::new(Some(on_air)),
            dismissed: Mutex::default(),
        }))
    }

    /// As if the engine had begun to play this overlay.
    #[cfg(test)]
    pub(crate) async fn overlay_taken(&self, queue_item_id: Uuid) {
        self.runtime.overlay_taken(queue_item_id).await;
        self.runtime.barrier().await.expect("the runtime is alive");
    }

    pub(crate) async fn skip(&self) -> Result<(), PipelineError> {
        self.runtime.skip().await
    }
    /// Fades the song on air out, over the transition time of the station,
    /// and starts the next one.
    pub(crate) async fn skip_with_fade(&self) -> Result<(), PipelineError> {
        self.runtime.skip_with_fade().await
    }
    /// What [`Self::skip_with_fade`] would do now, in the time of the engine's
    /// output. `None` when no item of the queue is heard.
    pub(crate) async fn outlook(&self) -> Result<Option<Outlook>, PipelineError> {
        let mut outlook = self.runtime.outlook().await?;
        if let Some(outlook) = &mut outlook {
            let delay = self.processing.heard().borrow().delay;
            outlook.ahead += delay;
            outlook.ends_in += TimeDelta::from_std(delay).unwrap_or_default();
        }
        Ok(outlook)
    }
    pub(crate) async fn play(&self) -> Result<(), PipelineError> {
        // Precedes the song that is heard then.
        let _ = self.pauses.send(false);
        let played = self.runtime.play().await;
        if !matches!(played, Err(PipelineError::LiveOnAir)) {
            // Also after a failure, which is no pause.
            self.engine.set_paused(false);
        }
        played?;
        self.refresh.notify_one();
        Ok(())
    }
    pub(crate) async fn pause(&self) -> Result<(), PipelineError> {
        self.runtime.pause().await?;
        self.engine.set_paused(true);
        let _ = self.pauses.send(true);
        self.refresh.notify_one();
        Ok(())
    }
    /// Phase A of the terminal shutdown: enqueues the `Shutdown` command
    /// and returns its completion barrier (see
    /// [`StationRuntime::begin_shutdown`]). Successful return = the
    /// runtime is terminal from here on; the caller must hand the receiver
    /// to a cancellation-independent cleanup task, without awaiting
    /// anything in between. The receiver resolves once the mounts are
    /// released too, so a restart can connect them again.
    pub(crate) async fn begin_shutdown(&self) -> Result<oneshot::Receiver<Result<(), PipelineError>>, PipelineError> {
        match self.runtime.begin_shutdown().await {
            Ok(stopped) => Ok(self.end_program(async move {
                stopped
                    .await
                    .unwrap_or_else(|_| Err(PipelineError::Pipeline("station runtime stopped".to_owned())))
            })),
            Err(error) => {
                // The runtime is gone already, but the mounts may still be
                // connected.
                let _ = self.end_program(std::future::ready(Ok(()))).await;
                Err(error)
            }
        }
    }

    /// Silences the station, disconnects the DJ, releases the mounts and
    /// completes the recordings in a task of its own. Resolves with the result
    /// of `playout_stopped`.
    fn end_program(
        &self,
        playout_stopped: impl Future<Output = Result<(), PipelineError>> + Send + 'static,
    ) -> oneshot::Receiver<Result<(), PipelineError>> {
        self.processing.stop();
        self.emergency_supply.stop();
        self.engine.stop();
        let outputs = self.outputs.clone();
        let recording = self.recording.finish();
        let shows = self.shows.finish();
        let on_air = self.on_air.lock().unwrap_or_else(|error| error.into_inner()).take();
        let (done, receiver) = oneshot::channel();
        tokio::spawn(async move {
            let (result, (), (), ()) = tokio::join!(playout_stopped, outputs.shutdown(), recording, shows);
            if let Some(on_air) = on_air {
                let _ = on_air.await;
            }
            let _ = done.send(result);
        });
        receiver
    }

    pub async fn shutdown(&self) {
        if let Ok(done) = self.begin_shutdown().await {
            let _ = done.await;
        }
    }
    pub(crate) async fn status(&self) -> Result<StatusEvent, PipelineError> {
        Ok(self.runtime.status().await?.with_emergency(&self.emergency))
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
                artists,
                duration,
                live,
                recovering,
                emergency,
            } => Ok(serde_json::json!({
                "playing": playing, "queue_item_id": queue_item_id, "song_index": song_index, "total": total, "elapsed": elapsed,
                "title": title, "artist": artist, "artists": artists, "duration": duration, "live": live,
                "recovering": recovering, "emergency": emergency,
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
    /// What plays from a queue row.
    pub(crate) fn song_info(&self, queue_item_id: Uuid) -> Option<SongInfo> {
        self.queue.song_by_queue_item_id(queue_item_id)
    }
    /// What listeners see during a jingle that hides its title.
    pub(crate) fn announced(&self) -> Option<Announced> {
        self.announced.read().unwrap_or_else(|error| error.into_inner()).clone()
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
        // The loudness applies to the songs for an emergency, too.
        self.emergency_supply.refresh();
        self.runtime.update_config(config).await
    }

    /// Reads the settings for an emergency again, and its songs.
    pub(crate) fn refresh_emergency(&self) {
        self.emergency_supply.refresh();
    }

    /// Puts a DJ on air. The returned input takes their decoded audio.
    pub(crate) async fn connect_live(&self, session: LiveSession) -> Result<LiveInput, LiveRefused> {
        let dismissed = *self.dismissed.lock().unwrap_or_else(|error| error.into_inner());
        if dismissed.is_some_and(|(streamer, at)| streamer == session.streamer_id && at.elapsed() < DISMISSAL) {
            return Err(LiveRefused::Dismissed);
        }
        self.engine.connect(session)
    }

    /// The title sent by the DJ's software. Ignored for a broadcast that is
    /// not the current one.
    pub(crate) fn set_live_title(&self, broadcast_id: Uuid, title: String) {
        self.engine.set_title(broadcast_id, title);
    }

    /// Disconnects the DJ, even one who is not heard yet, and keeps them out
    /// for [`DISMISSAL`]. `false` when there is none.
    pub(crate) fn disconnect_live(&self) -> bool {
        let streamer = self.engine.connected_streamer();
        let kicked = self.engine.kick();
        if let Some(streamer) = streamer.filter(|_| kicked) {
            *self.dismissed.lock().unwrap_or_else(|error| error.into_inner()) = Some((streamer, Instant::now()));
        }
        kicked
    }

    /// The DJ whose software is connected, heard or not.
    pub(crate) fn connected_streamer(&self) -> Option<Uuid> {
        self.engine.connected_streamer()
    }

    /// Plays a jingle at once over whatever is on air, a DJ included.
    /// `keep` says whether it is part of a recording without jingles.
    pub(crate) fn play_on_deck(&self, title: String, source: ClipSource, duck: f32, keep: bool) -> std::io::Result<()> {
        self.engine.play_on_deck(title, source, duck, keep)
    }

    /// Fades out the jingle of [`Self::play_on_deck`], if one is heard.
    pub(crate) fn stop_deck(&self) {
        self.engine.stop_deck();
    }

    /// The DJ who is heard now.
    pub(crate) fn live_status(&self) -> Option<LiveStatus> {
        self.live.read().unwrap_or_else(|error| error.into_inner()).clone()
    }

    /// The last `song.changed`, unless nothing is audible now.
    pub(crate) fn now_playing(&self) -> Option<Arc<EventData>> {
        self.now_playing.lock().unwrap_or_else(|error| error.into_inner()).clone()
    }

    pub(crate) fn events(&self) -> &StationEvents {
        &self.events
    }

    pub(crate) fn output_status(&self) -> Vec<OutputStatus> {
        self.outputs.status()
    }

    /// Connects and disconnects mounts so that they match `outputs`.
    pub(crate) fn configure_outputs(&self, outputs: Vec<MountOutput>) {
        self.outputs.configure(outputs);
    }

    /// Applies to the program at once, without interrupting the mounts.
    pub(crate) fn configure_processing(&self, settings: Option<Settings>) {
        self.processing.configure(settings);
    }

    /// Applies at once; `None` turns master_me off.
    pub(crate) fn configure_mastering(&self, settings: Option<mastering::Settings>) {
        self.engine.configure_mastering(settings);
    }

    pub(crate) fn mastering_status(&self) -> mastering::Status {
        self.engine.mastering_status()
    }

    pub(crate) fn processing_status(&self) -> ProcessingStatus {
        self.processing.status()
    }

    /// Applies at once; `None` turns the recording of the program off.
    pub(crate) fn configure_recording(&self, setup: Option<Setup>) {
        self.recording.configure(setup);
    }

    pub(crate) fn recording_status(&self) -> Report {
        self.recording.status()
    }

    /// Where the recordings of shows go. None are made without it.
    pub(crate) fn configure_shows(&self, recordings_dir: PathBuf) {
        self.shows.configure(recordings_dir);
    }

    /// Must follow every change of what is recorded.
    pub(crate) fn refresh_shows(&self) {
        self.shows.refresh();
    }
}

impl Drop for StationStreamer {
    /// The audio thread would otherwise outlive a streamer that was never
    /// shut down.
    fn drop(&mut self) {
        self.engine.stop();
    }
}
