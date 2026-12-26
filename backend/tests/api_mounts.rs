mod api_common;

use axum_test::{TestResponse, TestServer};
use futures::future::join_all;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

struct Api {
    server: TestServer,
    auth: String,
}

impl Api {
    async fn new(pool: PgPool) -> Self {
        let server = TestServer::new(api_common::create_test_app(pool));
        let account = json!({"username": "admin", "password": "admin123"});
        server.post("/api/setup/init").json(&account).await;
        let login: Value = server.post("/api/auth/login").json(&account).await.json();
        let auth = format!("Bearer {}", login["access_token"].as_str().unwrap());
        Self { server, auth }
    }

    async fn station(&self, name: &str) -> String {
        let response = self.post("/api/stations", json!({"name": name})).await;
        assert_eq!(response.status_code(), 201, "{}", response.text());
        response.json::<Value>()["id"].as_str().unwrap().to_owned()
    }

    async fn get(&self, path: &str) -> TestResponse {
        self.server.get(path).add_header("Authorization", &self.auth).await
    }

    async fn post(&self, path: &str, body: Value) -> TestResponse {
        self.server.post(path).add_header("Authorization", &self.auth).json(&body).await
    }

    async fn put(&self, path: &str, body: Value) -> TestResponse {
        self.server.put(path).add_header("Authorization", &self.auth).json(&body).await
    }

    async fn delete(&self, path: &str) -> TestResponse {
        self.server.delete(path).add_header("Authorization", &self.auth).await
    }

    async fn mounts(&self, station: &str) -> Vec<Value> {
        let response = self.get(&format!("/api/stations/{station}/mounts")).await;
        assert_eq!(response.status_code(), 200, "{}", response.text());
        response.json()
    }

    async fn add(&self, station: &str, path: &str) -> TestResponse {
        self.post(&format!("/api/stations/{station}/mounts"), mp3(path)).await
    }
}

fn mp3(path: &str) -> Value {
    json!({"path": path, "format": "mp3", "bitrate_kbps": 128, "sample_rate": 44100, "channels": 2})
}

fn assert_code(response: &TestResponse, status: u16, code: &str) {
    assert_eq!(response.status_code(), status, "{}", response.text());
    assert_eq!(response.json::<Value>()["code"], code);
}

fn id(mount: &Value) -> &str {
    mount["id"].as_str().unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn mounts_are_created_changed_and_deleted(pool: PgPool) {
    let api = Api::new(pool).await;
    let station = api.station("Rock").await;
    let url = format!("/api/stations/{station}/mounts");

    let created = api
        .post(
            &url,
            json!({"path": "rock//hi.opus/", "name": " Hi-Fi ", "format": "opus", "bitrate_kbps": 160, "sample_rate": 48000, "channels": 2, "is_public": true}),
        )
        .await;
    assert_eq!(created.status_code(), 201, "{}", created.text());
    let created: Value = created.json();
    assert_eq!(
        created,
        json!({
            "id": created["id"], "station_id": station, "path": "/rock/hi.opus", "name": "Hi-Fi", "format": "opus", "bitrate_kbps": 160,
            "sample_rate": 48000, "channels": 2, "enabled": true, "is_default": false, "is_public": true, "position": 1,
            "status": null, "listeners": null,
        })
    );

    let mount_url = format!("{url}/{}", id(&created));
    let changed = api.put(&mount_url, json!({"bitrate_kbps": 96, "enabled": false})).await;
    assert_eq!(changed.status_code(), 200, "{}", changed.text());
    let mut expected = created.clone();
    expected["bitrate_kbps"] = json!(96);
    expected["enabled"] = json!(false);
    assert_eq!(changed.json::<Value>(), expected, "other fields keep their values");

    let slug_url = "/api/stations/rock/mounts";
    let listed: Vec<Value> = api.get(slug_url).await.json();
    assert_eq!(listed.len(), 2);
    assert_eq!(
        (listed[0]["path"].as_str(), listed[0]["is_default"].as_bool()),
        (Some("/Rock.mp3"), Some(true))
    );
    assert_eq!(listed[1], expected);

    assert_eq!(api.delete(&mount_url).await.status_code(), 204);
    assert_eq!(api.mounts(&station).await.len(), 1);
    assert_code(&api.delete(&mount_url).await, 404, "NOT_FOUND");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_station_always_has_exactly_one_enabled_default(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let station = api.station("Rock").await;
    let url = format!("/api/stations/{station}/mounts");
    let first = api.mounts(&station).await.remove(0);
    let first_url = format!("{url}/{}", id(&first));

    for response in [
        api.delete(&first_url).await,
        api.put(&first_url, json!({"enabled": false})).await,
        api.put(&first_url, json!({"is_default": false})).await,
        api.post(&url, {
            let mut body = mp3("off.mp3");
            body["is_default"] = json!(true);
            body["enabled"] = json!(false);
            body
        })
        .await,
    ] {
        assert_code(&response, 409, "MOUNT_DEFAULT_REQUIRED");
    }
    assert_eq!(
        api.mounts(&station).await,
        std::slice::from_ref(&first),
        "refused changes leave no trace"
    );

    let mut body = mp3("second.mp3");
    body["is_default"] = json!(true);
    let second: Value = api.post(&url, body).await.json();
    assert_eq!(second["is_default"], true);
    assert_eq!(api.mounts(&station).await[0]["is_default"], false);
    let shown: Value = api.get(&format!("/api/stations/{station}")).await.json();
    assert_eq!(shown["default_mount"], "/second.mp3");

    // The former default is an ordinary mount now.
    assert_eq!(api.put(&first_url, json!({"enabled": false})).await.status_code(), 200);
    assert_code(
        &api.put(&first_url, json!({"is_default": true})).await,
        409,
        "MOUNT_DEFAULT_REQUIRED",
    );
    assert_eq!(
        api.put(&first_url, json!({"is_default": true, "enabled": true}))
            .await
            .status_code(),
        200
    );
    assert_eq!(
        api.delete(&format!("{url}/{}", id(&second))).await.status_code(),
        204,
        "the replaced default can be deleted"
    );

    // Requests that all want to be the default leave one of them.
    for n in 0..5 {
        assert_eq!(api.add(&station, &format!("extra-{n}.mp3")).await.status_code(), 201);
    }
    let mounts = api.mounts(&station).await;
    let responses = join_all(
        mounts
            .iter()
            .map(|mount| {
                api.server
                    .put(&format!("{url}/{}", id(mount)))
                    .add_header("Authorization", &api.auth)
            })
            .map(|request| async move { request.json(&json!({"is_default": true})).await }),
    )
    .await;
    assert!(responses.iter().all(|response| response.status_code() == 200));
    let defaults: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM station_mounts WHERE is_default")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(defaults, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_path_belongs_to_one_mount_of_the_server(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let (rock, jazz) = (api.station("Rock").await, api.station("Jazz").await);

    for (station, path) in [(&jazz, "Rock.mp3"), (&jazz, "//Rock.mp3/"), (&rock, "/Rock.mp3")] {
        assert_code(&api.add(station, path).await, 409, "MOUNT_IN_USE");
    }
    let jazz_default = api.mounts(&jazz).await.remove(0);
    let renamed = api
        .put(
            &format!("/api/stations/{jazz}/mounts/{}", id(&jazz_default)),
            json!({"path": "Rock.mp3"}),
        )
        .await;
    assert_code(&renamed, 409, "MOUNT_IN_USE");
    assert_eq!(api.mounts(&jazz).await, [jazz_default]);

    // Both requests pass every check that runs before the insert.
    let (one, two) = tokio::join!(api.add(&rock, "race.mp3"), api.add(&jazz, "race.mp3"));
    let mut statuses = [one.status_code().as_u16(), two.status_code().as_u16()];
    statuses.sort();
    assert_eq!(statuses, [201, 409], "{} {}", one.text(), two.text());

    // Deleting the station frees its addresses.
    assert_eq!(api.delete(&format!("/api/stations/{rock}")).await.status_code(), 204);
    assert_eq!(api.add(&jazz, "Rock.mp3").await.status_code(), 201);
}

#[sqlx::test(migrations = "./migrations")]
async fn unusable_settings_are_refused(pool: PgPool) {
    let api = Api::new(pool).await;
    let station = api.station("Rock").await;
    let url = format!("/api/stations/{station}/mounts");
    let default_url = format!("{url}/{}", id(&api.mounts(&station).await[0]));

    for path in ["", "/", "a/../b.mp3", "a?b", "admin/x", "status-json.xsl"] {
        assert_code(&api.add(&station, path).await, 400, "MOUNT_INVALID");
        assert_code(&api.put(&default_url, json!({"path": path})).await, 400, "MOUNT_INVALID");
    }
    let mut long_name = mp3("named.mp3");
    long_name["name"] = json!("x".repeat(256));
    assert_code(&api.post(&url, long_name).await, 400, "MOUNT_INVALID");

    for (field, value) in [
        ("bitrate_kbps", json!(100)),
        ("bitrate_kbps", json!(-128)),
        ("sample_rate", json!(22050)),
        ("channels", json!(3)),
        // The bitrate and channels of the mount fit, its sample rate does not.
        ("format", json!("opus")),
    ] {
        let mut body = mp3("params.mp3");
        body[field] = value.clone();
        assert_code(&api.post(&url, body).await, 400, "AUDIO_FORMAT_UNSUPPORTED");
        assert_code(
            &api.put(&default_url, json!({(field): value})).await,
            400,
            "AUDIO_FORMAT_UNSUPPORTED",
        );
    }
    assert_eq!(api.mounts(&station).await.len(), 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn lossless_mounts_need_no_bitrate(pool: PgPool) {
    let api = Api::new(pool).await;
    let station = api.station("Rock").await;
    let url = format!("/api/stations/{station}/mounts");
    let mut body = mp3("studio.flac");
    body["format"] = json!("flac");
    body["bitrate_kbps"] = json!(0);
    let flac = api.post(&url, body).await;
    assert_eq!(flac.status_code(), 201, "{}", flac.text());
    let flac: Value = flac.json();
    let changed = api.put(&format!("{url}/{}", id(&flac)), json!({"format": "aac"})).await;
    assert_eq!(changed.status_code(), 200, "{}", changed.text());
}

/// Older versions allowed characters that are refused today.
#[sqlx::test(migrations = "./migrations")]
async fn a_migrated_address_survives_other_changes(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let station = api.station("Rock").await;
    sqlx::query("UPDATE station_mounts SET path = '/What?.mp3'")
        .execute(&pool)
        .await
        .unwrap();
    let mount = api.mounts(&station).await.remove(0);
    let url = format!("/api/stations/{station}/mounts/{}", id(&mount));
    let mut form = mount.clone();
    form["bitrate_kbps"] = json!(192);
    let saved = api.put(&url, form).await;
    assert_eq!(saved.status_code(), 200, "{}", saved.text());
    assert_eq!(saved.json::<Value>()["path"], "/What?.mp3");
    assert_code(&api.put(&url, json!({"path": "/Who?.mp3"})).await, 400, "MOUNT_INVALID");
}

#[sqlx::test(migrations = "./migrations")]
async fn mounts_are_reached_only_through_their_station(pool: PgPool) {
    let api = Api::new(pool).await;
    let (rock, jazz) = (api.station("Rock").await, api.station("Jazz").await);
    let foreign = format!("/api/stations/{jazz}/mounts/{}", id(&api.mounts(&rock).await[0]));
    assert_code(&api.put(&foreign, json!({"name": "stolen"})).await, 404, "NOT_FOUND");
    assert_code(&api.delete(&foreign).await, 404, "NOT_FOUND");

    let missing = Uuid::new_v4().to_string();
    assert_code(&api.get(&format!("/api/stations/{missing}/mounts")).await, 404, "NOT_FOUND");
    assert_code(&api.add(&missing, "x.mp3").await, 404, "NOT_FOUND");
}

/// The panel builds its form from this list.
#[sqlx::test(migrations = "./migrations")]
async fn every_offered_combination_is_accepted(pool: PgPool) {
    let api = Api::new(pool).await;
    let station = api.station("Rock").await;
    let mount = api.mounts(&station).await.remove(0);
    let url = format!("/api/stations/{station}/mounts/{}", id(&mount));
    let formats: Vec<Value> = api.get(&format!("/api/stations/{station}/mounts/formats")).await.json();
    assert_eq!(formats.len(), 5);
    for format in formats {
        let mut bitrates = format["bitrates"].as_array().unwrap().clone();
        if bitrates.is_empty() {
            bitrates.push(json!(0));
        }
        for bitrate in &bitrates {
            for sample_rate in format["sample_rates"].as_array().unwrap() {
                let response = api
                    .put(
                        &url,
                        json!({"format": format["format"], "bitrate_kbps": bitrate, "sample_rate": sample_rate}),
                    )
                    .await;
                assert_eq!(response.status_code(), 200, "{format} {bitrate} {sample_rate}: {}", response.text());
            }
        }
    }
}
