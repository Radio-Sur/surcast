mod api_common;

use axum_test::TestServer;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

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

#[sqlx::test(migrations = "./migrations")]
async fn test_create_api_key_returns_201(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let resp = server
        .post("/api/api-keys")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Test Key"}))
        .await;
    assert_eq!(resp.status_code(), 201);
    let body = resp.json::<serde_json::Value>();
    assert_eq!(body["name"].as_str().unwrap(), "Test Key");
    assert!(body["key"].as_str().unwrap().starts_with("sur_"));
    assert!(!body["id"].as_str().unwrap().is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_list_api_keys_returns_200(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    server
        .post("/api/api-keys")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Key 1"}))
        .await;

    let resp = server
        .get("/api/api-keys")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    let list = resp.json::<Vec<serde_json::Value>>();
    assert!(!list.is_empty());
    assert_eq!(list[0]["name"].as_str().unwrap(), "Key 1");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_deactivate_api_key_returns_200(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let create_resp = server
        .post("/api/api-keys")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Deactivate Me"}))
        .await;
    let key_id: Uuid = create_resp.json::<serde_json::Value>()["id"].as_str().unwrap().parse().unwrap();

    let resp = server
        .put(&format!("/api/api-keys/{key_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"is_active": false}))
        .await;
    assert_eq!(resp.status_code(), 200);
    assert!(!resp.json::<serde_json::Value>()["is_active"].as_bool().unwrap());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_delete_api_key_returns_204(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let create_resp = server
        .post("/api/api-keys")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Delete Me"}))
        .await;
    let key_id: Uuid = create_resp.json::<serde_json::Value>()["id"].as_str().unwrap().parse().unwrap();

    let resp = server
        .delete(&format!("/api/api-keys/{key_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 204);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_use_api_key_for_auth(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let create_resp = server
        .post("/api/api-keys")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Auth Test Key"}))
        .await;
    let api_key = create_resp.json::<serde_json::Value>()["key"].as_str().unwrap().to_string();

    let resp = server
        .get("/api/stations")
        .add_header("Authorization", &format!("Bearer {api_key}"))
        .await;
    assert_eq!(resp.status_code(), 200);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_key_acts_with_the_permissions_of_its_account(pool: PgPool) {
    let (server, admin) = setup_auth(pool.clone()).await;
    let as_admin = format!("Bearer {admin}");
    for name in ["Mine", "Other"] {
        server
            .post("/api/stations")
            .add_header("Authorization", &as_admin)
            .json(&json!({"name": name}))
            .await
            .assert_status(axum::http::StatusCode::CREATED);
    }
    let station: Uuid = sqlx::query_scalar("SELECT id FROM stations WHERE slug='mine'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let role: serde_json::Value = server
        .post("/api/roles")
        .add_header("Authorization", &as_admin)
        .json(&json!({
            "name": "Viewer",
            "permissions": [],
            "all_stations_permissions": [], "all_playlists_permissions": [], "playlists": [],
            "stations": [{"station_id": station, "permissions": ["station.view"]}],
        }))
        .await
        .json();
    let user: serde_json::Value = server
        .post("/api/users")
        .add_header("Authorization", &as_admin)
        .json(&json!({"username": "viewer", "password": "safe-password", "role": "user", "role_ids": [role["id"]]}))
        .await
        .json();
    let login: serde_json::Value = server
        .post("/api/auth/login")
        .json(&json!({"username": "viewer", "password": "safe-password"}))
        .await
        .json();
    let key: serde_json::Value = server
        .post("/api/api-keys")
        .add_header("Authorization", format!("Bearer {}", login["access_token"].as_str().unwrap()))
        .json(&json!({"name": "Script"}))
        .await
        .json();
    let key = format!("Bearer {}", key["key"].as_str().unwrap());

    let stations: Vec<serde_json::Value> = server.get("/api/stations").add_header("Authorization", &key).await.json();
    assert_eq!(stations.len(), 1);
    assert_eq!(stations[0]["id"], station.to_string());
    for (path, status) in [
        ("/api/stations/mine", 200),
        ("/api/stations/other", 404),
        ("/api/songs", 403),
        ("/api/users", 403),
    ] {
        let response = server.get(path).add_header("Authorization", &key).await;
        assert_eq!(response.status_code(), status, "{path}");
    }

    let path = format!("/api/users/{}", user["id"].as_str().unwrap());
    for (is_active, status) in [(false, 401), (true, 200)] {
        server
            .put(&path)
            .add_header("Authorization", &as_admin)
            .json(&json!({"is_active": is_active}))
            .await
            .assert_status_ok();
        let response = server.get("/api/stations").add_header("Authorization", &key).await;
        assert_eq!(response.status_code(), status, "active: {is_active}");
    }
}

struct Panel {
    server: TestServer,
    pool: PgPool,
    admin: String,
    /// Slugs `mine` and `other`.
    mine: Uuid,
    other: Uuid,
}

impl Panel {
    async fn new(pool: PgPool) -> Self {
        let (server, admin) = setup_auth(pool.clone()).await;
        let mut panel = Self {
            server,
            pool,
            admin,
            mine: Uuid::nil(),
            other: Uuid::nil(),
        };
        for name in ["Mine", "Other"] {
            let station = panel.send("POST", "/api/stations", &panel.admin, Some(json!({"name": name}))).await;
            let id = station.json::<serde_json::Value>()["id"].as_str().unwrap().parse().unwrap();
            if name == "Mine" {
                panel.mine = id;
            } else {
                panel.other = id;
            }
        }
        panel
    }

    async fn send(&self, method: &str, path: &str, token: &str, body: Option<serde_json::Value>) -> axum_test::TestResponse {
        let request = self
            .server
            .method(method.parse().unwrap(), path)
            .add_header("Authorization", format!("Bearer {token}"));
        match body {
            Some(body) => request.json(&body).await,
            None => request.await,
        }
    }

    /// The id and the secret of a new token.
    async fn token(&self, session: &str, body: serde_json::Value) -> (String, String) {
        let created = self.send("POST", "/api/api-keys", session, Some(body)).await;
        assert_eq!(created.status_code(), 201, "{}", created.text());
        let created: serde_json::Value = created.json();
        (created["id"].as_str().unwrap().into(), created["key"].as_str().unwrap().into())
    }

    /// An account whose role has these permissions on the station `mine`.
    /// Returns its session and the path of the role.
    async fn user(&self, permissions: &[&str]) -> (String, String) {
        let role = self
            .send("POST", "/api/roles", &self.admin, Some(self.role(permissions)))
            .await
            .json::<serde_json::Value>();
        let user = json!({"username": "ian", "password": "safe-password", "role": "user", "role_ids": [role["id"]]});
        assert_eq!(self.send("POST", "/api/users", &self.admin, Some(user)).await.status_code(), 201);
        let login = json!({"username": "ian", "password": "safe-password"});
        let login: serde_json::Value = self.server.post("/api/auth/login").json(&login).await.json();
        (
            login["access_token"].as_str().unwrap().into(),
            format!("/api/roles/{}", role["id"].as_str().unwrap()),
        )
    }

    fn role(&self, permissions: &[&str]) -> serde_json::Value {
        json!({"name": "Team", "permissions": [], "all_stations_permissions": [], "all_playlists_permissions": [], "playlists": [],
            "stations": [{"station_id": self.mine, "permissions": permissions}]})
    }

    async fn expect(&self, token: &str, cases: &[(&str, &str, u16, &str)]) {
        for (method, path, status, code) in cases {
            let body = (*method != "GET").then(|| json!({"song_ids": [], "description": "New"}));
            let answer = self.send(method, path, token, body).await;
            assert_eq!(answer.status_code(), *status, "{method} {path}: {}", answer.text());
            if !code.is_empty() {
                assert_eq!(answer.json::<serde_json::Value>()["code"], *code, "{method} {path}");
            }
        }
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn tokens_of_one_account_have_different_rights(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let (id, reader) = panel
        .token(&panel.admin, json!({"name": "Website", "scopes": ["metadata:read"]}))
        .await;
    let settings = json!({"name": "Settings", "scopes": ["stations:write", "library:read"]});
    let (settings_id, settings) = panel.token(&panel.admin, settings).await;

    let missing = "TOKEN_SCOPE_MISSING";
    panel
        .expect(
            &reader,
            &[
                ("GET", "/api/v1/stations", 200, ""),
                ("GET", "/api/v1/stations/mine/stream/status", 200, ""),
                ("PUT", "/api/v1/stations/mine", 403, missing),
                ("PUT", "/api/stations/mine", 403, missing),
                ("GET", "/api/v1/stations/mine/queue", 403, missing),
                ("GET", "/api/v1/songs", 403, missing),
                ("POST", "/api/v1/stations/mine/stream/stop", 403, missing),
            ],
        )
        .await;
    panel
        .expect(
            &settings,
            &[
                ("PUT", "/api/v1/stations/mine", 200, ""),
                ("GET", "/api/v1/stations", 200, ""),
                ("GET", "/api/v1/songs", 200, ""),
                ("GET", "/api/v1/stations/mine/queue", 403, missing),
                ("POST", "/api/v1/stations/mine/queue", 403, missing),
                // Routes without a scope, although the account is an administrator.
                ("GET", "/api/admin/icecast", 403, missing),
                ("GET", "/api/admin/tts/templates", 403, "TOKEN_NOT_ALLOWED"),
            ],
        )
        .await;
    let refused = panel.send("GET", "/api/v1/songs", &reader, None).await.text();
    assert!(refused.contains("library:read"), "the error names the scope: {refused}");

    // Narrowing, widening and switching off work at once.
    let path = format!("/api/api-keys/{settings_id}");
    let narrowed = panel
        .send("PUT", &path, &panel.admin, Some(json!({"scopes": ["metadata:read"]})))
        .await;
    assert_eq!(narrowed.json::<serde_json::Value>()["scopes"], json!(["metadata:read"]));
    panel.expect(&settings, &[("PUT", "/api/v1/stations/mine", 403, missing)]).await;
    let everything = panel.send("PUT", &path, &panel.admin, Some(json!({"scopes": null}))).await;
    assert!(everything.json::<serde_json::Value>()["scopes"].is_null());
    panel.expect(&settings, &[("GET", "/api/admin/icecast", 200, "")]).await;
    panel.send("PUT", &path, &panel.admin, Some(json!({"is_active": false}))).await;
    panel
        .expect(&settings, &[("GET", "/api/v1/stations", 401, "AUTH_INVALID_KEY")])
        .await;
    panel.send("DELETE", &format!("/api/api-keys/{id}"), &panel.admin, None).await;
    panel.expect(&reader, &[("GET", "/api/v1/stations", 401, "AUTH_INVALID_KEY")]).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn a_token_loses_rights_together_with_its_account(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let (session, role) = panel.user(&["station.queue", "station.programming"]).await;
    let (_, token) = panel
        .token(&session, json!({"name": "Queue", "scopes": ["queue:write", "programming:read"]}))
        .await;
    let queue = "/api/v1/stations/mine/queue";
    panel
        .expect(
            &token,
            &[
                ("POST", queue, 201, ""),
                ("GET", "/api/v1/stations/mine/schedules", 200, ""),
                ("POST", "/api/v1/stations/mine/songs", 403, "TOKEN_SCOPE_MISSING"),
                ("GET", "/api/v1/stations/other/queue", 404, "NOT_FOUND"),
            ],
        )
        .await;
    let changed = panel.send("PUT", &role, &panel.admin, Some(panel.role(&["station.view"]))).await;
    assert_eq!(changed.status_code(), 200);
    panel
        .expect(&token, &[("GET", queue, 200, ""), ("POST", queue, 403, "PERMISSION_DENIED")])
        .await;
    // Nor can the account hand out what it lost.
    let refused = panel
        .send(
            "POST",
            "/api/api-keys",
            &session,
            Some(json!({"name": "New", "scopes": ["queue:write"]})),
        )
        .await;
    assert_eq!(
        (refused.status_code().as_u16(), &refused.json::<serde_json::Value>()["code"]),
        (403, &json!("TOKEN_SCOPE_UNAVAILABLE"))
    );
    let usable: Vec<String> = panel.send("GET", "/api/api-keys/scopes", &session, None).await.json();
    assert!(
        usable.contains(&"queue:read".into()) && !usable.contains(&"queue:write".into()),
        "{usable:?}"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn a_token_for_one_station_does_not_see_the_others(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let body = json!({"name": "Mine", "station_ids": [panel.mine]});
    let (id, token) = panel.token(&panel.admin, body).await;
    let stations = |list: serde_json::Value| -> Vec<String> {
        let list = list.as_array().unwrap().iter();
        list.map(|station| station["name"].as_str().unwrap().to_owned()).collect()
    };
    let list = panel.send("GET", "/api/v1/stations", &token, None).await;
    assert_eq!(stations(list.json()), ["Mine"]);
    let overview: serde_json::Value = panel.send("GET", "/api/v1/listeners/overview", &token, None).await.json();
    assert_eq!(stations(overview["stations"].clone()), ["Mine"]);
    let song: Uuid = sqlx::query_scalar("INSERT INTO songs (title, artist, file_path) VALUES ('Song', 'Artist', 'song.mp3') RETURNING id")
        .fetch_one(&panel.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO station_songs (station_id, song_id) SELECT id, $1 FROM stations")
        .bind(song)
        .execute(&panel.pool)
        .await
        .unwrap();
    let songs: serde_json::Value = panel.send("GET", "/api/v1/songs", &token, None).await.json();
    assert_eq!(songs[0]["station_ids"], json!([panel.mine]));
    panel
        .expect(
            &token,
            &[
                ("PUT", "/api/v1/stations/mine", 200, ""),
                ("GET", "/api/v1/stations/other", 404, "NOT_FOUND"),
                ("PUT", "/api/v1/stations/other", 404, "NOT_FOUND"),
                // An administrator with a limited token is none.
                // Would tell it about, and give it, the other stations.
                ("GET", "/api/admin/webhooks", 403, "PERMISSION_DENIED"),
                ("POST", "/api/stations", 403, "PERMISSION_DENIED"),
            ],
        )
        .await;
    // Stations named in a body count as well.
    let path = format!("/api/v1/songs/{song}/stations");
    for (station, status) in [(panel.mine, 200), (panel.other, 404)] {
        let answer = panel.send("POST", &path, &token, Some(json!({"station_ids": [station]}))).await;
        assert_eq!(answer.status_code(), status, "{}", answer.text());
    }
    let path = format!("/api/api-keys/{id}");
    panel.send("PUT", &path, &panel.admin, Some(json!({"station_ids": null}))).await;
    panel.expect(&token, &[("GET", "/api/v1/stations/other", 200, "")]).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn tokens_cannot_manage_accounts_and_sessions(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let (id, token) = panel.token(&panel.admin, json!({"name": "Everything"})).await;
    let own = format!("/api/api-keys/{id}");
    panel
        .expect(
            &token,
            &[
                ("GET", "/api/auth/me", 403, "TOKEN_NOT_ALLOWED"),
                ("POST", "/api/auth/login", 403, "TOKEN_NOT_ALLOWED"),
                ("PUT", "/api/account", 403, "TOKEN_NOT_ALLOWED"),
                ("POST", "/api/account/sign-out-everywhere", 403, "TOKEN_NOT_ALLOWED"),
                ("GET", "/api/api-keys", 403, "TOKEN_NOT_ALLOWED"),
                ("PUT", &own, 403, "TOKEN_NOT_ALLOWED"),
                ("GET", "/api/setup/status", 403, "TOKEN_NOT_ALLOWED"),
                ("GET", "/api/users", 403, "TOKEN_NOT_ALLOWED"),
                ("POST", "/api/users", 403, "TOKEN_NOT_ALLOWED"),
                ("GET", "/api/roles", 403, "TOKEN_NOT_ALLOWED"),
                // Would replace the accounts, or run code on the server.
                ("GET", "/api/admin/backups", 403, "TOKEN_NOT_ALLOWED"),
                ("POST", "/api/admin/backups/a.zip/restore", 403, "TOKEN_NOT_ALLOWED"),
                ("POST", "/api/admin/tts/templates", 403, "TOKEN_NOT_ALLOWED"),
                ("POST", "/api/admin/stereo-tool/software", 403, "TOKEN_NOT_ALLOWED"),
                ("GET", "/api/admin/icecast", 200, ""),
            ],
        )
        .await;
}

#[sqlx::test(migrations = "./migrations")]
async fn reading_the_settings_does_not_reveal_passwords(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let (_, token) = panel
        .token(&panel.admin, json!({"name": "Read only", "scopes": ["system:read"]}))
        .await;
    panel
        .expect(
            &token,
            &[
                ("GET", "/api/admin/settings", 200, ""),
                ("GET", "/api/admin/icecast", 403, "TOKEN_SCOPE_MISSING"),
            ],
        )
        .await;
}

#[sqlx::test(migrations = "./migrations")]
async fn invalid_tokens_are_not_created(pool: PgPool) {
    let panel = Panel::new(pool).await;
    for (body, code) in [
        (json!({"name": " "}), "TOKEN_NAME_INVALID"),
        (json!({"name": "a".repeat(256)}), "TOKEN_NAME_INVALID"),
        (json!({"name": "A", "expires_at": "2020-01-01T00:00:00Z"}), "TOKEN_EXPIRY_INVALID"),
        (json!({"name": "A", "scopes": []}), "TOKEN_SCOPES_INVALID"),
        (json!({"name": "A", "scopes": ["station.view"]}), "TOKEN_SCOPES_INVALID"),
        (json!({"name": "A", "station_ids": []}), "TOKEN_STATIONS_INVALID"),
        (json!({"name": "A", "station_ids": [Uuid::new_v4()]}), "TOKEN_STATIONS_INVALID"),
    ] {
        let answer = panel.send("POST", "/api/api-keys", &panel.admin, Some(body.clone())).await;
        let error: serde_json::Value = answer.json();
        assert_eq!((answer.status_code().as_u16(), &error["code"]), (400, &json!(code)), "{body}");
    }
    let keys: Vec<serde_json::Value> = panel.send("GET", "/api/api-keys", &panel.admin, None).await.json();
    assert!(keys.is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn a_deleted_station_does_not_block_changes_of_a_token(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let stations = json!([panel.mine, panel.other]);
    let (id, _) = panel.token(&panel.admin, json!({"name": "Both", "station_ids": stations})).await;
    panel.send("DELETE", "/api/stations/other", &panel.admin, None).await;
    let body = json!({"name": "Renamed", "station_ids": stations, "expires_at": null});
    let changed = panel.send("PUT", &format!("/api/api-keys/{id}"), &panel.admin, Some(body)).await;
    assert_eq!(changed.status_code(), 200, "{}", changed.text());
}

#[sqlx::test(migrations = "./migrations")]
async fn the_last_use_is_written_once_a_minute(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let (_, token) = panel.token(&panel.admin, json!({"name": "Busy"})).await;
    let mut written = Vec::new();
    for age in ["0 seconds", "30 seconds", "61 seconds"] {
        sqlx::query("UPDATE api_keys SET last_used_at = last_used_at - $1::interval")
            .bind(age)
            .execute(&panel.pool)
            .await
            .unwrap();
        panel.expect(&token, &[("GET", "/api/v1/stations", 200, "")]).await;
        let recent: bool = sqlx::query_scalar("SELECT last_used_at > NOW() - INTERVAL '20 seconds' FROM api_keys")
            .fetch_one(&panel.pool)
            .await
            .unwrap();
        written.push(recent);
    }
    assert_eq!(written, [true, false, true]);
}
