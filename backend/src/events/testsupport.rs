//! A server with one station that really plays, for the tests of this module.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::broadcast;
use uuid::Uuid;

use super::Event;
use crate::api::{AppState, Services};
use crate::broadcast::icecast_source::fake::FakeIcecast;
use crate::config::Config;
use crate::icecast::IcecastManager;
use crate::listeners::ListenersState;
use crate::stations::handlers::stream::StationLifecycleLocks;
use crate::streamer::testsupport::write_wav;

pub const SONGS: [&str; 4] = ["First", "Second", "Third", "Fourth"];

/// Without background tasks and stations.
pub fn state(db: &PgPool, music_dir: &str) -> AppState {
    let config = Config::for_tests(music_dir);
    let services = Services::new(&config);
    AppState {
        db: db.clone(),
        auth_db: db.clone(),
        demos: Arc::default(),
        sandbox: None,
        config,
        streamers: Arc::default(),
        lifecycle: Arc::new(StationLifecycleLocks::new(services.events.clone())),
        icecast_manager: IcecastManager::new(music_dir.into()),
        listeners: ListenersState::new(),
        services,
    }
}

pub async fn user(db: &PgPool, name: &str, role: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (username, password_hash, role) VALUES ($1, 'x', $2) RETURNING id")
        .bind(name)
        .bind(role)
        .fetch_one(db)
        .await
        .unwrap()
}

pub async fn station(db: &PgPool, name: &str, owner: Uuid) -> Uuid {
    sqlx::query_scalar("INSERT INTO stations (name, slug, created_by) VALUES ($1, LOWER($1), $2) RETURNING id")
        .bind(name)
        .bind(owner)
        .fetch_one(db)
        .await
        .unwrap()
}

/// A stopped station with a queue of [`SONGS`], half a minute each, and one
/// mount. The first two come from the playlist `Hits`.
pub struct Radio {
    pub state: AppState,
    pub owner: Uuid,
    pub station: Uuid,
    pub mount: Uuid,
    pub songs: Vec<Uuid>,
    pub icecast: FakeIcecast,
    _music: tempfile::TempDir,
}

impl Radio {
    pub async fn new(db: &PgPool) -> Self {
        let music = tempfile::tempdir().unwrap();
        let state = state(db, &music.path().to_string_lossy());
        let icecast = FakeIcecast::start(&[]).await;
        sqlx::query("UPDATE icecast_settings SET port = $1")
            .bind(i32::from(icecast.port))
            .execute(db)
            .await
            .unwrap();
        let owner = user(db, "owner", "user").await;
        let station = station(db, "Radio", owner).await;
        let mount =
            sqlx::query_scalar("INSERT INTO station_mounts (station_id, path, is_default) VALUES ($1, '/radio.mp3', true) RETURNING id")
                .bind(station)
                .fetch_one(db)
                .await
                .unwrap();
        let playlist: Uuid = sqlx::query_scalar("INSERT INTO playlists (name, created_by) VALUES ('Hits', $1) RETURNING id")
            .bind(owner)
            .fetch_one(db)
            .await
            .unwrap();
        let file = music.path().join("song.wav");
        write_wav(&file, Duration::from_secs(30), 500);
        let mut songs = Vec::new();
        for (position, title) in SONGS.into_iter().enumerate() {
            let song: Uuid = sqlx::query_scalar(
                "INSERT INTO songs (title, artist, album, duration, file_path) VALUES ($1, 'Band', 'Album', 30, 'song.wav') RETURNING id",
            )
            .bind(title)
            .fetch_one(db)
            .await
            .unwrap();
            sqlx::query("INSERT INTO station_queue (station_id, song_id, position, origin_playlist_id) VALUES ($1, $2, $3, $4)")
                .bind(station)
                .bind(song)
                .bind(position as i32)
                .bind((position < 2).then_some(playlist))
                .execute(db)
                .await
                .unwrap();
            songs.push(song);
        }
        Self {
            state,
            owner,
            station,
            mount,
            songs,
            icecast,
            _music: music,
        }
    }

    /// Ends everything without announcing it, like the end of the server.
    pub async fn shut_down(&self) {
        let streamer = self.state.streamers.lock().unwrap().remove(&self.station);
        if let Some(streamer) = streamer {
            streamer.shutdown().await;
        }
    }
}

/// The next events until each of `types` came, and all that follow shortly
/// after.
pub async fn collect(events: &mut broadcast::Receiver<Arc<Event>>, types: &[&str]) -> Vec<Arc<Event>> {
    let mut missing = types.to_vec();
    let mut received = Vec::new();
    while !missing.is_empty() {
        let event = tokio::time::timeout(Duration::from_secs(15), events.recv())
            .await
            .unwrap_or_else(|_| panic!("no {missing:?} after {received:?}"))
            .unwrap();
        if let Some(index) = missing.iter().position(|missing| *missing == event.data.event_type()) {
            missing.swap_remove(index);
        }
        received.push(event);
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    while let Ok(event) = events.try_recv() {
        received.push(event);
    }
    received
}

/// Whether `value` has exactly the form that the API documentation gives to
/// `name`: every documented field, the right types and nothing else.
pub fn is_documented(name: &str, value: &Value) -> bool {
    conforms(&schema(name), value)
}

fn schema(name: &str) -> Value {
    let schemas = &crate::api::openapi::document()["components"]["schemas"];
    schemas.get(name).unwrap_or_else(|| panic!("no schema {name}")).clone()
}

fn conforms(described: &Value, value: &Value) -> bool {
    if value.is_null() && described["nullable"] == true {
        return true;
    }
    if let Some(reference) = described["$ref"].as_str() {
        return is_documented(reference.rsplit('/').next().unwrap(), value);
    }
    if let Some(all) = described["allOf"].as_array() {
        return all.iter().all(|schema| conforms(schema, value));
    }
    if let Some(one) = described["oneOf"].as_array() {
        return one.iter().filter(|schema| conforms(schema, value)).count() == 1;
    }
    if described["enum"].as_array().is_some_and(|allowed| !allowed.contains(value)) {
        return false;
    }
    match described["type"].as_str() {
        None => true,
        Some("string") => value.as_str().is_some_and(|text| match described["format"].as_str() {
            Some("uuid") => text.parse::<Uuid>().is_ok(),
            Some("date-time") => chrono::DateTime::parse_from_rfc3339(text).is_ok(),
            _ => true,
        }),
        Some("integer") => value.is_i64(),
        Some("boolean") => value.is_boolean(),
        Some("array") => value
            .as_array()
            .is_some_and(|items| items.iter().all(|item| conforms(&described["items"], item))),
        Some("object") => value.as_object().is_some_and(|fields| {
            let required = described["required"].as_array().into_iter().flatten();
            required.clone().all(|field| fields.contains_key(field.as_str().unwrap()))
                && fields.iter().all(|(field, value)| {
                    let property = &described["properties"][field];
                    !property.is_null() && conforms(property, value)
                })
        }),
        Some(other) => panic!("unknown type {other}"),
    }
}
