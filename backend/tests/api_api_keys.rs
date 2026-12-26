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
            "all_stations_permissions": [],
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
