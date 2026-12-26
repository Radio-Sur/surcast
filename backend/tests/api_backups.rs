mod api_common;

use std::path::PathBuf;
use std::time::Duration;

use axum_test::{TestResponse, TestServer};
use serde_json::{json, Value};
use sqlx::PgPool;

struct Api {
    server: TestServer,
    db: PgPool,
    backups: PathBuf,
    admin: String,
}

impl Api {
    async fn new(db: PgPool) -> Self {
        let config = api_common::test_config();
        let backups = PathBuf::from(&config.backup_dir);
        let server = TestServer::new(api_common::create_test_app_with_config(db.clone(), config));
        server
            .post("/api/setup/init")
            .json(&json!({"username": "admin", "password": "admin123"}))
            .await;
        let admin = login(&server, "admin").await;
        Self {
            server,
            db,
            backups,
            admin,
        }
    }

    async fn request(&self, method: &str, path: &str, body: Option<Value>) -> TestResponse {
        let request = self
            .server
            .method(method.parse().unwrap(), &format!("/api/admin/backups{path}"))
            .add_header("Authorization", format!("Bearer {}", self.admin));
        match body {
            Some(body) => request.json(&body).await,
            None => request.await,
        }
    }

    async fn upload(&self, file_name: &str, content: Vec<u8>) -> TestResponse {
        self.server
            .post("/api/admin/backups/upload")
            .add_query_param("file_name", file_name)
            .add_header("Authorization", format!("Bearer {}", self.admin))
            .bytes(content.into())
            .await
    }

    async fn status(&self) -> Value {
        self.request("GET", "", None).await.json()
    }

    /// Makes a backup and returns its entry in the list.
    async fn backup(&self) -> Value {
        assert_eq!(self.request("POST", "", Some(json!({}))).await.status_code(), 202);
        for _ in 0..200 {
            let status = self.status().await;
            if status["running"].is_null() {
                assert_eq!(status["last_run"]["state"], "completed", "{status}");
                return status["backups"][0].clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the backup did not finish");
    }

    fn files(&self) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(&self.backups)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name != ".lock")
            .collect();
        names.sort();
        names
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

#[sqlx::test(migrations = "./migrations")]
async fn a_backup_travels_through_download_and_upload(pool: PgPool) {
    let api = Api::new(pool).await;
    // Larger than the limit of 2 MB the framework sets for bodies.
    let noise: Vec<u8> = (0..3_000_000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    let jingles = api.backups.with_file_name("music.jingles");
    std::fs::create_dir_all(&jingles).unwrap();
    std::fs::write(jingles.join("noise.mp3"), &noise).unwrap();

    let backup = api.backup().await;
    let name = backup["file_name"].as_str().unwrap();
    assert_eq!((&backup["trigger"], &backup["restorable"]), (&json!("manual"), &json!(true)));

    // As a link in the panel, which cannot send headers.
    let file = api
        .server
        .get(&format!("/api/admin/backups/{name}"))
        .add_query_param("token", &api.admin)
        .await;
    assert_eq!(file.status_code(), 200);
    assert_eq!(file.header("content-disposition"), format!("attachment; filename=\"{name}\""));
    let content = file.as_bytes().to_vec();
    assert_eq!(content.len() as u64, backup["bytes"].as_u64().unwrap());

    assert_eq!(code(&api.upload(name, content.clone()).await), (409, "BACKUP_NAME_TAKEN".into()));
    assert_eq!(api.request("DELETE", &format!("/{name}"), None).await.status_code(), 204);
    assert_eq!(api.status().await["backups"], json!([]));
    let uploaded = api.upload("copy.zip", content.clone()).await;
    assert_eq!(uploaded.status_code(), 201);
    assert_eq!(uploaded.json::<Value>()["created_at"], backup["created_at"]);
    assert_eq!(std::fs::read(api.backups.join("copy.zip")).unwrap(), content);

    // What is no backup leaves no trace.
    let half = content[..content.len() / 2].to_vec();
    assert_eq!(code(&api.upload("half.zip", half).await), (400, "BACKUP_INVALID".into()));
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
            code(&api.upload(name, content.clone()).await),
            (400, "BACKUP_NAME_INVALID".into()),
            "{name}"
        );
    }
    assert_eq!(api.files(), ["copy.zip"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_restore_is_only_accepted_for_a_usable_backup(pool: PgPool) {
    let api = Api::new(pool).await;
    let backup = api.backup().await;
    let name = backup["file_name"].as_str().unwrap();
    std::fs::write(api.backups.with_file_name("secret.zip"), "x").unwrap();
    std::fs::write(api.backups.join("broken.zip"), "x").unwrap();
    for (name, expected) in [
        ("missing.zip", (404, "BACKUP_NOT_FOUND")),
        ("broken.zip", (400, "BACKUP_INVALID")),
        ("..%2Fsecret.zip", (400, "BACKUP_NAME_INVALID")),
        (".lock", (400, "BACKUP_NAME_INVALID")),
    ] {
        let (status, expected) = (expected.0, expected.1.to_owned());
        assert_eq!(
            code(&api.request("POST", &format!("/{name}/restore"), None).await),
            (status, expected.clone()),
            "{name}"
        );
        // The other two routes look for the file in the same way.
        if name != "broken.zip" {
            assert_eq!(
                code(&api.request("GET", &format!("/{name}"), None).await),
                (status, expected.clone())
            );
            assert_eq!(code(&api.request("DELETE", &format!("/{name}"), None).await), (status, expected));
        }
    }
    let listed = api.status().await;
    let broken = listed["backups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|backup| backup["file_name"] == "broken.zip");
    assert_eq!(broken.unwrap()["restorable"], false);
    assert!(!api.backups.join(".restore.json").exists());

    let accepted = api.request("POST", &format!("/{name}/restore"), None).await;
    assert_eq!(accepted.status_code(), 202);
    let marker: Value = serde_json::from_slice(&std::fs::read(api.backups.join(".restore.json")).unwrap()).unwrap();
    assert_eq!(
        (&marker["file_name"], &marker["id"]),
        (&json!(name), &accepted.json::<Value>()["id"])
    );
    // Until the server is gone, nothing may touch the file.
    for (method, path) in [
        ("POST", String::new()),
        ("DELETE", format!("/{name}")),
        ("POST", format!("/{name}/restore")),
    ] {
        assert_eq!(
            code(&api.request(method, &path, Some(json!({}))).await),
            (409, "BACKUP_RUNNING".into())
        );
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn the_schedule_is_checked_and_saved(pool: PgPool) {
    let api = Api::new(pool).await;
    assert_eq!(api.status().await["next_run_at"], Value::Null);
    let mut settings = json!({
        "enabled": true, "days": [6, 0, 6], "time": "23:30:00", "keep_count": 3, "include_music": true, "include_recordings": false,
    });
    assert_eq!(api.request("PUT", "/settings", Some(settings.clone())).await.status_code(), 200);
    settings["days"] = json!([0, 6]);
    let status = api.status().await;
    assert_eq!(status["settings"], settings);
    assert!(status["next_run_at"].is_string());
    assert!(status["free_bytes"].as_u64().unwrap() > 0);

    for (field, value) in [("days", json!([7])), ("keep_count", json!(-1)), ("keep_count", json!(1001))] {
        let mut invalid = settings.clone();
        invalid[field] = value;
        let answer = api.request("PUT", "/settings", Some(invalid)).await;
        assert_eq!(code(&answer), (400, "BACKUP_SCHEDULE_INVALID".into()));
    }
    assert_eq!(api.status().await["settings"], settings);
}

#[sqlx::test(migrations = "./migrations")]
async fn backups_are_for_administrators_only(pool: PgPool) {
    let api = Api::new(pool).await;
    let name = api.backup().await["file_name"].as_str().unwrap().to_owned();
    sqlx::query(
        "WITH u AS (INSERT INTO users (username, password_hash, role) SELECT 'user', password_hash, 'user' FROM users RETURNING id), \
              r AS (INSERT INTO roles (name, permissions) VALUES ('System', ARRAY['system.settings']) RETURNING id) \
         INSERT INTO user_roles (user_id, role_id) SELECT u.id, r.id FROM u, r",
    )
    .execute(&api.db)
    .await
    .unwrap();
    let user = login(&api.server, "user").await;
    for (method, path) in [
        ("GET", String::new()),
        ("POST", String::new()),
        ("PUT", "/settings".into()),
        ("POST", "/upload?file_name=a.zip".into()),
        ("GET", format!("/{name}")),
        ("DELETE", format!("/{name}")),
        ("POST", format!("/{name}/restore")),
    ] {
        let path = format!("/api/admin/backups{path}");
        let anonymous = api.server.method(method.parse().unwrap(), &path).await;
        assert_eq!(anonymous.status_code(), 401, "{method} {path}");
        let refused = api
            .server
            .method(method.parse().unwrap(), &path)
            .add_header("Authorization", format!("Bearer {user}"))
            .await;
        assert_eq!(refused.status_code(), 403, "{method} {path}");
    }
    let by_link = api
        .server
        .get(&format!("/api/admin/backups/{name}"))
        .add_query_param("token", &user)
        .await;
    assert_eq!(by_link.status_code(), 403);
    assert_eq!(api.files(), [name]);
}
