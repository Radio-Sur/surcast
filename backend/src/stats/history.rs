//! Log of everything that was on air.

use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};
use tokio::sync::{broadcast, Mutex};
use uuid::Uuid;

use super::models::EntryKind;
use crate::broadcast::emergency::EmergencyTrack;
use crate::errors::{AppError, DbResult};
use crate::live::LiveStatus;
use crate::songs::artists::artists_sql;
use crate::stations::models::QueueItemKind;
use crate::streamer::SongInfo;

/// Stations whose history just changed.
static CHANGES: LazyLock<broadcast::Sender<Uuid>> = LazyLock::new(|| broadcast::channel(256).0);

/// Reports the station after every change of its history, once it is stored.
pub(crate) fn subscribe() -> broadcast::Receiver<Uuid> {
    CHANGES.subscribe()
}

/// The last sample of station `$1`. An older one says nothing about now.
pub(crate) const LISTENERS_NOW: &str = "COALESCE((SELECT listeners FROM listener_stats \
     WHERE station_id = $1 AND recorded_at > NOW() - INTERVAL '2 minutes' ORDER BY recorded_at DESC LIMIT 1), 0)";

/// Ends the entries a crash left open: when the station was last known to be
/// up, but not later than the song could have lasted. Must run before the
/// first listener sample and the first entry of this run.
pub async fn close_abandoned(db: &PgPool) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE play_history h \
         SET ended_at = COALESCE(LEAST(last.recorded_at, last.song_end), h.started_at), \
             listeners_end = COALESCE(last.listeners, h.listeners_start) \
         FROM (SELECT o.id, sample.recorded_at, sample.listeners, o.started_at + s.duration * INTERVAL '1 second' AS song_end \
               FROM play_history o \
               LEFT JOIN songs s ON s.id = o.song_id AND s.duration > 0 \
               LEFT JOIN LATERAL (SELECT recorded_at, listeners FROM listener_stats \
                                  WHERE station_id = o.station_id AND recorded_at >= o.started_at \
                                  ORDER BY recorded_at DESC LIMIT 1) sample ON true \
               WHERE o.ended_at IS NULL) last \
         WHERE h.id = last.id",
    )
    .execute(db)
    .await
    .db_error("failed to close abandoned history entries")?;
    Ok(())
}

/// The open entry and what it stands for: a queue item or a broadcast.
struct OnAir {
    entry: i64,
    subject: Uuid,
    title: String,
}

struct NewEntry<'a> {
    kind: EntryKind,
    subject: Uuid,
    song_id: Option<Uuid>,
    queue_item_id: Option<Uuid>,
    broadcast_id: Option<Uuid>,
    title: &'a str,
    artist: &'a str,
    /// Only for songs. The library knows them better, while it has the song.
    artists: &'a [String],
}

impl<'a> NewEntry<'a> {
    fn item(item: &'a SongInfo) -> Self {
        Self {
            kind: match item.kind {
                QueueItemKind::Song => EntryKind::Song,
                QueueItemKind::Tts => EntryKind::Tts,
                QueueItemKind::Jingle => EntryKind::Jingle,
            },
            subject: item.queue_item_id,
            song_id: item.kind.is_song().then_some(item.song_id),
            queue_item_id: Some(item.queue_item_id),
            broadcast_id: None,
            title: &item.title,
            artist: &item.artist,
            artists: &item.artists,
        }
    }
}

/// Writes the history of one station. At most one entry is open at a time.
/// Failures are logged and never affect playback.
pub(crate) struct PlayHistory {
    db: PgPool,
    station_id: Uuid,
    on_air: Mutex<Option<OnAir>>,
}

impl PlayHistory {
    pub fn new(db: PgPool, station_id: Uuid) -> Self {
        Self {
            db,
            station_id,
            on_air: Mutex::new(None),
        }
    }

    /// A song or a TTS block became audible. Ends the previous entry. A
    /// repeated call for the item already on air changes nothing.
    pub async fn begin_item(&self, item: &SongInfo) {
        self.begin(NewEntry::item(item)).await;
    }

    /// A song stands in for the queue. `id` is new for every time one does.
    pub async fn begin_emergency(&self, id: Uuid, track: &EmergencyTrack) {
        self.begin(NewEntry {
            kind: EntryKind::Song,
            subject: id,
            song_id: Some(track.song_id),
            queue_item_id: None,
            broadcast_id: None,
            title: &track.title,
            artist: &track.artist,
            artists: &track.artists,
        })
        .await;
    }

    /// A clip was heard over what was on air, whose entry stays open.
    pub async fn add_overlay(&self, item: &SongInfo, started_at: DateTime<Utc>, ended_at: DateTime<Utc>) {
        self.add(NewEntry::item(item), started_at, ended_at).await;
    }

    /// The same for a jingle that was started by hand and is not in the queue.
    pub async fn add_jingle(&self, title: &str, started_at: DateTime<Utc>, ended_at: DateTime<Utc>) {
        let entry = NewEntry {
            kind: EntryKind::Jingle,
            // Only matters for open entries.
            subject: Uuid::nil(),
            song_id: None,
            queue_item_id: None,
            broadcast_id: None,
            title,
            artist: "",
            artists: &[],
        };
        self.add(entry, started_at, ended_at).await;
    }

    /// Stores a finished entry beside the open one.
    async fn add(&self, entry: NewEntry<'_>, started_at: DateTime<Utc>, ended_at: DateTime<Utc>) {
        let added = async {
            let mut connection = self.db.acquire().await?;
            self.insert(&mut connection, &entry, started_at, Some(ended_at)).await
        };
        match added.await {
            Ok(_) => {
                let _ = CHANGES.send(self.station_id);
            }
            Err(error) => tracing::error!(station_id = %self.station_id, %error, "failed to store an overlay in the history"),
        }
    }

    /// A DJ became audible, or sent a new title. Every title gets an entry of
    /// its own; the first one names the entry that began without.
    pub async fn begin_live(&self, live: &LiveStatus) {
        self.begin(NewEntry {
            kind: EntryKind::Live,
            subject: live.broadcast_id,
            song_id: None,
            queue_item_id: None,
            broadcast_id: Some(live.broadcast_id),
            title: &live.title,
            artist: &live.streamer_name,
            artists: &[],
        })
        .await;
    }

    /// Nothing is on air any more (paused, stopped, empty queue).
    pub async fn end(&self) {
        let now = Utc::now();
        let mut on_air = self.on_air.lock().await;
        // Only the own entry: this may be the late farewell of a streamer
        // that was already replaced.
        let Some(entry) = on_air.as_ref().map(|on_air| on_air.entry) else {
            return;
        };
        let closed = sqlx::query(&format!(
            "UPDATE play_history SET ended_at = GREATEST(started_at, $3), listeners_end = {LISTENERS_NOW} \
             WHERE id = $2 AND station_id = $1 AND ended_at IS NULL"
        ))
        .bind(self.station_id)
        .bind(entry)
        .bind(now)
        .execute(&self.db)
        .await;
        match closed {
            Ok(_) => {
                *on_air = None;
                let _ = CHANGES.send(self.station_id);
            }
            Err(error) => tracing::error!(station_id = %self.station_id, %error, "failed to end a history entry"),
        }
    }

    async fn begin(&self, new: NewEntry<'_>) {
        let now = Utc::now();
        let mut on_air = self.on_air.lock().await;
        if let Some(current) = on_air.as_mut().filter(|on_air| on_air.subject == new.subject) {
            let retitled = matches!(new.kind, EntryKind::Live) && !new.title.is_empty() && new.title != current.title;
            if !retitled {
                return;
            }
            if current.title.is_empty() {
                return self.name(current, new.title).await;
            }
        }
        match self.replace(&new, now).await {
            Ok(entry) => {
                *on_air = Some(OnAir {
                    entry,
                    subject: new.subject,
                    title: new.title.to_owned(),
                });
                let _ = CHANGES.send(self.station_id);
            }
            Err(error) => tracing::error!(station_id = %self.station_id, %error, "failed to store a history entry"),
        }
    }

    async fn name(&self, on_air: &mut OnAir, title: &str) {
        let named = sqlx::query("UPDATE play_history SET title = $2 WHERE id = $1")
            .bind(on_air.entry)
            .bind(title)
            .execute(&self.db)
            .await;
        match named {
            Ok(_) => {
                title.clone_into(&mut on_air.title);
                let _ = CHANGES.send(self.station_id);
            }
            Err(error) => tracing::error!(station_id = %self.station_id, %error, "failed to name a history entry"),
        }
    }

    async fn replace(&self, new: &NewEntry<'_>, now: DateTime<Utc>) -> Result<i64, sqlx::Error> {
        let mut transaction = self.db.begin().await?;
        sqlx::query(&format!(
            "UPDATE play_history SET ended_at = GREATEST(started_at, $2), listeners_end = {LISTENERS_NOW} \
             WHERE station_id = $1 AND ended_at IS NULL"
        ))
        .bind(self.station_id)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        let entry = self.insert(&mut transaction, new, now, None).await?;
        transaction.commit().await?;
        Ok(entry)
    }

    async fn insert(
        &self,
        connection: &mut PgConnection,
        new: &NewEntry<'_>,
        started_at: DateTime<Utc>,
        ended_at: Option<DateTime<Utc>>,
    ) -> Result<i64, sqlx::Error> {
        // The queue row, the song or the broadcast may be gone by now. A spot
        // is a jingle that belongs to an advertiser.
        sqlx::query_scalar(&format!(
            "INSERT INTO play_history \
                 (station_id, kind, song_id, broadcast_id, title, artist, artists, album, playlist_name, started_at, listeners_start, \
                  ended_at, listeners_end) \
             SELECT $1, CASE WHEN ad.advertiser IS NULL THEN $2 ELSE 'ad' END, s.id, b.id, $6, COALESCE(ad.advertiser, $7), \
                    CASE WHEN s.id IS NULL THEN $10::text[] ELSE {artists} END, \
                    COALESCE(s.album, ''), COALESCE(p.name, ''), $8, {LISTENERS_NOW}, \
                    $9, CASE WHEN $9::timestamptz IS NOT NULL THEN {LISTENERS_NOW} END \
             FROM (VALUES (1)) entry \
             LEFT JOIN songs s ON s.id = $3 \
             LEFT JOIN live_broadcasts b ON b.id = $4 \
             LEFT JOIN station_queue q ON q.id = $5 AND q.station_id = $1 \
             LEFT JOIN playlists p ON p.id = q.origin_playlist_id \
             LEFT JOIN (SELECT jb.queue_item_id, c.advertiser FROM jingle_blocks jb \
                        JOIN station_jingles j ON j.id = jb.jingle_id JOIN station_jingle_sets js ON js.id = j.set_id \
                        JOIN station_campaigns c ON c.id = js.campaign_id) ad ON ad.queue_item_id = $5 \
             RETURNING id",
            artists = artists_sql("s"),
        ))
        .bind(self.station_id)
        .bind(new.kind)
        .bind(new.song_id)
        .bind(new.broadcast_id)
        .bind(new.queue_item_id)
        .bind(new.title)
        .bind(new.artist)
        .bind(started_at)
        .bind(ended_at)
        .bind(new.artists)
        .fetch_one(connection)
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_db::run_with_test_db;
    use chrono::TimeDelta;

    async fn station(db: &PgPool) -> Uuid {
        sqlx::query_scalar(
            "WITH u AS (INSERT INTO users (username, password_hash) VALUES ('history', 'x') RETURNING id) \
             INSERT INTO stations (name, created_by) SELECT 'History', id FROM u RETURNING id",
        )
        .fetch_one(db)
        .await
        .unwrap()
    }

    async fn sample(db: &PgPool, station: Uuid, listeners: i32, at: DateTime<Utc>) {
        sqlx::query("INSERT INTO listener_stats (station_id, listeners, recorded_at) VALUES ($1, $2, $3)")
            .bind(station)
            .bind(listeners)
            .bind(at)
            .execute(db)
            .await
            .unwrap();
    }

    async fn song(db: &PgPool, title: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO songs (title, artist, album, file_path, duration) VALUES ($1, 'Artist', 'Album', $1 || '.mp3', 200) RETURNING id",
        )
        .bind(title)
        .fetch_one(db)
        .await
        .unwrap()
    }

    fn item(song_id: Uuid, title: &str, is_tts: bool) -> SongInfo {
        let queue_item_id = Uuid::new_v4();
        SongInfo {
            queue_item_id,
            song_id: if is_tts { queue_item_id } else { song_id },
            title: title.into(),
            artist: if is_tts { String::new() } else { "Artist".into() },
            artists: if is_tts { Vec::new() } else { vec!["Artist".into()] },
            duration: 200,
            file_path: String::new(),
            position: 0,
            cue_in: 0.0,
            cue_out: 0.0,
            cross_start_next: 0.0,
            analyzed: true,
            kind: if is_tts { QueueItemKind::Tts } else { QueueItemKind::Song },
            is_spoken: is_tts,
            show_title: true,
            keep_in_recordings: !is_tts,
            loudness: None,
            true_peak_db: None,
            playable: true,
            overlay: None,
        }
    }

    #[derive(Debug, PartialEq, sqlx::FromRow)]
    struct Row {
        kind: EntryKind,
        song_id: Option<Uuid>,
        title: String,
        artist: String,
        artists: Vec<String>,
        album: String,
        playlist_name: String,
        listeners_start: i32,
        listeners_end: Option<i32>,
    }

    async fn rows(db: &PgPool) -> Vec<Row> {
        sqlx::query_as("SELECT * FROM play_history ORDER BY id")
            .fetch_all(db)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn the_titles_of_a_dj_become_entries() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let history = PlayHistory::new(db.clone(), station(db).await);
            let mut live = LiveStatus {
                broadcast_id: Uuid::new_v4(),
                streamer_id: Uuid::new_v4(),
                streamer_name: "DJ".into(),
                title: String::new(),
                started_at: Utc::now(),
            };
            for title in ["", "First", "First", "", "Second"] {
                live.title = title.into();
                history.begin_live(&live).await;
            }
            live.broadcast_id = Uuid::new_v4();
            live.title = String::new();
            history.begin_live(&live).await;
            let titles: Vec<String> = rows(db).await.into_iter().map(|row| row.title).collect();
            assert_eq!(titles, ["First", "Second", ""]);
        })
        .await;
    }

    #[tokio::test]
    async fn an_overlay_is_a_finished_entry_beside_the_open_one() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let station = station(db).await;
            let history = PlayHistory::new(db.clone(), station);
            let track = item(song(db, "Track").await, "Track", false);
            history.begin_item(&track).await;
            let now = Utc::now();
            let sweeper = item(Uuid::nil(), "Sweeper", true);
            history.add_overlay(&sweeper, now - TimeDelta::seconds(4), now).await;
            history.add_jingle("Applause", now - TimeDelta::seconds(2), now).await;
            // Still the same entry.
            history.begin_item(&track).await;

            let entries: Vec<(String, EntryKind, Option<f64>)> =
                sqlx::query_as("SELECT title, kind, EXTRACT(EPOCH FROM ended_at - started_at)::float8 FROM play_history ORDER BY id")
                    .fetch_all(db)
                    .await
                    .unwrap();
            assert_eq!(
                entries,
                [
                    ("Track".into(), EntryKind::Song, None),
                    ("Sweeper".into(), EntryKind::Tts, Some(4.0)),
                    ("Applause".into(), EntryKind::Jingle, Some(2.0))
                ]
            );
        })
        .await;
    }

    #[tokio::test]
    async fn songs_that_stand_in_take_the_place_of_the_open_entry() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let history = PlayHistory::new(db.clone(), station(db).await);
            let track = |song_id, title: &str| EmergencyTrack {
                song_id,
                title: title.into(),
                artist: "Artist".into(),
                artists: vec!["Artist".into(), "Guest".into()],
                album: "Album".into(),
                duration: 200,
                has_cover: false,
            };
            let calm = track(song(db, "Calm").await, "Calm");
            history.begin_item(&item(Uuid::new_v4(), "Failed", false)).await;
            // The only song of its playlist repeats, and was then deleted.
            history.begin_emergency(Uuid::new_v4(), &calm).await;
            history.begin_emergency(Uuid::new_v4(), &calm).await;
            history.begin_emergency(Uuid::new_v4(), &track(Uuid::new_v4(), "Deleted")).await;

            let entries: Vec<(String, EntryKind, Option<Uuid>, Vec<String>, bool)> =
                sqlx::query_as("SELECT title, kind, song_id, artists, ended_at IS NULL FROM play_history ORDER BY id")
                    .fetch_all(db)
                    .await
                    .unwrap();
            let entry = |title: &str, song_id, artists: &[&str], is_open| {
                let artists: Vec<String> = artists.iter().map(|&name| name.into()).collect();
                (title.to_owned(), EntryKind::Song, song_id, artists, is_open)
            };
            assert_eq!(
                entries,
                [
                    entry("Failed", None, &["Artist"], false),
                    // The library has the song and says who performs it.
                    entry("Calm", Some(calm.song_id), &["Artist"], false),
                    entry("Calm", Some(calm.song_id), &["Artist"], false),
                    entry("Deleted", None, &["Artist", "Guest"], true)
                ]
            );
        })
        .await;
    }

    #[tokio::test]
    async fn every_item_becomes_one_entry_with_a_snapshot() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let station = station(db).await;
            let song_id = song(db, "Track").await;
            sqlx::query("UPDATE songs SET artists = '{Artist,Guest}', artists_source = 'manual'")
                .execute(db)
                .await
                .unwrap();
            let playlist: Uuid =
                sqlx::query_scalar("INSERT INTO playlists (name, created_by) SELECT 'Hits', created_by FROM stations RETURNING id")
                    .fetch_one(db)
                    .await
                    .unwrap();
            let queued = item(song_id, "Track", false);
            sqlx::query("INSERT INTO station_queue (id, station_id, song_id, origin_playlist_id) VALUES ($1, $2, $3, $4)")
                .bind(queued.queue_item_id)
                .bind(station)
                .bind(song_id)
                .bind(playlist)
                .execute(db)
                .await
                .unwrap();
            let history = PlayHistory::new(db.clone(), station);
            let start = Utc::now();
            // Too old to tell who listens now.
            sample(db, station, 90, start - TimeDelta::minutes(10)).await;

            history.begin_item(&queued).await;
            history.begin_item(&queued).await;
            sample(db, station, 4, start).await;
            history.begin_item(&item(Uuid::nil(), "Ident", true)).await;
            sample(db, station, 6, start + TimeDelta::seconds(1)).await;
            // Neither its queue row nor the song exist any more.
            history.begin_item(&item(Uuid::new_v4(), "Deleted", false)).await;
            history
                .begin_live(&LiveStatus {
                    broadcast_id: Uuid::new_v4(),
                    streamer_id: Uuid::new_v4(),
                    streamer_name: "DJ".into(),
                    title: String::new(),
                    started_at: start,
                })
                .await;
            history.end().await;
            history.end().await;

            let row = |kind, song_id, title: &str, artist: &str, artists: &[&str], start, end| Row {
                kind,
                song_id,
                title: title.into(),
                artist: artist.into(),
                artists: artists.iter().map(|&name| name.into()).collect(),
                album: if song_id.is_some() { "Album".into() } else { String::new() },
                playlist_name: if song_id.is_some() { "Hits".into() } else { String::new() },
                listeners_start: start,
                listeners_end: Some(end),
            };
            assert_eq!(
                rows(db).await,
                [
                    row(EntryKind::Song, Some(song_id), "Track", "Artist", &["Artist", "Guest"], 0, 4),
                    row(EntryKind::Tts, None, "Ident", "", &[], 4, 6),
                    row(EntryKind::Song, None, "Deleted", "Artist", &["Artist"], 6, 6),
                    row(EntryKind::Live, None, "", "DJ", &[], 6, 6),
                ]
            );
            let gaps: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM (SELECT ended_at, LEAD(started_at) OVER (ORDER BY id) AS next FROM play_history) h \
                 WHERE ended_at IS NULL OR ended_at <> next",
            )
            .fetch_one(db)
            .await
            .unwrap();
            assert_eq!(gaps, 0, "an entry ends when the next one begins");
        })
        .await;
    }

    #[tokio::test]
    async fn a_replaced_streamer_does_not_end_the_entry_of_its_successor() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let station = station(db).await;
            let (old, new) = (PlayHistory::new(db.clone(), station), PlayHistory::new(db.clone(), station));
            old.begin_item(&item(Uuid::new_v4(), "Before", false)).await;
            new.begin_item(&item(Uuid::new_v4(), "After", false)).await;
            old.end().await;
            let open: Vec<String> = sqlx::query_scalar("SELECT title FROM play_history WHERE ended_at IS NULL")
                .fetch_all(db)
                .await
                .unwrap();
            assert_eq!(open, ["After"]);
        })
        .await;
    }

    #[tokio::test]
    async fn entries_left_by_a_crash_end_when_the_station_was_last_seen() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let station = station(db).await;
            // 200 seconds long.
            let song_id = song(db, "Track").await;
            let start = DateTime::from_timestamp(Utc::now().timestamp() - 36_000, 0).unwrap();
            let open = async |kind: EntryKind, song_id: Option<Uuid>, offset: i64| -> i64 {
                sqlx::query_scalar(
                    "INSERT INTO play_history (station_id, kind, song_id, title, started_at, listeners_start) \
                     VALUES ($1, $2, $3, 't', $4, 1) RETURNING id",
                )
                .bind(station)
                .bind(kind)
                .bind(song_id)
                .bind(start + TimeDelta::seconds(offset))
                .fetch_one(db)
                .await
                .unwrap()
            };
            let early = open(EntryKind::Song, Some(song_id), 0).await;
            let interrupted = open(EntryKind::Song, Some(song_id), 900).await;
            let live = open(EntryKind::Live, None, 500).await;
            let unseen = open(EntryKind::Tts, None, 2_000).await;
            sample(db, station, 5, start + TimeDelta::seconds(1_000)).await;

            close_abandoned(db).await.unwrap();
            for (entry, seconds, listeners) in [(early, 200, 5), (interrupted, 1_000, 5), (live, 1_000, 5), (unseen, 2_000, 1)] {
                let end: (DateTime<Utc>, i32) = sqlx::query_as("SELECT ended_at, listeners_end FROM play_history WHERE id = $1")
                    .bind(entry)
                    .fetch_one(db)
                    .await
                    .unwrap();
                assert_eq!(end, (start + TimeDelta::seconds(seconds), listeners));
            }
        })
        .await;
    }
}
