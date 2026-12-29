mod api_common;

use std::path::PathBuf;
use std::time::Duration;

use axum_test::{TestResponse, TestServer};
use serde_json::{json, Value};
use sqlx::PgPool;

struct Api {
    server: TestServer,
    db: PgPool,
    archives: PathBuf,
    admin: String,
}

impl Api {
    async fn new(db: PgPool) -> Self {
        let config = api_common::test_config();
        let archives = PathBuf::from(&config.backup_dir).join("azuracast");
        let server = TestServer::new(api_common::create_test_app_with_config(db.clone(), config));
        server
            .post("/api/setup/init")
            .json(&json!({"username": "admin", "password": "admin123"}))
            .await;
        let admin = login(&server, "admin").await;
        Self {
            server,
            db,
            archives,
            admin,
        }
    }

    async fn request(&self, method: &str, path: &str, body: Option<Value>) -> TestResponse {
        let request = self
            .server
            .method(method.parse().unwrap(), &format!("/api/admin/azuracast{path}"))
            .add_header("Authorization", format!("Bearer {}", self.admin));
        match body {
            Some(body) => request.json(&body).await,
            None => request.await,
        }
    }

    async fn upload(&self, file_name: &str, content: Vec<u8>) -> TestResponse {
        self.server
            .post("/api/admin/azuracast/upload")
            .add_query_param("file_name", file_name)
            .add_header("Authorization", format!("Bearer {}", self.admin))
            .bytes(content.into())
            .await
    }
}

async fn login(server: &TestServer, username: &str) -> String {
    let login = server
        .post("/api/auth/login")
        .json(&json!({"username": username, "password": "admin123"}))
        .await;
    login.json::<Value>()["access_token"].as_str().unwrap().to_owned()
}

fn code(response: &TestResponse) -> (u16, String) {
    let body: Value = response.json();
    (
        response.status_code().as_u16(),
        body["code"].as_str().unwrap_or_default().to_owned(),
    )
}

/// Accounts and their roles only.
fn selection() -> Value {
    json!({"accounts": true, "settings": false, "stations": []})
}

#[sqlx::test(migrations = "./migrations")]
async fn an_archive_is_uploaded_read_and_deleted(pool: PgPool) {
    let api = Api::new(pool).await;
    // Larger than the limit of 2 MB the framework sets for bodies.
    let content = vec![b'x'; 3_000_000];
    let uploaded = api.upload("backup.tar.gz", content.clone()).await;
    assert_eq!(uploaded.status_code(), 201);
    let uploaded: Value = uploaded.json();
    assert_eq!(
        (&uploaded["file_name"], &uploaded["bytes"], &uploaded["state"]),
        (&json!("backup.tar.gz"), &json!(3_000_000), &json!("reading"))
    );
    assert_eq!(std::fs::read(api.archives.join("backup.tar.gz")).unwrap(), content);
    assert_eq!(
        code(&api.upload("backup.tar.gz", b"other".to_vec()).await),
        (409, "AZURACAST_NAME_TAKEN".into())
    );
    for name in [
        "../evil.zip",
        "a/b.zip",
        ".hidden.zip",
        "a b.zip",
        "a.tar",
        "-x.zip",
        "\u{17c}.zip",
        "",
    ] {
        assert_eq!(
            code(&api.upload(name, b"x".to_vec()).await),
            (400, "AZURACAST_NAME_INVALID".into()),
            "{name}"
        );
    }

    let mut status = Value::Null;
    for _ in 0..200 {
        status = api.request("GET", "", None).await.json();
        if status["archives"][0]["state"] != "reading" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(status["directory"], api.archives.to_str().unwrap());
    assert_eq!(status["archives"].as_array().unwrap().len(), 1, "{status}");
    assert_eq!(
        (&status["archives"][0]["state"], &status["archives"][0]["error_code"]),
        (&json!("unusable"), &json!("AZURACAST_INVALID"))
    );
    let refused = (400, "AZURACAST_INVALID".to_owned());
    assert_eq!(code(&api.request("GET", "/backup.tar.gz/contents", None).await), refused);
    assert_eq!(
        code(&api.request("POST", "/backup.tar.gz/import", Some(selection())).await),
        refused
    );

    // Copied by hand a moment ago, so it may still grow.
    std::fs::write(api.archives.join("copied.zip"), "x").unwrap();
    let not_ready = (409, "AZURACAST_NOT_READY".to_owned());
    assert_eq!(code(&api.request("GET", "/copied.zip/contents", None).await), not_ready);
    assert_eq!(code(&api.request("POST", "/copied.zip/import", Some(selection())).await), not_ready);

    for name in ["backup.tar.gz", "copied.zip"] {
        assert_eq!(api.request("DELETE", &format!("/{name}"), None).await.status_code(), 204, "{name}");
        assert!(!api.archives.join(name).exists());
    }
    assert_eq!(api.request("POST", "/cancel", None).await.status_code(), 204);
}

#[sqlx::test(migrations = "./migrations")]
async fn unknown_archives_are_not_found(pool: PgPool) {
    let api = Api::new(pool).await;
    std::fs::create_dir_all(&api.archives).unwrap();
    std::fs::write(api.archives.with_file_name("secret.zip"), "x").unwrap();
    for (name, status, expected) in [
        ("missing.zip", 404, "AZURACAST_NOT_FOUND"),
        ("..%2Fsecret.zip", 400, "AZURACAST_NAME_INVALID"),
        (".work", 400, "AZURACAST_NAME_INVALID"),
    ] {
        for (method, path, body) in [
            ("GET", "/contents", None),
            ("POST", "/import", Some(selection())),
            ("DELETE", "", None),
        ] {
            assert_eq!(
                code(&api.request(method, &format!("/{name}{path}"), body).await),
                (status, expected.to_owned()),
                "{method} {name}{path}"
            );
        }
    }
    assert!(api.archives.with_file_name("secret.zip").exists());
}

#[sqlx::test(migrations = "./migrations")]
async fn imports_are_for_administrators_only(pool: PgPool) {
    let api = Api::new(pool).await;
    api.upload("a.zip", b"x".to_vec()).await;
    sqlx::query(
        "WITH u AS (INSERT INTO users (username, password_hash, role) SELECT 'user', password_hash, 'user' FROM users RETURNING id), \
              r AS (INSERT INTO roles (name, permissions) VALUES ('System', ARRAY['system.settings']) RETURNING id) \
         INSERT INTO user_roles (user_id, role_id) SELECT u.id, r.id FROM u, r",
    )
    .execute(&api.db)
    .await
    .unwrap();
    let user = login(&api.server, "user").await;
    let created = api
        .server
        .post("/api/api-keys")
        .add_header("Authorization", format!("Bearer {}", api.admin))
        .json(&json!({"name": "Everything"}))
        .await;
    let token = created.json::<Value>()["key"].as_str().unwrap().to_owned();
    for (method, path) in [
        ("GET", ""),
        ("POST", "/upload?file_name=b.zip"),
        ("GET", "/a.zip/contents"),
        ("POST", "/a.zip/import"),
        ("POST", "/cancel"),
        ("DELETE", "/a.zip"),
    ] {
        let path = format!("/api/admin/azuracast{path}");
        let send = |bearer: Option<&str>| {
            let request = api.server.method(method.parse().unwrap(), &path);
            match bearer {
                Some(bearer) => request.add_header("Authorization", format!("Bearer {bearer}")),
                None => request,
            }
        };
        assert_eq!(send(None).await.status_code(), 401, "{method} {path}");
        assert_eq!(send(Some(&user)).await.status_code(), 403, "{method} {path}");
        assert_eq!(
            code(&send(Some(&token)).await),
            (403, "TOKEN_NOT_ALLOWED".into()),
            "{method} {path}"
        );
    }
    assert!(api.archives.join("a.zip").exists() && !api.archives.join("b.zip").exists());
}
