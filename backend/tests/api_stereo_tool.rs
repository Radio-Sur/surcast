mod api_common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use axum::body::Bytes;
use axum_test::{TestResponse, TestServer};
use serde_json::{json, Value};
use sqlx::PgPool;
use surcast_backend::stereo_tool::testsupport::{is_alive, stand_in, started, LICENSE_KEY};

const PRESET: &str = "[Bass Boost]\nOn=1\n[Stereo Tool Configuration]\nEnable web interface=1\n";

struct Api {
    server: TestServer,
    auth: String,
    dir: PathBuf,
}

impl Api {
    async fn new(pool: PgPool) -> Self {
        let config = api_common::test_config();
        let dir = PathBuf::from(&config.stereo_tool_dir);
        let server = TestServer::new(api_common::create_test_app_with_config(pool, config));
        let account = json!({"username": "admin", "password": "admin123"});
        server.post("/api/setup/init").json(&account).await;
        let auth = sign_in(&server, &account).await;
        Self { server, auth, dir }
    }

    async fn station(&self) -> String {
        let response = self
            .server
            .post("/api/stations")
            .add_header("Authorization", &self.auth)
            .json(&json!({"name": "Rock"}))
            .await;
        response.json::<Value>()["id"].as_str().unwrap().to_owned()
    }

    async fn get(&self, path: &str) -> Value {
        let response = self.server.get(path).add_header("Authorization", &self.auth).await;
        assert_eq!(response.status_code(), 200, "{}", response.text());
        response.json()
    }

    async fn put(&self, path: &str, body: Value) -> TestResponse {
        self.server.put(path).add_header("Authorization", &self.auth).json(&body).await
    }

    async fn delete(&self, path: &str) {
        let response = self.server.delete(path).add_header("Authorization", &self.auth).await;
        assert_eq!(response.status_code(), 204, "{}", response.text());
    }

    async fn install(&self, file: Vec<u8>) -> TestResponse {
        self.server
            .post("/api/admin/stereo-tool/software")
            .add_header("Authorization", &self.auth)
            .bytes(Bytes::from(file))
            .await
    }

    async fn upload_preset(&self, station: &str, name: &str, file: Vec<u8>) -> TestResponse {
        self.server
            .put(&format!("/api/stations/{station}/stereo-tool/preset"))
            .add_query_param("file_name", name)
            .add_header("Authorization", &self.auth)
            .bytes(Bytes::from(file))
            .await
    }
}

async fn sign_in(server: &TestServer, account: &Value) -> String {
    let login: Value = server.post("/api/auth/login").json(account).await.json();
    format!("Bearer {}", login["access_token"].as_str().unwrap())
}

fn program(name: &str) -> Vec<u8> {
    std::fs::read(stand_in(name)).unwrap()
}

fn assert_code(response: &TestResponse, code: &str) {
    assert_eq!(response.status_code(), 400, "{}", response.text());
    assert_eq!(response.json::<Value>()["code"], code);
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[sqlx::test(migrations = "./migrations")]
async fn only_a_working_program_is_installed(pool: PgPool) {
    let api = Api::new(pool).await;
    let nothing = json!({"installed": false, "version": null, "has_license_key": false, "error": null});
    assert_eq!(api.get("/api/admin/stereo-tool").await, nothing);
    assert_code(
        &api.install(b"#!/bin/sh\necho THIMEO STEREO TOOL 11\n".to_vec()).await,
        "STEREO_TOOL_FILE_INVALID",
    );
    assert_code(&api.install(Vec::new()).await, "STEREO_TOOL_FILE_INVALID");
    assert_code(&api.install(program("other")).await, "STEREO_TOOL_CHECK_FAILED");
    assert_eq!(api.get("/api/admin/stereo-tool").await, nothing);

    let installed = api.install(program("good")).await;
    assert_eq!(installed.status_code(), 200, "{}", installed.text());
    let good = json!({"installed": true, "version": "99.01", "has_license_key": false, "error": null});
    assert_eq!(installed.json::<Value>(), good);

    // A failed update keeps the old one, and no upload is left behind.
    assert_code(&api.install(program("broken")).await, "STEREO_TOOL_CHECK_FAILED");
    assert_eq!(api.get("/api/admin/stereo-tool").await, good);
    assert_eq!(std::fs::read(api.dir.join("stereo_tool")).unwrap(), program("good"));
    let mut files: Vec<_> = std::fs::read_dir(&api.dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    assert_eq!(files, ["home", "presets", "stereo_tool"]);
    assert_eq!((mode(&api.dir), mode(&api.dir.join("stereo_tool"))), (0o700, 0o700));

    std::fs::remove_file(api.dir.join("stereo_tool")).unwrap();
    let missing = api.get("/api/admin/stereo-tool").await;
    assert_eq!((&missing["installed"], &missing["version"]), (&json!(false), &json!(null)));
    assert!(missing["error"].as_str().unwrap().starts_with("missing"));
    api.delete("/api/admin/stereo-tool/software").await;
    assert_eq!(api.get("/api/admin/stereo-tool").await, nothing);
}

#[sqlx::test(migrations = "./migrations")]
async fn the_licence_key_is_checked_and_never_shown(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let save = async |key: Value| api.put("/api/admin/stereo-tool", json!({"license_key": key})).await;
    assert_code(&save(json!("0123")).await, "STEREO_TOOL_KEY_INVALID");
    // Without the program nobody knows that this one is wrong.
    assert_eq!(save(json!("<wrong>")).await.status_code(), 200);
    let installed: Value = api.install(program("good")).await.json();
    assert_eq!(installed["version"], "99.01");
    assert!(installed["error"].as_str().unwrap().starts_with("license_key"));
    assert_code(&save(json!("<also-wrong>")).await, "STEREO_TOOL_KEY_INVALID");

    let saved = save(json!(format!(" {LICENSE_KEY}\n"))).await;
    assert!(!saved.text().contains(LICENSE_KEY));
    assert_eq!(
        saved.json::<Value>(),
        json!({"installed": true, "version": "99.01", "has_license_key": true, "error": null})
    );
    let stored = || sqlx::query_scalar::<_, String>("SELECT license_key FROM stereo_tool_settings").fetch_one(&pool);
    assert_eq!(stored().await.unwrap(), LICENSE_KEY);
    api.put("/api/admin/stereo-tool", json!({})).await;
    assert_eq!(stored().await.unwrap(), LICENSE_KEY, "an absent key must stay");
    save(json!("")).await;
    assert_eq!(api.get("/api/admin/stereo-tool").await["has_license_key"], false);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_station_has_a_switch_and_a_preset(pool: PgPool) {
    let api = Api::new(pool).await;
    let station = api.station().await;
    let url = format!("/api/stations/{station}/stereo-tool");
    let mut expected = json!({"installed": false, "enabled": false, "preset_name": null, "state": "off", "error": null, "delay_ms": null});
    assert_eq!(api.get(&url).await, expected);

    assert_code(
        &api.upload_preset(&station, "a.sts", b"no preset".to_vec()).await,
        "STEREO_TOOL_PRESET_INVALID",
    );
    assert_code(&api.upload_preset(&station, " ", PRESET.into()).await, "STEREO_TOOL_PRESET_INVALID");
    assert_eq!(
        api.upload_preset(&station, "big.sts", vec![b' '; 3_000_000]).await.status_code(),
        413
    );
    let uploaded = api.upload_preset(&station, "../Loud & clear.sts", PRESET.into()).await;
    expected["preset_name"] = json!("../Loud & clear.sts");
    assert_eq!(uploaded.json::<Value>(), expected);
    let file = api.dir.join(format!("presets/{station}.sts"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "[Bass Boost]\nOn=1\n");
    assert_eq!((mode(&file), mode(&api.dir.join("presets"))), (0o600, 0o700));

    assert_eq!(api.install(program("good")).await.status_code(), 200);
    (expected["installed"], expected["enabled"]) = (json!(true), json!(true));
    assert_eq!(api.put(&url, json!({"enabled": true})).await.json::<Value>(), expected);
    assert!(!api.dir.join("home/pids").exists(), "nothing may run while the station is stopped");

    api.delete(&format!("{url}/preset")).await;
    expected["preset_name"] = json!(null);
    assert_eq!(api.get(&url).await, expected);
    assert!(!file.exists());

    api.upload_preset(&station, "a.sts", PRESET.into()).await;
    api.delete(&format!("/api/stations/{station}")).await;
    assert!(!file.exists(), "the preset of a deleted station must go");
    let missing = api.put(&url, json!({"enabled": true})).await;
    assert_eq!(missing.status_code(), 404, "{}", missing.text());
}

#[sqlx::test(migrations = "./migrations")]
async fn the_program_belongs_to_administrators_and_the_switch_to_the_station(pool: PgPool) {
    let api = Api::new(pool).await;
    let station = api.station().await;
    let mut tokens = Vec::new();
    for permission in ["station.view", "station.settings"] {
        let create = async |path: &str, body: Value| {
            let response = api.server.post(path).add_header("Authorization", &api.auth).json(&body).await;
            assert_eq!(response.status_code(), 201, "{}", response.text());
            response.json::<Value>()["id"].clone()
        };
        let role = json!({
            "name": permission, "description": "", "permissions": [], "all_stations_permissions": [], "all_playlists_permissions": [], "playlists": [],
            "stations": [{"station_id": station, "permissions": [permission]}],
        });
        let role = create("/api/roles", role).await;
        let account = json!({"username": permission.replace('.', "-"), "password": "password123", "role": "user", "role_ids": [role]});
        create("/api/users", account.clone()).await;
        tokens.push(sign_in(&api.server, &account).await);
    }
    let status = async |token: &str, path: &str| api.server.get(path).add_header("Authorization", token).await.status_code();
    let url = format!("/api/stations/{station}/stereo-tool");
    assert_eq!(status(&tokens[0], &url).await, 403);
    assert_eq!(status(&tokens[1], &url).await, 200);

    let manager = &tokens[1];
    assert_eq!(status(manager, "/api/admin/stereo-tool").await, 403);
    let upload = api
        .server
        .post("/api/admin/stereo-tool/software")
        .add_header("Authorization", manager);
    assert_eq!(upload.bytes(Bytes::from(program("good"))).await.status_code(), 403);
    assert!(!api.dir.exists());
}

#[sqlx::test(migrations = "./migrations")]
async fn every_change_reaches_a_running_station(pool: PgPool) {
    let api = Api::new(pool).await;
    let station = api.station().await;
    let url = format!("/api/stations/{station}/stereo-tool");
    let home = api.dir.join("home");
    // Waits until so many programs were started, all but the last ended, and
    // the station reports `state`.
    let until = async |count: usize, last_lives: bool, state: &str| {
        for _ in 0..1000 {
            let pids = started(&home);
            let alive: Vec<bool> = pids.iter().map(|pid| is_alive(*pid)).collect();
            let expected: Vec<bool> = (1..=count).map(|number| number == count && last_lives).collect();
            if alive == expected && api.get(&url).await["state"] == state {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("{count} programs and {state}: {:?}, {}", started(&home), api.get(&url).await);
    };
    let stream = async |action: &str| {
        let response = api
            .server
            .post(&format!("/api/stations/{station}/stream/{action}"))
            .add_header("Authorization", &api.auth)
            .await;
        assert!(response.status_code().is_success(), "{}", response.text());
    };

    assert_eq!(api.install(program("good")).await.status_code(), 200);
    api.put(&url, json!({"enabled": true})).await;
    until(0, false, "off").await;
    stream("play").await;
    until(1, true, "running").await;
    assert!(api.get(&url).await["delay_ms"].as_u64().unwrap() > 0);

    api.put(&url, json!({"enabled": true})).await;
    api.upload_preset(&station, "a.sts", PRESET.into()).await;
    until(2, true, "running").await;
    api.put("/api/admin/stereo-tool", json!({"license_key": LICENSE_KEY})).await;
    until(3, true, "running").await;
    api.install(program("good")).await;
    until(4, true, "running").await;
    api.delete(&format!("{url}/preset")).await;
    until(5, true, "running").await;
    api.put(&url, json!({"enabled": false})).await;
    until(5, false, "off").await;
    api.put(&url, json!({"enabled": true})).await;
    until(6, true, "running").await;
    api.delete("/api/admin/stereo-tool/software").await;
    until(6, false, "off").await;
    api.install(program("good")).await;
    until(7, true, "running").await;
    stream("stop").await;
    until(7, false, "off").await;
}
