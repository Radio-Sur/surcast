mod api_common;

use axum_test::{TestResponse, TestServer};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::path::PathBuf;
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
        let mut config = api_common::test_config();
        config.live_port = 8005;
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

    async fn create_dj(&self, body: Value) -> Value {
        let created = self.station("POST", "streamers", Some(body)).await;
        assert_eq!(created.status_code(), 201, "{}", created.text());
        created.json()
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

    /// A finished broadcast with a recording of `data`.
    async fn recorded(&self, name: &str, data: &[u8]) -> Uuid {
        let relative = format!("{}/{name}", self.station);
        let path = self.recordings.join(&relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, data).unwrap();
        self.broadcast(Some(&relative), data.len() as i64).await
    }

    async fn broadcast(&self, recording: Option<&str>, bytes: i64) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO live_broadcasts (station_id, streamer_name, ended_at, recording_path, recording_format, recording_bytes) \
             VALUES ($1::uuid, 'DJ', NOW(), $2, CASE WHEN $2 IS NOT NULL THEN 'mp3' END, $3) RETURNING id",
        )
        .bind(&self.station)
        .bind(recording)
        .bind(bytes)
        .fetch_one(&self.db)
        .await
        .unwrap()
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

#[sqlx::test(migrations = "./migrations")]
async fn settings_have_defaults_and_are_validated(db: PgPool) {
    let api = Api::new(db).await;
    let defaults = json!({
        "enabled": false, "buffer_ms": 1000, "transition_before": true, "transition_before_ms": 3000,
        "transition_after": true, "transition_after_ms": 3000, "record": false, "record_format": "mp3", "record_bitrate_kbps": 192,
        "dj_jingles": true,
    });
    let mut expected = defaults.clone();
    expected["connection"] = json!({"port": 8005, "mount": "/my-radio"});
    assert_eq!(api.station("GET", "live/settings", None).await.json::<Value>(), expected);

    let mut changed = defaults.clone();
    changed["enabled"] = json!(true);
    changed["transition_before"] = json!(false);
    changed["transition_after_ms"] = json!(500);
    changed["record_format"] = json!("opus");
    // Twice: created, then replaced.
    for buffer in [250, 30_000] {
        changed["buffer_ms"] = json!(buffer);
        let saved = api.station("PUT", "live/settings", Some(changed.clone())).await;
        assert_eq!(saved.status_code(), 200, "{}", saved.text());
        let mut expected = changed.clone();
        expected["connection"] = json!({"port": 8005, "mount": "/my-radio"});
        assert_eq!(saved.json::<Value>(), expected);
        assert_eq!(api.station("GET", "live/settings", None).await.json::<Value>(), expected);
    }

    for (field, value, code) in [
        ("buffer_ms", 100, "LIVE_SETTINGS_INVALID"),
        ("transition_before_ms", 0, "LIVE_SETTINGS_INVALID"),
        ("record_bitrate_kbps", 0, "LIVE_SETTINGS_INVALID"),
        ("record_bitrate_kbps", 100, "AUDIO_FORMAT_UNSUPPORTED"),
    ] {
        let mut wrong = defaults.clone();
        wrong[field] = json!(value);
        assert_refused(&api.station("PUT", "live/settings", Some(wrong)).await, 400, code);
    }
}

/// Clients written before the setting existed do not send it.
#[sqlx::test(migrations = "./migrations")]
async fn the_jingle_buttons_of_djs_stay_as_they_are_when_left_out(db: PgPool) {
    let api = Api::new(db).await;
    let old = json!({
        "enabled": true, "buffer_ms": 1000, "transition_before": true, "transition_before_ms": 3000,
        "transition_after": true, "transition_after_ms": 3000, "record": false, "record_format": "mp3", "record_bitrate_kbps": 192,
    });
    let save = async |body: &Value| -> Value {
        let saved = api.station("PUT", "live/settings", Some(body.clone())).await;
        assert_eq!(saved.status_code(), 200, "{}", saved.text());
        saved.json::<Value>()["dj_jingles"].clone()
    };
    assert_eq!(save(&old).await, true, "nothing was saved before");
    for value in [false, true] {
        let mut new = old.clone();
        new["dj_jingles"] = json!(value);
        assert_eq!(save(&new).await, value);
        assert_eq!(save(&old).await, value);
    }
}

/// Two stations may have the same name, and with it the same slug.
#[sqlx::test(migrations = "./migrations")]
async fn an_ambiguous_mount_is_replaced_by_the_id(db: PgPool) {
    let api = Api::new(db).await;
    sqlx::query("INSERT INTO stations (name, slug, created_by) SELECT 'Copy', 'my-radio', id FROM users")
        .execute(&api.db)
        .await
        .unwrap();
    let settings = api.station("GET", "live/settings", None).await.json::<Value>();
    assert_eq!(settings["connection"]["mount"], format!("/{}", api.station));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_stopped_station_has_nobody_on_air(db: PgPool) {
    let api = Api::new(db).await;
    assert_eq!(api.station("GET", "live/status", None).await.json::<Value>(), json!({"live": null}));
    assert_refused(&api.station("POST", "live/disconnect", None).await, 409, "LIVE_NOT_ON_AIR");
}

#[sqlx::test(migrations = "./migrations")]
async fn dj_accounts_are_managed(db: PgPool) {
    let api = Api::new(db).await;
    let created = api.create_dj(json!({"username": "żaneta", "password": "password"})).await;
    let route = format!("streamers/{}", created["id"].as_str().unwrap());
    assert_eq!(created["is_active"], true);
    assert_eq!(created["enforce_schedule"], false);
    // As it always was: the show without jingles, and no track list.
    assert_eq!((&created["record_clean"], &created["tracklist"]), (&json!(true), &json!(false)));
    assert_eq!(created["schedule"], json!([]));
    assert_eq!(created["last_broadcast_at"], Value::Null);
    assert!(created.get("password_hash").is_none());

    let schedule = json!([
        {"day_of_week": 0, "start_time": "08:00", "end_time": "10:30"},
        {"day_of_week": 6, "start_time": "22:00", "end_time": "02:00"},
    ]);
    let update = json!({"display_name": "Żaneta", "comments": "Rock", "enforce_schedule": true, "schedule": schedule,
        "record_clean": false, "tracklist": true});
    let updated = api.station("PUT", &route, Some(update)).await.json::<Value>();
    assert_eq!(updated["username"], "żaneta");
    assert_eq!(updated["schedule"], schedule);
    // What is left out stays.
    let updated = api.station("PUT", &route, Some(json!({"is_active": false}))).await.json::<Value>();
    assert_eq!(updated["display_name"], "Żaneta");
    assert_eq!(updated["schedule"], schedule);
    assert_eq!(updated["is_active"], false);
    assert_eq!((&updated["record_clean"], &updated["tracklist"]), (&json!(false), &json!(true)));
    assert_eq!(api.station("GET", "streamers", None).await.json::<Value>(), json!([updated]));

    let hash = async || -> String {
        sqlx::query_scalar("SELECT password_hash FROM station_streamers")
            .fetch_one(&api.db)
            .await
            .unwrap()
    };
    assert!(bcrypt::verify("password", &hash().await).unwrap());
    api.station("PUT", &route, Some(json!({"password": "new password"}))).await;
    assert!(bcrypt::verify("new password", &hash().await).unwrap());

    api.station("PUT", &route, Some(json!({"schedule": []}))).await;
    assert_eq!(
        api.station("GET", "streamers", None).await.json::<Value>()[0]["schedule"],
        json!([])
    );
    assert_eq!(api.station("DELETE", &route, None).await.status_code(), 204);
    assert_refused(&api.station("DELETE", &route, None).await, 404, "NOT_FOUND");
    assert_eq!(api.station("GET", "streamers", None).await.json::<Value>(), json!([]));
}

#[sqlx::test(migrations = "./migrations")]
async fn invalid_dj_accounts_are_refused(db: PgPool) {
    let api = Api::new(db).await;
    let slot = |day: i32, start: &str| json!([{"day_of_week": day, "start_time": start, "end_time": "10:00"}]);
    for (body, code) in [
        (json!({"password": "password"}), "STREAMER_USERNAME_INVALID"),
        (json!({"username": "", "password": "password"}), "STREAMER_USERNAME_INVALID"),
        (json!({"username": "a b", "password": "password"}), "STREAMER_USERNAME_INVALID"),
        (json!({"username": "a:b", "password": "password"}), "STREAMER_USERNAME_INVALID"),
        (json!({"username": "a/b", "password": "password"}), "STREAMER_USERNAME_INVALID"),
        (
            json!({"username": "x".repeat(101), "password": "password"}),
            "STREAMER_USERNAME_INVALID",
        ),
        (json!({"username": "dj"}), "PASSWORD_INVALID"),
        (json!({"username": "dj", "password": "x".repeat(73)}), "PASSWORD_INVALID"),
        (
            json!({"username": "dj", "password": "password", "display_name": "x".repeat(256)}),
            "STREAMER_NAME_TOO_LONG",
        ),
        (
            json!({"username": "dj", "password": "password", "schedule": slot(7, "08:00")}),
            "INVALID_DAY_OF_WEEK",
        ),
        (
            json!({"username": "dj", "password": "password", "schedule": slot(1, "25:00")}),
            "INVALID_TIME",
        ),
    ] {
        assert_refused(&api.station("POST", "streamers", Some(body)).await, 400, code);
    }

    api.create_dj(json!({"username": "dj", "password": "password"})).await;
    let second = api.create_dj(json!({"username": "ż".repeat(100), "password": "password"})).await;
    let taken = json!({"username": "dj", "password": "password"});
    assert_refused(
        &api.station("POST", "streamers", Some(taken.clone())).await,
        409,
        "STREAMER_USERNAME_TAKEN",
    );
    let route = format!("streamers/{}", second["id"].as_str().unwrap());
    assert_refused(&api.station("PUT", &route, Some(taken)).await, 409, "STREAMER_USERNAME_TAKEN");
}

#[sqlx::test(migrations = "./migrations")]
async fn an_imported_dj_with_a_space_in_the_name_can_be_edited(db: PgPool) {
    let api = Api::new(db).await;
    let dj = api.create_dj(json!({"username": "dj", "password": "password"})).await;
    sqlx::query("UPDATE station_streamers SET username = 'DJ Mike'")
        .execute(&api.db)
        .await
        .unwrap();
    let route = format!("streamers/{}", dj["id"].as_str().unwrap());
    let edited = api
        .station("PUT", &route, Some(json!({"username": "DJ Mike", "comments": "Rock"})))
        .await;
    assert_eq!(edited.status_code(), 200);
    let edited = edited.json::<Value>();
    assert_eq!((&edited["username"], &edited["comments"]), (&json!("DJ Mike"), &json!("Rock")));
    let renamed = api.station("PUT", &route, Some(json!({"username": "DJ Mika"}))).await;
    assert_refused(&renamed, 400, "STREAMER_USERNAME_INVALID");
}

#[sqlx::test(migrations = "./migrations")]
async fn another_station_cannot_reach_djs_and_recordings(db: PgPool) {
    let api = Api::new(db).await;
    let dj = api.create_dj(json!({"username": "dj", "password": "password"})).await;
    let dj = dj["id"].as_str().unwrap().to_owned();
    let broadcast = api.recorded("show.mp3", b"audio").await;
    let other = api.create_station("Other").await;

    for (method, route, body) in [
        ("PUT", format!("streamers/{dj}"), Some(json!({"is_active": false}))),
        ("DELETE", format!("streamers/{dj}"), None),
        ("GET", format!("broadcasts/{broadcast}/recording"), None),
        ("DELETE", format!("broadcasts/{broadcast}/recording"), None),
    ] {
        let path = format!("/api/stations/{other}/{route}");
        assert_refused(&api.request(method, &path, &api.admin, body).await, 404, "NOT_FOUND");
    }
    let empty = api
        .request("GET", &format!("/api/stations/{other}/broadcasts"), &api.admin, None)
        .await;
    assert_eq!(empty.json::<Value>()["total"], 0);
    assert_eq!(api.station("GET", "streamers", None).await.json::<Value>()[0]["is_active"], true);
    let kept = api.station("GET", &format!("broadcasts/{broadcast}/recording"), None).await;
    assert_eq!(kept.as_bytes().as_ref(), b"audio");

    let nowhere = Uuid::new_v4();
    for route in ["live/settings", "live/status", "streamers", "broadcasts"] {
        let answer = api
            .request("GET", &format!("/api/stations/{nowhere}/{route}"), &api.admin, None)
            .await;
        assert_refused(&answer, 404, "NOT_FOUND");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn every_route_needs_its_permission(db: PgPool) {
    let api = Api::new(db).await;
    let broadcast = api.recorded("show.mp3", b"audio").await;
    let recording = format!("broadcasts/{broadcast}/recording");
    let streamers = api.user_with("streamers", "station.streamers").await;
    let recordings = api.user_with("recordings", "station.recordings").await;
    let viewer = api.user_with("viewer", "station.view").await;
    let get = async |route: &str, token: &str| {
        let path = format!("/api/stations/{}/{route}", api.station);
        api.request("GET", &path, token, None).await.status_code().as_u16()
    };
    for (route, expected) in [
        ("live/status", [200, 200, 200]),
        ("live/settings", [200, 403, 403]),
        ("streamers", [200, 403, 403]),
        ("broadcasts", [403, 200, 403]),
        (&recording, [403, 200, 403]),
    ] {
        let actual = [
            get(route, &streamers).await,
            get(route, &recordings).await,
            get(route, &viewer).await,
        ];
        assert_eq!(actual, expected, "{route}");
    }
    let path = format!("/api/stations/{}/live/disconnect", api.station);
    assert_eq!(api.request("POST", &path, &recordings, None).await.status_code(), 403);
    let path = format!("/api/stations/{}/{recording}", api.station);
    assert_eq!(api.request("DELETE", &path, &streamers, None).await.status_code(), 403);
}

#[sqlx::test(migrations = "./migrations")]
async fn broadcasts_are_listed_page_by_page(db: PgPool) {
    let api = Api::new(db).await;
    let dj = api.create_dj(json!({"username": "dj", "password": "password"})).await;
    let dj_id = dj["id"].as_str().unwrap();
    sqlx::query(
        "INSERT INTO live_broadcasts (station_id, streamer_id, streamer_name, started_at) \
         SELECT $1::uuid, CASE WHEN n % 2 = 0 THEN $2::uuid END, 'DJ ' || n, NOW() - make_interval(hours => n) FROM generate_series(1, 5) n",
    )
    .bind(&api.station)
    .bind(dj_id)
    .execute(&api.db)
    .await
    .unwrap();
    let names = |page: &Value| -> Vec<String> {
        let broadcasts = page["broadcasts"].as_array().unwrap();
        broadcasts.iter().map(|b| b["streamer_name"].as_str().unwrap().to_owned()).collect()
    };

    let page = api.station("GET", "broadcasts?page=2&per_page=2", None).await.json::<Value>();
    assert_eq!(names(&page), ["DJ 3", "DJ 4"]);
    assert_eq!(
        (&page["total"], &page["page"], &page["per_page"]),
        (&json!(5), &json!(2), &json!(2))
    );
    assert_eq!(page["broadcasts"][0]["ended_at"], Value::Null);
    assert_eq!(page["broadcasts"][0]["recording"], Value::Null);

    let filtered = api.station("GET", &format!("broadcasts?streamer_id={dj_id}"), None).await;
    let filtered = filtered.json::<Value>();
    assert_eq!(names(&filtered), ["DJ 2", "DJ 4"]);
    assert_eq!(filtered["total"], 2);
    let list = api.station("GET", "streamers", None).await.json::<Value>();
    assert!(list[0]["last_broadcast_at"].is_string());

    // The history outlives the account.
    api.station("DELETE", &format!("streamers/{dj_id}"), None).await;
    assert_eq!(api.station("GET", "broadcasts", None).await.json::<Value>()["total"], 5);
}

#[sqlx::test(migrations = "./migrations")]
async fn shows_of_playlists_are_in_the_same_list(db: PgPool) {
    let api = Api::new(db).await;
    let playlist = api
        .request("POST", "/api/playlists", &api.admin, Some(json!({"name": "Evening"})))
        .await
        .json::<Value>();
    let playlist = playlist["id"].as_str().unwrap();
    let live = api.broadcast(None, 0).await;
    let show: Uuid = sqlx::query_scalar(
        "INSERT INTO live_broadcasts (station_id, kind, playlist_id, streamer_name, started_at, ended_at, recording_path, \
                                      recording_format, recording_bytes, recording_ms, recording_clean, tracklist) \
         VALUES ($1::uuid, 'playlist', $2::uuid, 'Evening', NOW() - INTERVAL '1 hour', NOW(), 'evening.mp3', 'mp3', 5, 3600000, false, true) \
         RETURNING id",
    )
    .bind(&api.station)
    .bind(playlist)
    .fetch_one(&api.db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO broadcast_tracks (broadcast_id, title, started_at) SELECT $1, 'T' || n, NOW() FROM generate_series(1, 3) n")
        .bind(show)
        .execute(&api.db)
        .await
        .unwrap();
    let list = async |filter: &str| -> (Vec<Value>, i64) {
        let page = api.station("GET", &format!("broadcasts{filter}"), None).await.json::<Value>();
        (page["broadcasts"].as_array().unwrap().clone(), page["total"].as_i64().unwrap())
    };

    let (both, total) = list("").await;
    assert_eq!((both.len(), total), (2, 2));
    let (djs, total) = list("?kind=live").await;
    assert_eq!((djs.len(), total), (1, 1));
    assert_eq!((&djs[0]["id"], &djs[0]["kind"]), (&json!(live), &json!("live")));
    assert_eq!((&djs[0]["playlist_id"], &djs[0]["track_count"]), (&Value::Null, &Value::Null));
    assert_eq!(djs[0]["recording_clean"], true);
    let (runs, total) = list("?kind=playlist").await;
    assert_eq!((runs.len(), total), (1, 1));
    assert_eq!(
        (&runs[0]["id"], &runs[0]["kind"], &runs[0]["playlist_id"], &runs[0]["streamer_name"]),
        (&json!(show), &json!("playlist"), &json!(playlist), &json!("Evening"))
    );
    assert_eq!((&runs[0]["recording_clean"], &runs[0]["track_count"]), (&json!(false), &json!(3)));
    assert_eq!(runs[0]["recording"]["duration_ms"], 3_600_000);
    assert_eq!(api.station("GET", "broadcasts?kind=other", None).await.status_code(), 400);

    // The show outlives its playlist, and the track list the recording.
    let gone = api.request("DELETE", &format!("/api/playlists/{playlist}"), &api.admin, None).await;
    assert_eq!(gone.status_code(), 204);
    std::fs::create_dir_all(&api.recordings).unwrap();
    std::fs::write(api.recordings.join("evening.mp3"), b"audio").unwrap();
    let deleted = api.station("DELETE", &format!("broadcasts/{show}/recording"), None).await;
    assert_eq!(deleted.status_code(), 204, "{}", deleted.text());
    let (runs, _) = list("?kind=playlist").await;
    assert_eq!((&runs[0]["playlist_id"], &runs[0]["track_count"]), (&Value::Null, &json!(3)));
    assert_eq!(runs[0]["recording"]["available"], false);
}

#[sqlx::test(migrations = "./migrations")]
async fn recordings_can_be_played_in_parts_downloaded_and_deleted(db: PgPool) {
    let api = Api::new(db).await;
    let id = api.recorded("2024-01-01_20-00-00_Żaneta.mp3", b"0123456789").await;
    let route = format!("broadcasts/{id}/recording");
    let path = format!("/api/stations/{}/{route}", api.station);

    let whole = api.station("GET", &route, None).await;
    assert_eq!(whole.as_bytes().as_ref(), b"0123456789");
    assert_eq!(whole.header("content-type"), "audio/mpeg");
    assert_eq!(whole.header("accept-ranges"), "bytes");
    assert!(whole.maybe_header("content-disposition").is_none());

    // As an <audio> element does: no header, but a token and a range.
    let part = api
        .server
        .get(&path)
        .add_query_param("token", &api.admin)
        .add_header("Range", "bytes=3-5")
        .await;
    assert_eq!(part.status_code(), 206);
    assert_eq!(part.as_bytes().as_ref(), b"345");
    assert_eq!(part.header("content-range"), "bytes 3-5/10");
    assert_eq!(api.server.get(&path).await.status_code(), 401);
    let wrong = api.server.get(&path).add_query_param("token", "wrong").await;
    assert_eq!(wrong.status_code(), 401);
    // The token in the address opens recordings only.
    let elsewhere = format!("/api/stations/{}/broadcasts", api.station);
    let elsewhere = api.server.get(&elsewhere).add_query_param("token", &api.admin).await;
    assert_eq!(elsewhere.status_code(), 401);

    let download = api.station("GET", &format!("{route}?download=1"), None).await;
    assert_eq!(
        download.header("content-disposition"),
        "attachment; filename*=UTF-8''2024-01-01_20-00-00_%C5%BBaneta.mp3"
    );

    assert_eq!(api.station("DELETE", &route, None).await.status_code(), 204);
    assert!(!api.recordings.join(&api.station).join("2024-01-01_20-00-00_Żaneta.mp3").exists());
    assert_refused(&api.station("GET", &route, None).await, 404, "RECORDING_NOT_FOUND");
    assert_refused(&api.station("DELETE", &route, None).await, 404, "RECORDING_NOT_FOUND");
    let list = api.station("GET", "broadcasts", None).await.json::<Value>();
    assert_eq!(
        list["broadcasts"][0]["recording"],
        json!({"format": "mp3", "bytes": 0, "error": null, "interrupted": false, "available": false, "duration_ms": null})
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn unfinished_missing_and_foreign_files_are_not_served(db: PgPool) {
    let api = Api::new(db).await;
    let recording = async |id: Uuid| api.station("GET", &format!("broadcasts/{id}/recording"), None).await;

    let running = api.recorded("now.mp3.part", b"x").await;
    assert_refused(&recording(running).await, 409, "RECORDING_IN_PROGRESS");
    let route = format!("broadcasts/{running}/recording");
    assert_refused(&api.station("DELETE", &route, None).await, 409, "RECORDING_IN_PROGRESS");

    let unrecorded = api.broadcast(None, 0).await;
    assert_refused(&recording(unrecorded).await, 404, "RECORDING_NOT_FOUND");
    let missing = api.broadcast(Some("gone.mp3"), 5).await;
    assert_refused(&recording(missing).await, 404, "RECORDING_NOT_FOUND");

    let secret = api.recordings.parent().unwrap().join("secret");
    std::fs::write(&secret, "secret").unwrap();
    for path in ["../secret", secret.to_str().unwrap()] {
        let outside = api.broadcast(Some(path), 6).await;
        assert_refused(&recording(outside).await, 404, "RECORDING_NOT_FOUND");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn deleting_a_station_deletes_its_recordings_only(db: PgPool) {
    let api = Api::new(db).await;
    api.recorded("show.mp3", b"audio").await;
    let other = api.recordings.join(Uuid::new_v4().to_string());
    std::fs::create_dir_all(&other).unwrap();
    let path = format!("/api/stations/{}", api.station);
    assert_eq!(api.request("DELETE", &path, &api.admin, None).await.status_code(), 204);
    assert!(!api.recordings.join(&api.station).exists());
    assert!(other.exists());
}
