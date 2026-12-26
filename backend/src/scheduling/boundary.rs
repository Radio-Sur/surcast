//! Starts schedule slots on time: slots with `start_mode` 'next' or 'exact' do
//! not wait for what is already queued.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Local, NaiveDateTime, TimeDelta};
use sqlx::{Acquire, PgPool};
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;
use uuid::Uuid;

use crate::api::StreamersMap;
use crate::errors::{AppError, DbResult};
use crate::scheduling::models::StartMode;
use crate::scheduling::service::auto_fill::lock_station_queue;
use crate::scheduling::service::{spawn_pending_analyses, take_over_queue, ActiveSlot, Slots};
use crate::stations::handlers::stream::{sync_streamer_songs, StationLifecycleLocks};
use crate::streamer::{StationStreamer, StatusEvent};

/// How soon a changed schedule is noticed.
const RECHECK: TimeDelta = TimeDelta::seconds(5);

/// A slot whose start was missed by more than this begins like any other. It
/// covers a restart of the backend.
const GRACE: TimeDelta = TimeDelta::minutes(3);

/// Long enough that an occurrence cannot be active any more.
const KEEP_STARTS: &str = "7 days";

struct Watcher {
    db: PgPool,
    streamers: StreamersMap,
    lifecycle: Arc<StationLifecycleLocks>,
    music_dir: String,
}

/// Watches the schedules of running stations for the lifetime of the process.
pub fn spawn(db: PgPool, streamers: StreamersMap, lifecycle: Arc<StationLifecycleLocks>, music_dir: String) {
    let watcher = Arc::new(Watcher {
        db,
        streamers,
        lifecycle,
        music_dir,
    });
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
        while let Some(streamer) = self.streamer(station_id) {
            let now = Local::now();
            let wake_at = self.check(station_id, &streamer, now).await.unwrap_or_else(|error| {
                tracing::warn!(%station_id, %error, "a schedule slot could not take over");
                now.naive_local() + RECHECK
            });
            drop(streamer);
            // The clock may have been changed meanwhile.
            let pause = (wake_at - Local::now().naive_local()).clamp(TimeDelta::milliseconds(1), RECHECK);
            tokio::time::sleep(pause.to_std().unwrap_or_default()).await;
        }
    }

    /// Starts the slot that is due. Returns when to look again.
    async fn check(&self, station_id: Uuid, streamer: &StationStreamer, now: DateTime<Local>) -> Result<NaiveDateTime, AppError> {
        let slots = {
            let mut connection = self.db.acquire().await.db_error("failed to check the schedule")?;
            Slots::load(&mut connection, station_id).await?
        };
        let clock = now.naive_local();
        if let Some(slot) = slots.active(clock).filter(|slot| is_due(slot, clock)) {
            self.start(station_id, streamer, &slot, now).await?;
        }
        let recheck = clock + RECHECK;
        Ok(slots.next_takeover(clock, recheck).unwrap_or(recheck))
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

        let (on_air, playing) = item_on_air(streamer).await?;
        let cuts = playing && slot.program.start_mode == StartMode::Exact;
        let Some(item_ids) = self.prepare(station_id, slot, on_air, cuts, now).await? else {
            return Ok(());
        };
        sync_streamer_songs(&self.db, &self.streamers, &self.lifecycle, &self.music_dir, station_id, true).await?;
        if !cuts {
            return Ok(());
        }
        // The item may have ended by itself meanwhile, or a DJ connected.
        let (on_air, playing) = item_on_air(streamer).await?;
        if playing && on_air.is_some_and(|item_id| !item_ids.contains(&item_id)) {
            streamer
                .skip()
                .await
                .map_err(|error| AppError::from_pipeline(&error, "Cutting to a schedule slot failed".to_string()))?;
        }
        Ok(())
    }

    /// Records the start and gives the slot the queue, in one transaction.
    /// `None` when there is nothing left to do for this occurrence.
    async fn prepare(
        &self,
        station_id: Uuid,
        slot: &ActiveSlot,
        on_air: Option<Uuid>,
        cuts: bool,
        now: DateTime<Local>,
    ) -> Result<Option<Vec<Uuid>>, AppError> {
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
            .bind(on_air)
            .bind(&slot.run_key)
            .fetch_one(&mut *transaction)
            .await
            .db_error("failed to check the item on air")?;
        if on_already {
            transaction.commit().await.db_error("failed to commit slot start")?;
            return Ok(None);
        }

        let mut fill = transaction.begin().await.db_error("failed to begin slot fill")?;
        if let Some(on_air) = on_air.filter(|_| cuts) {
            // Announcements about a song that is cut short would only delay
            // the slot.
            sqlx::query(
                "DELETE FROM station_queue sq USING stations st
                 WHERE st.id = sq.station_id AND sq.station_id = $1 AND sq.id <> ALL(st.consumed_queue_item_ids)
                   AND sq.id IN (SELECT queue_item_id FROM tts_blocks WHERE anchor_item_id = $2
                                 UNION ALL SELECT queue_item_id FROM jingle_blocks WHERE anchor_item_id = $2)",
            )
            .bind(station_id)
            .bind(on_air)
            .execute(&mut *fill)
            .await
            .db_error("failed to drop announcements of the cut song")?;
        }
        let takeover = take_over_queue(&mut fill, station_id, slot, on_air, now).await?;
        match &takeover {
            Some(_) => fill.commit().await.db_error("failed to commit slot fill")?,
            None => {
                tracing::warn!(%station_id, run_key = %slot.run_key, "a schedule slot has nothing to play; the queue stays");
                fill.rollback().await.db_error("failed to undo slot fill")?;
            }
        }
        transaction.commit().await.db_error("failed to commit slot start")?;
        Ok(takeover.map(|takeover| {
            spawn_pending_analyses(&self.db, station_id, &self.music_dir, &takeover.song_ids);
            takeover.item_ids
        }))
    }
}

/// The queue item that plays or is paused, and whether listeners hear it.
/// There is none while a DJ is on air: the next one has not started.
async fn item_on_air(streamer: &StationStreamer) -> Result<(Option<Uuid>, bool), AppError> {
    let status = streamer
        .status()
        .await
        .map_err(|error| AppError::from_pipeline(&error, "Stream status failed".to_string()))?;
    match status {
        StatusEvent::State {
            playing,
            queue_item_id,
            live: None,
            ..
        } => Ok((queue_item_id, playing)),
        _ => Ok((None, false)),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use chrono::TimeZone;
    use tokio::sync::mpsc;

    use super::*;
    use crate::broadcast::engine::LiveSession;
    use crate::broadcast::mixer::LiveTransition;
    use crate::stations::handlers::stream::tests::recording_streamer;
    use crate::streamer::pipeline::{PipelineEvent, RollingChange};
    use crate::streamer::testsupport::{wait_for, Call, RecordingPipeline};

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
            let watcher = Watcher {
                db: db.clone(),
                streamers,
                lifecycle: Arc::default(),
                music_dir: "/tmp".into(),
            };
            streamer.play().await.unwrap();
            let station = Self {
                id,
                db,
                watcher,
                streamer,
                pipeline,
                events,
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
            self.watcher.check(self.id, &self.streamer, now).await.unwrap()
        }

        fn on_air(&self) -> String {
            self.streamer.current_song_info().map(|song| song.title).unwrap_or_default()
        }

        async fn queue(&self) -> Vec<String> {
            sqlx::query_scalar(
                "SELECT s.title FROM station_queue sq JOIN songs s ON s.id = sq.song_id WHERE sq.station_id = $1 ORDER BY sq.position",
            )
            .bind(self.id)
            .fetch_all(&self.db)
            .await
            .unwrap()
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
}
