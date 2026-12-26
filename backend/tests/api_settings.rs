mod api_common;

use std::time::Duration;

use axum::http::Method;
use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;

struct Api {
    server: TestServer,
    token: String,
}

impl Api {
    async fn new(pool: PgPool) -> Self {
        let server = TestServer::new(api_common::create_test_app(pool));
        let credentials = json!({"username": "admin", "password": "admin123"});
        server.post("/api/setup/init").json(&credentials).await;
        let login = server.post("/api/auth/login").json(&credentials).await;
        let token = login.json::<Value>()["access_token"].as_str().unwrap().to_string();
        Self { server, token }
    }

    async fn request(&self, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut request = self
            .server
            .method(method, path)
            .add_header("Authorization", &format!("Bearer {}", self.token));
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.await;
        (response.status_code().as_u16(), response.json())
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn retention_is_saved_and_applied_at_once(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let (status, defaults) = api.request(Method::GET, "/api/admin/settings", None).await;
    assert_eq!(status, 200);
    assert_eq!(
        defaults,
        json!({"play_history_days": 365, "listener_stats_days": 90, "recordings_days": 0, "audit_log_days": 365, "log_days": 14})
    );

    let station: uuid::Uuid = sqlx::query_scalar("INSERT INTO stations (name, created_by) SELECT 'Radio', id FROM users RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO play_history (station_id, kind, title, started_at, ended_at) \
         SELECT $1, 'song', 't', NOW() - n * INTERVAL '10 days', NOW() - n * INTERVAL '10 days' FROM generate_series(0, 4) n",
    )
    .bind(station)
    .execute(&pool)
    .await
    .unwrap();

    let new = json!({"play_history_days": 25, "listener_stats_days": 0, "recordings_days": 30, "audit_log_days": 7, "log_days": 0});
    let (status, saved) = api.request(Method::PUT, "/api/admin/settings", Some(new.clone())).await;
    assert_eq!((status, &saved), (200, &new));
    assert_eq!(api.request(Method::GET, "/api/admin/settings", None).await.1, new);

    let mut left = 5i64;
    for _ in 0..100 {
        left = sqlx::query_scalar("SELECT COUNT(*) FROM play_history")
            .fetch_one(&pool)
            .await
            .unwrap();
        if left == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(left, 3);
}

#[sqlx::test(migrations = "./migrations")]
async fn impossible_periods_are_refused(pool: PgPool) {
    let api = Api::new(pool).await;
    for days in [-1, 36_501] {
        let body = json!({"play_history_days": 1, "listener_stats_days": days, "recordings_days": 1, "audit_log_days": 1, "log_days": 1});
        let (status, answer) = api.request(Method::PUT, "/api/admin/settings", Some(body)).await;
        assert_eq!((status, &answer["code"]), (400, &json!("RETENTION_INVALID")));
    }
    let (_, settings) = api.request(Method::GET, "/api/admin/settings", None).await;
    assert_eq!(settings["play_history_days"], 365);
}

#[sqlx::test(migrations = "./migrations")]
async fn usage_covers_everything_a_period_deletes(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let station: uuid::Uuid = sqlx::query_scalar("INSERT INTO stations (name, created_by) SELECT 'Radio', id FROM users RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    for query in [
        "INSERT INTO play_history (station_id, kind, title) SELECT $1, 'song', 't' FROM generate_series(1, 3)",
        "INSERT INTO listener_stats (station_id, recorded_at) SELECT $1, NOW() - n * INTERVAL '1 minute' FROM generate_series(1, 4) n",
        "INSERT INTO listener_sessions (station_id, listener_hash, connected_at) VALUES ($1, 'h', NOW())",
        "INSERT INTO live_broadcasts (station_id, streamer_name, recording_path, recording_bytes) VALUES \
         ($1, 'a', 'a.mp3', 1000), ($1, 'b', 'b.mp3', 234), ($1, 'deleted', NULL, 999)",
    ] {
        sqlx::query(query).bind(station).execute(&pool).await.unwrap();
    }
    let (status, usage) = api.request(Method::GET, "/api/admin/settings/usage", None).await;
    assert_eq!(status, 200);
    assert_eq!(usage["play_history"]["rows"], 3);
    assert_eq!(usage["listener_stats"]["rows"], 5);
    assert!(usage["play_history"]["bytes"].as_i64().unwrap() > 0);
    assert!(usage["listener_stats"]["bytes"].as_i64().unwrap() > usage["play_history"]["bytes"].as_i64().unwrap());
    assert_eq!(usage["recordings"], json!({"files": 2, "bytes": 1234}));
    assert!(usage["audit_log"]["rows"].as_i64().unwrap() > 0, "at least the sign-in");
    assert_eq!(usage["logs"], json!({"files": 0, "bytes": 0}));
}
