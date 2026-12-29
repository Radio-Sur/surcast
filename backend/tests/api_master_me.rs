mod api_common;

use axum::http::Method;
use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;

struct Api {
    server: TestServer,
    auth: String,
    station: String,
}

impl Api {
    async fn new(pool: PgPool) -> Self {
        let server = TestServer::new(api_common::create_test_app(pool));
        let account = json!({"username": "admin", "password": "admin123"});
        server.post("/api/setup/init").json(&account).await;
        let login: Value = server.post("/api/auth/login").json(&account).await.json();
        let auth = format!("Bearer {}", login["access_token"].as_str().unwrap());
        let mut api = Self {
            server,
            auth,
            station: String::new(),
        };
        let (status, station) = api.call(Method::POST, "/api/stations", json!({"name": "Rock"})).await;
        assert_eq!(status, 201, "{station}");
        api.station = format!("/api/stations/{}", station["id"].as_str().unwrap());
        api
    }

    async fn call(&self, method: Method, path: &str, body: Value) -> (u16, Value) {
        let request = self.server.method(method, path).add_header("Authorization", &self.auth);
        let response = request.json(&body).await;
        (response.status_code().as_u16(), response.json())
    }

    async fn get(&self) -> Value {
        self.call(Method::GET, &format!("{}/master-me", self.station), Value::Null).await.1
    }

    /// Saves, and expects to read the same afterwards.
    async fn save(&self, body: Value) -> Value {
        let (status, saved) = self.call(Method::PUT, &format!("{}/master-me", self.station), body).await;
        assert_eq!(status, 200, "{saved}");
        assert_eq!(self.get().await, saved);
        saved
    }

    async fn change_station(&self, body: Value) {
        assert_eq!(self.call(Method::PUT, &self.station, body).await.0, 200);
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn settings_are_kept_as_differences_from_a_preset(pool: PgPool) {
    let api = Api::new(pool).await;
    let default = json!({
        "enabled": false, "preset": "music_general", "settings": {}, "scope": "unmeasured", "target": -16.0,
        "state": "off", "error": null, "is_heard": false, "levels": null
    });
    assert_eq!(api.get().await, default);

    // What is the same as in the preset is no difference.
    let (_, catalog) = api.call(Method::GET, "/api/master-me", Value::Null).await;
    let youtube = catalog["presets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|preset| preset["id"] == "youtube")
        .unwrap();
    let settings = json!({"leveler_speed": youtube["values"]["leveler_speed"], "mono": 1.0, "mscomp_low_attack": 12.3});
    let saved = api
        .save(json!({"enabled": true, "preset": "youtube", "settings": settings, "scope": "all"}))
        .await;
    assert_eq!(saved["settings"], json!({"mono": 1.0, "mscomp_low_attack": 12.3}));
    assert_eq!((&saved["enabled"], &saved["scope"]), (&json!(true), &json!("all")));

    // Everything that is left out stays, but another preset starts from its own values.
    let saved = api.save(json!({"scope": "unmeasured", "preset": "youtube"})).await;
    assert_eq!((&saved["preset"], &saved["settings"]["mono"]), (&json!("youtube"), &json!(1.0)));
    let saved = api.save(json!({"preset": "speech_general"})).await;
    assert_eq!((&saved["settings"], &saved["enabled"]), (&json!({}), &json!(true)));

    for refused in [
        json!({"preset": "loud"}),
        json!({"settings": {"volume": 1}}),
        json!({"settings": {"mono": 0.5}}),
        json!({"settings": {"leveler_speed": 101}}),
        json!({"enabled": false, "settings": {"target": -1}}),
    ] {
        let (status, answer) = api.call(Method::PUT, &format!("{}/master-me", api.station), refused.clone()).await;
        assert_eq!((status, &answer["code"]), (400, &json!("MASTER_ME_SETTINGS_INVALID")), "{refused}");
    }
    assert_eq!(api.get().await, saved, "nothing of a refused request is saved");
}

#[sqlx::test(migrations = "./migrations")]
async fn the_target_is_that_of_the_even_loudness_while_it_is_on(pool: PgPool) {
    let api = Api::new(pool).await;
    assert_eq!(
        api.save(json!({"preset": "youtube", "settings": {"target": -20}})).await["target"],
        -16.0
    );
    api.change_station(json!({"loudness_target": -18.5})).await;
    assert_eq!(api.get().await["target"], -18.5);
    api.change_station(json!({"loudness_enabled": false})).await;
    assert_eq!(api.get().await["target"], -20.0);
    assert_eq!(api.save(json!({"settings": {}})).await["target"], -14.0, "that of the preset");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_station_uses_either_master_me_or_stereo_tool(pool: PgPool) {
    let api = Api::new(pool).await;
    let stereo_tool = format!("{}/stereo-tool", api.station);
    let is_on = async |path: &str| api.call(Method::GET, path, Value::Null).await.1["enabled"] == true;
    api.save(json!({"enabled": true, "settings": {"mono": 1}})).await;
    api.call(Method::PUT, &stereo_tool, json!({"enabled": true})).await;
    assert!(is_on(&stereo_tool).await);
    let master_me = api.get().await;
    assert_eq!(
        (&master_me["enabled"], &master_me["settings"]),
        (&json!(false), &json!({"mono": 1.0}))
    );

    // Settings can be prepared without turning it on.
    api.save(json!({"scope": "all"})).await;
    assert!(is_on(&stereo_tool).await);
    api.save(json!({"enabled": true})).await;
    assert!(!is_on(&stereo_tool).await);
}
