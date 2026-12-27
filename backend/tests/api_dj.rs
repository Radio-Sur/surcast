mod api_common;

use std::path::PathBuf;
use std::time::Duration;

use axum_test::{TestResponse, TestServer};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const PASSWORD: &str = "dj-password";

struct Api {
    server: TestServer,
    db: PgPool,
    recordings: PathBuf,
    admin: String,
    station: String,
}

impl Api {
    /// With the station `my-radio`.
    async fn new(db: PgPool) -> Self {
        let mut config = api_common::test_config();
        config.live_port = 8005;
        let recordings = PathBuf::from(&config.recordings_dir);
        let server = TestServer::new(api_common::create_test_app_with_config(db.clone(), config));
        let admin = json!({"username": "admin", "password": "admin123"});
        server.post("/api/setup/init").json(&admin).await;
        let session = server.post("/api/auth/login").json(&admin).await.json::<Value>();
        let mut api = Self {
            server,
            db,
            recordings,
            admin: session["access_token"].as_str().unwrap().to_owned(),
            station: String::new(),
        };
        api.station = api.create_station("My Radio").await;
        api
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

    async fn create_station(&self, name: &str) -> String {
        let created = self
            .request("POST", "/api/stations", &self.admin, Some(json!({"name": name})))
            .await;
        created.json::<Value>()["id"].as_str().unwrap().to_owned()
    }

    async fn create_dj(&self, station: &str, username: &str) -> String {
        let body = json!({"username": username, "password": PASSWORD});
        let path = format!("/api/stations/{station}/streamers");
        let created = self.request("POST", &path, &self.admin, Some(body)).await;
        assert_eq!(created.status_code(), 201, "{}", created.text());
        created.json::<Value>()["id"].as_str().unwrap().to_owned()
    }

    async fn change_dj(&self, id: &str, body: Value) {
        let path = format!("/api/stations/{}/streamers/{id}", self.station);
        let changed = self.request("PUT", &path, &self.admin, Some(body)).await;
        assert_eq!(changed.status_code(), 200, "{}", changed.text());
    }

    async fn login(&self, station: &str, username: &str, password: &str) -> TestResponse {
        let body = json!({"station": station, "username": username, "password": password});
        self.server.post("/api/dj/login").json(&body).await
    }

    async fn sign_in(&self, station: &str, username: &str) -> String {
        let answer = self.login(station, username, PASSWORD).await;
        assert_eq!(answer.status_code(), 200, "{}", answer.text());
        answer.json::<Value>()["token"].as_str().unwrap().to_owned()
    }

    async fn me(&self, token: &str) -> TestResponse {
        self.request("GET", "/api/dj/me", token, None).await
    }

    /// A finished show with a recording of `data`, `hours` ago.
    async fn recorded(&self, station: &str, dj: &str, name: &str, hours: i32, data: &[u8]) -> Uuid {
        let relative = format!("{station}/{name}");
        let path = self.recordings.join(&relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, data).unwrap();
        sqlx::query_scalar(
            "INSERT INTO live_broadcasts (station_id, streamer_id, streamer_name, started_at, ended_at, recording_path, recording_format) \
             VALUES ($1::uuid, $2::uuid, 'DJ', NOW() - make_interval(hours => $3), NOW(), $4, 'mp3') RETURNING id",
        )
        .bind(station)
        .bind(dj)
        .bind(hours)
        .bind(relative)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }
}

fn assert_refused(answer: &TestResponse, status: u16, code: &str) {
    assert_eq!(answer.status_code().as_u16(), status, "{}", answer.text());
    assert_eq!(answer.json::<Value>()["code"], code);
}

fn time(value: &Value) -> DateTime<Utc> {
    value.as_str().unwrap().parse().unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn djs_sign_in_with_the_slug_or_the_id_of_their_station(db: PgPool) {
    let api = Api::new(db).await;
    api.create_dj(&api.station, "nova").await;
    for station in ["my-radio", "My-Radio", "/my-radio", &api.station] {
        let token = api.sign_in(station, "nova").await;
        assert_eq!(api.me(&token).await.status_code(), 200, "{station}");
    }
    let session = api.login("my-radio", "nova", PASSWORD).await.json::<Value>();
    let lifetime = time(&session["expires_at"]) - Utc::now();
    assert!((11 * 60 + 58..=12 * 60).contains(&lifetime.num_minutes()), "{lifetime}");
}

/// Nothing tells a stranger which of the three was wrong.
#[sqlx::test(migrations = "./migrations")]
async fn every_wrong_sign_in_gets_the_same_answer(db: PgPool) {
    let api = Api::new(db).await;
    api.create_dj(&api.station, "nova").await;
    api.create_station("Other").await;
    let mut answers = Vec::new();
    for (station, username, password) in [
        ("my-radio", "nova", "wrong-password"),
        ("my-radio", "nobody", PASSWORD),
        ("other", "nova", PASSWORD),
        ("nowhere", "nova", PASSWORD),
        // An account of the panel.
        ("my-radio", "admin", "admin123"),
        // As software without a field for the name sends it.
        ("my-radio", "source", "nova:dj-password"),
    ] {
        let answer = api.login(station, username, password).await;
        assert_refused(&answer, 401, "DJ_CREDENTIALS_INVALID");
        answers.push(answer.text());
    }
    assert!(answers.iter().all(|answer| *answer == answers[0]), "{answers:?}");
}

#[sqlx::test(migrations = "./migrations")]
async fn guessing_passwords_is_limited_apart_from_the_panel(db: PgPool) {
    let api = Api::new(db).await;
    api.create_dj(&api.station, "admin").await;
    api.create_dj(&api.station, "nova").await;
    for _ in 0..9 {
        assert_refused(
            &api.login("my-radio", "admin", "wrong-password").await,
            401,
            "DJ_CREDENTIALS_INVALID",
        );
    }
    // Success does not give more guesses.
    api.sign_in("my-radio", "admin").await;
    assert_refused(
        &api.login("my-radio", "admin", "wrong-password").await,
        401,
        "DJ_CREDENTIALS_INVALID",
    );
    assert_refused(&api.login("my-radio", "admin", PASSWORD).await, 429, "LOGIN_THROTTLED");
    assert_refused(&api.login("nowhere", "ADMIN", PASSWORD).await, 429, "LOGIN_THROTTLED");

    api.sign_in("my-radio", "nova").await;
    let panel = json!({"username": "admin", "password": "admin123"});
    let panel = api.server.post("/api/auth/login").json(&panel).await;
    assert_eq!(
        panel.status_code(),
        200,
        "the account of the panel with the same name is not affected"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn a_dj_token_opens_nothing_of_the_panel(db: PgPool) {
    let api = Api::new(db).await;
    let dj = api.create_dj(&api.station, "nova").await;
    let token = api.sign_in("my-radio", "nova").await;
    for (method, path) in [
        ("GET", "/api/auth/me".to_owned()),
        ("GET", "/api/stations".to_owned()),
        ("GET", format!("/api/stations/{}", api.station)),
        ("GET", format!("/api/stations/{}/live/status", api.station)),
        ("GET", format!("/api/stations/{}/broadcasts", api.station)),
        ("PUT", format!("/api/stations/{}/streamers/{dj}", api.station)),
        ("POST", format!("/api/stations/{}/stream/play", api.station)),
        ("GET", "/api/v1/stations".to_owned()),
        ("GET", "/api/songs".to_owned()),
        ("GET", "/api/account/two-factor".to_owned()),
    ] {
        let body = (method != "GET").then(|| json!({}));
        assert_refused(&api.request(method, &path, &token, body).await, 401, "AUTH_EXPIRED");
    }
    let refresh = json!({"refresh_token": token});
    let refresh = api.server.post("/api/auth/refresh").json(&refresh).await;
    assert_refused(&refresh, 401, "AUTH_REFRESH_INVALID");
    // Nor is it part of the public API.
    assert_eq!(api.request("GET", "/api/v1/dj/me", &token, None).await.status_code(), 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn accounts_and_api_tokens_open_nothing_of_the_dj_page(db: PgPool) {
    let api = Api::new(db).await;
    let key = json!({"name": "Everything"});
    let key = api.request("POST", "/api/api-keys", &api.admin, Some(key)).await.json::<Value>();
    let key = key["key"].as_str().unwrap();
    let recording = format!("/api/dj/recordings/{}/file", Uuid::new_v4());
    for (method, path) in [
        ("GET", "/api/dj/me"),
        ("GET", "/api/dj/recordings"),
        ("GET", &recording),
        ("GET", "/api/dj/jingles"),
        ("POST", "/api/dj/jingles/play"),
        ("POST", "/api/dj/jingles/stop"),
        ("POST", "/api/dj/logout"),
    ] {
        let body = || (method == "POST").then(|| json!({"jingle_id": Uuid::new_v4()}));
        assert_refused(&api.request(method, path, &api.admin, body()).await, 401, "AUTH_EXPIRED");
        assert_refused(&api.request(method, path, key, body()).await, 403, "TOKEN_NOT_ALLOWED");
        let request = api.server.method(method.parse().unwrap(), path);
        assert_refused(&request.json(&body().unwrap_or_default()).await, 401, "AUTH_MISSING");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn a_session_ends_with_the_account_and_with_its_password(db: PgPool) {
    let api = Api::new(db).await;
    let dj = api.create_dj(&api.station, "nova").await;

    let token = api.sign_in("my-radio", "nova").await;
    api.change_dj(&dj, json!({"display_name": "Nova", "is_active": true})).await;
    assert_eq!(
        api.me(&token).await.json::<Value>()["name"],
        "Nova",
        "other changes keep the session"
    );

    api.change_dj(&dj, json!({"password": "another-password"})).await;
    assert_refused(&api.me(&token).await, 401, "AUTH_EXPIRED");
    api.change_dj(&dj, json!({"password": PASSWORD})).await;
    assert_refused(&api.me(&token).await, 401, "AUTH_EXPIRED");

    let token = api.sign_in("my-radio", "nova").await;
    api.change_dj(&dj, json!({"is_active": false})).await;
    assert_refused(&api.me(&token).await, 401, "AUTH_EXPIRED");
    assert_refused(&api.login("my-radio", "nova", PASSWORD).await, 403, "ACCOUNT_DISABLED");
    let wrong = api.login("my-radio", "nova", "wrong-password").await;
    assert_refused(&wrong, 401, "DJ_CREDENTIALS_INVALID");
    api.change_dj(&dj, json!({"is_active": true})).await;
    assert_refused(&api.me(&token).await, 401, "AUTH_EXPIRED");

    let token = api.sign_in("my-radio", "nova").await;
    assert_eq!(api.me(&token).await.status_code(), 200);
    let path = format!("/api/stations/{}/streamers/{dj}", api.station);
    assert_eq!(api.request("DELETE", &path, &api.admin, None).await.status_code(), 204);
    assert_refused(&api.me(&token).await, 401, "AUTH_EXPIRED");
}

#[sqlx::test(migrations = "./migrations")]
async fn signing_out_ends_one_session_and_a_new_password_all(db: PgPool) {
    let api = Api::new(db).await;
    let dj = api.create_dj(&api.station, "nova").await;
    let studio = api.sign_in("my-radio", "nova").await;
    let home = api.sign_in("my-radio", "nova").await;
    // The second time the session is gone already.
    for _ in 0..2 {
        let answer = api.request("POST", "/api/dj/logout", &studio, None).await;
        assert_eq!(answer.status_code(), 204, "{}", answer.text());
    }
    assert_refused(&api.me(&studio).await, 401, "AUTH_EXPIRED");
    assert_eq!(api.me(&home).await.status_code(), 200);

    let phone = api.sign_in("my-radio", "nova").await;
    assert_eq!(api.me(&phone).await.status_code(), 200);
    api.change_dj(&dj, json!({"password": "another-password"})).await;
    for token in [&home, &phone] {
        assert_refused(&api.me(token).await, 401, "AUTH_EXPIRED");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn expired_sessions_are_refused_and_removed_at_the_next_sign_in(db: PgPool) {
    let api = Api::new(db).await;
    api.create_dj(&api.station, "nova").await;
    let old = api.sign_in("my-radio", "nova").await;
    sqlx::query("UPDATE station_streamer_sessions SET expires_at = NOW() - INTERVAL '1 second'")
        .execute(&api.db)
        .await
        .unwrap();
    assert_refused(&api.me(&old).await, 401, "AUTH_EXPIRED");
    let new = api.sign_in("my-radio", "nova").await;
    assert_eq!(api.me(&new).await.status_code(), 200);
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM station_streamer_sessions")
        .fetch_one(&api.db)
        .await
        .unwrap();
    assert_eq!(left, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn the_page_tells_how_to_connect_and_when(db: PgPool) {
    let api = Api::new(db).await;
    let dj = api.create_dj(&api.station, "nova").await;
    let token = api.sign_in("my-radio", "nova").await;
    let me = api.me(&token).await.json::<Value>();
    assert_eq!(
        me["connection"],
        json!({"host": null, "port": 8005, "mount": "/my-radio", "username": "nova", "formats": ["mp3", "aac", "vorbis", "opus", "flac"]})
    );
    assert_eq!(me["station"], json!({"id": api.station, "name": "My Radio", "is_started": false}));
    assert_eq!((&me["id"], &me["name"]), (&json!(dj), &json!("nova")));
    assert_eq!((&me["live_enabled"], &me["jingles_enabled"]), (&json!(false), &json!(true)));
    assert_eq!(me["enforce_schedule"], false);
    for field in ["current_slot", "next_slot", "on_air"] {
        assert_eq!(me[field], Value::Null, "{field}");
    }
    assert!((Utc::now() - time(&me["now"])).num_seconds().abs() < 30);

    sqlx::query("UPDATE web_settings SET public_url = 'https://radio.example.com:8443'")
        .execute(&api.db)
        .await
        .unwrap();
    let whole_week: Vec<_> = (0..7)
        .map(|day| json!({"day_of_week": day, "start_time": "00:00", "end_time": "00:00"}))
        .collect();
    api.change_dj(&dj, json!({"enforce_schedule": true, "schedule": whole_week})).await;
    let me = api.me(&token).await.json::<Value>();
    assert_eq!(me["connection"]["host"], "radio.example.com");
    assert_eq!(me["enforce_schedule"], true);
    assert_eq!(me["current_slot"], json!({"ends_at": null}));
    assert_eq!(me["next_slot"], Value::Null);

    // One slot a week: either it is running or it comes within seven days.
    let monday = json!([{"day_of_week": 0, "start_time": "20:00", "end_time": "02:00"}]);
    api.change_dj(&dj, json!({"schedule": monday})).await;
    let me = api.me(&token).await.json::<Value>();
    let (now, next) = (time(&me["now"]), &me["next_slot"]);
    let (starts_at, ends_at) = (time(&next["starts_at"]), time(&next["ends_at"]));
    assert!(starts_at > now && starts_at - now <= chrono::TimeDelta::hours(7 * 24 + 1));
    assert!(
        (5..=7).contains(&(ends_at - starts_at).num_hours()),
        "six hours, unless the clocks change"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn djs_find_only_their_own_recordings(db: PgPool) {
    let api = Api::new(db).await;
    let other = api.create_station("Other").await;
    let nova = api.create_dj(&api.station, "nova").await;
    let echo = api.create_dj(&api.station, "echo").await;
    let namesake = api.create_dj(&other, "nova").await;
    let old = api.recorded(&api.station, &nova, "old.mp3", 48, b"0123456789").await;
    let new = api.recorded(&api.station, &nova, "new.mp3", 2, b"new").await;
    let running = api.recorded(&api.station, &nova, "now.mp3.part", 1, b"x").await;
    let of_another_dj = api.recorded(&api.station, &echo, "echo.mp3", 3, b"echo").await;
    let of_another_station = api.recorded(&other, &namesake, "nova.mp3", 3, b"namesake").await;
    // Not recorded.
    sqlx::query("INSERT INTO live_broadcasts (station_id, streamer_id, streamer_name) VALUES ($1::uuid, $2::uuid, 'DJ')")
        .bind(&api.station)
        .bind(&nova)
        .execute(&api.db)
        .await
        .unwrap();

    let token = api.sign_in("my-radio", "nova").await;
    let list = async |query: &str| {
        let page = api.request("GET", &format!("/api/dj/recordings{query}"), &token, None).await;
        let page = page.json::<Value>();
        let ids: Vec<String> = page["broadcasts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|broadcast| broadcast["id"].as_str().unwrap().to_owned())
            .collect();
        (page["total"].as_i64().unwrap(), ids)
    };
    assert_eq!(list("").await, (3, vec![running.to_string(), new.to_string(), old.to_string()]));
    assert_eq!(list("?page=2&per_page=2").await, (3, vec![old.to_string()]));

    let file = |id: Uuid| format!("/api/dj/recordings/{id}/file");
    let whole = api.request("GET", &file(old), &token, None).await;
    assert_eq!(whole.as_bytes().as_ref(), b"0123456789");
    assert_eq!(whole.header("content-type"), "audio/mpeg");
    // As an <audio> element does: no header, but a token and a range.
    let part = api
        .server
        .get(&file(old))
        .add_query_param("token", &token)
        .add_header("Range", "bytes=3-5")
        .await;
    assert_eq!(part.status_code(), 206);
    assert_eq!(part.as_bytes().as_ref(), b"345");
    assert_eq!(part.header("content-range"), "bytes 3-5/10");
    let download = api.request("GET", &format!("{}?download=1", file(new)), &token, None).await;
    assert_eq!(download.header("content-disposition"), "attachment; filename*=UTF-8''new.mp3");

    assert_refused(
        &api.request("GET", &file(running), &token, None).await,
        409,
        "RECORDING_IN_PROGRESS",
    );
    for id in [of_another_dj, of_another_station, Uuid::new_v4()] {
        assert_refused(&api.request("GET", &file(id), &token, None).await, 404, "NOT_FOUND");
    }
    assert_eq!(api.request("DELETE", &file(old), &token, None).await.status_code(), 405);
    // The address of the panel takes the token of an account only.
    let panel = format!("/api/stations/{}/broadcasts/{old}/recording", api.station);
    let panel = api.server.get(&panel).add_query_param("token", &token).await;
    assert_eq!(panel.status_code(), 401);
}

/// With a DJ on air they are tested in `live/portal.rs`.
#[sqlx::test(migrations = "./migrations")]
async fn jingles_need_a_show_and_the_consent_of_the_station(db: PgPool) {
    let api = Api::new(db).await;
    api.create_dj(&api.station, "nova").await;
    let token = api.sign_in("my-radio", "nova").await;
    let jingle = json!({"jingle_id": Uuid::new_v4()});
    let requests = [
        ("GET", "jingles", None),
        ("POST", "jingles/play", Some(jingle)),
        ("POST", "jingles/stop", None),
    ];
    for (method, path, body) in requests.clone() {
        let answer = api.request(method, &format!("/api/dj/{path}"), &token, body).await;
        assert_refused(&answer, 409, "DJ_NOT_ON_AIR");
    }

    let path = format!("/api/stations/{}/live/settings", api.station);
    let mut settings = api.request("GET", &path, &api.admin, None).await.json::<Value>();
    settings.as_object_mut().unwrap().remove("connection");
    settings["dj_jingles"] = json!(false);
    let saved = api.request("PUT", &path, &api.admin, Some(settings)).await;
    assert_eq!(saved.json::<Value>()["dj_jingles"], false);
    for (method, path, body) in requests {
        let answer = api.request(method, &format!("/api/dj/{path}"), &token, body).await;
        assert_refused(&answer, 403, "DJ_JINGLES_DISABLED");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn sign_ins_of_djs_are_in_the_activity_log(db: PgPool) {
    let api = Api::new(db).await;
    // The same name as an account of the panel, which it must not be taken for.
    api.create_dj(&api.station, "admin").await;
    api.login("my-radio", "admin", "wrong-password").await;
    api.sign_in(&api.station, "admin").await;
    // A password in the wrong field.
    api.login("my-radio", "secret-password", "nova").await;

    let entries = async || {
        let page = api.request("GET", "/api/admin/audit?q=/api/dj/login", &api.admin, None).await;
        page.json::<Value>()["entries"].as_array().unwrap().clone()
    };
    let mut found = Vec::new();
    for _ in 0..200 {
        found = entries().await;
        if found.len() == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let summary: Vec<Value> = found
        .iter()
        .map(|entry| {
            ["username", "user_id", "station_name", "status", "error_code"]
                .iter()
                .map(|name| entry[*name].clone())
                .collect()
        })
        .collect();
    assert_eq!(
        json!(summary),
        json!([
            ["", null, null, 401, "DJ_CREDENTIALS_INVALID"],
            ["admin", null, "My Radio", 200, null],
            ["admin", null, "My Radio", 401, "DJ_CREDENTIALS_INVALID"],
        ])
    );
    assert!(!json!(found).to_string().contains("secret-password"));
}
