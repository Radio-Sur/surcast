//! The worker behind a stream of pieces made by hand. Time passes only in the
//! pieces.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use chrono::TimeZone;
use sqlx::postgres::PgPoolOptions;
use tokio::sync::{broadcast, oneshot};

use super::*;
use crate::broadcast::capture::PieceAudio;
use crate::broadcast::engine::LiveSession;
use crate::broadcast::mixer::LiveTransition;
use crate::broadcast::CHANNELS;
use crate::events::testsupport::{station, user};
use crate::events::{Event, EventBus, EventData};
use crate::live::models::ShowKind;
use crate::live::recorder::MIN_FREE_BYTES;
use crate::live::testsupport::{duration_of, tone};
use crate::scheduling::service::fill_queue_from_schedule_locked;
use crate::stations::handlers::stream::tests::recording_streamer;
use crate::streamer::testsupport::{unavailable_db, wait_for_async_timeout, wait_for_timeout, RecordingPipeline};
use crate::test_db::run_with_test_db;

enum Step {
    Piece(Piece),
    /// Answered once the worker is done with all pieces before.
    Barrier(oneshot::Sender<()>),
}

struct Script {
    steps: mpsc::UnboundedReceiver<Step>,
    wanted: Arc<AtomicBool>,
}

impl Program for Script {
    async fn next_piece(&mut self) -> Option<Piece> {
        loop {
            match self.steps.recv().await? {
                Step::Piece(piece) => return Some(piece),
                Step::Barrier(done) => {
                    let _ = done.send(());
                }
            }
        }
    }

    fn want_audio(&self, wanted: bool) {
        self.wanted.store(wanted, Ordering::Relaxed);
    }
}

/// How a piece ends up in a clean recording.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Clean {
    Kept,
    Cut,
}
use Clean::{Cut, Kept};

struct Radio {
    db: PgPool,
    owner: Uuid,
    station: Uuid,
    dir: tempfile::TempDir,
    free: Arc<AtomicU64>,
    shows: ShowRecorder,
    steps: mpsc::UnboundedSender<Step>,
    wanted: Arc<AtomicBool>,
    events: broadcast::Receiver<Arc<Event>>,
    /// Moves on with every piece.
    now: DateTime<Utc>,
    queued: i32,
}

/// 20:00 on the clock of the server.
fn evening() -> DateTime<Utc> {
    Local.with_ymd_and_hms(2026, 1, 15, 20, 0, 0).earliest().unwrap().to_utc()
}

#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
struct Stored {
    title: String,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    offset_ms: Option<i64>,
    end_offset_ms: Option<i64>,
}

#[derive(Debug, sqlx::FromRow)]
struct Row {
    id: Uuid,
    kind: ShowKind,
    playlist_id: Option<Uuid>,
    streamer_name: String,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    recording_path: Option<String>,
    recording_ms: Option<i64>,
    recording_error: Option<String>,
    recording_clean: bool,
    tracklist: bool,
}

impl Radio {
    async fn new(db: &PgPool) -> Self {
        Self::with_worker_db(db, db.clone()).await
    }

    /// The worker has a connection to the database of its own.
    async fn with_worker_db(db: &PgPool, worker_db: PgPool) -> Self {
        let name = Uuid::new_v4().simple().to_string();
        let owner = user(db, &name, "user").await;
        let station = station(db, &name, owner).await;
        let free = Arc::new(AtomicU64::new(MIN_FREE_BYTES));
        let bus = EventBus::new();
        let (_, events) = bus.subscribe();
        let (steps, receiver) = mpsc::unbounded_channel();
        let wanted = Arc::new(AtomicBool::new(false));
        let script = Script {
            steps: receiver,
            wanted: wanted.clone(),
        };
        let free_bytes: FreeBytes = Arc::new({
            let free = free.clone();
            move |_: &Path| Ok::<u64, String>(free.load(Ordering::Relaxed))
        });
        let radio = Self {
            db: db.clone(),
            owner,
            station,
            dir: tempfile::tempdir().unwrap(),
            free,
            shows: ShowRecorder::follow(
                StationEvents::new(bus, station, false),
                worker_db,
                script,
                free_bytes,
                Duration::from_millis(10),
            ),
            steps,
            wanted,
            events,
            now: evening(),
            queued: 0,
        };
        radio.notice(News::Folder(radio.root()));
        radio
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("recordings")
    }

    fn notice(&self, news: News) {
        self.shows.notices().send(Notice { at: self.now, news }).unwrap();
    }

    async fn playlist(&self, name: &str, settings: &str) -> Uuid {
        let id = sqlx::query_scalar("INSERT INTO playlists (name, created_by, record_format) VALUES ($1, $2, 'flac') RETURNING id")
            .bind(name)
            .bind(self.owner)
            .fetch_one(&self.db)
            .await
            .unwrap();
        self.change(id, settings).await;
        id
    }

    async fn change(&self, playlist: Uuid, settings: &str) {
        self.execute(&format!("UPDATE playlists SET {settings} WHERE id = '{playlist}'"))
            .await;
    }

    async fn execute(&self, query: &str) {
        sqlx::query(query).execute(&self.db).await.unwrap();
    }

    async fn song(&self, title: &str, artist: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO songs (title, artist, album, duration, file_path) VALUES ($1, $2, 'Album', 200, $1 || '.mp3') RETURNING id",
        )
        .bind(title)
        .bind(artist)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }

    /// Appends a row to the queue. Without a title it is a block.
    async fn queue(&mut self, title: Option<&str>, playlist: Option<Uuid>) -> Source {
        let song = match title {
            Some(title) => Some(self.song(title, "Band").await),
            None => None,
        };
        self.queued += 1;
        let row = sqlx::query_scalar(
            "INSERT INTO station_queue (station_id, song_id, position, origin_playlist_id) VALUES ($1, $2, $3, $4) RETURNING id",
        )
        .bind(self.station)
        .bind(song)
        .bind(self.queued)
        .bind(playlist)
        .fetch_one(&self.db)
        .await
        .unwrap();
        Source::Item(row)
    }

    /// A song that a rotation put between the others, with its own playlist.
    async fn rotation(&mut self, title: &str, playlist: Uuid) -> Source {
        let row = self.queue(Some(title), Some(playlist)).await;
        self.pick(row, r#"{"run": null, "rotation": true, "undo": []}"#).await;
        row
    }

    /// Says how AutoDJ chose a row.
    async fn pick(&self, row: Source, pick: &str) {
        let Source::Item(id) = row else { panic!("{row:?}") };
        self.execute(&format!("UPDATE station_queue SET auto_pick = '{pick}' WHERE id = '{id}'"))
            .await;
    }

    /// Songs that belong to no playlist, so that the queue goes on.
    async fn others(&mut self, count: usize) -> Vec<Source> {
        let mut rows = Vec::new();
        for number in 0..count {
            rows.push(self.queue(Some(&format!("Other {number}")), None).await);
        }
        rows
    }

    /// A DJ who connected: the account and the broadcast.
    async fn dj(&self, name: &str, settings: &str) -> Uuid {
        let account: Uuid =
            sqlx::query_scalar("INSERT INTO station_streamers (station_id, username, password_hash) VALUES ($1, $2, 'x') RETURNING id")
                .bind(self.station)
                .bind(name)
                .fetch_one(&self.db)
                .await
                .unwrap();
        self.execute(&format!("UPDATE station_streamers SET {settings} WHERE id = '{account}'"))
            .await;
        sqlx::query_scalar(
            "INSERT INTO live_broadcasts (station_id, streamer_id, streamer_name, started_at) VALUES ($1, $2, $3, $4) RETURNING id",
        )
        .bind(self.station)
        .bind(account)
        .bind(name)
        .bind(self.now)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }

    async fn record_djs(&self) {
        self.execute(&format!(
            "INSERT INTO station_live_settings (station_id, enabled, record, record_format) VALUES ('{}', true, true, 'flac')",
            self.station
        ))
        .await;
    }

    fn push(&mut self, source: Source, frames: usize, clean: Clean, missed_frames: u64) {
        let audio = (source != Source::Nothing).then(|| {
            let full = tone(frames * CHANNELS);
            PieceAudio {
                clean: (clean == Kept).then(|| full.clone()),
                full,
            }
        });
        let piece = Piece {
            at: self.now,
            source,
            missed_frames,
            audio,
        };
        self.now += TimeDelta::microseconds(frames as i64 * 1_000_000 / i64::from(SAMPLE_RATE));
        self.steps.send(Step::Piece(piece)).unwrap();
    }

    /// Plays in blocks of 20 ms.
    fn play(&mut self, source: Source, seconds: usize, clean: Clean) {
        for _ in 0..seconds * 50 {
            self.push(source, SAMPLE_RATE as usize / 50, clean, 0);
        }
    }

    fn pause(&mut self, length: TimeDelta) {
        self.push(Source::Nothing, 0, Cut, 0);
        self.now += length;
    }

    /// The worker has seen everything so far.
    async fn settle(&self) {
        let (done, reached) = oneshot::channel();
        self.steps.send(Step::Barrier(done)).unwrap();
        reached.await.unwrap();
    }

    /// Stops the station. The shows in order of time.
    async fn end(self) -> (Vec<Row>, Ended) {
        let Self {
            db,
            station,
            dir,
            shows,
            steps,
            events,
            ..
        } = self;
        drop(steps);
        shows.finish().await;
        let ended = Ended {
            db,
            root: dir.path().join("recordings"),
            _dir: dir,
            events,
        };
        (ended.rows(station).await, ended)
    }
}

struct Ended {
    db: PgPool,
    root: PathBuf,
    _dir: tempfile::TempDir,
    events: broadcast::Receiver<Arc<Event>>,
}

impl Ended {
    async fn rows(&self, station: Uuid) -> Vec<Row> {
        sqlx::query_as("SELECT * FROM live_broadcasts WHERE station_id = $1 ORDER BY started_at, kind DESC")
            .bind(station)
            .fetch_all(&self.db)
            .await
            .unwrap()
    }

    async fn tracks(&self, show: &Row) -> Vec<Stored> {
        tracks(&self.db, show.id).await
    }

    /// Of the file, as its header says.
    fn seconds(&self, show: &Row) -> f64 {
        let path = show.recording_path.as_ref().expect("a recording");
        assert!(path.ends_with(".flac"), "{path}");
        duration_of(&self.root.join(path)).1.unwrap()
    }

    /// Shows whose recordings were announced.
    fn announced(&mut self) -> Vec<Uuid> {
        std::iter::from_fn(|| self.events.try_recv().ok())
            .filter_map(|event| match &event.data {
                EventData::RecordingReady { broadcast_id, .. } => Some(*broadcast_id),
                _ => None,
            })
            .collect()
    }
}

async fn tracks(db: &PgPool, show: Uuid) -> Vec<Stored> {
    sqlx::query_as(
        "SELECT title, started_at, ended_at, offset_ms, end_offset_ms FROM broadcast_tracks \
         WHERE broadcast_id = $1 ORDER BY started_at, id",
    )
    .bind(show)
    .fetch_all(db)
    .await
    .unwrap()
}

/// Seconds after the beginning of the test, and in the recording.
fn track(title: &str, on_air: (i64, i64), recording: Option<(i64, i64)>) -> Stored {
    Stored {
        title: title.into(),
        started_at: at(on_air.0),
        ended_at: Some(at(on_air.1)),
        offset_ms: recording.map(|(from, _)| from * 1000),
        end_offset_ms: recording.map(|(_, to)| to * 1000),
    }
}

fn at(seconds: i64) -> DateTime<Utc> {
    evening() + TimeDelta::seconds(seconds)
}

#[tokio::test]
async fn a_run_of_a_playlist_with_foreign_items_is_one_recording() {
    run_with_test_db(async |db| {
        for is_clean in [true, false] {
            let mut radio = Radio::new(db).await;
            let settings = format!("record = true, tracklist = true, record_clean = {is_clean}");
            let evening = radio.playlist("Evening", &settings).await;
            let announcement = radio.queue(None, Some(evening)).await;
            let first = radio.queue(Some("First"), Some(evening)).await;
            let power = radio.playlist("Power", "record = true").await;
            let rotation = radio.rotation("Rotation", power).await;
            let second = radio.queue(Some("Second"), Some(evening)).await;
            let ad = radio.queue(None, None).await;
            let third = radio.queue(Some("Third"), Some(evening)).await;
            let others = radio.others(4).await;
            radio.play(announcement, 1, Cut);
            radio.play(first, 2, Kept);
            radio.play(rotation, 1, Kept);
            radio.play(second, 2, Kept);
            radio.play(ad, 1, Cut);
            radio.play(third, 2, Kept);
            for other in others {
                radio.play(other, 1, Kept);
            }

            let (shows, mut ended) = radio.end().await;
            let [show] = &shows[..] else { panic!("{shows:?}") };
            assert_eq!((show.kind, show.playlist_id), (ShowKind::Playlist, Some(evening)));
            assert_eq!(show.streamer_name, "Evening");
            assert_eq!((show.recording_clean, show.tracklist), (is_clean, true));
            assert_eq!((show.started_at, show.ended_at), (at(0), Some(at(9))), "from the announcement on");
            assert_eq!(show.recording_error, None);
            let seconds = if is_clean { 7 } else { 9 };
            assert_eq!(show.recording_ms, Some(seconds * 1000));
            assert_eq!(ended.seconds(show), seconds as f64);
            assert_eq!(ended.announced(), [show.id]);
            let expected = if is_clean {
                [(0, 2), (2, 3), (3, 5), (5, 7)]
            } else {
                [(1, 3), (3, 4), (4, 6), (7, 9)]
            };
            let expected = [
                track("First", (1, 3), Some(expected[0])),
                track("Rotation", (3, 4), Some(expected[1])),
                track("Second", (4, 6), Some(expected[2])),
                track("Third", (7, 9), Some(expected[3])),
            ];
            assert_eq!(ended.tracks(show).await, expected);
        }
        let copied: (String, Vec<String>, String, i64, bool) = sqlx::query_as(
            "SELECT t.artist, t.artists, t.album, t.duration_ms, s.title = 'First' \
             FROM broadcast_tracks t JOIN songs s ON s.id = t.song_id WHERE t.title = 'First' LIMIT 1",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(copied, ("Band".into(), vec!["Band".into()], "Album".into(), 200_000, true));
    })
    .await;
}

#[tokio::test]
async fn rotations_neither_split_nor_begin_a_show_nor_hold_one_open() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let evening = radio.playlist("Evening", "record = true").await;
        let power = radio.playlist("Power", "record = true").await;
        let first = radio.queue(Some("First"), Some(evening)).await;
        // Both are glued to the song of the rotation, and have its origin.
        let before = radio.queue(None, Some(power)).await;
        let rotation = radio.rotation("Rotation", power).await;
        let after = radio.queue(None, Some(power)).await;
        let second = radio.queue(Some("Second"), Some(evening)).await;
        let others = radio.others(3).await;
        let own = radio.queue(Some("Own"), Some(power)).await;
        let between = radio.others(1).await;
        let alone = radio.rotation("Alone", power).await;
        let last = radio.queue(None, Some(power)).await;
        for item in [
            first, before, rotation, after, second, others[0], others[1], others[2], own, between[0], alone, last,
        ] {
            radio.play(item, 1, Kept);
        }
        let (shows, _ended) = radio.end().await;
        let summary: Vec<_> = shows
            .iter()
            .map(|show| (show.streamer_name.as_str(), show.started_at, show.ended_at, show.recording_ms))
            .collect();
        assert_eq!(
            summary,
            [
                ("Evening", at(0), Some(at(5)), Some(5000)),
                ("Power", at(8), Some(at(9)), Some(1000)),
            ]
        );
    })
    .await;
}

/// Its rows have no origin, because they are no run of the playlist.
#[tokio::test]
async fn a_playlist_that_autodj_plays_outside_slots_has_a_show() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let playlist = radio.playlist("All day", "record = true, tracklist = true").await;
        for title in ["First", "Second", "Third"] {
            let song = radio.song(title, "Band").await;
            radio
                .execute(&format!(
                    "INSERT INTO playlist_songs (playlist_id, song_id) VALUES ('{playlist}', '{song}')"
                ))
                .await;
        }
        radio
            .execute(&format!(
                "INSERT INTO station_auto_fill (station_id, source_type, source_playlist_id, songs_ahead) \
                 VALUES ('{}', 'playlist', '{playlist}', 2)",
                radio.station
            ))
            .await;
        let mut filling = db.pool.begin().await.unwrap();
        fill_queue_from_schedule_locked(&mut filling, radio.station).await.unwrap();
        filling.commit().await.unwrap();
        let rows: Vec<(Uuid, Option<Uuid>)> =
            sqlx::query_as("SELECT id, origin_playlist_id FROM station_queue WHERE station_id = $1 ORDER BY position")
                .bind(radio.station)
                .fetch_all(&db.pool)
                .await
                .unwrap();
        assert!(rows.len() >= 2 && rows.iter().all(|(_, origin)| origin.is_none()), "{rows:?}");
        for (row, _) in &rows {
            radio.play(Source::Item(*row), 1, Kept);
        }
        let (shows, ended) = radio.end().await;
        let [show] = &shows[..] else { panic!("{shows:?}") };
        assert_eq!((show.streamer_name.as_str(), show.playlist_id), ("All day", Some(playlist)));
        assert_eq!(show.recording_ms, Some(rows.len() as i64 * 1000));
        assert_eq!(ended.tracks(show).await.len(), rows.len());
    })
    .await;
}

/// AutoDJ mixes them song by song. A file for every song would help nobody.
#[tokio::test]
async fn weighted_playlists_do_not_split_the_shows_of_each_other() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let new = radio.playlist("New", "record = true").await;
        let old = radio.playlist("Old", "record = true").await;
        let mut rows = Vec::new();
        for (title, playlist) in [("A", new), ("B", old), ("C", new), ("D", old), ("E", old), ("F", old), ("G", old)] {
            // Charts have an origin even there.
            let origin = (title == "B").then_some(playlist);
            let row = radio.queue(Some(title), origin).await;
            radio
                .pick(row, &format!(r#"{{"run": null, "playlist": "{playlist}", "undo": []}}"#))
                .await;
            rows.push(row);
        }
        for row in rows {
            radio.play(row, 1, Kept);
        }
        let (shows, _ended) = radio.end().await;
        let summary: Vec<_> = shows
            .iter()
            .map(|show| (show.streamer_name.as_str(), show.started_at, show.recording_ms))
            .collect();
        assert_eq!(summary, [("New", at(0), Some(3000)), ("Old", at(3), Some(4000))]);
    })
    .await;
}

/// What is more than three songs away does not hold a show open.
#[tokio::test]
async fn a_playlist_that_returns_later_begins_a_new_show() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let playlist = radio.playlist("Evening", "tracklist = true").await;
        let first = radio.queue(Some("First"), Some(playlist)).await;
        let others = radio.others(4).await;
        let second = radio.queue(Some("Second"), Some(playlist)).await;
        radio.play(first, 1, Kept);
        for other in others {
            radio.play(other, 1, Kept);
        }
        radio.play(second, 1, Kept);
        radio.play(Source::Item(Uuid::new_v4()), 1, Kept);
        let (shows, ended) = radio.end().await;
        let [before, after] = &shows[..] else { panic!("{shows:?}") };
        assert_eq!((before.started_at, before.ended_at), (at(0), Some(at(1))));
        assert_eq!(after.started_at, at(5));
        assert!(shows
            .iter()
            .all(|show| show.recording_path.is_none() && show.recording_ms.is_none()));
        assert_eq!(ended.tracks(before).await, [track("First", (0, 1), None)]);
        // A row that is gone from the queue says nothing about the show.
        assert_eq!(ended.tracks(after).await, [track("Second", (5, 6), None)]);
    })
    .await;
}

#[tokio::test]
async fn a_dj_and_another_playlist_end_a_show() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        radio.record_djs().await;
        let evening = radio.playlist("Evening", "record = true").await;
        let night = radio.playlist("Night", "record = true").await;
        let first = radio.queue(Some("First"), Some(evening)).await;
        let second = radio.queue(Some("Second"), Some(evening)).await;
        let third = radio.queue(Some("Third"), Some(night)).await;
        // One that would be soon enough for a rotation.
        let last = radio.queue(Some("Last"), Some(evening)).await;
        let ana = radio.dj("Ana", "tracklist = false").await;
        radio.play(first, 1, Kept);
        radio.play(Source::Live(ana), 2, Kept);
        radio.play(second, 1, Kept);
        radio.play(third, 1, Kept);
        radio.play(last, 1, Kept);
        let (shows, ended) = radio.end().await;
        let summary: Vec<_> = shows
            .iter()
            .map(|show| (show.streamer_name.as_str(), show.started_at, show.recording_ms))
            .collect();
        assert_eq!(
            summary,
            [
                // Rows of DJs begin when they connect.
                ("Evening", at(0), Some(1000)),
                ("Ana", at(0), Some(2000)),
                ("Evening", at(3), Some(1000)),
                ("Night", at(4), Some(1000)),
                ("Evening", at(5), Some(1000)),
            ]
        );
        for show in &shows {
            assert_eq!(ended.seconds(show) * 1000.0, show.recording_ms.unwrap() as f64);
        }
    })
    .await;
}

#[tokio::test]
async fn a_pause_is_left_out_and_a_long_one_ends_the_show() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let playlist = radio.playlist("Evening", "record = true, tracklist = true").await;
        let first = radio.queue(Some("First"), Some(playlist)).await;
        let second = radio.queue(Some("Second"), Some(playlist)).await;
        radio.play(first, 1, Kept);
        radio.pause(TimeDelta::minutes(14));
        radio.play(first, 1, Kept);
        radio.play(second, 1, Kept);
        radio.pause(TimeDelta::minutes(16));
        // The same item begins the next show.
        radio.play(second, 2, Kept);
        let (shows, ended) = radio.end().await;
        let [before, after] = &shows[..] else { panic!("{shows:?}") };
        let resumed = 1 + 14 * 60;
        assert_eq!((before.started_at, before.ended_at), (at(0), Some(at(resumed + 2))));
        assert_eq!((before.recording_ms, ended.seconds(before)), (Some(3000), 3.0));
        assert_eq!(
            ended.tracks(before).await,
            [
                track("First", (0, resumed + 1), Some((0, 2))),
                track("Second", (resumed + 1, resumed + 2), Some((2, 3))),
            ]
        );
        let again = resumed + 2 + 16 * 60;
        assert_eq!((after.started_at, after.ended_at), (at(again), Some(at(again + 2))));
        assert_eq!(ended.tracks(after).await, [track("Second", (again, again + 2), Some((0, 2)))]);
    })
    .await;
}

#[tokio::test]
async fn after_a_day_the_next_item_begins_a_new_file() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let playlist = radio.playlist("Endless", "record = true").await;
        let mut items = Vec::new();
        for title in ["First", "Second", "Third"] {
            items.push(radio.queue(Some(title), Some(playlist)).await);
        }
        let power = radio.playlist("Power", "record = true").await;
        let rotation = radio.rotation("Rotation", power).await;
        radio.queue(Some("Fourth"), Some(playlist)).await;
        radio.play(items[0], 1, Kept);
        radio.now = at(24 * 60 * 60 - 1);
        radio.play(items[1], 1, Kept);
        // Longer than a day, but nothing changes.
        radio.play(items[1], 1, Kept);
        let split = radio.now;
        radio.play(items[2], 1, Kept);
        // Also with a foreign item.
        radio.now = split + TimeDelta::hours(24);
        radio.play(rotation, 1, Kept);
        let (shows, _ended) = radio.end().await;
        let periods: Vec<_> = shows
            .iter()
            .map(|show| (show.started_at, show.ended_at, show.recording_ms))
            .collect();
        let second_split = split + TimeDelta::hours(24);
        assert_eq!(
            periods,
            [
                (at(0), Some(split), Some(3000)),
                (split, Some(second_split), Some(1000)),
                (second_split, Some(second_split + TimeDelta::seconds(1)), Some(1000)),
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn settings_changed_during_a_show_apply_to_the_next_one_except_off() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let playlist = radio.playlist("Evening", "record = true, tracklist = true").await;
        let first = radio.queue(Some("First"), Some(playlist)).await;
        let second = radio.queue(Some("Second"), Some(playlist)).await;
        let third = radio.queue(Some("Third"), Some(playlist)).await;
        radio.play(first, 1, Kept);
        radio.settle().await;
        radio
            .change(playlist, "record_clean = true, record_format = 'mp3', tracklist = false")
            .await;
        radio.notice(News::Settings);
        radio.play(second, 1, Cut);
        radio.settle().await;
        radio.change(playlist, "record = false").await;
        radio.notice(News::Settings);
        radio.play(second, 1, Kept);
        radio.play(third, 1, Kept);
        radio.settle().await;
        assert!(!radio.wanted.load(Ordering::Relaxed), "nobody records any more");
        radio.pause(TimeDelta::minutes(20));
        radio.play(third, 1, Kept);
        let (shows, mut ended) = radio.end().await;
        let [show] = &shows[..] else { panic!("{shows:?}") };
        assert_eq!(
            (show.recording_clean, show.recording_ms, ended.seconds(show)),
            (false, Some(2000), 2.0)
        );
        assert_eq!((&show.recording_error, show.ended_at), (&None, Some(at(4))));
        assert_eq!(ended.announced(), [show.id]);
        assert_eq!(
            ended.tracks(show).await,
            [
                track("First", (0, 1), Some((0, 1))),
                // Longer than the file.
                track("Second", (1, 3), Some((1, 2))),
                track("Third", (3, 4), None),
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn turning_the_recording_off_ends_a_show_without_a_track_list() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let playlist = radio.playlist("Evening", "record = true").await;
        let first = radio.queue(Some("First"), Some(playlist)).await;
        radio.play(first, 1, Kept);
        radio.settle().await;
        radio.execute("DELETE FROM playlists").await;
        radio.notice(News::Settings);
        radio.play(first, 1, Kept);
        let (shows, ended) = radio.end().await;
        let [show] = &shows[..] else { panic!("{shows:?}") };
        assert_eq!((show.ended_at, show.playlist_id), (Some(at(1)), None));
        assert_eq!(ended.seconds(show), 1.0);
    })
    .await;
}

/// The deletion is not committed yet when the show is registered.
#[tokio::test]
async fn a_show_whose_playlist_is_just_being_deleted_is_kept() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let playlist = radio.playlist("Evening", "record = true").await;
        let first = radio.queue(Some("First"), Some(playlist)).await;
        radio.settle().await;
        let mut deletion = db.pool.begin().await.unwrap();
        sqlx::query("DELETE FROM playlists").execute(&mut *deletion).await.unwrap();
        radio.play(first, 1, Kept);
        let waits = || async {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock')",
            )
            .fetch_one(&db.pool)
            .await
            .unwrap()
        };
        wait_for_async_timeout(Duration::from_secs(10), "the show to wait for the deletion", waits).await;
        deletion.commit().await.unwrap();
        let (shows, ended) = radio.end().await;
        let [show] = &shows[..] else { panic!("{shows:?}") };
        assert_eq!((show.playlist_id, show.ended_at), (None, Some(at(1))));
        assert_eq!(ended.seconds(show), 1.0);
    })
    .await;
}

#[tokio::test]
async fn audio_is_wanted_as_soon_as_a_show_could_be_recorded() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let wanted = async |radio: &mut Radio| {
            radio.notice(News::Settings);
            radio.push(Source::Nothing, 0, Cut, 0);
            radio.settle().await;
            radio.wanted.load(Ordering::Relaxed)
        };
        let playlist = radio.playlist("Evening", "tracklist = true").await;
        assert!(!wanted(&mut radio).await, "a track list needs no audio");
        radio.change(playlist, "record = true").await;
        assert!(wanted(&mut radio).await);
        radio.change(playlist, "record = false").await;
        assert!(!wanted(&mut radio).await);
        radio.record_djs().await;
        assert!(wanted(&mut radio).await);
        radio.end().await;
    })
    .await;
}

#[tokio::test]
async fn playlists_of_demo_accounts_are_never_kept() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let demo = user(db, "guest", "demo").await;
        // At once: the worker may look for recorded playlists at any moment.
        let settings = format!("record = true, tracklist = true, created_by = '{demo}'");
        let playlist = radio.playlist("Demo", &settings).await;
        let real = radio.playlist("Real", "tracklist = true").await;
        let first = radio.queue(Some("First"), Some(real)).await;
        let second = radio.queue(Some("Second"), Some(playlist)).await;
        let third = radio.queue(Some("Third"), Some(real)).await;
        radio.play(first, 1, Kept);
        // Only a foreign item for the show that is running.
        radio.play(second, 1, Kept);
        radio.play(third, 1, Kept);
        let last = radio.queue(Some("Last"), Some(playlist)).await;
        radio.play(last, 1, Kept);
        radio.settle().await;
        assert!(!radio.wanted.load(Ordering::Relaxed));
        let (shows, ended) = radio.end().await;
        let [show] = &shows[..] else { panic!("{shows:?}") };
        assert_eq!((show.streamer_name.as_str(), show.ended_at), ("Real", Some(at(3))));
        assert_eq!(ended.tracks(show).await.len(), 3);
        assert!(!ended.root.exists());
    })
    .await;
}

#[tokio::test]
async fn a_slow_database_delays_the_answer_but_loses_nothing() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let playlist = radio.playlist("Evening", "record = true, tracklist = true").await;
        let first = radio.queue(Some("First"), Some(playlist)).await;
        let second = radio.queue(Some("Second"), Some(playlist)).await;
        radio.settle().await;
        // Everybody who asks for playlists waits.
        let mut lock = db.pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE playlists IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *lock)
            .await
            .unwrap();
        radio.play(first, 2, Kept);
        radio.play(second, 1, Kept);
        lock.commit().await.unwrap();
        let (shows, ended) = radio.end().await;
        let [show] = &shows[..] else { panic!("{shows:?}") };
        assert_eq!((show.started_at, show.recording_ms), (at(0), Some(3000)));
        assert_eq!(
            ended.tracks(show).await,
            [track("First", (0, 2), Some((0, 2))), track("Second", (2, 3), Some((2, 3)))]
        );
    })
    .await;
}

/// Neither what is on air is known, nor can anything be stored.
#[tokio::test]
async fn a_recording_goes_on_without_the_database() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let playlist = radio.playlist("Evening", "record = true, tracklist = true").await;
        let first = radio.queue(Some("First"), Some(playlist)).await;
        let second = radio.queue(Some("Second"), Some(playlist)).await;
        radio.play(first, 1, Kept);
        radio.settle().await;
        for table in ["station_queue", "live_broadcasts"] {
            radio.execute(&format!("ALTER TABLE {table} RENAME TO {table}_away")).await;
        }
        radio.play(second, 1, Kept);
        radio.pause(TimeDelta::seconds(1));
        radio.play(second, 1, Kept);
        radio.settle().await;
        for table in ["station_queue", "live_broadcasts"] {
            radio.execute(&format!("ALTER TABLE {table}_away RENAME TO {table}")).await;
        }
        let (shows, mut ended) = radio.end().await;
        let [show] = &shows[..] else { panic!("{shows:?}") };
        assert_eq!((show.started_at, show.ended_at), (at(0), Some(at(4))));
        assert_eq!((show.recording_ms, ended.seconds(show)), (Some(3000), 3.0));
        assert_eq!(show.recording_error, None);
        assert_eq!(ended.tracks(show).await[0], track("First", (0, 1), Some((0, 1))));
        assert_eq!(ended.announced(), [show.id]);
    })
    .await;
}

/// Otherwise nobody would ever list or delete the file.
#[tokio::test]
async fn a_show_that_could_not_be_registered_is_stored_later() {
    run_with_test_db(async |db| {
        // Whoever asks for the only connection waits for those before.
        let options = db.pool.connect_options().as_ref().clone();
        let own = PgPoolOptions::new().max_connections(1).connect_with(options).await.unwrap();
        let mut radio = Radio::with_worker_db(db, own.clone()).await;
        let playlist = radio.playlist("Evening", "record = true, tracklist = true").await;
        let first = radio.queue(Some("First"), Some(playlist)).await;
        let second = radio.queue(Some("Second"), Some(playlist)).await;
        radio.execute("ALTER TABLE live_broadcasts RENAME TO away").await;
        radio.play(first, 1, Kept);
        radio.play(second, 1, Kept);
        radio.settle().await;
        drop(own.acquire().await.unwrap());
        radio.execute("ALTER TABLE away RENAME TO live_broadcasts").await;

        let (shows, mut ended) = radio.end().await;
        own.close().await;
        let [show] = &shows[..] else { panic!("{shows:?}") };
        assert_eq!((show.started_at, show.ended_at), (at(0), Some(at(2))));
        assert_eq!((show.recording_ms, ended.seconds(show)), (Some(2000), 2.0));
        assert_eq!(
            ended.tracks(show).await,
            [track("First", (0, 1), Some((0, 1))), track("Second", (1, 2), Some((1, 2)))]
        );
        assert_eq!(ended.announced(), [show.id]);
    })
    .await;
}

#[tokio::test]
async fn the_end_of_a_show_is_stored_once_the_database_is_back() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let playlist = radio.playlist("Evening", "record = true, tracklist = true").await;
        let first = radio.queue(Some("First"), Some(playlist)).await;
        radio.play(first, 1, Kept);
        radio.settle().await;
        radio.execute("ALTER TABLE live_broadcasts RENAME TO away").await;
        let folder = radio.root().join(radio.station.to_string());
        let back = async {
            // The end was noted before the file is complete.
            wait_for_timeout(Duration::from_secs(10), "the file to be complete", || {
                let mut files = std::fs::read_dir(&folder).into_iter().flatten().flatten();
                files.any(|file| file.path().extension().is_some_and(|extension| extension == "flac"))
            })
            .await;
            sqlx::query("ALTER TABLE away RENAME TO live_broadcasts")
                .execute(&db.pool)
                .await
                .unwrap();
        };
        let ((shows, mut ended), ()) = tokio::join!(radio.end(), back);
        let [show] = &shows[..] else { panic!("{shows:?}") };
        assert_eq!(
            (show.ended_at, show.recording_ms, ended.seconds(show)),
            (Some(at(1)), Some(1000), 1.0)
        );
        assert_eq!(ended.tracks(show).await, [track("First", (0, 1), Some((0, 1)))]);
        assert_eq!(ended.announced(), [show.id]);
    })
    .await;
}

/// A deleted station takes its shows with it, and nobody waits for them.
#[tokio::test]
async fn a_show_of_a_deleted_station_is_given_up() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let playlist = radio.playlist("Evening", "record = true, tracklist = true").await;
        let first = radio.queue(Some("First"), Some(playlist)).await;
        radio.play(first, 1, Kept);
        radio.settle().await;
        radio.execute("DELETE FROM stations").await;
        let began = Instant::now();
        assert!(radio.end().await.0.is_empty());
        assert!(began.elapsed() < FINISH_TIMEOUT, "it tried again and again");
    })
    .await;
}

/// Nothing at all is known when the first item comes on air.
#[tokio::test]
async fn an_unreachable_database_stops_nothing() {
    run_with_test_db(async |db| {
        let mut radio = Radio::with_worker_db(db, unavailable_db()).await;
        let playlist = radio.playlist("Evening", "record = true").await;
        for title in ["First", "Second"] {
            let item = radio.queue(Some(title), Some(playlist)).await;
            radio.play(item, 1, Kept);
        }
        radio.play(Source::Live(Uuid::new_v4()), 1, Kept);
        radio.settle().await;
        assert!(
            radio.wanted.load(Ordering::Relaxed),
            "it may still turn out that something is recorded"
        );
        assert!(radio.end().await.0.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_full_disk_is_reported_with_the_show() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let playlist = radio.playlist("Evening", "record = true, tracklist = true").await;
        let first = radio.queue(Some("First"), Some(playlist)).await;
        let others = radio.others(4).await;
        let last = radio.queue(Some("Last"), Some(playlist)).await;
        radio.free.store(MIN_FREE_BYTES - 1, Ordering::Relaxed);
        radio.play(first, 1, Kept);
        radio.play(others[0], 1, Kept);
        radio.settle().await;
        radio.free.store(MIN_FREE_BYTES, Ordering::Relaxed);
        radio.play(last, 2, Kept);
        radio.settle().await;
        // Fills up during the recording, which is noticed after a while.
        radio.free.store(MIN_FREE_BYTES - 1, Ordering::Relaxed);
        radio.play(last, 1, Kept);
        radio.now += TimeDelta::seconds(CHECK_SECONDS);
        radio.play(last, 1, Kept);

        let (shows, ended) = radio.end().await;
        let [refused, cut] = &shows[..] else { panic!("{shows:?}") };
        for show in [refused, cut] {
            let error = show.recording_error.as_ref().unwrap();
            assert!(error.contains("less than 1 GB is free"), "{error}");
        }
        assert_eq!((&refused.recording_path, refused.recording_ms), (&None, None));
        assert_eq!(ended.tracks(refused).await, [track("First", (0, 1), None)]);
        assert_eq!((cut.recording_ms, ended.seconds(cut)), (Some(3000), 3.0));
    })
    .await;
}

/// The folder cannot be created, because a file has its name.
#[tokio::test]
async fn an_impossible_recording_does_not_stop_the_track_list() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        radio.record_djs().await;
        std::fs::create_dir_all(radio.root()).unwrap();
        std::fs::write(radio.root().join(radio.station.to_string()), "").unwrap();
        let ana = radio.dj("Ana", "tracklist = true").await;
        radio.notice(News::Title {
            broadcast_id: ana,
            title: "Band - Song".into(),
        });
        radio.play(Source::Live(ana), 1, Kept);
        radio.push(Source::Nothing, 0, Cut, 0);
        let (shows, ended) = radio.end().await;
        let [show] = &shows[..] else { panic!("{shows:?}") };
        assert!(show.recording_error.as_ref().unwrap().contains("recordings folder"), "{show:?}");
        assert_eq!(ended.tracks(show).await, [track("Song", (0, 1), None)]);
    })
    .await;
}

#[tokio::test]
async fn the_show_of_a_dj_is_recorded_without_its_gaps() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        radio.record_djs().await;
        let ana = radio.dj("Ana", "tracklist = false").await;
        let ben = radio.dj("Ben", "record_clean = false").await;
        let song = radio.queue(Some("Song"), None).await;
        radio.play(song, 1, Kept);
        radio.play(Source::Live(ana), 1, Kept);
        // The network, for longer than a playlist may be silent.
        radio.pause(TimeDelta::minutes(20));
        // Pieces of a jingle that is not kept.
        radio.play(Source::Live(ana), 1, Cut);
        radio.play(Source::Live(ana), 1, Kept);
        radio.settle().await;
        let folder = radio.root().join(radio.station.to_string());
        let names: Vec<_> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, ["2026-01-15_20-00-01_Ana.flac.part"]);
        radio.notice(News::Over(ana));
        // A rest that arrives late must not begin a second file.
        radio.play(Source::Live(ana), 1, Kept);
        radio.play(Source::Live(ben), 1, Cut);
        radio.play(song, 1, Kept);

        let (shows, mut ended) = radio.end().await;
        let [first, second] = &shows[..] else { panic!("{shows:?}") };
        let [first, second] = if first.streamer_name == "Ana" {
            [first, second]
        } else {
            [second, first]
        };
        assert_eq!(
            (first.kind, first.recording_clean, first.recording_ms),
            (ShowKind::Live, true, Some(2000))
        );
        assert_eq!((second.recording_clean, second.recording_ms), (false, Some(1000)));
        assert!(first.recording_path.as_ref().unwrap().ends_with("/2026-01-15_20-00-01_Ana.flac"));
        assert_eq!((ended.seconds(first), ended.seconds(second)), (2.0, 1.0));
        let mut announced = ended.announced();
        announced.sort_unstable();
        let mut expected = [first.id, second.id];
        expected.sort_unstable();
        assert_eq!(announced, expected);
    })
    .await;
}

#[tokio::test]
async fn a_dj_leaves_nothing_when_nothing_is_kept() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let ana = radio.dj("Ana", "tracklist = false").await;
        radio.play(Source::Live(ana), 1, Kept);
        let (shows, ended) = radio.end().await;
        let [show] = &shows[..] else { panic!("{shows:?}") };
        assert_eq!((&show.recording_path, &show.recording_error), (&None, &None));
        assert!(!ended.root.exists());
    })
    .await;
}

#[tokio::test]
async fn the_titles_of_a_dj_become_tracks() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        radio.record_djs().await;
        let song = radio.song("Blue Monday", "New Order").await;
        radio.song("Blue Monday", "Somebody Else").await;
        let ana = radio.dj("Ana", "tracklist = true").await;
        let ben = radio.dj("Ben", "tracklist = true").await;
        let title = |radio: &Radio, broadcast_id, title: &str| {
            radio.notice(News::Title {
                broadcast_id,
                title: title.into(),
            });
        };
        radio.play(Source::Nothing, 1, Cut);
        // Sent before anything was heard.
        title(&radio, ana, "NEW ORDER - blue monday");
        radio.play(Source::Live(ana), 2, Kept);
        title(&radio, ana, "NEW ORDER - blue monday");
        title(&radio, ana, "");
        radio.play(Source::Live(ana), 1, Kept);
        title(&radio, ben, "Not on air - Yet");
        title(&radio, ana, "Good evening");
        radio.play(Source::Live(ana), 1, Cut);
        radio.play(Source::Live(ana), 1, Kept);
        title(&radio, ana, "A & B - Unknown");
        radio.play(Source::Live(ana), 1, Kept);
        radio.notice(News::Over(ana));
        radio.push(Source::Nothing, 0, Cut, 0);

        let (shows, ended) = radio.end().await;
        let show = shows.iter().find(|show| show.id == ana).unwrap();
        assert_eq!(
            ended.tracks(show).await,
            [
                track("blue monday", (1, 4), Some((0, 3))),
                track("Good evening", (4, 6), Some((3, 4))),
                track("Unknown", (6, 7), Some((4, 5))),
            ]
        );
        type Details = (String, Vec<String>, String, Option<i64>, Option<Uuid>);
        let details: Vec<Details> =
            sqlx::query_as("SELECT artist, artists, album, duration_ms, song_id FROM broadcast_tracks ORDER BY started_at, id")
                .fetch_all(&ended.db)
                .await
                .unwrap();
        let [known, spoken, unknown] = &details[..] else {
            panic!("{details:?}")
        };
        assert_eq!((known.0.as_str(), known.1.as_slice()), ("NEW ORDER", &["NEW ORDER".to_owned()][..]));
        assert_eq!((known.2.as_str(), known.3, known.4), ("Album", Some(200_000), Some(song)));
        assert_eq!(*spoken, (String::new(), Vec::new(), String::new(), None, None));
        assert_eq!((unknown.0.as_str(), unknown.4), ("A & B", None));
        assert!(
            shows.iter().any(|show| show.id == ben && show.recording_path.is_none()),
            "never heard"
        );
    })
    .await;
}

/// They arrive before the audio they are about, which waits in the buffer.
#[tokio::test]
async fn a_title_has_its_place_where_its_audio_is_heard() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        radio.record_djs().await;
        let ana = radio.dj("Ana", "tracklist = true").await;
        let title = |radio: &Radio, title: &str| {
            let news = News::Title {
                broadcast_id: ana,
                title: title.into(),
            };
            let at = radio.now + TimeDelta::seconds(4);
            radio.shows.notices().send(Notice { at, news }).unwrap();
        };
        radio.play(Source::Live(ana), 1, Kept);
        title(&radio, "Band - First");
        // The worker has nothing else to do, and still waits.
        radio.settle().await;
        radio.play(Source::Live(ana), 2, Kept);
        title(&radio, "Band - Second");
        radio.settle().await;
        radio.play(Source::Live(ana), 5, Kept);
        // Never heard: the show ends before.
        title(&radio, "Band - Third");
        radio.play(Source::Live(ana), 1, Kept);
        let (shows, ended) = radio.end().await;
        let [show] = &shows[..] else { panic!("{shows:?}") };
        assert_eq!(show.recording_ms, Some(9000));
        assert_eq!(
            ended.tracks(show).await,
            [track("First", (5, 7), Some((5, 7))), track("Second", (7, 9), Some((7, 9)))]
        );
    })
    .await;
}

/// Frames that were lost are missing in the file, but not in the times.
#[tokio::test]
async fn lost_pieces_do_not_shift_what_follows() {
    run_with_test_db(async |db| {
        let mut radio = Radio::new(db).await;
        let playlist = radio.playlist("Evening", "record = true, tracklist = true").await;
        let first = radio.queue(Some("First"), Some(playlist)).await;
        let second = radio.queue(Some("Second"), Some(playlist)).await;
        radio.play(first, 1, Kept);
        radio.now += TimeDelta::seconds(5);
        let missed_frames = 5 * u64::from(SAMPLE_RATE);
        radio.push(first, SAMPLE_RATE as usize, Kept, missed_frames);
        radio.play(second, 1, Kept);
        let (shows, ended) = radio.end().await;
        let [show] = &shows[..] else { panic!("{shows:?}") };
        assert_eq!((show.recording_ms, ended.seconds(show)), (Some(3000), 3.0));
        assert_eq!(
            ended.tracks(show).await,
            [track("First", (0, 7), Some((0, 2))), track("Second", (7, 8), Some((2, 3)))]
        );
    })
    .await;
}

/// The real engine, up to the stop of the station.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopping_the_station_completes_the_recording_of_a_dj() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let station_id = station(db, "Radio", user(db, "owner", "user").await).await;
        let recordings = tempfile::tempdir().unwrap();
        sqlx::query("INSERT INTO station_live_settings (station_id, enabled, record) VALUES ($1, true, true)")
            .bind(station_id)
            .execute(db)
            .await
            .unwrap();
        let broadcast_id: Uuid =
            sqlx::query_scalar("INSERT INTO live_broadcasts (station_id, streamer_name) VALUES ($1, 'Ana') RETURNING id")
                .bind(station_id)
                .fetch_one(db)
                .await
                .unwrap();
        let (streamer, _keepalive) = recording_streamer(db, station_id, Arc::new(RecordingPipeline::new())).await;
        streamer.configure_shows(recordings.path().to_owned());
        let session = LiveSession {
            broadcast_id,
            streamer_id: Uuid::new_v4(),
            streamer_name: "Ana".into(),
            transition: LiveTransition {
                buffer: Duration::from_millis(20),
                before: None,
                after: None,
            },
        };
        let input = streamer.connect_live(session).await.expect("nobody else is on air");
        let second = vec![1_000; SAMPLE_RATE as usize * CHANNELS];
        input.push(&second);
        let path = || async {
            let path: Option<String> = sqlx::query_scalar("SELECT recording_path FROM live_broadcasts WHERE id = $1")
                .bind(broadcast_id)
                .fetch_one(db)
                .await
                .unwrap();
            path
        };
        let began = || async { path().await.is_some() };
        wait_for_async_timeout(Duration::from_secs(10), "the recording to begin", began).await;
        // Four seconds, of which hardly anything is heard before the stop.
        for _ in 0..3 {
            input.push(&second);
        }
        streamer.shutdown().await;
        let path = path().await.unwrap();
        assert!(path.ends_with("_Ana.mp3"), "{path}");
        let (seconds, _) = duration_of(&recordings.path().join(path));
        assert!(seconds > 2.9, "{seconds} s");
    })
    .await;
}
