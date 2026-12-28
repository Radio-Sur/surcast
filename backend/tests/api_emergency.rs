mod api_common;

use axum_test::{TestResponse, TestServer};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

struct Api {
    server: TestServer,
    auth: String,
}

impl Api {
    async fn new(pool: PgPool) -> Self {
        let server = TestServer::new(api_common::create_test_app(pool));
        let account = json!({"username": "admin", "password": "admin123"});
        server.post("/api/setup/init").json(&account).await;
        let auth = sign_in(&server, &account).await;
        Self { server, auth }
    }

    async fn create(&self, path: &str, body: Value) -> String {
        let response = self.server.post(path).add_header("Authorization", &self.auth).json(&body).await;
        assert_eq!(response.status_code(), 201, "{}", response.text());
        response.json::<Value>()["id"].as_str().unwrap().to_owned()
    }

    async fn get(&self, station: &str) -> Value {
        let path = format!("/api/stations/{station}/emergency");
        let response = self.server.get(&path).add_header("Authorization", &self.auth).await;
        assert_eq!(response.status_code(), 200, "{}", response.text());
        response.json()
    }

    async fn put(&self, station: &str, body: &Value) -> TestResponse {
        let path = format!("/api/stations/{station}/emergency");
        self.server.put(&path).add_header("Authorization", &self.auth).json(body).await
    }
}

async fn sign_in(server: &TestServer, account: &Value) -> String {
    let login: Value = server.post("/api/auth/login").json(account).await.json();
    format!("Bearer {}", login["access_token"].as_str().unwrap())
}

#[sqlx::test(migrations = "./migrations")]
async fn the_setting_is_off_until_it_is_saved_and_belongs_to_one_station(pool: PgPool) {
    let api = Api::new(pool).await;
    let station = api.create("/api/stations", json!({"name": "Rock"})).await;
    let other = api.create("/api/stations", json!({"name": "Jazz"})).await;
    let playlist = api.create("/api/playlists", json!({"name": "Reserve"})).await;
    let off = json!({"enabled": false, "playlist_id": null, "after_seconds": 10});
    assert_eq!(api.get(&station).await, off);

    for setting in [
        json!({"enabled": true, "playlist_id": playlist, "after_seconds": 3}),
        json!({"enabled": false, "playlist_id": playlist, "after_seconds": 300}),
    ] {
        let saved = api.put(&station, &setting).await;
        assert_eq!(saved.status_code(), 200, "{}", saved.text());
        assert_eq!(saved.json::<Value>(), setting);
        assert_eq!(api.get(&station).await, setting);
    }
    assert_eq!(api.get(&other).await, off);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_setting_that_cannot_work_is_refused_and_changes_nothing(pool: PgPool) {
    let api = Api::new(pool).await;
    let station = api.create("/api/stations", json!({"name": "Rock"})).await;
    let playlist = api.create("/api/playlists", json!({"name": "Reserve"})).await;
    let before = api.get(&station).await;
    for (playlist, after_seconds, status, code) in [
        (json!(playlist), 2, 400, "EMERGENCY_DELAY_INVALID"),
        (json!(playlist), 301, 400, "EMERGENCY_DELAY_INVALID"),
        (Value::Null, 10, 400, "PLAYLIST_REQUIRED"),
        (json!(Uuid::new_v4()), 10, 404, "NOT_FOUND"),
    ] {
        let setting = json!({"enabled": true, "playlist_id": playlist, "after_seconds": after_seconds});
        let refused = api.put(&station, &setting).await;
        assert_eq!(refused.status_code(), status, "{}", refused.text());
        assert_eq!(refused.json::<Value>()["code"], code);
    }
    assert_eq!(api.get(&station).await, before);
    let missing = api.put(&Uuid::new_v4().to_string(), &before).await;
    assert_eq!(missing.status_code(), 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn only_who_may_change_the_station_sees_the_setting(pool: PgPool) {
    let api = Api::new(pool).await;
    let station = api.create("/api/stations", json!({"name": "Rock"})).await;
    for (permission, status) in [("station.programming", 403), ("station.settings", 200)] {
        let role = json!({
            "name": permission, "description": "", "permissions": [], "all_stations_permissions": [], "all_playlists_permissions": [], "playlists": [],
            "stations": [{"station_id": station, "permissions": [permission]}],
        });
        let role = api.create("/api/roles", role).await;
        let account = json!({"username": permission.replace('.', "-"), "password": "password123", "role": "user", "role_ids": [role]});
        api.create("/api/users", account.clone()).await;
        let token = sign_in(&api.server, &account).await;
        let path = format!("/api/stations/{station}/emergency");
        let answer = api.server.get(&path).add_header("Authorization", &token).await;
        assert_eq!(answer.status_code(), status, "{permission}");
    }
}
