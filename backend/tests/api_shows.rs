//! Track lists of shows, as a document and as a ZIP with covers.

mod api_common;

use std::io::{Cursor, Read};
use std::path::PathBuf;

use axum_test::{TestResponse, TestServer};
use chrono::{DateTime, Local, Utc};
use id3::TagLike;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;
use zip::{CompressionMethod, ZipArchive};

const PNG: &[u8] = b"\x89PNG\r\n\x1A\nSubstance";
const PNG_PATH: &str = "covers/c61f4778a0b6fced.png";
const JPEG: &[u8] = b"\xFF\xD8\xFFGet Ready";
const JPEG_PATH: &str = "covers/04aa2ec733657f0e.jpg";

struct Api {
    server: TestServer,
    db: PgPool,
    music: PathBuf,
    recordings: PathBuf,
    admin: String,
    station: String,
}

impl Api {
    async fn new(db: PgPool) -> Self {
        let config = api_common::test_config();
        let music = PathBuf::from(&config.music_dir);
        std::fs::create_dir_all(&music).unwrap();
        let recordings = PathBuf::from(&config.recordings_dir);
        let server = TestServer::new(api_common::create_test_app_with_config(db.clone(), config));
        server
            .post("/api/setup/init")
            .json(&json!({"username": "admin", "password": "admin123"}))
            .await;
        let mut api = Self {
            admin: login(&server, "admin").await,
            server,
            db,
            music,
            recordings,
            station: String::new(),
        };
        api.station = api.create_station("Radio Łódź").await;
        api
    }

    async fn create_station(&self, name: &str) -> String {
        let created = self
            .server
            .post("/api/stations")
            .add_header("Authorization", format!("Bearer {}", self.admin))
            .json(&json!({"name": name}))
            .await;
        created.json::<Value>()["id"].as_str().unwrap().to_owned()
    }

    async fn get(&self, path: &str, token: &str) -> TestResponse {
        self.server.get(path).add_header("Authorization", format!("Bearer {token}")).await
    }

    fn path(&self, show: Uuid) -> String {
        format!("/api/stations/{}/broadcasts/{show}/tracklist", self.station)
    }

    /// An account with one permission on the station.
    async fn user_with(&self, username: &str, permission: &str) -> String {
        sqlx::query(
            "WITH account AS (
                 INSERT INTO users (username, password_hash, role) SELECT $1, password_hash, 'user' FROM users WHERE username = 'admin'
                 RETURNING id
             ), role AS (INSERT INTO roles (name) VALUES ($1) RETURNING id),
             granted AS (INSERT INTO role_stations (role_id, station_id, permissions) SELECT id, $2::uuid, ARRAY[$3] FROM role)
             INSERT INTO user_roles (user_id, role_id) SELECT account.id, role.id FROM account, role",
        )
        .bind(username)
        .bind(&self.station)
        .bind(permission)
        .execute(&self.db)
        .await
        .unwrap();
        login(&self.server, username).await
    }

    /// A song in the library. `file` is its content, if there is one.
    async fn song(&self, title: &str, has_cover: bool, file: Option<Vec<u8>>) -> Uuid {
        let name = format!("{title}.mp3");
        if let Some(content) = file {
            std::fs::write(self.music.join(&name), content).unwrap();
        }
        sqlx::query_scalar("INSERT INTO songs (title, artist, file_path, has_cover) VALUES ($1, 'New Order', $2, $3) RETURNING id")
            .bind(title)
            .bind(name)
            .bind(has_cover)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    /// A show of ten minutes with a clean recording of nine.
    async fn show(&self, name: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO live_broadcasts (station_id, kind, streamer_name, started_at, ended_at, recording_format, recording_ms, \
                                          recording_clean, tracklist) \
             VALUES ($1::uuid, 'playlist', $2, '2026-12-28T20:00:00Z', '2026-12-28T20:10:00Z', 'mp3', 540000, true, true) RETURNING id",
        )
        .bind(&self.station)
        .bind(name)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }

    /// One that begins in the given minute and lasts as long.
    async fn aired(&self, show: Uuid, minute: i32, song: Uuid, title: &str) {
        sqlx::query(
            "INSERT INTO broadcast_tracks (broadcast_id, song_id, title, artist, artists, album, duration_ms, started_at, ended_at, \
                                           offset_ms, end_offset_ms) \
             VALUES ($1, $2, $3, 'New Order', ARRAY['New Order'], 'Singles', 61000, \
                     '2026-12-28T20:00:00.120Z'::timestamptz + make_interval(mins => $4), \
                     '2026-12-28T20:01:00.120Z'::timestamptz + make_interval(mins => $4), $4 * 60000, ($4 + 1) * 60000)",
        )
        .bind(show)
        .bind(song)
        .bind(title)
        .bind(minute)
        .execute(&self.db)
        .await
        .unwrap();
    }
}

async fn login(server: &TestServer, username: &str) -> String {
    let answer = server
        .post("/api/auth/login")
        .json(&json!({"username": username, "password": "admin123"}))
        .await;
    answer.json::<Value>()["access_token"].as_str().unwrap().to_owned()
}

fn assert_refused(answer: &TestResponse, status: u16, code: &str) {
    assert_eq!(answer.status_code().as_u16(), status, "{}", answer.text());
    assert_eq!(answer.json::<Value>()["code"], code);
}

/// A file with a cover and one frame of silence. The text makes files with
/// the same cover differ.
fn mp3(text: &str, mime: &str, cover: &[u8]) -> Vec<u8> {
    let mut tag = id3::Tag::new();
    tag.set_title(text);
    tag.add_frame(id3::frame::Picture {
        mime_type: mime.into(),
        picture_type: id3::frame::PictureType::CoverFront,
        description: String::new(),
        data: cover.to_vec(),
    });
    let mut file = Vec::new();
    tag.write_to(&mut file, id3::Version::Id3v24).unwrap();
    let mut frame = vec![0xFF, 0xFB, 0x90, 0x64];
    frame.resize(417, 0);
    file.extend(frame);
    file
}

fn track(title: &str, cover: Option<&str>, song: Uuid) -> Value {
    json!({"title": title, "artist": "New Order", "artists": ["New Order"], "album": "Singles", "duration_ms": 61000, "cover": cover,
        "song_id": song})
}

/// Name, way of storing and content of every entry, in order.
fn unpack(archive: &[u8]) -> Vec<(String, CompressionMethod, Vec<u8>)> {
    let mut archive = ZipArchive::new(Cursor::new(archive)).unwrap();
    let mut entries = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let mut content = Vec::new();
        entry.read_to_end(&mut content).unwrap();
        entries.push((entry.name().to_owned(), entry.compression(), content));
    }
    entries
}

#[sqlx::test(migrations = "./migrations")]
async fn the_archive_needs_nothing_else(db: PgPool) {
    let api = Api::new(db).await;
    let blue_monday = api.song("Blue Monday", true, Some(mp3("Blue Monday", "image/png", PNG))).await;
    let temptation = api.song("Temptation", true, Some(mp3("Temptation", "image/png", PNG))).await;
    let crystal = api.song("Crystal", true, Some(mp3("Crystal", "image/jpeg", JPEG))).await;
    let bare = api.song("Regret", false, Some(b"no tags".to_vec())).await;
    let broken = api.song("Elegia", true, Some(b"no longer an audio file".to_vec())).await;
    let gone = api.song("Ceremony", true, None).await;
    let deleted = api
        .song("Sunrise", true, Some(mp3("Sunrise", "image/jpeg", b"\xFF\xD8\xFFother")))
        .await;

    let show = api.show("Wieczór").await;
    for (minute, (song, title)) in [
        (blue_monday, "Blue Mnday"),
        (gone, "Ceremony"),
        (temptation, "Temptation"),
        (bare, "Regret"),
        (deleted, "Sunrise"),
        (broken, "Elegia"),
        (crystal, "Crystal"),
        (blue_monday, "Blue Monday"),
    ]
    .into_iter()
    .enumerate()
    {
        api.aired(show, minute as i32, song, title).await;
    }
    sqlx::query("DELETE FROM songs WHERE id = $1")
        .bind(deleted)
        .execute(&api.db)
        .await
        .unwrap();

    let airing = |minute: i64, track: &str| {
        json!({"at": format!("2026-12-28T20:0{minute}:00.120Z"), "until": format!("2026-12-28T20:0{}:00.120Z", minute + 1),
            "offset_ms": minute * 60_000, "end_offset_ms": (minute + 1) * 60_000, "track": track})
    };
    let mut expected = json!({
        "format": "surcast-tracklist",
        "version": 1,
        "station": {"id": api.station, "name": "Radio Łódź", "slug": "radio-Łódź"},
        "show": {
            "id": show, "kind": "playlist", "name": "Wieczór",
            "started_at": "2026-12-28T20:00:00.000Z", "ended_at": "2026-12-28T20:10:00.000Z",
            "recording": {"format": "mp3", "duration_ms": 540000, "clean": true},
        },
        "tracks": {
            "1": track("Blue Monday", Some(PNG_PATH), blue_monday),
            "2": track("Ceremony", None, gone),
            "3": track("Temptation", Some(PNG_PATH), temptation),
            "4": track("Regret", None, bare),
            "5": track("Sunrise", None, deleted),
            "6": track("Elegia", None, broken),
            "7": track("Crystal", Some(JPEG_PATH), crystal),
        },
        "timeline": [
            airing(0, "1"), airing(1, "2"), airing(2, "3"), airing(3, "4"), airing(4, "5"), airing(5, "6"), airing(6, "7"), airing(7, "1"),
        ],
    });

    let answer = api.get(&format!("{}/zip", api.path(show)), &api.admin).await;
    assert_eq!(answer.status_code(), 200, "{}", answer.text());
    assert_eq!(answer.header("content-type"), "application/zip");
    assert_eq!(
        answer.header("content-length").to_str().unwrap(),
        answer.as_bytes().len().to_string()
    );
    let mut entries = unpack(answer.as_bytes());
    let (name, _, list) = entries.remove(0);
    assert_eq!(name, "tracklist.json");
    let list = String::from_utf8(list).unwrap();
    assert!(list.starts_with("{\n  \"format\": \"surcast-tracklist\",\n"), "{list}");
    assert!(list.contains("Radio Łódź"), "letters are not escaped");
    assert_eq!(serde_json::from_str::<Value>(&list).unwrap(), expected);
    // Images do not get smaller, so they are not compressed again.
    let stored = CompressionMethod::Stored;
    assert_eq!(
        entries,
        [
            (PNG_PATH.to_owned(), stored, PNG.to_vec()),
            (JPEG_PATH.to_owned(), stored, JPEG.to_vec())
        ]
    );
    assert_eq!(std::fs::read_dir(&api.recordings).unwrap().count(), 0, "no temporary file is left");

    for track in expected["tracks"].as_object_mut().unwrap().values_mut() {
        track["cover"] = Value::Null;
    }
    let document = api.get(&api.path(show), &api.admin).await;
    assert_eq!(document.json::<Value>(), expected);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_running_show_and_an_empty_list_are_fine(db: PgPool) {
    let api = Api::new(db).await;
    let show = api.show("Evening").await;
    sqlx::query("UPDATE live_broadcasts SET ended_at = NULL, recording_format = NULL, recording_ms = NULL")
        .execute(&api.db)
        .await
        .unwrap();
    let document = api.get(&api.path(show), &api.admin).await.json::<Value>();
    assert_eq!(document["show"]["ended_at"], Value::Null);
    assert_eq!(document["show"]["recording"], Value::Null);
    assert_eq!((&document["tracks"], &document["timeline"]), (&json!({}), &json!([])));

    let song = api.song("Regret", false, None).await;
    api.aired(show, 0, song, "Regret").await;
    sqlx::query("UPDATE broadcast_tracks SET ended_at = NULL, offset_ms = NULL, end_offset_ms = NULL")
        .execute(&api.db)
        .await
        .unwrap();
    let archive = api.get(&format!("{}/zip", api.path(show)), &api.admin).await;
    let entries = unpack(archive.as_bytes());
    assert_eq!(entries.len(), 1, "no covers");
    let document: Value = serde_json::from_slice(&entries[0].2).unwrap();
    assert_eq!(
        document["timeline"],
        json!([{"at": "2026-12-28T20:00:00.120Z", "until": null, "offset_ms": null, "end_offset_ms": null, "track": "1"}])
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn only_shows_of_the_station_with_a_list_are_found(db: PgPool) {
    let api = Api::new(db).await;
    let show = api.show("Evening").await;
    let other = api.create_station("Other").await;
    let without = api.show("Without").await;
    sqlx::query("UPDATE live_broadcasts SET tracklist = false WHERE id = $1")
        .bind(without)
        .execute(&api.db)
        .await
        .unwrap();
    for ending in ["", "/zip"] {
        let foreign = format!("/api/stations/{other}/broadcasts/{show}/tracklist{ending}");
        assert_refused(&api.get(&foreign, &api.admin).await, 404, "NOT_FOUND");
        let unknown = format!("{}{ending}", api.path(Uuid::new_v4()));
        assert_refused(&api.get(&unknown, &api.admin).await, 404, "NOT_FOUND");
        let not_kept = format!("{}{ending}", api.path(without));
        assert_refused(&api.get(&not_kept, &api.admin).await, 404, "TRACKLIST_NOT_KEPT");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn track_lists_need_the_permission_for_recordings(db: PgPool) {
    let api = Api::new(db).await;
    let show = api.show("Evening").await;
    let recordings = api.user_with("recordings", "station.recordings").await;
    let viewer = api.user_with("viewer", "station.view").await;
    let (document, archive) = (api.path(show), format!("{}/zip", api.path(show)));
    for path in [&document, &archive] {
        assert_eq!(api.get(path, &recordings).await.status_code(), 200, "{path}");
        assert_eq!(api.get(path, &viewer).await.status_code(), 403, "{path}");
        assert_eq!(api.server.get(path).await.status_code(), 401, "{path}");
    }
    // A link cannot send a header, so the file also takes the token there.
    let in_address = async |path: &str, token: &str| api.server.get(path).add_query_param("token", token).await.status_code();
    assert_eq!(in_address(&archive, &recordings).await, 200);
    assert_eq!(in_address(&archive, &viewer).await, 403);
    assert_eq!(in_address(&archive, "wrong").await, 401);
    assert_eq!(in_address(&document, &recordings).await, 401);
}

#[sqlx::test(migrations = "./migrations")]
async fn the_file_name_is_safe_and_keeps_its_letters(db: PgPool) {
    let api = Api::new(db).await;
    let started_at: DateTime<Utc> = "2026-12-28T20:00:00Z".parse().unwrap();
    let date = started_at.with_timezone(&Local).format("%Y-%m-%d_%H-%M-%S");
    for (name, ascii, encoded) in [
        ("Evening", "Evening", "Evening"),
        (
            "Wieczór \"Rock/Pop\" \\ Łódź",
            "Wiecz_r__Rock_Pop______d_",
            "Wiecz%C3%B3r__Rock_Pop____%C5%81%C3%B3d%C5%BA",
        ),
    ] {
        let show = api.show(name).await;
        let answer = api.get(&format!("{}/zip", api.path(show)), &api.admin).await;
        assert_eq!(
            answer.header("content-disposition").to_str().unwrap(),
            format!("attachment; filename=\"{date}_{ascii}.zip\"; filename*=UTF-8''{date}_{encoded}.zip")
        );
        let document: Value = serde_json::from_slice(&unpack(answer.as_bytes())[0].2).unwrap();
        assert_eq!(document["show"]["name"], name, "the document has the real name");
    }
}
