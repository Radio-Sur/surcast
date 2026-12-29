//! What is on air, for websites and players. Public; the shape is the one of
//! AzuraCast, which players in the wild read, so no field may change its name.

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::Json;
use chrono::{DateTime, Utc};
use futures::stream::{self, BoxStream};
use futures::StreamExt;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::watch;
use tokio::time::Instant;
use uuid::Uuid;

use crate::api::router::{AppState, StreamersMap};
use crate::errors::{AppError, DbResult};
use crate::icecast::models::public_url;
use crate::listeners::MountCount;
use crate::live::LiveStatus;
use crate::mounts::models::Mount;
use crate::songs::artists::artists_sql;
use crate::stations::handlers::stream::StationEvent;
use crate::stations::models::Station;
use crate::stations::repository;
use crate::stats::history;
use crate::streamer::{Announced, EmergencyStatus, SongInfo, StationStreamer, StatusEvent};
use crate::util::url_encode;

/// Listener counts change all the time; a stream repeats itself for them at
/// most this often.
const LISTENERS_INTERVAL: Duration = Duration::from_secs(10);
/// How long a station may take to tell its state. One that takes longer is
/// shown like one that cannot tell.
const STATUS_TIMEOUT: Duration = Duration::from_secs(2);
const HISTORY_LENGTH: usize = 5;

/// What listeners are told a station plays.
#[derive(Default)]
struct Program {
    status: Option<StatusEvent>,
    song: Option<SongInfo>,
    /// Set when `song` is over but stays the one listeners see: when it began.
    began: Option<DateTime<Utc>>,
}

impl Program {
    fn new(status: Option<StatusEvent>, streamer: Option<&StationStreamer>) -> Self {
        let Some(streamer) = streamer else {
            return Self { status, ..Self::default() };
        };
        // The status names its item; the queue may have moved on since.
        let item = match &status {
            Some(StatusEvent::State { queue_item_id, .. } | StatusEvent::SongChange { queue_item_id, .. }) => *queue_item_id,
            None => None,
        };
        let song = item
            .and_then(|item| streamer.song_info(item))
            .or_else(|| streamer.current_song_info());
        Self { status, song, began: None }.without_hidden_title(|| streamer.announced())
    }

    /// Puts the item before a jingle that hides its title back in place.
    fn without_hidden_title(self, announced: impl FnOnce() -> Option<Announced>) -> Self {
        let is_replaced = matches!(
            self.status,
            Some(
                StatusEvent::State { live: Some(_), .. }
                    | StatusEvent::State { emergency: Some(_), .. }
                    | StatusEvent::SongChange { live: Some(_), .. }
            )
        );
        if is_replaced || self.song.as_ref().is_none_or(|song| song.show_title) {
            return self;
        }
        announced().map_or_else(Self::default, |Announced { item, since }| Self {
            status: None,
            song: Some(item),
            began: Some(since),
        })
    }
}

/// A station with everything its snapshot takes from the streamer.
struct OnAir {
    station: Station,
    program: Program,
}

pub async fn nowplaying(State(state): State<AppState>) -> Result<Json<Vec<Value>>, AppError> {
    let stations = repository::find_all_stations(&state.db).await?;
    let on_air = futures::future::join_all(stations.into_iter().map(|station| async {
        let streamer = get_streamer(&state.streamers, station.id);
        OnAir {
            program: Program::new(current_status(streamer.as_deref()).await, streamer.as_deref()),
            station,
        }
    }))
    .await;
    snapshots(&state, on_air).await.map(Json)
}

pub async fn sse_nowplaying(
    State(state): State<AppState>,
) -> Result<Sse<impl futures::Stream<Item = Result<Event, Infallible>>>, AppError> {
    let stations = repository::find_all_stations(&state.db).await?;
    let snapshots = stations.into_iter().map(|station| {
        let (tx, rx) = watch::channel(None);
        tokio::spawn(watch_station(state.clone(), station.id, tx));
        newest(rx)
    });
    let events = stream::select_all(snapshots).map(Ok::<_, Infallible>);
    Ok(Sse::new(events).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

/// The snapshots of one station. Each takes the place of the one before, also
/// when the client has not read that yet, so nothing piles up for a slow one.
fn newest(rx: watch::Receiver<Option<Event>>) -> BoxStream<'static, Event> {
    stream::unfold(rx, |mut rx| async move {
        rx.changed().await.ok()?;
        let event = rx.borrow_and_update().clone()?;
        Some((event, rx))
    })
    .boxed()
}

/// Sends a snapshot now and after every change, until the client or the
/// station is gone.
async fn watch_station(state: AppState, station_id: Uuid, tx: watch::Sender<Option<Event>>) {
    let mut lifecycle = state.lifecycle.subscribe_notifications();
    let mut history = history::subscribe();
    let mut listeners = state.listeners.subscribe();
    'streamer: loop {
        let streamer = get_streamer(&state.streamers, station_id);
        // Subscribe before reading the initial state, so a change during the
        // snapshot is buffered and cannot be lost between snapshot and SSE.
        let mut statuses = streamer.as_ref().map(|streamer| streamer.subscribe_status());
        let mut status = current_status(streamer.as_deref()).await;
        loop {
            match snapshot(&state, station_id, Program::new(status, streamer.as_deref())).await {
                Ok(Some(payload)) => {
                    if tx.send(Some(nowplaying_event(payload))).is_err() {
                        return;
                    }
                }
                Ok(None) => return,
                Err(error) => tracing::warn!(%station_id, %error, "now-playing snapshot failed"),
            }

            let sent = Instant::now();
            let mut listeners_changed = false;
            status = loop {
                tokio::select! {
                    _ = tx.closed() => return,
                    status = next_status(&mut statuses) => match status {
                        Ok(status) => break Some(status),
                        Err(RecvError::Lagged(_)) => break current_status(streamer.as_deref()).await,
                        Err(RecvError::Closed) => continue 'streamer,
                    },
                    event = lifecycle.recv() => match event {
                        Ok(StationEvent::Lifecycle { station_id: changed }) if changed == station_id => continue 'streamer,
                        Err(RecvError::Lagged(_)) => continue 'streamer,
                        Err(RecvError::Closed) => return,
                        _ => {}
                    },
                    // The previous song is stored a moment after its successor
                    // was announced.
                    changed = history.recv() => match changed {
                        Ok(changed) if changed != station_id => {}
                        _ => break current_status(streamer.as_deref()).await,
                    },
                    update = listeners.recv() => match update {
                        Ok(update) if update.station_id != station_id => {}
                        _ => listeners_changed = true,
                    },
                    _ = tokio::time::sleep_until(sent + LISTENERS_INTERVAL), if listeners_changed => {
                        break current_status(streamer.as_deref()).await;
                    }
                }
            };
        }
    }
}

async fn next_status(statuses: &mut Option<broadcast::Receiver<StatusEvent>>) -> Result<StatusEvent, RecvError> {
    match statuses {
        Some(statuses) => statuses.recv().await,
        None => std::future::pending().await,
    }
}

async fn current_status(streamer: Option<&StationStreamer>) -> Option<StatusEvent> {
    in_time(STATUS_TIMEOUT, streamer?.status()).await
}

async fn in_time<E>(limit: Duration, status: impl Future<Output = Result<StatusEvent, E>>) -> Option<StatusEvent> {
    tokio::time::timeout(limit, status).await.ok()?.ok()
}

fn nowplaying_event(payload: Value) -> Event {
    Event::default().data(nowplaying_event_data(payload))
}

fn nowplaying_event_data(payload: Value) -> String {
    let station = payload["station"]["shortcode"].as_str().unwrap_or_default();
    json!({"station":station,"np":payload}).to_string()
}

fn get_streamer(streamers: &StreamersMap, station_id: Uuid) -> Option<Arc<StationStreamer>> {
    streamers
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&station_id)
        .cloned()
}

/// `None` when the station does not exist any more.
async fn snapshot(state: &AppState, station_id: Uuid, program: Program) -> Result<Option<Value>, AppError> {
    let Some(station) = repository::find_station_by_id(&state.db, station_id).await? else {
        return Ok(None);
    };
    Ok(snapshots(state, vec![OnAir { station, program }]).await?.pop())
}

async fn snapshots(state: &AppState, on_air: Vec<OnAir>) -> Result<Vec<Value>, AppError> {
    let context = Context::load(state, &on_air).await?;
    Ok(on_air.into_iter().map(|on_air| context.render(on_air)).collect())
}

/// What the queue and the library know about a playing song.
#[derive(sqlx::FromRow)]
struct SongDetails {
    queue_item_id: Uuid,
    song_id: Uuid,
    artists: Vec<String>,
    album: String,
    has_cover: bool,
    playlist: Option<String>,
}

#[derive(sqlx::FromRow)]
struct PlayedSong {
    id: i64,
    station_id: Uuid,
    song_id: Option<Uuid>,
    title: String,
    artist: String,
    artists: Vec<String>,
    album: String,
    playlist_name: String,
    started_at: DateTime<Utc>,
    duration: i32,
    has_cover: bool,
}

/// Everything the snapshots of some stations need besides their streamers,
/// read once for all of them.
struct Context {
    /// Where listeners reach Icecast.
    icecast_url: String,
    mounts: HashMap<Uuid, Vec<Mount>>,
    mount_counts: HashMap<Uuid, MountCount>,
    /// Connections and different listeners by station.
    listeners: HashMap<Uuid, (i32, i32)>,
    songs: HashMap<Uuid, SongDetails>,
    history: HashMap<Uuid, Vec<PlayedSong>>,
}

impl Context {
    async fn load(state: &AppState, on_air: &[OnAir]) -> Result<Self, AppError> {
        let stations: Vec<Uuid> = on_air.iter().map(|on_air| on_air.station.id).collect();
        let (icecast_url, mounts, songs, history) = tokio::try_join!(
            public_url(&state.db, &state.config),
            find_mounts(&state.db, &stations),
            find_songs(&state.db, on_air),
            find_history(&state.db, &stations),
        )?;
        let mut mounts_by_station: HashMap<Uuid, Vec<Mount>> = HashMap::new();
        for mount in mounts {
            mounts_by_station.entry(mount.station_id).or_default().push(mount);
        }
        let mut history_by_station: HashMap<Uuid, Vec<PlayedSong>> = HashMap::new();
        for song in history {
            history_by_station.entry(song.station_id).or_default().push(song);
        }
        Ok(Self {
            icecast_url,
            mounts: mounts_by_station,
            mount_counts: state.listeners.mount_counts().await,
            listeners: state
                .listeners
                .live_all()
                .await
                .into_iter()
                .map(|(station, live)| (station, (live.listeners, live.unique.unwrap_or(live.listeners))))
                .collect(),
            songs: songs.into_iter().map(|song| (song.queue_item_id, song)).collect(),
            history: history_by_station,
        })
    }

    fn render(&self, on_air: OnAir) -> Value {
        let OnAir { station, program } = on_air;
        // A song that is over already is the newest one of the history, too.
        let repeated = program.began.and(program.song.as_ref()).map(|song| song.song_id);
        let Program { status, song, began } = program;
        let live = match &status {
            Some(StatusEvent::State { live, .. } | StatusEvent::SongChange { live, .. }) => live.clone(),
            None => None,
        };
        let emergency = match &status {
            Some(StatusEvent::State { emergency, .. }) => emergency.as_ref(),
            _ => None,
        };
        let now_playing = if !station.is_started {
            None
        } else if let Some(live) = &live {
            Some(live_entry(live, status))
        } else if let Some(emergency) = emergency {
            Some(emergency_entry(emergency))
        } else {
            self.song_entry(status, song, began)
        };
        let live = live.filter(|_| station.is_started);

        let (total, unique) = self.listeners.get(&station.id).copied().unwrap_or_default();
        let mounts = self.mounts.get(&station.id).map(Vec::as_slice).unwrap_or_default();
        let listen_url = mounts
            .iter()
            .find(|mount| mount.is_default)
            .map_or_else(String::new, |mount| self.mount_url(mount));
        json!({
            "station": {
                "id": station.id,
                "name": station.name,
                "shortcode": station.slug,
                "description": station.description,
                "frontend": "icecast",
                "backend": "surcast",
                "timezone": *TIME_ZONE,
                "listen_url": listen_url,
                "url": self.icecast_url,
                "is_public": true,
                "mounts": mounts.iter().map(|mount| self.mount_entry(mount)).collect::<Vec<_>>(),
                "hls_enabled": false
            },
            "listeners": listener_counts(total, unique),
            "live": {
                "is_live": live.is_some(),
                "streamer_name": live.as_ref().map_or("", |live| live.streamer_name.as_str()),
                "broadcast_start": live.as_ref().map(|live| live.started_at.timestamp()),
                "art": null
            },
            "now_playing": now_playing,
            "song_history": self
                .history
                .get(&station.id)
                .map(|songs| {
                    let repeated = repeated.is_some() && songs.first().is_some_and(|song| song.song_id == repeated);
                    let songs = songs.iter().skip(usize::from(repeated)).take(HISTORY_LENGTH);
                    songs.map(history_entry).collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    }

    fn mount_url(&self, mount: &Mount) -> String {
        let path: Vec<String> = mount.path.trim_start_matches('/').split('/').map(url_encode).collect();
        format!("{}/{}", self.icecast_url, path.join("/"))
    }

    fn mount_entry(&self, mount: &Mount) -> Value {
        let count = self.mount_counts.get(&mount.id);
        let total = count.map_or(0, |count| count.listeners);
        json!({
            "id": mount.id,
            "name": if mount.name.is_empty() { &mount.path } else { &mount.name },
            "path": mount.path,
            "url": self.mount_url(mount),
            "format": mount.format,
            // Meaningless for lossless formats.
            "bitrate": (!mount.format.bitrates().is_empty()).then_some(mount.bitrate_kbps),
            "listeners": listener_counts(total, count.and_then(|count| count.unique).unwrap_or(total)),
            "is_default": mount.is_default
        })
    }

    /// The song or block on air. With `began` it is over and stays complete.
    fn song_entry(&self, status: Option<StatusEvent>, song: Option<SongInfo>, began: Option<DateTime<Utc>>) -> Option<Value> {
        let (playing, status) = match status {
            Some(StatusEvent::State {
                playing,
                elapsed,
                title,
                artist,
                artists,
                duration,
                ..
            }) => (playing, (elapsed, title, artist, artists, duration)),
            Some(StatusEvent::SongChange {
                elapsed,
                title,
                artist,
                artists,
                duration,
                ..
            }) => (true, (elapsed, title, artist, artists, duration)),
            None => (true, (0, String::new(), String::new(), Vec::new(), 0)),
        };
        let (mut elapsed, mut title, mut artist, mut artists, mut duration) = status;
        // A station that ran out of songs reports neither, although the last
        // item may still be its current one.
        if title.is_empty() && !(playing && song.is_some()) {
            return None;
        }
        // The library adds album and playlist details by current queue item. A
        // TTS block has none of those.
        let details = song.as_ref().and_then(|song| self.songs.get(&song.queue_item_id));
        // Runtime metadata is authoritative for live title/artist.
        if let Some(song) = song {
            if title.is_empty() {
                title = song.title;
            }
            if artist.is_empty() {
                artist = song.artist;
            }
            if artists.is_empty() {
                artists = song.artists;
            }
            if duration <= 0 {
                duration = song.duration;
            }
        }
        let song_id = details.map(|song| song.song_id);
        let now = Utc::now().timestamp();
        let played_at = began.map_or_else(|| now.saturating_sub(elapsed as i64), |began| began.timestamp());
        if began.is_some() {
            elapsed = (now - played_at).clamp(0, duration.max(0).into()) as u64;
        }
        Some(json!({
            "sh_id": song_id,
            "played_at": played_at,
            "duration": duration,
            "playlist": details.and_then(|song| song.playlist.as_deref()).unwrap_or_default(),
            "playlist_chain": null,
            "playlist_source": "station_queue",
            "streamer": "",
            "is_request": false,
            "song": song_fields(
                song_id,
                details.is_some_and(|song| song.has_cover),
                &artist,
                details.map_or(&artists, |song| &song.artists),
                &title,
                details.map_or("", |song| song.album.as_str()),
            ),
            "elapsed": elapsed,
            "remaining": duration.saturating_sub(elapsed as i32).max(0),
            "raw_artist": artist,
            "raw_title": title,
            "raw_art": null,
            "is_live": false
        }))
    }
}

/// The DJ on air. A broadcast has no end that is known in advance.
fn live_entry(live: &LiveStatus, status: Option<StatusEvent>) -> Value {
    let elapsed = match status {
        Some(StatusEvent::State { elapsed, .. } | StatusEvent::SongChange { elapsed, .. }) => elapsed,
        None => 0,
    };
    json!({
        "sh_id": live.broadcast_id,
        "played_at": live.started_at.timestamp(),
        "duration": 0,
        "playlist": "",
        "playlist_chain": null,
        "playlist_source": "live",
        "streamer": live.streamer_name,
        "is_request": false,
        "song": song_fields(None, false, &live.streamer_name, &[], &live.title, ""),
        "elapsed": elapsed,
        "remaining": 0,
        "raw_artist": live.streamer_name,
        "raw_title": live.title,
        "raw_art": null,
        "is_live": true
    })
}

/// A song that is heard because the queue delivers nothing.
fn emergency_entry(emergency: &EmergencyStatus) -> Value {
    let track = &emergency.track;
    let elapsed = (Utc::now() - emergency.started_at)
        .num_seconds()
        .clamp(0, track.duration.max(0).into());
    json!({
        "sh_id": track.song_id,
        "played_at": emergency.started_at.timestamp(),
        "duration": track.duration,
        "playlist": "",
        "playlist_chain": null,
        "playlist_source": "emergency",
        "streamer": "",
        "is_request": false,
        "song": song_fields(Some(track.song_id), track.has_cover, &track.artist, &track.artists, &track.title, &track.album),
        "elapsed": elapsed,
        "remaining": i64::from(track.duration.max(0)) - elapsed,
        "raw_artist": track.artist,
        "raw_title": track.title,
        "raw_art": null,
        "is_live": false
    })
}

fn history_entry(played: &PlayedSong) -> Value {
    json!({
        "sh_id": played.id,
        "played_at": played.started_at.timestamp(),
        "duration": played.duration,
        "playlist": played.playlist_name,
        "streamer": "",
        "is_request": false,
        "song": song_fields(played.song_id, played.has_cover, &played.artist, &played.artists, &played.title, &played.album)
    })
}

/// `artists` is empty for whatever is not a song.
fn song_fields(id: Option<Uuid>, has_cover: bool, artist: &str, artists: &[String], title: &str, album: &str) -> Value {
    let separator = if artist.is_empty() || title.is_empty() { "" } else { " - " };
    json!({
        "id": id,
        "art": id.filter(|_| has_cover).map(|id| format!("/api/songs/{id}/cover")),
        "custom_fields": [],
        "text": format!("{artist}{separator}{title}"),
        "artist": artist,
        "artists": artists,
        "title": title,
        "album": album,
        "genre": "",
        "isrc": "",
        "lyrics": ""
    })
}

fn listener_counts(total: i32, unique: i32) -> Value {
    json!({ "total": total, "unique": unique, "current": total })
}

async fn find_mounts(db: &PgPool, stations: &[Uuid]) -> Result<Vec<Mount>, AppError> {
    sqlx::query_as("SELECT * FROM station_mounts WHERE enabled AND station_id = ANY($1) ORDER BY position, created_at")
        .bind(stations)
        .fetch_all(db)
        .await
        .db_error("failed to list mounts on air")
}

async fn find_songs(db: &PgPool, on_air: &[OnAir]) -> Result<Vec<SongDetails>, AppError> {
    let (items, songs): (Vec<Uuid>, Vec<Uuid>) = on_air
        .iter()
        .filter_map(|on_air| on_air.program.song.as_ref())
        .filter(|song| song.kind.is_song())
        .map(|song| (song.queue_item_id, song.song_id))
        .unzip();
    if items.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(&format!(
        "SELECT c.queue_item_id, s.id AS song_id, {} AS artists, s.album, s.has_cover, p.name AS playlist \
         FROM UNNEST($1::uuid[], $2::uuid[]) AS c(queue_item_id, song_id) \
         JOIN songs s ON s.id = c.song_id \
         LEFT JOIN station_queue q ON q.id = c.queue_item_id \
         LEFT JOIN playlists p ON p.id = q.origin_playlist_id",
        artists_sql("s")
    ))
    .bind(items)
    .bind(songs)
    .fetch_all(db)
    .await
    .db_error("failed to read the songs on air")
}

/// The last finished songs of every station, newest first.
async fn find_history(db: &PgPool, stations: &[Uuid]) -> Result<Vec<PlayedSong>, AppError> {
    sqlx::query_as(&format!(
        "SELECT h.id, h.station_id, h.song_id, h.title, h.artist, {} AS artists, h.album, h.playlist_name, h.started_at, \
                COALESCE(NULLIF(s.duration, 0), EXTRACT(epoch FROM h.ended_at - h.started_at)::int) AS duration, \
                COALESCE(s.has_cover, false) AS has_cover \
         FROM UNNEST($1::uuid[]) AS station(id) \
         CROSS JOIN LATERAL (SELECT * FROM play_history \
                             WHERE station_id = station.id AND kind = 'song' AND ended_at IS NOT NULL \
                             ORDER BY started_at DESC, id DESC LIMIT $2) h \
         LEFT JOIN songs s ON s.id = h.song_id \
         ORDER BY h.started_at DESC, h.id DESC",
        artists_sql("h")
    ))
    .bind(stations)
    // One more, because the newest may be shown as playing.
    .bind(HISTORY_LENGTH as i64 + 1)
    .fetch_all(db)
    .await
    .db_error("failed to read the last songs")
}

/// The IANA name of the zone schedules run in. `TZ` comes first, as for
/// every local time in the process.
pub(crate) static TIME_ZONE: LazyLock<String> = LazyLock::new(|| {
    let system = || iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into());
    std::env::var("TZ").map_or_else(|_| system(), |zone| zone_name(&zone).map_or_else(system, str::to_owned))
});

/// The zone named by a value of `TZ`, `None` for a rule like `CET-1CEST`.
fn zone_name(value: &str) -> Option<&str> {
    let name = value.trim_start_matches(':');
    let name = name.rsplit_once("/zoneinfo/").map_or(name, |(_, name)| name);
    match name {
        "" => Some("UTC"),
        _ if name.contains(',') => None,
        _ if name.contains('/') || !name.contains(|c: char| c.is_ascii_digit()) => Some(name),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broadcast::emergency::EmergencyTrack;
    use crate::listeners::{ListenerUpdate, ListenersState};
    use crate::stations::models::QueueItemKind;

    #[test]
    fn event_matches_surradio_nowplaying_envelope() {
        let payload = json!({"station":{"shortcode":"main"},"now_playing":{"song":{"title":"Track"}}});
        let data: Value = serde_json::from_str(&nowplaying_event_data(payload)).unwrap();
        assert_eq!(data["station"], "main");
        assert_eq!(data["np"]["now_playing"]["song"]["title"], "Track");
    }

    fn app_state(db: &PgPool, icecast_public_url: &str) -> AppState {
        let config = crate::config::Config {
            icecast_public_url: icecast_public_url.into(),
            ..crate::config::Config::for_tests("/tmp/nowplaying-test/music")
        };
        AppState {
            services: crate::api::Services::new(&config),
            db: db.clone(),
            auth_db: db.clone(),
            demos: Arc::new(crate::demo::Registry::default()),
            sandbox: None,
            config,
            streamers: Arc::new(std::sync::Mutex::new(HashMap::new())),
            lifecycle: Arc::new(Default::default()),
            icecast_manager: crate::icecast::IcecastManager::new(std::path::PathBuf::from("/tmp/nowplaying-test")),
            listeners: ListenersState::new(),
        }
    }

    struct Fixture {
        station: Uuid,
        song: Uuid,
        item: Uuid,
    }

    async fn fixture(db: &PgPool) -> Fixture {
        let (user, station, song, item, playlist) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        for (query, ids) in [
            (
                "INSERT INTO users (id, username, password_hash, role) VALUES ($1, 'nowplaying', 'x', 'admin')",
                vec![user],
            ),
            (
                "INSERT INTO stations (id, created_by, name, slug, is_started) VALUES ($1, $2, 'Main', 'main', true)",
                vec![station, user],
            ),
            (
                "INSERT INTO songs (id, title, artist, album, file_path, duration, has_cover) \
                 VALUES ($1, 'Track', 'Artist', 'Album', 'track.mp3', 241, true)",
                vec![song],
            ),
            (
                "INSERT INTO playlists (id, created_by, name) VALUES ($1, $2, 'Hits')",
                vec![playlist, user],
            ),
            (
                "INSERT INTO station_queue (id, station_id, song_id, origin_playlist_id) VALUES ($1, $2, $3, $4)",
                vec![item, station, song, playlist],
            ),
        ] {
            ids.into_iter()
                .fold(sqlx::query(query), |query, id| query.bind(id))
                .execute(db)
                .await
                .unwrap();
        }
        Fixture { station, song, item }
    }

    fn playing(item: Uuid, title: &str, artist: &str, elapsed: u64, duration: i32, live: Option<LiveStatus>) -> StatusEvent {
        StatusEvent::State {
            playing: true,
            queue_item_id: live.is_none().then_some(item),
            song_index: 0,
            total: 1,
            elapsed,
            title: title.into(),
            artist: artist.into(),
            artists: Vec::new(),
            duration,
            live,
            recovering: false,
            emergency: None,
        }
    }

    fn queued(item: Uuid, song: Uuid, title: &str, artist: &str, duration: i32, is_tts: bool) -> SongInfo {
        SongInfo {
            queue_item_id: item,
            song_id: song,
            title: title.into(),
            artist: artist.into(),
            artists: Vec::new(),
            duration,
            file_path: "track.mp3".into(),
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

    fn on_air(status: StatusEvent, song: SongInfo) -> Program {
        Program {
            status: Some(status),
            song: Some(song),
            began: None,
        }
    }

    #[tokio::test]
    async fn a_song_is_shown_with_its_library_details() {
        crate::test_db::run_with_test_db(async |db| {
            let Fixture { station, song, item } = fixture(&db.pool).await;
            let state = app_state(&db.pool, "https://stream.example.test/");
            let payload = snapshot(
                &state,
                station,
                on_air(
                    playing(item, "Track", "Artist", 17, 241, None),
                    queued(item, song, "Track", "Artist", 241, false),
                ),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(payload["station"]["shortcode"], "main");
            let now = &payload["now_playing"];
            assert_eq!(now["song"]["id"], song.to_string());
            assert_eq!(now["song"]["art"], format!("/api/songs/{song}/cover"));
            assert_eq!(now["song"]["text"], "Artist - Track");
            assert_eq!(now["song"]["album"], "Album");
            assert_eq!(now["playlist"], "Hits");
            assert_eq!(now["elapsed"], 17);
            assert_eq!(now["remaining"], 224);
            assert_eq!(now["is_live"], false);
            assert_eq!(payload["live"]["is_live"], false);
            assert_eq!(payload["live"]["broadcast_start"], Value::Null);
        })
        .await;
    }

    /// Players in the wild read these fields.
    #[tokio::test]
    async fn the_list_of_artists_changes_no_other_field() {
        crate::test_db::run_with_test_db(async |db| {
            let Fixture { station, song, item } = fixture(&db.pool).await;
            sqlx::query("UPDATE songs SET artist = 'Oliver Heldens / Hi-Lo', artists = '{Oliver Heldens,Hi-Lo}', artists_source = 'tags'")
                .execute(&db.pool)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO play_history (station_id, kind, title, artist, artists, started_at, ended_at) VALUES \
                 ($1, 'song', 'Duet', 'A & B', '{A,B}', to_timestamp(900), to_timestamp(990)), \
                 ($1, 'song', 'Old', 'A & B', '{}', to_timestamp(800), to_timestamp(890)), \
                 ($1, 'song', 'Nameless', '', '{}', to_timestamp(700), to_timestamp(790))",
            )
            .bind(station)
            .execute(&db.pool)
            .await
            .unwrap();
            let state = app_state(&db.pool, "");
            let credit = "Oliver Heldens / Hi-Lo";
            let program = on_air(
                playing(item, "Turn Me On", credit, 17, 241, None),
                queued(item, song, "Turn Me On", credit, 241, false),
            );
            let mut payload = snapshot(&state, station, program).await.unwrap().unwrap();

            let mut take_artists = |pointer: &str| {
                let song = payload.pointer_mut(pointer).unwrap().as_object_mut().unwrap();
                song.remove("artists").unwrap()
            };
            assert_eq!(take_artists("/now_playing/song"), json!(["Oliver Heldens", "Hi-Lo"]));
            assert_eq!(take_artists("/song_history/0/song"), json!(["A", "B"]));
            assert_eq!(take_artists("/song_history/1/song"), json!(["A & B"]), "written before there were lists");
            assert_eq!(take_artists("/song_history/2/song"), json!([]));

            let now = &payload["now_playing"];
            let expected = json!({
                "sh_id": song, "played_at": now["played_at"], "duration": 241, "playlist": "Hits", "playlist_chain": null,
                "playlist_source": "station_queue", "streamer": "", "is_request": false,
                "song": {
                    "id": song, "art": format!("/api/songs/{song}/cover"), "custom_fields": [], "text": "Oliver Heldens / Hi-Lo - Turn Me On",
                    "artist": credit, "title": "Turn Me On", "album": "Album", "genre": "", "isrc": "", "lyrics": ""
                },
                "elapsed": 17, "remaining": 224, "raw_artist": credit, "raw_title": "Turn Me On", "raw_art": null, "is_live": false
            });
            assert_eq!(now.to_string(), expected.to_string());
            let expected = json!({
                "id": null, "art": null, "custom_fields": [], "text": "A & B - Duet", "artist": "A & B", "title": "Duet", "album": "",
                "genre": "", "isrc": "", "lyrics": ""
            });
            assert_eq!(payload["song_history"][0]["song"].to_string(), expected.to_string());
        })
        .await;
    }

    #[tokio::test]
    async fn a_tts_block_has_a_title_but_no_song() {
        crate::test_db::run_with_test_db(async |db| {
            let Fixture { station, .. } = fixture(&db.pool).await;
            let state = app_state(&db.pool, "");
            let block = Uuid::new_v4();
            let payload = snapshot(
                &state,
                station,
                on_air(
                    playing(block, "Station ident", "", 2, 5, None),
                    queued(block, block, "Station ident", "", 5, true),
                ),
            )
            .await
            .unwrap()
            .unwrap();
            let now = &payload["now_playing"];
            assert_eq!(now["song"]["title"], "Station ident");
            assert_eq!(now["song"]["text"], "Station ident");
            assert!(now["song"]["id"].is_null());
            assert!(now["song"]["art"].is_null());
            assert_eq!(now["song"]["artists"], json!([]));
            assert_eq!(now["elapsed"], 2);
            assert_eq!(now["remaining"], 3);
        })
        .await;
    }

    #[tokio::test]
    async fn a_jingle_without_a_title_leaves_the_song_before_in_place() {
        crate::test_db::run_with_test_db(async |db| {
            let Fixture { station, song, item } = fixture(&db.pool).await;
            sqlx::query(
                "INSERT INTO play_history (station_id, kind, song_id, title, artist, started_at, ended_at)
                 SELECT $1, 'song', CASE WHEN n = 0 THEN $2 END, 'Song ' || n, 'Artist', NOW() - (n + 1) * INTERVAL '300 seconds', NOW() \
                 FROM generate_series(0, 6) n",
            )
            .bind(station)
            .bind(song)
            .execute(&db.pool)
            .await
            .unwrap();
            let state = app_state(&db.pool, "");
            let block = Uuid::new_v4();
            let during_jingle = |show_title, announced: Option<Announced>| {
                let jingle = SongInfo {
                    kind: QueueItemKind::Jingle,
                    show_title,
                    ..queued(block, block, "Station ident", "", 5, false)
                };
                on_air(playing(block, "Station ident", "", 2, 5, None), jingle).without_hidden_title(|| announced)
            };
            let since = Utc::now() - chrono::TimeDelta::seconds(300);
            let track = Announced {
                item: queued(item, song, "Track", "Artist", 241, false),
                since,
            };

            let payload = snapshot(&state, station, during_jingle(false, Some(track.clone())))
                .await
                .unwrap()
                .unwrap();
            let now = &payload["now_playing"];
            assert_eq!(now["song"]["id"], song.to_string());
            assert_eq!(now["song"]["text"], "Artist - Track");
            assert_eq!(now["playlist"], "Hits");
            assert_eq!(now["played_at"], since.timestamp());
            assert_eq!((&now["elapsed"], &now["remaining"]), (&json!(241), &json!(0)));
            let titles = |payload: &Value| -> Vec<String> {
                let history = payload["song_history"].as_array().unwrap();
                history
                    .iter()
                    .map(|entry| entry["song"]["title"].as_str().unwrap().to_owned())
                    .collect()
            };
            assert_eq!(titles(&payload), ["Song 1", "Song 2", "Song 3", "Song 4", "Song 5"]);

            let payload = snapshot(&state, station, during_jingle(true, Some(track))).await.unwrap().unwrap();
            assert_eq!(payload["now_playing"]["song"]["title"], "Station ident");
            assert!(payload["now_playing"]["song"]["id"].is_null());
            assert_eq!(titles(&payload), ["Song 0", "Song 1", "Song 2", "Song 3", "Song 4"]);

            let payload = snapshot(&state, station, during_jingle(false, None)).await.unwrap().unwrap();
            assert!(payload["now_playing"].is_null(), "nothing was announced before");
        })
        .await;
    }

    #[tokio::test]
    async fn a_dj_replaces_the_queue() {
        crate::test_db::run_with_test_db(async |db| {
            let Fixture { station, song, item } = fixture(&db.pool).await;
            let state = app_state(&db.pool, "");
            let started_at = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
            for (title, text) in [("Morning show", "DJ Anna - Morning show"), ("", "DJ Anna")] {
                let live = LiveStatus {
                    broadcast_id: Uuid::new_v4(),
                    streamer_id: Uuid::new_v4(),
                    streamer_name: "DJ Anna".into(),
                    title: title.into(),
                    started_at,
                };
                let payload = snapshot(
                    &state,
                    station,
                    on_air(
                        playing(item, title, "DJ Anna", 60, 0, Some(live)),
                        queued(item, song, "Track", "Artist", 241, false),
                    ),
                )
                .await
                .unwrap()
                .unwrap();
                assert_eq!(
                    payload["live"],
                    json!({"is_live": true, "streamer_name": "DJ Anna", "broadcast_start": 1_800_000_000, "art": null})
                );
                let now = &payload["now_playing"];
                assert_eq!(now["is_live"], true);
                assert_eq!(now["streamer"], "DJ Anna");
                assert_eq!(now["song"]["title"], title);
                assert_eq!(now["song"]["text"], text);
                assert_eq!(now["song"]["artists"], json!([]), "a DJ is no artist");
                assert!(now["song"]["id"].is_null());
                assert_eq!(now["played_at"], 1_800_000_000);
                assert_eq!(
                    (&now["elapsed"], &now["duration"], &now["remaining"]),
                    (&json!(60), &json!(0), &json!(0))
                );
            }
        })
        .await;
    }

    #[tokio::test]
    async fn a_song_that_stands_in_replaces_the_queue() {
        crate::test_db::run_with_test_db(async |db| {
            let Fixture { station, song, item } = fixture(&db.pool).await;
            let state = app_state(&db.pool, "");
            let stand_in = Uuid::new_v4();
            let mut status = playing(item, "Track", "Artist", 17, 241, None);
            if let StatusEvent::State { playing, emergency, .. } = &mut status {
                *playing = false;
                *emergency = Some(EmergencyStatus {
                    track: EmergencyTrack {
                        song_id: stand_in,
                        title: "Calm".into(),
                        artist: "Reserve".into(),
                        artists: vec!["Reserve".into(), "Guest".into()],
                        album: "Loops".into(),
                        duration: 200,
                        has_cover: true,
                    },
                    started_at: Utc::now() - chrono::TimeDelta::seconds(50),
                });
            }
            // The queue is stuck at a jingle whose title is hidden.
            let jingle = SongInfo {
                show_title: false,
                ..queued(item, song, "Track", "Artist", 241, false)
            };
            let program = on_air(status, jingle).without_hidden_title(|| None);
            let payload = snapshot(&state, station, program).await.unwrap().unwrap();
            let now = &payload["now_playing"];
            assert_eq!(now["song"]["id"], stand_in.to_string());
            assert_eq!(now["song"]["art"], format!("/api/songs/{stand_in}/cover"));
            assert_eq!(
                (&now["song"]["text"], &now["song"]["album"]),
                (&json!("Reserve - Calm"), &json!("Loops"))
            );
            assert_eq!(now["song"]["artists"], json!(["Reserve", "Guest"]));
            assert!((50..=55).contains(&now["elapsed"].as_i64().unwrap()));
            assert_eq!(now["elapsed"].as_i64().unwrap() + now["remaining"].as_i64().unwrap(), 200);
            assert_eq!(payload["live"]["is_live"], false);
        })
        .await;
    }

    #[tokio::test]
    async fn a_station_without_a_streamer_shows_mounts_listeners_and_history() {
        crate::test_db::run_with_test_db(async |db| {
            let Fixture { station, song, .. } = fixture(&db.pool).await;
            let db = &db.pool;
            sqlx::query(
                "INSERT INTO station_mounts (station_id, path, name, format, bitrate_kbps, enabled, is_default, position) VALUES \
                 ($1, '/Moja Stacja.mp3', '', 'mp3', 192, true, true, 1), ($1, '/hq/radio.flac', 'Lossless', 'flac', 128, true, false, 0), \
                 ($1, '/off.mp3', '', 'mp3', 128, false, false, 2)",
            )
            .bind(station)
            .execute(db)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO play_history (station_id, kind, song_id, title, artist, started_at, ended_at) \
                 SELECT $1, CASE WHEN n = 3 THEN 'tts' ELSE 'song' END, CASE WHEN n = 1 THEN $2 END, 'Song ' || n, 'Artist', \
                        to_timestamp(1000 - n * 100), CASE WHEN n > 0 THEN to_timestamp(1090 - n * 100) END \
                 FROM generate_series(0, 8) n",
            )
            .bind(station)
            .bind(song)
            .execute(db)
            .await
            .unwrap();
            let default: Uuid = sqlx::query_scalar("SELECT id FROM station_mounts WHERE is_default")
                .fetch_one(db)
                .await
                .unwrap();
            let state = app_state(db, "https://stream.example.test/");
            state
                .listeners
                .set_mounts(HashMap::from([(
                    default,
                    MountCount {
                        listeners: 5,
                        unique: Some(3),
                    },
                )]))
                .await;
            state
                .listeners
                .publish(ListenerUpdate {
                    station_id: station,
                    listeners: 5,
                    unique: Some(3),
                    updated_at: Utc::now(),
                    online: true,
                })
                .await;

            let Json(all) = nowplaying(State(state)).await.unwrap();
            let payload = &all[0];
            assert!(payload["now_playing"].is_null());
            assert_eq!(payload["live"]["is_live"], false);
            assert_eq!(payload["listeners"], json!({"total": 5, "unique": 3, "current": 5}));
            let url = "https://stream.example.test/Moja%20Stacja.mp3";
            assert_eq!(payload["station"]["listen_url"], url);
            let mounts = payload["station"]["mounts"].as_array().unwrap();
            assert_eq!(mounts.len(), 2);
            assert_eq!(
                mounts[0],
                json!({
                    "id": mounts[0]["id"], "name": "Lossless", "path": "/hq/radio.flac", "url": "https://stream.example.test/hq/radio.flac",
                    "format": "flac", "bitrate": null, "listeners": {"total": 0, "unique": 0, "current": 0}, "is_default": false
                })
            );
            assert_eq!(
                mounts[1],
                json!({
                    "id": default, "name": "/Moja Stacja.mp3", "path": "/Moja Stacja.mp3", "url": url,
                    "format": "mp3", "bitrate": 192, "listeners": {"total": 5, "unique": 3, "current": 5}, "is_default": true
                })
            );
            let history = payload["song_history"].as_array().unwrap();
            let titles: Vec<_> = history.iter().map(|entry| entry["song"]["title"].as_str().unwrap()).collect();
            assert_eq!(titles, ["Song 1", "Song 2", "Song 4", "Song 5", "Song 6"]);
            assert_eq!(history[0]["played_at"], 900);
            assert_eq!(history[0]["duration"], 241);
            assert_eq!(history[0]["song"]["art"], format!("/api/songs/{song}/cover"));
            assert_eq!(
                history[1]["duration"], 90,
                "time on air of a song that is not in the library any more"
            );
            assert!(history[1]["song"]["art"].is_null());
        })
        .await;
    }

    #[tokio::test]
    async fn an_exhausted_queue_shows_nothing() {
        crate::test_db::run_with_test_db(async |db| {
            let Fixture { station, song, item } = fixture(&db.pool).await;
            let state = app_state(&db.pool, "");
            let mut status = playing(item, "", "", 0, 0, None);
            if let StatusEvent::State { playing, .. } = &mut status {
                *playing = false;
            }
            let last = queued(item, song, "Track", "Artist", 241, false);
            let payload = snapshot(&state, station, on_air(status, last)).await.unwrap().unwrap();
            assert!(payload["now_playing"].is_null());
        })
        .await;
    }

    #[tokio::test]
    async fn the_stream_repeats_the_snapshot_once_a_song_is_history() {
        crate::test_db::run_with_test_db(async |db| {
            let Fixture { station, song, item } = fixture(&db.pool).await;
            let state = app_state(&db.pool, "");
            let (tx, rx) = watch::channel(None);
            let watcher = tokio::spawn(watch_station(state, station, tx));
            let mut events = newest(rx);
            let next = async |events: &mut BoxStream<'static, Event>| {
                tokio::time::timeout(Duration::from_secs(5), events.next())
                    .await
                    .expect("an event")
                    .expect("an open stream")
            };
            let _ = next(&mut events).await;
            let history = history::PlayHistory::new(db.pool.clone(), station);
            history.begin_item(&queued(item, song, "Track", "Artist", 241, false)).await;
            let _ = next(&mut events).await;
            history.end().await;
            let last = format!("{:?}", next(&mut events).await);
            assert!(last.contains("Artist - Track"), "{last}");
            drop(events);
            tokio::time::timeout(Duration::from_secs(5), watcher).await.unwrap().unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn a_client_that_did_not_read_gets_the_newest_snapshot_only() {
        let (tx, rx) = watch::channel(None);
        let mut events = newest(rx);
        for number in 1..=3 {
            tx.send(Some(Event::default().data(format!("snapshot {number}")))).unwrap();
        }
        drop(tx);
        let event = format!("{:?}", events.next().await.unwrap());
        assert!(event.contains("snapshot 3"), "{event}");
        assert!(events.next().await.is_none());
    }

    #[tokio::test]
    async fn a_station_that_does_not_tell_its_state_is_given_up() {
        let silent = std::future::pending::<Result<StatusEvent, ()>>();
        let status = tokio::time::timeout(Duration::from_secs(5), in_time(Duration::from_millis(10), silent)).await;
        assert!(status.expect("an answer without the station").is_none());
    }

    #[test]
    fn reads_the_zone_name_from_the_environment_value() {
        for (value, name) in [
            ("Europe/Warsaw", Some("Europe/Warsaw")),
            (":/usr/share/zoneinfo/Europe/Warsaw", Some("Europe/Warsaw")),
            ("Etc/GMT+1", Some("Etc/GMT+1")),
            ("UTC", Some("UTC")),
            ("", Some("UTC")),
            ("CET-1CEST,M3.5.0,M10.5.0/3", None),
            ("CET-1CEST", None),
        ] {
            assert_eq!(zone_name(value), name, "{value}");
        }
    }
}
