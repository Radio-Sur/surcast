//! Proof of play: what was really heard of every spot.

use chrono::{DateTime, TimeDelta, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::errors::{AppError, DbResult};
use crate::stations::models::QueueItemKind;
use crate::stats::history::LISTENERS_NOW;
use crate::streamer::SongInfo;

/// The share of a spot that has to be heard for a play to count.
const COUNTS_FROM: f64 = 0.9;

/// Ends the plays a crash left open. Nobody knows whether the spot was heard to
/// its end, so they do not count, and it is played again. Must run before the
/// first listener sample of this run.
pub async fn close_abandoned(db: &PgPool) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE ad_plays p SET ended_at = p.started_at + heard.seconds * INTERVAL '1 second', seconds_heard = heard.seconds
         FROM (SELECT o.id, LEAST(COALESCE(EXTRACT(EPOCH FROM sample.recorded_at - o.started_at)::float8, 0),
                                  o.duration_ms / 1000.0::float8) AS seconds
               FROM ad_plays o
               LEFT JOIN LATERAL (SELECT MAX(recorded_at) AS recorded_at FROM listener_stats
                                  WHERE station_id = o.station_id AND recorded_at >= o.started_at) sample ON true
               WHERE o.ended_at IS NULL) heard
         WHERE p.id = heard.id",
    )
    .execute(db)
    .await
    .db_error("failed to close abandoned plays")?;
    Ok(())
}

/// Moves the queue of a station that starts past a spot that was heard already:
/// the item on air when a station stops is otherwise played again.
pub(crate) async fn skip_heard_spot(db: &PgPool, station_id: Uuid) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE stations SET consumed_queue_item_ids = array_append(consumed_queue_item_ids, current_queue_item_id),
                             current_queue_item_id = NULL
         WHERE id = $1 AND EXISTS (SELECT 1 FROM ad_plays WHERE queue_item_id = current_queue_item_id AND completed)",
    )
    .bind(station_id)
    .execute(db)
    .await
    .db_error("failed to pass over a spot")?;
    Ok(())
}

/// The seconds of an item before the next one begins.
fn own_seconds(item: &SongInfo) -> f64 {
    let until = if item.cross_start_next > item.cue_in {
        item.cross_start_next
    } else {
        item.cue_out
    };
    (until - item.cue_in).max(0.0)
}

fn counts(heard: f64, own_seconds: f64) -> bool {
    heard > 0.0 && heard >= COUNTS_FROM * own_seconds
}

/// How far the position in a spot may be behind what was heard of it, because
/// positions are whole seconds and the log is a little late.
const POSITION_SLACK_SECONDS: f64 = 2.0;

/// The spot on air.
struct OnAir {
    play: i64,
    queue_item_id: Uuid,
    /// See [`own_seconds`].
    own_seconds: f64,
    /// Before it last fell silent.
    heard: TimeDelta,
    /// `None` while it is silent.
    since: Option<DateTime<Utc>>,
    /// The user paused the station.
    paused: bool,
}

impl OnAir {
    fn heard_seconds(&self) -> f64 {
        self.heard.num_milliseconds() as f64 / 1000.0
    }

    /// Whether a spot that is heard again goes on where it was paused. After a
    /// failure, which can also happen during a pause, it starts over.
    fn goes_on(&self, elapsed: u64) -> bool {
        self.paused && elapsed as f64 + POSITION_SLACK_SECONDS >= self.heard_seconds()
    }
}

/// How a play ended.
struct Ended {
    play: i64,
    at: DateTime<Utc>,
    seconds: f64,
    completed: bool,
}

/// Writes the plays of one station. Failures are logged and never affect
/// playback.
pub(crate) struct AdLog {
    db: PgPool,
    station_id: Uuid,
    on_air: Option<OnAir>,
    /// Waits for a database that does not answer, oldest first.
    unstored: Vec<Ended>,
}

impl AdLog {
    pub fn new(db: PgPool, station_id: Uuid) -> Self {
        Self {
            db,
            station_id,
            on_air: None,
            unstored: Vec::new(),
        }
    }

    /// An item of the queue is heard, `elapsed` seconds after its beginning.
    pub async fn begin(&mut self, item: &SongInfo, elapsed: u64, now: DateTime<Utc>) {
        if let Some(on_air) = self.on_air.as_mut().filter(|on_air| on_air.queue_item_id == item.queue_item_id) {
            if on_air.since.is_some() {
                return;
            }
            if on_air.goes_on(elapsed) {
                on_air.since = Some(now);
                on_air.paused = false;
                return;
            }
        }
        self.end(now).await;
        if let Err(error) = self.close_open(now).await {
            tracing::error!(station_id = %self.station_id, %error, "failed to end the plays of earlier spots");
        }
        if item.kind != QueueItemKind::Jingle {
            return;
        }
        match self.insert(item, now).await {
            Ok(play) => {
                self.on_air = play.map(|play| OnAir {
                    play,
                    queue_item_id: item.queue_item_id,
                    own_seconds: own_seconds(item),
                    heard: TimeDelta::zero(),
                    since: Some(now),
                    paused: false,
                });
            }
            Err(error) => tracing::error!(station_id = %self.station_id, %error, "failed to store the play of a spot"),
        }
    }

    /// Nothing is on air. The spot only goes on later if this is a pause.
    pub async fn fall_silent(&mut self, now: DateTime<Utc>) {
        let Some(on_air) = &mut self.on_air else { return };
        let Some(since) = on_air.since.take() else { return };
        on_air.heard += (now - since).max(TimeDelta::zero());
        let seconds = on_air.heard_seconds();
        let ended = Ended {
            play: on_air.play,
            at: now,
            seconds,
            completed: counts(seconds, on_air.own_seconds),
        };
        // Before a pause less of it was heard.
        self.unstored.retain(|earlier| earlier.play != ended.play);
        self.unstored.push(ended);
        if let Err(error) = self.store_ended().await {
            tracing::error!(station_id = %self.station_id, %error, "failed to store how much of a spot was heard");
        }
    }

    /// The user paused the station, before or after it fell silent.
    pub fn pause(&mut self) {
        if let Some(on_air) = &mut self.on_air {
            on_air.paused = true;
        }
    }

    /// Something else is on air.
    pub async fn end(&mut self, now: DateTime<Utc>) {
        self.fall_silent(now).await;
        self.on_air = None;
    }

    async fn store_ended(&mut self) -> Result<(), sqlx::Error> {
        while let Some(ended) = self.unstored.first() {
            sqlx::query(
                "UPDATE ad_plays SET ended_at = GREATEST(started_at, $2), completed = $3,
                                     seconds_heard = LEAST($4::float8, duration_ms / 1000.0::float8)
                 WHERE id = $1",
            )
            .bind(ended.play)
            .bind(ended.at)
            .bind(ended.completed)
            .bind(ended.seconds)
            .execute(&self.db)
            .await?;
            self.unstored.remove(0);
        }
        Ok(())
    }

    /// An open play counts as on air. Nobody knows how much was heard of one
    /// that is not in `unstored`, so it does not count.
    async fn close_open(&mut self, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
        self.store_ended().await?;
        sqlx::query("UPDATE ad_plays SET ended_at = GREATEST(started_at, $2) WHERE station_id = $1 AND ended_at IS NULL")
            .bind(self.station_id)
            .bind(now)
            .execute(&self.db)
            .await?;
        Ok(())
    }

    /// `None` when the item is an ordinary jingle.
    async fn insert(&self, item: &SongInfo, now: DateTime<Utc>) -> Result<Option<i64>, sqlx::Error> {
        let seconds = if item.cue_out > item.cue_in {
            item.cue_out - item.cue_in
        } else {
            f64::from(item.duration)
        };
        sqlx::query_scalar(&format!(
            "INSERT INTO ad_plays (station_id, campaign_id, spot_id, queue_item_id, campaign_name, advertiser, spot_name, duration_ms,
                                   started_at, listeners)
             SELECT $1, c.id, j.id, $2, c.name, c.advertiser, j.name, $3, $4, {LISTENERS_NOW}
             FROM jingle_blocks b JOIN station_jingles j ON j.id = b.jingle_id JOIN station_jingle_sets s ON s.id = j.set_id
             JOIN station_campaigns c ON c.id = s.campaign_id
             WHERE b.queue_item_id = $2 RETURNING id"
        ))
        .bind(self.station_id)
        .bind(item.queue_item_id)
        .bind((seconds * 1000.0).round() as i32)
        .bind(now)
        .fetch_optional(&self.db)
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::streamer::testsupport::queued_song;
    use crate::test_db::run_with_test_db;

    /// A station whose queue has a spot of 30 seconds and a jingle.
    async fn station(db: &PgPool) -> (Uuid, SongInfo, SongInfo) {
        let station_id: Uuid = sqlx::query_scalar(
            "WITH u AS (INSERT INTO users (username, password_hash) VALUES ('ads', 'x') RETURNING id)
             INSERT INTO stations (name, created_by) SELECT 'Ads', id FROM u RETURNING id",
        )
        .fetch_one(db)
        .await
        .unwrap();
        let mut items = Vec::new();
        for campaign in [true, false] {
            let item: Uuid = sqlx::query_scalar(
                "WITH campaign AS (INSERT INTO station_campaigns (station_id, name, advertiser, starts_on, ends_on, plays_per_day)
                                   SELECT $1, 'Spring', 'Acme', '2026-01-01', '2027-01-01', 4 WHERE $2 RETURNING id),
                      jingles AS (INSERT INTO station_jingle_sets (station_id, name, campaign_id)
                                  VALUES ($1, 'Set', (SELECT id FROM campaign)) RETURNING id),
                      clip AS (INSERT INTO station_jingles (set_id, name, file_path, duration_ms)
                               SELECT id, 'Clip', 'c', 30000 FROM jingles RETURNING id),
                      item AS (INSERT INTO station_queue (station_id, position) VALUES ($1, 0) RETURNING id)
                 INSERT INTO jingle_blocks (queue_item_id, jingle_id) SELECT item.id, clip.id FROM item, clip RETURNING queue_item_id",
            )
            .bind(station_id)
            .bind(campaign)
            .fetch_one(db)
            .await
            .unwrap();
            items.push(SongInfo {
                queue_item_id: item,
                kind: QueueItemKind::Jingle,
                duration: 30,
                cue_out: 30.0,
                cross_start_next: 29.75,
                ..queued_song("Clip", 0)
            });
        }
        let jingle = items.pop().unwrap();
        (station_id, items.pop().unwrap(), jingle)
    }

    async fn plays(db: &PgPool) -> Vec<(f64, bool, bool)> {
        sqlx::query_as("SELECT seconds_heard, completed, ended_at IS NULL FROM ad_plays ORDER BY id")
            .fetch_all(db)
            .await
            .unwrap()
    }

    fn start() -> DateTime<Utc> {
        DateTime::from_timestamp(1_790_000_000, 0).unwrap()
    }

    fn after(seconds: i64) -> DateTime<Utc> {
        start() + TimeDelta::seconds(seconds)
    }

    #[test]
    fn a_play_counts_from_nine_tenths() {
        assert!(counts(27.0, 30.0));
        assert!(!counts(26.9, 30.0));
        assert!(!counts(0.0, 0.0));
        let short = SongInfo {
            cue_in: 1.0,
            cue_out: 3.0,
            cross_start_next: 2.75,
            ..queued_song("Short", 0)
        };
        // The next item always begins a little early.
        assert!(counts(1.75, own_seconds(&short)));
    }

    #[tokio::test]
    async fn only_spots_heard_to_the_end_are_completed() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let (station_id, spot, jingle) = station(db).await;
            let mut log = AdLog::new(db.clone(), station_id);
            log.begin(&jingle, 0, start()).await;
            assert!(plays(db).await.is_empty(), "a jingle is no advertising");

            log.begin(&spot, 0, start()).await;
            log.begin(&spot, 5, after(5)).await;
            assert_eq!(plays(db).await, [(0.0, false, true)]);
            log.begin(&jingle, 0, after(30)).await;
            // Skipped after ten seconds.
            log.begin(&spot, 0, after(100)).await;
            log.begin(&queued_song("Song", 1), 0, after(110)).await;
            log.end(after(300)).await;
            assert_eq!(plays(db).await, [(30.0, true, false), (10.0, false, false)]);

            // The proof keeps the names and outlives the campaign.
            sqlx::query("DELETE FROM station_campaigns").execute(db).await.unwrap();
            let names: Vec<(String, String, String)> = sqlx::query_as("SELECT campaign_name, advertiser, spot_name FROM ad_plays")
                .fetch_all(db)
                .await
                .unwrap();
            assert_eq!(names, vec![("Spring".into(), "Acme".into(), "Clip".into()); 2]);
        })
        .await;
    }

    #[tokio::test]
    async fn a_pause_does_not_split_a_play_but_a_restart_does() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let (station_id, spot, jingle) = station(db).await;
            let mut log = AdLog::new(db.clone(), station_id);
            log.begin(&spot, 0, start()).await;
            log.fall_silent(after(15)).await;
            log.pause();
            assert_eq!(plays(db).await, [(15.0, false, false)]);
            log.begin(&spot, 14, after(600)).await;
            log.begin(&jingle, 0, after(615)).await;
            assert_eq!(plays(db).await, [(30.0, true, false)]);

            // The first half twice is no play.
            log.begin(&spot, 0, after(700)).await;
            log.end(after(715)).await;
            let mut restarted = AdLog::new(db.clone(), station_id);
            restarted.begin(&spot, 0, after(720)).await;
            restarted.end(after(735)).await;
            assert_eq!(plays(db).await[1..], [(15.0, false, false), (15.0, false, false)]);
        })
        .await;
    }

    #[tokio::test]
    async fn a_spot_that_breaks_off_twice_is_not_heard_to_its_end() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let (station_id, spot, _) = station(db).await;
            let mut log = AdLog::new(db.clone(), station_id);
            log.begin(&spot, 0, start()).await;
            log.fall_silent(after(15)).await;
            log.begin(&spot, 0, after(16)).await;
            log.fall_silent(after(31)).await;
            assert_eq!(plays(db).await, [(15.0, false, false), (15.0, false, false)]);

            // Playback breaks down during a pause, so it starts over as well.
            log.pause();
            log.begin(&spot, 0, after(60)).await;
            log.end(after(75)).await;
            assert_eq!(plays(db).await[1..], [(15.0, false, false), (15.0, false, false)]);
        })
        .await;
    }

    #[tokio::test]
    async fn plays_that_an_outage_left_open_are_closed_with_the_next_item() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let (station_id, spot, jingle) = station(db).await;
            let song = queued_song("Song", 1);
            let mut log = AdLog::new(db.clone(), station_id);
            log.begin(&spot, 0, start()).await;
            sqlx::query("ALTER TABLE ad_plays RENAME TO unreachable").execute(db).await.unwrap();
            log.begin(&song, 0, after(30)).await;
            sqlx::query("ALTER TABLE unreachable RENAME TO ad_plays").execute(db).await.unwrap();
            assert_eq!(plays(db).await, [(0.0, false, true)]);
            log.begin(&jingle, 0, after(210)).await;
            assert_eq!(plays(db).await, [(30.0, true, false)], "known to be heard to its end");

            // Of this one nothing is known.
            AdLog::new(db.clone(), station_id).begin(&spot, 0, after(300)).await;
            log.begin(&song, 0, after(330)).await;
            assert_eq!(plays(db).await[1..], [(0.0, false, false)]);
        })
        .await;
    }

    #[tokio::test]
    async fn a_crash_leaves_no_completed_play_and_a_heard_spot_is_not_repeated() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let (station_id, spot, _) = station(db).await;
            sqlx::query("UPDATE stations SET current_queue_item_id = $1, current_queue_cursor_format = 1")
                .bind(spot.queue_item_id)
                .execute(db)
                .await
                .unwrap();
            let current = async || -> Option<Uuid> {
                sqlx::query_scalar("SELECT current_queue_item_id FROM stations")
                    .fetch_one(db)
                    .await
                    .unwrap()
            };
            let mut crashed = AdLog::new(db.clone(), station_id);
            crashed.begin(&spot, 0, start()).await;
            sqlx::query("INSERT INTO listener_stats (station_id, listeners, recorded_at) VALUES ($1, 3, $2)")
                .bind(station_id)
                .bind(after(12))
                .execute(db)
                .await
                .unwrap();
            close_abandoned(db).await.unwrap();
            assert_eq!(plays(db).await, [(12.0, false, false)]);
            skip_heard_spot(db, station_id).await.unwrap();
            assert_eq!(current().await, Some(spot.queue_item_id), "it is played again");

            let mut stopped = AdLog::new(db.clone(), station_id);
            stopped.begin(&spot, 0, after(60)).await;
            stopped.fall_silent(after(89)).await;
            skip_heard_spot(db, station_id).await.unwrap();
            assert_eq!(current().await, None);
            let consumed: Vec<Uuid> = sqlx::query_scalar("SELECT unnest(consumed_queue_item_ids) FROM stations")
                .fetch_all(db)
                .await
                .unwrap();
            assert_eq!(consumed, [spot.queue_item_id]);
        })
        .await;
    }
}
