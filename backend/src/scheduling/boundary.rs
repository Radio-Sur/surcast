//! Starts schedule slots on time: slots with `start_mode` 'next' or 'exact' do
//! not wait for what is already queued.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDateTime, TimeDelta};
use sqlx::{Acquire, PgConnection, PgPool};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};
use uuid::Uuid;

use crate::api::StreamersMap;
use crate::blocks::plan::Playback;
use crate::blocks::queue::{before_cut, CLOCK_BLOCKS};
use crate::blocks::worker::{Planned, Worker};
use crate::errors::{AppError, DbResult};
use crate::scheduling::models::StartMode;
use crate::scheduling::service::auto_fill::lock_station_queue;
use crate::scheduling::service::{spawn_pending_analyses, take_over_queue, ActiveSlot, Slots, Takeover};
use crate::streamer::{StationStreamer, StatusEvent};

/// How soon a changed schedule is noticed.
const RECHECK: TimeDelta = TimeDelta::seconds(5);

/// A slot whose start was missed by more than this begins like any other. It
/// covers a restart of the backend.
const GRACE: TimeDelta = TimeDelta::minutes(3);

/// Long enough that an occurrence cannot be active any more.
const KEEP_STARTS: &str = "7 days";

/// How long before its start the announcements of a slot are rendered.
const REHEARSAL: TimeDelta = TimeDelta::seconds(60);
/// Later than this, a rehearsal could delay the start itself.
const LAST_REHEARSAL: TimeDelta = TimeDelta::seconds(2);

/// How long the song on air may go on after the start time because the
/// announcement of the slot is not rendered yet. Without it the slot begins
/// with what follows.
const SPEECH_WAIT: Duration = Duration::from_secs(2);
const SPEECH_POLL: Duration = Duration::from_millis(100);

/// A cut fails when the item on air changes at the same moment.
const CUT_ATTEMPTS: usize = 5;
const CUT_PAUSE: Duration = Duration::from_millis(200);

struct Watcher {
    db: PgPool,
    streamers: StreamersMap,
    music_dir: String,
    blocks: Arc<Worker>,
}

/// What was rehearsed last: the occurrence and the item on air, which the
/// first announcement may name.
type Rehearsed = Option<(String, Option<Uuid>)>;

/// The queue item that plays or is paused. There is none while a DJ is on air:
/// the next one has not started.
struct OnAir {
    item: Option<Uuid>,
    /// `None` unless listeners hear the item.
    playback: Option<Playback>,
}

/// A slot that was given the queue.
struct Beginning {
    /// The item on air ends now, not by itself.
    cuts: bool,
    takeover: Takeover,
    planned: Planned,
}

/// Watches the schedules of running stations for the lifetime of the process.
pub fn spawn(blocks: Arc<Worker>) {
    let watcher = Arc::new(Watcher::new(blocks));
    tokio::spawn(async move {
        // One task per station: a station that is slow to answer must not make
        // the others late.
        let mut tasks: HashMap<Uuid, JoinHandle<()>> = HashMap::new();
        let mut interval = tokio::time::interval(RECHECK.to_std().unwrap_or_default());
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            tasks.retain(|_, task| !task.is_finished());
            for station_id in watcher.running() {
                tasks.entry(station_id).or_insert_with(|| {
                    let watcher = watcher.clone();
                    tokio::spawn(async move { watcher.watch(station_id).await })
                });
            }
        }
    });
}

/// Whether the slot takes over the queue now, unless it already did.
fn is_due(slot: &ActiveSlot, now: NaiveDateTime) -> bool {
    slot.program.start_mode != StartMode::Queue && now - slot.starts_at <= GRACE
}

impl Watcher {
    fn new(blocks: Arc<Worker>) -> Self {
        Self {
            db: blocks.context.db.clone(),
            streamers: blocks.context.streamers.clone(),
            music_dir: blocks.context.music_dir.clone(),
            blocks,
        }
    }

    fn running(&self) -> Vec<Uuid> {
        let map = self.streamers.lock().unwrap_or_else(|error| error.into_inner());
        map.keys().copied().collect()
    }

    fn streamer(&self, station_id: Uuid) -> Option<Arc<StationStreamer>> {
        let map = self.streamers.lock().unwrap_or_else(|error| error.into_inner());
        map.get(&station_id).cloned()
    }

    /// Follows the schedule of one station until it stops.
    async fn watch(&self, station_id: Uuid) {
        let mut rehearsed = None;
        while let Some(streamer) = self.streamer(station_id) {
            let now = Local::now();
            let looked = self.look(station_id, &streamer, now, &mut rehearsed).await;
            let wake_at = looked.unwrap_or_else(|error| {
                tracing::warn!(%station_id, %error, "a schedule slot could not take over");
                now.naive_local() + RECHECK
            });
            drop(streamer);
            // The clock may have been changed meanwhile.
            let pause = (wake_at - Local::now().naive_local()).clamp(TimeDelta::milliseconds(1), RECHECK);
            tokio::time::sleep(pause.to_std().unwrap_or_default()).await;
        }
    }

    /// Starts the slot that is due and rehearses the one that soon will be.
    /// Returns when to look again.
    async fn look(
        &self,
        station_id: Uuid,
        streamer: &StationStreamer,
        now: DateTime<Local>,
        rehearsed: &mut Rehearsed,
    ) -> Result<NaiveDateTime, AppError> {
        let slots = {
            let mut connection = self.db.acquire().await.db_error("failed to check the schedule")?;
            Slots::load(&mut connection, station_id).await?
        };
        let clock = now.naive_local();
        if let Some(slot) = slots.active(clock).filter(|slot| is_due(slot, clock)) {
            self.start(station_id, streamer, &slot, now).await?;
        }
        let next = slots.next_takeover(clock, clock + REHEARSAL);
        // Not at all when daylight saving time skips the start.
        let starts_at = next.and_then(|starts_at| starts_at.and_local_timezone(Local).earliest());
        if let Some(starts_at) = starts_at.filter(|starts_at| *starts_at - now > LAST_REHEARSAL) {
            if let Some(slot) = slots.active(starts_at.naive_local()) {
                if let Err(error) = self.rehearse(station_id, streamer, &slot, now, starts_at, rehearsed).await {
                    tracing::warn!(%station_id, %error, "the announcements of a schedule slot could not be prepared");
                }
            }
        }
        let recheck = clock + RECHECK;
        Ok(next.map_or(recheck, |starts_at| starts_at.min(recheck)))
    }

    /// Renders what will be said when the slot begins, unless that was done
    /// for the item on air. The start is played through and undone: until then
    /// the queue belongs to the program before.
    async fn rehearse(
        &self,
        station_id: Uuid,
        streamer: &StationStreamer,
        slot: &ActiveSlot,
        now: DateTime<Local>,
        starts_at: DateTime<Local>,
        rehearsed: &mut Rehearsed,
    ) -> Result<(), AppError> {
        let mut on_air = item_on_air(streamer).await?;
        let rehearsal = Some((slot.run_key.clone(), on_air.item));
        if *rehearsed == rehearsal {
            return Ok(());
        }
        *rehearsed = rehearsal;
        let speaks: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM station_tts_rules WHERE station_id = $1 AND enabled)")
            .bind(station_id)
            .fetch_one(&self.db)
            .await
            .db_error("failed to look for announcements")?;
        if !speaks {
            return Ok(());
        }
        if let Some(playback) = &mut on_air.playback {
            playback.elapsed += starts_at - now;
        }
        let mut transaction = self.db.begin().await.db_error("failed to begin slot rehearsal")?;
        lock_station_queue(&mut transaction, station_id).await?;
        let beginning = self.give_queue(&mut transaction, station_id, slot, &on_air, starts_at).await?;
        transaction.rollback().await.db_error("failed to undo slot rehearsal")?;
        if let Some(beginning) = beginning {
            self.blocks.rehearse(beginning.planned);
        }
        Ok(())
    }

    /// Puts the slot at the front of the queue. An `exact` one also ends the
    /// item on air, but never a DJ, and a paused station stays paused.
    async fn start(&self, station_id: Uuid, streamer: &StationStreamer, slot: &ActiveSlot, now: DateTime<Local>) -> Result<(), AppError> {
        let already: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM station_slot_starts WHERE station_id = $1 AND run_key = $2)")
            .bind(station_id)
            .bind(&slot.run_key)
            .fetch_one(&self.db)
            .await
            .db_error("failed to check slot start")?;
        if already {
            return Ok(());
        }

        let on_air = item_on_air(streamer).await?;
        let _hold = self.blocks.hold(station_id);
        let Some(beginning) = self.prepare(station_id, slot, &on_air, now).await? else {
            return Ok(());
        };
        self.blocks.deliver(station_id, beginning.planned).await?;
        if beginning.cuts {
            let started = &beginning.takeover.started;
            self.wait_for_speech(station_id, started).await?;
            self.cut(streamer, started).await?;
        }
        Ok(())
    }

    /// Records the start and gives the slot the queue, in one transaction.
    /// `None` when there is nothing left to do for this occurrence.
    async fn prepare(
        &self,
        station_id: Uuid,
        slot: &ActiveSlot,
        on_air: &OnAir,
        now: DateTime<Local>,
    ) -> Result<Option<Beginning>, AppError> {
        let mut transaction = self.db.begin().await.db_error("failed to begin slot start")?;
        lock_station_queue(&mut transaction, station_id).await?;
        let first_time = sqlx::query("INSERT INTO station_slot_starts (station_id, run_key) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(station_id)
            .bind(&slot.run_key)
            .execute(&mut *transaction)
            .await
            .db_error("failed to record slot start")?;
        if first_time.rows_affected() == 0 {
            return Ok(None);
        }
        sqlx::query(&format!(
            "DELETE FROM station_slot_starts WHERE station_id = $1 AND started_at < NOW() - INTERVAL '{KEEP_STARTS}'"
        ))
        .bind(station_id)
        .execute(&mut *transaction)
        .await
        .db_error("failed to forget old slot starts")?;

        // The queue ran out just after the start time: the slot is on already.
        let on_already: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM station_queue WHERE id = $1 AND auto_pick->>'run' = $2)")
            .bind(on_air.item)
            .bind(&slot.run_key)
            .fetch_one(&mut *transaction)
            .await
            .db_error("failed to check the item on air")?;
        if on_already {
            transaction.commit().await.db_error("failed to commit slot start")?;
            return Ok(None);
        }

        let mut fill = transaction.begin().await.db_error("failed to begin slot fill")?;
        let beginning = self.give_queue(&mut fill, station_id, slot, on_air, now).await?;
        match &beginning {
            Some(_) => fill.commit().await.db_error("failed to commit slot fill")?,
            None => {
                tracing::warn!(%station_id, run_key = %slot.run_key, "a schedule slot has nothing to play; the queue stays");
                fill.rollback().await.db_error("failed to undo slot fill")?;
            }
        }
        transaction.commit().await.db_error("failed to commit slot start")?;
        if let Some(beginning) = &beginning {
            spawn_pending_analyses(&self.db, station_id, &self.music_dir, &beginning.takeover.song_ids);
        }
        Ok(beginning)
    }

    /// Rebuilds the queue for a slot that begins at `now`, with its blocks.
    /// When it returns `None` the caller has to roll back. Expects
    /// `lock_station_queue`.
    async fn give_queue(
        &self,
        connection: &mut PgConnection,
        station_id: Uuid,
        slot: &ActiveSlot,
        on_air: &OnAir,
        now: DateTime<Local>,
    ) -> Result<Option<Beginning>, AppError> {
        let mut cuts = false;
        if let (Some(item_id), Some(_), StartMode::Exact) = (on_air.item, on_air.playback, slot.program.start_mode) {
            // What a rule announces at this time is not cut off.
            let is_clock_block: bool = sqlx::query_scalar(&format!("SELECT $1 IN ({CLOCK_BLOCKS})"))
                .bind(item_id)
                .fetch_one(&mut *connection)
                .await
                .db_error("failed to check the item on air")?;
            cuts = !is_clock_block;
            if cuts {
                before_cut(&mut *connection, station_id, item_id, now.to_utc()).await?;
            }
        }
        let Some(takeover) = take_over_queue(&mut *connection, station_id, slot, on_air.item, now).await? else {
            return Ok(None);
        };
        let planned = self
            .blocks
            .plan_slot(connection, station_id, on_air.item, on_air.playback, cuts, now)
            .await?;
        Ok(Some(Beginning { cuts, takeover, planned }))
    }

    /// Waits until the announcements before the first song are rendered, but
    /// not for long. `started` are the rows before the slot.
    async fn wait_for_speech(&self, station_id: Uuid, started: &[Uuid]) -> Result<(), AppError> {
        let deadline = Instant::now() + SPEECH_WAIT;
        loop {
            // NULL without any announcement.
            let rendering: Option<bool> = sqlx::query_scalar(
                "SELECT BOOL_OR(b.status IN ('pending', 'rendering'))
                 FROM station_queue sq JOIN tts_blocks b ON b.queue_item_id = sq.id
                 WHERE sq.station_id = $1 AND b.mode = 'insert' AND sq.id <> ALL($2)
                   AND sq.position < (SELECT MIN(position) FROM station_queue
                                      WHERE station_id = $1 AND song_id IS NOT NULL AND id <> ALL($2))",
            )
            .bind(station_id)
            .bind(started)
            .fetch_one(&self.db)
            .await
            .db_error("failed to check the announcements of a slot")?;
            match rendering {
                None => return Ok(()),
                Some(false) => break,
                Some(true) if Instant::now() >= deadline => {
                    tracing::warn!(%station_id, "a schedule slot begins without its announcement, which is not rendered yet");
                    break;
                }
                Some(true) => tokio::time::sleep(SPEECH_POLL).await,
            }
        }
        // The renderer does so too, but maybe not before the cut.
        self.blocks.sync_changed(station_id).await
    }

    /// Ends what is left on air of the program before the slot.
    async fn cut(&self, streamer: &StationStreamer, started: &[Uuid]) -> Result<(), AppError> {
        let mut attempt = 1;
        // The item may have ended by itself meanwhile, or a DJ connected.
        while self.is_outdated(&item_on_air(streamer).await?, started).await? {
            match streamer.skip_with_fade().await {
                Ok(_) => break,
                Err(error) if attempt == CUT_ATTEMPTS => {
                    return Err(AppError::from_pipeline(&error, "Cutting to a schedule slot failed".to_string()));
                }
                Err(error) => tracing::debug!(%error, attempt, "cutting to a schedule slot again"),
            }
            attempt += 1;
            tokio::time::sleep(CUT_PAUSE).await;
        }
        Ok(())
    }

    /// Whether listeners hear something from before the slot: an item that had
    /// started, or one that has been dropped from the queue but was already
    /// lined up in the pipeline.
    async fn is_outdated(&self, on_air: &OnAir, started: &[Uuid]) -> Result<bool, AppError> {
        let Some(item_id) = on_air.item.filter(|_| on_air.playback.is_some()) else {
            return Ok(false);
        };
        if started.contains(&item_id) {
            return Ok(true);
        }
        sqlx::query_scalar("SELECT NOT EXISTS (SELECT 1 FROM station_queue WHERE id = $1)")
            .bind(item_id)
            .fetch_one(&self.db)
            .await
            .db_error("failed to check the item on air")
    }
}

async fn item_on_air(streamer: &StationStreamer) -> Result<OnAir, AppError> {
    let status = streamer
        .status()
        .await
        .map_err(|error| AppError::from_pipeline(&error, "Stream status failed".to_string()))?;
    Ok(match status {
        StatusEvent::State {
            playing,
            queue_item_id,
            elapsed,
            duration,
            live: None,
            ..
        } => OnAir {
            item: queue_item_id,
            playback: playing.then(|| Playback {
                elapsed: TimeDelta::seconds(elapsed as i64),
                duration: TimeDelta::seconds(duration.into()),
            }),
        },
        _ => OnAir {
            item: None,
            playback: None,
        },
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use axum::routing::post;
    use axum::Router;
    use chrono::TimeZone;
    use tokio::sync::mpsc;

    use super::*;
    use crate::blocks::worker::WorkerContext;
    use crate::broadcast::engine::LiveSession;
    use crate::broadcast::mixer::LiveTransition;
    use crate::listeners::ListenersState;
    use crate::stations::handlers::stream::tests::recording_streamer;
    use crate::streamer::pipeline::{PipelineEvent, RollingChange};
    use crate::streamer::testsupport::{wait_for, Call, RecordingPipeline};
    use crate::tts::TtsService;

    /// Monday, 7 January 2030. The slot is not on while the test runs, so what
    /// the runtime queues by itself comes from AutoDJ.
    fn at(hour: u32, minute: u32, second: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2030, 1, 7, hour, minute, second).unwrap()
    }

    /// A station that plays the chart `c1`-`c9` with three songs ahead, `c1`
    /// being on air. The song `wish` was queued by hand.
    struct Station {
        id: Uuid,
        db: PgPool,
        watcher: Watcher,
        streamer: Arc<StationStreamer>,
        pipeline: Arc<RecordingPipeline>,
        events: mpsc::UnboundedSender<PipelineEvent>,
        /// While set, the TTS provider does not answer.
        mute: Arc<AtomicBool>,
        _tts_dir: tempfile::TempDir,
    }

    async fn playlist(db: &PgPool, mode: &str, titles: &[String]) -> Uuid {
        let id: Uuid =
            sqlx::query_scalar("INSERT INTO playlists (name, mode, created_by) VALUES ('List', $1, (SELECT id FROM users)) RETURNING id")
                .bind(mode)
                .fetch_one(db)
                .await
                .unwrap();
        sqlx::query(
            "WITH added AS (INSERT INTO songs (title, file_path) SELECT title, title FROM unnest($2::text[]) title RETURNING id, title)
             INSERT INTO playlist_songs (playlist_id, song_id, position)
             SELECT $1, id, array_position($2, title::text) FROM added",
        )
        .bind(id)
        .bind(titles)
        .execute(db)
        .await
        .unwrap();
        id
    }

    /// Serves ElevenLabs with one second of silence.
    async fn tts_provider(db: &PgPool, mute: Arc<AtomicBool>) -> String {
        sqlx::query("UPDATE tts_providers SET enabled = provider = 'elevenlabs', api_key = 'key', voice = 'anna'")
            .execute(db)
            .await
            .unwrap();
        let mut wav = b"RIFF\xa4\x3e\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        wav.extend_from_slice(&8_000u32.to_le_bytes());
        wav.extend_from_slice(&16_000u32.to_le_bytes());
        wav.extend_from_slice(b"\x02\0\x10\0data");
        wav.extend_from_slice(&16_000u32.to_le_bytes());
        wav.resize(44 + 16_000, 0);
        let speak = move || async move {
            if mute.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            wav
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().route("/v1/text-to-speech/{voice}", post(speak));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    }

    impl Station {
        /// With a slot of `news` songs from 12:00 to 13:00.
        async fn new(db: PgPool, start_mode: &str, news: usize) -> Self {
            sqlx::query("INSERT INTO users (username, password_hash) VALUES ('dj', 'hash')")
                .execute(&db)
                .await
                .unwrap();
            let id: Uuid = sqlx::query_scalar(
                "INSERT INTO stations (name, is_started, created_by) VALUES ('Radio', true, (SELECT id FROM users)) RETURNING id",
            )
            .fetch_one(&db)
            .await
            .unwrap();
            let chart = playlist(&db, "chart", &(1..=9).map(|n| format!("c{n}")).collect::<Vec<_>>()).await;
            let news = playlist(&db, "standard", &(1..=news).map(|n| format!("n{n}")).collect::<Vec<_>>()).await;
            sqlx::query(
                "INSERT INTO station_auto_fill (station_id, source_type, source_playlist_id, songs_ahead) VALUES ($1, 'playlist', $2, 3)",
            )
            .bind(id)
            .bind(chart)
            .execute(&db)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO station_schedule_events
                     (station_id, start_date, start_time, end_time, source_type, playlist_id, start_mode, auto_dj_songs_ahead)
                 VALUES ($1, '2030-01-07', '12:00', '13:00', 'playlist', $2, $3, 3)",
            )
            .bind(id)
            .bind(news)
            .bind(start_mode)
            .execute(&db)
            .await
            .unwrap();

            let pipeline = Arc::new(RecordingPipeline::new());
            let (streamer, events) = recording_streamer(&db, id, pipeline.clone()).await;
            let events = events.lock().unwrap()[0].clone();
            let streamers: StreamersMap = Default::default();
            streamers.lock().unwrap().insert(id, streamer.clone());
            let mute = Arc::new(AtomicBool::new(false));
            let url = tts_provider(&db, mute.clone()).await;
            let tts_dir = tempfile::tempdir().unwrap();
            let watcher = Watcher::new(Worker::new(WorkerContext {
                db: db.clone(),
                streamers,
                lifecycle: Arc::default(),
                listeners: ListenersState::new(),
                music_dir: "/tmp".into(),
                tts: TtsService::with_elevenlabs_url(tts_dir.path(), &url),
            }));
            streamer.play().await.unwrap();
            let station = Self {
                id,
                db,
                watcher,
                streamer,
                pipeline,
                events,
                mute,
                _tts_dir: tts_dir,
            };
            assert_eq!(station.on_air(), "c1");
            sqlx::query("INSERT INTO songs (title, file_path) VALUES ('wish', 'wish')")
                .execute(&station.db)
                .await
                .unwrap();
            sqlx::query("INSERT INTO station_queue (station_id, song_id, position) SELECT $1, id, 99 FROM songs WHERE title = 'wish'")
                .bind(id)
                .execute(&station.db)
                .await
                .unwrap();
            assert_eq!(station.queue().await, ["c1", "c2", "c3", "c4", "wish"]);
            station
        }

        async fn check(&self, now: DateTime<Local>) -> NaiveDateTime {
            self.watcher.look(self.id, &self.streamer, now, &mut None).await.unwrap()
        }

        fn on_air(&self) -> String {
            self.streamer.current_song_info().map(|song| song.title).unwrap_or_default()
        }

        /// Songs by title, jingles by name and announcements as `*`.
        async fn queue(&self) -> Vec<String> {
            let rows = self.rows().await;
            rows.into_iter().map(|(_, name)| name).collect()
        }

        async fn rows(&self) -> Vec<(Uuid, String)> {
            sqlx::query_as(
                "SELECT sq.id, COALESCE(s.title, j.name, '*') FROM station_queue sq
                 LEFT JOIN songs s ON s.id = sq.song_id
                 LEFT JOIN jingle_blocks b ON b.queue_item_id = sq.id
                 LEFT JOIN station_jingles j ON j.id = b.jingle_id
                 WHERE sq.station_id = $1 ORDER BY sq.position",
            )
            .bind(self.id)
            .fetch_all(&self.db)
            .await
            .unwrap()
        }

        /// Like `on_air`, but by the names of `queue`.
        async fn item(&self) -> String {
            let on_air = item_on_air(&self.streamer).await.unwrap().item;
            let rows = self.rows().await;
            rows.into_iter().find(|(id, _)| Some(*id) == on_air).unwrap().1
        }

        /// A rule with one jingle named `name`, for all songs of the slot's
        /// playlist if it is about one. `fired_at` as after its last block.
        async fn jingle(&self, name: &str, trigger: &str, placement: &str, fired_at: Option<DateTime<Local>>) -> Uuid {
            sqlx::query_scalar(
                "WITH added AS (INSERT INTO station_jingle_sets (station_id, name) VALUES ($1, $2) RETURNING id),
                      clip AS (INSERT INTO station_jingles (set_id, name, file_path, duration_ms) SELECT id, $2, $2, 4000 FROM added)
                 INSERT INTO station_jingle_rules (station_id, set_id, trigger, placement, playlist_id, times, last_fired_at)
                 SELECT $1, id, $3, $4, CASE WHEN $3 LIKE 'playlist%' THEN (SELECT playlist_id FROM station_schedule_events) END,
                        CASE WHEN $3 = 'schedule' THEN ARRAY[$5::timestamp::time] ELSE '{}' END, $6 FROM added RETURNING id",
            )
            .bind(self.id)
            .bind(name)
            .bind(trigger)
            .bind(placement)
            .bind(fired_at.map(|at| at.naive_local()))
            .bind(fired_at)
            .fetch_one(&self.db)
            .await
            .unwrap()
        }

        /// The rule already put its jingle behind the song on air.
        async fn jingle_behind(&self, name: &str, trigger: &str, fired_at: Option<DateTime<Local>>) -> Uuid {
            let rule = self.jingle(name, trigger, "after", fired_at).await;
            sqlx::query(
                "UPDATE station_queue SET position = position + 1, rule_ids = rule_ids || $2 WHERE station_id = $1 AND position > 0",
            )
            .bind(self.id)
            .bind(rule)
            .execute(&self.db)
            .await
            .unwrap();
            sqlx::query(
                "WITH song AS (UPDATE station_queue SET rule_ids = rule_ids || $2 WHERE station_id = $1 AND position = 0 RETURNING id),
                      row AS (INSERT INTO station_queue (station_id, position) VALUES ($1, 1) RETURNING id)
                 INSERT INTO jingle_blocks (queue_item_id, jingle_id, rule_id, anchor_item_id, placement)
                 SELECT row.id, (SELECT id FROM station_jingles WHERE name = $3), $2, song.id, 'after' FROM song, row",
            )
            .bind(self.id)
            .bind(rule)
            .bind(name)
            .execute(&self.db)
            .await
            .unwrap();
            rule
        }

        /// Announces the first song of the slot by its title.
        async fn announce(&self) {
            sqlx::query(
                "WITH template AS (INSERT INTO tts_templates (name, kind, content) VALUES ('t', 'handlebars', 'Now {{next.title}}') RETURNING id)
                 INSERT INTO station_tts_rules (station_id, template_id, trigger, placement, playlist_id)
                 SELECT $1, id, 'playlist_start', 'before', (SELECT playlist_id FROM station_schedule_events) FROM template",
            )
            .bind(self.id)
            .execute(&self.db)
            .await
            .unwrap();
        }

        /// The slot shuffles its playlist, so that rotations mix into it.
        async fn shuffle(&self) {
            sqlx::query("UPDATE station_schedule_events SET auto_dj_mode = 'shuffle'")
                .execute(&self.db)
                .await
                .unwrap();
        }

        /// A song `r1` that is due before every other one.
        async fn due_rotation(&self) {
            let songs = playlist(&self.db, "standard", &["r1".into()]).await;
            sqlx::query(
                "INSERT INTO station_rotations (station_id, playlist_id, position, pace, every, mode, songs_counter)
                 VALUES ($1, $2, 0, 'songs', 1, 'sequential', 1)",
            )
            .bind(self.id)
            .bind(songs)
            .execute(&self.db)
            .await
            .unwrap();
        }

        /// The song the pipeline was told to play after the one on air.
        fn staged(&self) -> String {
            match self.pipeline.rolls().pop().map(|plan| plan.change) {
                Some(RollingChange::ReplaceNext {
                    replacement: Some(next), ..
                }) => next.track.path.file_name().unwrap().to_string_lossy().into_owned(),
                other => panic!("no song is staged: {other:?}"),
            }
        }
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn an_exact_slot_replaces_the_song_on_air_once(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        let noon = at(12, 0, 0);
        assert_eq!(station.check(at(11, 59, 57)).await, noon.naive_local());
        assert_eq!(station.on_air(), "c1");

        station.check(noon).await;
        assert_eq!(station.on_air(), "n1");
        // The wish waits for one song only. Behind the slot the chart goes on
        // where it was: c2 to c4 were never on air.
        assert_eq!(station.queue().await, ["c1", "n1", "wish", "n2", "c2"]);

        // Neither the next look nor a restart cuts again.
        let replaced = station.pipeline.count(Call::Replace);
        station.streamer.skip().await.unwrap();
        assert_eq!(station.on_air(), "wish");
        station.check(at(12, 0, 30)).await;
        assert_eq!(station.on_air(), "wish");
        assert_eq!(station.pipeline.count(Call::Replace), replaced + 1);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_next_slot_waits_for_the_song_on_air(db: PgPool) {
        let station = Station::new(db, "next", 5).await;
        station.check(at(12, 0, 0)).await;
        assert_eq!(station.on_air(), "c1");
        assert_eq!(station.pipeline.count(Call::Replace), 1, "only the start of the station");
        assert_eq!(station.queue().await, ["c1", "n1", "wish", "n2"]);
        wait_for("the slot to be staged", || station.pipeline.count(Call::Roll) > 0).await;
        assert_eq!(station.staged(), "n1");

        let plan = station.pipeline.rolls().pop().unwrap();
        let RollingChange::ReplaceNext {
            replacement: Some(next), ..
        } = plan.change
        else {
            panic!("checked above");
        };
        station
            .events
            .send(PipelineEvent::Handover {
                generation: plan.generation,
                current: next.track.key,
            })
            .unwrap();
        wait_for("the slot to begin", || station.on_air() == "n1").await;
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_paused_station_stays_paused_with_the_slot_next(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        station.streamer.pause().await.unwrap();
        station.check(at(12, 0, 0)).await;
        assert_eq!(station.on_air(), "c1");
        assert_eq!(station.pipeline.count(Call::Replace), 1);
        assert_eq!(station.queue().await, ["c1", "n1", "wish", "n2"]);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_slot_that_begins_during_a_live_show_plays_after_it(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        let input = station
            .streamer
            .connect_live(LiveSession {
                broadcast_id: Uuid::new_v4(),
                streamer_id: Uuid::new_v4(),
                streamer_name: "Ana".into(),
                transition: LiveTransition {
                    buffer: Duration::from_millis(20),
                    before: None,
                    after: None,
                },
            })
            .await
            .unwrap();
        input.push(&[0; 200 * crate::broadcast::BLOCK_SAMPLES]);
        wait_for("the DJ to be heard", || station.streamer.live_status().is_some()).await;
        wait_for("the song on air to end", || station.on_air() == "c2").await;

        station.check(at(12, 0, 0)).await;
        assert!(station.streamer.live_status().is_some());
        assert_eq!(station.pipeline.count(Call::Replace), 1);
        assert_eq!(station.on_air(), "n1", "the first song after the show");

        drop(input);
        wait_for("the slot to begin", || station.pipeline.count(Call::Replace) == 2).await;
        assert_eq!(station.on_air(), "n1");
        let queue = station.queue().await;
        assert_eq!(queue[..3], ["c1", "n1", "wish"], "{queue:?}");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn late_and_empty_slots_leave_the_song_alone(db: PgPool) {
        let station = Station::new(db, "exact", 0).await;
        let before = station.queue().await;
        // Nothing to cut to.
        station.check(at(12, 0, 0)).await;
        assert_eq!((station.on_air().as_str(), station.queue().await), ("c1", before.clone()));

        // The slot has songs, but began before this backend did.
        sqlx::query("DELETE FROM station_slot_starts").execute(&station.db).await.unwrap();
        sqlx::query(
            "INSERT INTO playlist_songs (playlist_id, song_id)
             SELECT playlist_id, (SELECT id FROM songs WHERE title = 'c9') FROM station_schedule_events",
        )
        .execute(&station.db)
        .await
        .unwrap();
        station.check(at(12, 3, 1)).await;
        assert_eq!((station.on_air().as_str(), station.queue().await), ("c1", before));
        station.check(at(12, 2, 59)).await;
        assert_eq!(station.on_air(), "c9");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_cut_keeps_what_the_clock_announces(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        // Placed for the natural end of the song, some minutes after noon.
        let later = station.jingle_behind("later", "schedule", Some(at(12, 2, 0))).await;
        station.jingle_behind("about", "song", None).await;
        station.jingle_behind("noon", "schedule", Some(at(12, 0, 0))).await;
        station.jingle_behind("hourly", "interval", Some(at(12, 3, 0))).await;
        assert_eq!(station.queue().await[..5], ["c1", "hourly", "noon", "about", "later"]);

        station.check(at(12, 0, 0)).await;
        assert_eq!(station.item().await, "noon");
        let queue = station.queue().await;
        // "about" speaks of the new songs only.
        assert_eq!(queue, ["c1", "noon", "hourly", "n1", "about", "wish", "n2", "about"]);
        let due_again: bool = sqlx::query_scalar("SELECT last_fired_at = $2 FROM station_jingle_rules WHERE id = $1")
            .bind(later)
            .bind(at(12, 0, 0))
            .fetch_one(&station.db)
            .await
            .unwrap();
        assert!(due_again, "two past twelve is still to come");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_slot_lets_a_running_time_signal_finish(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        station.jingle_behind("noon", "schedule", Some(at(12, 0, 0))).await;
        station.watcher.blocks.sync_changed(station.id).await.unwrap();
        station.streamer.skip().await.unwrap();
        assert_eq!(station.item().await, "noon");

        station.check(at(12, 0, 0)).await;
        assert_eq!(station.item().await, "noon");
        assert_eq!(station.queue().await[..4], ["c1", "noon", "n1", "wish"]);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_slot_begins_with_its_opener(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        station.jingle("opener", "playlist_start", "before", None).await;
        station.jingle("bye", "song", "after", None).await;
        station.check(at(12, 0, 0)).await;
        assert_eq!(station.item().await, "opener");
        let queue = station.queue().await;
        assert_eq!(queue[..5], ["c1", "opener", "n1", "bye", "wish"], "{queue:?}");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn announcements_are_rendered_before_the_slot(db: PgPool) {
        let station = Station::new(db, "exact", 9).await;
        // The rehearsal has to guess the same first song.
        station.shuffle().await;
        station.announce().await;
        let before = station.queue().await;
        station.check(at(11, 59, 30)).await;
        assert_eq!((station.on_air().as_str(), station.queue().await), ("c1", before));
        for _ in 0..100 {
            let rendered: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM tts_clips)")
                .fetch_one(&station.db)
                .await
                .unwrap();
            if rendered {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        station.mute.store(true, Ordering::SeqCst);
        station.check(at(12, 0, 0)).await;
        assert_eq!(station.item().await, "*");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_slot_does_not_wait_long_for_its_announcement(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        station.announce().await;
        station.mute.store(true, Ordering::SeqCst);
        let begun = Instant::now();
        station.check(at(12, 0, 0)).await;
        assert!(begun.elapsed() >= SPEECH_WAIT);
        assert_eq!(station.item().await, "n1");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_failed_cut_is_repeated(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        station.pipeline.fail_once(Call::Replace);
        station.check(at(12, 0, 0)).await;
        assert_eq!(station.on_air(), "n1");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_rotation_does_not_begin_a_slot(db: PgPool) {
        let station = Station::new(db, "exact", 0).await;
        station.shuffle().await;
        station.due_rotation().await;
        let before = station.queue().await;
        station.check(at(12, 0, 0)).await;
        assert_eq!((station.on_air().as_str(), station.queue().await), ("c1", before));

        sqlx::query("DELETE FROM station_slot_starts").execute(&station.db).await.unwrap();
        sqlx::query(
            "INSERT INTO playlist_songs (playlist_id, song_id)
             SELECT playlist_id, (SELECT id FROM songs WHERE title = 'c9') FROM station_schedule_events",
        )
        .execute(&station.db)
        .await
        .unwrap();
        station.check(at(12, 0, 0)).await;
        assert_eq!(station.on_air(), "c9");
        assert_eq!(station.queue().await[..4], ["c1", "c9", "wish", "r1"]);
    }
}
