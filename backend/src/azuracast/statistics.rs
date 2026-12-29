//! Takes over what was on air and who listened. These tables have a row for
//! every song and every connection, so they are never in memory as a whole: a
//! thread reads the dump and hands over batches. Each is saved on its own,
//! because its rows lock the songs and stations they belong to, which are in
//! use while this takes minutes.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeDelta, Utc};
use sqlx::{PgConnection, PgPool};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::dump::{self, Row};
use super::error::{blocking, ImportError};
use super::job::{Files, Job, Monitor, Saved};
use super::models::{NoticeCode, Phase};
use super::source::{Playlist, Station, Streamer};
use crate::errors::DbResult;
use crate::listeners::{ListenerKey, MAX_USER_AGENT};
use crate::settings::{self, SystemSettings};
use crate::songs::artists::{split_artists, ArtistNames};

const TABLES: &[&str] = &["analytics", "listener", "song_history"];
/// Rows saved at once.
const BATCH: usize = 2_000;
/// Batches that may wait for the database.
const WAITING: usize = 4;
/// Before a batch is tried again that gave way to another transaction.
const RETRY_AFTER: Duration = Duration::from_millis(100);
/// Between the artists of a row on their way to the database. No text has it,
/// because [`clean`] drops control characters.
const SEPARATOR: &str = "\u{1f}";

pub(super) async fn save(db: &PgPool, job: &Job, files: &Files, saved: &Saved) -> Result<(), ImportError> {
    let targets: HashMap<i64, Target> = job
        .stations()
        .filter(|(_, choice, _)| choice.history)
        .map(|(station, _, id)| (station.id, Target::new(station, id, saved)))
        .collect();
    if targets.is_empty() {
        return Ok(());
    }
    let total = targets.values().map(|target| target.station.history).sum();
    job.monitor.begin(Phase::Statistics, total);

    let limits = Limits::new(&settings::load(db).await?, Utc::now());
    let names = ArtistNames::load(db).await?;
    let (sender, batches) = mpsc::channel(WAITING);
    let reader = Reader {
        stations: targets.keys().copied().collect(),
        limits,
        key: ListenerKey::new(&job.config.jwt_secret),
        monitor: job.monitor.clone(),
        batches: sender,
        entries: Vec::new(),
        sessions: Vec::new(),
        unfinished: HashMap::new(),
        hours: Vec::new(),
        days: Vec::new(),
        expired_entries: HashMap::new(),
        expired_sessions: HashMap::new(),
        last_seen: None,
    };
    let writer = Writer {
        db,
        job,
        files,
        saved,
        targets,
        names,
    };
    let dump = job.dump.clone();
    let (read, written) = tokio::join!(blocking(move || reader.read(&dump)), writer.write(batches));
    // First, because a reader without a writer fails as well.
    written?;
    let rest = read?;
    writer.save_samples(&rest, limits).await?;
    for (code, expired) in [
        (NoticeCode::HistoryExpired, &rest.expired_entries),
        (NoticeCode::ListenersExpired, &rest.expired_sessions),
    ] {
        for (station, count) in expired {
            if let Some(target) = writer.targets.get(station) {
                job.monitor.notice_count(Some(target.name), code, None, *count);
            }
        }
    }
    Ok(())
}

/// A chosen station and what its rows refer to.
struct Target<'a> {
    id: Uuid,
    /// The new name.
    name: &'a str,
    station: &'a Station,
    playlists: HashMap<i64, &'a Playlist>,
    streamers: HashMap<i64, &'a Streamer>,
}

impl<'a> Target<'a> {
    fn new(station: &'a Station, id: Uuid, saved: &'a Saved) -> Self {
        Self {
            id,
            name: saved.station_names.get(&station.id).unwrap_or(&station.name),
            station,
            playlists: station.playlists.iter().map(|playlist| (playlist.id, playlist)).collect(),
            streamers: station.streamers.iter().map(|streamer| (streamer.id, streamer)).collect(),
        }
    }
}

/// Moments outside of these are left out: they are nonsense, or would be
/// deleted within the hour.
#[derive(Clone, Copy)]
struct Limits {
    /// Nothing is older than this.
    earliest: DateTime<Utc>,
    history: DateTime<Utc>,
    listeners: DateTime<Utc>,
    now: DateTime<Utc>,
}

impl Limits {
    fn new(settings: &SystemSettings, now: DateTime<Utc>) -> Self {
        // 2000-01-01.
        let earliest = DateTime::from_timestamp(946_684_800, 0).unwrap_or_default();
        let since = |days: i32| match days {
            0 => earliest,
            days => earliest.max(now - TimeDelta::days(days.into())),
        };
        Self {
            earliest,
            history: since(settings.play_history_days),
            listeners: since(settings.listener_stats_days),
            now,
        }
    }
}

/// Something that was on air, as AzuraCast noted it.
struct Entry {
    station: i64,
    media: Option<i64>,
    playlist: Option<i64>,
    streamer: Option<i64>,
    is_visible: bool,
    title: String,
    artist: String,
    album: String,
    /// All of it in one line, read only without a title.
    text: String,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    listeners_start: i32,
    listeners_end: Option<i32>,
}

/// A finished connection. The address stays in the reader.
struct Session {
    station: i64,
    mount: Option<i64>,
    hash: String,
    user_agent: String,
    connected_at: DateTime<Utc>,
    disconnected_at: DateTime<Utc>,
}

/// Average listeners of an hour or a day.
struct Sample {
    station: i64,
    /// By the clock of the station. AzuraCast stores it as if it were UTC.
    moment: NaiveDateTime,
    listeners: i32,
    unique: Option<i32>,
}

enum Batch {
    Entries(Vec<Entry>),
    Sessions(Vec<Session>),
}

/// What is only known at the end. There are few samples: AzuraCast keeps two
/// weeks of hours, and days are days.
struct Rest {
    hours: Vec<Sample>,
    days: Vec<Sample>,
    expired_entries: HashMap<i64, u64>,
    expired_sessions: HashMap<i64, u64>,
    last_seen: Option<DateTime<Utc>>,
}

struct Reader {
    stations: HashSet<i64>,
    limits: Limits,
    key: ListenerKey,
    monitor: Arc<Monitor>,
    batches: mpsc::Sender<Batch>,
    entries: Vec<Entry>,
    sessions: Vec<Session>,
    /// The last entry of a station while its end is not known.
    unfinished: HashMap<i64, Entry>,
    hours: Vec<Sample>,
    days: Vec<Sample>,
    /// Older than the retention, by station.
    expired_entries: HashMap<i64, u64>,
    expired_sessions: HashMap<i64, u64>,
    /// When something last began or a listener last left.
    last_seen: Option<DateTime<Utc>>,
}

impl Reader {
    fn read(mut self, dump: &Path) -> Result<Rest, ImportError> {
        dump::read_rows(dump, TABLES, &mut |table, row| self.visit(table, row))?;
        self.send_entries()?;
        self.send_sessions()?;
        Ok(Rest {
            hours: self.hours,
            days: self.days,
            expired_entries: self.expired_entries,
            expired_sessions: self.expired_sessions,
            last_seen: self.last_seen,
        })
    }

    fn visit(&mut self, table: &str, row: &Row<'_>) -> Result<(), ImportError> {
        self.monitor.check()?;
        if self.batches.is_closed() {
            return Err(ImportError::Cancelled);
        }
        // Statistics of all stations together have no station.
        let Some(station) = row.int("station_id").filter(|id| self.stations.contains(id)) else {
            return Ok(());
        };
        match table {
            "analytics" => {
                self.add_sample(station, row);
                Ok(())
            }
            "listener" => self.add_session(station, row),
            _ => self.add_entry(station, row),
        }
    }

    fn add_sample(&mut self, station: i64, row: &Row<'_>) {
        let samples = match row.text("type") {
            Some("hour") => &mut self.hours,
            Some("day") => &mut self.days,
            _ => return,
        };
        if let Some(moment) = row.time("moment") {
            samples.push(Sample {
                station,
                moment: moment.naive_utc(),
                listeners: count(row.float("number_avg").unwrap_or_default().round() as i64),
                unique: row.int("number_unique").map(count),
            });
        }
    }

    fn add_session(&mut self, station: i64, row: &Row<'_>) -> Result<(), ImportError> {
        let (Some(connected_at), Some(disconnected_at)) = (row.time("timestamp_start"), row.time("timestamp_end")) else {
            return Ok(());
        };
        let disconnected_at = disconnected_at.max(connected_at);
        if connected_at < self.limits.earliest || disconnected_at > self.limits.now {
            return Ok(());
        }
        self.last_seen = self.last_seen.max(Some(disconnected_at));
        if disconnected_at < self.limits.listeners {
            *self.expired_sessions.entry(station).or_default() += 1;
            return Ok(());
        }
        let user_agent = row.text("listener_user_agent").unwrap_or_default().trim();
        // Without an address the hash of AzuraCast still tells people apart.
        let address = [row.text("listener_ip"), row.text("listener_hash")]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|address| !address.is_empty())
            .unwrap_or_default();
        self.sessions.push(Session {
            station,
            mount: row.int("mount_id"),
            hash: self.key.hash(address, user_agent),
            user_agent: user_agent.chars().filter(|c| !c.is_control()).take(MAX_USER_AGENT).collect(),
            connected_at,
            disconnected_at,
        });
        if self.sessions.len() >= BATCH {
            self.send_sessions()?;
        }
        Ok(())
    }

    fn add_entry(&mut self, station: i64, row: &Row<'_>) -> Result<(), ImportError> {
        self.monitor.advance(1);
        let Limits { earliest, now, .. } = self.limits;
        let Some(started_at) = row.time("timestamp_start").filter(|start| (earliest..=now).contains(start)) else {
            return Ok(());
        };
        self.last_seen = self.last_seen.max(Some(started_at));
        if let Some(mut previous) = self
            .unfinished
            .remove(&station)
            .filter(|previous| previous.started_at <= started_at)
        {
            previous.ended_at = started_at;
            self.finish(previous)?;
        }
        if started_at < self.limits.history {
            *self.expired_entries.entry(station).or_default() += 1;
            return Ok(());
        }

        let is_end = |end: &DateTime<Utc>| (started_at..=now).contains(end);
        let ended_at = row.time("timestamp_end").filter(is_end);
        let title = clean(row.text("title"));
        let entry = Entry {
            station,
            media: row.int("media_id"),
            playlist: row.int("playlist_id"),
            streamer: row.int("streamer_id"),
            is_visible: !row.has("is_visible") || row.flag("is_visible"),
            artist: clean(row.text("artist")),
            album: clean(row.text("album")),
            text: if title.is_empty() { clean(row.text("text")) } else { String::new() },
            title,
            started_at,
            ended_at: started_at,
            listeners_start: row.int("listeners_start").map_or(0, count),
            // AzuraCast writes it together with the end; before, it is 0.
            listeners_end: ended_at.and_then(|_| row.int("listeners_end")).map(count),
        };
        let lasted = || {
            let seconds = row.float("duration").filter(|seconds| *seconds > 0.0)?;
            started_at.checked_add_signed(TimeDelta::try_milliseconds((seconds * 1000.0) as i64)?)
        };
        match ended_at.or_else(|| lasted().filter(is_end)) {
            Some(ended_at) => self.finish(Entry { ended_at, ..entry }),
            None => {
                self.unfinished.insert(station, entry);
                Ok(())
            }
        }
    }

    fn finish(&mut self, entry: Entry) -> Result<(), ImportError> {
        self.entries.push(entry);
        if self.entries.len() >= BATCH {
            self.send_entries()?;
        }
        Ok(())
    }

    fn send_entries(&mut self) -> Result<(), ImportError> {
        let entries = std::mem::take(&mut self.entries);
        self.send(Batch::Entries(entries))
    }

    fn send_sessions(&mut self) -> Result<(), ImportError> {
        let sessions = std::mem::take(&mut self.sessions);
        self.send(Batch::Sessions(sessions))
    }

    /// Waits while the database is behind.
    fn send(&self, batch: Batch) -> Result<(), ImportError> {
        self.batches.blocking_send(batch).map_err(|_| ImportError::Cancelled)
    }
}

/// A row of `play_history`.
struct NewEntry {
    station_id: Uuid,
    kind: &'static str,
    song_id: Option<Uuid>,
    title: String,
    artist: String,
    /// Joined with [`SEPARATOR`].
    artists: String,
    album: String,
    playlist_name: String,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    listeners_start: i32,
    listeners_end: Option<i32>,
}

/// Station, moment by the clock of the station, its time zone, listeners and
/// different listeners.
type NewSample<'a> = (Uuid, NaiveDateTime, &'a str, i32, Option<i32>);

/// What one transaction saves.
enum Rows<'a> {
    Entries(&'a [NewEntry]),
    Sessions(&'a [Session]),
    Samples(&'a [NewSample<'a>], &'a SampleLimits),
}

struct SampleLimits {
    limits: Limits,
    /// Hours after this without listeners were not over yet.
    last_seen: DateTime<Utc>,
}

#[derive(Default)]
struct Stored {
    added: u64,
    /// Samples older than the retention, by station.
    expired: Vec<(Uuid, i64)>,
}

/// Whether a transaction ended so that another one can go on.
fn gave_way(error: &sqlx::Error) -> bool {
    // Lock not available, deadlock detected.
    matches!(
        error.as_database_error().and_then(|error| error.code()).as_deref(),
        Some("55P03" | "40P01")
    )
}

struct Writer<'a> {
    db: &'a PgPool,
    job: &'a Job,
    files: &'a Files,
    saved: &'a Saved,
    targets: HashMap<i64, Target<'a>>,
    names: ArtistNames,
}

impl Writer<'_> {
    /// Saves batches until there are no more. The reader notices when this
    /// ends early, because the channel is dropped.
    async fn write(&self, mut batches: mpsc::Receiver<Batch>) -> Result<(), ImportError> {
        while let Some(batch) = batches.recv().await {
            match batch {
                Batch::Entries(entries) => {
                    let entries: Vec<NewEntry> = entries.into_iter().filter_map(|entry| self.resolve(entry)).collect();
                    let stored = self.store(entries.len(), Rows::Entries(&entries)).await?;
                    self.job.monitor.count(|counts| counts.history += stored.added);
                }
                Batch::Sessions(sessions) => {
                    let stored = self.store(sessions.len(), Rows::Sessions(&sessions)).await?;
                    self.job.monitor.count(|counts| counts.listeners += stored.added);
                }
            }
        }
        Ok(())
    }

    /// Saves rows in a short transaction, again and again while somebody else
    /// holds what it needs.
    async fn store(&self, count: usize, rows: Rows<'_>) -> Result<Stored, ImportError> {
        self.job.monitor.check()?;
        if count == 0 {
            return Ok(Stored::default());
        }
        loop {
            match self.try_store(&rows).await {
                Err(error) if gave_way(&error) => tokio::time::sleep(RETRY_AFTER).await,
                result => return Ok(result.db_error("failed to import statistics")?),
            }
            self.job.monitor.check()?;
        }
    }

    /// Stations, songs and mounts can be deleted at any time. They are locked
    /// before the rows refer to them, or a deletion that is under way would
    /// make the rows invalid.
    async fn try_store(&self, rows: &Rows<'_>) -> Result<Stored, sqlx::Error> {
        let mut tx = self.db.begin().await?;
        // Shorter than the second after which PostgreSQL looks for deadlocks
        // and might end the other transaction.
        sqlx::query("SET LOCAL lock_timeout = '500ms'").execute(&mut *tx).await?;
        let stations: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM stations WHERE id = ANY($1) ORDER BY id FOR KEY SHARE")
            .bind(self.targets.values().map(|target| target.id).collect::<Vec<_>>())
            .fetch_all(&mut *tx)
            .await?;
        let stored = match rows {
            Rows::Entries(entries) => Stored {
                added: insert_entries(&mut tx, &stations, entries).await?,
                ..Stored::default()
            },
            Rows::Sessions(sessions) => Stored {
                added: self.insert_sessions(&mut tx, &stations, sessions).await?,
                ..Stored::default()
            },
            Rows::Samples(samples, limits) => Stored {
                expired: insert_samples(&mut tx, &stations, samples, limits).await?,
                ..Stored::default()
            },
        };
        tx.commit().await?;
        Ok(stored)
    }

    fn resolve(&self, entry: Entry) -> Option<NewEntry> {
        let target = self.targets.get(&entry.station)?;
        let media = entry.media.and_then(|id| self.job.source.media.get(&id));
        let playlist = entry.playlist.and_then(|id| target.playlists.get(&id));
        let kind = if entry.streamer.is_some() {
            "live"
        } else if !entry.is_visible || playlist.is_some_and(|playlist| playlist.is_jingle) {
            "jingle"
        } else {
            "song"
        };

        let (mut title, mut artist, mut album) = (entry.title, entry.artist, entry.album);
        if let Some(media) = media {
            if title.is_empty() {
                title = clean(Some(&media.title));
                if artist.is_empty() {
                    artist = clean(Some(&media.artist));
                }
            }
            if album.is_empty() {
                album = clean(Some(&media.album));
            }
        }
        if let Some(id) = entry.streamer {
            // The artist of a live entry is the DJ. What the DJ played is the
            // title, as DJ software sends it.
            if !title.is_empty() && !artist.is_empty() {
                title = format!("{artist} - {title}");
            }
            artist = target.streamers.get(&id).map_or_else(String::new, |streamer| {
                let name = clean(Some(&streamer.display_name));
                if name.is_empty() {
                    clean(Some(&streamer.username))
                } else {
                    name
                }
            });
        }
        if title.is_empty() {
            title = entry.text;
        }
        let is_song = kind == "song";
        Some(NewEntry {
            station_id: target.id,
            kind,
            song_id: entry.media.filter(|_| is_song).and_then(|id| self.files.songs.get(&id)).copied(),
            artists: if is_song {
                split_artists(&artist, &self.names).join(SEPARATOR)
            } else {
                String::new()
            },
            title,
            artist,
            album,
            playlist_name: playlist.map_or_else(String::new, |playlist| clean(Some(&playlist.name))),
            started_at: entry.started_at,
            ended_at: entry.ended_at,
            listeners_start: entry.listeners_start,
            listeners_end: entry.listeners_end,
        })
    }

    async fn insert_sessions(&self, conn: &mut PgConnection, stations: &[Uuid], sessions: &[Session]) -> Result<u64, sqlx::Error> {
        let station = |session: &Session| self.targets.get(&session.station).map(|target| target.id);
        let mount = |session: &Session| session.mount.and_then(|id| self.saved.mounts.get(&id)).copied();
        let added = sqlx::query(
            "INSERT INTO listener_sessions (station_id, mount_id, listener_hash, user_agent, connected_at, disconnected_at) \
             SELECT c.station_id, m.id, c.hash, c.agent, c.connected_at, c.disconnected_at \
             FROM UNNEST($1::uuid[], $2::uuid[], $3::text[], $4::text[], $5::timestamptz[], $6::timestamptz[]) WITH ORDINALITY \
                  AS c(station_id, mount_id, hash, agent, connected_at, disconnected_at, n) \
             LEFT JOIN (SELECT id FROM station_mounts WHERE id = ANY($2) ORDER BY id FOR KEY SHARE) m ON m.id = c.mount_id \
             WHERE c.station_id = ANY($7) \
             ORDER BY c.n",
        )
        .bind(sessions.iter().map(station).collect::<Vec<_>>())
        .bind(sessions.iter().map(mount).collect::<Vec<_>>())
        .bind(sessions.iter().map(|session| session.hash.as_str()).collect::<Vec<_>>())
        .bind(sessions.iter().map(|session| session.user_agent.as_str()).collect::<Vec<_>>())
        .bind(sessions.iter().map(|session| session.connected_at).collect::<Vec<_>>())
        .bind(sessions.iter().map(|session| session.disconnected_at).collect::<Vec<_>>())
        .bind(stations)
        .execute(conn)
        .await?
        .rows_affected();
        Ok(added)
    }

    /// Hours become samples at their beginning. A day without hours becomes
    /// one at noon UTC: the chart of 30 days has a point for each day in UTC
    /// and would be half empty otherwise. Averages by the hour are slightly
    /// off at noon until these days are older than 30 days. The different
    /// listeners of a whole day are far more than those of a moment, which
    /// that column is about, so they stay unknown.
    async fn save_samples(&self, rest: &Rest, limits: Limits) -> Result<(), ImportError> {
        let with_hours: HashSet<(i64, NaiveDate)> = rest.hours.iter().map(|hour| (hour.station, hour.moment.date())).collect();
        let days = rest.days.iter().filter_map(|day| {
            let date = day.moment.date();
            let target = self
                .targets
                .get(&day.station)
                .filter(|_| !with_hours.contains(&(day.station, date)))?;
            Some((target.id, date.and_hms_opt(12, 0, 0)?, "UTC", day.listeners, None))
        });
        let hours = rest.hours.iter().filter_map(|hour| {
            let target = self.targets.get(&hour.station)?;
            Some((
                target.id,
                hour.moment,
                target.station.timezone.as_str(),
                hour.listeners,
                hour.unique,
            ))
        });
        let mut samples: Vec<NewSample> = hours.chain(days).collect();
        if samples.is_empty() {
            return Ok(());
        }

        let zones: Vec<&str> = self.targets.values().map(|target| target.station.timezone.as_str()).collect();
        let known: HashSet<String> = sqlx::query_scalar::<_, String>("SELECT name FROM pg_timezone_names WHERE name = ANY($1)")
            .bind(&zones)
            .fetch_all(self.db)
            .await
            .db_error("failed to look up time zones")?
            .into_iter()
            .collect();
        for sample in &mut samples {
            if !known.contains(sample.2) {
                sample.2 = "UTC";
            }
        }
        let limits = SampleLimits {
            limits,
            last_seen: rest.last_seen.unwrap_or(limits.now),
        };
        for samples in samples.chunks(BATCH) {
            let stored = self.store(samples.len(), Rows::Samples(samples, &limits)).await?;
            for (station, count) in stored.expired {
                if let Some(target) = self.targets.values().find(|target| target.id == station) {
                    self.job
                        .monitor
                        .notice_count(Some(target.name), NoticeCode::ListenersExpired, None, count.unsigned_abs());
                }
            }
        }
        Ok(())
    }
}

/// Only of `stations`, which are locked. An entry whose song is gone keeps
/// its text.
async fn insert_entries(conn: &mut PgConnection, stations: &[Uuid], rows: &[NewEntry]) -> Result<u64, sqlx::Error> {
    let added = sqlx::query(
        "INSERT INTO play_history \
             (station_id, kind, song_id, title, artist, artists, album, playlist_name, started_at, ended_at, \
              listeners_start, listeners_end) \
         SELECT e.station_id, e.kind, s.id, e.title, e.artist, string_to_array(e.artists, $13), e.album, e.playlist_name, \
                e.started_at, e.ended_at, e.listeners_start, e.listeners_end \
         FROM UNNEST($1::uuid[], $2::text[], $3::uuid[], $4::text[], $5::text[], $6::text[], $7::text[], $8::text[], \
                     $9::timestamptz[], $10::timestamptz[], $11::int[], $12::int[]) WITH ORDINALITY \
              AS e(station_id, kind, song_id, title, artist, artists, album, playlist_name, started_at, ended_at, \
                   listeners_start, listeners_end, n) \
         LEFT JOIN (SELECT id FROM songs WHERE id = ANY($3) ORDER BY id FOR KEY SHARE) s ON s.id = e.song_id \
         WHERE e.station_id = ANY($14) \
         ORDER BY e.n",
    )
    .bind(rows.iter().map(|row| row.station_id).collect::<Vec<_>>())
    .bind(rows.iter().map(|row| row.kind).collect::<Vec<_>>())
    .bind(rows.iter().map(|row| row.song_id).collect::<Vec<_>>())
    .bind(rows.iter().map(|row| row.title.as_str()).collect::<Vec<_>>())
    .bind(rows.iter().map(|row| row.artist.as_str()).collect::<Vec<_>>())
    .bind(rows.iter().map(|row| row.artists.as_str()).collect::<Vec<_>>())
    .bind(rows.iter().map(|row| row.album.as_str()).collect::<Vec<_>>())
    .bind(rows.iter().map(|row| row.playlist_name.as_str()).collect::<Vec<_>>())
    .bind(rows.iter().map(|row| row.started_at).collect::<Vec<_>>())
    .bind(rows.iter().map(|row| row.ended_at).collect::<Vec<_>>())
    .bind(rows.iter().map(|row| row.listeners_start).collect::<Vec<_>>())
    .bind(rows.iter().map(|row| row.listeners_end).collect::<Vec<_>>())
    .bind(SEPARATOR)
    .bind(stations)
    .execute(conn)
    .await?
    .rows_affected();
    Ok(added)
}

/// Returns how many are older than the retention, by station.
async fn insert_samples(
    conn: &mut PgConnection,
    stations: &[Uuid],
    samples: &[NewSample<'_>],
    SampleLimits { limits, last_seen }: &SampleLimits,
) -> Result<Vec<(Uuid, i64)>, sqlx::Error> {
    // AzuraCast fills the hours of the current day in advance, with 0
    // listeners. When clocks are set forward, two of its hours are one.
    sqlx::query_as(
        "WITH sample AS ( \
             SELECT * \
             FROM (SELECT c.station_id, c.listeners, c.unique_listeners, c.moment AT TIME ZONE c.tz AS recorded_at \
                   FROM UNNEST($1::uuid[], $2::timestamp[], $3::text[], $4::int[], $5::int[]) \
                        AS c(station_id, moment, tz, listeners, unique_listeners)) known \
             WHERE station_id = ANY($6) AND recorded_at BETWEEN $7 AND $8 AND (listeners > 0 OR recorded_at <= $9)), \
         added AS ( \
             INSERT INTO listener_stats (station_id, listeners, unique_listeners, recorded_at) \
             SELECT station_id, listeners, unique_listeners, recorded_at FROM sample WHERE recorded_at >= $10 \
             ON CONFLICT (station_id, recorded_at) DO NOTHING) \
         SELECT station_id, COUNT(*) FROM sample WHERE recorded_at < $10 GROUP BY station_id",
    )
    .bind(samples.iter().map(|sample| sample.0).collect::<Vec<_>>())
    .bind(samples.iter().map(|sample| sample.1).collect::<Vec<_>>())
    .bind(samples.iter().map(|sample| sample.2).collect::<Vec<_>>())
    .bind(samples.iter().map(|sample| sample.3).collect::<Vec<_>>())
    .bind(samples.iter().map(|sample| sample.4).collect::<Vec<_>>())
    .bind(stations)
    .bind(limits.earliest)
    .bind(limits.now)
    .bind(*last_seen)
    .bind(limits.listeners)
    .fetch_all(conn)
    .await
}

/// A number of listeners.
fn count(number: i64) -> i32 {
    i32::try_from(number.max(0)).unwrap_or(i32::MAX)
}

/// Without control characters, which PostgreSQL partly refuses.
fn clean(text: Option<&str>) -> String {
    text.unwrap_or_default().trim().chars().filter(|c| !c.is_control()).collect()
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;

    use tempfile::TempDir;

    use super::super::source::Source;
    use super::super::testsupport::{config, everything, job, media, playlist, source, station};
    use super::*;
    use crate::events::testsupport::user;
    use crate::test_db::run_with_test_db;

    const HISTORY: &[&str] = &[
        "`id` int(11)",
        "`station_id` int(11)",
        "`timestamp_start` datetime(6)",
        "`listeners_start` int(11)",
        "`timestamp_end` datetime(6)",
        "`listeners_end` int(11)",
        "`playlist_id` int(11)",
        "`media_id` int(11)",
        "`duration` double",
        "`streamer_id` int(11)",
        "`text` varchar(512)",
        "`artist` varchar(255)",
        "`title` varchar(255)",
        "`album` varchar(200)",
        "`is_visible` tinyint(1)",
    ];
    const LISTENER: &[&str] = &[
        "`id` int(11)",
        "`station_id` int(11)",
        "`listener_uid` int(11)",
        "`listener_ip` varchar(45)",
        "`listener_user_agent` varchar(255)",
        "`timestamp_start` datetime(6)",
        "`timestamp_end` datetime(6)",
        "`listener_hash` varchar(32)",
        "`mount_id` int(11)",
    ];
    const ANALYTICS: &[&str] = &[
        "`id` int(11)",
        "`station_id` int(11)",
        "`type` varchar(15)",
        "`number_min` int(11)",
        "`number_max` int(11)",
        "`number_avg` decimal(10,2)",
        "`moment` datetime",
        "`number_unique` int(11)",
    ];

    /// A table as `mariadb-dump` writes it.
    fn table(name: &str, columns: &[&str], rows: &[String]) -> String {
        let columns: String = columns.iter().map(|column| format!("  {column} DEFAULT NULL,\n")).collect();
        let rows: Vec<String> = rows.iter().map(|row| format!("({row})")).collect();
        format!(
            "DROP TABLE IF EXISTS `{name}`;\nCREATE TABLE `{name}` (\n{columns}  PRIMARY KEY (`id`)\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;\n\n\
             LOCK TABLES `{name}` WRITE;\nINSERT INTO `{name}` VALUES\n{};\nUNLOCK TABLES;\n\n",
            rows.join(",\n")
        )
    }

    /// Whole seconds, on the hour, so times survive the way unchanged.
    fn this_hour() -> DateTime<Utc> {
        let now = Utc::now().timestamp();
        DateTime::from_timestamp(now - now % 3_600, 0).unwrap()
    }

    fn sql(time: DateTime<Utc>) -> String {
        time.format("'%Y-%m-%d %H:%M:%S.000000'").to_string()
    }

    /// Every station of `source` with its history, saved so far.
    async fn prepare(db: &PgPool, dir: &TempDir, source: Source, dump: &str) -> (Job, Saved) {
        let owner = user(db, "importer", "admin").await;
        let selection = everything(&source);
        let mut job = job(source, selection, config(dir.path()), owner);
        job.dump = dir.path().join("db.sql");
        std::fs::write(&job.dump, dump).unwrap();
        let mut saved = Saved::default();
        for (station, _, id) in job.stations() {
            sqlx::query("INSERT INTO stations (id, name, created_by) VALUES ($1, $2, $3)")
                .bind(id)
                .bind(&station.name)
                .bind(owner)
                .execute(db)
                .await
                .unwrap();
            saved.station_names.insert(station.id, station.name.clone());
        }
        (job, saved)
    }

    /// A reader and a writer that wait for each other fail the test.
    async fn run(db: &PgPool, job: &Job, files: &Files, saved: &Saved) -> Result<(), ImportError> {
        tokio::time::timeout(Duration::from_secs(60), save(db, job, files, saved))
            .await
            .expect("the import hangs")
    }

    /// Code, station and number of every notice.
    fn notices(job: &Job) -> Vec<(NoticeCode, Option<String>, Option<u64>)> {
        let notices = job.monitor.notices().into_iter();
        notices.map(|notice| (notice.code, notice.station, notice.count)).collect()
    }

    async fn rows_of(db: &PgPool, table: &str) -> i64 {
        sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(db)
            .await
            .unwrap()
    }

    #[derive(Debug, PartialEq, sqlx::FromRow)]
    struct Played {
        kind: String,
        song_id: Option<Uuid>,
        title: String,
        artist: String,
        artists: Vec<String>,
        album: String,
        playlist_name: String,
        started_at: DateTime<Utc>,
        ended_at: Option<DateTime<Utc>>,
        listeners_start: i32,
        listeners_end: Option<i32>,
    }

    async fn played(db: &PgPool) -> Vec<Played> {
        sqlx::query_as("SELECT * FROM play_history ORDER BY id")
            .fetch_all(db)
            .await
            .unwrap()
    }

    fn radio() -> Station {
        let mut radio = station(1, "Radio");
        let mut idents = playlist(6, "Idents");
        idents.is_jingle = true;
        radio.playlists = vec![playlist(5, "Hits"), idents];
        radio.streamers = vec![Streamer {
            id: 3,
            username: "anna".into(),
            password_hash: String::new(),
            display_name: "DJ Anna".into(),
            comments: String::new(),
            is_active: true,
            enforce_schedule: false,
            schedule: Vec::new(),
        }];
        radio
    }

    #[tokio::test]
    async fn the_history_becomes_finished_entries() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let start = this_hour() - TimeDelta::hours(10);
            let at = |seconds| start + TimeDelta::seconds(seconds);
            let rows = [
                format!(
                    "1,1,{},3,{},5,5,7,200,NULL,'x','Ann feat. Bob','It\\'s','Album',1",
                    sql(at(0)),
                    sql(at(200))
                ),
                format!(
                    "2,1,{},5,{},6,NULL,NULL,NULL,3,'x','Guest','Set',NULL,1",
                    sql(at(200)),
                    sql(at(800))
                ),
                format!("3,1,{},6,{},6,6,8,5,NULL,'x','','Ident',NULL,0", sql(at(800)), sql(at(805))),
                // Another station that was not chosen.
                format!("4,2,{},1,NULL,0,NULL,NULL,NULL,NULL,'Foreign',NULL,NULL,NULL,1", sql(at(806))),
                // Without an end: until the next one, and for its duration.
                format!("5,1,{},6,NULL,0,NULL,NULL,NULL,NULL,'Only text',NULL,NULL,NULL,1", sql(at(805))),
                format!("6,1,{},7,NULL,0,5,NULL,100.5,NULL,'x','Ann','Long',NULL,1", sql(at(900))),
                format!("7,1,{},7,NULL,0,5,NULL,100,NULL,'x','Ann','Old',NULL,1", sql(at(-400 * 86_400))),
                format!("8,1,{},7,NULL,0,5,NULL,100,NULL,'x','Ann','Future',NULL,1", sql(at(2 * 86_400))),
                "9,1,'1999-12-31 00:00:00.000000',7,NULL,0,5,NULL,100,NULL,'x','Ann','Nonsense',NULL,1".into(),
                // On air during the backup.
                format!("10,1,{},7,NULL,0,5,NULL,NULL,NULL,'x','Ann','Open',NULL,1", sql(at(2_000))),
            ];
            let mut radio = radio();
            radio.history = 9;
            let dir = tempfile::tempdir().unwrap();
            let source = source(vec![radio], vec![media(7, "a.mp3"), media(8, "b.mp3")]);
            let (job, saved) = prepare(db, &dir, source, &table("song_history", HISTORY, &rows)).await;
            let song: Uuid = sqlx::query_scalar("INSERT INTO songs (title, file_path, duration) VALUES ('S', 's.mp3', 200) RETURNING id")
                .fetch_one(db)
                .await
                .unwrap();
            // Number 8 is a jingle, which is no song of the library.
            let files = Files {
                songs: HashMap::from([(7, song), (8, song)]),
                ..Files::default()
            };
            run(db, &job, &files, &saved).await.unwrap();

            let entry = |kind: &str, title: &str, artist: &str, from, to: DateTime<Utc>, listeners: (i32, Option<i32>)| Played {
                kind: kind.into(),
                song_id: None,
                title: title.into(),
                artist: artist.into(),
                artists: Vec::new(),
                album: String::new(),
                playlist_name: String::new(),
                started_at: at(from),
                ended_at: Some(to),
                listeners_start: listeners.0,
                listeners_end: listeners.1,
            };
            assert_eq!(
                played(db).await,
                [
                    Played {
                        song_id: Some(song),
                        artists: vec!["Ann".into(), "Bob".into()],
                        album: "Album".into(),
                        playlist_name: "Hits".into(),
                        ..entry("song", "It's", "Ann feat. Bob", 0, at(200), (3, Some(5)))
                    },
                    entry("live", "Guest - Set", "DJ Anna", 200, at(800), (5, Some(6))),
                    Played {
                        playlist_name: "Idents".into(),
                        ..entry("jingle", "Ident", "", 800, at(805), (6, Some(6)))
                    },
                    entry("song", "Only text", "", 805, at(900), (6, None)),
                    Played {
                        artists: vec!["Ann".into()],
                        playlist_name: "Hits".into(),
                        ..entry("song", "Long", "Ann", 900, at(1_000) + TimeDelta::milliseconds(500), (7, None))
                    },
                ]
            );
            assert_eq!(job.monitor.counts().history, 5);
            assert_eq!(notices(&job), [(NoticeCode::HistoryExpired, Some("Radio".into()), Some(1))]);
            assert_eq!(job.monitor.progress().1, 9, "every entry of the station counts as done");
        })
        .await;
    }

    #[tokio::test]
    async fn reads_unix_times_and_tables_without_newer_columns() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let start = this_hour() - TimeDelta::hours(5);
            let columns: Vec<String> = HISTORY[..HISTORY.len() - 2]
                .iter()
                .map(|column| column.replace("datetime(6)", "int(11)"))
                .collect();
            let columns: Vec<&str> = columns.iter().map(String::as_str).collect();
            let time = |seconds: i64| start.timestamp() + seconds;
            let rows = [
                format!("1,1,{},3,{},5,5,7,200,NULL,'x','Ann','Song'", time(0), time(200)),
                format!("2,1,{},3,0,0,6,NULL,NULL,NULL,'x','','Ident'", time(200)),
                format!("3,1,{},3,{},3,5,7,200,NULL,'',NULL,''", time(210), time(400)),
            ];
            let dir = tempfile::tempdir().unwrap();
            let mut known = media(7, "a.mp3");
            known.album = "From the file".into();
            let source = source(vec![radio()], vec![known]);
            let (job, saved) = prepare(db, &dir, source, &table("song_history", &columns, &rows)).await;
            run(db, &job, &Files::default(), &saved).await.unwrap();

            let entries: Vec<(String, String, String, i64)> = played(db)
                .await
                .into_iter()
                .map(|row| {
                    (
                        row.kind,
                        row.title,
                        row.album,
                        (row.ended_at.unwrap() - row.started_at).num_seconds(),
                    )
                })
                .collect();
            assert_eq!(
                entries,
                [
                    ("song".into(), "Song".into(), "From the file".into(), 200),
                    ("jingle".into(), "Ident".into(), String::new(), 10),
                    ("song".into(), "Song 7".into(), "From the file".into(), 190),
                ]
            );
        })
        .await;
    }

    #[tokio::test]
    async fn hours_follow_the_clock_of_the_station_and_days_fill_the_gaps() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let now = this_hour();
            // Tokyo is 9 hours ahead all year.
            let local = |time: DateTime<Utc>| time + TimeDelta::hours(9);
            let hour = now - TimeDelta::hours(3);
            let midnight = |days| {
                local(hour - TimeDelta::days(days))
                    .date_naive()
                    .and_hms_opt(0, 0, 0)
                    .unwrap()
                    .and_utc()
            };
            let analytics = [
                format!("1,1,'day',0,9,3.00,{},40", sql(midnight(0))),
                format!("2,NULL,'day',0,9,3.00,{},40", sql(midnight(0))),
                format!("3,1,'day',0,9,6.50,{},40", sql(midnight(10))),
                format!("4,1,'day',0,9,6.00,{},40", sql(midnight(100))),
                format!("5,1,'hour',1,9,2.60,{},4", sql(local(hour))),
                format!("6,NULL,'hour',1,9,2.60,{},4", sql(local(hour))),
                // Filled in before it began.
                format!("7,1,'hour',0,0,0.00,{},0", sql(local(now - TimeDelta::hours(1)))),
            ];
            let history = [format!(
                "1,1,{},3,{},5,5,NULL,200,NULL,'x','Ann','Song','',1",
                sql(now - TimeDelta::hours(2)),
                sql(now - TimeDelta::minutes(110))
            )];
            let dump = table("analytics", ANALYTICS, &analytics) + &table("song_history", HISTORY, &history);
            let mut radio = radio();
            radio.timezone = "Asia/Tokyo".into();
            let dir = tempfile::tempdir().unwrap();
            let (job, saved) = prepare(db, &dir, source(vec![radio], Vec::new()), &dump).await;
            run(db, &job, &Files::default(), &saved).await.unwrap();

            let samples: Vec<(DateTime<Utc>, i32, Option<i32>)> =
                sqlx::query_as("SELECT recorded_at, listeners, unique_listeners FROM listener_stats ORDER BY recorded_at")
                    .fetch_all(db)
                    .await
                    .unwrap();
            assert_eq!(samples, [(midnight(10) + TimeDelta::hours(12), 7, None), (hour, 3, Some(4))]);
            assert_eq!(notices(&job), [(NoticeCode::ListenersExpired, Some("Radio".into()), Some(1))]);
        })
        .await;
    }

    #[tokio::test]
    async fn listeners_are_those_of_surcast_and_keep_their_address_to_themselves() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let start = this_hour() - TimeDelta::hours(5);
            let end = start + TimeDelta::minutes(20);
            let long_ago = start - TimeDelta::days(100);
            let rows = [
                format!("1,1,11,'192.0.2.7','VLC/3.0',{},{},'0cc175b9c0f1b6a8',4", sql(start), sql(end)),
                format!("2,1,12,'192.0.2.8','VLC/3.0',{},NULL,'92eb5ffee6ae2fec',4", sql(start)),
                format!(
                    "3,1,13,'192.0.2.9','VLC/3.0',{},{},'4a8a08f09d37b737',4",
                    sql(long_ago),
                    sql(long_ago)
                ),
                format!("4,1,14,'','VLC/3.0',{},{},'8277e0910d750195',9", sql(start), sql(end)),
                format!("5,1,15,'','VLC/3.0',{},{},'e1671797c52e15f7',NULL", sql(start), sql(end)),
            ];
            let dir = tempfile::tempdir().unwrap();
            let dump = table("listener", LISTENER, &rows);
            let (job, mut saved) = prepare(db, &dir, source(vec![radio()], Vec::new()), &dump).await;
            let mount: Uuid = sqlx::query_scalar("INSERT INTO station_mounts (station_id, path) VALUES ($1, '/a.mp3') RETURNING id")
                .bind(job.station_ids[&1])
                .fetch_one(db)
                .await
                .unwrap();
            saved.mounts.insert(4, mount);
            run(db, &job, &Files::default(), &saved).await.unwrap();

            type Session = (Option<Uuid>, String, String, DateTime<Utc>, Option<DateTime<Utc>>);
            let sessions: Vec<Session> = sqlx::query_as(
                "SELECT mount_id, listener_hash, user_agent, connected_at, disconnected_at FROM listener_sessions ORDER BY id",
            )
            .fetch_all(db)
            .await
            .unwrap();
            let live = ListenerKey::new(&job.config.jwt_secret).hash("192.0.2.7", "VLC/3.0");
            assert_eq!(sessions.len(), 3);
            assert_eq!(sessions[0], (Some(mount), live, "VLC/3.0".into(), start, Some(end)));
            assert_eq!((sessions[1].0, sessions[2].0), (None, None));
            assert_ne!(sessions[1].1, sessions[2].1, "two people without an address");
            assert_eq!(job.monitor.counts().listeners, 3);
            assert_eq!(notices(&job), [(NoticeCode::ListenersExpired, Some("Radio".into()), Some(1))]);

            let stored: String = sqlx::query_scalar("SELECT string_agg(to_jsonb(s)::text, ' ') FROM listener_sessions s")
                .fetch_one(db)
                .await
                .unwrap();
            assert!(!stored.contains("192.0.2.") && !stored.contains("8277e0910d750195"), "{stored}");
        })
        .await;
    }

    /// Entries of a second each, the last one an hour ago. `station` tells
    /// whose each is.
    fn many(count: i64, station: impl Fn(i64) -> i64) -> String {
        let start = this_hour() - TimeDelta::hours(1) - TimeDelta::seconds(count);
        let rows: Vec<String> = (0..count)
            .map(|n| {
                let (from, to) = (start + TimeDelta::seconds(n), start + TimeDelta::seconds(n + 1));
                format!(
                    "{n},{},{},1,{},1,5,7,1,NULL,'x','Ann','Song {n}','',1",
                    station(n),
                    sql(from),
                    sql(to)
                )
            })
            .collect();
        table("song_history", HISTORY, &rows)
    }

    #[tokio::test]
    async fn saves_more_than_one_batch_in_order() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let count = 2 * BATCH as i64 + 500;
            let dir = tempfile::tempdir().unwrap();
            let dump = many(count, |_| 1);
            let (job, saved) = prepare(db, &dir, source(vec![radio()], Vec::new()), &dump).await;
            run(db, &job, &Files::default(), &saved).await.unwrap();
            assert_eq!(rows_of(db, "play_history").await, count);
            assert_eq!(job.monitor.counts().history, count as u64);
            let misplaced: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM (SELECT title, ROW_NUMBER() OVER (ORDER BY id) - 1 AS n FROM play_history) h WHERE title <> 'Song ' || n",
            )
            .fetch_one(db)
            .await
            .unwrap();
            assert_eq!(misplaced, 0);
        })
        .await;
    }

    #[tokio::test]
    async fn failing_and_cancelling_end_both_sides_and_keep_what_was_saved() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            // More than may wait, so the reader depends on the writer.
            let dump = many(((WAITING + 6) * BATCH) as i64, |_| 1);
            let dir = tempfile::tempdir().unwrap();
            let (job, saved) = prepare(db, &dir, source(vec![radio()], Vec::new()), &dump).await;
            sqlx::query("ALTER TABLE play_history ADD CHECK (title <> 'Song 4500')")
                .execute(db)
                .await
                .unwrap();
            let failed = run(db, &job, &Files::default(), &saved).await;
            assert!(matches!(failed, Err(ImportError::Failed(_))), "{failed:?}");
            let kept = 2 * BATCH as i64;
            assert_eq!(rows_of(db, "play_history").await, kept);
            assert_eq!(job.monitor.counts().history, kept as u64);

            job.monitor.cancel();
            let cancelled = run(db, &job, &Files::default(), &saved).await;
            assert!(matches!(cancelled, Err(ImportError::Cancelled)), "{cancelled:?}");
            assert_eq!(rows_of(db, "play_history").await, kept);
        })
        .await;
    }

    /// A song of the library that is number 7 of AzuraCast.
    async fn song(db: &PgPool) -> Files {
        let song: Uuid = sqlx::query_scalar("INSERT INTO songs (title, file_path, duration) VALUES ('S', 's.mp3', 200) RETURNING id")
            .fetch_one(db)
            .await
            .unwrap();
        Files {
            songs: HashMap::from([(7, song)]),
            ..Files::default()
        }
    }

    #[tokio::test]
    async fn songs_and_stations_can_be_deleted_while_the_dump_is_read() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let source = source(vec![radio(), station(2, "Second")], Vec::new());
            let (mut job, saved) = prepare(db, &dir, source, "").await;
            let files = song(db).await;

            // Half of the last 1000 entries are of the second station. They
            // follow once it and the song are deleted.
            let dump = many(4_000, |n| if n < 3_000 { 1 } else { 1 + n % 2 });
            let (first, last) = dump.split_at(dump.find("\n(3000,").unwrap());
            let (first, last) = (first.to_owned(), last.to_owned());
            job.dump = dir.path().join("pipe");
            let path = std::ffi::CString::new(job.dump.as_os_str().as_bytes()).unwrap();
            // SAFETY: `path` is a valid C string.
            assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
            let (go_on, deleted) = std::sync::mpsc::channel::<()>();
            let pipe = job.dump.clone();
            std::thread::spawn(move || {
                let mut pipe = std::fs::OpenOptions::new().write(true).open(pipe).unwrap();
                let _ = pipe.write_all(first.as_bytes());
                if deleted.recv().is_ok() {
                    let _ = pipe.write_all(last.as_bytes());
                }
            });

            let delete = async {
                while rows_of(db, "play_history").await == 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                sqlx::query("DELETE FROM songs").execute(db).await.unwrap();
                sqlx::query("DELETE FROM stations WHERE name = 'Second'").execute(db).await.unwrap();
                go_on.send(()).unwrap();
            };
            let both = async { tokio::join!(run(db, &job, &files, &saved), delete) };
            let (result, ()) = tokio::time::timeout(Duration::from_secs(30), both)
                .await
                .expect("nothing is saved yet, or the song is locked");
            result.unwrap();

            let entries = played(db).await;
            assert_eq!(entries.len(), 3_500);
            assert!(entries.iter().all(|entry| entry.song_id.is_none() && entry.artists == ["Ann"]));
            assert_eq!(job.monitor.counts().history, 3_500);
        })
        .await;
    }

    #[tokio::test]
    async fn a_deletion_under_way_does_not_fail_the_import() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let hour = this_hour() - TimeDelta::hours(3);
            let end = hour + TimeDelta::minutes(5);
            let samples = [format!("1,2,'hour',1,9,2.00,{},2", sql(hour))];
            let sessions = [format!(
                "1,2,11,'192.0.2.7','VLC/3.0',{},{},'0cc175b9c0f1b6a8',4",
                sql(hour),
                sql(end)
            )];
            let dump = table("analytics", ANALYTICS, &samples) + &table("listener", LISTENER, &sessions) + &many(2, |n| 1 + n);
            let dir = tempfile::tempdir().unwrap();
            let source = source(vec![radio(), station(2, "Second")], Vec::new());
            let (job, saved) = prepare(db, &dir, source, &dump).await;
            let files = song(db).await;

            for deletion in ["DELETE FROM songs", "DELETE FROM stations WHERE name = 'Second'"] {
                let mut transaction = db.begin().await.unwrap();
                sqlx::query(deletion).execute(&mut *transaction).await.unwrap();
                let commit = async {
                    // Longer than a batch waits.
                    tokio::time::sleep(Duration::from_millis(800)).await;
                    transaction.commit().await.unwrap();
                };
                let (result, ()) = tokio::join!(run(db, &job, &files, &saved), commit);
                result.unwrap();
            }

            // The first import saved an entry of each station, the second one
            // only that of the station that is left.
            let entries = played(db).await;
            assert_eq!(entries.len(), 2);
            assert!(entries.iter().all(|entry| entry.title == "Song 0" && entry.song_id.is_none()));
            assert_eq!(rows_of(db, "listener_sessions").await, 0);
            assert_eq!(rows_of(db, "listener_stats").await, 0);
            let counts = job.monitor.counts();
            assert_eq!((counts.history, counts.listeners), (3, 1));
        })
        .await;
    }
}
