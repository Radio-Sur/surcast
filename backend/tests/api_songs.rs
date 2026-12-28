mod api_common;

use axum_test::multipart::{MultipartForm, Part};
use axum_test::TestServer;
use base64::Engine;
use id3::TagLike;
use serde_json::json;
use sqlx::PgPool;
use std::io::Write;
use surcast_backend::songs::repository::{insert_song_record, InsertSongParams};
use uuid::Uuid;

fn make_song_form(title: &str, artist: &str) -> MultipartForm {
    MultipartForm::new().add_text("title", title).add_text("artist", artist).add_part(
        "file",
        Part::bytes(b"fake audio content" as &[_])
            .file_name("test.mp3")
            .mime_type("audio/mpeg"),
    )
}

async fn setup_auth(pool: PgPool) -> (TestServer, String) {
    let app = api_common::create_test_app(pool);
    let server = TestServer::new(app);

    server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;

    let login_resp = server
        .post("/api/auth/login")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;

    let token = login_resp.json::<serde_json::Value>()["access_token"].as_str().unwrap().to_string();

    (server, token)
}

async fn create_song(server: &TestServer, token: &str) -> (Uuid, String) {
    let form = make_song_form("Test Song", "Test Artist");
    let resp = server
        .post("/api/songs")
        .add_header("Authorization", &format!("Bearer {token}"))
        .multipart(form)
        .await;
    assert_eq!(resp.status_code(), 201);
    let body = resp.json::<serde_json::Value>();
    assert!(body["created"].as_bool().unwrap());
    assert!(body["duplicate"].is_null());
    let song = &body["song"];
    let song_id: Uuid = song["id"].as_str().unwrap().parse().unwrap();
    (song_id, song["title"].as_str().unwrap().to_string())
}

async fn create_station(server: &TestServer, token: &str) -> Uuid {
    let resp = server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Song Test Station"}))
        .await;
    resp.json::<serde_json::Value>()["id"].as_str().unwrap().parse().unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn test_upload_song_multipart_returns_201(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let form = make_song_form("Uploaded Song", "Uploaded Artist");
    let resp = server
        .post("/api/songs")
        .add_header("Authorization", &format!("Bearer {token}"))
        .multipart(form)
        .await;
    assert_eq!(resp.status_code(), 201);
    let body = resp.json::<serde_json::Value>();
    assert!(body["created"].as_bool().unwrap());
    let song = &body["song"];
    assert_eq!(song["title"].as_str().unwrap(), "Uploaded Song");
    assert_eq!(song["artist"].as_str().unwrap(), "Uploaded Artist");
    assert!(!song["id"].as_str().unwrap().is_empty());
    assert_eq!(song["origin"].as_str().unwrap(), "api");
    assert_eq!(song["file_path"].as_str().unwrap(), "test.mp3");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_list_songs_returns_200(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;
    create_song(&server, &token).await;

    let resp = server
        .get("/api/songs")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    let list = resp.json::<Vec<serde_json::Value>>();
    assert!(!list.is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_get_song_by_id_returns_200(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;
    let (song_id, _) = create_song(&server, &token).await;

    let resp = server
        .get(&format!("/api/songs/{song_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    assert_eq!(resp.json::<serde_json::Value>()["title"].as_str().unwrap(), "Test Song");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_update_song_returns_200(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;
    let (song_id, _) = create_song(&server, &token).await;

    let resp = server
        .put(&format!("/api/songs/{song_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"title": "Updated Title", "artist": "Updated Artist"}))
        .await;
    assert_eq!(resp.status_code(), 200);
    assert_eq!(resp.json::<serde_json::Value>()["title"].as_str().unwrap(), "Updated Title");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_delete_song_returns_204(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;
    let (song_id, _) = create_song(&server, &token).await;

    let resp = server
        .delete(&format!("/api/songs/{song_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 204);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_assign_song_to_station_returns_200(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;
    let (song_id, _) = create_song(&server, &token).await;
    let station_id = create_station(&server, &token).await;

    let resp = server
        .post(&format!("/api/songs/{song_id}/stations"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"station_ids": [station_id]}))
        .await;
    assert_eq!(resp.status_code(), 200);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_remove_song_from_station_returns_204(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;
    let (song_id, _) = create_song(&server, &token).await;
    let station_id = create_station(&server, &token).await;

    server
        .post(&format!("/api/songs/{song_id}/stations"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"station_ids": [station_id]}))
        .await;

    let resp = server
        .delete(&format!("/api/songs/{song_id}/stations/{station_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 204);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_get_song_wrong_id_returns_404(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;
    let fake_id = Uuid::nil();

    let resp = server
        .get(&format!("/api/songs/{fake_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_get_song_file_requires_auth(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;
    let (song_id, _) = create_song(&server, &token).await;

    let resp = server.get(&format!("/api/songs/{song_id}/file")).await;
    assert_eq!(resp.status_code(), 401);
}

async fn setup_auth_with_music(pool: PgPool) -> (TestServer, String, String, PgPool) {
    let mut config = api_common::test_config();
    let holder = tempfile::tempdir().expect("test music dir");
    let music_dir = holder.path().to_string_lossy().to_string();
    std::mem::forget(holder);
    config.music_dir = music_dir.clone();
    let db = pool.clone();
    let app = api_common::create_test_app_with_config(pool, config);
    let server = TestServer::new(app);

    server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;

    let login_resp = server
        .post("/api/auth/login")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;

    let token = login_resp.json::<serde_json::Value>()["access_token"].as_str().unwrap().to_string();

    (server, token, music_dir, db)
}

async fn upload_named(server: &TestServer, token: &str, filename: &str, bytes: Vec<u8>, allow_duplicate: bool) -> (u16, serde_json::Value) {
    let form = MultipartForm::new().add_part("file", Part::bytes(bytes).file_name(filename.to_string()).mime_type("audio/mpeg"));
    let url = if allow_duplicate {
        "/api/songs?allow_duplicate=true"
    } else {
        "/api/songs"
    };
    let resp = server
        .post(url)
        .add_header("Authorization", &format!("Bearer {token}"))
        .multipart(form)
        .await;
    (resp.status_code().as_u16(), resp.json::<serde_json::Value>())
}

/// Scanner skips files modified in the last seconds (uploads in progress).
/// Age the whole fixture tree so it counts as stable before each scan.
fn stabilize_tree(music_dir: &str) {
    let ok = std::process::Command::new("find")
        .args([music_dir, "-exec", "touch", "-d", "5 minutes ago", "{}", "+"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    assert!(ok, "failed to age fixtures in {music_dir}");
}

async fn reset_scan_throttle(pool: &PgPool) {
    sqlx::query("DELETE FROM library_scan")
        .execute(pool)
        .await
        .expect("reset scan throttle");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_upload_duplicate_reports_existing_and_confirms(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let (status, first) = upload_named(&server, &token, "first.mp3", b"identical song bytes".to_vec(), false).await;
    assert_eq!(status, 201);
    assert!(first["created"].as_bool().unwrap());
    let first_id = first["song"]["id"].as_str().unwrap().to_string();
    assert_eq!(first["song"]["file_path"].as_str().unwrap(), "first.mp3");

    // Same content under another name: no second row, duplicate reported.
    let (status, dup) = upload_named(&server, &token, "second.mp3", b"identical song bytes".to_vec(), false).await;
    assert_eq!(status, 200);
    assert!(!dup["created"].as_bool().unwrap());
    assert_eq!(dup["duplicate"]["song_id"].as_str().unwrap(), first_id);
    assert_eq!(dup["duplicate"]["file_path"].as_str().unwrap(), "first.mp3");

    // Confirmed: forces a second row sharing the file content.
    let (status, forced) = upload_named(&server, &token, "second.mp3", b"identical song bytes".to_vec(), true).await;
    assert_eq!(status, 201);
    assert!(forced["created"].as_bool().unwrap());
    assert_ne!(forced["song"]["id"].as_str().unwrap(), first_id);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_scan_imports_dropped_files(pool: PgPool) {
    let (server, token, music_dir, _db) = setup_auth_with_music(pool).await;

    std::fs::create_dir_all(format!("{music_dir}/rock")).unwrap();
    std::fs::write(format!("{music_dir}/rock/song-a.mp3"), b"scan audio A").unwrap();
    std::fs::write(format!("{music_dir}/song-b.mp3"), b"scan audio B").unwrap();

    stabilize_tree(&music_dir);
    let resp = server
        .post("/api/songs/scan")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    let report = resp.json::<serde_json::Value>();
    assert!(!report["throttled"].as_bool().unwrap());
    assert_eq!(report["added"].as_i64().unwrap(), 2);

    let list = server
        .get("/api/songs")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await
        .json::<Vec<serde_json::Value>>();
    let paths: Vec<&str> = list.iter().map(|s| s["file_path"].as_str().unwrap()).collect();
    assert!(paths.contains(&"rock/song-a.mp3"));
    assert!(paths.contains(&"song-b.mp3"));
    assert!(list.iter().all(|s| s["origin"].as_str().unwrap() == "directory"));
    assert!(list.iter().all(|s| s["uploaded_by"].is_null()));

    // Immediate second scan is throttled.
    stabilize_tree(&music_dir);
    let report = server
        .post("/api/songs/scan")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await
        .json::<serde_json::Value>();
    assert!(report["throttled"].as_bool().unwrap());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_scan_detects_rename_deletion_and_restore(pool: PgPool) {
    let (server, token, music_dir, db) = setup_auth_with_music(pool).await;

    std::fs::write(format!("{music_dir}/original.mp3"), b"rename me audio").unwrap();
    stabilize_tree(&music_dir);
    let report = server
        .post("/api/songs/scan")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await
        .json::<serde_json::Value>();
    assert_eq!(report["added"].as_i64().unwrap(), 1);

    let list = server
        .get("/api/songs")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await
        .json::<Vec<serde_json::Value>>();
    let song_id = list[0]["id"].as_str().unwrap().to_string();

    // System-level rename: same id, new path, no new row.
    std::fs::create_dir_all(format!("{music_dir}/moved")).unwrap();
    std::fs::rename(format!("{music_dir}/original.mp3"), format!("{music_dir}/moved/renamed.mp3")).unwrap();
    reset_scan_throttle(&db).await;
    stabilize_tree(&music_dir);
    let report = server
        .post("/api/songs/scan")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await
        .json::<serde_json::Value>();
    assert_eq!(report["renamed"].as_i64().unwrap(), 1);
    assert_eq!(report["added"].as_i64().unwrap(), 0);

    let song = server
        .get(&format!("/api/songs/{song_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await
        .json::<serde_json::Value>();
    assert_eq!(song["id"].as_str().unwrap(), song_id);
    assert_eq!(song["file_path"].as_str().unwrap(), "moved/renamed.mp3");

    // Deletion: row stays, flagged missing.
    std::fs::remove_file(format!("{music_dir}/moved/renamed.mp3")).unwrap();
    reset_scan_throttle(&db).await;
    stabilize_tree(&music_dir);
    let report = server
        .post("/api/songs/scan")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await
        .json::<serde_json::Value>();
    assert_eq!(report["marked_missing"].as_i64().unwrap(), 1);

    let song = server
        .get(&format!("/api/songs/{song_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await
        .json::<serde_json::Value>();
    assert!(song["missing_since"].is_string());

    // Missing songs cannot enter a queue.
    let station_id = create_station(&server, &token).await;
    server
        .post(&format!("/api/songs/{song_id}/stations"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"station_ids": [station_id]}))
        .await;
    let resp = server
        .post(&format!("/api/stations/{station_id}/queue"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"song_ids": [song_id]}))
        .await;
    assert_eq!(resp.status_code(), 409);

    // File back: flag clears automatically.
    std::fs::write(format!("{music_dir}/moved/renamed.mp3"), b"rename me audio").unwrap();
    reset_scan_throttle(&db).await;
    stabilize_tree(&music_dir);
    let report = server
        .post("/api/songs/scan")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await
        .json::<serde_json::Value>();
    assert_eq!(report["restored"].as_i64().unwrap(), 1);
}

const COVER_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9Zl1sAAAAASUVORK5CYII=";

#[sqlx::test(migrations = "./migrations")]
async fn scanning_a_copy_before_the_original_keeps_the_original_path(pool: PgPool) {
    let (server, token, music_dir, db) = setup_auth_with_music(pool).await;
    std::fs::create_dir_all(format!("{music_dir}/nested")).unwrap();
    std::fs::write(format!("{music_dir}/nested/original.mp3"), b"copied-audio").unwrap();
    stabilize_tree(&music_dir);
    let auth = format!("Bearer {token}");
    server
        .post("/api/songs/scan")
        .add_header("Authorization", &auth)
        .await
        .assert_status_ok();
    std::fs::copy(format!("{music_dir}/nested/original.mp3"), format!("{music_dir}/copy.mp3")).unwrap();
    stabilize_tree(&music_dir);
    reset_scan_throttle(&db).await;
    let report = server
        .post("/api/songs/scan")
        .add_header("Authorization", &auth)
        .await
        .json::<serde_json::Value>();
    assert_eq!(report["renamed"], 0);
    assert_eq!(report["skipped_duplicates"], 1);
    let songs = server
        .get("/api/songs")
        .add_header("Authorization", &auth)
        .await
        .json::<Vec<serde_json::Value>>();
    assert_eq!(songs.len(), 1);
    assert_eq!(songs[0]["file_path"], "nested/original.mp3");
}

fn cover_bytes() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(COVER_BASE64).unwrap()
}

fn mpeg_silent_frame() -> Vec<u8> {
    let mut frame = vec![0xFF, 0xFB, 0x90, 0x64];
    frame.resize(417, 0);
    frame
}

fn write_mp3_with_cover(path: &str) {
    let mut tag = id3::Tag::new();
    tag.set_title("Cover Song");
    tag.add_frame(id3::frame::Picture {
        mime_type: "image/png".to_string(),
        picture_type: id3::frame::PictureType::CoverFront,
        description: String::new(),
        data: cover_bytes(),
    });
    std::fs::write(path, b"").unwrap();
    tag.write_to_path(path, id3::Version::Id3v24).unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(&mpeg_silent_frame())
        .unwrap();
}

async fn insert_song(pool: &PgPool, id: Uuid, file_path: &str, has_cover: bool) {
    insert_song_record(
        pool,
        &InsertSongParams {
            id,
            title: "Cover Song".into(),
            artist: "Artist".into(),
            album: String::new(),
            has_cover,
            file_path: file_path.into(),
            file_size: 1024,
            mime_type: "audio/mpeg".into(),
            duration: 1,
            uploaded_by: None,
            origin: "api".into(),
            audio_hash: Some("coverhash".into()),
            cue_in: 0.0,
            cue_out: 0.0,
            cross_start_next: 0.0,
            loudness: None,
            loudness_range: None,
            true_peak: None,
            true_peak_db: None,
            amplify: None,
            sustained_ending: false,
            longtail: false,
            analyzed_at: None,
        },
    )
    .await
    .expect("insert song");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_serve_cover_reads_embedded_art(pool: PgPool) {
    let (server, token, music_dir, db) = setup_auth_with_music(pool).await;
    let song_id = Uuid::new_v4();
    write_mp3_with_cover(&format!("{music_dir}/cover.mp3"));
    insert_song(&db, song_id, "cover.mp3", true).await;

    let resp = server.get(&format!("/api/songs/{song_id}/cover?token={token}")).await;
    assert_eq!(resp.status_code(), 200);
    assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");
    assert_eq!(resp.headers().get("etag").unwrap(), "\"coverhash\"");
    assert_eq!(resp.as_bytes().to_vec(), cover_bytes());

    let public = server.get(&format!("/api/songs/{song_id}/cover")).await;
    assert_eq!(public.status_code(), 200, "cover art is public for now-playing");

    let cached = server
        .get(&format!("/api/songs/{song_id}/cover"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .add_header("If-None-Match", "\"coverhash\"")
        .await;
    assert_eq!(cached.status_code(), 304);
    assert!(cached.as_bytes().is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_serve_cover_404_when_flag_absent(pool: PgPool) {
    let (server, token, music_dir, db) = setup_auth_with_music(pool).await;
    let song_id = Uuid::new_v4();
    write_mp3_with_cover(&format!("{music_dir}/noflag.mp3"));
    insert_song(&db, song_id, "noflag.mp3", false).await;

    let resp = server.get(&format!("/api/songs/{song_id}/cover?token={token}")).await;
    assert_eq!(resp.status_code(), 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_serve_cover_404_when_file_has_no_art(pool: PgPool) {
    let (server, token, music_dir, db) = setup_auth_with_music(pool).await;
    let song_id = Uuid::new_v4();
    std::fs::write(format!("{music_dir}/plain.mp3"), mpeg_silent_frame()).unwrap();
    insert_song(&db, song_id, "plain.mp3", true).await;

    let resp = server.get(&format!("/api/songs/{song_id}/cover?token={token}")).await;
    assert_eq!(resp.status_code(), 404);
}

/// Sends a cover under a name and a type that say nothing about its content.
async fn put_cover(server: &TestServer, token: &str, song_id: &str, bytes: Vec<u8>) -> (u16, serde_json::Value) {
    let part = Part::bytes(bytes).file_name("cover.txt").mime_type("text/plain");
    let resp = server
        .put(&format!("/api/songs/{song_id}/cover"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .multipart(MultipartForm::new().add_part("file", part))
        .await;
    (resp.status_code().as_u16(), resp.json::<serde_json::Value>())
}

#[sqlx::test(migrations = "./migrations")]
async fn a_replaced_cover_is_shown_at_once(pool: PgPool) {
    let (server, token, music_dir, _db) = setup_auth_with_music(pool).await;
    let auth = format!("Bearer {token}");
    let (status, uploaded) = upload_named(&server, &token, "tone.wav", api_common::wav(0.0, 2.0, 0.0), false).await;
    assert_eq!(status, 201, "{uploaded}");
    let song_id = uploaded["song"]["id"].as_str().unwrap();
    assert_eq!(uploaded["song"]["has_cover"], false);
    let cover_url = format!("/api/songs/{song_id}/cover");

    let mut known_etag = None;
    for (cover, mime) in [(cover_bytes(), "image/png"), (b"\xFF\xD8\xFF\xE0 another".to_vec(), "image/jpeg")] {
        let (status, song) = put_cover(&server, &token, song_id, cover.clone()).await;
        assert_eq!((status, &song["has_cover"]), (200, &json!(true)), "{song}");
        let mut request = server.get(&cover_url);
        if let Some(etag) = known_etag {
            request = request.add_header("If-None-Match", etag);
        }
        let shown = request.await;
        assert_eq!(shown.status_code(), 200, "the browser must not keep the old cover");
        assert_eq!(shown.headers().get("content-type").unwrap(), mime);
        assert_eq!(shown.headers().get("cache-control").unwrap(), "private, no-cache");
        assert_eq!(shown.as_bytes().to_vec(), cover);
        known_etag = Some(shown.headers().get("etag").unwrap().clone());
    }

    let before = std::fs::read(format!("{music_dir}/tone.wav")).unwrap();
    let mut too_large = cover_bytes();
    too_large.resize(10 * 1024 * 1024 + 1, 0);
    for (bytes, code) in [(b"GIF89a".to_vec(), "COVER_INVALID"), (too_large, "COVER_TOO_LARGE")] {
        let (status, error) = put_cover(&server, &token, song_id, bytes).await;
        assert_eq!((status, &error["code"]), (400, &json!(code)));
    }
    assert!(std::fs::read(format!("{music_dir}/tone.wav")).unwrap() == before);

    let removed = server.delete(&cover_url).add_header("Authorization", &auth).await;
    assert_eq!(removed.status_code(), 200, "{}", removed.text());
    assert_eq!(removed.json::<serde_json::Value>()["has_cover"], false);
    assert_eq!(server.get(&cover_url).await.status_code(), 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn edited_titles_reach_the_file_only_when_asked(pool: PgPool) {
    use lofty::file::TaggedFileExt;
    use lofty::tag::Accessor;

    let (server, token, music_dir, _db) = setup_auth_with_music(pool).await;
    let auth = format!("Bearer {token}");
    let (_, uploaded) = upload_named(&server, &token, "tone.wav", api_common::wav(0.0, 2.0, 0.0), false).await;
    let song_url = format!("/api/songs/{}", uploaded["song"]["id"].as_str().unwrap());
    let path = format!("{music_dir}/tone.wav");
    let original = std::fs::read(&path).unwrap();

    let edited = server
        .put(&song_url)
        .add_header("Authorization", &auth)
        .json(&json!({"title": "Tytuł", "artist": "Artist", "album": "Album"}))
        .await;
    assert_eq!(edited.status_code(), 200, "{}", edited.text());
    assert!(std::fs::read(&path).unwrap() == original);

    let written = server.post(&format!("{song_url}/tags")).add_header("Authorization", &auth).await;
    assert_eq!(written.status_code(), 200, "{}", written.text());
    assert_eq!(written.json::<serde_json::Value>()["title"], "Tytuł");
    let file = lofty::read_from_path(&path).unwrap();
    let tag = file.primary_tag().unwrap();
    assert_eq!(tag.title().as_deref(), Some("Tytuł"));
    assert_eq!(tag.artist().as_deref(), Some("Artist"));
    assert_eq!(tag.album().as_deref(), Some("Album"));
}

/// Uploads a song of its own and returns it.
async fn add_song(server: &TestServer, token: &str, title: &str, artist: &str, album: &str) -> serde_json::Value {
    let file = Part::bytes(title.as_bytes().to_vec())
        .file_name(format!("{title}.mp3"))
        .mime_type("audio/mpeg");
    let form = MultipartForm::new()
        .add_text("title", title.to_string())
        .add_text("artist", artist.to_string())
        .add_text("album", album.to_string())
        .add_part("file", file);
    let added = server
        .post("/api/songs")
        .add_header("Authorization", &format!("Bearer {token}"))
        .multipart(form)
        .await;
    assert_eq!(added.status_code(), 201, "{}", added.text());
    added.json::<serde_json::Value>()["song"].clone()
}

async fn get_json(server: &TestServer, token: &str, path: &str) -> serde_json::Value {
    let answer = server.get(path).add_header("Authorization", &format!("Bearer {token}")).await;
    assert_eq!(answer.status_code(), 200, "{path}: {}", answer.text());
    answer.json()
}

#[sqlx::test(migrations = "./migrations")]
async fn artists_of_a_song_are_split_and_edited_by_hand(pool: PgPool) {
    let (server, token, _music_dir, _db) = setup_auth_with_music(pool).await;
    let auth = format!("Bearer {token}");
    let song = add_song(&server, &token, "Turn Me On", "Oliver Heldens / Hi-Lo", "").await;
    assert_eq!(song["artist"], "Oliver Heldens / Hi-Lo");
    assert_eq!(
        (&song["artists"], &song["artists_source"]),
        (&json!(["Oliver Heldens", "Hi-Lo"]), &json!("text"))
    );
    let url = format!("/api/songs/{}", song["id"].as_str().unwrap());

    for (change, artists, source) in [
        (
            json!({"artists": [" Hi-Lo ", "", "Oliver Heldens", "HI-LO"]}),
            json!(["Hi-Lo", "Oliver Heldens"]),
            "manual",
        ),
        (json!({"title": "Other"}), json!(["Hi-Lo", "Oliver Heldens"]), "manual"),
        (
            json!({"artist": "Oliver Heldens / Hi-Lo"}),
            json!(["Hi-Lo", "Oliver Heldens"]),
            "manual",
        ),
        (json!({"artists": null}), json!(["Hi-Lo", "Oliver Heldens"]), "manual"),
        (
            json!({"artist": "\t Oliver Heldens / Hi-Lo\u{a0} "}),
            json!(["Hi-Lo", "Oliver Heldens"]),
            "manual",
        ),
        // Back to automatic
        (json!({"artists": []}), json!(["Oliver Heldens", "Hi-Lo"]), "text"),
        (json!({"artist": "Moby feat. Sia"}), json!(["Moby", "Sia"]), "text"),
        (json!({"artist": "A & B", "artists": ["A & B"]}), json!(["A & B"]), "manual"),
        // Another credit makes the list by hand worthless.
        (json!({"artist": "C & D"}), json!(["C", "D"]), "text"),
        (json!({"artist": ""}), json!([]), "text"),
    ] {
        let edited = server.put(&url).add_header("Authorization", &auth).json(&change).await;
        assert_eq!(edited.status_code(), 200, "{change}: {}", edited.text());
        let edited: serde_json::Value = edited.json();
        assert_eq!(
            (&edited["artists"], &edited["artists_source"]),
            (&artists, &json!(source)),
            "{change}"
        );
        let details = get_json(&server, &token, &format!("{url}/details")).await;
        assert_eq!(details["artists"], artists, "{change}");
    }

    let many: Vec<String> = (0..101).map(|number| format!("Artist {number}")).collect();
    for wrong in [json!({"artists": ["x".repeat(256)]}), json!({"artists": many})] {
        let refused = server.put(&url).add_header("Authorization", &auth).json(&wrong).await;
        assert_eq!(refused.status_code(), 400);
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn songs_are_found_by_everybody_who_takes_part(pool: PgPool) {
    let (server, token, _music_dir, db) = setup_auth_with_music(pool).await;
    add_song(&server, &token, "One", "Oliver Heldens / Hi-Lo", "First").await;
    add_song(&server, &token, "Two", "HI-LO", "Second").await;
    add_song(&server, &token, "Three", "Moby feat. Hi-Lo", "Second").await;
    add_song(&server, &token, "Four", "Moby", "Second").await;
    // The names of the files have no artist either.
    add_song(&server, &token, "Five", "", "").await;
    // Not split yet: the credit is one artist until then.
    sqlx::query("INSERT INTO songs (title, artist, file_path) VALUES ('Six', 'Sia & Zedd', 'six.mp3')")
        .execute(&db)
        .await
        .unwrap();

    let page = get_json(&server, &token, "/api/songs/artists").await;
    let entry = |name: &str, albums: i64, songs: i64| json!({"name": name, "album_count": albums, "song_count": songs});
    let expected = json!([
        entry("", 1, 1),
        entry("Hi-Lo", 2, 3),
        entry("Moby", 1, 2),
        entry("Oliver Heldens", 1, 1),
        entry("Sia & Zedd", 1, 1),
    ]);
    assert_eq!((&page["artists"], &page["total"]), (&expected, &json!(5)));
    let page = get_json(&server, &token, "/api/songs/artists?q=o&per_page=1&page=2").await;
    assert_eq!((&page["artists"][0]["name"], &page["total"]), (&json!("Moby"), &json!(3)));

    for (artist, songs) in [
        ("hi-lo", 3),
        ("Moby", 2),
        ("moby%20feat.%20hi-lo", 1),
        ("Oliver%20Heldens%20%2F%20Hi-Lo", 1),
        ("Sia%20%26%20Zedd", 1),
        ("Sia", 0),
        ("Hi", 0),
        ("", 1),
    ] {
        let page = get_json(&server, &token, &format!("/api/songs/search?artist={artist}")).await;
        assert_eq!(page["total"], songs, "{artist}");
        assert_eq!(page["songs"].as_array().unwrap().len(), songs, "{artist}");
    }
    let page = get_json(&server, &token, "/api/songs/search?artist=Hi-Lo&album=second").await;
    assert_eq!(page["total"], 2);

    let count = async |body: serde_json::Value| {
        let counted = server
            .post("/api/songs/count")
            .add_header("Authorization", &format!("Bearer {token}"))
            .json(&body)
            .await;
        assert_eq!(counted.status_code(), 200, "{}", counted.text());
        counted.json::<serde_json::Value>()["count"].clone()
    };
    assert_eq!(count(json!({"artist_names": ["Hi-Lo", "Moby"]})).await, 4, "each song once");
    assert_eq!(count(json!({"artist_names": ["Moby feat. Hi-Lo", ""]})).await, 2);
    let album = json!([{"artist": "hi-lo", "album": "Second"}]);
    assert_eq!(count(json!({"album_selectors": album})).await, 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn administrators_say_which_names_are_never_split(pool: PgPool) {
    let (server, token, _music_dir, _db) = setup_auth_with_music(pool).await;
    let auth = format!("Bearer {token}");
    let song = add_song(&server, &token, "Song", "Kasia & Basia feat. Sia", "").await;
    assert_eq!(song["artists"], json!(["Kasia", "Basia", "Sia"]));
    let split = "/api/songs/artists/split?credit=Moby%20%2F%20Kasia%20%26%20Basia";
    assert_eq!(
        get_json(&server, &token, split).await,
        json!({"artists": ["Moby", "Kasia", "Basia"]})
    );
    assert_eq!(get_json(&server, &token, "/api/admin/artist-names").await, json!({"names": []}));

    let save = async |names: serde_json::Value| {
        server
            .put("/api/admin/artist-names")
            .add_header("Authorization", &auth)
            .json(&json!({ "names": names }))
            .await
    };
    let saved = save(json!([" Kasia & Basia ", "kasia & basia", "Żar, The"])).await;
    assert_eq!(saved.status_code(), 200, "{}", saved.text());
    let names = json!(["Kasia & Basia", "Żar, The"]);
    assert_eq!(saved.json::<serde_json::Value>(), json!({"names": names, "changed_songs": 1}));
    assert_eq!(
        get_json(&server, &token, "/api/admin/artist-names").await,
        json!({ "names": names })
    );
    let url = format!("/api/songs/{}", song["id"].as_str().unwrap());
    assert_eq!(get_json(&server, &token, &url).await["artists"], json!(["Kasia & Basia", "Sia"]));
    assert_eq!(
        get_json(&server, &token, split).await,
        json!({"artists": ["Moby", "Kasia & Basia"]})
    );

    let refused = save(json!(["x".repeat(256)])).await;
    assert_eq!(refused.status_code(), 400);
    assert_eq!(refused.json::<serde_json::Value>()["code"], "ARTIST_NAMES_INVALID");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_list_that_was_given_up_does_not_come_back_from_the_file(pool: PgPool) {
    let (server, token, _music_dir, db) = setup_auth_with_music(pool).await;
    let auth = format!("Bearer {token}");
    let (_, uploaded) = upload_named(&server, &token, "tone.wav", api_common::wav(0.0, 2.0, 0.0), false).await;
    let url = format!("/api/songs/{}", uploaded["song"]["id"].as_str().unwrap());
    let edit = async |change: serde_json::Value| {
        let edited = server.put(&url).add_header("Authorization", &auth).json(&change).await;
        assert_eq!(edited.status_code(), 200, "{}", edited.text());
        edited.json::<serde_json::Value>()
    };
    edit(json!({"artist": "Kora & Kayah", "artists": ["Kayah", "Kora"]})).await;
    let written = server.post(&format!("{url}/tags")).add_header("Authorization", &auth).await;
    assert_eq!(written.status_code(), 200, "{}", written.text());

    let list = |song: &serde_json::Value| (song["artists"].clone(), song["artists_source"].clone());
    let split = (json!(["Kora", "Kayah"]), json!("text"));
    assert_eq!(list(&edit(json!({"artists": []})).await), split, "it was made by hand");

    // The file still has the list, and is asked for songs nobody has split.
    sqlx::query("UPDATE songs SET artists = '{}', artists_source = 'pending'")
        .execute(&db)
        .await
        .unwrap();
    let tagged = edit(json!({"title": "Other"})).await;
    assert_eq!(list(&tagged), (json!(["Kayah", "Kora"]), json!("tags")));
    assert_eq!(list(&edit(json!({"artists": []})).await), split, "it came from the file");
}
