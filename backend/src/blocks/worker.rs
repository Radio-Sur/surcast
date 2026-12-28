//! The background loop that puts blocks into the queues of all stations.
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, TimeDelta};
use futures::FutureExt;
use sqlx::{PgConnection, PgPool};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::models::Trigger;
use super::plan::{renew_missed_bridges, Content, Evaluation, Item, JinglePools, Playback, Queue, Rule, RuleContent};
use super::{queue, repository};
use crate::api::StreamersMap;
use crate::campaigns::breaks;
use crate::errors::{AppError, DbResult};
use crate::jingles::pool;
use crate::listeners::ListenersState;
use crate::stations::handlers::stream::{sync_streamer_songs, StationLifecycleLocks};
use crate::stations::queue_repo;
use crate::streamer::StatusEvent;
use crate::tts::render::{Renderer, Renders};
use crate::tts::{cleanup, TtsService};

const TICK: Duration = Duration::from_secs(2);
const CLEANUP_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// A streamer busy for longer than this counts as not playing in this tick.
const STATUS_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct WorkerContext {
    pub db: PgPool,
    pub streamers: StreamersMap,
    pub lifecycle: Arc<StationLifecycleLocks>,
    pub listeners: Arc<ListenersState>,
    pub music_dir: String,
    pub tts: Arc<TtsService>,
}

/// Starts the worker for the lifetime of the process.
pub fn spawn(worker: Arc<Worker>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(TICK);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut ticks: HashMap<Uuid, JoinHandle<()>> = HashMap::new();
        let mut cleaned_at: Option<Instant> = None;
        loop {
            interval.tick().await;
            if cleaned_at.is_none_or(|at| at.elapsed() >= CLEANUP_INTERVAL) {
                cleaned_at = Some(Instant::now());
                let worker = worker.clone();
                tokio::spawn(guard("TTS cleanup", None, async move {
                    cleanup::cleanup_one_off_templates(&worker.context.db).await?;
                    cleanup::cleanup_clips(&worker.context.db, &worker.context.tts).await
                }));
            }
            let station_ids = match active_stations(&worker.context.db).await {
                Ok(station_ids) => station_ids,
                Err(error) => {
                    tracing::warn!(%error, "block worker cannot list stations");
                    continue;
                }
            };
            worker.renderer.retain_stations(&station_ids);
            // A station that is still busy sits this tick out; the others
            // do not wait for it.
            ticks.retain(|_, tick| !tick.is_finished());
            for station_id in station_ids {
                ticks.entry(station_id).or_insert_with(|| {
                    let worker = worker.clone();
                    tokio::spawn(guard("station tick", Some(station_id), async move {
                        worker.tick_station(station_id).await
                    }))
                });
            }
        }
    });
}

/// Logs failures and panics of a background task instead of losing them.
pub(crate) async fn guard(task: &'static str, station_id: Option<Uuid>, work: impl Future<Output = Result<(), AppError>>) {
    match AssertUnwindSafe(work).catch_unwind().await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(?station_id, %error, "{task} failed"),
        Err(_) => tracing::error!(?station_id, "{task} panicked"),
    }
}

async fn active_stations(db: &PgPool) -> Result<HashSet<Uuid>, AppError> {
    sqlx::query_scalar(
        "SELECT station_id FROM station_tts_rules WHERE enabled
         UNION
         SELECT station_id FROM station_jingle_rules WHERE enabled
         UNION
         SELECT station_id FROM station_ad_breaks WHERE enabled
         UNION
         SELECT station_id FROM station_queue WHERE song_id IS NULL",
    )
    .fetch_all(db)
    .await
    .db_error("failed to list stations with blocks")
    .map(|station_ids: Vec<Uuid>| station_ids.into_iter().collect())
}

/// Shows playback the latest queues.
pub(crate) struct QueueSync {
    context: WorkerContext,
    /// Stations whose streamer has not seen the latest queue yet.
    unsynced: Mutex<HashSet<Uuid>>,
}

impl QueueSync {
    fn unsynced(&self) -> std::sync::MutexGuard<'_, HashSet<Uuid>> {
        self.unsynced.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// A failed sync is repeated by the next tick, which itself may find
    /// nothing to change any more.
    async fn sync(&self, station_id: Uuid) -> Result<(), AppError> {
        if !self.unsynced().remove(&station_id) {
            return Ok(());
        }
        let WorkerContext {
            db,
            streamers,
            lifecycle,
            music_dir,
            ..
        } = &self.context;
        let result = sync_streamer_songs(db, streamers, lifecycle, music_dir, station_id, true).await;
        if result.is_err() {
            self.unsynced().insert(station_id);
        }
        result
    }

    pub async fn sync_changed(&self, station_id: Uuid) -> Result<(), AppError> {
        self.unsynced().insert(station_id);
        self.sync(station_id).await
    }
}

/// The situation one tick plans for.
#[derive(Clone, Copy)]
pub(crate) struct Moment {
    pub now: DateTime<Local>,
    /// `None` unless the station plays.
    pub playback: Option<Playback>,
    pub listeners: Option<i64>,
}

pub struct Worker {
    pub(crate) context: WorkerContext,
    sync: Arc<QueueSync>,
    renderer: Arc<Renderer>,
    /// Stations where a schedule slot is taking over.
    held: Mutex<HashSet<Uuid>>,
}

/// Blocks that were planned in a transaction, and what is left to do for them
/// after its commit.
pub(crate) struct Planned {
    changed: bool,
    renders: Renders,
}

/// Keeps ticks away from a station; see [`Worker::hold`].
pub(crate) struct Hold<'a> {
    worker: &'a Worker,
    station_id: Uuid,
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        self.worker.held().remove(&self.station_id);
    }
}

impl Worker {
    pub fn new(context: WorkerContext) -> Arc<Self> {
        let sync = Arc::new(QueueSync {
            context: context.clone(),
            unsynced: Mutex::default(),
        });
        Arc::new(Self {
            renderer: Renderer::new(context.db.clone(), context.tts.clone(), sync.clone()),
            sync,
            context,
            held: Mutex::default(),
        })
    }

    fn held(&self) -> std::sync::MutexGuard<'_, HashSet<Uuid>> {
        self.held.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Ticks plan for the natural end of the item on air. While a slot is about
    /// to cut it they would fill the gap with announcements for later.
    pub(crate) fn hold(&self, station_id: Uuid) -> Hold<'_> {
        self.held().insert(station_id);
        Hold { worker: self, station_id }
    }

    /// Brings the station's blocks up to date and starts due renders in the
    /// background. Returns once playback knows about the changes.
    pub async fn tick_station(&self, station_id: Uuid) -> Result<(), AppError> {
        let playback = self.playback(station_id).await;
        let listeners = self.listeners(station_id).await;

        let mut tx = queue_repo::begin_queue_change(&self.context.db, station_id).await?;
        // Only now: a slot may have begun while this waited for the lock.
        if self.held().contains(&station_id) {
            return Ok(());
        }
        let mut queue = queue::load(&mut tx, station_id).await?;
        if let Some((on_air, _)) = playback {
            queue.resume_at(on_air);
        }
        let moment = Moment {
            now: Local::now(),
            // At a handover the streamer is ahead of the stored cursor; timing
            // taken from one does not fit the other.
            playback: playback
                .filter(|(item_id, _)| Some(*item_id) == queue.current)
                .map(|(_, playback)| playback),
            listeners,
        };
        let planned = self.plan(&mut tx, station_id, queue, moment).await?;
        tx.commit().await.db_error("failed to commit blocks")?;
        self.deliver(station_id, planned).await
    }

    /// Plans the blocks of a slot that has just been given the queue, in the
    /// same transaction. `on_air` is the item the runtime plays; with `cuts` it
    /// ends now.
    pub(crate) async fn plan_slot(
        &self,
        conn: &mut PgConnection,
        station_id: Uuid,
        on_air: Option<Uuid>,
        mut playback: Option<Playback>,
        cuts: bool,
        now: DateTime<Local>,
    ) -> Result<Planned, AppError> {
        let mut queue = queue::load(&mut *conn, station_id).await?;
        if let Some(on_air) = on_air {
            // The stored cursor may not know it yet.
            let passed = queue.current.replace(on_air).filter(|item_id| *item_id != on_air);
            queue.consumed.extend(passed);
        }
        if cuts {
            if let Some(playback) = &mut playback {
                playback.elapsed = playback.duration;
            }
            // Nothing may follow a song that is cut.
            let song = queue
                .current_index()
                .map(|index| &queue.items[index])
                .filter(|item| item.song().is_some());
            queue.consumed.extend(song.map(|item| item.id));
        }
        let moment = Moment {
            now,
            playback,
            listeners: self.listeners(station_id).await,
        };
        let planned = self.plan(conn, station_id, queue, moment).await?;
        // By the slot itself, if not by its blocks.
        Ok(Planned { changed: true, ..planned })
    }

    /// Renders the speech of a plan that was rolled back, so that the same
    /// texts are in the clip cache when they are needed.
    pub(crate) fn rehearse(&self, planned: Planned) {
        self.renderer.rehearse(planned.renders.jobs);
    }

    pub(crate) async fn sync_changed(&self, station_id: Uuid) -> Result<(), AppError> {
        self.sync.sync_changed(station_id).await
    }

    /// Shows playback what was planned and starts the renders.
    pub(crate) async fn deliver(&self, station_id: Uuid, planned: Planned) -> Result<(), AppError> {
        if planned.changed {
            self.sync.unsynced().insert(station_id);
        }
        let Renders { jobs, chart_runs, .. } = planned.renders;
        self.renderer.start(station_id, jobs, !chart_runs.is_empty());
        self.sync.sync(station_id).await?;
        if !chart_runs.is_empty() {
            self.renderer.start_chart_texts(station_id, chart_runs).await?;
        }
        Ok(())
    }

    async fn listeners(&self, station_id: Uuid) -> Option<i64> {
        let live = self.context.listeners.live(station_id).await.filter(|live| live.online);
        live.map(|live| live.listeners.into())
    }

    /// The playing item and its progress, `None` unless the station plays.
    async fn playback(&self, station_id: Uuid) -> Option<(Uuid, Playback)> {
        let streamer = {
            let streamers = self.context.streamers.lock().unwrap_or_else(|error| error.into_inner());
            streamers.get(&station_id).cloned()?
        };
        let status = tokio::time::timeout(STATUS_TIMEOUT, streamer.status()).await.ok()?.ok()?;
        let StatusEvent::State {
            playing: true,
            queue_item_id: Some(queue_item_id),
            elapsed,
            duration,
            ..
        } = status
        else {
            return None;
        };
        let playback = Playback {
            elapsed: TimeDelta::seconds(elapsed as i64),
            duration: TimeDelta::seconds(duration.into()),
        };
        Some((queue_item_id, playback))
    }

    /// What one tick does inside its transaction.
    async fn plan(&self, conn: &mut PgConnection, station_id: Uuid, mut queue: Queue, moment: Moment) -> Result<Planned, AppError> {
        let mut rules = repository::load_rules(&mut *conn, station_id).await?;
        let mut jingles = load_jingles(&mut *conn, &rules).await?;
        let members = load_members(&mut *conn, &rules, &queue).await?;

        let mut removed = queue.glue();
        let passed = queue.take_passed_blocks(moment.now);
        removed.extend(queue.take_late_breaks(moment.now));
        let renewed = renew_missed_bridges(&mut rules, &passed, &queue.consumed, moment.now);
        let mut evaluation = queue.apply_rules(&mut rules, &members, &mut jingles, moment.now, moment.playback);
        evaluation.changed_rules.extend(renewed);
        breaks::plan(&mut *conn, station_id, &mut queue, &mut jingles, moment.now, moment.playback).await?;
        removed.extend(queue.glue());
        queue.renumber();

        settle_passed(&mut *conn, station_id, &passed, &queue.consumed).await?;
        removed.extend(passed);
        let changed = queue::save(&mut *conn, station_id, &queue, &removed).await?;
        save_evaluation(&mut *conn, &evaluation, &rules).await?;
        pool::save(&mut *conn, jingles.values()).await?;

        let renders = self.renderer.plan(conn, station_id, &queue, &rules, moment).await?;
        Ok(Planned {
            changed: changed || renders.invalidated,
            renders,
        })
    }
}

/// The sets of all enabled jingle rules.
async fn load_jingles(conn: &mut PgConnection, rules: &[Rule]) -> Result<JinglePools, AppError> {
    let set_ids: Vec<Uuid> = rules
        .iter()
        .filter(|rule| rule.settings.enabled)
        .filter_map(|rule| match rule.content {
            RuleContent::Jingle { set_id } => Some(set_id),
            RuleContent::Speech { .. } => None,
        })
        .collect();
    if set_ids.is_empty() {
        return Ok(JinglePools::new());
    }
    pool::load(conn, &set_ids).await
}

/// The (playlist, song) pairs `song` rules with a playlist need for songs
/// that were queued without one.
async fn load_members(conn: &mut PgConnection, rules: &[Rule], queue: &Queue) -> Result<HashSet<(Uuid, Uuid)>, AppError> {
    let filtering: Vec<(Uuid, Uuid)> = rules
        .iter()
        .filter(|rule| rule.settings.trigger == Trigger::Song && rule.settings.enabled)
        .filter_map(|rule| Some((rule.id, rule.settings.playlist_id?)))
        .collect();
    let song_ids: Vec<Uuid> = queue.items[queue.start()..]
        .iter()
        .filter(|item| item.origin_playlist_id.is_none())
        .filter(|item| filtering.iter().any(|(rule_id, _)| !item.rule_ids.contains(rule_id)))
        .filter_map(Item::song)
        .map(|song| song.id)
        .collect();
    if song_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let playlist_ids: Vec<Uuid> = filtering.iter().map(|(_, playlist_id)| *playlist_id).collect();
    let pairs: Vec<(Uuid, Uuid)> =
        sqlx::query_as("SELECT playlist_id, song_id FROM playlist_songs WHERE playlist_id = ANY($1) AND song_id = ANY($2)")
            .bind(&playlist_ids)
            .bind(&song_ids)
            .fetch_all(conn)
            .await
            .db_error("failed to match queued songs with playlists")?;
    Ok(pairs.into_iter().collect())
}

/// Records which clips aired and reports the blocks that did not.
async fn settle_passed(conn: &mut PgConnection, station_id: Uuid, passed: &[Item], consumed: &HashSet<Uuid>) -> Result<(), AppError> {
    let mut played = Vec::new();
    for item in passed {
        let Some(block) = item.block() else { continue };
        let was_played = consumed.contains(&item.id);
        let not_ready = match &block.content {
            Content::Speech(speech) if speech.is_playable() => {
                played.extend(speech.clip_id.filter(|_| was_played));
                None
            }
            Content::Speech(speech) => Some(speech.error.as_deref().unwrap_or("the audio was not ready in time")),
            Content::Jingle(_) => None,
        };
        if not_ready.is_some() || !was_played {
            let reason = not_ready.unwrap_or("playback had already moved past it");
            tracing::warn!(%station_id, block = %item.id, reason, "a block missed its slot");
        }
    }
    if !played.is_empty() {
        sqlx::query("UPDATE tts_clips SET played_at = NOW() WHERE id = ANY($1)")
            .bind(&played)
            .execute(conn)
            .await
            .db_error("failed to mark TTS clips as played")?;
    }
    Ok(())
}

async fn save_evaluation(conn: &mut PgConnection, evaluation: &Evaluation, rules: &[Rule]) -> Result<(), AppError> {
    if !evaluation.marks.is_empty() {
        let (item_ids, rule_ids): (Vec<Uuid>, Vec<Uuid>) = evaluation.marks.iter().copied().unzip();
        sqlx::query(
            "UPDATE station_queue sq SET rule_ids = sq.rule_ids || marks.rule_ids
             FROM (SELECT item_id, array_agg(rule_id) AS rule_ids
                   FROM unnest($1::uuid[], $2::uuid[]) AS mark(item_id, rule_id) GROUP BY item_id) marks
             WHERE sq.id = marks.item_id",
        )
        .bind(&item_ids)
        .bind(&rule_ids)
        .execute(&mut *conn)
        .await
        .db_error("failed to mark evaluated rules")?;
    }
    for rule in rules.iter().filter(|rule| evaluation.changed_rules.contains(&rule.id)) {
        repository::save_rule_state(&mut *conn, rule).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stations::handlers::stream::tests::recording_streamer;
    use crate::streamer::testsupport::RecordingPipeline;
    use crate::test_db::run_with_test_db;

    /// The runtime plays the first song of the queue, but no current item is
    /// stored: as after a DJ, or after the queue had run out.
    #[tokio::test]
    async fn clock_rules_work_during_the_first_song_after_a_gap() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let station_id: Uuid = sqlx::query_scalar(
                "WITH dj AS (INSERT INTO users (username, password_hash) VALUES ('dj', 'hash') RETURNING id)
                 INSERT INTO stations (name, is_started, created_by) SELECT 'Radio', true, id FROM dj RETURNING id",
            )
            .fetch_one(db)
            .await
            .unwrap();
            sqlx::query(
                "WITH song AS (INSERT INTO songs (title, duration, file_path) SELECT title, 180, title FROM unnest(ARRAY['a', 'b']) title
                               RETURNING id, title)
                 INSERT INTO station_queue (station_id, song_id, position) SELECT $1, id, CASE title WHEN 'a' THEN 0 ELSE 1 END FROM song",
            )
            .bind(station_id)
            .execute(db)
            .await
            .unwrap();
            sqlx::query(
                "WITH jingles AS (INSERT INTO station_jingle_sets (station_id, name) VALUES ($1, 'Sweepers') RETURNING id),
                      clip AS (INSERT INTO station_jingles (set_id, name, file_path, duration_ms) SELECT id, 'J', 'j', 4000 FROM jingles)
                 INSERT INTO station_jingle_rules (station_id, set_id, trigger, placement, every_minutes, last_fired_at, mode)
                 SELECT $1, id, 'interval', 'before', 1, NOW() - INTERVAL '1 hour', mode FROM jingles, unnest(ARRAY['insert', 'overlay']) mode",
            )
            .bind(station_id)
            .execute(db)
            .await
            .unwrap();
            let (streamer, _events) = recording_streamer(db, station_id, Arc::new(RecordingPipeline::new())).await;
            streamer.play().await.unwrap();
            let stored: Option<Uuid> = sqlx::query_scalar("SELECT current_queue_item_id FROM stations")
                .fetch_one(db)
                .await
                .unwrap();
            assert_eq!(stored, None);

            let tts_dir = tempfile::tempdir().unwrap();
            let worker = Worker::new(WorkerContext {
                db: db.clone(),
                streamers: Arc::new(Mutex::new(HashMap::from([(station_id, streamer.clone())]))),
                lifecycle: Arc::default(),
                listeners: ListenersState::new(),
                music_dir: "/tmp".into(),
                tts: TtsService::new(tts_dir.path()),
            });
            worker.tick_station(station_id).await.unwrap();
            let queue: Vec<String> = sqlx::query_scalar(
                "SELECT COALESCE(s.title, b.mode) FROM station_queue sq LEFT JOIN songs s ON s.id = sq.song_id
                 LEFT JOIN jingle_blocks b ON b.queue_item_id = sq.id ORDER BY sq.position",
            )
            .fetch_all(db)
            .await
            .unwrap();
            assert_eq!(queue, ["a", "overlay", "insert", "b"]);
            streamer.shutdown().await;
        })
        .await;
    }
}
