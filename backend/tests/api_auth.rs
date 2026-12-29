mod api_common;

use std::net::SocketAddr;

use axum::extract::connect_info::MockConnectInfo;
use axum_test::{TestResponse, TestServer};
use serde_json::{json, Value};
use sqlx::PgPool;

async fn setup_auth_token(server: &TestServer) -> String {
    let resp = server
        .post("/api/auth/login")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;
    resp.json::<serde_json::Value>()["access_token"].as_str().unwrap().to_string()
}

#[sqlx::test(migrations = "./migrations")]
async fn test_setup_status_before_init(pool: PgPool) {
    let app = api_common::create_test_app(pool);
    let server = TestServer::new(app);

    let resp = server.get("/api/setup/status").await;
    assert_eq!(resp.status_code(), 200);
    let body = resp.json::<serde_json::Value>();
    assert!(!body["setup_complete"].as_bool().unwrap());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_setup_init_creates_admin(pool: PgPool) {
    let app = api_common::create_test_app(pool);
    let server = TestServer::new(app);

    let resp = server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;
    assert_eq!(resp.status_code(), 201);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_setup_init_twice_returns_400(pool: PgPool) {
    let app = api_common::create_test_app(pool);
    let server = TestServer::new(app);

    server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;

    let resp = server
        .post("/api/setup/init")
        .json(&json!({"username": "admin2", "password": "admin123"}))
        .await;
    assert_eq!(resp.status_code(), 400);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_setup_status_after_init(pool: PgPool) {
    let app = api_common::create_test_app(pool);
    let server = TestServer::new(app);

    server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;

    let resp = server.get("/api/setup/status").await;
    assert_eq!(resp.status_code(), 200);
    assert!(resp.json::<serde_json::Value>()["setup_complete"].as_bool().unwrap());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_login_correct_returns_tokens(pool: PgPool) {
    let app = api_common::create_test_app(pool);
    let server = TestServer::new(app);

    server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;

    let resp = server
        .post("/api/auth/login")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;
    assert_eq!(resp.status_code(), 200);
    let body = resp.json::<serde_json::Value>();
    assert!(!body["access_token"].as_str().unwrap().is_empty());
    assert!(!body["refresh_token"].as_str().unwrap().is_empty());
    assert_eq!(body["user"]["username"].as_str().unwrap(), "admin");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_login_wrong_password_returns_401(pool: PgPool) {
    let app = api_common::create_test_app(pool);
    let server = TestServer::new(app);

    server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;

    let resp = server
        .post("/api/auth/login")
        .json(&json!({"username": "admin", "password": "wrongpass"}))
        .await;
    assert_eq!(resp.status_code(), 401);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_login_wrong_username_returns_401(pool: PgPool) {
    let app = api_common::create_test_app(pool);
    let server = TestServer::new(app);

    server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;

    let resp = server
        .post("/api/auth/login")
        .json(&json!({"username": "nonexistent", "password": "admin123"}))
        .await;
    assert_eq!(resp.status_code(), 401);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_me_with_token_returns_user(pool: PgPool) {
    let app = api_common::create_test_app(pool);
    let server = TestServer::new(app);

    server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;

    let token = setup_auth_token(&server).await;

    let resp = server
        .get("/api/auth/me")
        .add_header("Authorization", &format!("Bearer {token}"))
        .await;
    assert_eq!(resp.status_code(), 200);
    assert_eq!(resp.json::<serde_json::Value>()["username"].as_str().unwrap(), "admin");
}

#[sqlx::test(migrations = "./migrations")]
async fn test_me_without_token_returns_401(pool: PgPool) {
    let app = api_common::create_test_app(pool);
    let server = TestServer::new(app);

    server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;

    let resp = server.get("/api/auth/me").await;
    assert_eq!(resp.status_code(), 401);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_refresh_with_valid_token(pool: PgPool) {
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
    let refresh_token = login_resp.json::<serde_json::Value>()["refresh_token"]
        .as_str()
        .unwrap()
        .to_string();

    let resp = server
        .post("/api/auth/refresh")
        .json(&json!({"refresh_token": refresh_token}))
        .await;
    assert_eq!(resp.status_code(), 200);
    let body = resp.json::<serde_json::Value>();
    assert!(!body["access_token"].as_str().unwrap().is_empty());
    assert!(!body["refresh_token"].as_str().unwrap().is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn test_refresh_with_invalid_token_returns_401(pool: PgPool) {
    let app = api_common::create_test_app(pool);
    let server = TestServer::new(app);

    server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;

    let resp = server
        .post("/api/auth/refresh")
        .json(&json!({"refresh_token": "some.invalid.token"}))
        .await;
    assert_eq!(resp.status_code(), 401);
}

#[sqlx::test(migrations = "./migrations")]
async fn token_purposes_are_not_interchangeable(pool: PgPool) {
    let server = TestServer::new(api_common::create_test_app(pool));
    server
        .post("/api/setup/init")
        .json(&json!({"username":"admin", "password":"admin123"}))
        .await
        .assert_status(axum::http::StatusCode::CREATED);
    let tokens = server
        .post("/api/auth/login")
        .json(&json!({"username":"admin", "password":"admin123"}))
        .await
        .json::<serde_json::Value>();
    let access = tokens["access_token"].as_str().unwrap();
    let refresh = tokens["refresh_token"].as_str().unwrap();
    server
        .get("/api/auth/me")
        .add_header("Authorization", &format!("Bearer {refresh}"))
        .await
        .assert_status_unauthorized();
    server
        .post("/api/auth/refresh")
        .json(&json!({"refresh_token":access}))
        .await
        .assert_status_unauthorized();
    let secret = api_common::test_config().jwt_secret;
    assert!(surcast_backend::auth::middleware::verify_token(access, &secret).is_ok());
    assert!(surcast_backend::auth::middleware::verify_token(refresh, &secret).is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn concurrent_setup_creates_only_one_admin(pool: PgPool) {
    let server = TestServer::new(api_common::create_test_app(pool.clone()));
    let first = server
        .post("/api/setup/init")
        .json(&json!({"username":"first", "password":"admin123"}));
    let second = server
        .post("/api/setup/init")
        .json(&json!({"username":"second", "password":"admin123"}));
    let (first, second) = tokio::join!(first, second);
    let mut statuses = [first.status_code().as_u16(), second.status_code().as_u16()];
    statuses.sort();
    assert_eq!(statuses, [201, 400]);
    assert_eq!(surcast_backend::auth::repository::count_users(&pool).await.unwrap(), 1);
}

/// A server with the account `admin` and its tokens.
async fn signed_in(pool: PgPool) -> (TestServer, Value) {
    let server = TestServer::new(api_common::create_test_app(pool));
    server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;
    let session = login(&server, "admin", "admin123").await.json();
    (server, session)
}

async fn login(server: &TestServer, username: &str, password: &str) -> TestResponse {
    server
        .post("/api/auth/login")
        .json(&json!({"username": username, "password": password}))
        .await
}

fn bearer(session: &Value) -> String {
    format!("Bearer {}", session["access_token"].as_str().unwrap())
}

/// Neither the access nor the refresh token of the session works.
async fn assert_signed_out(server: &TestServer, session: &Value) {
    for path in ["/api/auth/me", "/api/stations"] {
        let response = server.get(path).add_header("Authorization", bearer(session)).await;
        assert_eq!(response.status_code(), 401, "{path}");
    }
    let refreshed = server
        .post("/api/auth/refresh")
        .json(&json!({"refresh_token": session["refresh_token"]}))
        .await;
    assert_eq!(refreshed.status_code(), 401);
}

#[sqlx::test(migrations = "./migrations")]
async fn login_returns_the_account_with_its_permissions(pool: PgPool) {
    let (server, session) = signed_in(pool).await;
    let user = &session["user"];
    assert_eq!(
        user["permissions"],
        json!({"all": true, "global": [], "every_station": [], "stations": {}, "every_playlist": [], "playlists": {}})
    );
    assert_eq!(user["is_active"], true);
    assert_eq!(user["role_ids"], json!([]));
    assert!(user["last_login_at"].is_string());
    let me: Value = server
        .get("/api/auth/me")
        .add_header("Authorization", bearer(&session))
        .await
        .json();
    assert_eq!(&me, user);
}

#[sqlx::test(migrations = "./migrations")]
async fn changing_the_password_ends_every_other_session(pool: PgPool) {
    let (server, session) = signed_in(pool).await;
    let other: Value = login(&server, "admin", "admin123").await.json();
    let change = |current: &str, new: &str| {
        server
            .put("/api/account/password")
            .add_header("Authorization", bearer(&session))
            .json(&json!({"current_password": current, "new_password": new}))
    };
    let wrong = change("not-this-one", "new-password").await;
    assert_eq!(wrong.status_code(), 400);
    assert_eq!(wrong.json::<Value>()["code"], "PASSWORD_WRONG");
    let short = change("admin123", "short").await;
    assert_eq!(short.json::<Value>()["code"], "PASSWORD_INVALID");
    server
        .get("/api/auth/me")
        .add_header("Authorization", bearer(&other))
        .await
        .assert_status_ok();

    let changed = change("admin123", "new-password").await;
    assert_eq!(changed.status_code(), 200, "{}", changed.text());
    assert_signed_out(&server, &session).await;
    assert_signed_out(&server, &other).await;
    server
        .get("/api/auth/me")
        .add_header("Authorization", bearer(&changed.json()))
        .await
        .assert_status_ok();
    assert_eq!(login(&server, "admin", "admin123").await.status_code(), 401);
    assert_eq!(login(&server, "admin", "new-password").await.status_code(), 200);
}

#[sqlx::test(migrations = "./migrations")]
async fn signing_out_everywhere_ends_this_session_too(pool: PgPool) {
    let (server, session) = signed_in(pool).await;
    let response = server
        .post("/api/account/sign-out-everywhere")
        .add_header("Authorization", bearer(&session))
        .await;
    assert_eq!(response.status_code(), 204);
    assert_signed_out(&server, &session).await;
    let fresh: Value = login(&server, "admin", "admin123").await.json();
    server
        .get("/api/auth/me")
        .add_header("Authorization", bearer(&fresh))
        .await
        .assert_status_ok();
}

#[sqlx::test(migrations = "./migrations")]
async fn the_own_display_name_can_be_changed(pool: PgPool) {
    let (server, session) = signed_in(pool).await;
    let update = |body: Value| server.put("/api/account").add_header("Authorization", bearer(&session)).json(&body);
    let updated: Value = update(json!({"display_name": "  Ada Lovelace "})).await.json();
    assert_eq!(updated["display_name"], "Ada Lovelace");
    assert_eq!(updated["permissions"]["all"], true);
    let kept: Value = update(json!({})).await.json();
    assert_eq!(kept["display_name"], "Ada Lovelace");
    let refused = update(json!({"display_name": "x".repeat(256)})).await;
    assert_eq!(refused.json::<Value>()["code"], "DISPLAY_NAME_INVALID");
}

#[sqlx::test(migrations = "./migrations")]
async fn disabled_accounts_cannot_sign_in(pool: PgPool) {
    let (server, session) = signed_in(pool.clone()).await;
    sqlx::query("UPDATE users SET is_active = false").execute(&pool).await.unwrap();
    let refused = login(&server, "admin", "admin123").await;
    assert_eq!(refused.status_code(), 403);
    assert_eq!(refused.json::<Value>()["code"], "ACCOUNT_DISABLED");
    // Someone who does not know the password learns nothing.
    let guess = login(&server, "admin", "guess-guess").await;
    assert_eq!(guess.json::<Value>()["code"], "AUTH_INVALID_CREDENTIALS");
    assert_signed_out(&server, &session).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn repeated_failures_are_throttled_per_username_and_address(pool: PgPool) {
    // As behind a reverse proxy on the same host.
    let app = api_common::create_test_app(pool).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
    let server = TestServer::new(app);
    server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;
    let attempt = |username: &str, password: &str, address: &str| {
        server
            .post("/api/auth/login")
            .add_header("X-Forwarded-For", address)
            .json(&json!({"username": username, "password": password}))
    };
    // A login in between starts the count again.
    for _ in 0..3 {
        assert_eq!(attempt("admin", "wrong", "203.0.113.1").await.status_code(), 401);
    }
    assert_eq!(attempt("admin", "admin123", "203.0.113.1").await.status_code(), 200);

    // Unknown accounts behave the same, or the limit would reveal which exist.
    for username in ["admin", "nobody"] {
        for number in 0..10 {
            let response = attempt(username, "wrong", "203.0.113.1").await;
            assert_eq!(response.status_code(), 401, "{username} {number}");
            assert_eq!(response.json::<Value>()["code"], "AUTH_INVALID_CREDENTIALS");
        }
        let refused = attempt(username, "admin123", "203.0.113.1").await;
        assert_eq!(refused.status_code(), 429);
        assert_eq!(refused.json::<Value>()["code"], "LOGIN_THROTTLED");
    }
    assert_eq!(attempt("ADMIN", "admin123", "203.0.113.1").await.status_code(), 429);
    assert_eq!(attempt("admin", "admin123", "203.0.113.2").await.status_code(), 200);
}

/// Accounts imported from AzuraCast have hashes made by PHP.
#[sqlx::test(migrations = "./migrations")]
async fn an_argon2_hash_is_replaced_at_the_first_login(pool: PgPool) {
    const PASSWORD: &str = "Redaktor-Haslo-9";
    let (server, earlier) = signed_in(pool.clone()).await;
    let set_hash = async |hash: &str| {
        sqlx::query("UPDATE users SET password_hash = $1")
            .bind(hash)
            .execute(&pool)
            .await
            .unwrap();
    };
    let stored = async || -> String {
        sqlx::query_scalar("SELECT password_hash FROM users")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let works = async |session: &Value| {
        let me = server.get("/api/auth/me").add_header("Authorization", bearer(session)).await;
        me.status_code() == 200
    };

    let php = "$argon2id$v=19$m=65536,t=4,p=1$THlqMlZremJEdHZoZmc1QQ$Q3ehZjUUYwhQAV571IHFXDnFnAQjfO2ugYQ/ADqXfI4";
    set_hash(php).await;
    assert_eq!(login(&server, "admin", "admin123").await.status_code(), 401);
    assert_eq!(stored().await, php);
    let first = login(&server, "admin", PASSWORD).await;
    assert_eq!(first.status_code(), 200, "{}", first.text());
    let replaced = stored().await;
    assert!(replaced.starts_with("$2b$12$"), "{replaced}");
    assert!(works(&earlier).await, "nobody is signed out");
    assert!(works(&first.json()).await);
    assert_eq!(login(&server, "admin", PASSWORD).await.status_code(), 200);
    assert_eq!(stored().await, replaced);

    // bcrypt would accept every password that begins like this one.
    let long = "$argon2id$v=19$m=1024,t=2,p=1$UGhwU2FsdE9mMTZCeXRlcw$hOrz+u7VSEVZjNRbiWSohsy9X7I7AvSiqINpnq6wJSI";
    set_hash(long).await;
    assert_eq!(login(&server, "admin", &"x".repeat(80)).await.status_code(), 200);
    assert_eq!(stored().await, long);

    set_hash("!").await;
    let refused = login(&server, "admin", PASSWORD).await;
    assert_eq!(refused.status_code(), 401);
    assert_eq!(refused.json::<Value>()["code"], "AUTH_INVALID_CREDENTIALS");
}

/// Whether an account exists, and how its password is stored.
#[sqlx::test(migrations = "./migrations")]
async fn the_time_of_a_refused_login_tells_nothing(pool: PgPool) {
    let (server, _) = signed_in(pool.clone()).await;
    // Checked much faster than others.
    sqlx::query("UPDATE users SET password_hash = $1")
        .bind("$argon2id$v=19$m=1024,t=2,p=1$UGhwU2FsdE9mMTZCeXRlcw$hOrz+u7VSEVZjNRbiWSohsy9X7I7AvSiqINpnq6wJSI")
        .execute(&pool)
        .await
        .unwrap();
    for username in ["admin", "nobody"] {
        let started = std::time::Instant::now();
        assert_eq!(login(&server, username, "wrong").await.status_code(), 401);
        assert!(started.elapsed() >= std::time::Duration::from_secs(1), "{username}");
    }
}
