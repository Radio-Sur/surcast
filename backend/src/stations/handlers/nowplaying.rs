use std::convert::Infallible;
use std::time::Duration;

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::Json;
use chrono::Utc;
use futures::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_stream::wrappers::UnboundedReceiverStream;
use uuid::Uuid;

use crate::api::router::{AppState, StreamersMap};
use crate::errors::AppError;
use crate::stations::handlers::stream::StationEvent;
use crate::stations::models::Station;
use crate::stations::{queue_repo, repository};
use crate::streamer::{SongInfo, StationStreamer, StatusEvent};

pub async fn nowplaying(State(state): State<AppState>) -> Result<Json<Vec<Value>>, AppError> {
    let stations = repository::find_all_stations(&state.db).await?;
    let mut result = Vec::with_capacity(stations.len());
    for station in stations {
        let streamer = get_streamer(&state.streamers, station.id);
        let status = match streamer.as_ref() {
            Some(streamer) => streamer.status().await.ok(),
            None => None,
        };
        let song = streamer.and_then(|streamer| streamer.current_song_info());
        result.push(station_nowplaying(&state, station, status, song).await?);
    }
    Ok(Json(result))
}

pub async fn sse_nowplaying(
    State(state): State<AppState>,
) -> Result<Sse<impl futures::Stream<Item = Result<Event, Infallible>>>, AppError> {
    let stations = repository::find_all_stations(&state.db).await?;
    let (tx, rx) = mpsc::unbounded_channel();
    for station in stations {
        tokio::spawn(watch_station(state.clone(), station.id, tx.clone()));
    }
    drop(tx);
    let stream = UnboundedReceiverStream::new(rx).map(Ok::<_, Infallible>);
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

async fn watch_station(state: AppState, station_id: Uuid, tx: mpsc::UnboundedSender<Event>) {
    let mut lifecycle = state.lifecycle.subscribe_notifications();
    loop {
        if tx.is_closed() {
            return;
        }
        let station = match repository::find_station_by_id(&state.db, station_id).await {
            Ok(Some(station)) => station,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%station_id, %error, "now-playing station lookup failed");
                return;
            }
        };

        let Some(streamer) = get_streamer(&state.streamers, station_id) else {
            let event = match station_nowplaying(&state, station, None, None).await {
                Ok(payload) => nowplaying_event(payload),
                Err(error) => {
                    tracing::warn!(%station_id, %error, "now-playing snapshot failed");
                    return;
                }
            };
            if tx.send(event).is_err() {
                return;
            }
            loop {
                tokio::select! {
                    _ = tx.closed() => return,
                    event = lifecycle.recv() => match event {
                        Ok(StationEvent::Lifecycle { station_id: changed }) if changed == station_id => break,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                        _ => {}
                    }
                }
            }
            continue;
        };

        // Subscribe before reading the initial state, so a change during the
        // snapshot is buffered and cannot be lost between snapshot and SSE.
        let mut statuses = streamer.subscribe_status();
        let status = streamer.status().await.ok();
        let song = streamer.current_song_info();
        match station_nowplaying(&state, station, status, song).await {
            Ok(payload) => {
                if tx.send(nowplaying_event(payload)).is_err() {
                    return;
                }
            }
            Err(error) => tracing::warn!(%station_id, %error, "now-playing snapshot failed"),
        }

        loop {
            tokio::select! {
                _ = tx.closed() => return,
                status = statuses.recv() => match status {
                    Ok(status) => {
                        let station = match repository::find_station_by_id(&state.db, station_id).await {
                            Ok(Some(station)) => station,
                            Ok(None) => return,
                            Err(error) => {
                                tracing::warn!(%station_id, %error, "now-playing station lookup failed");
                                continue;
                            }
                        };
                        let song = streamer.current_song_info();
                        match station_nowplaying(&state, station, Some(status), song).await {
                            Ok(payload) => {
                                if tx.send(nowplaying_event(payload)).is_err() {
                                    return;
                                }
                            }
                            Err(error) => tracing::warn!(%station_id, %error, "now-playing update failed"),
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let station = match repository::find_station_by_id(&state.db, station_id).await {
                            Ok(Some(station)) => station,
                            Ok(None) => return,
                            Err(_) => continue,
                        };
                        let status = streamer.status().await.ok();
                        let song = streamer.current_song_info();
                        if let Ok(payload) = station_nowplaying(&state, station, status, song).await {
                            if tx.send(nowplaying_event(payload)).is_err() {
                                return;
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                event = lifecycle.recv() => match event {
                    Ok(StationEvent::Lifecycle { station_id: changed }) if changed == station_id => break,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                    _ => {}
                }
            }
        }
    }
}

fn nowplaying_event(payload: Value) -> Event {
    Event::default().data(nowplaying_event_data(payload))
}

fn nowplaying_event_data(payload: Value) -> String {
    let station = payload["station"]["shortcode"].as_str().unwrap_or_default();
    json!({"station":station,"np":payload}).to_string()
}

fn get_streamer(streamers: &StreamersMap, station_id: Uuid) -> Option<std::sync::Arc<StationStreamer>> {
    streamers
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&station_id)
        .cloned()
}

async fn station_nowplaying(
    state: &AppState,
    station: Station,
    status: Option<StatusEvent>,
    current_song: Option<SongInfo>,
) -> Result<Value, AppError> {
    let (elapsed, title, artist, duration) = match status {
        Some(StatusEvent::State {
            elapsed,
            title,
            artist,
            duration,
            ..
        })
        | Some(StatusEvent::SongChange {
            elapsed,
            title,
            artist,
            duration,
            ..
        }) => (elapsed, title, artist, duration),
        None => (0, String::new(), String::new(), 0),
    };
    let is_active = station.is_started && (!title.is_empty() || current_song.is_some());
    let song = if is_active {
        // Runtime metadata is authoritative for live title/artist; the
        // repository adds album and playlist details by current queue item.
        // A TTS block has none of those.
        let details = match &current_song {
            Some(song) if !song.is_tts => {
                queue_repo::find_current_song_metadata(&state.db, station.id, song.queue_item_id, song.song_id).await?
            }
            _ => None,
        };
        let song_id = details.as_ref().map(|song| song.id);
        let art = details
            .as_ref()
            .filter(|song| song.has_cover)
            .map(|song| format!("/api/songs/{}/cover", song.id));
        let album = details.as_ref().map_or_else(String::new, |song| song.album.clone());
        let playlist = details.as_ref().and_then(|song| song.playlist_name.clone()).unwrap_or_default();
        let title = if title.is_empty() {
            current_song.as_ref().map_or_else(String::new, |song| song.title.clone())
        } else {
            title
        };
        let artist = if artist.is_empty() {
            current_song.as_ref().map_or_else(String::new, |song| song.artist.clone())
        } else {
            artist
        };
        let text = match (artist.is_empty(), title.is_empty()) {
            (true, true) => String::new(),
            (true, false) => title.clone(),
            (false, true) => artist.clone(),
            (false, false) => format!("{artist} - {title}"),
        };
        let duration = if duration > 0 {
            duration
        } else {
            current_song.as_ref().map_or(0, |song| song.duration)
        };
        Some(json!({
            "sh_id": song_id,
            "played_at": Utc::now().timestamp().saturating_sub(elapsed as i64),
            "duration": duration,
            "playlist": playlist,
            "playlist_chain": null,
            "playlist_source": "station_queue",
            "streamer": "",
            "is_request": false,
            "song": {
                "id": song_id,
                "art": art,
                "custom_fields": [],
                "text": text,
                "artist": artist,
                "title": title,
                "album": album,
                "genre": "",
                "isrc": "",
                "lyrics": ""
            },
            "elapsed": elapsed,
            "remaining": duration.saturating_sub(elapsed as i32).max(0),
            "raw_artist": artist,
            "raw_title": title,
            "raw_art": null,
            "is_live": false
        }))
    } else {
        None
    };

    let live_count = state.listeners.live(station.id).await;
    let listeners = live_count.as_ref().map_or(0, |live| live.listeners);
    let mount = station.mount();
    let public_base = state.config.icecast_public_url.trim_end_matches('/');
    let listen_url = if public_base.is_empty() {
        format!("http://localhost:8000/{}", mount.trim_start_matches('/'))
    } else {
        format!("{public_base}/{}", mount.trim_start_matches('/'))
    };
    Ok(json!({
        "station": {
            "id": station.id,
            "name": station.name,
            "shortcode": station.slug,
            "description": station.description,
            "frontend": "icecast",
            "backend": "surcast",
            "timezone": "UTC",
            "listen_url": listen_url,
            "url": state.config.icecast_public_url,
            "is_public": true,
            "mounts": [{"path":format!("/{}", mount.trim_start_matches('/')),"url":listen_url,"listeners":{"total":listeners,"unique":listeners,"current":listeners},"is_default":true}],
            "hls_enabled":false
        },
        "listeners":{"total":listeners,"unique":listeners,"current":listeners},
        "live":{"is_live":false,"streamer_name":"","broadcast_start":null,"art":null},
        "now_playing":song,
        "song_history":[]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_matches_surradio_nowplaying_envelope() {
        let payload = json!({"station":{"shortcode":"main"},"now_playing":{"song":{"title":"Track"}}});
        let data: Value = serde_json::from_str(&nowplaying_event_data(payload)).unwrap();
        assert_eq!(data["station"], "main");
        assert_eq!(data["np"]["now_playing"]["song"]["title"], "Track");
    }

    #[tokio::test]
    async fn snapshot_contains_current_track_and_surradio_fields() {
        crate::test_db::run_with_test_db(async |db| {
            let user_id = Uuid::new_v4();
            let station_id = Uuid::new_v4();
            let song_id = Uuid::new_v4();
            let queue_item_id = Uuid::new_v4();
            sqlx::query("INSERT INTO users (id, username, password_hash, role) VALUES ($1, 'nowplaying', 'x', 'admin')")
                .bind(user_id)
                .execute(&db.pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO stations (id, name, slug, created_by, is_started, current_queue_item_id) VALUES ($1, 'Main', 'main', $2, true, $3)")
                .bind(station_id)
                .bind(user_id)
                .bind(queue_item_id)
                .execute(&db.pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO songs (id, title, artist, album, file_path, duration, has_cover) VALUES ($1, 'Track', 'Artist', 'Album', 'track.mp3', 241, true)")
                .bind(song_id)
                .execute(&db.pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO station_queue (id, station_id, song_id, position) VALUES ($1, $2, $3, 0)")
                .bind(queue_item_id)
                .bind(station_id)
                .bind(song_id)
                .execute(&db.pool)
                .await
                .unwrap();
            let state = AppState {
                db: db.pool.clone(),
                auth_db: db.pool.clone(),
                demos: std::sync::Arc::new(crate::demo::Registry::default()),
                sandbox: None,
                config: crate::config::Config {
                    database_url: String::new(),
                    jwt_secret: "test-secret-thirtytwo-chars-minimum!!".into(),
                    jwt_access_expiry: 3600,
                    jwt_refresh_expiry: 86400,
                    server_host: "127.0.0.1".into(),
                    server_port: 3001,
                    lastfm_api_key: None,
                    music_dir: "/tmp/music".into(),
                    tts_dir: "/tmp/music.tts".into(),
                    icecast_public_url: "https://stream.example.test".into(),
                },
                streamers: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
                lifecycle: std::sync::Arc::new(Default::default()),
                icecast_manager: crate::icecast::IcecastManager::new(std::path::PathBuf::from("/tmp/nowplaying-test")),
                listeners: crate::listeners::ListenersState::new(),
                tts: crate::tts::TtsService::new("/tmp/music.tts"),
            };
            let station = repository::find_station_by_id(&db.pool, station_id).await.unwrap().unwrap();
            let payload = station_nowplaying(
                &state,
                station,
                Some(StatusEvent::State {
                    playing: true,
                    queue_item_id: Some(queue_item_id),
                    song_index: 0,
                    total: 1,
                    elapsed: 17,
                    title: "Track".into(),
                    artist: "Artist".into(),
                    duration: 241,
                }),
                Some(SongInfo {
                    queue_item_id,
                    song_id,
                    title: "Track".into(),
                    artist: "Artist".into(),
                    duration: 241,
                    file_path: "track.mp3".into(),
                    position: 0,
                    cue_in: 0.0,
                    cue_out: 0.0,
                    cross_start_next: 0.0,
                    analyzed: false,
                    is_tts: false,
                    playable: true,
                }),
            )
            .await
            .unwrap();
            assert_eq!(payload["station"]["shortcode"], "main");
            assert_eq!(payload["now_playing"]["song"]["id"], song_id.to_string());
            assert_eq!(payload["now_playing"]["song"]["art"], format!("/api/songs/{song_id}/cover"));
            assert_eq!(payload["now_playing"]["song"]["text"], "Artist - Track");
            assert_eq!(payload["now_playing"]["song"]["album"], "Album");
            assert_eq!(payload["now_playing"]["elapsed"], 17);
            assert_eq!(payload["now_playing"]["remaining"], 224);

            let block_id = Uuid::new_v4();
            let station = repository::find_station_by_id(&db.pool, station_id).await.unwrap().unwrap();
            let payload = station_nowplaying(
                &state,
                station,
                Some(StatusEvent::State {
                    playing: true,
                    queue_item_id: Some(block_id),
                    song_index: 1,
                    total: 2,
                    elapsed: 2,
                    title: "Station ident".into(),
                    artist: String::new(),
                    duration: 5,
                }),
                Some(SongInfo {
                    queue_item_id: block_id,
                    song_id: block_id,
                    title: "Station ident".into(),
                    artist: String::new(),
                    duration: 5,
                    file_path: "/tmp/music.tts/clips/ident.mp3".into(),
                    position: 1,
                    cue_in: 0.0,
                    cue_out: 4.2,
                    cross_start_next: 3.95,
                    analyzed: true,
                    is_tts: true,
                    playable: true,
                }),
            )
            .await
            .unwrap();
            let block = &payload["now_playing"];
            assert_eq!(block["song"]["title"], "Station ident");
            assert_eq!(block["song"]["text"], "Station ident");
            assert!(block["song"]["id"].is_null());
            assert!(block["song"]["art"].is_null());
            assert_eq!(block["elapsed"], 2);
            assert_eq!(block["remaining"], 3);
        })
        .await;
    }
}
