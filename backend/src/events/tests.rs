//! What a running station publishes, from its start to its end.

use std::path::PathBuf;
use std::time::Duration;

use base64::prelude::{Engine, BASE64_STANDARD};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

use super::testsupport::{collect, is_documented, Radio};
use super::{Event, EventBus, EventData, OnAirKind};
use crate::live::repository::find_broadcasts;
use crate::stations::handlers::stream::{restore_started_stations, stop_stations, sync_streamer_songs, StationCommand};
use crate::streamer::testsupport::wait_for_async_timeout;
use crate::test_db::run_with_test_db;

fn types(events: &[std::sync::Arc<Event>]) -> Vec<&'static str> {
    events.iter().map(|event| event.data.event_type()).collect()
}

fn sorted(events: &[std::sync::Arc<Event>]) -> Vec<&'static str> {
    let mut types = types(events);
    types.sort_unstable();
    types
}

fn data(events: &[std::sync::Arc<Event>], event_type: &str) -> Value {
    let event = events.iter().find(|event| event.data.event_type() == event_type).unwrap();
    serde_json::to_value(&**event).unwrap()["data"].take()
}

async fn command(radio: &Radio, command: StationCommand) {
    command.execute(&radio.state, None, radio.station, Ok(())).await.unwrap();
}

/// The connection of whoever sent it may end at any moment.
#[tokio::test]
async fn a_command_is_carried_out_and_recorded_without_its_sender() {
    run_with_test_db(async |db| {
        let radio = Radio::new(&db.pool).await;
        let state = &radio.state;
        command(&radio, StationCommand::Start).await;
        let actor = crate::logs::audit::Actor {
            user_id: radio.owner,
            token: None,
            address: None,
        };
        let held = state.lifecycle.lock(radio.station).await;
        let stop = StationCommand::Stop.execute(state, Some(actor), radio.station, Ok(()));
        let sender = tokio::time::timeout(std::time::Duration::from_millis(50), stop).await;
        assert!(sender.is_err(), "the command still waits");
        drop(held);

        let recorded = async {
            loop {
                let path: Option<String> = sqlx::query_scalar("SELECT path FROM audit_log WHERE status = 200")
                    .fetch_optional(&db.pool)
                    .await
                    .unwrap();
                match path {
                    Some(path) => break path,
                    None => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                }
            }
        };
        let path = tokio::time::timeout(std::time::Duration::from_secs(15), recorded).await.unwrap();
        assert_eq!(path, format!("/api/stations/{}/stream/stop", radio.station));
        assert!(state.streamers.lock().unwrap().is_empty());
    })
    .await;
}

async fn sync_queue(radio: &Radio) {
    let state = &radio.state;
    sync_streamer_songs(
        &state.db,
        &state.streamers,
        &state.lifecycle,
        &state.config.music_dir,
        radio.station,
        true,
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn everything_a_station_does_is_published_once_and_in_order() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let radio = Radio::new(db).await;
        let (_, mut events) = radio.state.services.events.subscribe();

        command(&radio, StationCommand::Start).await;
        let started = collect(&mut events, &["mount.connected", "song.changed"]).await;
        assert_eq!(started[0].data.event_type(), "station.started");
        let once = started.iter().filter(|event| event.data.event_type() != "queue.changed").count();
        assert_eq!(once, 3, "{started:?}");
        assert_eq!(
            data(&started, "mount.connected"),
            json!({ "mount_id": radio.mount, "path": "/radio.mp3" })
        );
        let song = data(&started, "song.changed");
        assert_eq!((&song["title"], &song["song_id"]), (&json!("First"), &json!(radio.songs[0])));
        assert_eq!((&song["album"], &song["playlist_name"]), (&json!("Album"), &json!("Hits")));
        assert_eq!((&song["artist"], &song["artists"]), (&json!("Band"), &json!(["Band"])));
        assert_eq!((&song["kind"], &song["duration"]), (&json!("song"), &json!(30)));

        // Playing already.
        command(&radio, StationCommand::Play).await;
        command(&radio, StationCommand::Pause).await;
        command(&radio, StationCommand::Pause).await;
        let paused = collect(&mut events, &["playback.paused"]).await;
        assert_eq!(types(&paused), ["playback.paused"]);
        let streamer = radio.state.streamers.lock().unwrap()[&radio.station].clone();
        assert!(streamer.now_playing().is_none());

        command(&radio, StationCommand::Play).await;
        let resumed = collect(&mut events, &["playback.resumed"]).await;
        assert_eq!(types(&resumed), ["playback.resumed"], "the song did not change");
        let playing = serde_json::to_value(&*streamer.now_playing().unwrap()).unwrap();
        assert_eq!(playing["data"], song);

        command(&radio, StationCommand::Skip).await;
        let skipped = collect(&mut events, &["song.changed", "queue.changed"]).await;
        assert_eq!(sorted(&skipped), ["queue.changed", "song.changed"]);
        assert_eq!(data(&skipped, "song.changed")["title"], "Second");
        assert_eq!(data(&skipped, "queue.changed"), json!({ "songs_ahead": 2 }));

        // Another song while paused is news only when it is heard.
        command(&radio, StationCommand::Pause).await;
        command(&radio, StationCommand::Skip).await;
        let silent = collect(&mut events, &["playback.paused", "queue.changed"]).await;
        assert_eq!(sorted(&silent), ["playback.paused", "queue.changed"]);
        command(&radio, StationCommand::Play).await;
        let resumed = collect(&mut events, &["song.changed"]).await;
        assert_eq!(types(&resumed), ["playback.resumed", "song.changed"]);
        assert_eq!(data(&resumed, "song.changed")["playlist_name"], "");

        sqlx::query("INSERT INTO station_queue (station_id, song_id, position) VALUES ($1, $2, 10), ($1, $2, 11)")
            .bind(radio.station)
            .bind(radio.songs[0])
            .execute(db)
            .await
            .unwrap();
        sync_queue(&radio).await;
        let queued = collect(&mut events, &["queue.changed"]).await;
        assert_eq!(types(&queued), ["queue.changed"]);
        assert_eq!(data(&queued, "queue.changed"), json!({ "songs_ahead": 3 }));

        // A change of a mount interrupts it.
        sqlx::query("UPDATE station_mounts SET path = '/new.mp3'")
            .execute(db)
            .await
            .unwrap();
        crate::mounts::sync_outputs(db, &radio.state.streamers, radio.station)
            .await
            .unwrap();
        let moved = collect(&mut events, &["mount.connected"]).await;
        assert_eq!(types(&moved), ["mount.disconnected", "mount.connected"]);
        assert_eq!(
            data(&moved, "mount.disconnected"),
            json!({ "mount_id": radio.mount, "path": "/radio.mp3", "error": null })
        );

        command(&radio, StationCommand::Stop).await;
        command(&radio, StationCommand::Stop).await;
        let stopped = collect(&mut events, &["station.stopped"]).await;
        assert_eq!(types(&stopped), ["mount.disconnected", "station.stopped"]);

        // The queue of a stopped station changes as well.
        sqlx::query("DELETE FROM station_queue WHERE position = 11")
            .execute(db)
            .await
            .unwrap();
        sync_queue(&radio).await;
        let queued = collect(&mut events, &["queue.changed"]).await;
        assert_eq!(types(&queued), ["queue.changed"]);
        assert_eq!(data(&queued, "queue.changed"), json!({ "songs_ahead": 2 }));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restored_station_only_announces_what_it_plays() {
    run_with_test_db(async |db| {
        let radio = Radio::new(&db.pool).await;
        sqlx::query("UPDATE stations SET is_started = true")
            .execute(&db.pool)
            .await
            .unwrap();
        let (_, mut events) = radio.state.services.events.subscribe();
        let state = &radio.state;
        restore_started_stations(&state.db, &state.streamers, &state.lifecycle, &state.config.music_dir).await;
        radio
            .icecast
            .until("the mount is connected", |log| log.active.contains("/radio.mp3"))
            .await;
        let restored = collect(&mut events, &["song.changed"]).await;
        assert!(
            types(&restored).iter().all(|name| ["song.changed", "queue.changed"].contains(name)),
            "{restored:?}"
        );

        // A restart by the user is one.
        crate::stations::handlers::stream::restart_station(
            &state.db,
            &state.streamers,
            &state.lifecycle,
            &state.config.music_dir,
            radio.station,
        )
        .await
        .unwrap();
        let mut restarted = collect(&mut events, &["song.changed", "mount.connected"]).await;
        restarted.retain(|event| event.data.event_type() != "queue.changed");
        assert_eq!(types(&restarted)[..3], ["mount.disconnected", "station.stopped", "station.started"]);
        assert_eq!(restarted.len(), 5, "{restarted:?}");

        // The end of the server is no news either.
        state.services.events.close();
        radio.shut_down().await;
        assert!(matches!(events.recv().await, Err(tokio::sync::broadcast::error::RecvError::Closed)));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_show_is_announced_before_its_dj_and_over_before_the_next_song() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let radio = Radio::new(db).await;
        sqlx::query(
            "INSERT INTO station_live_settings (station_id, enabled, buffer_ms, transition_before, transition_after, record) \
             VALUES ($1, true, 200, false, false, true)",
        )
        .bind(radio.station)
        .execute(db)
        .await
        .unwrap();
        let dj: Uuid = sqlx::query_scalar(
            "INSERT INTO station_streamers (station_id, username, display_name, password_hash) VALUES ($1, 'ana', 'Ana', $2) RETURNING id",
        )
        .bind(radio.station)
        .bind(bcrypt::hash("secret", 4).unwrap())
        .fetch_one(db)
        .await
        .unwrap();
        let recordings = PathBuf::from(&radio.state.config.recordings_dir);
        radio.state.lifecycle.recordings_dir.set(recordings).unwrap();
        let mut config = radio.state.config.clone();
        config.live_port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let bus = radio.state.services.events.clone();
        let server = crate::live::start(
            db.clone(),
            radio.state.streamers.clone(),
            crate::web::TlsService::new(),
            bus.clone(),
            &config,
        )
        .await
        .unwrap();
        command(&radio, StationCommand::Start).await;
        let (_, mut events) = bus.subscribe();
        collect(&mut events, &["song.changed"]).await;

        let login = BASE64_STANDARD.encode("ana:secret");
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", config.live_port)).await.unwrap();
        stream
            .write_all(format!("SOURCE /radio ICE/1.0\r\ncontent-type: audio/mpeg\r\nAuthorization: Basic {login}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut answer = [0; 15];
        stream.read_exact(&mut answer).await.unwrap();
        assert_eq!(&answer, b"HTTP/1.0 200 OK");
        let audio = crate::live::testsupport::encode(3.0, &["-c:a", "libmp3lame", "-b:a", "128k", "-f", "mp3"]);
        stream.write_all(&audio).await.unwrap();
        let mut begun = collect(&mut events, &["live.started", "song.changed"]).await;
        begun.retain(|event| event.data.event_type() != "queue.changed");
        assert_eq!(types(&begun), ["live.started", "song.changed"]);
        let on_air = data(&begun, "song.changed");
        assert_eq!(
            (&on_air["kind"], &on_air["artist"], &on_air["title"]),
            (&json!("live"), &json!("Ana"), &json!(""))
        );
        assert_eq!(on_air["artists"], json!([]), "a DJ is no artist");

        let broadcast = find_broadcasts(db, radio.station, None, None, 1, 0).await.unwrap().remove(0);
        let streamer = radio.state.streamers.lock().unwrap()[&radio.station].clone();
        streamer.set_live_title(broadcast.id, "Morning show".into());
        streamer.set_live_title(broadcast.id, "Morning show".into());
        let titled = collect(&mut events, &["song.changed"]).await;
        assert_eq!(types(&titled), ["song.changed"]);
        assert_eq!(data(&titled, "song.changed")["title"], "Morning show");

        drop(stream);
        let mut over = collect(&mut events, &["live.ended", "song.changed", "recording.ready"]).await;
        over.retain(|event| event.data.event_type() != "queue.changed");
        assert_eq!(over[0].data.event_type(), "live.ended");
        assert_eq!(sorted(&over), ["live.ended", "recording.ready", "song.changed"]);
        assert_eq!(data(&over, "song.changed")["title"], "Second");

        // The events say what the API says.
        let broadcast = find_broadcasts(db, radio.station, None, None, 1, 0).await.unwrap().remove(0);
        let show = |rest: Value| {
            let mut show =
                json!({ "broadcast_id": broadcast.id, "streamer_id": dj, "streamer_name": "Ana", "started_at": broadcast.started_at });
            show.as_object_mut().unwrap().extend(rest.as_object().unwrap().clone());
            show
        };
        assert_eq!(data(&begun, "live.started"), show(json!({})));
        let ended = data(&over, "live.ended");
        assert_eq!(ended["started_at"], show(json!({}))["started_at"]);
        let recording = broadcast.recording.unwrap();
        assert!(recording.available);
        assert_eq!(
            data(&over, "recording.ready"),
            json!({ "broadcast_id": broadcast.id, "streamer_name": "Ana", "format": "mp3", "bytes": recording.bytes })
        );
        tokio::time::timeout(Duration::from_secs(10), server.shutdown()).await.unwrap();
        radio.shut_down().await;
    })
    .await;
}

/// The show ends with the server, and its recording is the last news.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recording_that_the_end_of_the_server_completes_is_announced() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let radio = Radio::new(db).await;
        let recordings = PathBuf::from(&radio.state.config.recordings_dir);
        radio.state.lifecycle.recordings_dir.set(recordings).unwrap();
        sqlx::query("UPDATE playlists SET record = true").execute(db).await.unwrap();
        let bus = radio.state.services.events.clone();
        command(&radio, StationCommand::Start).await;
        let is_recorded = || async {
            sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM live_broadcasts WHERE recording_path IS NOT NULL)")
                .fetch_one(db)
                .await
                .unwrap()
        };
        wait_for_async_timeout(Duration::from_secs(15), "the recording to begin", is_recorded).await;

        let (_, mut events) = bus.subscribe();
        stop_stations(&radio.state.streamers, &radio.state.lifecycle, Duration::from_secs(15)).await;
        let mut last = Vec::new();
        loop {
            match events.recv().await {
                Ok(event) => last.push(event),
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                Err(error) => panic!("{error}"),
            }
        }
        let types = types(&last);
        assert_eq!(types.last(), Some(&"recording.ready"), "{types:?}");
        for silenced in ["mount.disconnected", "station.stopped"] {
            assert!(!types.contains(&silenced), "{types:?}");
        }
        let broadcast = find_broadcasts(db, radio.station, None, None, 1, 0).await.unwrap().remove(0);
        assert_eq!(data(&last, "recording.ready")["broadcast_id"], json!(broadcast.id));
        assert!(broadcast.recording.unwrap().available);
        assert!(radio.state.streamers.lock().unwrap().is_empty());
    })
    .await;
}

#[test]
fn every_event_is_documented_as_it_is_sent() {
    let (id, now) = (Uuid::new_v4(), chrono::Utc::now());
    let text = || "text".to_owned();
    let song = |kind, id| EventData::SongChanged {
        kind,
        queue_item_id: id,
        song_id: id,
        title: text(),
        artist: text(),
        artists: vec![text(), text()],
        album: text(),
        playlist_name: text(),
        duration: 1,
        started_at: now,
    };
    let down = |error| EventData::MountDisconnected {
        mount_id: id,
        path: text(),
        error,
    };
    let samples = [
        song(OnAirKind::Song, Some(id)),
        song(OnAirKind::Tts, Some(id)),
        song(OnAirKind::Jingle, Some(id)),
        song(OnAirKind::Live, None),
        EventData::QueueChanged { songs_ahead: 1 },
        EventData::StationStarted {},
        EventData::StationStopped {},
        EventData::PlaybackPaused {},
        EventData::PlaybackResumed {},
        EventData::PlaybackFailed {
            error: text(),
            retry_in: 1,
        },
        EventData::PlaybackRecovered {},
        EventData::EmergencyStarted {
            song_id: id,
            title: text(),
            artist: text(),
            artists: vec![text()],
        },
        EventData::EmergencyEnded {},
        EventData::LiveStarted {
            broadcast_id: id,
            streamer_id: id,
            streamer_name: text(),
            started_at: now,
        },
        EventData::LiveEnded {
            broadcast_id: id,
            streamer_id: id,
            streamer_name: text(),
            started_at: now,
            ended_at: now,
        },
        EventData::RecordingReady {
            broadcast_id: id,
            streamer_name: text(),
            format: crate::broadcast::format::AudioFormat::Vorbis.as_str().into(),
            bytes: 1,
        },
        EventData::ListenersChanged {
            listeners: 1,
            unique: 1,
            previous: 1,
        },
        EventData::MountConnected {
            mount_id: id,
            path: text(),
        },
        down(Some(text())),
        down(None),
        EventData::BackupCompleted {
            file_name: text(),
            bytes: 1,
        },
        EventData::BackupFailed { error: text() },
    ];
    let missing = EventData::TYPES
        .iter()
        .find(|name| !samples.iter().any(|sample| sample.event_type() == **name));
    assert_eq!(missing, None, "add a sample");

    let schemas = &crate::api::openapi::document()["components"]["schemas"];
    assert_eq!(schemas["EventType"]["enum"], json!(EventData::TYPES));
    let bus = EventBus::new();
    let (_, mut events) = bus.subscribe();
    for sample in samples {
        let event_type = sample.event_type();
        let station = (!EventData::is_system(event_type)).then_some(id);
        bus.publish(station, sample);
        let event = serde_json::to_value(&*events.try_recv().unwrap()).unwrap();
        // `song.changed` is described by `EventSongChanged`.
        let name: String = event_type.split('.').map(|word| word[..1].to_uppercase() + &word[1..]).collect();
        assert!(is_documented(&format!("Event{name}"), &event), "{event}");
        assert!(is_documented("Event", &event), "{event}");
        assert_eq!(
            schemas["Event"]["discriminator"]["mapping"][event_type],
            format!("#/components/schemas/Event{name}")
        );
    }
}
