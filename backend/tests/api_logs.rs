mod api_common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, Request};
use axum::Router;
use axum_test::TestServer;
use futures::{Stream, StreamExt};
use serde_json::{json, Value};
use sqlx::PgPool;
use surcast_backend::api::router::create_router_with;
use surcast_backend::api::Services;
use surcast_backend::icecast::{IcecastManager, ServerConfig};
use surcast_backend::listeners::ListenersState;
use surcast_backend::logs::{Entry, Level, LogStore, Source};
use tower::Service;
use uuid::Uuid;

const PASSWORD: &str = "hunter2-hunter2";

struct Api {
    router: Router,
    server: TestServer,
    logs: Arc<LogStore>,
    db: PgPool,
    token: String,
}

impl Api {
    /// With the administrator `admin`, signed in from 203.0.113.7.
    async fn new(db: PgPool) -> Self {
        let config = api_common::test_config();
        let logs = LogStore::open(&config.log_dir);
        let icecast = IcecastManager::new(std::path::Path::new(&config.music_dir).join(".icecast-test"));
        let services = Services::with_logs(&config, logs.clone());
        let router = create_router_with(
            db.clone(),
            config,
            Arc::default(),
            Arc::default(),
            icecast,
            ListenersState::new(),
            Arc::default(),
            services,
        );
        let peer = SocketAddr::from(([203, 0, 113, 7], 5000));
        let router = router.layer(MockConnectInfo(peer));
        let mut api = Self {
            server: TestServer::new(router.clone()),
            router,
            logs,
            db,
            token: String::new(),
        };
        let credentials = json!({ "username": "admin", "password": PASSWORD });
        api.server.post("/api/setup/init").json(&credentials).await;
        api.token = api.sign_in("admin").await;
        api
    }

    async fn sign_in(&self, username: &str) -> String {
        let credentials = json!({ "username": username, "password": PASSWORD });
        let answer = self.server.post("/api/auth/login").json(&credentials).await;
        answer.json::<Value>()["access_token"].as_str().unwrap().to_owned()
    }

    async fn request(&self, token: &str, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut request = self
            .server
            .method(method, path)
            .add_header("Authorization", &format!("Bearer {token}"));
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.await;
        let body = serde_json::from_slice(response.as_bytes()).unwrap_or_default();
        (response.status_code().as_u16(), body)
    }

    async fn admin(&self, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        self.request(&self.token, method, path, body).await
    }

    async fn station(&self, name: &str) -> String {
        let (status, station) = self.admin(Method::POST, "/api/stations", Some(json!({ "name": name }))).await;
        assert_eq!(status, 201, "{station}");
        station["id"].as_str().unwrap().to_owned()
    }

    /// All entries once `total` have arrived, newest first.
    async fn audit(&self, total: usize) -> Vec<Value> {
        for _ in 0..200 {
            let (status, page) = self.admin(Method::GET, "/api/admin/audit?per_page=200", None).await;
            assert_eq!(status, 200);
            let entries = page["entries"].as_array().unwrap();
            assert!(entries.len() <= total, "{} entries instead of {total}: {page:#}", entries.len());
            if entries.len() == total {
                return entries.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("fewer than {total} entries");
    }

    fn say(&self, level: Level, message: &str, fields: Value) {
        let Value::Object(fields) = fields else { panic!("an object") };
        self.logs.record(Source::App, Entry::new(level, "test", message.into(), fields));
    }
}

fn part(entry: &Value, names: &[&str]) -> Value {
    names.iter().map(|name| entry[*name].clone()).collect()
}

#[sqlx::test(migrations = "./migrations")]
async fn changes_and_refusals_are_recorded_with_names_that_outlive_the_objects(db: PgPool) {
    let api = Api::new(db).await;
    // The setup and the first sign-in.
    api.audit(2).await;
    let station = api.station("Radio").await;
    let user = json!({ "username": "ola", "password": PASSWORD, "display_name": "Ola", "role": "user", "role_ids": [] });
    let (_, user) = api.admin(Method::POST, "/api/users", Some(user)).await;
    let ola = api.sign_in("ola").await;
    api.audit(5).await;

    let (status, _) = api
        .request(
            &ola,
            Method::POST,
            "/api/stations",
            Some(json!({ "name": "Mine", "secret": PASSWORD })),
        )
        .await;
    assert_eq!(status, 403);
    let (status, _) = api
        .admin(Method::PUT, &format!("/api/stations/{station}"), Some(json!({ "name": 5 })))
        .await;
    assert_eq!(status, 422);
    let (status, _) = api
        .admin(Method::DELETE, &format!("/api/stations/{station}?token={PASSWORD}"), None)
        .await;
    assert_eq!(status, 204);
    let user_id = user["id"].as_str().unwrap();
    let (status, _) = api.admin(Method::DELETE, &format!("/api/users/{user_id}"), None).await;
    assert_eq!(status, 204);
    // Reading and asking are no changes.
    api.admin(Method::GET, "/api/stations", None).await;
    api.admin(Method::POST, "/api/songs/count", Some(json!({}))).await;

    let entries = api.audit(9).await;
    let names = ["username", "method", "route", "station_name", "object", "status", "error_code"];
    assert_eq!(
        part(&entries[0], &names),
        json!(["admin", "DELETE", "/api/users/{id}", null, "ola", 204, null])
    );
    assert_eq!(
        part(&entries[1], &names),
        json!(["admin", "DELETE", "/api/stations/{id}", "Radio", null, 204, null])
    );
    assert_eq!(entries[1]["path"], format!("/api/stations/{station}"));
    assert_eq!(entries[1]["station_id"], Value::Null, "the station is gone");
    assert_eq!(
        part(&entries[2], &names),
        json!(["admin", "PUT", "/api/stations/{id}", "Radio", null, 422, "BAD_REQUEST"])
    );
    assert_eq!(
        part(&entries[3], &names),
        json!(["ola", "POST", "/api/stations", null, null, 403, "PERMISSION_DENIED"])
    );
    assert_eq!(entries[3]["user_id"], Value::Null, "the account is gone");
    assert!(entries.iter().all(|entry| entry["address"] == "203.0.113.7"));
    assert!(!json!(entries).to_string().contains("hunter2"));
    let dump: Vec<String> = sqlx::query_scalar("SELECT a::text FROM audit_log a")
        .fetch_all(&api.db)
        .await
        .unwrap();
    assert!(!dump.join("\n").contains("hunter2"));
}

#[sqlx::test(migrations = "./migrations")]
async fn sign_ins_are_recorded_without_what_was_typed_into_the_wrong_field(db: PgPool) {
    let api = Api::new(db).await;
    let other = api.sign_in("admin").await;
    let sign_in = async |username: &str, password: &str| {
        let body = json!({ "username": username, "password": password });
        let request = api.server.post("/api/auth/login").add_header("x-forwarded-for", "192.0.2.1");
        request.json(&body).await.status_code().as_u16()
    };
    assert_eq!(sign_in("admin", "wrong-password").await, 401);
    assert_eq!(sign_in(PASSWORD, "admin").await, 401);
    // The same from the same address within a minute.
    assert_eq!(sign_in("nobody", "admin").await, 401);
    let (status, _) = api.request(&other, Method::POST, "/api/auth/sign-out", None).await;
    assert_eq!(status, 204);

    let entries = api.audit(6).await;
    let names = ["username", "route", "status", "error_code"];
    assert_eq!(part(&entries[0], &names), json!(["admin", "/api/auth/sign-out", 204, null]));
    assert_eq!(
        part(&entries[1], &names),
        json!(["", "/api/auth/login", 401, "AUTH_INVALID_CREDENTIALS"])
    );
    assert_eq!(
        part(&entries[2], &names),
        json!(["admin", "/api/auth/login", 401, "AUTH_INVALID_CREDENTIALS"])
    );
    assert_eq!(part(&entries[3], &names), json!(["admin", "/api/auth/login", 200, null]));
    // The peer is not a proxy, so its header is not believed.
    assert_eq!(entries[1]["address"], "203.0.113.7");
    assert!(!json!(entries).to_string().contains("hunter2"));

    for _ in 0..12 {
        sign_in("admin", "wrong-password").await;
    }
    let locked = api.audit(6 + 9 + 1).await;
    assert_eq!(
        part(&locked[0], &names),
        json!(["admin", "/api/auth/login", 429, "LOGIN_THROTTLED"])
    );
}

/// None of these gets as far as comparing a password or a code.
#[sqlx::test(migrations = "./migrations")]
async fn strangers_cannot_fill_the_activity_log_with_an_existing_name(db: PgPool) {
    use jsonwebtoken::{encode, EncodingKey, Header};

    let api = Api::new(db).await;
    let admin: Uuid = sqlx::query_scalar("SELECT id FROM users").fetch_one(&api.db).await.unwrap();
    let claims = json!({ "sub": admin, "exp": 1_000_000_000, "purpose": "two_factor" });
    let secret = api_common::test_config().jwt_secret;
    let challenge = encode(&Header::default(), &claims, &EncodingKey::from_secret(secret.as_bytes())).unwrap();
    api.audit(2).await;
    for _ in 0..20 {
        for (path, body) in [
            ("/api/auth/login", json!({ "username": "admin" })),
            ("/api/setup/init", json!({ "username": "admin", "password": "x" })),
            ("/api/auth/login/two-factor", json!({ "challenge": challenge, "code": "123456" })),
        ] {
            assert!(api.server.post(path).json(&body).await.status_code().is_client_error(), "{path}");
        }
    }
    // Written after all of them.
    assert_eq!(
        api.server
            .post("/api/auth/login")
            .json(&json!({ "username": "admin", "password": PASSWORD }))
            .await
            .status_code(),
        200
    );
    let entries = api.audit(2 + 3 + 1).await;
    assert_eq!(part(&entries[0], &["route", "status"]), json!(["/api/auth/login", 200]));
    let mut refused: Vec<_> = entries[1..4].iter().map(|entry| entry["route"].as_str().unwrap()).collect();
    refused.sort_unstable();
    assert_eq!(refused, ["/api/auth/login", "/api/auth/login/two-factor", "/api/setup/init"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn token_calls_name_the_token(db: PgPool) {
    let api = Api::new(db).await;
    let (_, key) = api.admin(Method::POST, "/api/api-keys", Some(json!({ "name": "Studio" }))).await;
    let secret = key["key"].as_str().unwrap();
    let (status, _) = api
        .request(secret, Method::POST, "/api/playlists", Some(json!({ "name": "Morning" })))
        .await;
    assert_eq!(status, 201);
    let entries = api.audit(4).await;
    assert_eq!(
        part(&entries[0], &["username", "token_name", "token_prefix", "status"]),
        json!(["admin", "Studio", key["key_prefix"], 201])
    );
    assert_eq!(entries[1]["token_name"], Value::Null);
    assert!(!json!(entries).to_string().contains(secret));
}

#[sqlx::test(migrations = "./migrations")]
async fn the_activity_can_be_filtered_and_paged(db: PgPool) {
    let api = Api::new(db).await;
    let station = api.station("100% Radio").await;
    api.station("Other").await;
    api.audit(4).await;
    api.admin(
        Method::PUT,
        &format!("/api/stations/{station}"),
        Some(json!({ "description": "x" })),
    )
    .await;
    api.audit(5).await;
    let total = async |query: &str| {
        let (_, page) = api.admin(Method::GET, &format!("/api/admin/audit?{query}"), None).await;
        page["total"].as_i64().unwrap()
    };
    assert_eq!(total(&format!("station_id={station}")).await, 1);
    assert_eq!(total("q=100%25").await, 1);
    assert_eq!(total("q=%25").await, 1, "a percent sign is no wildcard");
    assert_eq!(total("from=2100-01-01T00:00:00Z").await, 0);
    assert_eq!(total("to=2100-01-01T00:00:00Z").await, 5);
    assert_eq!(total(&format!("user_id={}", Uuid::nil())).await, 0);
    let (_, page) = api.admin(Method::GET, "/api/admin/audit?page=2&per_page=2", None).await;
    assert_eq!(part(&page, &["total", "page", "per_page"]), json!([5, 2, 2]));
    assert_eq!(page["entries"].as_array().unwrap().len(), 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn only_administrators_read_logs(db: PgPool) {
    let api = Api::new(db).await;
    let role = json!({ "name": "Settings", "description": "", "permissions": ["system.settings"], "all_stations_permissions": [], "all_playlists_permissions": [], "playlists": [], "stations": [] });
    let (_, role) = api.admin(Method::POST, "/api/roles", Some(role)).await;
    let user = json!({ "username": "ola", "password": PASSWORD, "display_name": "", "role": "user", "role_ids": [role["id"]] });
    let (status, answer) = api.admin(Method::POST, "/api/users", Some(user)).await;
    assert_eq!(status, 201, "{answer}");
    let ola = api.sign_in("ola").await;
    assert_eq!(api.request(&ola, Method::GET, "/api/admin/settings", None).await.0, 200);
    for (method, path) in [
        (Method::GET, "/api/admin/logs"),
        (Method::GET, "/api/admin/logs/stream"),
        (Method::GET, "/api/admin/logs/days"),
        (Method::GET, "/api/admin/logs/download?date=2026-01-01"),
        (Method::GET, "/api/admin/logs/level"),
        (Method::PUT, "/api/admin/logs/level"),
        (Method::GET, "/api/admin/audit"),
    ] {
        assert_eq!(api.request(&ola, method, path, None).await.0, 403, "{path}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn logs_are_listed_filtered_and_downloaded(db: PgPool) {
    let api = Api::new(db).await;
    let station = Uuid::from_u128(7).to_string();
    for number in 0..5 {
        api.say(Level::Info, &format!("message {number}"), json!({}));
    }
    api.say(Level::Error, "token=hunter2", json!({ "station_id": station, "token": "hunter2" }));
    api.logs.flush();

    let list = async |query: &str| api.admin(Method::GET, &format!("/api/admin/logs?{query}"), None).await;
    let (status, page) = list("limit=2").await;
    assert_eq!((status, &page["has_more"]), (200, &json!(true)));
    let newest = &page["entries"][0];
    assert_eq!(
        part(newest, &["level", "target", "message", "fields"]),
        json!(["error", "test", "token=***", { "station_id": station, "token": "***" }])
    );
    let (_, rest) = list(&format!("limit=10&before={}", page["entries"][1]["id"])).await;
    assert_eq!(rest["entries"].as_array().unwrap().len(), 4);
    assert_eq!(rest["has_more"], false);
    for query in ["level=warn", "q=TOKEN", &format!("station_id={station}")] {
        let (_, page) = list(query).await;
        assert_eq!(page["entries"], json!([newest]), "{query}");
    }
    assert_eq!(list("source=icecast_access").await.1["entries"], json!([]));
    assert_eq!(list("level=loud").await.0, 400);

    let (_, days) = api.admin(Method::GET, "/api/admin/logs/days", None).await;
    assert_eq!(days["disk_error"], Value::Null);
    let date = days["days"][0]["date"].as_str().unwrap();
    let response = api
        .server
        .get(&format!("/api/admin/logs/download?source=app&date={date}"))
        .add_header("Authorization", &format!("Bearer {}", api.token))
        .await;
    assert_eq!(response.text().lines().count(), 6);
    assert_eq!(response.as_bytes().len() as u64, days["days"][0]["bytes"].as_u64().unwrap());
    assert!(!response.text().contains("hunter2"));
    assert_eq!(
        api.admin(Method::GET, "/api/admin/logs/download?date=2020-01-01", None).await.0,
        404
    );
}

/// Reads events of a live view until `count` have come.
async fn events(body: &mut (impl Stream<Item = Result<Bytes, axum::Error>> + Unpin), count: usize) -> Vec<(String, String)> {
    let mut text = String::new();
    while text.matches("\n\n").count() < count {
        let chunk = tokio::time::timeout(Duration::from_secs(5), body.next()).await.expect("an event");
        text.push_str(std::str::from_utf8(&chunk.unwrap().unwrap()).unwrap());
    }
    let field = |event: &str, name: &str| event.lines().find_map(|line| line.strip_prefix(name)).unwrap().trim().to_owned();
    text.split_terminator("\n\n")
        .map(|event| (field(event, "event:"), field(event, "data:")))
        .collect()
}

fn message(event: &(String, String)) -> String {
    let entry: Value = serde_json::from_str(&event.1).unwrap();
    entry["message"].as_str().unwrap().to_owned()
}

#[sqlx::test(migrations = "./migrations")]
async fn the_live_view_filters_continues_the_list_and_reports_losses(db: PgPool) {
    let api = Api::new(db).await;
    api.say(Level::Warn, "listed", json!({}));
    api.logs.flush();
    let (_, page) = api.admin(Method::GET, "/api/admin/logs", None).await;
    let newest = &page["entries"][0]["id"];
    api.say(Level::Warn, "in between", json!({}));
    api.say(Level::Info, "too detailed", json!({}));
    api.logs.flush();

    let request = Request::get(format!("/api/admin/logs/stream?level=warn&after={newest}"))
        .header("Authorization", format!("Bearer {}", api.token))
        .body(Body::empty())
        .unwrap();
    let response = api.router.clone().call(request).await.unwrap();
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let mut body = response.into_body().into_data_stream();
    api.say(Level::Error, "live pass=hunter2", json!({}));
    let received = events(&mut body, 2).await;
    assert_eq!(received.iter().map(message).collect::<Vec<_>>(), ["in between", "live pass=***"]);

    // Nobody reads for a while: the oldest are lost, not kept without end.
    for number in 0..3000 {
        api.say(Level::Warn, &number.to_string(), json!({}));
        if number % 500 == 0 {
            api.logs.flush();
        }
    }
    api.logs.flush();
    let received = events(&mut body, 2).await;
    assert_eq!(received[0].0, "missed");
    let missed: usize = received[0].1.parse().unwrap();
    assert!((1000..3000).contains(&missed));
    assert_eq!(message(&received[1]), missed.to_string());
}

/// With a real Icecast: neither its files nor ours name the listener.
#[tokio::test]
async fn icecast_logs_to_the_panel_and_leaves_no_files() {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("icecast");
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("access.log"), "203.0.113.7 of an earlier version").unwrap();
    let logs = LogStore::open(dir.path().join("logs"));
    let icecast = IcecastManager::new(base.clone()).with_logs(logs.clone());
    let server = ServerConfig {
        port: port.into(),
        source_password: PASSWORD.into(),
        admin_user: "admin".into(),
        admin_password: PASSWORD.into(),
        max_listeners: 1500,
    };
    match icecast.start(&server).await {
        Err(error) if error.contains("binary not found") => {
            eprintln!("skipped: Icecast is not installed");
            return;
        }
        started => started.unwrap(),
    };
    reqwest::get(format!("http://127.0.0.1:{port}/missing.mp3")).await.unwrap();
    let (access, _) = logs.follow(Source::IcecastAccess, Some(0));
    let found = match access.first() {
        Some(entry) => entry.clone(),
        None => {
            let (_, mut live) = logs.follow(Source::IcecastAccess, None);
            tokio::time::timeout(Duration::from_secs(5), live.recv()).await.unwrap().unwrap()
        }
    };
    icecast.stop().await.unwrap();
    assert_eq!((found.level, found.target.as_str()), (Level::Warn, "/missing.mp3"));
    assert_eq!(found.fields["status"], 404);

    logs.flush();
    let (messages, _) = logs.follow(Source::IcecastError, Some(0));
    assert!(
        messages.iter().any(|entry| entry.message.contains("server started")),
        "{messages:?}"
    );
    assert!(!base.join("access.log").exists() && !base.join("error.log").exists());
    for source in Source::ALL {
        for file in logs.files(source).unwrap() {
            let text = std::fs::read_to_string(file.path).unwrap();
            assert!(!text.contains("127.0.0.1 - -") && !text.contains(PASSWORD));
        }
    }
}
