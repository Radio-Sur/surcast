use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::Local;
use sqlx::PgPool;
use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::{broadcast, oneshot, watch, Mutex as TokioMutex, Notify, OwnedMutexGuard, Semaphore};
use uuid::Uuid;

use crate::api::{AppState, StreamersMap};
use crate::auth::permissions::StationPermission;
use crate::blocks::models::{Placement, PlaySettings};
use crate::broadcast::output::OutputState;
use crate::config::Config;
use crate::errors::{AppError, DbResult};
use crate::events::{EventBus, EventData, StationEvents};
use crate::logs::audit::Actor;
use crate::scheduling::service::auto_fill::count_upcoming;
use crate::scheduling::service::replace_out_of_date;
use crate::stations::models::Station;
use crate::stations::repository;
use crate::stereo_tool::Installation;
use crate::streamer::gstreamer::GStreamerPipelineFactory;
use crate::streamer::pipeline::{LoudnessConfig, PipelineError, StationPlaybackConfig};
use crate::streamer::{StationStreamer, StatusEvent};

/// How long work that concerns several stations waits for one of them.
const STATION_PATIENCE: Duration = Duration::from_secs(10);

/// How long the state of a station is waited for.
const STATUS_PATIENCE: Duration = Duration::from_secs(2);

/// How many stations are restored at the same time.
const RESTORES_AT_ONCE: usize = 4;

/// Serializes control-plane lifecycle transitions (Play / Stop / Restart /
/// Delete) per station. Transitions are rare and scoped to one station, so
/// one async mutex per station is enough: station A's pipeline
/// initialization never blocks station B, and a transition never holds a
/// `std` mutex across an `.await`.
///
/// The registry holds a `Weak` handle per station and prunes entries whose
/// mutex no longer has any holder or waiter, so finished transitions for
/// unused UUIDs (including raw-UUID 404s) never grow the map permanently.
/// `Weak::upgrade` is atomic: two concurrent callers for the same station
/// always observe the same mutex, and an entry can never be dropped while a
/// guard or a waiter keeps its `Arc` alive.
///
/// Every transition must hold the guard for its whole duration and must NOT
/// re-enter it (no recursive locking): transitions compose via the `_locked`
/// helpers, which assume the guard is already held.
/// A station-scoped change notification for observers that have no runtime
/// to listen to (no-runtime WebSocket subscribers). Events identify the
/// station, so a change to station B never wakes subscribers of station A
/// into a DB read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StationEvent {
    /// A lifecycle transition of the station finished (desired state may
    /// have changed, or the station may have been deleted).
    Lifecycle { station_id: Uuid },
    /// The station's queue changed through a central queue sync.
    Queue { station_id: Uuid },
}

pub struct StationLifecycleLocks {
    locks: TokioMutex<HashMap<Uuid, Weak<TokioMutex<()>>>>,
    hooks: LifecycleTestHooks,
    /// Station-scoped change notifications (see [`StationEvent`]). A
    /// broadcast channel is used instead of a single shared watch value so
    /// that two rapid changes of different stations cannot collapse into
    /// one wakeup; receivers filter by `station_id` without touching the DB.
    notifications: broadcast::Sender<StationEvent>,
    /// Goes to every runtime started under these locks.
    events: Arc<EventBus>,
    /// Where stations that start find the sound processing program. Set by
    /// the router; without it nothing is processed.
    pub(crate) stereo_tool: OnceLock<Installation>,
    /// Where stations that start record their program and shows. Set by the
    /// router, too.
    pub(crate) recordings_dir: OnceLock<PathBuf>,
    /// The server stops, so no station may start any more. Set while the map
    /// of streamers is locked, and read under the same lock before a streamer
    /// is added: either [`stop_stations`] finds it there, or it never gets in.
    stopping: AtomicBool,
}

/// With events that nobody reads.
impl Default for StationLifecycleLocks {
    fn default() -> Self {
        Self::new(EventBus::new())
    }
}

impl StationLifecycleLocks {
    pub fn new(events: Arc<EventBus>) -> Self {
        let (notifications, _) = broadcast::channel(64);
        Self {
            locks: TokioMutex::new(HashMap::new()),
            hooks: LifecycleTestHooks::default(),
            notifications,
            events,
            stereo_tool: OnceLock::new(),
            recordings_dir: OnceLock::new(),
            stopping: AtomicBool::new(false),
        }
    }

    /// Notifies no-runtime subscribers that the station's lifecycle state
    /// may have changed (persisted desired state or station deletion).
    pub(crate) fn notify_lifecycle_changed(&self, station_id: Uuid) {
        let _ = self.notifications.send(StationEvent::Lifecycle { station_id });
    }

    /// Notifies no-runtime subscribers that the station's queue changed
    /// through the central queue sync (no runtime exists to broadcast it).
    pub(crate) fn notify_queue_changed(&self, station_id: Uuid) {
        let _ = self.notifications.send(StationEvent::Queue { station_id });
    }

    /// Receives station change notifications. `Lagged` means events were
    /// dropped; the receiver must do a full re-check of its own station.
    pub(crate) fn subscribe_notifications(&self) -> broadcast::Receiver<StationEvent> {
        self.notifications.subscribe()
    }

    /// Acquires the per-station lifecycle lock. The returned owned guard
    /// lives as long as the transition; dropping it releases the station.
    /// The guard owns the `Arc` of the per-station `TokioMutex` itself, so
    /// it can be moved into a detached task (terminal shutdown cleanup)
    /// without keeping the whole lock registry alive.
    pub async fn lock(&self, station_id: Uuid) -> OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self.locks.lock().await;
            // Prune entries nobody holds or waits on anymore: a strong count
            // of zero means the last guard dropped and no waiter keeps the
            // `Arc` alive, so that mutex can never be acquired again.
            locks.retain(|_, weak| weak.strong_count() > 0);
            match locks.get(&station_id).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    let lock = Arc::new(TokioMutex::new(()));
                    locks.insert(station_id, Arc::downgrade(&lock));
                    lock
                }
            }
        };
        match lock.clone().try_lock_owned() {
            Ok(guard) => guard,
            Err(_) => {
                // Test support: the station mutex is genuinely held by
                // another transition — report the contention, then wait on
                // the real mutex (no hook blocks the transition here).
                self.hooks.lock_contended.bump();
                lock.lock_owned().await
            }
        }
    }

    /// Test support: lifecycle test hooks scoped to this instance (no-op
    /// unless armed). Each backend session owns its locks, so interleaving
    /// a concurrency test can never leak into another session's restore.
    pub fn test_hooks(&self) -> &LifecycleTestHooks {
        &self.hooks
    }
}

/// Test support: deterministic interleaving points for lifecycle
/// transitions, scoped to one [`StationLifecycleLocks`] instance (one
/// backend session). Arming a hook in a concurrency test can never affect
/// a different session's startup restore or a later test. Hooks are no-ops
/// unless armed.
#[derive(Default)]
pub struct LifecycleTestHooks {
    /// Reports that a transition found the per-station mutex held by
    /// another transition (it then waits on the real mutex, unhooked).
    pub lock_contended: ContendSignal,
    /// Parked inside a start transition, after persistence, before the
    /// runtime is created (the lock is held).
    pub before_runtime_create: LifecycleHook,
    /// Parked inside a stop transition, before persistence/teardown (the
    /// lock is held).
    pub before_stop: LifecycleHook,
}

/// Monotonic counter of observed contention on a station mutex (test
/// support). A watcher created BEFORE the concurrent command resolves when
/// the counter passes its recorded value: deterministic, and — unlike a
/// `Notify` permit — no stale signal can leak between scenarios.
pub struct ContendSignal {
    sender: watch::Sender<u64>,
    _keep_alive: watch::Receiver<u64>,
}

impl Default for ContendSignal {
    fn default() -> Self {
        let (sender, keep_alive) = watch::channel(0);
        Self {
            sender,
            _keep_alive: keep_alive,
        }
    }
}

impl ContendSignal {
    /// Records one observed contention event (test support).
    fn bump(&self) {
        let _ = self.sender.send_if_modified(|count| {
            *count += 1;
            true
        });
    }

    /// Test support: a watcher that resolves once contention is observed
    /// after this call. Create it BEFORE spawning the concurrent command.
    pub fn contend_watcher(&self) -> ContendWatcher {
        let mut receiver = self.sender.subscribe();
        let before = *receiver.borrow_and_update();
        ContendWatcher { receiver, before }
    }
}

/// Test support: the waiting half of [`ContendSignal`].
pub struct ContendWatcher {
    receiver: watch::Receiver<u64>,
    before: u64,
}

impl ContendWatcher {
    /// Waits (bounded) until a transition observed the station mutex busy.
    pub async fn wait(&mut self, what: &str) -> Result<(), Box<dyn std::error::Error>> {
        match tokio::time::timeout(Duration::from_secs(10), self.receiver.wait_for(|count| *count > self.before)).await {
            Err(_) => Err(Box::new(std::io::Error::other(format!("timed out waiting for {what}")))),
            Ok(Err(_)) => Err(Box::new(std::io::Error::other(
                // The sender is gone: a closed channel is NOT an observed
                // contention signal and must never pass the watcher.
                "contention signal closed before contention was observed",
            ))),
            Ok(Ok(_)) => Ok(()),
        }
    }
}

/// State of one lifecycle hook; transitions only park while `Armed`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HookState {
    /// The hook does not intercept transitions.
    Disarmed,
    /// A transition reaching the hook parks until `Released`/`Disarmed`.
    Armed,
    /// A parked transition may continue (single-shot release).
    Released,
}

/// One deterministic interleaving point (test support).
///
/// `wait` parks the transition on a `watch` channel instead of a bare
/// `Notify`: `disarm` publishes `Disarmed`, which wakes every parked
/// transition and lets it finish — failure-safe cleanup with no stale
/// permits (a later test that re-arms starts from a clean state).
pub struct LifecycleHook {
    state: watch::Sender<HookState>,
    /// Keeps the channel open: `watch::Sender::send` drops the value and
    /// returns `Err` when every receiver is gone, which would make the
    /// hooks permanently no-ops.
    _keep_alive: watch::Receiver<HookState>,
    entered: Notify,
}

impl Default for LifecycleHook {
    fn default() -> Self {
        let (state, keep_alive) = watch::channel(HookState::Disarmed);
        Self {
            state,
            _keep_alive: keep_alive,
            entered: Notify::new(),
        }
    }
}

impl LifecycleHook {
    /// Signals the test that the transition reached this hook, then waits
    /// until the hook leaves `Armed` (release or disarm). Only armed hooks
    /// park: a session spawn (startup restore) that passes the same code
    /// path while a test is not interleaving commands must never block.
    async fn wait(&self) {
        if *self.state.borrow() != HookState::Armed {
            return;
        }
        self.entered.notify_one();
        let mut state = self.state.subscribe();
        // The sender outlives every transition (the session owns it), so
        // `wait_for` can only fail if the session was dropped — which must
        // also unblock the transition.
        let _ = state.wait_for(|s| *s != HookState::Armed).await;
    }

    /// Arms the hook for the duration of one concurrency test.
    pub fn arm(&self) {
        let _ = self.state.send(HookState::Armed);
    }

    /// Releases a transition parked at this hook.
    pub fn release(&self) {
        let _ = self.state.send(HookState::Released);
    }

    /// Disarms the hook and wakes every transition parked at it, so
    /// failure-safe cleanup cannot leave a request hung.
    pub fn disarm(&self) {
        let _ = self.state.send(HookState::Disarmed);
    }

    /// Waits until a transition is parked at this hook.
    pub fn entered(&self) -> &Notify {
        &self.entered
    }
}

pub(crate) async fn resolve_station_id(db: &PgPool, id_or_slug: &str) -> Result<Uuid, AppError> {
    if let Ok(uuid) = Uuid::parse_str(id_or_slug) {
        return Ok(uuid);
    }
    repository::resolve_station_id_from_slug(db, id_or_slug).await
}

/// Reloads a station's runtime songs after a queue mutation and broadcasts
/// the fresh queue. The central sync point for every external/control-plane
/// queue mutation (REST handlers, schedule fill): each such path ends here.
/// Runtime-internal mutations (the streamer's own `QueueRepository`
/// consume/trim) are NOT routed through this helper — they reload and
/// broadcast inside the runtime, where no-runtime observers do not exist
/// because the path only runs while the runtime is alive. When the station
/// has NO runtime (a stopped station's queue changed), no runtime is
/// created — no-runtime observers are notified instead and fetch a read-only
/// DB snapshot themselves.
///
/// The helper runs under the SAME per-station lifecycle lock as Play/Stop/
/// Restart: a queue mutation cannot "miss" an in-flight runtime creation.
/// Without the lock, the sync could see "no runtime" while Play holds the
/// lock and is about to insert a runtime built from a stale queue read —
/// the mutation would then end up in the DB only, and nobody would ever
/// reload the runtime. Under the lock the two orderings are both correct:
/// Play first → the sync reloads the fresh runtime it inserted; sync first
/// → Play's runtime creation reads the queue rows the mutation already
/// persisted.
pub(crate) async fn sync_streamer_songs(
    db: &PgPool,
    streamers: &StreamersMap,
    lifecycle: &StationLifecycleLocks,
    music_dir: &str,
    station_id: Uuid,
    align_next: bool,
) -> Result<(), AppError> {
    let _guard = lifecycle.lock(station_id).await;

    let has_runtime = {
        let map = streamers.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&station_id).is_some()
    };
    if !has_runtime {
        lifecycle.notify_queue_changed(station_id);
        let mut connection = db.acquire().await.db_error("failed to acquire a connection")?;
        let songs_ahead = count_upcoming(&mut connection, station_id).await?;
        lifecycle.events.publish(Some(station_id), EventData::QueueChanged { songs_ahead });
        return Ok(());
    }

    let songs = repository::find_station_song_info(db, station_id, music_dir).await?;

    let streamer = {
        let map = streamers.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&station_id).cloned()
    };
    if let Some(streamer) = streamer {
        streamer
            .reload_songs(songs, align_next)
            .await
            .map_err(|_| AppError::stream("Stream reload failed".to_string()).with_code("STREAM_SYNC_FAILED"))?;
    }
    if let Some(streamer) = {
        let map = streamers.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&station_id).cloned()
    } {
        streamer.trim_played_items().await.map_err(|error| {
            tracing::error!(station_id = %station_id, %error, "stream queue trim failed");
            AppError::from_pipeline(&error, "Stream queue sync failed".to_string())
        })?;
        streamer.push_queue_update().await.map_err(|error| {
            tracing::error!(station_id = %station_id, %error, "stream queue push failed");
            AppError::from_pipeline(&error, "Stream queue sync failed".to_string())
        })?;
    }
    Ok(())
}

/// Fan-out: runs [`sync_streamer_songs`] for every station affected by one
/// structural queue mutation (e.g. a global song delete). The caller passes
/// a deduplicated list, so each station is synced exactly once — a runtime
/// is reloaded once, a runtime-less station gets one station-scoped queue
/// notification.
///
/// Attempts ALL stations even when one fails: the DB mutation is already
/// done, so one broken runtime must never deprive the remaining affected
/// stations of their reload / queue notification. The first error is
/// returned at the end.
pub(crate) async fn sync_station_queues(
    db: &PgPool,
    streamers: &StreamersMap,
    lifecycle: &Arc<StationLifecycleLocks>,
    music_dir: &str,
    station_ids: impl IntoIterator<Item = Uuid>,
    align_next: bool,
) -> Result<(), AppError> {
    for_each_station(station_ids, "queue sync", |station_id| {
        let (db, streamers, lifecycle, music_dir) = (db.clone(), streamers.clone(), lifecycle.clone(), music_dir.to_owned());
        async move { sync_streamer_songs(&db, &streamers, &lifecycle, &music_dir, station_id, align_next).await }
    })
    .await
}

/// Carries out `work` for all these stations at the same time, so that one
/// that hangs holds up neither the others nor, for longer than
/// [`STATION_PATIENCE`], the caller. Returns the first error, in the order of
/// the stations. All errors are logged as failures of `what`.
pub(crate) async fn for_each_station<F>(
    station_ids: impl IntoIterator<Item = Uuid>,
    what: &'static str,
    work: impl Fn(Uuid) -> F,
) -> Result<(), AppError>
where
    F: Future<Output = Result<(), AppError>> + Send + 'static,
{
    for_each_station_within(STATION_PATIENCE, station_ids, what, work).await
}

async fn for_each_station_within<F>(
    patience: Duration,
    station_ids: impl IntoIterator<Item = Uuid>,
    what: &'static str,
    work: impl Fn(Uuid) -> F,
) -> Result<(), AppError>
where
    F: Future<Output = Result<(), AppError>> + Send + 'static,
{
    let visits = station_ids
        .into_iter()
        .map(|station_id| visit_station(patience, station_id, what, work(station_id)));
    futures::future::join_all(visits).await.into_iter().collect()
}

/// Waits for `work`, but no longer than `patience`. After that it goes on in
/// its own task: cancelled halfway it would leave the station between two
/// states.
async fn visit_station(
    patience: Duration,
    station_id: Uuid,
    what: &'static str,
    work: impl Future<Output = Result<(), AppError>> + Send + 'static,
) -> Result<(), AppError> {
    let task = tokio::spawn(async move {
        let result = work.await;
        if let Err(error) = &result {
            tracing::error!(%station_id, %error, "{what} failed");
        }
        result
    });
    match tokio::time::timeout(patience, task).await {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => Err(AppError::internal(format!("{what} failed: {error}"))),
        Err(_) => {
            tracing::warn!(%station_id, "{what} takes long and goes on in the background");
            Ok(())
        }
    }
}

pub(crate) async fn sync_streamer_playback_config(streamers: &StreamersMap, station: &Station) -> Result<(), AppError> {
    let streamer = {
        let map = streamers.lock().unwrap_or_else(|error| error.into_inner());
        map.get(&station.id).cloned()
    };
    let Some(streamer) = streamer else {
        return Ok(());
    };

    let config = StationPlaybackConfig::from_persisted(
        &station.transition_mode,
        station.default_fade_ms,
        station.autocue_fade_max_ms,
        station.prebuffer_bytes,
        LoudnessConfig {
            enabled: station.loudness_enabled,
            target: station.loudness_target,
        },
    )
    .map_err(|error| {
        tracing::error!(station_id = %station.id, %error, "invalid persisted playback configuration");
        AppError::from_pipeline(&error, "Stream configuration failed".to_string())
    })?;
    streamer.update_config(config).await.map_err(|error| {
        tracing::error!(station_id = %station.id, %error, "stream configuration update failed");
        AppError::from_pipeline(&error, "Stream configuration failed".to_string())
    })
}

/// Reloads the station's runtime, or creates it if there is none.
async fn get_or_create_streamer_for_station(
    db: &PgPool,
    streamers: &StreamersMap,
    lifecycle: &StationLifecycleLocks,
    music_dir: &str,
    events: StationEvents,
) -> Result<Arc<StationStreamer>, AppError> {
    let station_id = events.station_id;
    let station = repository::find_station_by_id(db, station_id)
        .await?
        .ok_or_else(|| AppError::not_found("Station not found".into()))?;

    let existing = find_streamer(streamers, station_id);
    if existing.is_none() {
        crate::campaigns::plays::skip_heard_spot(db, station_id).await?;
    }
    let songs = repository::find_station_song_info(db, station_id, music_dir).await?;
    if let Some(existing) = existing {
        // Reload is passive: the caller owns the subsequent Play command.
        // Empty snapshots must also replace stale rows from a previous run.
        existing.reload_songs(songs, false).await.map_err(|error| {
            tracing::error!(station_id = %station_id, %error, "stream queue reload failed");
            AppError::from_pipeline(&error, "Stream queue reload failed".to_string())
        })?;
        return Ok(existing);
    }

    if songs.is_empty() {
        tracing::info!("Station queue is empty, creating idle streamer for {station_id}");
    }
    let mounts = crate::mounts::outputs_for(db, station_id).await?;
    let streamer = StationStreamer::new(
        songs,
        events,
        db.clone(),
        station.prebuffer_bytes,
        music_dir,
        Arc::new(GStreamerPipelineFactory::default()),
    )
    .await
    .map_err(|error| {
        tracing::error!(station_id = %station_id, error = %error, "GStreamer pipeline initialization failed");
        AppError::from_pipeline(&error, "Stream initialization failed".to_string())
    })?;
    // Precedes everything the station does.
    if !streamer.events().restored {
        streamer.events().publish(EventData::StationStarted {});
    }
    streamer.configure_outputs(mounts);
    let is_stopping = {
        let mut map = streamers.lock().unwrap_or_else(|e| e.into_inner());
        let is_stopping = lifecycle.stopping.load(Ordering::Relaxed);
        if !is_stopping {
            map.insert(station_id, streamer.clone());
        }
        is_stopping
    };
    if is_stopping {
        streamer.shutdown().await;
        return Err(AppError::stream("The server is stopping".to_string()).with_code("SERVICE_UNAVAILABLE"));
    }
    Ok(streamer)
}

/// Control-plane Play shared by REST and WebSocket: persists the user's
/// desired state (`started`) and starts the runtime, serialized with every
/// other lifecycle transition of the same station. `is_started` keeps the
/// user's intent even when the pipeline fails to start (e.g. Icecast is
/// down) — a transient failure must not turn the decision into `stopped`.
///
/// Cancellation boundary: the ENTIRE mutating phase runs in the detached
/// [`run_committed_start`] task. The caller owns only the guard
/// acquisition and the JoinHandle await; from the first
/// `set_station_started(true)` await on, ownership (guard, DB pool,
/// streamers, lifecycle, music_dir) belongs to the task, so caller
/// cancellation can never suppress the lifecycle notification or the
/// runtime-start attempt after the persistence committed. Dropping the
/// JoinHandle does not cancel the task.
pub(crate) async fn start_station(
    db: &PgPool,
    streamers: &StreamersMap,
    lifecycle: &Arc<StationLifecycleLocks>,
    music_dir: &str,
    station_id: Uuid,
) -> Result<Arc<StationStreamer>, AppError> {
    let guard = lifecycle.lock(station_id).await;
    let db = db.clone();
    let streamers = Arc::clone(streamers);
    let lifecycle = Arc::clone(lifecycle);
    let music_dir = music_dir.to_owned();
    let operation = tokio::spawn(run_committed_start(db, streamers, lifecycle, music_dir, station_id, guard));
    operation.await.map_err(|error| {
        tracing::error!(station_id = %station_id, %error, "committed play task failed");
        AppError::stream("Stream start task failed".to_string()).with_code("STREAM_TASK_FAILED")
    })?
}

/// The full user-facing start, run as ONE cancellation-independent
/// operation: persists `is_started = true`, notifies the lifecycle
/// observers and starts the runtime. The caller moves the guard, the DB
/// pool, the streamer map, the lifecycle Arc and `music_dir` into this
/// task BEFORE the first mutating DB await, so caller cancellation can
/// never interrupt the mutation or suppress the notification that follows
/// a committed persistence. A persistence error aborts BEFORE the runtime
/// start (nothing was started, nothing to roll back); a runtime-start
/// failure keeps the desired `started` state (the user's intent is not
/// rolled back) and still returns the technical error. The guard is
/// released when the task finishes either way. Errors are logged with the
/// station id because the caller may no longer exist to observe them.
async fn run_committed_start(
    db: PgPool,
    streamers: StreamersMap,
    lifecycle: Arc<StationLifecycleLocks>,
    music_dir: String,
    station_id: Uuid,
    guard: OwnedMutexGuard<()>,
) -> Result<Arc<StationStreamer>, AppError> {
    let result = (async {
        repository::set_station_started(&db, station_id, true).await?;
        lifecycle.notify_lifecycle_changed(station_id);
        let events = StationEvents::new(lifecycle.events.clone(), station_id, false);
        start_station_runtime(&db, &streamers, &lifecycle, &music_dir, events, false).await
    })
    .await;
    if let Err(error) = &result {
        tracing::error!(station_id = %station_id, %error, "committed start failed");
    }
    let _guard = guard;
    result
}

/// Starts the runtime (get/create + `play`) without touching persistence.
/// Assumes the per-station lifecycle lock is already held; used by the
/// user-facing transitions and by the startup restore, which must NOT
/// re-persist `is_started` or bump `updated_at` — restore re-creates the
/// persisted intent, it does not write it again. With `starts_paused` it is
/// ready but silent until somebody plays it.
async fn start_station_runtime(
    db: &PgPool,
    streamers: &StreamersMap,
    lifecycle: &StationLifecycleLocks,
    music_dir: &str,
    events: StationEvents,
    starts_paused: bool,
) -> Result<Arc<StationStreamer>, AppError> {
    let station_id = events.station_id;
    let is_new = !streamers.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&station_id);
    if is_new {
        // The queue may have been filled days ago.
        if let Err(error) = replace_out_of_date(db, station_id, None, Local::now(), music_dir).await {
            tracing::warn!(station_id = %station_id, %error, "songs outside their dates could not be replaced");
        }
    }
    lifecycle.hooks.before_runtime_create.wait().await;
    let streamer = get_or_create_streamer_for_station(db, streamers, lifecycle, music_dir, events).await?;
    if let Some(installation) = lifecycle.stereo_tool.get() {
        streamer.configure_processing(crate::stereo_tool::settings_for(db, installation, station_id).await?);
    }
    streamer.configure_mastering(crate::mastering::repository::find(db, station_id).await?.chain());
    if let Some(recordings_dir) = lifecycle.recordings_dir.get() {
        streamer.configure_recording(crate::program_recording::setup_for(db, recordings_dir, station_id).await?);
        streamer.configure_shows(recordings_dir.clone());
    }
    let started = if starts_paused {
        streamer.pause().await
    } else {
        streamer.play().await
    };
    started.map_err(|error| {
        tracing::error!(station_id = %station_id, %error, "stream playback failed");
        AppError::from_pipeline(&error, "Stream playback failed".to_string())
    })?;
    lifecycle.notify_lifecycle_changed(station_id);
    Ok(streamer)
}

/// Stops the station's runtime and removes it from the map. `Shutdown` is
/// terminal: the runtime executor exits whether the pipeline stop succeeded
/// or not (the command loop breaks after queueing the barrier, the pipeline
/// executor returns after running it), so the streamer is never reusable
/// after the attempt. The dead runtime must therefore leave the map on BOTH
/// outcomes — a failed stop still propagates its error to the caller, it
/// just must not leave a dead entry that would be reused by get/create and
/// would poison every later Play/Restart. The removal is conditional (only
/// if the map still points at the same `Arc`), so a concurrent replacement
/// cannot be undone. The map guard is never held across the await.
///
/// Cancellation boundary — exactly two phases:
/// - Phase A (caller future): [`StationStreamer::begin_shutdown`] sends
///   the terminal command. Until the bounded command channel admits it, the
///   operation is cancellable together with the caller: no cleanup task
///   exists, the lifecycle guard drops with the caller future, the runtime
///   stays mapped and remains usable. An explicit send failure means the
///   runtime's command receiver is already gone (the loop exited) — that
///   streamer is dead and is removed here so it cannot poison a later
///   Play/Restart, and the stop error is reported.
/// - Phase B (detached task): immediately after the successful send — with
///   NO await in between — the completion receiver, the streamer Arc and
///   the lifecycle guard move into a cancellation-independent task. The
///   task awaits the pipeline stop result, removes exactly that Arc from
///   the map on Ok and Err, and holds the guard until the very end, so a
///   new Play cannot slip past a runtime that is still technically
///   stopping. If the caller died, the task still finishes the cleanup.
///
/// The guard is returned on success so the caller (Restart/Delete) keeps
/// one serialization scope across the whole transition; `Err` means the
/// stop failed (the terminal runtime was still removed from the map).
/// Assumes the per-station lifecycle lock is held by the caller and never
/// touches persistence — the desired state is owned by the caller (Stop
/// persists `false`, Delete removes the row, Restart keeps `started`). Removes `streamer` from the map if — and only if — the map still points
/// at exactly that `Arc`: a concurrent replacement can never be undone.
/// The map guard is never held across an await (there is none).
fn remove_streamer_if_same(streamers: &StreamersMap, station_id: Uuid, streamer: &Arc<StationStreamer>) {
    let mut map = streamers.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(current) = map.get(&station_id) {
        if Arc::ptr_eq(current, streamer) {
            map.remove(&station_id);
            streamer.events().publish(EventData::StationStopped {});
        }
    }
}

/// Finishes an ALREADY ADMITTED shutdown: awaits the pipeline stop result,
/// then removes exactly `streamer` from the map on every outcome (a dead
/// runtime must never stay mapped). Must run in a cancellation-independent
/// context — from here the terminal cleanup may not depend on the request
/// caller's lifetime. `RecvError` is unreachable in practice (the executor
/// always answers the barrier), but the runtime is terminal either way, so
/// it is treated as a failed stop — the removal still runs.
async fn finish_admitted_shutdown(
    streamers: &StreamersMap,
    station_id: Uuid,
    streamer: &Arc<StationStreamer>,
    receiver: oneshot::Receiver<Result<(), PipelineError>>,
) -> Result<(), AppError> {
    let stop_result = match receiver.await {
        Ok(Err(error)) => {
            // The low-level helper owns the source cause: the pipeline
            // layer never logs a failed stop (the executor only forwards
            // the result), so this is the only place the GStreamer reason
            // survives. The caller-facing error stays generic.
            tracing::error!(station_id = %station_id, %error, "stream pipeline stop failed");
            Err(AppError::from_pipeline(&error, "Stream stop failed".to_string()))
        }
        Ok(Ok(())) => Ok(()),
        Err(_) => {
            tracing::error!(station_id = %station_id, "stream stop completion channel closed");
            Err(AppError::stream("Stream stop failed".to_string()).with_code("STREAM_STOP_FAILED"))
        }
    };
    remove_streamer_if_same(streamers, station_id, streamer);
    stop_result
}

/// Runs a terminal shutdown to completion in a context that does not
/// depend on the request caller: sends the `Shutdown` command (waiting as
/// long as needed for the bounded channel to admit it), then completes the
/// pipeline stop and the map cleanup. An explicit send failure means the
/// command receiver is gone — the runtime is dead and is removed, never
/// left mapped; the technical error is returned either way.
async fn run_terminal_shutdown(streamers: &StreamersMap, station_id: Uuid, streamer: Arc<StationStreamer>) -> Result<(), AppError> {
    match streamer.begin_shutdown().await {
        Ok(receiver) => finish_admitted_shutdown(streamers, station_id, &streamer, receiver).await,
        Err(error) => {
            // Explicit send failure, NOT caller cancellation: the command
            // receiver is gone, so the runtime is already dead. The source
            // cause is logged here; the caller-facing error stays generic.
            tracing::error!(station_id = %station_id, %error, "stream stop command send failed");
            remove_streamer_if_same(streamers, station_id, &streamer);
            Err(AppError::stream("Stream stop failed".to_string()).with_code("STREAM_STOP_FAILED"))
        }
    }
}

/// The full user-facing Stop, run as ONE cancellation-independent
/// operation. `stop_station` moves the lifecycle guard, the DB pool and
/// the streamer map into this task BEFORE the first mutating DB await, so
/// no caller-owned future ever sits between "the UPDATE started" and
/// "ownership of the Stop is detached". If the caller dies at any point —
/// even before persistence starts — this task still persists
/// `is_started = false`, shuts the runtime down and removes it from the
/// map. A persistence error aborts the stop BEFORE the technical
/// shutdown and leaves the runtime mapped (nothing to roll back: a write
/// whose result was never observed must not be "undone"); the guard is
/// released when the task finishes either way. Errors are logged with the
/// station id because the caller may no longer exist to observe them.
async fn run_committed_stop(
    db: PgPool,
    streamers: StreamersMap,
    lifecycle: Arc<StationLifecycleLocks>,
    station_id: Uuid,
    guard: OwnedMutexGuard<()>,
) -> Result<(), AppError> {
    let result: Result<(), AppError> = (async {
        // Test hook: inside the Stop transition, before persistence; the
        // station lock is held by THIS task.
        lifecycle.hooks.before_stop.wait().await;
        repository::set_station_started(&db, station_id, false).await?;
        lifecycle.notify_lifecycle_changed(station_id);
        let streamer = {
            let map = streamers.lock().unwrap_or_else(|e| e.into_inner());
            map.get(&station_id).cloned()
        };
        let Some(streamer) = streamer else {
            lifecycle.notify_lifecycle_changed(station_id);
            return Ok(());
        };
        let result = run_terminal_shutdown(&streamers, station_id, streamer).await;
        lifecycle.notify_lifecycle_changed(station_id);
        result
    })
    .await;
    if let Err(error) = &result {
        tracing::error!(station_id = %station_id, %error, "committed stop failed");
    }
    let _guard = guard;
    result
}

/// Outcome of [`begin_runtime_shutdown_locked`]: either the station has
/// no runtime at all (nothing was stopped, the guard comes back unused)
/// or the terminal `Shutdown` command was admitted — the runtime is
/// terminal from that moment, so the caller MUST transfer the whole
/// remaining transition to a cancellation-independent task immediately.
enum RuntimeShutdown {
    NoRuntime {
        guard: OwnedMutexGuard<()>,
    },
    Admitted {
        guard: OwnedMutexGuard<()>,
        streamer: Arc<StationStreamer>,
        receiver: oneshot::Receiver<Result<(), PipelineError>>,
    },
}

/// Phase A of a terminal shutdown, still in the caller future: locates
/// the station's runtime and sends the `Shutdown` command. Until the
/// bounded command channel admits it, the operation is cancellable
/// together with the caller — no cleanup task exists, the lifecycle guard
/// drops with the caller future, and the runtime stays mapped and
/// remains usable. An explicit send failure (NOT caller cancellation)
/// means the runtime's command receiver is already gone — that streamer
/// is dead and is removed here so it cannot poison a later Play/Restart,
/// and the source error is logged with the station id. (Cancellation
/// never reaches that arm: the future is dropped mid-send and this
/// function simply does not return.)
///
/// On success the returned [`RuntimeShutdown::Admitted`] carries
/// everything the caller needs to move — with NO await in between — into
/// the committed continuation (stop cleanup, then the rest of the
/// transition). Assumes the per-station lifecycle lock is held by the
/// caller; never touches persistence — the desired state is owned by the
/// caller (Stop persists `false`, Delete removes the row, Restart keeps
/// `started`).
async fn begin_runtime_shutdown_locked(
    streamers: &StreamersMap,
    station_id: Uuid,
    guard: OwnedMutexGuard<()>,
) -> Result<RuntimeShutdown, AppError> {
    let streamer = {
        let map = streamers.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&station_id).cloned()
    };
    let Some(streamer) = streamer else {
        return Ok(RuntimeShutdown::NoRuntime { guard });
    };
    let receiver = match streamer.begin_shutdown().await {
        Ok(receiver) => receiver,
        Err(error) => {
            tracing::error!(station_id = %station_id, %error, "stream stop command send failed");
            remove_streamer_if_same(streamers, station_id, &streamer);
            return Err(AppError::stream("Stream stop failed".to_string()).with_code("STREAM_STOP_FAILED"));
        }
    };
    Ok(RuntimeShutdown::Admitted { guard, streamer, receiver })
}

/// Control-plane Stop: persists `is_started = false` and shuts the runtime
/// down if one exists, serialized with every other lifecycle transition of
/// the same station. Idempotent: works without a live runtime (e.g. a
/// station persisted as started that has no map entry yet), so persistence
/// never depends on the runtime's existence. A Stop that runs after a
/// concurrent Play always ends the station, because both commands serialize
/// on the same per-station lock.
///
/// Cancellation boundary: the ENTIRE mutating phase runs in the detached
/// [`run_committed_stop`] task. The caller owns only the guard acquisition
/// and the JoinHandle await; from the first `set_station_started(false)`
/// await on, ownership (guard, DB pool, streamers, lifecycle) belongs to
/// the task, so caller cancellation can never interrupt persistence or the
/// technical shutdown mid-flight. Dropping the JoinHandle does not cancel
/// the task.
pub(crate) async fn stop_station(
    db: &PgPool,
    streamers: &StreamersMap,
    lifecycle: &Arc<StationLifecycleLocks>,
    station_id: Uuid,
) -> Result<(), AppError> {
    let guard = lifecycle.lock(station_id).await;
    let db = db.clone();
    let streamers = Arc::clone(streamers);
    let lifecycle = Arc::clone(lifecycle);
    let operation = tokio::spawn(run_committed_stop(db, streamers, lifecycle, station_id, guard));
    operation.await.map_err(|error| {
        tracing::error!(station_id = %station_id, %error, "committed stop task failed");
        AppError::stream("Stream stop task failed".to_string()).with_code("STREAM_TASK_FAILED")
    })?
}

/// Control-plane Restart: stops the old runtime and starts a fresh one
/// under ONE per-station lifecycle lock, keeping the user's intent
/// `started` (restart of a stopped station implies the user wants it
/// running). The lock is acquired exactly once; the terminal shutdown is
/// the cancellation boundary:
///
/// - With a live runtime, BEFORE the old `Shutdown` command is admitted
///   the restart is cancellable together with the caller (no committed
///   intent exists yet): a dropped caller leaves the old runtime
///   untouched, the guard drops and no stale Shutdown can stop the
///   station later.
/// - The moment the command is admitted the old runtime is terminal, so
///   the ENTIRE remaining restart — stop cleanup, persist
///   `is_started = true`, lifecycle notification, fresh runtime start —
///   moves into a cancellation-independent task with NO await in between.
///   Caller cancellation cannot leave "old runtime gone, fresh runtime
///   never attempted".
/// - A restart without a runtime has no admission boundary: it is
///   semantically a committed start and uses the same mechanism as Play.
pub(crate) async fn restart_station(
    db: &PgPool,
    streamers: &StreamersMap,
    lifecycle: &Arc<StationLifecycleLocks>,
    music_dir: &str,
    station_id: Uuid,
) -> Result<Arc<StationStreamer>, AppError> {
    let guard = lifecycle.lock(station_id).await;
    match begin_runtime_shutdown_locked(streamers, station_id, guard).await? {
        RuntimeShutdown::NoRuntime { guard } => {
            // No admission boundary: committed start, spawned BEFORE the
            // first mutating DB await.
            let db = db.clone();
            let streamers = Arc::clone(streamers);
            let lifecycle = Arc::clone(lifecycle);
            let music_dir = music_dir.to_owned();
            let operation = tokio::spawn(run_committed_start(db, streamers, lifecycle, music_dir, station_id, guard));
            operation.await.map_err(|error| {
                tracing::error!(station_id = %station_id, %error, "committed start task failed");
                AppError::stream("Stream start task failed".to_string()).with_code("STREAM_TASK_FAILED")
            })?
        }
        RuntimeShutdown::Admitted { guard, streamer, receiver } => {
            // Terminal boundary crossed: no await between the successful
            // send above and the transfer into the committed continuation.
            let db = db.clone();
            let streamers = Arc::clone(streamers);
            let lifecycle = Arc::clone(lifecycle);
            let music_dir = music_dir.to_owned();
            let operation = tokio::spawn(async move {
                let result = finish_admitted_shutdown(&streamers, station_id, &streamer, receiver).await;
                if let Err(error) = result {
                    tracing::error!(station_id = %station_id, %error, "committed restart: old stream stop failed");
                    let _guard = guard;
                    return Err(error);
                }
                run_committed_start(db, streamers, lifecycle, music_dir, station_id, guard).await
            });
            operation.await.map_err(|error| {
                tracing::error!(station_id = %station_id, %error, "committed restart task failed");
                AppError::stream("Stream restart task failed".to_string()).with_code("STREAM_TASK_FAILED")
            })?
        }
    }
}

/// Control-plane Delete: a lifecycle transition like every other command.
/// Under the same per-station lock used by Play / Stop / Restart it stops
/// and removes the runtime first, then deletes the station row — a
/// concurrent Play/Restart cannot create a runtime between the two steps,
/// so no orphan runtime can outlive the station's deletion. Persisting
/// `is_started = false` right before removing the row would be pointless.
///
/// Cancellation boundary: with a live runtime the terminal `Shutdown`
/// command admission is the split — before it the delete is cancellable
/// together with the caller (the station is untouched); after it the
/// ENTIRE remaining delete (stop cleanup, row delete, lifecycle
/// notification) runs in a cancellation-independent task, so caller
/// cancellation cannot leave "runtime gone, station row still there".
/// Without a runtime the row delete itself is the first irreversible side
/// effect, so the committed operation is spawned BEFORE the mutating DB
/// await.
///
/// The row delete can be refused, e.g. while others hold the queue. That is
/// looked for before the station is stopped, so it goes on undisturbed. If
/// the delete still fails after the stop, the station is started again, which
/// the caller does not wait for: playback begins once it gets hold of the
/// queue itself.
pub(crate) async fn delete_station_lifecycle(
    db: &PgPool,
    streamers: &StreamersMap,
    lifecycle: &Arc<StationLifecycleLocks>,
    music_dir: &str,
    station_id: Uuid,
) -> Result<(), AppError> {
    let guard = lifecycle.lock(station_id).await;
    repository::check_station_deletion(db, station_id).await?;
    let was_paused = match find_streamer(streamers, station_id) {
        Some(streamer) => is_paused(&streamer).await,
        None => false,
    };
    match begin_runtime_shutdown_locked(streamers, station_id, guard).await? {
        RuntimeShutdown::NoRuntime { guard } => {
            // No admission boundary: the row delete is the first
            // irreversible side effect, so the operation is committed
            // BEFORE the mutating DB await.
            let db = db.clone();
            let lifecycle = Arc::clone(lifecycle);
            let operation = tokio::spawn(run_committed_delete(db, lifecycle, station_id, guard));
            operation.await.map_err(|error| {
                tracing::error!(station_id = %station_id, %error, "committed delete task failed");
                AppError::stream("Stream delete task failed".to_string()).with_code("STREAM_TASK_FAILED")
            })?
        }
        RuntimeShutdown::Admitted { guard, streamer, receiver } => {
            // Terminal boundary crossed: no await between the successful
            // send above and the transfer into the committed continuation.
            let db = db.clone();
            let streamers = Arc::clone(streamers);
            let lifecycle = Arc::clone(lifecycle);
            let music_dir = music_dir.to_owned();
            let operation = tokio::spawn(async move {
                let mut result = finish_admitted_shutdown(&streamers, station_id, &streamer, receiver).await;
                if result.is_ok() {
                    result = delete_station_row(&db, &lifecycle, station_id).await;
                }
                if result.is_err() {
                    let resume = resume_kept_station(db, streamers, lifecycle, music_dir, station_id, was_paused, guard);
                    tokio::spawn(resume);
                }
                result
            });
            operation.await.map_err(|error| {
                tracing::error!(station_id = %station_id, %error, "committed delete task failed");
                AppError::stream("Stream delete task failed".to_string()).with_code("STREAM_TASK_FAILED")
            })?
        }
    }
}

/// Committed station-row deletion: `delete_station` + the lifecycle
/// notification, run as ONE cancellation-independent operation. The
/// caller moves the guard, the DB pool and the lifecycle Arc into this
/// task BEFORE the mutating DB await, so caller cancellation cannot
/// suppress the notification that tells no-runtime forwarders the station
/// is gone. The guard is released when the task finishes either way.
async fn run_committed_delete(
    db: PgPool,
    lifecycle: Arc<StationLifecycleLocks>,
    station_id: Uuid,
    guard: OwnedMutexGuard<()>,
) -> Result<(), AppError> {
    let _guard = guard;
    delete_station_row(&db, &lifecycle, station_id).await
}

/// Expects the lifecycle lock. Errors are logged with the station id because
/// the caller may no longer exist to observe them.
async fn delete_station_row(db: &PgPool, lifecycle: &StationLifecycleLocks, station_id: Uuid) -> Result<(), AppError> {
    let result = repository::delete_station(db, station_id).await;
    match &result {
        Ok(()) => lifecycle.notify_lifecycle_changed(station_id),
        Err(error) => tracing::error!(station_id = %station_id, %error, "committed delete failed"),
    }
    result
}

/// Whether the user paused the station. One without a current item waits for
/// songs, and one that recovers starts by itself.
async fn is_paused(streamer: &StationStreamer) -> bool {
    let status = tokio::time::timeout(STATUS_PATIENCE, streamer.status()).await;
    matches!(
        status,
        Ok(Ok(StatusEvent::State {
            playing: false,
            recovering: false,
            queue_item_id: Some(_),
            ..
        }))
    )
}

/// Starts a station again that was stopped to be deleted, but still exists. A
/// paused one stays paused. Holds the station's lock until then.
async fn resume_kept_station(
    db: PgPool,
    streamers: StreamersMap,
    lifecycle: Arc<StationLifecycleLocks>,
    music_dir: String,
    station_id: Uuid,
    was_paused: bool,
    guard: OwnedMutexGuard<()>,
) {
    let _guard = guard;
    let resumed = async {
        if repository::find_station_started(&db, station_id).await? == Some(true) {
            let events = StationEvents::new(lifecycle.events.clone(), station_id, false);
            start_station_runtime(&db, &streamers, &lifecycle, &music_dir, events, was_paused).await?;
        }
        Ok::<_, AppError>(())
    }
    .await;
    if let Err(error) = resumed {
        tracing::error!(station_id = %station_id, %error, "a station that was not deleted could not be started again");
    }
}

/// Startup restore: every station persisted as `started` is started again,
/// without re-persisting the intent (no `UPDATE`, no `updated_at` bump).
/// A few start at the same time. One that fails or hangs never blocks the
/// others: after [`STATION_PATIENCE`] the next one gets its turn.
pub async fn restore_started_stations(db: &PgPool, streamers: &StreamersMap, lifecycle: &Arc<StationLifecycleLocks>, music_dir: &str) {
    let stations = match repository::find_started_stations(db).await {
        Ok(stations) => stations,
        Err(error) => {
            tracing::error!(%error, "startup restore: failed to load started stations");
            return;
        }
    };
    let turns = &Semaphore::new(RESTORES_AT_ONCE);
    futures::future::join_all(stations.into_iter().map(|station| {
        let station_id = station.id;
        let (db, streamers, lifecycle, music_dir) = (db.clone(), streamers.clone(), lifecycle.clone(), music_dir.to_owned());
        let restore = async move { restore_station_if_still_started(&db, &streamers, &lifecycle, &music_dir, station_id).await };
        async move {
            let _turn = turns.acquire().await;
            // Failures are in the log.
            let _ = visit_station(STATION_PATIENCE, station_id, "startup restore", restore).await;
        }
    }))
    .await;
}

/// Stops all stations because the server stops, and lets none start any more.
/// They stay `started`, so the next start restores them. Recordings that are
/// completed by it are the last events. Waits no longer than `patience`.
pub async fn stop_stations(streamers: &StreamersMap, lifecycle: &StationLifecycleLocks, patience: Duration) {
    lifecycle.events.wind_down();
    let active: Vec<_> = {
        let mut streamers = streamers.lock().unwrap_or_else(|error| error.into_inner());
        lifecycle.stopping.store(true, Ordering::Relaxed);
        streamers.drain().map(|(_, streamer)| streamer).collect()
    };
    let stopped = futures::future::join_all(active.iter().map(|streamer| streamer.shutdown()));
    if tokio::time::timeout(patience, stopped).await.is_err() {
        tracing::warn!("Some stations did not stop in time; their recordings are completed by the next start");
    }
    lifecycle.events.close();
}

/// Restores one station: acquires the per-station lock, re-checks the
/// CURRENT desired state from the database and only starts the runtime if
/// the station still exists and is still started. The snapshot taken by
/// [`restore_started_stations`] before the lock may be stale — a concurrent
/// Stop/Delete could have run while this restore was waiting for the lock —
/// so the re-check under the lock is what prevents `is_started = false`
/// with a live runtime. A runtime that exists was started by a user in the
/// meantime and may be paused again, so it is left alone. Nothing is
/// re-persisted.
async fn restore_station_if_still_started(
    db: &PgPool,
    streamers: &StreamersMap,
    lifecycle: &StationLifecycleLocks,
    music_dir: &str,
    station_id: Uuid,
) -> Result<(), AppError> {
    let _guard = lifecycle.lock(station_id).await;
    if lifecycle.stopping.load(Ordering::Relaxed) || find_streamer(streamers, station_id).is_some() {
        return Ok(());
    }
    if repository::find_station_started(db, station_id).await? != Some(true) {
        return Ok(());
    }
    let events = StationEvents::new(lifecycle.events.clone(), station_id, true);
    start_station_runtime(db, streamers, lifecycle, music_dir, events, false).await?;
    Ok(())
}

/// The commands for a station that the panel and other programs send over a
/// WebSocket. The REST API has a route for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StationCommand {
    /// The same as `Start`: a paused station resumes, a stopped one starts.
    Play,
    Pause,
    Skip,
    Start,
    Stop,
}

impl StationCommand {
    pub fn permission(self) -> StationPermission {
        match self {
            Self::Skip => StationPermission::Queue,
            Self::Play | Self::Pause | Self::Start | Self::Stop => StationPermission::Broadcast,
        }
    }

    /// As in the messages, and in the paths of the REST API.
    pub fn name(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Pause => "pause",
            Self::Skip => "skip",
            Self::Start => "start",
            Self::Stop => "stop",
        }
    }

    /// Carries out the command and notes it in the activity log, or notes only
    /// why it is not `allowed`. Both happen also when the caller is dropped
    /// because its connection ended.
    ///
    /// Demo accounts have no `actor`: they only change their own sandbox. Their
    /// commands end with the caller, who holds the gate of that sandbox.
    pub async fn execute(
        self,
        state: &AppState,
        actor: Option<Actor>,
        station_id: Uuid,
        allowed: Result<(), AppError>,
    ) -> Result<(), AppError> {
        let Some(actor) = actor else {
            allowed?;
            return self.run(state, station_id).await;
        };
        let state = state.clone();
        let work = async move {
            let outcome = match allowed {
                Ok(()) => self.run(&state, station_id).await,
                Err(refusal) => Err(refusal),
            };
            let audit = state.services.logs.audit();
            audit.command(&state.auth_db, &actor, self.name(), station_id, outcome.as_ref().copied());
            outcome
        };
        tokio::spawn(work)
            .await
            .map_err(|error| AppError::internal(format!("station command failed: {error}")))?
    }

    async fn run(self, state: &AppState, station_id: Uuid) -> Result<(), AppError> {
        let AppState {
            db,
            streamers,
            lifecycle,
            config,
            ..
        } = state;
        let music_dir = &config.music_dir;
        match self {
            Self::Play | Self::Start => play_station(db, streamers, lifecycle, music_dir, station_id).await,
            Self::Pause => pause_station(streamers, station_id).await,
            Self::Skip => skip_station(streamers, station_id).await.map(|_| ()),
            Self::Stop => stop_station(db, streamers, lifecycle, station_id).await,
        }
    }
}

pub(crate) fn find_streamer(streamers: &StreamersMap, station_id: Uuid) -> Option<Arc<StationStreamer>> {
    let map = streamers.lock().unwrap_or_else(|e| e.into_inner());
    map.get(&station_id).cloned()
}

/// The runtime of a started station without a DJ.
fn controllable_streamer(streamers: &StreamersMap, station_id: Uuid) -> Result<Arc<StationStreamer>, AppError> {
    let streamer = find_streamer(streamers, station_id)
        .ok_or_else(|| AppError::bad_request("No active stream".to_string()).with_code("STREAM_NOT_PLAYING"))?;
    refuse_while_live(&streamer)?;
    Ok(streamer)
}

async fn skip_station(streamers: &StreamersMap, station_id: Uuid) -> Result<Arc<StationStreamer>, AppError> {
    let streamer = controllable_streamer(streamers, station_id)?;
    streamer
        .skip()
        .await
        .map_err(|error| AppError::from_pipeline(&error, "Stream skip failed".to_string()))?;
    Ok(streamer)
}

async fn pause_station(streamers: &StreamersMap, station_id: Uuid) -> Result<(), AppError> {
    controllable_streamer(streamers, station_id)?
        .pause()
        .await
        .map_err(|error| AppError::from_pipeline(&error, "Stream pause failed".to_string()))
}

async fn play_station(
    db: &PgPool,
    streamers: &StreamersMap,
    lifecycle: &Arc<StationLifecycleLocks>,
    music_dir: &str,
    station_id: Uuid,
) -> Result<(), AppError> {
    if let Some(streamer) = find_streamer(streamers, station_id) {
        refuse_while_live(&streamer)?;
    }
    start_station(db, streamers, lifecycle, music_dir, station_id).await?;
    Ok(())
}

/// Whether a block can be inserted by hand. An overlay or a bridge without an
/// item to lie over needs a program at this moment. Returns where the bridge
/// goes then: behind the item on air.
pub(crate) async fn check_insert(
    streamers: &StreamersMap,
    station_id: Uuid,
    play: &PlaySettings,
    queue_item_id: Option<Uuid>,
) -> Result<Option<(Uuid, Placement)>, AppError> {
    play.check().map_err(AppError::bad_request)?;
    if play.takes_turn() || queue_item_id.is_some() {
        return Ok(None);
    }
    let nothing_plays = || AppError::conflict("Nothing is on air".to_string()).with_code("STREAM_NOT_PLAYING");
    let streamer = find_streamer(streamers, station_id).ok_or_else(nothing_plays)?;
    refuse_while_live(&streamer)?;
    match streamer.status().await {
        Ok(StatusEvent::State {
            playing: true,
            queue_item_id: on_air,
            ..
        }) => Ok(on_air.filter(|_| play.is_bridge()).map(|item| (item, Placement::After))),
        _ => Err(nothing_plays()),
    }
}

/// A DJ on air has to be disconnected before the queue can be controlled.
fn refuse_while_live(streamer: &StationStreamer) -> Result<(), AppError> {
    if streamer.live_status().is_some() {
        return Err(AppError::conflict("A DJ is on air".to_string()).with_code("LIVE_ON_AIR"));
    }
    Ok(())
}

pub async fn stream_skip(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    Path(station_id): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;
    let streamer = skip_station(&streamers, station_id).await?;
    Ok(Json(serde_json::json!({ "ok": true, "song_index": streamer.current_song_index() })))
}

pub async fn stream_play(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    State(config): State<Config>,
    Path(station_id): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;
    play_station(&db, &streamers, &lifecycle, &config.music_dir, station_id).await?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

pub async fn stream_pause(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    Path(station_id): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;
    pause_station(&streamers, station_id).await?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

pub async fn stream_stop(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path(station_id): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;
    stop_station(&db, &streamers, &lifecycle, station_id).await?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

pub async fn stream_restart(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    State(config): State<Config>,
    Path(station_id): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;
    // One lock for the whole transition: stop the old runtime, then start
    // the fresh one explicitly — get/create alone never plays anymore.
    restart_station(&db, &streamers, &lifecycle, &config.music_dir, station_id).await?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Default, serde::Deserialize)]
pub struct StreamStatusQuery {
    #[serde(default)]
    verify_output: bool,
}

pub async fn stream_status(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path(station_id): Path<String>,
    Query(query): Query<StreamStatusQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    let station_id = resolve_station_id(&db, &station_id).await?;
    // Confirmation must not mix a runtime from one lifecycle with the
    // persisted intent/source from another. Ordinary status stays cheap.
    let _guard = if query.verify_output {
        Some(lifecycle.lock(station_id).await)
    } else {
        None
    };
    let streamer = {
        let map = streamers.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&station_id).cloned()
    };
    let runtime_active = streamer.is_some();
    let mut status = if let Some(streamer) = &streamer {
        streamer.status_json().await.map_err(|error| {
            tracing::error!(station_id = %station_id, %error, "stream status failed");
            AppError::from_pipeline(&error, "Stream status failed".to_string())
        })?
    } else {
        serde_json::json!({
            "playing": false, "queue_item_id": null, "song_index": 0, "total": 0, "elapsed": 0, "title": "", "artist": "", "artists": [],
            "duration": 0, "live": null, "recovering": false, "emergency": null,
        })
    };
    if query.verify_output {
        let station = repository::find_station_by_id(&db, station_id)
            .await?
            .ok_or_else(|| AppError::not_found("Station not found".into()))?;
        let mounts = crate::mounts::repository::find_by_station(&db, station_id).await?;
        let default_mount = mounts.iter().find(|mount| mount.is_default).map(|mount| mount.id);
        let connected = streamer.is_some_and(|streamer| {
            let outputs = streamer.output_status();
            outputs
                .iter()
                .any(|output| Some(output.mount_id) == default_mount && output.state == OutputState::Connected)
        });
        status["source_connected"] = connected.into();
        // An idle station keeps its mounts connected, but sends silence.
        status["broadcasting"] = (connected && status["playing"] == true).into();
        status["is_started"] = station.is_started.into();
        status["runtime_active"] = runtime_active.into();
    }
    Ok(Json(status))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::events::testsupport::{self, Radio};
    use crate::scheduling::service::auto_fill::lock_station_queue;
    use crate::streamer::pipeline::{PipelineConfig, PipelineError, PipelineEvent, PipelineInstance, PlaybackPipelineFactory};
    use crate::streamer::testsupport::{wait_for_timeout, Call, Gate, RecordingPipeline};
    use async_trait::async_trait;
    use tokio::sync::mpsc;

    /// Runs a lifecycle scenario against an isolated, migrated test
    /// database; the shared runner guarantees the database is dropped on
    /// success AND on scenario panic (see `crate::test_db::run_with_test_db`).
    /// The database is skipped entirely when `DATABASE_URL` is absent.
    use crate::test_db::run_with_test_db;

    /// The registry must not keep every UUID it ever saw: after a sequence
    /// of finished transitions on unique stations, only the last entry may
    /// survive (pruned by the next `lock()`).
    #[tokio::test]
    async fn lifecycle_registry_prunes_unused_entries() {
        let lifecycle = Arc::new(StationLifecycleLocks::default());
        for _ in 0..100 {
            let guard = lifecycle.lock(Uuid::new_v4()).await;
            drop(guard);
        }
        let entries = lifecycle.locks.lock().await.len();
        assert_eq!(entries, 1, "finished transitions must not grow the registry");
        // The surviving entry is the last one; a further lock+drop on a
        // fresh UUID replaces it instead of appending.
        let guard = lifecycle.lock(Uuid::new_v4()).await;
        drop(guard);
        assert_eq!(lifecycle.locks.lock().await.len(), 1);
    }

    /// The second caller for the same station must hit the SAME station
    /// mutex: it reports contention (the mutex is held), stays blocked, and
    /// keeps the registry entry alive; after the holder and waiter finish,
    /// the dead entry is pruned by the next lock.
    #[tokio::test]
    async fn concurrent_callers_share_one_mutex_per_station() {
        let lifecycle = Arc::new(StationLifecycleLocks::default());
        let station_id = Uuid::new_v4();
        let first = lifecycle.lock(station_id).await;

        let mut contended = lifecycle.test_hooks().lock_contended.contend_watcher();
        let second = tokio::spawn({
            let lifecycle = Arc::clone(&lifecycle);
            async move { lifecycle.lock(station_id).await }
        });
        // The second caller reached the station mutex and found it held.
        contended
            .wait("second caller to contend on the station mutex")
            .await
            .expect("contention must be observed");
        // A waiter keeps the registry entry alive while blocked.
        assert_eq!(lifecycle.locks.lock().await.len(), 1, "a waiting caller must keep the entry alive");

        // Once the holder releases, the waiter acquires the same lock.
        drop(first);
        let second = second.await.expect("second lock task");
        drop(second);

        // Both guards dropped, nobody waits: the next lock prunes the entry.
        let _ = lifecycle.lock(Uuid::new_v4()).await;
        assert_eq!(lifecycle.locks.lock().await.len(), 1);
    }

    /// Test-only factory: hands the shared [`RecordingPipeline`] (with its
    /// failure injection) to `StationStreamer::new`, so a real streamer can
    /// be built over the fake pipeline without GStreamer or Icecast.
    ///
    /// The runtime's command loop exits when its event channel closes; the
    /// production GStreamer pipeline owns that sender, so the test factory
    /// must keep the senders alive too — otherwise the loop (and with it
    /// the pipeline executor) dies before the test's assertions run.
    struct RecordingPipelineFactory {
        pipeline: Arc<RecordingPipeline>,
        event_senders: Arc<std::sync::Mutex<Vec<mpsc::UnboundedSender<PipelineEvent>>>>,
    }

    #[async_trait]
    impl PlaybackPipelineFactory for RecordingPipelineFactory {
        async fn create(&self, _config: PipelineConfig) -> Result<PipelineInstance, PipelineError> {
            let (events_tx, events_rx) = mpsc::unbounded_channel();
            self.event_senders.lock().unwrap_or_else(|e| e.into_inner()).push(events_tx);
            Ok(PipelineInstance {
                pipeline: self.pipeline.clone(),
                events: events_rx,
                program: Box::new(crate::broadcast::mixer::Silence),
                metadata: tokio::sync::watch::channel(None).1,
            })
        }
    }

    /// Builds a real `StationStreamer` over the shared recording pipeline
    /// (failure injection via `fail_once`), without GStreamer or Icecast.
    /// Returns the streamer plus the factory's event-sender keep-alive
    /// (see [`RecordingPipelineFactory`]).
    pub(crate) async fn recording_streamer(
        pool: &PgPool,
        station_id: Uuid,
        pipeline: Arc<RecordingPipeline>,
    ) -> (
        Arc<StationStreamer>,
        Arc<std::sync::Mutex<Vec<mpsc::UnboundedSender<PipelineEvent>>>>,
    ) {
        let event_senders: Arc<std::sync::Mutex<Vec<mpsc::UnboundedSender<PipelineEvent>>>> = Default::default();
        let streamer = StationStreamer::new(
            Vec::new(),
            StationEvents::new(EventBus::new(), station_id, false),
            pool.clone(),
            1024,
            "/tmp",
            Arc::new(RecordingPipelineFactory {
                pipeline,
                event_senders: Arc::clone(&event_senders),
            }),
        )
        .await
        .expect("streamer must build over the recording pipeline");
        (streamer, event_senders)
    }

    /// Explicit send failure (NOT caller cancellation): the command loop
    /// is already gone, so the streamer is dead and must leave the map —
    /// a dead entry would poison every later Play/Restart with "station
    /// runtime stopped". The stop is still reported as an error.
    #[tokio::test]
    async fn failed_send_removes_a_runtime_whose_command_loop_is_gone() {
        run_with_test_db(async |pool| {
            let map: StreamersMap = Default::default();
            let lifecycle = Arc::new(StationLifecycleLocks::default());
            let station_id = Uuid::new_v4();

            // Shut the runtime down WITHOUT the map helper, so the dead
            // streamer stays mapped — the situation a failed/cancelled stop
            // used to leave behind before the cleanup fix.
            let pipeline = Arc::new(RecordingPipeline::new());
            let (streamer, _keepalive) = recording_streamer(pool, station_id, Arc::clone(&pipeline)).await;
            streamer.shutdown().await;
            {
                let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
                map.insert(station_id, streamer);
            }

            // begin_shutdown fails on the closed command channel: the begin
            // helper must report the stop error (logging the source cause) AND
            // remove the dead Arc.
            let guard = lifecycle.lock(station_id).await;
            assert!(
                begin_runtime_shutdown_locked(&map, station_id, guard).await.is_err(),
                "a stop against a dead command loop must surface as an error"
            );
            assert!(
                !map.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&station_id),
                "the dead runtime must not stay in the map after a failed send"
            );

            // A fresh runtime for the same station is fully operational — the
            // dead entry never poisoned a later Play.
            let fresh = Arc::new(RecordingPipeline::new());
            let (replacement, _keepalive) = recording_streamer(pool, station_id, Arc::clone(&fresh)).await;
            replacement
                .play()
                .await
                .expect("a fresh runtime must start after the dead one was removed");
            {
                let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
                map.insert(station_id, replacement);
            }
            let guard = lifecycle.lock(station_id).await;
            let shutdown = begin_runtime_shutdown_locked(&map, station_id, guard)
                .await
                .expect("admission must succeed");
            let RuntimeShutdown::Admitted {
                guard: _,
                streamer,
                receiver,
            } = shutdown
            else {
                panic!("a mapped runtime must produce an admitted shutdown");
            };
            finish_admitted_shutdown(&map, station_id, &streamer, receiver)
                .await
                .expect("the replacement runtime must shut down cleanly");
            assert!(
                !map.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&station_id),
                "the replacement runtime must leave the map"
            );
        })
        .await;
    }

    /// A broken runtime must not prevent the fan-out from syncing the
    /// remaining stations: the DB mutation is already done, so every
    /// affected station gets its reload/notification attempt even when an
    /// earlier one fails; the first error is still reported.
    #[tokio::test]
    async fn sync_station_queues_continues_after_a_failing_station() {
        run_with_test_db(async |pool| {
            let map: StreamersMap = Default::default();
            let lifecycle = Arc::new(StationLifecycleLocks::default());
            let station_a = Uuid::new_v4();
            let station_b = Uuid::new_v4();

            // Station A has a runtime whose command loop is DEAD (a shutdown
            // already ran — the same failure mode a cancelled stop leaves
            // behind), so its reload fails on send; station B has no runtime
            // and must still receive its station-scoped queue notification.
            let broken = Arc::new(RecordingPipeline::new());
            let (broken_streamer, _broken_keepalive) = recording_streamer(pool, station_a, Arc::clone(&broken)).await;
            broken_streamer.shutdown().await;
            {
                let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
                map.insert(station_a, broken_streamer);
            }
            assert!(
                map.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&station_a),
                "precondition: the dead runtime must still be mapped"
            );

            let mut notifications = lifecycle.subscribe_notifications();
            let result = sync_station_queues(pool, &map, &lifecycle, "/tmp", [station_a, station_b], true).await;
            assert!(result.is_err(), "the failing station's error must be reported");
            let event = tokio::time::timeout(Duration::from_secs(5), notifications.recv())
                .await
                .expect("station B must be notified despite station A's failure")
                .expect("notification channel must stay open");
            match event {
                StationEvent::Queue { station_id } => assert_eq!(station_id, station_b),
                other => panic!("expected a queue notification for station B, got {other:?}"),
            }
        })
        .await;
    }

    /// The change is saved already, so the other stations must learn of it
    /// while one of them is in the middle of a long transition.
    #[tokio::test]
    async fn a_queue_sync_reaches_the_stations_beside_one_that_hangs() {
        run_with_test_db(async |pool| {
            let map: StreamersMap = Default::default();
            let lifecycle = Arc::new(StationLifecycleLocks::default());
            let (stuck, other) = (Uuid::new_v4(), Uuid::new_v4());
            let held = lifecycle.lock(stuck).await;
            let mut notifications = lifecycle.subscribe_notifications();
            let sync = tokio::spawn({
                let (pool, map, lifecycle) = (pool.pool.clone(), map.clone(), lifecycle.clone());
                async move { sync_station_queues(&pool, &map, &lifecycle, "/tmp", [stuck, other], true).await }
            });
            let first = tokio::time::timeout(Duration::from_secs(5), notifications.recv())
                .await
                .expect("the other station is told at once");
            assert_eq!(first, Ok(StationEvent::Queue { station_id: other }));
            drop(held);
            sync.await.expect("the sync does not panic").expect("both stations are synced");
            assert_eq!(notifications.recv().await, Ok(StationEvent::Queue { station_id: stuck }));
        })
        .await;
    }

    #[tokio::test]
    async fn a_station_that_hangs_is_given_up_but_its_work_goes_on() {
        let [stuck, broken, healthy] = [(); 3].map(|()| Uuid::new_v4());
        let release = Arc::new(Notify::new());
        let (done, mut finished) = mpsc::unbounded_channel();
        let visits = for_each_station_within(Duration::from_millis(50), [stuck, broken, healthy], "the test", |station_id| {
            let (release, done) = (release.clone(), done.clone());
            async move {
                if station_id == stuck {
                    release.notified().await;
                }
                done.send(station_id).expect("the test listens");
                if station_id == broken {
                    return Err(AppError::internal("broken".to_string()));
                }
                Ok(())
            }
        });
        let result = tokio::time::timeout(Duration::from_secs(5), visits)
            .await
            .expect("nobody waits for the station that hangs");
        assert!(result.is_err(), "the error of another station is still reported");
        assert_eq!(finished.recv().await, Some(broken));
        assert_eq!(finished.recv().await, Some(healthy));
        release.notify_one();
        let late = tokio::time::timeout(Duration::from_secs(5), finished.recv()).await;
        assert_eq!(late.expect("the work was not cancelled"), Some(stuck));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_station_that_hangs_does_not_keep_the_others_from_being_restored() {
        run_with_test_db(async |pool| {
            let radio = Radio::new(&pool.pool).await;
            let state = &radio.state;
            // The first one by name.
            let stuck = testsupport::station(&pool.pool, "Another", radio.owner).await;
            sqlx::query("UPDATE stations SET is_started = true")
                .execute(&pool.pool)
                .await
                .expect("both are started");
            let held = state.lifecycle.lock(stuck).await;
            let restore = tokio::spawn({
                let state = state.clone();
                async move { restore_started_stations(&state.db, &state.streamers, &state.lifecycle, &state.config.music_dir).await }
            });
            wait_for_timeout(Duration::from_secs(5), "the other station to start", || {
                find_streamer(&state.streamers, radio.station).is_some()
            })
            .await;
            // Stopped while its restore waited.
            repository::set_station_started(&pool.pool, stuck, false)
                .await
                .expect("it is stopped");
            drop(held);
            restore.await.expect("the restore does not panic");
            assert!(find_streamer(&state.streamers, stuck).is_none());

            // A restore that comes late does not undo what a user did.
            pause_station(&state.streamers, radio.station).await.expect("it is paused");
            restore_started_stations(&state.db, &state.streamers, &state.lifecycle, &state.config.music_dir).await;
            let streamer = find_streamer(&state.streamers, radio.station).expect("it runs");
            assert_eq!(streamer.status_json().await.expect("it answers")["playing"], false);
            radio.shut_down().await;
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_station_does_not_start_behind_the_end_of_the_server() {
        run_with_test_db(async |pool| {
            let radio = Radio::new(&pool.pool).await;
            let state = &radio.state;
            repository::set_station_started(&pool.pool, radio.station, true)
                .await
                .expect("it is started");
            let hook = &state.lifecycle.test_hooks().before_runtime_create;
            hook.arm();
            let restore = tokio::spawn({
                let state = state.clone();
                async move { restore_started_stations(&state.db, &state.streamers, &state.lifecycle, &state.config.music_dir).await }
            });
            tokio::time::timeout(Duration::from_secs(5), hook.entered().notified())
                .await
                .expect("the station is about to start");
            stop_stations(&state.streamers, &state.lifecycle, Duration::from_secs(5)).await;
            hook.release();
            restore.await.expect("the restore does not panic");
            assert!(find_streamer(&state.streamers, radio.station).is_none());
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_refused_deletion_leaves_the_station_as_it_is() {
        run_with_test_db(async |pool| {
            let radio = Radio::new(&pool.pool).await;
            let state = &radio.state;
            let music_dir = &state.config.music_dir;
            let before = start_station(&state.db, &state.streamers, &state.lifecycle, music_dir, radio.station)
                .await
                .expect("it starts");
            pause_station(&state.streamers, radio.station).await.expect("it is paused");

            let mut busy = pool.pool.begin().await.expect("a transaction");
            lock_station_queue(&mut busy, radio.station).await.expect("the queue is free");
            let impatient = crate::db::impatient(&pool.pool).await;
            let refused = delete_station_lifecycle(&impatient, &state.streamers, &state.lifecycle, music_dir, radio.station).await;
            assert_eq!(refused.expect_err("the queue is in use").code(), "CONFLICT");
            busy.rollback().await.expect("the queue is free again");

            let after = find_streamer(&state.streamers, radio.station).expect("it was not stopped");
            assert!(Arc::ptr_eq(&before, &after));
            assert_eq!(after.status_json().await.expect("it answers")["playing"], false);
            radio.shut_down().await;
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_station_that_was_stopped_but_not_deleted_starts_again() {
        run_with_test_db(async |pool| {
            let radio = Radio::new(&pool.pool).await;
            let state = &radio.state;
            let music_dir = &state.config.music_dir;
            for (is_started, is_paused) in [(true, false), (true, true), (false, false)] {
                repository::set_station_started(&pool.pool, radio.station, is_started)
                    .await
                    .expect("the station is there");
                // The deletion fails because this cannot be stopped properly.
                let pipeline = Arc::new(RecordingPipeline::new());
                pipeline.fail(Call::Stop);
                let (streamer, _keepalive) = recording_streamer(pool, radio.station, pipeline).await;
                let songs = repository::find_station_song_info(&pool.pool, radio.station, music_dir)
                    .await
                    .expect("the queue is there");
                streamer.reload_songs(songs, false).await.expect("it takes the queue");
                streamer.play().await.expect("it plays");
                if is_paused {
                    streamer.pause().await.expect("it is paused");
                }
                state.streamers.lock().unwrap().insert(radio.station, streamer);

                delete_station_lifecycle(&state.db, &state.streamers, &state.lifecycle, music_dir, radio.station)
                    .await
                    .expect_err("the stop failed");
                // Free once the station had its chance to start again.
                drop(state.lifecycle.lock(radio.station).await);
                let resumed = find_streamer(&state.streamers, radio.station);
                assert_eq!(resumed.is_some(), is_started);
                if let Some(resumed) = resumed {
                    let status = resumed.status_json().await.expect("it answers");
                    assert_eq!(status["playing"], !is_paused);
                }
                radio.shut_down().await;
            }
        })
        .await;
    }

    #[tokio::test]
    async fn a_station_that_hangs_does_not_hold_up_the_end_of_the_server() {
        run_with_test_db(async |pool| {
            let map: StreamersMap = Default::default();
            let lifecycle = StationLifecycleLocks::default();
            let station_id = Uuid::new_v4();
            let gate = Gate::new();
            let pipeline = Arc::new(RecordingPipeline::with_stop_gate(gate.clone()));
            let (streamer, _keepalive) = recording_streamer(pool, station_id, pipeline).await;
            map.lock().unwrap().insert(station_id, streamer);
            let (_, mut events) = lifecycle.events.subscribe();
            tokio::time::timeout(Duration::from_secs(5), stop_stations(&map, &lifecycle, Duration::from_millis(50)))
                .await
                .expect("the server must not wait for the station");
            assert!(matches!(events.recv().await, Err(broadcast::error::RecvError::Closed)));
            gate.release();
        })
        .await;
    }

    /// Cancelling the Stop caller mid-shutdown must not break terminal
    /// cleanup: once Shutdown is accepted (the pipeline stop entered the
    /// gate), the detached cleanup task owns the lifecycle guard, keeps
    /// station serialization, and removes the terminal runtime — even
    /// though the caller future died at `receiver.await`. A fresh runtime
    /// for the same station works afterwards.
    #[tokio::test]
    async fn cancelled_stop_still_removes_terminal_runtime_and_serializes() {
        run_with_test_db(async |pool| {
            let map: StreamersMap = Default::default();
            let lifecycle = Arc::new(StationLifecycleLocks::default());
            let station_id = Uuid::new_v4();
            let gate = Gate::new();
            let pipeline = Arc::new(RecordingPipeline::with_stop_gate(Arc::clone(&gate)));
            let (streamer, _keepalive) = recording_streamer(pool, station_id, Arc::clone(&pipeline)).await;
            {
                let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
                map.insert(station_id, streamer);
            }

            // Stop transition; the pipeline stop parks in the gate — at that
            // point Shutdown is accepted and the committed finish task owns
            // the guard (exactly the production tail of Restart/Delete).
            let stop_task = tokio::spawn({
                let map = Arc::clone(&map);
                let lifecycle = Arc::clone(&lifecycle);
                async move {
                    let guard = lifecycle.lock(station_id).await;
                    match begin_runtime_shutdown_locked(&map, station_id, guard).await? {
                        RuntimeShutdown::Admitted { guard, streamer, receiver } => {
                            // No await between admission and the transfer: the
                            // guard moves into the detached finish BEFORE the
                            // stop-result await.
                            let (stop_result, _guard) = tokio::spawn(async move {
                                let stop_result = finish_admitted_shutdown(&map, station_id, &streamer, receiver).await;
                                (stop_result, guard)
                            })
                            .await
                            .map_err(|_| AppError::stream("Stream stop task failed".to_string()).with_code("STREAM_TASK_FAILED"))?;
                            stop_result
                        }
                        RuntimeShutdown::NoRuntime { .. } => Ok(()),
                    }
                }
            });
            gate.wait_started().await;

            // The caller dies mid-shutdown (abort) — cleanup must continue.
            stop_task.abort();

            // A new transition must NOT pass while the shutdown is in progress:
            // it contends on the station lock held by the cleanup task.
            let mut contended = lifecycle.test_hooks().lock_contended.contend_watcher();
            let next_transition = tokio::spawn({
                let lifecycle = Arc::clone(&lifecycle);
                async move {
                    let _guard = lifecycle.lock(station_id).await;
                }
            });
            contended
                .wait("the next transition to contend on the station lock")
                .await
                .expect("station serialization must survive caller cancellation");

            // Let the shutdown finish: cleanup removes the terminal runtime,
            // then releases the lock and the next transition proceeds.
            gate.release();
            next_transition
                .await
                .expect("the next transition must proceed once the shutdown finished");
            assert!(
                !map.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&station_id),
                "the terminal runtime must be removed even though the caller was cancelled"
            );

            // A fresh runtime for the same station is fully operational.
            let fresh_pipeline = Arc::new(RecordingPipeline::new());
            let (fresh, _fresh_keepalive) = recording_streamer(pool, station_id, Arc::clone(&fresh_pipeline)).await;
            fresh.play().await.expect("a fresh runtime must work after the cancelled shutdown");
        })
        .await;
    }

    /// The queue cannot be controlled from under a DJ, and stopping the
    /// station disconnects them.
    #[tokio::test]
    async fn a_dj_on_air_blocks_skip_and_pause_until_the_station_stops() {
        use crate::broadcast::engine::{LiveRefused, LiveSession};
        use crate::broadcast::mixer::LiveTransition;

        run_with_test_db(async |pool| {
            let map: StreamersMap = Default::default();
            let station_id = Uuid::new_v4();
            let (streamer, _keepalive) = recording_streamer(pool, station_id, Arc::new(RecordingPipeline::new())).await;
            map.lock().unwrap().insert(station_id, streamer.clone());
            let session = LiveSession {
                broadcast_id: Uuid::new_v4(),
                streamer_id: Uuid::new_v4(),
                streamer_name: "Ana".into(),
                transition: LiveTransition {
                    buffer: Duration::from_millis(20),
                    before: None,
                    after: None,
                },
            };
            let input = streamer.connect_live(session.clone()).await.expect("nobody else is on air");
            input.push(&[0; 200 * crate::broadcast::BLOCK_SAMPLES]);
            tokio::time::timeout(Duration::from_secs(5), async {
                while streamer.live_status().is_none() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("the DJ must be heard");

            let id = || Path(station_id.to_string());
            let skip = stream_skip(State(pool.pool.clone()), State(map.clone()), id()).await;
            assert_eq!(skip.unwrap_err().code(), "LIVE_ON_AIR");
            let pause = stream_pause(State(pool.pool.clone()), State(map.clone()), id()).await;
            assert_eq!(pause.unwrap_err().code(), "LIVE_ON_AIR");
            let status = streamer.status_json().await.unwrap();
            assert_eq!(status["playing"], true);
            assert_eq!(status["queue_item_id"], serde_json::Value::Null);
            assert_eq!(status["artist"], "Ana");
            assert_eq!(status["live"]["streamer_name"], "Ana");

            streamer
                .begin_shutdown()
                .await
                .expect("the runtime is alive")
                .await
                .expect("the shutdown answers")
                .expect("the pipeline stops");
            tokio::time::timeout(Duration::from_secs(5), input.closed())
                .await
                .expect("the DJ must be disconnected");
            assert!(streamer.live_status().is_none());
            assert_eq!(streamer.connect_live(session).await.err(), Some(LiveRefused::Stopped));
        })
        .await;
    }

    #[tokio::test]
    async fn an_overlay_without_an_item_needs_a_playing_program_without_a_dj() {
        use crate::blocks::models::Mode;
        use crate::broadcast::engine::LiveSession;
        use crate::broadcast::mixer::LiveTransition;
        use crate::streamer::testsupport::queued_songs;

        run_with_test_db(async |pool| {
            let map: StreamersMap = Default::default();
            let station_id = Uuid::new_v4();
            let play = PlaySettings {
                mode: Mode::Overlay,
                ..PlaySettings::default()
            };
            let refusal = async |item| {
                check_insert(&map, station_id, &play, item)
                    .await
                    .err()
                    .map(|error| error.code().to_owned())
            };
            let not_playing = Some("STREAM_NOT_PLAYING".to_owned());
            assert_eq!(refusal(None).await, not_playing);
            assert_eq!(refusal(Some(Uuid::new_v4())).await, None, "it can wait for its item");
            let inserted = check_insert(&map, station_id, &PlaySettings::default(), None).await;
            assert!(inserted.is_ok(), "it can wait in the queue");

            let (streamer, _keepalive) = recording_streamer(pool, station_id, Arc::new(RecordingPipeline::new())).await;
            map.lock().unwrap().insert(station_id, streamer.clone());
            assert_eq!(refusal(None).await, not_playing);
            streamer.reload_songs(queued_songs(&["A"]), false).await.unwrap();
            streamer.play().await.unwrap();
            assert_eq!(refusal(None).await, None);
            let bridge = PlaySettings {
                mode: Mode::Bridge,
                ..play
            };
            let on_air = streamer.current_song_info().unwrap().queue_item_id;
            for (play, beside) in [(play, None), (bridge, Some((on_air, Placement::After)))] {
                assert_eq!(check_insert(&map, station_id, &play, None).await.unwrap(), beside);
            }
            streamer.pause().await.unwrap();
            assert_eq!(refusal(None).await, not_playing);
            streamer.play().await.unwrap();

            let session = LiveSession {
                broadcast_id: Uuid::new_v4(),
                streamer_id: Uuid::new_v4(),
                streamer_name: "Ana".into(),
                transition: LiveTransition {
                    buffer: Duration::ZERO,
                    before: None,
                    after: None,
                },
            };
            let input = streamer.connect_live(session).await.expect("nobody else is on air");
            input.push(&[0; 200 * crate::broadcast::BLOCK_SAMPLES]);
            crate::streamer::testsupport::wait_for("the DJ to be heard", || streamer.live_status().is_some()).await;
            assert_eq!(refusal(None).await.as_deref(), Some("LIVE_ON_AIR"));
            streamer.shutdown().await;
        })
        .await;
    }

    /// DJ software reconnects by itself, which would undo the disconnect.
    #[tokio::test]
    async fn a_dj_disconnected_from_the_panel_stays_out_but_another_may_connect() {
        use crate::broadcast::engine::{LiveRefused, LiveSession};
        use crate::broadcast::mixer::LiveTransition;

        run_with_test_db(async |pool| {
            let (streamer, _keepalive) = recording_streamer(pool, Uuid::new_v4(), Arc::new(RecordingPipeline::new())).await;
            let session = |streamer_id| LiveSession {
                broadcast_id: Uuid::new_v4(),
                streamer_id,
                streamer_name: "Ana".into(),
                transition: LiveTransition {
                    buffer: Duration::from_millis(20),
                    before: None,
                    after: None,
                },
            };
            let ana = Uuid::new_v4();
            assert!(!streamer.disconnect_live(), "nobody is there");
            let input = streamer.connect_live(session(ana)).await.unwrap();
            assert!(streamer.disconnect_live());
            input.closed().await;
            drop(input);
            assert_eq!(streamer.connect_live(session(ana)).await.err(), Some(LiveRefused::Dismissed));
            assert!(streamer.connect_live(session(Uuid::new_v4())).await.is_ok());
        })
        .await;
    }

    /// The committed Delete operation owns the row delete + the lifecycle
    /// notification: the operation task is spawned BEFORE the mutating DB
    /// await, so killing the request caller cannot suppress the
    /// notification that tells no-runtime forwarders the station is gone.
    #[tokio::test]
    async fn committed_delete_removes_row_and_notifies_after_caller_death() {
        run_with_test_db(async |pool| {
            let map: StreamersMap = Default::default();
            let lifecycle = Arc::new(StationLifecycleLocks::default());
            let station_id = Uuid::new_v4();

            // A stopped station with zero runtime.
            let user_id = Uuid::new_v4();
            let username = format!("committed-delete-{user_id}");
            sqlx::query("INSERT INTO users (id, username, password_hash) VALUES ($1, $2, 'x')")
                .bind(user_id)
                .bind(&username)
                .execute(&pool.pool)
                .await
                .expect("user insert");
            sqlx::query("INSERT INTO stations (id, name, created_by) VALUES ($1, 'committed-delete', $2)")
                .bind(station_id)
                .bind(user_id)
                .execute(&pool.pool)
                .await
                .expect("station insert");

            // The committed operation holds the guard; a subscriber listens
            // for the lifecycle notification.
            let mut notifications = lifecycle.subscribe_notifications();
            let guard = lifecycle.lock(station_id).await;
            let operation = tokio::spawn(run_committed_delete(pool.pool.clone(), Arc::clone(&lifecycle), station_id, guard));
            let caller = tokio::spawn(operation);

            // The request caller dies mid-operation (cancellation during the
            // DB await is covered by the spawn-before-mutation structure) —
            // the operation task itself must continue.
            caller.abort();
            assert!(caller.await.is_err(), "the Delete caller must be cancelled");

            let event = tokio::time::timeout(Duration::from_secs(5), notifications.recv())
                .await
                .expect("the committed delete must notify after the row delete")
                .expect("notification channel must stay open");
            match event {
                StationEvent::Lifecycle { station_id: notified } => assert_eq!(notified, station_id),
                other => panic!("expected a lifecycle notification, got {other:?}"),
            }
            assert!(
                repository::find_station_by_id(pool, station_id)
                    .await
                    .expect("station lookup")
                    .is_none(),
                "the station row must be gone"
            );
            assert!(
                !map.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&station_id),
                "no runtime may appear"
            );

            // The operation released the guard when it finished: the next
            // transition must pass without contention.
            let _next = lifecycle.lock(station_id).await;
        })
        .await;
    }

    /// Full-Stop cancellation regression: the caller owns ONLY the guard
    /// acquisition and the JoinHandle await — the whole mutating phase
    /// (persist `false` → technical shutdown → map cleanup) runs in the
    /// detached stop operation. The test parks `before_stop` (inside the
    /// operation, with the guard, BEFORE the DB write), aborts the Stop
    /// caller, and proves the operation still persists the intent, stops
    /// the runtime, cleans the map and only then releases the station
    /// serialization.
    #[tokio::test]
    async fn stop_survives_caller_cancellation_before_persistence() {
        run_with_test_db(async |pool| {
            let map: StreamersMap = Default::default();
            let lifecycle = Arc::new(StationLifecycleLocks::default());
            let station_id = Uuid::new_v4();

            // A station persisted as started with a live runtime.
            let user_id = Uuid::new_v4();
            let username = format!("committed-stop-{user_id}");
            sqlx::query("INSERT INTO users (id, username, password_hash) VALUES ($1, $2, 'x')")
                .bind(user_id)
                .bind(&username)
                .execute(&pool.pool)
                .await
                .expect("user insert");
            sqlx::query("INSERT INTO stations (id, name, created_by) VALUES ($1, 'committed-stop', $2)")
                .bind(station_id)
                .bind(user_id)
                .execute(&pool.pool)
                .await
                .expect("station insert");
            repository::set_station_started(pool, station_id, true)
                .await
                .expect("started persist");
            let pipeline = Arc::new(RecordingPipeline::new());
            let (streamer, _keepalive) = recording_streamer(pool, station_id, Arc::clone(&pipeline)).await;
            streamer.play().await.expect("the runtime must be live");
            {
                let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
                map.insert(station_id, streamer);
            }

            // Park the stop operation BEFORE the DB write: it holds the
            // station guard, but `is_started=false` has not been persisted yet.
            let hooks = lifecycle.test_hooks();
            hooks.before_stop.arm();
            let stop_task = tokio::spawn({
                let pool = pool.pool.clone();
                let map = Arc::clone(&map);
                let lifecycle = Arc::clone(&lifecycle);
                async move { stop_station(&pool, &map, &lifecycle, station_id).await }
            });
            tokio::time::timeout(Duration::from_secs(5), hooks.before_stop.entered().notified())
                .await
                .expect("the Stop must reach the before_stop hook");

            // The mutation has NOT started: desired state is still `true` and
            // the runtime is still mapped.
            assert_eq!(
                repository::find_station_started(pool, station_id).await.expect("started readback"),
                Some(true),
                "is_started must still be true: the DB write has not started"
            );
            assert!(
                map.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&station_id),
                "the runtime must still be mapped"
            );

            // The request caller dies BEFORE the mutation. The detached stop
            // operation must keep the guard and finish persist + shutdown.
            stop_task.abort();
            assert!(stop_task.await.is_err(), "the Stop caller must be cancelled");

            // A new transition must NOT pass: it contends on the station lock
            // held by the detached stop operation.
            let mut contended = hooks.lock_contended.contend_watcher();
            let next_transition = tokio::spawn({
                let lifecycle = Arc::clone(&lifecycle);
                async move {
                    let _guard = lifecycle.lock(station_id).await;
                }
            });
            contended
                .wait("the next transition to contend behind the committed stop")
                .await
                .expect("station serialization must survive the Stop caller's death");

            // Release: the operation persists false, admits the Shutdown (the
            // command channel is empty, so admission is immediate), stops the
            // pipeline and cleans the map; only then does the next transition
            // proceed.
            hooks.before_stop.release();
            next_transition
                .await
                .expect("the next transition must proceed once the committed stop finished");
            assert!(
                !map.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&station_id),
                "the committed stop must remove the runtime even though the caller was cancelled before persistence"
            );
            assert!(
                pipeline.calls().contains(&Call::Stop),
                "the runtime must have been stopped by the operation"
            );
            assert_eq!(
                repository::find_station_started(pool, station_id).await.expect("started readback"),
                Some(false),
                "final state: is_started=false"
            );
        })
        .await;
    }
}
