mod api_common;

#[sqlx::test(migrations = "./migrations")]
async fn create_admin_and_fail_closed_demo(pool: PgPool) {
    let (server, token, _) = setup_two_users(pool).await;
    for role in ["admin", "demo"] {
        let response = server
            .post("/api/users")
            .add_header("Authorization", &format!("Bearer {token}"))
            .json(&json!({"username": format!("new-{role}"), "password": "safe-password", "role": role}))
            .await;
        assert_eq!(response.status_code(), 201);
        let user = response.json::<serde_json::Value>();
        assert_eq!(user["role"], role);
        assert!(user.get("password_hash").is_none());
        assert!(user.get("password").is_none());
        let login = server
            .post("/api/auth/login")
            .json(&json!({"username": format!("new-{role}"), "password": "safe-password"}))
            .await;
        assert_eq!(login.status_code().as_u16(), if role == "demo" { 403 } else { 200 });
    }
    let duplicate = server
        .post("/api/users")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&json!({"username":"new-admin", "password":"safe-password", "role":"admin"}))
        .await;
    assert_eq!(duplicate.status_code(), 409);
}

#[sqlx::test(migrations = "./migrations")]
async fn create_users_requires_admin_and_validates_input(pool: PgPool) {
    let (server, token, _) = setup_two_users(pool.clone()).await;
    let body = json!({"username":"new", "password":"safe-password", "role":"admin"});
    assert_eq!(server.post("/api/users").json(&body).await.status_code(), 401);
    for body in [
        json!({"username":"", "password":"safe-password", "role":"admin"}),
        json!({"username":"new", "password":"short", "role":"admin"}),
        json!({"username":"new", "password":"safe-password", "role":"viewer"}),
    ] {
        assert_eq!(
            server
                .post("/api/users")
                .add_header("Authorization", &format!("Bearer {token}"))
                .json(&body)
                .await
                .status_code(),
            400
        );
    }
    sqlx::query("UPDATE users SET role = 'demo'").execute(&pool).await.unwrap();
    assert_eq!(
        server
            .post("/api/users")
            .add_header("Authorization", &format!("Bearer {token}"))
            .json(&body)
            .await
            .status_code(),
        403
    );
    assert_eq!(
        server
            .get("/api/users")
            .add_header("Authorization", &format!("Bearer {token}"))
            .await
            .status_code(),
        403
    );
}

use axum_test::TestServer;
use serde_json::json;
use sqlx::PgPool;

async fn setup_two_users(pool: PgPool) -> (TestServer, String, String) {
    let app = api_common::create_test_app(pool);
    let server = TestServer::new(app);

    server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;

    let admin_login = server
        .post("/api/auth/login")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;
    let admin_token = admin_login.json::<serde_json::Value>()["access_token"]
        .as_str()
        .unwrap()
        .to_string();

    let user_login = server
        .post("/api/auth/login")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;
    let user_token = user_login.json::<serde_json::Value>()["access_token"].as_str().unwrap().to_string();

    (server, admin_token, user_token)
}

#[sqlx::test(migrations = "./migrations")]
async fn test_list_users_as_admin_returns_200(pool: PgPool) {
    let (server, admin_token, _) = setup_two_users(pool).await;

    let resp = server
        .get("/api/users")
        .add_header("Authorization", &format!("Bearer {admin_token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    let list = resp.json::<Vec<serde_json::Value>>();
    assert!(!list.is_empty());
    assert_eq!(list[0]["username"].as_str().unwrap(), "admin");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_list_users_without_admin_returns_403(pool: PgPool) {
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

    let resp = server
        .get("/api/users")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_update_user_role_returns_200(pool: PgPool) {
    let (server, admin_token, _) = setup_two_users(pool.clone()).await;
    surcast_backend::auth::repository::insert_user(
        &pool,
        uuid::Uuid::new_v4(),
        "second-admin",
        "unused",
        &surcast_backend::auth::models::Role::Admin,
    )
    .await
    .unwrap();

    let list_resp = server
        .get("/api/users")
        .add_header("Authorization", &format!("Bearer {admin_token}"))
        .await;
    let users = list_resp.json::<Vec<serde_json::Value>>();
    let target_id = users.iter().find(|user| user["username"] == "second-admin").unwrap()["id"]
        .as_str()
        .unwrap();

    let resp = server
        .put(&format!("/api/users/{target_id}"))
        .add_header("Authorization", &format!("Bearer {admin_token}"))
        .json(&json!({"role": "demo"}))
        .await;
    assert_eq!(resp.status_code(), 200);
    assert_eq!(resp.json::<serde_json::Value>()["role"].as_str().unwrap(), "demo");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_delete_last_admin_returns_409(pool: PgPool) {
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

    let list_resp = server
        .get("/api/users")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    let users = list_resp.json::<Vec<serde_json::Value>>();
    let target_id = users[0]["id"].as_str().unwrap().to_string();

    let resp = server
        .delete(&format!("/api/users/{target_id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 409);
    assert_eq!(resp.json::<serde_json::Value>()["code"], "LAST_ADMIN");
}

async fn create(server: &TestServer, token: &str, body: serde_json::Value) -> serde_json::Value {
    let response = server
        .post("/api/users")
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&body)
        .await;
    assert_eq!(response.status_code(), 201, "{}", response.text());
    response.json()
}

async fn update(server: &TestServer, token: &str, user: &serde_json::Value, body: serde_json::Value) -> axum_test::TestResponse {
    server
        .put(&format!("/api/users/{}", user["id"].as_str().unwrap()))
        .add_header("Authorization", &format!("Bearer {token}"))
        .json(&body)
        .await
}

#[sqlx::test(migrations = "./migrations")]
async fn only_user_accounts_have_roles(pool: PgPool) {
    let (server, token, _) = setup_two_users(pool.clone()).await;
    let role: uuid::Uuid = sqlx::query_scalar("INSERT INTO roles(name) VALUES('Staff') RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    let account = |name: &str, kind: &str| json!({"username": name, "password": "safe-password", "role": kind, "display_name": " Name ", "role_ids": [role]});
    let user = create(&server, &token, account("user", "user")).await;
    assert_eq!(user["role_ids"], json!([role]));
    assert_eq!(user["display_name"], "Name");
    assert!(user["last_login_at"].is_null());
    let admin = create(&server, &token, account("boss", "admin")).await;
    assert_eq!(admin["role_ids"], json!([]));

    let renamed: serde_json::Value = update(&server, &token, &user, json!({"display_name": "Other"})).await.json();
    assert_eq!(renamed["role_ids"], json!([role]), "fields left out keep their value");
    let unknown = update(&server, &token, &user, json!({"role_ids": [uuid::Uuid::new_v4()]})).await;
    assert_eq!(unknown.status_code(), 404);
    for kind in ["admin", "demo"] {
        let changed: serde_json::Value = update(&server, &token, &user, json!({"role": kind})).await.json();
        assert_eq!(changed["role_ids"], json!([]), "{kind}");
        let back: serde_json::Value = update(&server, &token, &user, json!({"role": "user", "role_ids": [role]}))
            .await
            .json();
        assert_eq!(back["role_ids"], json!([role]));
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn the_last_active_admin_stays(pool: PgPool) {
    let (server, token, _) = setup_two_users(pool).await;
    let list = server
        .get("/api/users")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    let first = list.json::<Vec<serde_json::Value>>().remove(0);
    let second = create(
        &server,
        &token,
        json!({"username": "second", "password": "safe-password", "role": "admin"}),
    )
    .await;
    let disabled = update(&server, &token, &second, json!({"is_active": false})).await;
    assert_eq!(disabled.json::<serde_json::Value>()["is_active"], false);

    // The disabled administrator does not count as a second one.
    for change in [json!({"is_active": false}), json!({"role": "user"}), json!({"role": "demo"})] {
        let refused = update(&server, &token, &first, change).await;
        assert_eq!(refused.status_code(), 409);
        assert_eq!(refused.json::<serde_json::Value>()["code"], "LAST_ADMIN");
    }
    update(&server, &token, &first, json!({"display_name": "Still here"}))
        .await
        .assert_status_ok();
    // Removing the disabled one takes no rights away.
    let removed = server
        .delete(&format!("/api/users/{}", second["id"].as_str().unwrap()))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(removed.status_code(), 204);
}

#[sqlx::test(migrations = "./migrations")]
async fn an_admin_can_reset_a_password_and_disable_an_account(pool: PgPool) {
    let (server, token, _) = setup_two_users(pool).await;
    let user = create(
        &server,
        &token,
        json!({"username": "user", "password": "safe-password", "role": "user"}),
    )
    .await;
    let login = |password: &'static str| {
        server
            .post("/api/auth/login")
            .json(&json!({"username": "user", "password": password}))
    };
    let me = |session: &serde_json::Value| {
        server
            .get("/api/auth/me")
            .add_header("Authorization", format!("Bearer {}", session["access_token"].as_str().unwrap()))
    };
    let first: serde_json::Value = login("safe-password").await.json();
    update(&server, &token, &user, json!({"password": "reset-password"}))
        .await
        .assert_status_ok();
    assert_eq!(me(&first).await.status_code(), 401);
    let second: serde_json::Value = login("reset-password").await.json();
    assert_eq!(me(&second).await.status_code(), 200);

    update(&server, &token, &user, json!({"is_active": false})).await.assert_status_ok();
    assert_eq!(me(&second).await.status_code(), 401);
    assert_eq!(
        login("reset-password").await.json::<serde_json::Value>()["code"],
        "ACCOUNT_DISABLED"
    );
    // Enabling the account again does not revive its old sessions.
    update(&server, &token, &user, json!({"is_active": true})).await.assert_status_ok();
    assert_eq!(me(&second).await.status_code(), 401);
    assert_eq!(login("reset-password").await.status_code(), 200);
}

#[sqlx::test(migrations = "./migrations")]
async fn stations_outlive_the_account_that_created_them(pool: PgPool) {
    let (server, token, _) = setup_two_users(pool.clone()).await;
    let user = create(
        &server,
        &token,
        json!({"username": "founder", "password": "safe-password", "role": "user"}),
    )
    .await;
    let id: uuid::Uuid = user["id"].as_str().unwrap().parse().unwrap();
    for statement in [
        "INSERT INTO stations(name,slug,created_by) VALUES('Radio','radio',$1)",
        "INSERT INTO playlists(name,created_by) VALUES('Hits',$1)",
        "INSERT INTO songs(title,file_path,uploaded_by) VALUES('Song','song.mp3',$1)",
    ] {
        sqlx::query(statement).bind(id).execute(&pool).await.unwrap();
    }
    let removed = server
        .delete(&format!("/api/users/{id}"))
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(removed.status_code(), 204, "{}", removed.text());
    let owners: Vec<String> = sqlx::query_scalar(
        "SELECT u.username FROM users u JOIN (SELECT created_by AS id FROM stations UNION ALL SELECT created_by FROM playlists \
         UNION ALL SELECT uploaded_by FROM songs) owned USING (id)",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(owners, ["admin", "admin", "admin"]);
}
