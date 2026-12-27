//! Breaks from the plan to the proof of play, with the block worker and a
//! clock of their own.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Local, TimeDelta, TimeZone};
use sqlx::PgPool;
use uuid::Uuid;

use super::plays::{self, AdLog};
use super::repository;
use crate::blocks::plan::Playback;
use crate::blocks::worker::{Worker, WorkerContext};
use crate::listeners::ListenersState;
use crate::stations::queue_repo::{begin_queue_change, find_queue_items, settle_queue};
use crate::stations::repository::find_station_song_info;
use crate::stats::history::PlayHistory;
use crate::streamer::SongInfo;
use crate::tts::TtsService;

/// Seconds after noon.
fn noon(seconds: i64) -> DateTime<Local> {
    Local.with_ymd_and_hms(2026, 12, 26, 12, 0, 0).unwrap() + TimeDelta::seconds(seconds)
}

struct Station {
    id: Uuid,
    db: PgPool,
    campaign: Uuid,
    log: AdLog,
}

impl Station {
    /// Songs of three minutes, the first one on air, a campaign with one play a
    /// day of its only spot `Ad`, and a break every ten minutes.
    async fn new(db: PgPool) -> Self {
        let id: Uuid = sqlx::query_scalar(
            "WITH u AS (INSERT INTO users (username, password_hash) VALUES ('ads', 'x') RETURNING id)
             INSERT INTO stations (name, is_started, created_by) SELECT 'Ads', true, id FROM u RETURNING id",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        sqlx::query(
            "WITH song AS (INSERT INTO songs (title, duration, file_path)
                           SELECT title, 180, title FROM unnest(ARRAY['a', 'b', 'c', 'd']) title RETURNING id, title)
             INSERT INTO station_queue (station_id, song_id, position) SELECT $1, id, ASCII(title) - 97 FROM song",
        )
        .bind(id)
        .execute(&db)
        .await
        .unwrap();
        let campaign: Uuid = sqlx::query_scalar(
            "INSERT INTO station_campaigns (station_id, name, advertiser, starts_on, ends_on, plays_per_day, created_at)
             VALUES ($1, 'Spring', 'Acme', '2026-01-01', '2027-01-01', 1, '2026-01-01') RETURNING id",
        )
        .bind(id)
        .fetch_one(&db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO station_ad_breaks (station_id, every_minutes, max_seconds, last_fired_at) VALUES ($1, 10, 60, '2026-01-01')",
        )
        .bind(id)
        .execute(&db)
        .await
        .unwrap();
        let station = Self {
            id,
            log: AdLog::new(db.clone(), id),
            db,
            campaign,
        };
        station.jingle("Ad", 30_000, Some(campaign)).await;
        station.advance("a").await;
        station
    }

    /// A set with one jingle of the same name.
    async fn jingle(&self, name: &str, duration_ms: i32, campaign: Option<Uuid>) -> Uuid {
        sqlx::query_scalar(
            "WITH jingles AS (INSERT INTO station_jingle_sets (station_id, name, campaign_id) VALUES ($1, $2, $4) RETURNING id)
             INSERT INTO station_jingles (set_id, name, file_path, duration_ms) SELECT id, $2, $2, $3 FROM jingles RETURNING set_id",
        )
        .bind(self.id)
        .bind(name)
        .bind(duration_ms)
        .bind(campaign)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }

    /// The rows that have not been played, the one on air first.
    async fn rows(&self) -> Vec<(Uuid, String)> {
        sqlx::query_as(
            "SELECT sq.id, COALESCE(s.title, j.name) FROM station_queue sq JOIN stations st ON st.id = sq.station_id
             LEFT JOIN songs s ON s.id = sq.song_id LEFT JOIN jingle_blocks b ON b.queue_item_id = sq.id
             LEFT JOIN station_jingles j ON j.id = b.jingle_id
             WHERE sq.station_id = $1 AND sq.id <> ALL(st.consumed_queue_item_ids) ORDER BY sq.position",
        )
        .bind(self.id)
        .fetch_all(&self.db)
        .await
        .unwrap()
    }

    async fn layout(&self) -> String {
        let names: Vec<String> = self.rows().await.into_iter().map(|(_, name)| name).collect();
        names.join(" ")
    }

    async fn find(&self, name: &str) -> Uuid {
        let rows = self.rows().await;
        rows.into_iter().find(|(_, row)| row == name).expect("the row is in the queue").0
    }

    /// Puts the first row of this name on air. The ones before it are played.
    async fn advance(&self, name: &str) {
        let rows = self.rows().await;
        let index = rows.iter().position(|(_, row)| row == name).expect("the row is in the queue");
        let passed: Vec<Uuid> = rows[..index].iter().map(|(id, _)| *id).collect();
        sqlx::query(
            "UPDATE stations SET current_queue_item_id = $2, current_queue_cursor_format = 1,
                                 consumed_queue_item_ids = consumed_queue_item_ids || $3 WHERE id = $1",
        )
        .bind(self.id)
        .bind(rows[index].0)
        .bind(&passed)
        .execute(&self.db)
        .await
        .unwrap();
    }

    async fn info(&self, name: &str) -> SongInfo {
        let item = self.find(name).await;
        let songs = find_station_song_info(&self.db, self.id, "/music").await.unwrap();
        songs.into_iter().find(|song| song.queue_item_id == item).unwrap()
    }

    /// One look of a worker that remembers nothing, when the row on air has
    /// just begun. Without `plays` a DJ is on air.
    async fn plan(&self, now: DateTime<Local>, plays: bool) {
        self.plan_after(now, plays.then_some(0), false).await;
    }

    /// The same when the row on air began `elapsed` seconds ago. With `cuts` a
    /// schedule slot ends it now.
    async fn plan_after(&self, now: DateTime<Local>, elapsed: Option<i64>, cuts: bool) {
        let folder = tempfile::tempdir().unwrap();
        let worker = Worker::new(WorkerContext {
            db: self.db.clone(),
            streamers: Arc::new(Mutex::new(HashMap::new())),
            lifecycle: Arc::default(),
            listeners: ListenersState::new(),
            music_dir: "/tmp".into(),
            tts: TtsService::new(folder.path()),
        });
        let playback = elapsed.map(|elapsed| Playback {
            elapsed: TimeDelta::seconds(elapsed),
            duration: TimeDelta::seconds(180),
        });
        let mut tx = begin_queue_change(&self.db, self.id).await.unwrap();
        worker.plan_slot(&mut tx, self.id, None, playback, cuts, now).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// The spot is on air for this long and is followed by `next`.
    async fn hear(&mut self, from: DateTime<Local>, seconds: i64, next: &str) {
        let (spot, song) = (self.info("Ad").await, self.info(next).await);
        self.advance("Ad").await;
        self.log.begin(&spot, 0, from.to_utc()).await;
        self.advance(next).await;
        self.log.begin(&song, 0, (from + TimeDelta::seconds(seconds)).to_utc()).await;
    }

    async fn completed(&self) -> Vec<bool> {
        sqlx::query_scalar("SELECT completed FROM ad_plays ORDER BY id")
            .fetch_all(&self.db)
            .await
            .unwrap()
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn a_skipped_spot_is_not_counted_and_is_made_up(db: PgPool) {
    let mut station = Station::new(db).await;
    station.plan(noon(0), true).await;
    assert_eq!(station.layout().await, "a Ad b c d");
    station.hear(noon(180), 5, "b").await;
    assert_eq!(station.completed().await, [false]);

    station.plan(noon(780), true).await;
    assert_eq!(station.layout().await, "b Ad c d");
    station.hear(noon(960), 30, "c").await;
    assert_eq!(station.completed().await, [false, true]);

    // The one play of the day was heard.
    station.plan(noon(1_800), true).await;
    assert_eq!(station.layout().await, "c d");
}

#[sqlx::test(migrations = "./migrations")]
async fn the_queue_and_the_history_mark_spots(db: PgPool) {
    let station = Station::new(db).await;
    station.plan(noon(0), true).await;
    let queue = find_queue_items(&station.db, station.id, None).await.unwrap();
    let spot = queue[1].jingle.as_ref().expect("the spot follows the song");
    assert!(spot.ad_break);
    assert_eq!(spot.campaign.as_ref().map(|campaign| campaign.advertiser.as_str()), Some("Acme"));

    let history = PlayHistory::new(station.db.clone(), station.id);
    history.begin_item(&station.info("Ad").await).await;
    history.begin_item(&station.info("b").await).await;
    let entries: Vec<(String, String, String)> = sqlx::query_as("SELECT kind, title, artist FROM play_history ORDER BY id")
        .fetch_all(&station.db)
        .await
        .unwrap();
    assert_eq!(entries[0], ("ad".into(), "Ad".into(), "Acme".into()));
    assert_eq!(entries[1].0, "song");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_spot_that_left_the_queue_goes_into_the_next_break(db: PgPool) {
    let station = Station::new(db).await;
    station.plan(noon(0), true).await;
    sqlx::query("DELETE FROM station_queue WHERE id = $1")
        .bind(station.find("Ad").await)
        .execute(&station.db)
        .await
        .unwrap();
    station.advance("b").await;
    // Not before the next break.
    station.plan(noon(180), true).await;
    assert_eq!(station.layout().await, "b c d");
    station.plan(noon(700), true).await;
    assert_eq!(station.layout().await, "b Ad c d");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_break_due_while_a_song_waits_for_a_voice_follows_that_song(db: PgPool) {
    let station = Station::new(db).await;
    // `a` ended three seconds ago, and only the voice is heard.
    station.plan_after(noon(183), Some(183), false).await;
    assert_eq!(station.layout().await, "a b Ad c d");
    station.advance("b").await;
    station.plan(noon(200), true).await;
    assert_eq!(station.layout().await, "b Ad c d");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_break_due_when_a_song_is_cut_follows_at_once(db: PgPool) {
    let station = Station::new(db).await;
    station.plan_after(noon(60), Some(60), true).await;
    assert_eq!(station.layout().await, "a Ad b c d");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_break_that_waited_for_a_show_is_planned_again(db: PgPool) {
    let station = Station::new(db).await;
    station.plan(noon(0), true).await;
    let missed = station.find("Ad").await;
    station.plan(noon(600), false).await;
    assert_eq!(station.find("Ad").await, missed, "the show may be short");
    station.plan(noon(3_600), false).await;
    assert_eq!(station.layout().await, "a b c d", "nothing is planned during a show");
    station.plan(noon(3_700), true).await;
    assert_eq!(station.layout().await, "a Ad b c d");
}

/// Every plan here comes from a new worker, as after a restart.
#[sqlx::test(migrations = "./migrations")]
async fn a_restart_neither_forgets_nor_doubles_a_spot(db: PgPool) {
    let mut station = Station::new(db).await;
    station.plan(noon(0), true).await;
    let spot = station.find("Ad").await;
    for seconds in [0, 100, 800] {
        station.plan(noon(seconds), true).await;
        assert_eq!(station.layout().await, "a Ad b c d");
        assert_eq!(station.find("Ad").await, spot);
    }

    // The process dies during the spot and plays it again.
    let info = station.info("Ad").await;
    station.advance("Ad").await;
    station.log.begin(&info, 0, noon(810).to_utc()).await;
    plays::close_abandoned(&station.db).await.unwrap();
    plays::skip_heard_spot(&station.db, station.id).await.unwrap();
    station.log = AdLog::new(station.db.clone(), station.id);
    station.plan(noon(820), true).await;
    assert_eq!(station.layout().await, "Ad b c d");
    station.hear(noon(820), 30, "b").await;
    assert_eq!(station.completed().await, [false, true]);
    station.plan(noon(2_400), true).await;
    assert_eq!(station.layout().await, "b c d");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_stored_break_stays_together_and_leaves_as_a_whole(db: PgPool) {
    let station = Station::new(db).await;
    let opening = station.jingle("Open", 4_000, None).await;
    let closing = station.jingle("Close", 4_000, None).await;
    sqlx::query("UPDATE station_ad_breaks SET opening_set_id = $1, closing_set_id = $2")
        .bind(opening)
        .bind(closing)
        .execute(&station.db)
        .await
        .unwrap();
    station.plan(noon(0), true).await;
    assert_eq!(station.layout().await, "a Open Ad Close b c d");

    // `d` is dragged between the opening and the spot.
    let mut tx = begin_queue_change(&station.db, station.id).await.unwrap();
    sqlx::query("UPDATE station_queue SET position = CASE WHEN id = $2 THEN 3 ELSE position * 2 END WHERE station_id = $1")
        .bind(station.id)
        .bind(station.find("d").await)
        .execute(&mut *tx)
        .await
        .unwrap();
    settle_queue(&mut tx, station.id).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(station.layout().await, "a Open Ad Close d b c");

    let mut tx = begin_queue_change(&station.db, station.id).await.unwrap();
    sqlx::query("UPDATE station_campaigns SET enabled = false")
        .execute(&mut *tx)
        .await
        .unwrap();
    repository::drop_waiting_spots(&mut tx, station.campaign, None).await.unwrap();
    tx.commit().await.unwrap();
    station.plan(noon(60), true).await;
    assert_eq!(station.layout().await, "a d b c");

    // Nor do the jingles play when a break has nothing between them.
    station.plan(noon(900), true).await;
    assert_eq!(station.layout().await, "a d b c");
}
