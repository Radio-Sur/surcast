//! What accounts of the type `user` may see and do.
mod api_common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::Method;
use axum_test::multipart::{MultipartForm, Part};
use axum_test::{TestResponse, TestServer, TestWebSocket};
use chrono::Utc;
use serde_json::{json, Value};
use sqlx::PgPool;
use surcast_backend::api::router;
use surcast_backend::auth::permissions::StationPermission;
use surcast_backend::icecast::IcecastManager;
use surcast_backend::listeners::{ListenerUpdate, ListenersState};
use uuid::Uuid;

const PASSWORD: &str = "safe-password";

struct Panel {
    server: TestServer,
    listeners: Arc<ListenersState>,
    admin: String,
}

impl Panel {
    async fn new(pool: PgPool) -> Self {
        let config = api_common::test_config();
        let icecast = IcecastManager::new(std::path::Path::new(&config.music_dir).join(".icecast-test"));
        let listeners = ListenersState::new();
        let app = router::create_router(
            pool,
            config,
            Arc::new(Mutex::new(HashMap::new())),
            Arc::default(),
            icecast,
            listeners.clone(),
        );
        let mut panel = Self {
            server: TestServer::builder().http_transport().build(app),
            listeners,
            admin: String::new(),
        };
        panel
            .server
            .post("/api/setup/init")
            .json(&json!({"username": "admin", "password": PASSWORD}))
            .await
            .assert_status(axum::http::StatusCode::CREATED);
        panel.admin = panel.login("admin").await;
        panel
    }

    async fn login(&self, username: &str) -> String {
        let response = self
            .server
            .post("/api/auth/login")
            .json(&json!({"username": username, "password": PASSWORD}))
            .await;
        assert_eq!(response.status_code(), 200, "{}", response.text());
        response.json::<Value>()["access_token"].as_str().unwrap().to_owned()
    }

    async fn call(&self, token: &str, method: Method, path: &str, body: Option<Value>) -> TestResponse {
        let request = self
            .server
            .method(method, &format!("/api{path}"))
            .add_header("Authorization", format!("Bearer {token}"));
        match body {
            Some(body) => request.json(&body).await,
            None => request.await,
        }
    }

    async fn get(&self, token: &str, path: &str) -> TestResponse {
        self.call(token, Method::GET, path, None).await
    }

    async fn station(&self, token: &str, name: &str) -> Uuid {
        let response = self.call(token, Method::POST, "/stations", Some(json!({"name": name}))).await;
        assert_eq!(response.status_code(), 201, "{}", response.text());
        id_of(&response.json())
    }

    /// Creates a role; `grants` are the permissions per station.
    async fn role(&self, name: &str, global: &[&str], everywhere: &[&str], grants: &[(Uuid, &[&str])]) -> Uuid {
        self.save_role(role_body(name, global, everywhere, grants)).await
    }

    async fn save_role(&self, body: Value) -> Uuid {
        let response = self.call(&self.admin, Method::POST, "/roles", Some(body)).await;
        assert_eq!(response.status_code(), 201, "{}", response.text());
        id_of(&response.json())
    }

    async fn playlist(&self, token: &str, name: &str) -> Uuid {
        let response = self.call(token, Method::POST, "/playlists", Some(json!({"name": name}))).await;
        assert_eq!(response.status_code(), 201, "{}", response.text());
        id_of(&response.json())
    }

    /// The names in the list of playlists, sorted.
    async fn playlists(&self, token: &str) -> Vec<String> {
        let response = self.get(token, "/playlists").await;
        assert_eq!(response.status_code(), 200, "{}", response.text());
        let list: Vec<Value> = response.json();
        let mut names: Vec<String> = list.iter().map(|playlist| playlist["name"].as_str().unwrap().to_owned()).collect();
        names.sort();
        names
    }

    /// Creates an account with these roles; returns its id and token.
    async fn user(&self, username: &str, roles: &[Uuid]) -> (Uuid, String) {
        let response = self
            .call(
                &self.admin,
                Method::POST,
                "/users",
                Some(json!({"username": username, "password": PASSWORD, "role": "user", "role_ids": roles})),
            )
            .await;
        assert_eq!(response.status_code(), 201, "{}", response.text());
        (id_of(&response.json()), self.login(username).await)
    }

    async fn set_listeners(&self, station_id: Uuid, listeners: i32) {
        self.listeners
            .publish(ListenerUpdate {
                station_id,
                listeners,
                unique: None,
                updated_at: Utc::now(),
                online: true,
            })
            .await;
    }

    async fn socket(&self, token: &str) -> TestWebSocket {
        let mut socket = self.server.get_websocket("/api/ws").await.into_websocket().await;
        socket.send_json(&json!({"type": "auth", "token": token})).await;
        assert_eq!(next_message(&mut socket).await["type"], "auth_ok");
        socket
    }
}

fn role_body(name: &str, global: &[&str], everywhere: &[&str], grants: &[(Uuid, &[&str])]) -> Value {
    let stations: Vec<Value> = grants
        .iter()
        .map(|(station, permissions)| json!({"station_id": station, "permissions": permissions}))
        .collect();
    json!({
        "name": name,
        "description": "",
        "permissions": global,
        "all_stations_permissions": everywhere,
        "stations": stations,
        "all_playlists_permissions": [],
        "playlists": [],
    })
}

/// Adds permissions on every playlist and per playlist.
fn on_playlists(mut role: Value, everywhere: &[&str], grants: &[(Uuid, &[&str])]) -> Value {
    role["all_playlists_permissions"] = json!(everywhere);
    role["playlists"] = grants
        .iter()
        .map(|(playlist, permissions)| json!({"playlist_id": playlist, "permissions": permissions}))
        .collect();
    role
}

fn id_of(value: &Value) -> Uuid {
    value["id"].as_str().unwrap().parse().unwrap()
}

fn assert_refused(response: &TestResponse, status: u16, code: &str) {
    assert_eq!(response.status_code(), status, "{}", response.text());
    assert_eq!(response.json::<Value>()["code"], code);
}

async fn next_message(socket: &mut TestWebSocket) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let text = socket.receive_text().await;
            // Heartbeat Ping frames have an empty payload.
            if !text.is_empty() {
                return serde_json::from_str(&text).unwrap();
            }
        }
    })
    .await
    .expect("a message within five seconds")
}

/// Skips to the next message of one type, collecting nothing in between.
async fn next_of_type(socket: &mut TestWebSocket, kind: &str) -> Value {
    for _ in 0..10 {
        let message = next_message(socket).await;
        if message["type"] == kind {
            return message;
        }
    }
    panic!("no {kind} message");
}

/// Ends when the server closed the connection.
async fn wait_for_close(mut socket: TestWebSocket) {
    let reader = tokio::spawn(async move {
        loop {
            // Panics once the stream has ended.
            let _ = socket.receive_message().await;
        }
    });
    let ended = tokio::time::timeout(Duration::from_secs(5), reader).await;
    assert!(ended.expect("the socket must close within five seconds").unwrap_err().is_panic());
}

#[sqlx::test(migrations = "./migrations")]
async fn an_account_without_roles_sees_nothing(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let station = panel.station(&panel.admin, "Hidden").await;
    panel.set_listeners(station, 7).await;
    let (_, token) = panel.user("nobody", &[]).await;

    let me: Value = panel.get(&token, "/auth/me").await.json();
    assert_eq!(me["role"], "user");
    assert_eq!(
        me["permissions"],
        json!({"all": false, "global": [], "every_station": [], "stations": {}, "every_playlist": [], "playlists": {}})
    );
    assert_eq!(panel.get(&token, "/stations").await.json::<Value>(), json!([]));
    panel.playlist(&panel.admin, "Hidden").await;
    assert!(panel.playlists(&token).await.is_empty());
    let overview: Value = panel.get(&token, "/listeners/overview").await.json();
    assert_eq!(overview["stations"], json!([]));
    assert_eq!(overview["total_now"], 0);

    // By slug and by id alike, as if the station did not exist.
    for path in [
        format!("/stations/{station}"),
        "/stations/hidden".into(),
        "/stations/missing".into(),
    ] {
        assert_refused(&panel.get(&token, &path).await, 404, "NOT_FOUND");
    }
    for path in ["/songs", "/files", "/admin/icecast"] {
        assert_refused(&panel.get(&token, path).await, 403, "PERMISSION_DENIED");
    }
    for path in ["/users", "/roles", "/admin/tts/settings"] {
        assert_eq!(panel.get(&token, path).await.status_code(), 403, "{path}");
    }
    let created = panel.call(&token, Method::POST, "/stations", Some(json!({"name": "Mine"}))).await;
    assert_refused(&created, 403, "PERMISSION_DENIED");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_station_grant_opens_only_that_station(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let mine = panel.station(&panel.admin, "Mine").await;
    let other = panel.station(&panel.admin, "Other").await;
    panel.set_listeners(mine, 3).await;
    panel.set_listeners(other, 40).await;
    let role = panel.role("Queue", &[], &[], &[(mine, &["station.queue"])]).await;
    let (_, token) = panel.user("dj", &[role]).await;

    let me: Value = panel.get(&token, "/auth/me").await.json();
    assert_eq!(me["role_ids"], json!([role]));
    assert_eq!(
        me["permissions"]["stations"],
        json!({mine.to_string(): ["station.view", "station.queue"]})
    );
    let stations: Vec<Value> = panel.get(&token, "/stations").await.json();
    assert_eq!(stations.iter().map(id_of).collect::<Vec<_>>(), [mine]);
    let overview: Value = panel.get(&token, "/listeners/overview").await.json();
    assert_eq!(overview["total_now"], 3);
    assert_eq!(overview["stations"].as_array().unwrap().len(), 1);

    assert_eq!(panel.get(&token, "/stations/mine/queue").await.status_code(), 200);
    let reorder = |station: Uuid| format!("/stations/{station}/queue/reorder");
    let body = Some(json!({"queue_item_ids": []}));
    assert_eq!(
        panel.call(&token, Method::PUT, &reorder(mine), body.clone()).await.status_code(),
        200
    );
    assert_refused(&panel.call(&token, Method::PUT, &reorder(other), body).await, 404, "NOT_FOUND");
    // Seen but not allowed is told apart from not seen.
    let stop = |station: Uuid| format!("/stations/{station}/stream/stop");
    assert_refused(&panel.call(&token, Method::POST, &stop(mine), None).await, 403, "PERMISSION_DENIED");
    assert_refused(&panel.call(&token, Method::POST, &stop(other), None).await, 404, "NOT_FOUND");
    let renamed = panel
        .call(&token, Method::PUT, &format!("/stations/{mine}"), Some(json!({"name": "Taken"})))
        .await;
    assert_refused(&renamed, 403, "PERMISSION_DENIED");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_grant_for_all_stations_covers_later_ones(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let first = panel.station(&panel.admin, "First").await;
    let role = panel
        .role("Reports", &[], &["station.view"], &[(first, &["station.settings"])])
        .await;
    let (_, token) = panel.user("manager", &[role]).await;
    let later = panel.station(&panel.admin, "Later").await;

    let stations: Vec<Value> = panel.get(&token, "/stations").await.json();
    assert_eq!(stations.len(), 2);
    let update = |station: Uuid| {
        let path = format!("/stations/{station}");
        let (panel, token) = (&panel, &token);
        async move { panel.call(token, Method::PUT, &path, Some(json!({"description": "New"}))).await }
    };
    // Both kinds of grants add up.
    assert_eq!(update(first).await.status_code(), 200);
    assert_refused(&update(later).await, 403, "PERMISSION_DENIED");
}

#[sqlx::test(migrations = "./migrations")]
async fn the_creator_of_a_station_keeps_every_permission(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let role = panel.role("Founders", &["stations.create"], &[], &[]).await;
    let (_, token) = panel.user("founder", &[role]).await;
    let (_, stranger) = panel.user("stranger", &[role]).await;
    let station = panel.station(&token, "Own").await;

    assert_eq!(
        panel.get(&stranger, &format!("/stations/{station}")).await.status_code(),
        404,
        "the same role does not open the stations of others"
    );
    // Losing the role later does not take the station away.
    let removed = panel.call(&panel.admin, Method::DELETE, &format!("/roles/{role}"), None).await;
    assert_eq!(removed.status_code(), 204);
    let me: Value = panel.get(&token, "/auth/me").await.json();
    assert_eq!(me["permissions"]["global"], json!([]));
    assert_eq!(
        me["permissions"]["stations"][station.to_string()].as_array().unwrap().len(),
        StationPermission::ALL.len()
    );
    let path = format!("/stations/{station}");
    let updated = panel.call(&token, Method::PUT, &path, Some(json!({"name": "Renamed"}))).await;
    assert_eq!(updated.status_code(), 200, "{}", updated.text());
    assert_eq!(panel.call(&token, Method::DELETE, &path, None).await.status_code(), 204);
}

#[sqlx::test(migrations = "./migrations")]
async fn revoked_permissions_stop_working_at_once(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let station = panel.station(&panel.admin, "Radio").await;
    let role = panel
        .role("Staff", &["library.view"], &[], &[(station, &["station.programming"])])
        .await;
    let (user, token) = panel.user("staff", &[role]).await;
    let path = format!("/stations/{station}");
    assert_eq!(panel.get(&token, &path).await.status_code(), 200);
    assert_eq!(panel.get(&token, "/songs").await.status_code(), 200);

    let changed = panel
        .call(
            &panel.admin,
            Method::PUT,
            &format!("/roles/{role}"),
            Some(role_body("Staff", &["library.view"], &[], &[])),
        )
        .await;
    assert_eq!(changed.status_code(), 200, "{}", changed.text());
    assert_eq!(panel.get(&token, &path).await.status_code(), 404);
    assert_eq!(panel.get(&token, "/songs").await.status_code(), 200);

    let changed = panel
        .call(&panel.admin, Method::PUT, &format!("/users/{user}"), Some(json!({"role_ids": []})))
        .await;
    assert_eq!(changed.json::<Value>()["role_ids"], json!([]));
    assert_eq!(panel.get(&token, "/songs").await.status_code(), 403);
}

#[sqlx::test(migrations = "./migrations")]
async fn entries_of_a_foreign_station_cannot_be_reached_through_an_own_one(pool: PgPool) {
    let panel = Panel::new(pool.clone()).await;
    let mine = panel.station(&panel.admin, "Mine").await;
    let other = panel.station(&panel.admin, "Other").await;
    let role = panel.role("Programming", &[], &[], &[(mine, &["station.programming"])]).await;
    let (_, token) = panel.user("programmer", &[role]).await;

    let schedule: Uuid = sqlx::query_scalar(
        "INSERT INTO station_schedules(station_id,day_of_week,start_time,end_time,source_type) VALUES($1,1,'08:00','09:00','station_library') RETURNING id",
    )
    .bind(other)
    .fetch_one(&pool)
    .await
    .unwrap();
    let event: Uuid = sqlx::query_scalar(
        "INSERT INTO station_schedule_events(station_id,start_date,start_time,end_time,source_type) VALUES($1,'2030-01-01','08:00','09:00','station_library') RETURNING id",
    )
    .bind(other)
    .fetch_one(&pool)
    .await
    .unwrap();
    let playlist = Uuid::new_v4();
    sqlx::query("INSERT INTO playlists(id,name,created_by) VALUES($1,'Any',(SELECT id FROM users WHERE username='admin'))")
        .bind(playlist)
        .execute(&pool)
        .await
        .unwrap();
    let weighted: Uuid =
        sqlx::query_scalar("INSERT INTO station_auto_fill_playlists(station_id,playlist_id,weight) VALUES($1,$2,5) RETURNING id")
            .bind(other)
            .bind(playlist)
            .fetch_one(&pool)
            .await
            .unwrap();

    let clock: Uuid = sqlx::query_scalar("INSERT INTO station_clocks(station_id,name) VALUES($1,'Theirs') RETURNING id")
        .bind(other)
        .fetch_one(&pool)
        .await
        .unwrap();
    let rotation: Uuid =
        sqlx::query_scalar("INSERT INTO station_rotations(station_id,playlist_id,pace) VALUES($1,$2,'songs') RETURNING id")
            .bind(other)
            .bind(playlist)
            .fetch_one(&pool)
            .await
            .unwrap();
    let holiday: Uuid =
        sqlx::query_scalar("INSERT INTO station_holidays(station_id,name,date) VALUES($1,'Theirs','2030-01-01') RETURNING id")
            .bind(other)
            .fetch_one(&pool)
            .await
            .unwrap();
    let clock_change = json!({"name": "Mine", "items": [{"source_type": "station_library"}]});
    let rotation_change = json!({"playlist_id": playlist, "pace": "songs", "every": 3});
    let foreign = json!({"source_type": "clock", "clock_id": clock});
    let refused = panel
        .call(&token, Method::PUT, &format!("/stations/{mine}/auto-fill"), Some(foreign))
        .await;
    assert_refused(&refused, 400, "CLOCK_INVALID");

    for (area, id, change) in [
        ("clocks", clock, clock_change),
        ("rotations", rotation, rotation_change),
        ("holidays", holiday, json!({"name": "Mine", "date": "2030-01-02"})),
        ("schedules", schedule, json!({"end_time": "10:00"})),
        ("schedule-events", event, json!({"end_time": "10:00"})),
        ("auto-fill/playlists", weighted, json!({"weight": 9})),
    ] {
        let path = format!("/stations/{mine}/{area}/{id}");
        let changed = panel.call(&token, Method::PUT, &path, Some(change.clone())).await;
        assert_refused(&changed, 404, "NOT_FOUND");
        assert_refused(&panel.call(&token, Method::DELETE, &path, None).await, 404, "NOT_FOUND");
        // On its own station the entry is still there and can be changed.
        let path = format!("/stations/{other}/{area}/{id}");
        let changed = panel.call(&panel.admin, Method::PUT, &path, Some(change)).await;
        assert_eq!(changed.status_code(), 200, "{}", changed.text());
        assert_eq!(panel.call(&panel.admin, Method::DELETE, &path, None).await.status_code(), 204);
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn seeing_a_station_does_not_allow_changing_its_program(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let station = panel.station(&panel.admin, "Mine").await;
    let role = panel.role("Listener", &[], &[], &[(station, &["station.view"])]).await;
    let (_, token) = panel.user("listener", &[role]).await;
    for area in ["clocks", "rotations", "holidays"] {
        let path = format!("/stations/{station}/{area}");
        assert_eq!(panel.get(&token, &path).await.status_code(), 200);
        for (method, path) in [
            (Method::POST, path.clone()),
            (Method::PUT, format!("{path}/{station}")),
            (Method::DELETE, format!("{path}/{station}")),
        ] {
            assert_eq!(panel.call(&token, method, &path, Some(json!({}))).await.status_code(), 403);
        }
    }
    let order = format!("/stations/{station}/rotations/order");
    assert_eq!(panel.call(&token, Method::PUT, &order, Some(json!({}))).await.status_code(), 403);
}

fn upload(name: &str, field: &'static str, value: String) -> MultipartForm {
    let audio = Part::bytes(name.as_bytes().to_vec())
        .file_name(format!("{name}.mp3"))
        .mime_type("audio/mpeg");
    MultipartForm::new().add_text(field, value).add_part("file", audio)
}

#[sqlx::test(migrations = "./migrations")]
async fn songs_reach_and_reveal_only_stations_the_account_may_use(pool: PgPool) {
    let panel = Panel::new(pool.clone()).await;
    let mine = panel.station(&panel.admin, "Mine").await;
    let seen = panel.station(&panel.admin, "Seen").await;
    let hidden = panel.station(&panel.admin, "Hidden").await;
    let role = panel
        .role(
            "Editors",
            &["library.view", "library.edit"],
            &[],
            &[(mine, &["station.programming"]), (seen, &["station.view"])],
        )
        .await;
    let (_, token) = panel.user("editor", &[role]).await;
    let song: Uuid = sqlx::query_scalar("INSERT INTO songs(title,file_path) VALUES('Song','song.mp3') RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    let assign = format!("/songs/{song}/stations");

    // One forbidden station refuses the whole request.
    for (stations, status, code) in [([mine, hidden], 404, "NOT_FOUND"), ([mine, seen], 403, "PERMISSION_DENIED")] {
        let response = panel
            .call(&token, Method::POST, &assign, Some(json!({"station_ids": stations})))
            .await;
        assert_refused(&response, status, code);
    }
    let assigned: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM station_songs")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(assigned, 0);
    let response = panel
        .call(&token, Method::POST, &assign, Some(json!({"station_ids": [mine]})))
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());

    // The song is on all three stations now, the account sees two of them.
    let response = panel
        .call(&panel.admin, Method::POST, &assign, Some(json!({"station_ids": [seen, hidden]})))
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());
    let mut visible = vec![mine, seen];
    visible.sort();
    let stations_of = |song: &Value| {
        let mut ids: Vec<Uuid> = serde_json::from_value(song["station_ids"].clone()).unwrap();
        ids.sort();
        ids
    };
    let list: Value = panel.get(&token, "/songs").await.json();
    assert_eq!(stations_of(&list[0]), visible);
    let search: Value = panel.get(&token, "/songs/search?q=Song").await.json();
    assert_eq!(stations_of(&search["songs"][0]), visible);
    for path in [format!("/songs/{song}"), format!("/songs/{song}/details")] {
        assert_eq!(stations_of(&panel.get(&token, &path).await.json()), visible, "{path}");
    }
    let updated = panel
        .call(&token, Method::PUT, &format!("/songs/{song}"), Some(json!({"album": "New"})))
        .await;
    assert_eq!(stations_of(&updated.json()), visible);
    let full: Value = panel.get(&panel.admin, &format!("/songs/{song}")).await.json();
    assert_eq!(stations_of(&full).len(), 3);

    // Uploads name stations too.
    let send = |path: &'static str, form: MultipartForm| {
        let request = panel
            .server
            .post(path)
            .add_header("Authorization", format!("Bearer {token}"))
            .multipart(form);
        async move { request.await }
    };
    for path in ["/api/songs", "/api/uploads"] {
        let response = send(path, upload("refused", "station_ids", json!([hidden]).to_string())).await;
        assert_refused(&response, 404, "NOT_FOUND");
    }
    let response = send("/api/songs", upload("everywhere", "assign_to_all", "true".into())).await;
    assert_eq!(response.status_code(), 201, "{}", response.text());
    let created = id_of(&response.json::<Value>()["song"]);
    let stations: Vec<Uuid> = sqlx::query_scalar("SELECT station_id FROM station_songs WHERE song_id=$1")
        .bind(created)
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(stations, [mine], "all means all stations the account may program");
}

#[sqlx::test(migrations = "./migrations")]
async fn roles_are_validated_and_listed(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let station = panel.station(&panel.admin, "Radio").await;
    let playlist = panel.playlist(&panel.admin, "Hits").await;
    let staff = role_body("Staff", &["library.view"], &["station.reports"], &[(station, &["station.queue"])]);
    let role = panel
        .save_role(on_playlists(
            staff,
            &["playlist.view"],
            &[(playlist, &["playlist.songs", "playlist.edit"])],
        ))
        .await;
    panel.user("one", &[role]).await;
    panel.user("two", &[role, role]).await;

    let roles: Value = panel.get(&panel.admin, "/roles").await.json();
    assert_eq!(
        roles,
        json!([{
            "id": role,
            "name": "Staff",
            "description": "",
            "permissions": ["library.view"],
            "all_stations_permissions": ["station.reports"],
            "stations": [{"station_id": station, "permissions": ["station.queue"]}],
            "all_playlists_permissions": ["playlist.view"],
            "playlists": [{"playlist_id": playlist, "permissions": ["playlist.edit", "playlist.songs"]}],
            "user_count": 2,
        }])
    );
    let second = panel.role("Second", &[], &[], &[]).await;
    let second = format!("/roles/{second}");
    let stranger = Uuid::new_v4();
    for (body, status, code) in [
        (role_body("Staff", &[], &[], &[]), 409, "ROLE_NAME_TAKEN"),
        (role_body("  ", &[], &[], &[]), 400, "ROLE_NAME_INVALID"),
        (role_body("X", &["everything"], &[], &[]), 400, "PERMISSION_UNKNOWN"),
        (role_body("X", &[], &[], &[(stranger, &["station.view"])]), 404, "NOT_FOUND"),
        (
            on_playlists(role_body("X", &[], &[], &[]), &["station.view"], &[]),
            400,
            "PERMISSION_UNKNOWN",
        ),
        (
            on_playlists(role_body("X", &[], &[], &[]), &[], &[(stranger, &["playlist.view"])]),
            404,
            "NOT_FOUND",
        ),
    ] {
        let created = panel.call(&panel.admin, Method::POST, "/roles", Some(body.clone())).await;
        assert_refused(&created, status, code);
        assert_refused(&panel.call(&panel.admin, Method::PUT, &second, Some(body)).await, status, code);
    }
    let missing = format!("/roles/{stranger}");
    let body = Some(role_body("Y", &[], &[], &[]));
    assert_refused(&panel.call(&panel.admin, Method::PUT, &missing, body).await, 404, "NOT_FOUND");
    assert_refused(&panel.call(&panel.admin, Method::DELETE, &missing, None).await, 404, "NOT_FOUND");
}

#[sqlx::test(migrations = "./migrations")]
async fn only_administrators_have_scripts_read_once(pool: PgPool) {
    let panel = Panel::new(pool.clone()).await;
    let station = panel.station(&panel.admin, "Mine").await;
    let role = panel.role("Queue", &[], &[], &[(station, &["station.queue"])]).await;
    let (_, editor) = panel.user("editor", &[role]).await;
    let key = panel
        .call(&panel.admin, Method::POST, "/api-keys", Some(json!({"name": "All"})))
        .await;
    let key = key.json::<Value>()["key"].as_str().unwrap().to_owned();
    // The owner of a station has every permission on it, but not on the server.
    let (owner_id, owner) = panel.user("owner", &[]).await;
    sqlx::query("UPDATE stations SET created_by = $1")
        .bind(owner_id)
        .execute(&pool)
        .await
        .unwrap();

    let path = format!("/stations/{station}/tts/blocks");
    for (who, token, scripts) in [
        ("editor", &editor, 403),
        ("owner", &owner, 403),
        ("token of an administrator", &key, 403),
        ("administrator", &panel.admin, 201),
    ] {
        for (kind, content, expected) in [("handlebars", "Hello", 201), ("python", "print(1)", scripts)] {
            let body = json!({"one_off": {"kind": kind, "content": content, "language": "en"}});
            let answer = panel.call(token, Method::POST, &path, Some(body)).await;
            assert_eq!(answer.status_code(), expected, "{who}, {kind}: {}", answer.text());
        }
    }
    let scripts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tts_templates WHERE kind = 'python'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(scripts, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn sockets_show_and_control_only_permitted_stations(pool: PgPool) {
    let panel = Panel::new(pool.clone()).await;
    let mine = panel.station(&panel.admin, "Mine").await;
    let other = panel.station(&panel.admin, "Other").await;
    let role = panel.role("Queue", &[], &[], &[(mine, &["station.queue"])]).await;
    let (_, token) = panel.user("dj", &[role]).await;

    panel.set_listeners(other, 40).await;
    panel.set_listeners(mine, 1).await;
    let mut socket = panel.socket(&token).await;
    let snapshot = next_message(&mut socket).await;
    assert_eq!(snapshot["station_id"], mine.to_string());
    panel.set_listeners(other, 41).await;
    panel.set_listeners(mine, 2).await;
    let update = next_message(&mut socket).await;
    assert_eq!(
        (&update["station_id"], &update["listeners"]),
        (&json!(mine), &json!(2)),
        "no counts of foreign stations"
    );

    // A foreign station answers like a missing one, whatever the command.
    for station in [other.to_string(), "other".into(), Uuid::new_v4().to_string()] {
        for command in ["subscribe", "skip", "play", "pause"] {
            socket.send_json(&json!({"type": command, "station_id": station})).await;
            assert_eq!(
                next_message(&mut socket).await,
                json!({"type": "error", "code": "NOT_FOUND", "data": "unknown station"}),
                "{command}"
            );
        }
    }
    for command in ["play", "pause"] {
        socket.send_json(&json!({"type": command, "station_id": mine})).await;
        let refused = next_message(&mut socket).await;
        assert_eq!(refused["code"], "PERMISSION_DENIED", "{command}");
        assert_eq!(refused["station_id"], mine.to_string());
    }
    let started: bool = sqlx::query_scalar("SELECT bool_or(is_started) FROM stations")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!started);
    let mut recorded: Vec<(String, i16, Option<String>)> = Vec::new();
    for _ in 0..200 {
        recorded = sqlx::query_as("SELECT path, status, error_code FROM audit_log WHERE username = 'dj' AND station_id = $1 ORDER BY id")
            .bind(mine)
            .fetch_all(&pool)
            .await
            .unwrap();
        if recorded.len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let refused = |command| {
        let path = format!("/api/stations/{mine}/stream/{command}");
        (path, 403, Some("PERMISSION_DENIED".to_owned()))
    };
    assert_eq!(recorded, [refused("play"), refused("pause")]);

    // Nothing plays, so an allowed skip is silent and the subscription answers next.
    socket.send_json(&json!({"type": "skip", "station_id": mine})).await;
    socket.send_json(&json!({"type": "subscribe", "station_id": "mine"})).await;
    let status = next_message(&mut socket).await;
    assert_eq!((&status["type"], &status["station_id"]), (&json!("status"), &json!(mine)));
}

#[sqlx::test(migrations = "./migrations")]
async fn changed_roles_reach_open_sockets(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let first = panel.station(&panel.admin, "First").await;
    let second = panel.station(&panel.admin, "Second").await;
    let role = panel.role("Viewer", &[], &[], &[(first, &["station.view"])]).await;
    let (_, token) = panel.user("viewer", &[role]).await;
    let mut socket = panel.socket(&token).await;
    socket.send_json(&json!({"type": "subscribe", "station_id": first})).await;
    next_of_type(&mut socket, "queue_update").await;
    panel.set_listeners(second, 5).await;

    // The grant moves from the first station to the second.
    let body = role_body("Viewer", &[], &[], &[(second, &["station.view"])]);
    let changed = panel.call(&panel.admin, Method::PUT, &format!("/roles/{role}"), Some(body)).await;
    assert_eq!(changed.status_code(), 200, "{}", changed.text());

    // The subscription ends and the counts of the new station arrive, in any order.
    let mut messages = [next_message(&mut socket).await, next_message(&mut socket).await];
    messages.sort_by_key(|message| message["type"].as_str().unwrap().to_owned());
    assert_eq!(messages[0]["code"], "NOT_FOUND");
    assert_eq!(messages[0]["station_id"], first.to_string());
    assert_eq!(messages[1]["type"], "listeners");
    assert_eq!(messages[1]["station_id"], second.to_string());

    socket.send_json(&json!({"type": "subscribe", "station_id": second})).await;
    assert_eq!(next_of_type(&mut socket, "queue_update").await["station_id"], second.to_string());
}

#[sqlx::test(migrations = "./migrations")]
async fn sockets_close_when_the_account_is_signed_out_or_changed(pool: PgPool) {
    let panel = Panel::new(pool).await;
    for (username, change) in [
        ("disabled", json!({"is_active": false})),
        ("password", json!({"password": "another-password"})),
        ("promoted", json!({"role": "admin"})),
    ] {
        let (user, token) = panel.user(username, &[]).await;
        let socket = panel.socket(&token).await;
        let changed = panel.call(&panel.admin, Method::PUT, &format!("/users/{user}"), Some(change)).await;
        assert_eq!(changed.status_code(), 200, "{}", changed.text());
        wait_for_close(socket).await;
    }

    let (_, token) = panel.user("everywhere", &[]).await;
    let socket = panel.socket(&token).await;
    panel.call(&token, Method::POST, "/account/sign-out-everywhere", None).await;
    wait_for_close(socket).await;
    // The old token does not open a new one.
    let mut socket = panel.server.get_websocket("/api/ws").await.into_websocket().await;
    socket.send_json(&json!({"type": "auth", "token": token})).await;
    assert_eq!(next_message(&mut socket).await["code"], "UNAUTHORIZED");
}

#[sqlx::test(migrations = "./migrations")]
async fn uses_of_a_playlist_name_only_stations_the_account_may_see(pool: PgPool) {
    let panel = Panel::new(pool.clone()).await;
    let seen = panel.station(&panel.admin, "Seen").await;
    let hidden = panel.station(&panel.admin, "Hidden").await;
    let secret = panel.station(&panel.admin, "Secret").await;
    let guests = role_body("Guests", &["library.view"], &[], &[(seen, &["station.view"])]);
    let role = panel.save_role(on_playlists(guests, &["playlist.view"], &[])).await;
    let (_, token) = panel.user("guest", &[role]).await;
    let created = panel
        .call(&panel.admin, Method::POST, "/playlists", Some(json!({"name": "Hits"})))
        .await;
    let playlist = id_of(&created.json());
    let path = format!("/playlists/{playlist}/usage");

    let unused = panel.get(&token, &path).await;
    assert_eq!(unused.json::<Value>(), json!({"uses": [], "hidden_stations": 0}));

    sqlx::query("INSERT INTO tts_templates (name, kind, content) VALUES ('Weather', 'handlebars', 'Sunny')")
        .execute(&pool)
        .await
        .unwrap();
    let rotation =
        "INSERT INTO station_rotations (station_id, playlist_id, name, pace) VALUES ($1::uuid, $2::uuid, 'New releases', 'songs')";
    let schedule = "INSERT INTO station_schedules (station_id, playlist_id, day_of_week, start_time, end_time)
         VALUES ($1::uuid, $2::uuid, 2, '06:00', '09:00')";
    let everything = [
        rotation,
        schedule,
        "INSERT INTO station_schedule_events (station_id, playlist_id, start_date, start_time, end_time)
         VALUES ($1::uuid, $2::uuid, '2030-05-01', '18:00', '19:00')",
        "INSERT INTO station_auto_fill_playlists (station_id, playlist_id) VALUES ($1::uuid, $2::uuid)",
        "INSERT INTO station_emergency (station_id, playlist_id) VALUES ($1::uuid, $2::uuid)
         ON CONFLICT (station_id) DO UPDATE SET playlist_id = EXCLUDED.playlist_id",
        "WITH clock AS (INSERT INTO station_clocks (station_id, name) VALUES ($1::uuid, 'Morning') RETURNING id)
         INSERT INTO station_clock_items (clock_id, position, source_type, playlist_id) SELECT id, 0, 'playlist', $2::uuid FROM clock",
        "INSERT INTO station_tts_rules (station_id, template_id, trigger, placement, playlist_id)
         SELECT $1::uuid, id, 'playlist_start', 'before', $2::uuid FROM tts_templates WHERE name = 'Weather'",
        "WITH jingles AS (INSERT INTO station_jingle_sets (station_id, name) VALUES ($1::uuid, 'Idents') RETURNING id)
         INSERT INTO station_jingle_rules (station_id, set_id, name, trigger, placement, playlist_id)
         SELECT $1::uuid, id, 'After hits', 'song', 'after', $2::uuid FROM jingles",
    ];
    let uses = everything.map(|statement| (seen, statement)).into_iter();
    for (station, statement) in uses.chain([(hidden, rotation), (hidden, schedule), (secret, schedule)]) {
        sqlx::query(statement).bind(station).bind(playlist).execute(&pool).await.unwrap();
    }

    let usage = panel.get(&token, &path).await;
    assert_eq!(usage.status_code(), 200, "{}", usage.text());
    assert!(!usage.text().contains("Hidden") && !usage.text().contains(&hidden.to_string()));
    let usage: Value = usage.json();
    assert_eq!(usage["hidden_stations"], 2, "stations are counted, not uses");
    let used = |kind: &str, name: &str, day_of_week: Option<i16>, deleted: bool| json!({"kind": kind, "name": name, "day_of_week": day_of_week, "station_id": seen, "station_name": "Seen", "deleted": deleted});
    let expected = [
        used("jingle_rule", "After hits", None, true),
        used("rotation", "New releases", None, true),
        used("tts_rule", "Weather", None, true),
        used("auto_dj", "", None, false),
        used("clock", "Morning", None, false),
        used("emergency", "", None, false),
        used("schedule", "06:00-09:00", Some(2), false),
        used("schedule_event", "2030-05-01 18:00", None, false),
    ];
    assert_eq!(usage["uses"], json!(expected));

    let all: Value = panel.get(&panel.admin, &path).await.json();
    assert_eq!((all["uses"].as_array().unwrap().len(), &all["hidden_stations"]), (11, &json!(0)));

    // It is a warning, not an obstacle.
    let deleted = panel
        .call(&panel.admin, Method::DELETE, &format!("/playlists/{playlist}"), None)
        .await;
    assert!(deleted.status_code().is_success(), "{}", deleted.text());
    assert_refused(&panel.get(&token, &path).await, 404, "NOT_FOUND");
}

#[sqlx::test(migrations = "./migrations")]
async fn recording_a_playlist_needs_the_permission_on_every_station_that_plays_it(pool: PgPool) {
    let panel = Panel::new(pool.clone()).await;
    let mine = panel.station(&panel.admin, "Mine").await;
    let other = panel.station(&panel.admin, "Other").await;
    let role = async |name: &str, grants: &[(Uuid, &[&str])]| {
        let role = role_body(name, &["library.view", "playlists.create"], &[], grants);
        panel.save_role(on_playlists(role, &["playlist.edit"], &[])).await
    };
    let editors = role("Editor", &[(other, &["station.view"])]).await;
    let (_, editor) = panel.user("editor", &[editors]).await;
    let role = role("Producer", &[(mine, &["station.recordings"]), (other, &["station.view"])]).await;
    let (_, producer) = panel.user("producer", &[role]).await;
    let created = panel
        .call(
            &panel.admin,
            Method::POST,
            "/api-keys",
            Some(json!({"name": "Mine only", "station_ids": [mine]})),
        )
        .await;
    let limited = created.json::<Value>()["key"].as_str().unwrap().to_owned();

    let create = async |token: &str, body: Value| panel.call(token, Method::POST, "/playlists", Some(body)).await;
    for field in ["record", "tracklist"] {
        assert_refused(
            &create(&editor, json!({"name": "Refused", field: true})).await,
            403,
            "PERMISSION_DENIED",
        );
    }
    let off = json!({"name": "Off", "record": false, "record_clean": false, "record_format": "mp3", "record_bitrate_kbps": 192,
        "tracklist": false});
    assert_eq!(create(&editor, off).await.status_code(), 201);
    let created = create(&producer, json!({"name": "Evening", "record": true})).await;
    assert_eq!(created.status_code(), 201, "{}", created.text());
    let path = format!("/playlists/{}", id_of(&created.json()));
    let playlist = id_of(&created.json());
    let update = async |token: &str, body: Value| panel.call(token, Method::PUT, &path, Some(body)).await;
    let same = json!({"name": "Evening", "record": true, "record_clean": false, "record_format": "mp3", "record_bitrate_kbps": 192,
        "tracklist": false});
    let changes = [
        ("record", json!(false)),
        ("record_clean", json!(true)),
        ("record_format", json!("flac")),
        ("record_bitrate_kbps", json!(128)),
        ("tracklist", json!(true)),
    ];
    let refused = async |token: &str, when: &str| {
        for (field, value) in &changes {
            let mut body = same.clone();
            body["name"] = "Changed".into();
            body[*field] = value.clone();
            let answer = update(token, body).await;
            assert_eq!(answer.status_code(), 403, "{when}, {field}: {}", answer.text());
            assert_eq!(answer.json::<Value>()["code"], "PERMISSION_DENIED");
        }
        let saved: Value = panel.get(&panel.admin, &path).await.json();
        assert_eq!((&saved["name"], &saved["record"]), (&json!("Evening"), &json!(true)), "{when}");
        // As the edit dialog does.
        assert_eq!(update(token, same.clone()).await.status_code(), 200, "{when}");
    };
    // Switches something on and off again.
    let allowed = async |token: &str, when: &str| {
        for tracklist in [true, false] {
            let answer = update(token, json!({"tracklist": tracklist})).await;
            assert_eq!(answer.status_code(), 200, "{when}: {}", answer.text());
            assert_eq!(answer.json::<Value>()["tracklist"], tracklist);
        }
    };

    refused(&editor, "unused, no station").await;
    allowed(&producer, "unused, one station").await;
    allowed(&limited, "unused, a token for one station").await;

    let rotation = "INSERT INTO station_rotations (station_id, playlist_id, name, pace) VALUES ($1, $2, 'Shows', 'songs')";
    sqlx::query(rotation).bind(mine).bind(playlist).execute(&pool).await.unwrap();
    refused(&editor, "used by a station out of reach").await;
    allowed(&producer, "used by the own station").await;
    allowed(&limited, "used by the station of the token").await;

    sqlx::query(rotation).bind(other).bind(playlist).execute(&pool).await.unwrap();
    refused(&producer, "used by another station, too").await;
    refused(&limited, "used by a station the token does not see").await;
    allowed(&panel.admin, "administrator").await;

    sqlx::query("DELETE FROM station_rotations WHERE station_id = $1")
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
    let queued: Uuid = sqlx::query_scalar("INSERT INTO station_queue (station_id, origin_playlist_id) VALUES ($1, $2) RETURNING id")
        .bind(other)
        .bind(playlist)
        .fetch_one(&pool)
        .await
        .unwrap();
    refused(&producer, "queued on another station").await;
    sqlx::query("UPDATE stations SET consumed_queue_item_ids = ARRAY[$2] WHERE id = $1")
        .bind(other)
        .bind(queued)
        .execute(&pool)
        .await
        .unwrap();
    allowed(&producer, "played on another station").await;
}

#[sqlx::test(migrations = "./migrations")]
async fn covers_and_tags_need_the_right_to_edit_the_library(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let song = Uuid::new_v4();
    let (cover, tags) = (format!("/songs/{song}/cover"), format!("/songs/{song}/tags"));
    for (name, permissions, status, code) in [
        ("viewer", &["library.view"][..], 403, "PERMISSION_DENIED"),
        // Removing a cover does not delete a song.
        ("editor", &["library.view", "library.edit"][..], 404, "NOT_FOUND"),
    ] {
        let role = panel.role(name, permissions, &[], &[]).await;
        let (_, token) = panel.user(name, &[role]).await;
        assert_refused(&panel.call(&token, Method::DELETE, &cover, None).await, status, code);
        assert_refused(&panel.call(&token, Method::POST, &tags, None).await, status, code);
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn a_playlist_grant_opens_only_that_playlist(pool: PgPool) {
    let panel = Panel::new(pool.clone()).await;
    let mine = panel.playlist(&panel.admin, "Mine").await;
    let other = panel.playlist(&panel.admin, "Other").await;
    let songs: Vec<Uuid> = sqlx::query_scalar("INSERT INTO songs(title,file_path) VALUES('One','1.mp3'),('Two','2.mp3') RETURNING id")
        .fetch_all(&pool)
        .await
        .unwrap();
    let path = format!("/playlists/{mine}");
    let requests = [
        ("playlist.view", Method::GET, String::new(), None),
        ("playlist.view", Method::GET, "/songs".into(), None),
        ("playlist.view", Method::GET, "/usage".into(), None),
        ("playlist.songs", Method::POST, "/songs".into(), Some(json!({"song_ids": songs}))),
        (
            "playlist.songs",
            Method::PUT,
            "/songs/reorder".into(),
            Some(json!({"song_ids": [songs[1], songs[0]]})),
        ),
        (
            "playlist.songs",
            Method::PUT,
            "/songs/sort".into(),
            Some(json!({"by": "file_name", "order": "asc"})),
        ),
        ("playlist.songs", Method::DELETE, format!("/songs/{}", songs[0]), None),
        (
            "playlist.songs",
            Method::DELETE,
            "/songs/batch".into(),
            Some(json!({"song_ids": [songs[1]]})),
        ),
        ("playlist.edit", Method::PUT, String::new(), Some(json!({"description": "New"}))),
        ("playlist.delete", Method::DELETE, String::new(), None),
    ];
    for granted in ["playlist.view", "playlist.songs", "playlist.edit", "playlist.delete"] {
        let role = role_body(granted, &[], &[], &[]);
        let role = panel.save_role(on_playlists(role, &[], &[(mine, &[granted])])).await;
        let (_, token) = panel.user(granted, &[role]).await;
        let me: Value = panel.get(&token, "/auth/me").await.json();
        assert_eq!(me["permissions"]["playlists"][mine.to_string()][0], "playlist.view", "{granted}");
        assert_eq!(panel.playlists(&token).await, ["Mine"], "{granted}");
        for (needed, method, rest, body) in &requests {
            let answer = panel.call(&token, method.clone(), &format!("{path}{rest}"), body.clone()).await;
            if [granted, "playlist.view"].contains(needed) {
                assert!(answer.status_code().is_success(), "{granted}: {method} {rest}: {}", answer.text());
            } else {
                assert_refused(&answer, 403, "PERMISSION_DENIED");
            }
            // By id and by slug alike, as if it did not exist.
            for hidden in [other.to_string(), "other".into(), "missing".into()] {
                let answer = panel
                    .call(&token, method.clone(), &format!("/playlists/{hidden}{rest}"), body.clone())
                    .await;
                assert_refused(&answer, 404, "NOT_FOUND");
            }
        }
        let created = panel.call(&token, Method::POST, "/playlists", Some(json!({"name": "New"}))).await;
        assert_refused(&created, 403, "PERMISSION_DENIED");
    }
    assert_eq!(panel.playlists(&panel.admin).await, ["Other"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn whoever_creates_playlists_manages_only_these(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let foreign = panel.playlist(&panel.admin, "Foreign").await;
    let role = panel.role("Author", &["playlists.create"], &[], &[]).await;
    let (user, author) = panel.user("author", &[role]).await;
    assert!(panel.playlists(&author).await.is_empty());
    let own = panel.playlist(&author, "Own").await;
    assert_eq!(panel.playlists(&author).await, ["Own"]);
    let rename = async |playlist: Uuid| {
        let body = Some(json!({"description": "Changed"}));
        panel.call(&author, Method::PUT, &format!("/playlists/{playlist}"), body).await
    };
    assert_eq!(rename(own).await.status_code(), 200);
    assert_refused(&rename(foreign).await, 404, "NOT_FOUND");

    // A token of the account reaches the same playlists.
    let key = json!({"name": "Playlists", "scopes": ["playlists:write"]});
    let key: Value = panel.call(&author, Method::POST, "/api-keys", Some(key)).await.json();
    assert_eq!(panel.playlists(key["key"].as_str().unwrap()).await, ["Own"]);

    // What was made in the past is no way back in.
    let body = json!({"role_ids": []});
    let changed = panel.call(&panel.admin, Method::PUT, &format!("/users/{user}"), Some(body)).await;
    assert_eq!(changed.status_code(), 200, "{}", changed.text());
    assert!(panel.playlists(&author).await.is_empty());
    assert_refused(&rename(own).await, 404, "NOT_FOUND");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_hidden_playlist_does_not_stand_in_front_of_one_with_the_same_slug(pool: PgPool) {
    let panel = Panel::new(pool).await;
    panel.playlist(&panel.admin, "Hits").await;
    let second = panel.playlist(&panel.admin, "Hits").await;
    let role = role_body("Editor", &[], &[], &[]);
    let role = panel.save_role(on_playlists(role, &[], &[(second, &["playlist.edit"])])).await;
    let (_, token) = panel.user("editor", &[role]).await;

    assert_eq!(id_of(&panel.get(&token, "/playlists/hits").await.json()), second);
    let changed = panel
        .call(&token, Method::PUT, "/playlists/hits", Some(json!({"description": "Second"})))
        .await;
    assert_eq!(id_of(&changed.json()), second);
}

#[sqlx::test(migrations = "./migrations")]
async fn only_visible_playlists_can_be_put_on_air(pool: PgPool) {
    let panel = Panel::new(pool.clone()).await;
    let station = panel.station(&panel.admin, "Radio").await;
    let visible = panel.playlist(&panel.admin, "Visible").await;
    let hidden = panel.playlist(&panel.admin, "Hidden").await;
    let staff: &[(Uuid, &[&str])] = &[(station, &["station.programming", "station.settings", "station.queue"])];
    let role = on_playlists(role_body("Staff", &[], &[], staff), &[], &[(visible, &["playlist.view"])]);
    let role = panel.save_role(role).await;
    let (_, token) = panel.user("staff", &[role]).await;
    let template: Uuid =
        sqlx::query_scalar("INSERT INTO tts_templates (name, kind, content) VALUES ('Weather', 'handlebars', 'Sunny') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let set = json!({"name": "Idents", "playback_order": "shuffle", "show_title": false, "keep_in_recordings": false});
    let set = panel
        .call(&panel.admin, Method::POST, &format!("/stations/{station}/jingles/sets"), Some(set))
        .await;
    let set = id_of(&set.json());

    let rule = |playlist: Uuid| json!({"trigger": "playlist_start", "placement": "before", "playlist_id": playlist});
    // What to send, what it creates, and whether another request can change that.
    type Body<'a> = Box<dyn Fn(Uuid) -> Value + 'a>;
    let requests: Vec<(Method, &str, bool, Body)> = vec![
        (
            Method::POST,
            "schedules",
            true,
            Box::new(
                |id| json!({"day_of_week": 1, "start_time": "06:00", "end_time": "09:00", "source_type": "playlist", "playlist_id": id}),
            ),
        ),
        (
            Method::POST,
            "schedule-events",
            true,
            Box::new(
                |id| json!({"start_date": "2030-05-01", "start_time": "18:00", "end_time": "19:00", "source_type": "playlist", "playlist_id": id}),
            ),
        ),
        (
            Method::PUT,
            "auto-fill",
            false,
            Box::new(|id| json!({"source_type": "playlist", "source_playlist_id": id})),
        ),
        (
            Method::POST,
            "auto-fill/playlists",
            false,
            Box::new(|id| json!({"playlist_id": id, "weight": 1})),
        ),
        (
            Method::POST,
            "rotations",
            true,
            Box::new(|id| json!({"name": "", "playlist_id": id, "pace": "songs", "every": 4, "mode": "shuffle"})),
        ),
        (
            Method::POST,
            "clocks",
            true,
            Box::new(|id| json!({"name": id.to_string(), "items": [{"source_type": "playlist", "playlist_id": id}]})),
        ),
        (
            Method::POST,
            "tts/rules",
            true,
            Box::new(|id| {
                let mut body = rule(id);
                body["template_id"] = json!(template);
                body
            }),
        ),
        (
            Method::POST,
            "jingles/rules",
            true,
            Box::new(|id| {
                let mut body = rule(id);
                body["set_id"] = json!(set);
                body
            }),
        ),
        (
            Method::PUT,
            "emergency",
            false,
            Box::new(|id| json!({"enabled": true, "playlist_id": id, "after_seconds": 10})),
        ),
        (
            Method::POST,
            "queue",
            false,
            Box::new(|id| json!({"song_ids": [], "playlist_id": id})),
        ),
    ];
    let to_queue = |playlist: Uuid| format!("/playlists/{playlist}/add-to-queue/{station}");
    let mut kept = Vec::new();
    for (method, area, changes, body) in &requests {
        let path = format!("/stations/{station}/{area}");
        for playlist in [hidden, Uuid::new_v4()] {
            let answer = panel.call(&token, method.clone(), &path, Some(body(playlist))).await;
            assert_refused(&answer, 404, "NOT_FOUND");
        }
        let answer = panel.call(&token, method.clone(), &path, Some(body(visible))).await;
        assert!(answer.status_code().is_success(), "{area}: {}", answer.text());
        if *changes {
            let entry = format!("{path}/{}", id_of(&answer.json()));
            let answer = panel.call(&token, Method::PUT, &entry, Some(body(hidden))).await;
            assert_refused(&answer, 404, "NOT_FOUND");
            kept.push((entry, body));
        }
    }
    assert_refused(&panel.call(&token, Method::POST, &to_queue(hidden), None).await, 404, "NOT_FOUND");
    assert_eq!(panel.call(&token, Method::POST, &to_queue(visible), None).await.status_code(), 201);

    // What an administrator put there can be changed without taking it away.
    for (entry, body) in kept {
        for who in [&panel.admin, &token] {
            let answer = panel.call(who, Method::PUT, &entry, Some(body(hidden))).await;
            assert_eq!(answer.status_code(), 200, "{entry}: {}", answer.text());
        }
    }
    assert_refused(&panel.get(&token, &format!("/playlists/{hidden}")).await, 404, "NOT_FOUND");
}

/// Accounts must be able to do after the update what they could do before.
#[sqlx::test(migrations = false)]
async fn roles_keep_their_playlists_in_the_update(pool: PgPool) {
    use sqlx::migrate::Migrator;
    let all = &surcast_backend::db::MIGRATIONS;
    let old = Migrator {
        migrations: all.iter().filter(|migration| migration.version < 32).cloned().collect(),
        ..Migrator::DEFAULT
    };
    old.run(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO roles (name, permissions) VALUES ('Nobody', '{}'), ('Uploader', '{stations.create}'),
            ('Guest', '{library.view}'), ('Editor', '{library.view,playlists.edit}'), ('Script', '{playlists.edit}')",
    )
    .execute(&pool)
    .await
    .unwrap();
    all.run(&pool).await.unwrap();

    let roles: Vec<(String, Vec<String>, Vec<String>)> =
        sqlx::query_as("SELECT name, permissions, all_playlists_permissions FROM roles ORDER BY name")
            .fetch_all(&pool)
            .await
            .unwrap();
    let texts = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<_>>();
    let everything = ["playlist.delete", "playlist.edit", "playlist.songs", "playlist.view"];
    assert_eq!(
        roles,
        [
            ("Editor", &["library.view", "playlists.create"][..], &everything[..]),
            ("Guest", &["library.view"], &["playlist.view"]),
            ("Nobody", &[], &[]),
            ("Script", &["playlists.create"], &everything),
            ("Uploader", &["stations.create"], &[]),
        ]
        .map(|(name, permissions, playlists)| (name.to_owned(), texts(permissions), texts(playlists)))
    );
}
