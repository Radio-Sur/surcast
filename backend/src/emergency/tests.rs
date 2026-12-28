//! A station that has nothing to play, with a real decoder.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::{Extension, Json};
use chrono::{Days, NaiveDate, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::models::Emergency;
use super::{handlers, repository};
use crate::auth::permissions::Access;
use crate::events::testsupport::{collect, Radio, SONGS};
use crate::events::EventData;
use crate::scheduling::validity::air_date;
use crate::stations::handlers::stream::StationCommand;
use crate::streamer::StatusEvent;
use crate::test_db::run_with_test_db;

async fn command(radio: &Radio, command: StationCommand) {
    command.execute(&radio.state, None, radio.station, Ok(())).await.unwrap();
}

/// Saves the setting through the API, with the playlist of the first songs.
async fn save(radio: &Radio, db: &PgPool, after_seconds: i32) -> Uuid {
    let playlist: Uuid = sqlx::query_scalar("SELECT id FROM playlists").fetch_one(db).await.unwrap();
    let state = &radio.state;
    let Json(saved) = handlers::update_emergency(
        Extension(Arc::new(Access::unrestricted())),
        State(state.db.clone()),
        State(state.streamers.clone()),
        State(state.lifecycle.clone()),
        Path(radio.station.to_string()),
        Json(Emergency {
            enabled: true,
            playlist_id: Some(playlist),
            after_seconds,
        }),
    )
    .await
    .unwrap();
    assert!(saved.enabled);
    playlist
}

async fn add_songs(db: &PgPool, playlist: Uuid, songs: &[Uuid]) {
    sqlx::query("INSERT INTO playlist_songs (playlist_id, song_id) SELECT $1, unnest($2::uuid[])")
        .bind(playlist)
        .bind(songs)
        .execute(db)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_station_with_an_empty_queue_plays_the_emergency_playlist_until_songs_come() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let radio = Radio::new(db).await;
        sqlx::query("DELETE FROM station_queue").execute(db).await.unwrap();
        let playlist: Uuid = sqlx::query_scalar("SELECT id FROM playlists").fetch_one(db).await.unwrap();
        add_songs(db, playlist, &radio.songs[..2]).await;
        let (_, mut events) = radio.state.services.events.subscribe();
        command(&radio, StationCommand::Start).await;
        // A change reaches the running station.
        save(&radio, db, 3).await;

        let begun = collect(&mut events, &["emergency.started", "song.changed"]).await;
        let started = begun.iter().find(|event| event.data.event_type() == "emergency.started").unwrap();
        let EventData::EmergencyStarted { song_id, title, .. } = &started.data else {
            unreachable!()
        };
        assert!(radio.songs[..2].contains(song_id));
        let streamer = radio.state.streamers.lock().unwrap()[&radio.station].clone();
        let StatusEvent::State {
            playing,
            emergency: Some(emergency),
            ..
        } = streamer.status().await.unwrap()
        else {
            panic!("the panel must learn about it")
        };
        assert!(!playing);
        assert_eq!((&emergency.track.title, emergency.track.album.as_str()), (title, "Album"));
        let heard = serde_json::to_value(&*streamer.now_playing().unwrap()).unwrap();
        assert_eq!((&heard["data"]["title"], &heard["data"]["kind"]), (&json!(title), &json!("song")));
        assert_eq!(heard["data"]["queue_item_id"], Value::Null);

        sqlx::query("INSERT INTO station_queue (station_id, song_id, position) VALUES ($1, $2, 0)")
            .bind(radio.station)
            .bind(radio.songs[2])
            .execute(db)
            .await
            .unwrap();
        let over = collect(&mut events, &["emergency.ended", "song.changed"]).await;
        let over: Vec<_> = over
            .iter()
            .map(|event| &event.data)
            .filter(|data| data.event_type() != "queue.changed")
            .collect();
        let [EventData::EmergencyEnded {}, EventData::SongChanged { title, .. }] = &over[..] else {
            panic!("the song of the queue is heard after that: {over:?}")
        };
        assert_eq!(title, SONGS[2]);
        let entries: Vec<(Option<Uuid>, bool)> = sqlx::query_as("SELECT song_id, ended_at IS NULL FROM play_history ORDER BY id")
            .fetch_all(db)
            .await
            .unwrap();
        assert_eq!(entries, [(Some(*song_id), false), (Some(radio.songs[2]), true)]);
        radio.shut_down().await;
    })
    .await;
}

#[tokio::test]
async fn songs_are_kept_ready_with_their_dates() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let radio = Radio::new(db).await;
        let playlist = save(&radio, db, 25).await;
        let standby = async || repository::find_standby(db, radio.station, "/music").await.unwrap();
        assert_eq!(standby().await.after, None, "there is nothing to play");

        add_songs(db, playlist, &radio.songs).await;
        // Two days away, in case midnight comes during the test.
        let today = air_date(Utc::now());
        let (past, coming) = (today - Days::new(2), today + Days::new(2));
        for (column, song) in [("valid_from", radio.songs[0]), ("missing_since", radio.songs[1])] {
            sqlx::query(&format!("UPDATE songs SET {column} = $1::date WHERE id = $2"))
                .bind(coming)
                .bind(song)
                .execute(db)
                .await
                .unwrap();
        }
        let ready = standby().await;
        assert_eq!(ready.after, Some(Duration::from_secs(25)));
        let mut ids: Vec<Uuid> = ready.songs.iter().map(|song| song.track.song_id).collect();
        let mut expected = [radio.songs[0], radio.songs[2], radio.songs[3]];
        ids.sort_unstable();
        expected.sort_unstable();
        assert_eq!(ids, expected);
        assert_eq!(ready.songs[0].source.path.to_str(), Some("/music/song.wav"));
        for song in &ready.songs {
            let valid_from = (song.track.song_id == radio.songs[0]).then_some(coming);
            assert_eq!((song.validity.valid_from, song.validity.valid_until), (valid_from, None));
        }

        let end_all = async |date: NaiveDate| {
            sqlx::query("UPDATE songs SET valid_from = NULL, valid_until = $1")
                .bind(date)
                .execute(db)
                .await
                .unwrap();
        };
        end_all(past).await;
        assert_eq!(standby().await.after, None, "only expired songs are like none");
        end_all(coming).await;
        assert_eq!(standby().await.after, Some(Duration::from_secs(25)));

        // Deleting the playlist turns it off, and says so.
        sqlx::query("DELETE FROM playlists").execute(db).await.unwrap();
        assert_eq!(standby().await.after, None);
        let left = repository::find(db, radio.station).await.unwrap();
        assert_eq!((left.enabled, left.playlist_id, left.after_seconds), (true, None, 25));
    })
    .await;
}
