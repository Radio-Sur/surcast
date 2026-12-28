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
async fn test_create_station_returns_201(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let resp = server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Test Station", "description": "A test"}))
        .await;
    assert_eq!(resp.status_code(), 201);
    let body = resp.json::<serde_json::Value>();
    assert_eq!(body["name"].as_str().unwrap(), "Test Station");
    assert_eq!(body["description"].as_str().unwrap(), "A test");
    assert!(!body["id"].as_str().unwrap().is_empty());
    assert_eq!(body["transition_mode"], "autocue");

    let resp = server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Chosen", "transition_mode": "crossfade"}))
        .await;
    assert_eq!(resp.json::<serde_json::Value>()["transition_mode"], "crossfade");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_list_stations_returns_200(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Station A"}))
        .await;
    server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Station B"}))
        .await;

    let resp = server
        .get("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    let list = resp.json::<Vec<serde_json::Value>>();
    assert!(list.len() >= 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_get_station_by_id_returns_200(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let create_resp = server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "My Station"}))
        .await;
    let station_id = create_resp.json::<serde_json::Value>()["id"].as_str().unwrap().to_string();

    let resp = server
        .get(&format!("/api/stations/{station_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    assert_eq!(resp.json::<serde_json::Value>()["name"].as_str().unwrap(), "My Station");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_get_station_wrong_id_returns_404(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;
    let fake_id = Uuid::nil().to_string();

    let resp = server
        .get(&format!("/api/stations/{fake_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_update_station_returns_200(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let create_resp = server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Original Name"}))
        .await;
    let station_id = create_resp.json::<serde_json::Value>()["id"].as_str().unwrap().to_string();

    let resp = server
        .put(&format!("/api/stations/{station_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Updated Name", "description": "Updated desc"}))
        .await;
    assert_eq!(resp.status_code(), 200);
    assert_eq!(resp.json::<serde_json::Value>()["name"].as_str().unwrap(), "Updated Name");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_delete_station_returns_204(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let create_resp = server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "To Delete"}))
        .await;
    let station_id = create_resp.json::<serde_json::Value>()["id"].as_str().unwrap().to_string();

    let resp = server
        .delete(&format!("/api/stations/{station_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 204);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_get_station_after_delete_returns_404(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let create_resp = server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "To Delete"}))
        .await;
    let station_id = create_resp.json::<serde_json::Value>()["id"].as_str().unwrap().to_string();

    server
        .delete(&format!("/api/stations/{station_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;

    let resp = server
        .get(&format!("/api/stations/{station_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 404);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_create_station_without_auth_returns_401(pool: PgPool) {
    let app = api_common::create_test_app(pool);
    let server = TestServer::new(app);

    let resp = server.post("/api/stations").json(&json!({"name": "Unauthorized"})).await;
    assert_eq!(resp.status_code(), 401);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_create_station_empty_name_returns_400(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;

    let resp = server
        .post("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": ""}))
        .await;
    assert_eq!(resp.status_code(), 400);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_new_station_gets_its_first_mount(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;
    let create = |body: serde_json::Value| {
        server
            .post("/api/stations")
            .add_header("Authorization", &format!("Bearer {token}"))
            .json(&body)
    };

    let chosen: serde_json::Value = create(json!({"name": "Chosen", "mount": "//radio//hq.mp3"})).await.json();
    assert_eq!(chosen["default_mount"], "/radio/hq.mp3");
    let derived: serde_json::Value = create(json!({"name": "What? AC/DC"})).await.json();
    assert_eq!(derived["default_mount"], "/What- AC-DC.mp3");

    for (body, status, code) in [
        (json!({"name": "Taken", "mount": "radio/hq.mp3"}), 409, "MOUNT_IN_USE"),
        (json!({"name": "Reserved", "mount": "/admin/stats"}), 400, "MOUNT_INVALID"),
        (json!({"name": "Empty", "mount": "/"}), 400, "MOUNT_INVALID"),
    ] {
        let response = create(body).await;
        assert_eq!(response.status_code(), status);
        assert_eq!(response.json::<serde_json::Value>()["code"], code);
    }
    let list: Vec<serde_json::Value> = server
        .get("/api/stations")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await
        .json();
    assert_eq!(list.len(), 2, "a refused mount leaves no station behind");

    // Renaming a station must not move its listeners.
    let id = chosen["id"].as_str().unwrap();
    let renamed: serde_json::Value = server
        .put(&format!("/api/stations/{id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"name": "Renamed"}))
        .await
        .json();
    assert_eq!(renamed["default_mount"], "/radio/hq.mp3");

    let playlist = server
        .get(&format!("/api/stations/{id}/playlist"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await
        .text();
    assert_eq!(playlist.lines().last(), Some("http://localhost:8000/radio/hq.mp3"));
}

#[sqlx::test(migrations = "./migrations")]
async fn loudness_settings_are_kept_and_limited(pool: PgPool) {
    let (server, token) = setup_auth(pool).await;
    let auth = format!("Bearer {token}");
    let created = server
        .post("/api/stations")
        .add_header("Authorization", &auth)
        .json(&json!({"name": "Even"}))
        .await
        .json::<serde_json::Value>();
    let loudness = |station: &serde_json::Value| (station["loudness_enabled"].clone(), station["loudness_target"].clone());
    assert_eq!(loudness(&created), (json!(true), json!(-16.0)));

    let url = format!("/api/stations/{}", created["id"].as_str().unwrap());
    for (change, expected) in [
        (json!({"loudness_target": -14.5}), (json!(true), json!(-14.5))),
        (json!({"loudness_enabled": false}), (json!(false), json!(-14.5))),
        (json!({"description": "Other settings"}), (json!(false), json!(-14.5))),
        (json!({"loudness_target": 3}), (json!(false), json!(-8.0))),
        (json!({"loudness_target": -99}), (json!(false), json!(-30.0))),
    ] {
        let updated = server.put(&url).add_header("Authorization", &auth).json(&change).await;
        assert_eq!(updated.status_code(), 200, "{change}");
        assert_eq!(loudness(&updated.json()), expected, "{change}");
        let read = server.get(&url).add_header("Authorization", &auth).await;
        assert_eq!(loudness(&read.json()), expected, "{change}");
    }
}
