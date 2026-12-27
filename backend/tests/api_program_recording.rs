mod api_common;

use std::path::PathBuf;

use axum_test::{TestResponse, TestServer};
use chrono::{Local, NaiveDate, TimeZone};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

struct Api {
    server: TestServer,
    db: PgPool,
    recordings: PathBuf,
    admin: String,
    station: String,
}

impl Api {
    async fn new(db: PgPool) -> Self {
        let config = api_common::test_config();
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
            recordings,
            station: String::new(),
        };
        api.station = api.create_station("My Radio").await;
        api
    }

    async fn create_station(&self, name: &str) -> String {
        let created = self
            .request("POST", "/api/stations", &self.admin, Some(json!({"name": name})))
            .await;
        created.json::<Value>()["id"].as_str().unwrap().to_owned()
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

    /// A request of the administrator to a route of the station.
    async fn station(&self, method: &str, route: &str, body: Option<Value>) -> TestResponse {
        self.request(method, &format!("/api/stations/{}/{route}", self.station), &self.admin, body)
            .await
    }

    /// An account with one permission on the station.
    async fn user_with(&self, username: &str, permission: &str) -> String {
        let user: Uuid = sqlx::query_scalar(
            "INSERT INTO users (username, password_hash, role) SELECT $1, password_hash, 'user' FROM users WHERE username = 'admin' RETURNING id",
        )
        .bind(username)
        .fetch_one(&self.db)
        .await
        .unwrap();
        let role: Uuid = sqlx::query_scalar("INSERT INTO roles (name) VALUES ($1) RETURNING id")
            .bind(username)
            .fetch_one(&self.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO role_stations (role_id, station_id, permissions) VALUES ($1, $2::uuid, ARRAY[$3])")
            .bind(role)
            .bind(&self.station)
            .bind(permission)
            .execute(&self.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO user_roles (user_id, role_id) VALUES ($1, $2)")
            .bind(user)
            .bind(role)
            .execute(&self.db)
            .await
            .unwrap();
        login(&self.server, username).await
    }

    /// A file that began on a day at this hour and took one, unless it is
    /// still being written.
    async fn recorded(&self, day: NaiveDate, hour: u32, data: &[u8], running: bool) -> Uuid {
        let relative = format!("{}/program/{day}_{hour:02}-00-00.mp3", self.station);
        let path = self.recordings.join(&relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, data).unwrap();
        let started_at = Local.from_local_datetime(&day.and_hms_opt(hour, 0, 0).unwrap()).earliest().unwrap();
        sqlx::query_scalar(
            "INSERT INTO station_program_recordings (station_id, path, format, started_at, ended_at, bytes) \
             VALUES ($1::uuid, $2, 'mp3', $3, CASE WHEN $4 THEN NULL ELSE $3 + INTERVAL '1 hour' END, $5) RETURNING id",
        )
        .bind(&self.station)
        .bind(&relative)
        .bind(started_at.to_utc())
        .bind(running)
        .bind(data.len() as i64)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }

    fn files(&self) -> usize {
        let folder = self.recordings.join(&self.station).join("program");
        std::fs::read_dir(folder).map_or(0, |entries| entries.count())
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

fn defaults() -> Value {
    json!({"enabled": false, "format": "mp3", "bitrate_kbps": 128, "segment_minutes": 60, "keep_days": 7, "max_gb": 10})
}

fn with(mut settings: Value, changes: Value) -> Value {
    for (name, value) in changes.as_object().unwrap() {
        settings[name] = value.clone();
    }
    settings
}

#[sqlx::test(migrations = "./migrations")]
async fn it_is_off_until_someone_turns_it_on(db: PgPool) {
    let api = Api::new(db).await;
    let off = with(defaults(), json!({"state": "off", "error": null, "used_bytes": 0}));
    assert_eq!(api.station("GET", "program-recording", None).await.json::<Value>(), off);

    // Twice: created, then replaced.
    for minutes in [15, 180] {
        let changes = json!({"enabled": true, "format": "flac", "segment_minutes": minutes, "keep_days": 0, "max_gb": 0});
        let changed = with(defaults(), changes);
        let saved = api.station("PUT", "program-recording", Some(changed.clone())).await;
        assert_eq!(saved.status_code(), 200, "{}", saved.text());
        // The station is not started.
        let expected = with(changed, json!({"state": "stopped", "error": null, "used_bytes": 0}));
        assert_eq!(saved.json::<Value>(), expected);
        assert_eq!(api.station("GET", "program-recording", None).await.json::<Value>(), expected);
    }
    assert!(!api.recordings.exists());

    for (field, value, code) in [
        ("segment_minutes", 45, "PROGRAM_RECORDING_INVALID"),
        ("keep_days", -1, "PROGRAM_RECORDING_INVALID"),
        ("max_gb", -1, "PROGRAM_RECORDING_INVALID"),
        ("bitrate_kbps", 0, "PROGRAM_RECORDING_INVALID"),
        ("bitrate_kbps", 100, "AUDIO_FORMAT_UNSUPPORTED"),
    ] {
        let wrong = with(defaults(), json!({ field: value }));
        assert_refused(&api.station("PUT", "program-recording", Some(wrong)).await, 400, code);
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn every_route_needs_the_permission_for_recordings(db: PgPool) {
    let api = Api::new(db).await;
    let day = NaiveDate::from_ymd_opt(2026, 1, 15).unwrap();
    let id = api.recorded(day, 10, b"audio", false).await;
    let recordings = api.user_with("recordings", "station.recordings").await;
    let settings = api.user_with("settings", "station.settings").await;
    let viewer = api.user_with("viewer", "station.view").await;
    let token = async |scope: &str| {
        let body = json!({"name": scope, "scopes": [scope]});
        let created = api.request("POST", "/api/api-keys", &api.admin, Some(body)).await;
        created.json::<Value>()["key"].as_str().unwrap().to_owned()
    };
    let (reader, writer, other) = (
        token("recordings:read").await,
        token("recordings:write").await,
        token("stations:write").await,
    );

    // The limits must not delete the file.
    let body = with(defaults(), json!({"keep_days": 0}));
    let file = format!("program-recordings/{id}/file");
    let delete = format!("program-recordings/{id}");
    for (method, route, body, read_only) in [
        ("GET", "program-recording", None, true),
        ("PUT", "program-recording", Some(body), false),
        ("GET", "program-recordings", None, true),
        ("GET", file.as_str(), None, true),
        // Last, because it can be done only once.
        ("DELETE", delete.as_str(), None, false),
    ] {
        let path = format!("/api/stations/{}/{route}", api.station);
        for denied in [&settings, &viewer] {
            let answer = api.request(method, &path, denied, body.clone()).await;
            assert_refused(&answer, 403, "PERMISSION_DENIED");
        }
        assert_refused(&api.request(method, &path, &other, body.clone()).await, 403, "TOKEN_SCOPE_MISSING");
        assert_eq!(api.server.method(method.parse().unwrap(), &path).await.status_code(), 401);
        let answer = api.request(method, &path, &reader, body.clone()).await;
        if read_only {
            assert_eq!(answer.status_code(), 200, "{method} {route}: {}", answer.text());
            assert_eq!(api.request(method, &path, &writer, body.clone()).await.status_code(), 200);
        } else {
            assert_refused(&answer, 403, "TOKEN_SCOPE_MISSING");
        }
        let answer = api.request(method, &path, &recordings, body).await;
        let expected = if method == "DELETE" { 204 } else { 200 };
        assert_eq!(answer.status_code(), expected, "{method} {route}: {}", answer.text());
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn recordings_are_listed_by_page_and_by_day(db: PgPool) {
    let api = Api::new(db).await;
    let day = |day| NaiveDate::from_ymd_opt(2026, 1, day).unwrap();
    let evening = api.recorded(day(14), 23, b"1", false).await;
    let midnight = api.recorded(day(15), 0, b"22", false).await;
    let late = api.recorded(day(15), 23, b"333", false).await;
    let running = api.recorded(day(16), 0, b"4444", true).await;
    let list = async |query: &str| -> Value {
        let page = api.station("GET", &format!("program-recordings{query}"), None).await;
        assert_eq!(page.status_code(), 200, "{}", page.text());
        page.json()
    };
    let ids = |page: &Value| -> Vec<Uuid> {
        let recordings = page["recordings"].as_array().unwrap();
        recordings
            .iter()
            .map(|file| file["id"].as_str().unwrap().parse().unwrap())
            .collect()
    };

    let all = list("").await;
    assert_eq!(ids(&all), [running, late, midnight, evening]);
    assert_eq!((&all["total"], &all["page"], &all["per_page"]), (&json!(4), &json!(1), &json!(50)));
    let first = &all["recordings"][0];
    assert_eq!((&first["ended_at"], &first["bytes"]), (&Value::Null, &json!(4)));
    assert!(first.get("path").is_none());
    let page = list("?page=2&per_page=3").await;
    assert_eq!((ids(&page), &page["total"]), (vec![evening], &json!(4)));

    let one_day = list("?day=2026-01-15").await;
    assert_eq!((ids(&one_day), &one_day["total"]), (vec![late, midnight], &json!(2)));
    assert_eq!(list("?day=2026-01-20").await["total"], 0);
    assert_eq!(api.station("GET", "program-recordings?day=today", None).await.status_code(), 400);

    let settings = api.station("GET", "program-recording", None).await.json::<Value>();
    assert_eq!(settings["used_bytes"], 10);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_file_is_played_in_parts_downloaded_and_deleted(db: PgPool) {
    let api = Api::new(db).await;
    let day = NaiveDate::from_ymd_opt(2026, 1, 15).unwrap();
    let id = api.recorded(day, 10, b"0123456789", false).await;
    let route = format!("program-recordings/{id}/file");
    let path = format!("/api/stations/{}/{route}", api.station);

    let whole = api.station("GET", &route, None).await;
    assert_eq!(whole.as_bytes().as_ref(), b"0123456789");
    assert_eq!(whole.header("content-type"), "audio/mpeg");
    // As an <audio> element does: no header, but a token and a range.
    let part = api
        .server
        .get(&path)
        .add_query_param("token", &api.admin)
        .add_header("Range", "bytes=3-5")
        .await;
    assert_eq!((part.status_code().as_u16(), part.as_bytes().as_ref()), (206, b"345".as_slice()));
    assert_eq!(part.header("content-range"), "bytes 3-5/10");
    let download = api.station("GET", &format!("{route}?download=1"), None).await;
    assert_eq!(
        download.header("content-disposition"),
        "attachment; filename*=UTF-8''2026-01-15_10-00-00.mp3"
    );

    let recording = format!("program-recordings/{id}");
    assert_eq!(api.station("DELETE", &recording, None).await.status_code(), 204);
    assert_eq!(api.files(), 0);
    assert_refused(&api.station("GET", &route, None).await, 404, "RECORDING_NOT_FOUND");
    assert_refused(&api.station("DELETE", &recording, None).await, 404, "RECORDING_NOT_FOUND");
    assert_eq!(api.station("GET", "program-recordings", None).await.json::<Value>()["total"], 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn the_running_file_can_be_neither_fetched_nor_deleted(db: PgPool) {
    let api = Api::new(db).await;
    let day = NaiveDate::from_ymd_opt(2026, 1, 15).unwrap();
    let id = api.recorded(day, 10, b"audio", true).await;
    let file = api.station("GET", &format!("program-recordings/{id}/file"), None).await;
    assert_refused(&file, 409, "RECORDING_IN_PROGRESS");
    let deleted = api.station("DELETE", &format!("program-recordings/{id}"), None).await;
    assert_refused(&deleted, 409, "RECORDING_IN_PROGRESS");
    assert_eq!(api.files(), 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn new_limits_apply_when_they_are_saved(db: PgPool) {
    let api = Api::new(db).await;
    let today = Local::now().date_naive();
    api.recorded(today - chrono::Days::new(30), 10, b"old", false).await;
    let kept = api.recorded(today - chrono::Days::new(2), 10, b"new", false).await;
    let keep = |days: i32| with(defaults(), json!({"keep_days": days}));
    api.station("PUT", "program-recording", Some(keep(0))).await;
    assert_eq!(api.files(), 2);
    let saved = api.station("PUT", "program-recording", Some(keep(7))).await;
    assert_eq!(saved.json::<Value>()["used_bytes"], 3);
    assert_eq!(api.files(), 1);
    let file = api.station("GET", &format!("program-recordings/{kept}/file"), None).await;
    assert_eq!(file.as_bytes().as_ref(), b"new");
}

#[sqlx::test(migrations = "./migrations")]
async fn stations_do_not_share_recordings(db: PgPool) {
    let api = Api::new(db).await;
    let day = NaiveDate::from_ymd_opt(2026, 1, 15).unwrap();
    let id = api.recorded(day, 10, b"audio", false).await;
    let other = api.create_station("Other").await;
    for (method, route) in [
        ("GET", format!("program-recordings/{id}/file")),
        ("DELETE", format!("program-recordings/{id}")),
    ] {
        let path = format!("/api/stations/{other}/{route}");
        assert_refused(&api.request(method, &path, &api.admin, None).await, 404, "RECORDING_NOT_FOUND");
    }
    let path = format!("/api/stations/{other}/program-recordings");
    assert_eq!(api.request("GET", &path, &api.admin, None).await.json::<Value>()["total"], 0);
    for route in ["program-recording", "program-recordings"] {
        let path = format!("/api/stations/{}/{route}", Uuid::new_v4());
        assert_refused(&api.request("GET", &path, &api.admin, None).await, 404, "NOT_FOUND");
    }

    let path = format!("/api/stations/{other}");
    assert_eq!(api.request("DELETE", &path, &api.admin, None).await.status_code(), 204);
    assert_eq!(api.files(), 1);
    let path = format!("/api/stations/{}", api.station);
    assert_eq!(api.request("DELETE", &path, &api.admin, None).await.status_code(), 204);
    assert!(!api.recordings.join(&api.station).exists());
}
