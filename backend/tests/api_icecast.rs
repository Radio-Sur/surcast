mod api_common;

use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;

async fn setup(pool: PgPool) -> (TestServer, String) {
    setup_with(api_common::create_test_app(pool)).await
}

async fn setup_with(app: axum::Router) -> (TestServer, String) {
    let server = TestServer::new(app);
    server
        .post("/api/setup/init")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;
    let resp = server
        .post("/api/auth/login")
        .json(&json!({"username": "admin", "password": "admin123"}))
        .await;
    let token = resp.json::<Value>()["access_token"].as_str().unwrap().to_string();
    (server, token)
}

fn auth(token: &str) -> String {
    format!("Bearer {token}")
}

#[sqlx::test(migrations = "./migrations")]
async fn test_get_settings_without_auth_returns_401(pool: PgPool) {
    let (server, _) = setup(pool).await;
    let resp = server.get("/api/admin/icecast").await;
    assert_eq!(resp.status_code(), 401);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_patch_settings_without_auth_returns_401(pool: PgPool) {
    let (server, _) = setup(pool).await;
    let resp = server.patch("/api/admin/icecast").json(&json!({"enabled": false})).await;
    assert_eq!(resp.status_code(), 401);
}

#[sqlx::test(migrations = "./migrations")]
async fn test_start_icecast_without_auth_returns_401(pool: PgPool) {
    let (server, _) = setup(pool).await;
    let resp = server.post("/api/admin/icecast/start").await;
    assert_eq!(resp.status_code(), 401);
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn icecast_installed() -> bool {
    ["icecast", "icecast2"].iter().any(|name| {
        std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|directory| directory.join(name).is_file()))
    })
}

async fn patch(server: &TestServer, token: &str, body: Value) -> Value {
    let response = server
        .patch("/api/admin/icecast")
        .add_header("Authorization", &auth(token))
        .json(&body)
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());
    response.json()
}

#[sqlx::test(migrations = "./migrations")]
async fn settings_are_readable_and_keep_what_is_not_sent(pool: PgPool) {
    let (server, token) = setup(pool).await;
    let changed = patch(&server, &token, json!({"enabled": false, "max_listeners": 250})).await;
    assert_eq!(changed["settings"]["max_listeners"], 250);
    patch(&server, &token, json!({"admin_user": "boss"})).await;
    let shown: Value = server
        .get("/api/admin/icecast")
        .add_header("Authorization", &auth(&token))
        .await
        .json();
    assert_eq!(shown["settings"]["max_listeners"], 250);
    assert_eq!(shown["settings"]["admin_user"], "boss");
    assert_eq!(shown["settings"]["enabled"], false);
}

#[sqlx::test(migrations = "./migrations")]
async fn listener_limits_out_of_range_are_refused(pool: PgPool) {
    let (server, token) = setup(pool.clone()).await;
    for limit in [0, -5, 100_001] {
        let response = server
            .patch("/api/admin/icecast")
            .add_header("Authorization", &auth(&token))
            .json(&json!({"enabled": false, "max_listeners": limit}))
            .await;
        assert_eq!(response.status_code(), 400, "{limit}: {}", response.text());
    }
    let (enabled, limit): (bool, i32) = sqlx::query_as("SELECT enabled, max_listeners FROM icecast_settings")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!((enabled, limit), (true, 1000), "a refused change saves nothing");
}

#[sqlx::test(migrations = "./migrations")]
async fn only_settings_of_the_managed_server_restart_it(pool: PgPool) {
    if !icecast_installed() {
        eprintln!("skipped: Icecast is not installed");
        return;
    }
    let app_config = api_common::test_config();
    let config_file = std::path::Path::new(&app_config.music_dir).join(".icecast-test/icecast.xml");
    let (server, token) = setup_with(api_common::create_test_app_with_config(pool, app_config)).await;
    let port = free_port();
    let started = patch(&server, &token, json!({"port": port, "max_listeners": 40})).await;
    assert_eq!(started["running"], true, "{started}");
    let written = std::fs::read_to_string(&config_file).unwrap();
    assert!(written.contains("<clients>40</clients>"), "{written}");

    // Every start writes the file again, so a missing one means no restart.
    std::fs::remove_file(&config_file).unwrap();
    let unrelated = json!({"enabled": true, "port": port, "max_listeners": 40, "external_url": "radio.example:8000"});
    assert_eq!(patch(&server, &token, unrelated).await["running"], true);
    assert!(!config_file.exists(), "unrelated settings must not interrupt listeners");

    assert_eq!(patch(&server, &token, json!({"max_listeners": 41})).await["running"], true);
    assert!(std::fs::read_to_string(&config_file).unwrap().contains("<clients>41</clients>"));

    let external = json!({"mode": "external", "external_url": format!("127.0.0.1:{port}")});
    assert_eq!(
        patch(&server, &token, external).await["running"],
        false,
        "the managed server is stopped"
    );
    assert_eq!(patch(&server, &token, json!({"mode": "managed"})).await["running"], true);
    assert_eq!(patch(&server, &token, json!({"enabled": false})).await["running"], false);
}

#[sqlx::test(migrations = "./migrations")]
async fn the_managed_server_starts_and_stops_on_demand(pool: PgPool) {
    if !icecast_installed() {
        eprintln!("skipped: Icecast is not installed");
        return;
    }
    let (server, token) = setup(pool).await;
    patch(&server, &token, json!({"enabled": false, "port": free_port()})).await;
    let post = |path: &'static str| server.post(path).add_header("Authorization", &auth(&token));
    assert_eq!(post("/api/admin/icecast/stop").await.json::<Value>()["code"], "ICECAST_NOT_RUNNING");
    assert_eq!(post("/api/admin/icecast/test").await.json::<Value>()["code"], "ICECAST_NOT_RUNNING");
    let started = post("/api/admin/icecast/start").await;
    assert_eq!(started.status_code(), 200, "{}", started.text());
    assert_eq!(post("/api/admin/icecast/test").await.status_code(), 200);
    assert_eq!(post("/api/admin/icecast/stop").await.status_code(), 200);
}

#[sqlx::test(migrations = "./migrations")]
async fn an_external_server_cannot_be_started(pool: PgPool) {
    let (server, token) = setup(pool).await;
    patch(&server, &token, json!({"mode": "external", "external_url": "127.0.0.1:1"})).await;
    for (path, code) in [
        ("/api/admin/icecast/start", "ICECAST_EXTERNAL_MODE"),
        ("/api/admin/icecast/test", "ICECAST_UNREACHABLE"),
    ] {
        let response = server.post(path).add_header("Authorization", &auth(&token)).await;
        assert_eq!(response.json::<Value>()["code"], code);
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn an_unknown_certificate_is_accepted_only_when_the_admin_says_so(pool: PgPool) {
    use tokio_rustls::rustls::{crypto::ring, pki_types::PrivateKeyDer, ServerConfig};

    let signed = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
    let key = PrivateKeyDer::Pkcs8(signed.signing_key.serialize_der().into());
    let config = ServerConfig::builder_with_provider(std::sync::Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![signed.cert.der().clone()], key)
        .unwrap();
    let tls = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://localhost:{}", listener.local_addr().unwrap().port());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let _ = tls.accept(stream).await;
        }
    });

    let (server, token) = setup(pool).await;
    let test = async || {
        server
            .post("/api/admin/icecast/test")
            .add_header("Authorization", &auth(&token))
            .await
            .json::<Value>()
    };
    let saved = patch(&server, &token, json!({"mode": "external", "external_url": url})).await;
    assert_eq!(
        (&saved["settings"]["external_accept_any_certificate"], &saved["running"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(test().await["code"], "ICECAST_CERTIFICATE_UNTRUSTED");
    let saved = patch(&server, &token, json!({"external_accept_any_certificate": true})).await;
    assert_eq!(saved["running"], true);
    assert_eq!(test().await["ok"], true);
}
