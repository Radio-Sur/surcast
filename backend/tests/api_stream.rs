mod api_common;

use axum::Router;
use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

async fn setup_with_station(pool: PgPool) -> (TestServer, String, Uuid, sqlx::PgPool) {
    let (server, _, token, station_id, pool) = setup_with_station_and_app(pool).await;
    (server, token, station_id, pool)
}

async fn setup_with_station_and_app(pool: PgPool) -> (TestServer, Router, String, Uuid, PgPool) {
    let app = api_common::create_test_app(pool.clone());
    let server = TestServer::new(app.clone());

    server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;

    let login_resp = server
        .post("/api/auth/login")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;
    let token = login_resp.json::<serde_json::Value>()["access_token"].as_str().unwrap().to_string();

    let station_resp = server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Stream Station"}))
        .await;
    let station_id: Uuid = station_resp.json::<serde_json::Value>()["id"].as_str().unwrap().parse().unwrap();

    (server, app, token, station_id, pool)
}

#[sqlx::test(migrations = "./migrations")]
async fn test_stream_status_no_streamer_returns_200(pool: PgPool) {
    let (server, token, station_id, _pool) = setup_with_station(pool).await;

    let resp = server
        .get(&format!("/api/stations/{station_id}/stream/status"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    let body = resp.json::<serde_json::Value>();
    assert!(!body["playing"].as_bool().unwrap());
    assert_eq!((&body["artist"], &body["artists"]), (&json!(""), &json!([])));
}

#[sqlx::test(migrations = "./migrations")]
async fn test_stream_stop_without_runtime_persists_stopped(pool: PgPool) {
    let (server, token, station_id, pool) = setup_with_station(pool).await;

    // Stop is idempotent: it must persist is_started=false even when no
    // runtime exists, and answer success (no "no active stream" error).
    let resp = server
        .post(&format!("/api/stations/{station_id}/stream/stop"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    let started: bool = sqlx::query_scalar("SELECT is_started FROM stations WHERE id = $1")
        .bind(station_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!started, "stop without a runtime must persist is_started=false");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_stream_skip_no_active_stream_returns_400(pool: PgPool) {
    let (server, token, station_id, _pool) = setup_with_station(pool).await;

    let resp = server
        .post(&format!("/api/stations/{station_id}/stream/skip"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 400);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_stream_status_nonexistent_station_returns_404(pool: PgPool) {
    let (server, token, _station_id, _pool) = setup_with_station(pool).await;

    let resp = server
        .get("/api/stations/nonexistent-slug/stream/status")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_stream_stop_nonexistent_station_returns_404(pool: PgPool) {
    let (server, token, _station_id, _pool) = setup_with_station(pool).await;

    let resp = server
        .post("/api/stations/nonexistent-slug/stream/stop")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_stream_skip_nonexistent_station_returns_404(pool: PgPool) {
    let (server, token, _station_id, _pool) = setup_with_station(pool).await;

    let resp = server
        .post("/api/stations/nonexistent-slug/stream/skip")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_new_station_defaults_to_stopped(pool: PgPool) {
    let (server, token, station_id, pool) = setup_with_station(pool).await;

    let started: bool = sqlx::query_scalar("SELECT is_started FROM stations WHERE id = $1")
        .bind(station_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!started, "a new station must default to is_started=false");
    drop((server, token));
}

#[sqlx::test(migrations = "./migrations")]
async fn public_nowplaying_endpoints_match_the_surradio_contract(pool: PgPool) {
    let (server, app, _token, _station_id, _pool) = setup_with_station_and_app(pool).await;

    let response = server.get("/api/nowplaying").await;
    assert_eq!(response.status_code(), 200, "nowplaying is public");
    let body: Vec<Value> = response.json();
    assert_eq!(body.len(), 1);
    assert_eq!(body[0]["station"]["shortcode"], "stream-station");
    assert!(body[0]["now_playing"].is_null());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut response = reqwest::Client::new()
        .get(format!("http://{address}/api/sse/nowplaying"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200, "SSE nowplaying is public");
    assert!(response.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/event-stream"));
    let event = tokio::time::timeout(std::time::Duration::from_secs(2), response.chunk())
        .await
        .expect("SSE sends an initial snapshot")
        .unwrap()
        .unwrap();
    assert!(String::from_utf8_lossy(&event).contains("\"station\":\"stream-station\""));
    server_task.abort();
}

#[sqlx::test(migrations = "./migrations")]
async fn test_observations_do_not_change_desired_state(pool: PgPool) {
    let (server, token, station_id, pool) = setup_with_station(pool).await;

    // Pure observations: station data, stream status, playback settings.
    // None of them may persist started or create a runtime.
    for path in [
        format!("/api/stations/{station_id}"),
        format!("/api/stations/{station_id}/stream/status"),
        format!("/api/stations/{station_id}/auto-fill"),
    ] {
        let resp = server.get(&path).add_header("Authorization", &format!("Bearer {token}")).await;
        assert_eq!(resp.status_code(), 200, "observation {path} failed");
    }
    let started: bool = sqlx::query_scalar("SELECT is_started FROM stations WHERE id = $1")
        .bind(station_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!started, "observations must not change the desired state to started");
}
