//! Songs that are in the library more than once: finding and merging them, and
//! uploads that would add them.

mod api_common;

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use api_common::wav;
use axum_test::multipart::{MultipartForm, Part};
use axum_test::{TestResponse, TestServer};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

struct Api {
    server: TestServer,
    db: PgPool,
    music: PathBuf,
    admin: String,
}

impl Api {
    async fn new(db: PgPool) -> Self {
        let config = api_common::test_config();
        let music = PathBuf::from(&config.music_dir);
        std::fs::create_dir_all(&music).unwrap();
        let server = TestServer::new(api_common::create_test_app_with_config(db.clone(), config));
        server
            .post("/api/setup/init")
            .json(&json!({"username": "admin", "password": "admin123"}))
            .await;
        Self {
            admin: login(&server, "admin", "admin123").await,
            server,
            db,
            music,
        }
    }

    async fn request(&self, method: &str, path: &str, token: &str, body: Option<Value>) -> TestResponse {
        let request = self
            .server
            .method(method.parse().unwrap(), path)
            .add_header("Authorization", format!("Bearer {token}"));
        match body {
            Some(body) => request.json(&body).await,
            None => request.await,
        }
    }

    async fn get(&self, path: &str) -> Value {
        let answer = self.request("GET", path, &self.admin, None).await;
        assert_eq!(answer.status_code(), 200, "{path}: {}", answer.text());
        answer.json()
    }

    async fn post(&self, path: &str, body: Value) -> TestResponse {
        self.request("POST", path, &self.admin, Some(body)).await
    }

    async fn upload(&self, path: &str, form: MultipartForm) -> TestResponse {
        self.server
            .post(path)
            .add_header("Authorization", format!("Bearer {}", self.admin))
            .multipart(form)
            .await
    }

    /// Runs an upload job to its end.
    async fn job(&self, form: MultipartForm) -> Value {
        let started = self.upload("/api/uploads", form).await;
        assert_eq!(started.status_code(), 202, "{}", started.text());
        let path = format!("/api/uploads/{}", started.json::<Value>()["job_id"].as_str().unwrap());
        for _ in 0..200 {
            let job = self.get(&path).await;
            if job["status"] == "done" {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the upload does not end");
    }

    /// A song whose file is in the music directory.
    async fn song(&self, title: &str, path: &str, audio: &str) -> Uuid {
        std::fs::write(self.music.join(path), wav(0.0, 1.0, 0.0)).unwrap();
        sqlx::query_scalar(
            "INSERT INTO songs (title, artist, file_path, file_size, duration, content_hash, mime_type)
             VALUES ($1, 'Artist', $2, 16044, 200, NULLIF($3, ''), 'audio/wav') RETURNING id",
        )
        .bind(title)
        .bind(path)
        .bind(audio)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }

    async fn create(&self, path: &str, name: &str) -> Uuid {
        let created = self.post(path, json!({"name": name})).await;
        assert_eq!(created.status_code(), 201, "{}", created.text());
        created.json::<Value>()["id"].as_str().unwrap().parse().unwrap()
    }

    /// Paths below the music directory.
    fn files(&self) -> Vec<String> {
        fn collect(directory: &std::path::Path, base: &std::path::Path, files: &mut Vec<String>) {
            for entry in std::fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.file_name().unwrap().to_string_lossy().starts_with('.') {
                    continue;
                }
                if path.is_dir() {
                    collect(&path, base, files);
                } else {
                    files.push(path.strip_prefix(base).unwrap().to_string_lossy().into_owned());
                }
            }
        }
        let mut files = Vec::new();
        collect(&self.music, &self.music, &mut files);
        files.sort();
        files
    }

    async fn song_count(&self) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM songs").fetch_one(&self.db).await.unwrap()
    }
}

async fn login(server: &TestServer, username: &str, password: &str) -> String {
    let answer = server
        .post("/api/auth/login")
        .json(&json!({"username": username, "password": password}))
        .await;
    answer.json::<Value>()["access_token"].as_str().unwrap().to_owned()
}

fn part(name: &str, content: &[u8]) -> Part {
    Part::bytes(content.to_vec()).file_name(name.to_owned()).mime_type("audio/mpeg")
}

fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, content) in entries {
        archive.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        archive.write_all(content).unwrap();
    }
    archive.finish().unwrap().into_inner()
}

fn ids(songs: &Value) -> Vec<Uuid> {
    let songs = songs.as_array().unwrap().iter();
    songs.map(|song| song["id"].as_str().unwrap().parse().unwrap()).collect()
}

#[sqlx::test(migrations = "./migrations")]
async fn groups_come_in_pages_with_everything_to_decide(pool: PgPool) {
    let api = Api::new(pool).await;
    let first = api.song("Same", "a.wav", "x").await;
    let second = api.song("Retagged", "b.wav", "x").await;
    let studio = api.song("Song", "c.wav", "y").await;
    let again = api.song("SONG (feat. Guest)", "d.mp3", "").await;
    api.song("Song (Live)", "e.wav", "z").await;
    sqlx::query("UPDATE songs SET loudness = -9.5, has_cover = true WHERE id = $1")
        .bind(first)
        .execute(&api.db)
        .await
        .unwrap();
    let station = api.create("/api/stations", "Radio").await;
    let playlist = api.create("/api/playlists", "Hits").await;
    for (table, owner, id) in [
        ("station_songs", "station_id", station),
        ("playlist_songs", "playlist_id", playlist),
    ] {
        sqlx::query(&format!("INSERT INTO {table} ({owner}, song_id) VALUES ($1, $2)"))
            .bind(id)
            .bind(second)
            .execute(&api.db)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO play_history (station_id, kind, song_id, title, ended_at) VALUES ($1, 'song', $2, 'Retagged', NOW())")
        .bind(station)
        .bind(second)
        .execute(&api.db)
        .await
        .unwrap();

    let page = api.get("/api/songs/duplicates?per_page=1").await;
    assert_eq!((&page["total"], &page["unexamined"]), (&json!(2), &json!(1)), "{page}");
    let group = &page["groups"][0];
    assert_eq!(group["kind"], "same_audio");
    assert_eq!(ids(&group["songs"]), [first, second]);
    // The same audio, so what is used counts.
    assert_eq!(group["suggested_id"], json!(second));
    let (plain, used) = (&group["songs"][0], &group["songs"][1]);
    assert_eq!((&plain["loudness"], &plain["has_cover"]), (&json!(-9.5), &json!(true)));
    assert_eq!((&plain["format"], &plain["file_size"]), (&json!("wav"), &json!(16044)));
    assert_eq!(plain["bitrate_kbps"], 128, "8 kHz with 16 bits");
    assert_eq!((&plain["plays"], &used["plays"]), (&json!(0), &json!(1)));
    assert_eq!(used["stations"], json!([{"id": station, "name": "Radio"}]));
    assert_eq!(used["playlists"], json!([{"id": playlist, "name": "Hits"}]));

    let page = api.get("/api/songs/duplicates?per_page=1&page=2").await;
    assert_eq!(page["groups"][0]["kind"], "similar");
    assert_eq!(ids(&page["groups"][0]["songs"]), [studio, again]);
    assert_eq!(page["groups"][0]["suggested_id"], json!(studio), "lossless is better");
    assert_eq!(api.get("/api/songs/duplicates?per_page=1&page=3").await["groups"], json!([]));

    // Keeping a song outside its dates would take the other one off the air.
    for (from, until) in [(None, Some("2020-12-31")), (Some("2999-01-01"), None)] {
        sqlx::query("UPDATE songs SET valid_from = $2::text::date, valid_until = $3::text::date WHERE id = $1")
            .bind(studio)
            .bind(from)
            .bind(until)
            .execute(&api.db)
            .await
            .unwrap();
        let page = api.get("/api/songs/duplicates?per_page=1&page=2").await;
        let group = &page["groups"][0];
        assert_eq!(group["suggested_id"], json!(again), "{from:?} {until:?}");
        let limited = &group["songs"][0];
        assert_eq!((&limited["valid_from"], &limited["valid_until"]), (&json!(from), &json!(until)));
    }

    // Remembered, also when the songs are looked at in another order.
    let dismissed = api
        .post("/api/songs/duplicates/dismiss", json!({"song_ids": [again, studio]}))
        .await;
    assert_eq!(dismissed.status_code(), 204, "{}", dismissed.text());
    let page = api.get("/api/songs/duplicates").await;
    assert_eq!(
        (page["total"].as_i64(), &page["groups"][0]["kind"]),
        (Some(1), &json!("same_audio"))
    );
    for (body, status) in [
        (json!({"song_ids": [again, again]}), 400),
        (json!({"song_ids": [again, Uuid::new_v4()]}), 404),
    ] {
        let answer = api.post("/api/songs/duplicates/dismiss", body).await;
        assert_eq!(answer.status_code(), status, "{}", answer.text());
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn a_merge_deletes_the_files_and_shows_the_song_everywhere(pool: PgPool) {
    let api = Api::new(pool).await;
    let keep = api.song("Song", "keep.wav", "x").await;
    let copy = api.song("Song", "copy.wav", "x").await;
    // Added twice on purpose, with one file.
    let twin = api.song("Song", "keep.wav", "x").await;
    let station = api.create("/api/stations", "Radio").await;
    let playlist = api.create("/api/playlists", "Hits").await;
    let songs = json!({"song_ids": [copy]});
    for path in [
        format!("/api/stations/{station}/songs"),
        format!("/api/stations/{station}/queue"),
        format!("/api/playlists/{playlist}/songs"),
    ] {
        assert_eq!(api.post(&path, songs.clone()).await.status_code(), 201, "{path}");
    }

    let on_air = "INSERT INTO play_history (station_id, kind, song_id, title) VALUES ($1, 'song', $2, 'Song')";
    sqlx::query(on_air).bind(station).bind(copy).execute(&api.db).await.unwrap();
    let request = json!({"keep": keep, "remove": [copy, twin]});
    let refused = api.post("/api/songs/duplicates/merge", request.clone()).await;
    assert_eq!(refused.status_code(), 409);
    assert_eq!(refused.json::<Value>()["code"], "SONG_ON_AIR");
    assert_eq!(
        (api.song_count().await, api.files()),
        (3, vec!["copy.wav".to_owned(), "keep.wav".to_owned()])
    );

    sqlx::query("UPDATE play_history SET ended_at = NOW()")
        .execute(&api.db)
        .await
        .unwrap();
    let merged = api.post("/api/songs/duplicates/merge", request).await;
    assert_eq!(merged.status_code(), 200, "{}", merged.text());
    let merged: Value = merged.json();
    assert_eq!((&merged["id"], &merged["station_ids"]), (&json!(keep), &json!([station])));
    assert_eq!((api.song_count().await, api.files()), (1, vec!["keep.wav".to_owned()]));
    let songs = api.get(&format!("/api/playlists/{playlist}/songs")).await;
    assert_eq!(songs["songs"][0]["song_id"], json!(keep), "{songs}");
    let queue = api.get(&format!("/api/stations/{station}/queue")).await;
    assert_eq!(queue[0]["song_id"], json!(keep), "{queue}");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_merge_never_deletes_the_only_copy(pool: PgPool) {
    let api = Api::new(pool).await;
    let keep = api.song("Song", "keep.wav", "x").await;
    let copy = api.song("Song", "copy.wav", "x").await;
    // Over FTP, and no scan has seen it yet.
    std::fs::remove_file(api.music.join("keep.wav")).unwrap();
    let request = json!({"keep": keep, "remove": [copy]});
    let refused = api.post("/api/songs/duplicates/merge", request).await;
    assert_eq!(refused.status_code(), 409, "{}", refused.text());
    assert_eq!(refused.json::<Value>()["code"], "SONG_FILE_MISSING");
    assert_eq!((api.song_count().await, api.files()), (2, vec!["copy.wav".to_owned()]));

    // Old libraries name the same file by its whole path.
    let absolute = api.music.join("copy.wav");
    let old = api.song("Song", absolute.to_str().unwrap(), "x").await;
    let request = json!({"keep": old, "remove": [copy]});
    let merged = api.post("/api/songs/duplicates/merge", request).await;
    assert_eq!(merged.status_code(), 200, "{}", merged.text());
    assert_eq!(api.files(), ["copy.wav"]);

    let copy = api.song("Song", "copy.wav", "x").await;
    let deleted = api.request("DELETE", &format!("/api/songs/{copy}"), &api.admin, None).await;
    assert_eq!(deleted.status_code(), 204, "{}", deleted.text());
    assert_eq!(api.files(), ["copy.wav"]);

    // Their files are deleted, too, but nothing outside of the music directory.
    let new = api.song("Song", "new.wav", "x").await;
    let outside = tempfile::tempdir().unwrap();
    let elsewhere = outside.path().join("elsewhere.wav");
    let foreign = api.song("Song", elsewhere.to_str().unwrap(), "x").await;
    let request = json!({"keep": new, "remove": [old, foreign]});
    let merged = api.post("/api/songs/duplicates/merge", request).await;
    assert_eq!(merged.status_code(), 200, "{}", merged.text());
    assert_eq!((api.song_count().await, api.files()), (2, vec!["new.wav".to_owned()]));
    assert!(elsewhere.exists());
}

#[sqlx::test(migrations = "./migrations")]
async fn merging_needs_the_right_to_delete(pool: PgPool) {
    let api = Api::new(pool).await;
    let (keep, copy) = (api.song("Song", "a.wav", "x").await, api.song("Song", "b.wav", "x").await);
    let role = json!({"name": "Editor", "permissions": ["library.view", "library.edit"], "all_stations_permissions": [], "all_playlists_permissions": [], "playlists": [], "stations": []});
    let role = api.post("/api/roles", role).await;
    assert_eq!(role.status_code(), 201, "{}", role.text());
    let role = role.json::<Value>()["id"].clone();
    let account = json!({"username": "editor", "password": "password123", "role": "user", "role_ids": [role]});
    let account = api.post("/api/users", account).await;
    assert_eq!(account.status_code(), 201, "{}", account.text());
    let editor = login(&api.server, "editor", "password123").await;

    let playlist = api.post("/api/playlists", json!({"name": "Hits"})).await.json::<Value>()["id"].clone();
    let added = api
        .post(
            &format!("/api/playlists/{}/songs", playlist.as_str().unwrap()),
            json!({"song_ids": [keep]}),
        )
        .await;
    assert_eq!(added.status_code(), 201, "{}", added.text());
    let named = async |token: &str| {
        let found = api.request("GET", "/api/songs/duplicates", token, None).await;
        assert_eq!(found.json::<Value>()["total"], 1, "{}", found.text());
        found.text().contains("Hits")
    };
    assert!(named(&api.admin).await);
    assert!(!named(&editor).await, "the account may not see the playlist");
    let merge = json!({"keep": keep, "remove": [copy]});
    let refused = api.request("POST", "/api/songs/duplicates/merge", &editor, Some(merge)).await;
    assert_eq!(refused.status_code(), 403);
    assert_eq!(api.song_count().await, 2);
    let dismiss = json!({"song_ids": [keep, copy]});
    let dismissed = api.request("POST", "/api/songs/duplicates/dismiss", &editor, Some(dismiss)).await;
    assert_eq!(dismissed.status_code(), 204, "{}", dismissed.text());
}

#[sqlx::test(migrations = "./migrations")]
async fn a_refused_upload_leaves_no_file(pool: PgPool) {
    let api = Api::new(pool).await;
    let form = |name: &str| MultipartForm::new().add_part("file", part(name, b"some audio"));
    assert_eq!(api.upload("/api/songs", form("Song.mp3")).await.status_code(), 201);

    let refused = api.upload("/api/songs", form("Album/Copy.mp3")).await;
    assert_eq!(refused.status_code(), 200);
    assert_eq!(refused.json::<Value>()["duplicate"]["file_path"], "Song.mp3");
    assert_eq!(api.files(), ["Song.mp3"]);
    // Under its own name it is the file of the song.
    assert_eq!(api.upload("/api/songs", form("Song.mp3")).await.status_code(), 200);
    assert_eq!(api.files(), ["Song.mp3"]);
    // Somebody else put this one there.
    std::fs::write(api.music.join("Mine.mp3"), b"some audio").unwrap();
    assert_eq!(api.upload("/api/songs", form("Mine.mp3")).await.status_code(), 200);
    assert_eq!(api.files(), ["Mine.mp3", "Song.mp3"]);

    let archive = MultipartForm::new().add_part("file", part("a.zip", &zip(&[("Zipped.mp3", b"some audio")])));
    assert_eq!(api.upload("/api/songs/zip", archive).await.status_code(), 200);
    let job = api.job(form("Third.mp3")).await;
    assert_eq!((&job["skipped"], &job["processed"]), (&json!(1), &json!(0)));
    assert_eq!(api.files(), ["Mine.mp3", "Song.mp3"]);

    // The file of the song is gone, and this is the only copy.
    std::fs::remove_file(api.music.join("Song.mp3")).unwrap();
    std::fs::remove_file(api.music.join("Mine.mp3")).unwrap();
    assert_eq!(api.upload("/api/songs", form("Rescue.mp3")).await.status_code(), 200);
    assert_eq!(api.files(), ["Rescue.mp3"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn refused_files_can_be_sent_again_alone(pool: PgPool) {
    let api = Api::new(pool).await;
    let known = MultipartForm::new()
        .add_part("file", part("known.mp3", b"known"))
        .add_part("file", part("known too.mp3", b"known too"));
    assert_eq!(api.job(known).await["processed"], 2);

    let archive = zip(&[("Disc 1/one.mp3", b"one"), ("Disc 1/two.mp3", b"known too"), ("notes.txt", b"n")]);
    let form = MultipartForm::new()
        .add_part("file", part("new.mp3", b"new"))
        .add_part("file", part("copy.mp3", b"known"))
        .add_part("file", part("album.zip", &archive));
    let job = api.job(form).await;
    assert_eq!((&job["processed"], &job["skipped"]), (&json!(2), &json!(2)), "{job}");
    let refused = job["duplicates"].as_array().unwrap().iter();
    let refused: Vec<_> = refused.map(|file| (&file["file_index"], &file["zip_entry"])).collect();
    assert_eq!(refused, [(&json!(1), &Value::Null), (&json!(2), &json!("Disc 1/two.mp3"))]);
    assert_eq!(api.song_count().await, 4);

    let form = MultipartForm::new()
        .add_text("allow_duplicate", "true")
        .add_text("zip_entries", json!(["Disc 1/two.mp3"]).to_string())
        .add_part("file", part("copy.mp3", b"known"))
        .add_part("file", part("album.zip", &archive));
    let job = api.job(form).await;
    assert_eq!((&job["total"], &job["processed"]), (&json!(2), &json!(2)), "{job}");
    let mut paths: Vec<String> = sqlx::query_scalar("SELECT file_path FROM songs").fetch_all(&api.db).await.unwrap();
    paths.sort();
    assert_eq!(
        paths,
        [
            "Disc 1/one.mp3",
            "Disc 1/two.mp3",
            "copy.mp3",
            "known too.mp3",
            "known.mp3",
            "new.mp3"
        ]
    );

    let wrong = MultipartForm::new()
        .add_text("zip_entries", "one.mp3")
        .add_part("file", part("album.zip", &archive));
    assert_eq!(api.upload("/api/uploads", wrong).await.status_code(), 400);
}
