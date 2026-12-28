mod api_common;

use axum::http::Method;
use axum_test::TestServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use surcast_backend::tts::repository;
use uuid::Uuid;

struct Api {
    server: TestServer,
    token: String,
    station_id: String,
}

impl Api {
    async fn new(pool: PgPool) -> Self {
        let server = TestServer::new(api_common::create_test_app(pool));
        let credentials = json!({"username": "admin", "password": "admin123"});
        server.post("/api/setup/init").json(&credentials).await;
        let login = server.post("/api/auth/login").json(&credentials).await;
        let token = login.json::<Value>()["access_token"].as_str().unwrap().to_string();
        let mut api = Self {
            server,
            token,
            station_id: String::new(),
        };
        api.station_id = api.station("TTS Station").await;
        api
    }

    async fn request(&self, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut request = self
            .server
            .method(method, path)
            .add_header("Authorization", &format!("Bearer {}", self.token));
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.await;
        let text = response.text();
        let body = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap()
        };
        (response.status_code().as_u16(), body)
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        self.request(Method::GET, path, None).await
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.request(Method::POST, path, Some(body)).await
    }

    async fn put(&self, path: &str, body: Value) -> (u16, Value) {
        self.request(Method::PUT, path, Some(body)).await
    }

    async fn delete(&self, path: &str) -> (u16, Value) {
        self.request(Method::DELETE, path, None).await
    }

    async fn create(&self, path: &str, body: Value) -> String {
        let (status, body) = self.post(path, body).await;
        assert_eq!(status, 201, "POST {path}: {body}");
        body["id"].as_str().unwrap().to_string()
    }

    async fn station(&self, name: &str) -> String {
        self.create("/api/stations", json!({ "name": name })).await
    }

    async fn playlist(&self) -> String {
        self.create("/api/playlists", json!({"name": "Hits"})).await
    }

    async fn template(&self, kind: &str, content: &str) -> String {
        self.create("/api/admin/tts/templates", template(kind, content)).await
    }

    fn rules_path(&self) -> String {
        format!("/api/stations/{}/tts/rules", self.station_id)
    }
}

fn template(kind: &str, content: &str) -> Value {
    json!({"name": "Announcement", "kind": kind, "content": content, "language": "pl-PL"})
}

fn with(mut base: Value, changes: Value) -> Value {
    base.as_object_mut().unwrap().extend(changes.as_object().unwrap().clone());
    base
}

fn rule(template_id: &str, changes: Value) -> Value {
    with(
        json!({"template_id": template_id, "trigger": "song", "placement": "before"}),
        changes,
    )
}

fn settings(elevenlabs: Value) -> Value {
    json!({
        "retention_hours": 48,
        "script_timeout_seconds": 60,
        "providers": [
            {"provider": "gtts", "enabled": false},
            with(json!({"provider": "elevenlabs", "enabled": true, "voice": "adam", "model": "m1"}), elevenlabs),
            {"provider": "edge", "enabled": true, "voice": "pl-PL-ZofiaNeural"},
        ]
    })
}

#[sqlx::test(migrations = "./migrations")]
async fn settings_round_trip_never_reveals_the_api_key(pool: PgPool) {
    const PATH: &str = "/api/admin/tts/settings";
    const KEY: &str = "sk-very-secret";
    let api = Api::new(pool.clone()).await;

    for (change, stored) in [
        (json!({ "api_key": KEY }), KEY),
        (json!({}), KEY),
        (json!({"api_key": null}), KEY),
        (json!({"api_key": ""}), ""),
    ] {
        let (status, saved) = api.put(PATH, settings(change)).await;
        assert_eq!(status, 200, "{saved}");
        let (_, loaded) = api.get(PATH).await;
        assert_eq!(saved, loaded);
        assert!(!saved.to_string().contains(KEY));
        assert_eq!(
            saved,
            json!({
                "retention_hours": 48,
                "script_timeout_seconds": 60,
                "providers": [
                    {"provider": "gtts", "enabled": false, "has_api_key": false, "voice": "", "model": ""},
                    {"provider": "elevenlabs", "enabled": true, "has_api_key": !stored.is_empty(), "voice": "adam", "model": "m1"},
                    {"provider": "edge", "enabled": true, "has_api_key": false, "voice": "pl-PL-ZofiaNeural", "model": ""},
                ]
            })
        );
        let key: String = sqlx::query_scalar("SELECT api_key FROM tts_providers WHERE provider = 'elevenlabs'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(key, stored);
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn invalid_settings_are_rejected_without_echoing_the_key(pool: PgPool) {
    const PATH: &str = "/api/admin/tts/settings";
    let api = Api::new(pool).await;
    let (_, before) = api.get(PATH).await;
    let valid = settings(json!({"api_key": "sk-very-secret"}));
    let provider = |name: &str| json!({"provider": name, "enabled": true, "api_key": "sk-very-secret"});

    for change in [
        json!({"retention_hours": -1}),
        json!({"script_timeout_seconds": 0}),
        json!({"script_timeout_seconds": 301}),
        json!({"providers": [provider("edge"), provider("gtts")]}),
        json!({"providers": [provider("edge"), provider("gtts"), provider("gtts")]}),
        json!({"providers": [provider("edge"), provider("gtts"), provider("elevenlabs"), provider("edge")]}),
    ] {
        let (status, body) = api.put(PATH, with(valid.clone(), change.clone())).await;
        assert_eq!((status, &body["code"]), (400, &json!("TTS_SETTINGS_INVALID")), "{change}");
        assert!(!body.to_string().contains("sk-very-secret"));
    }
    let mistyped = json!({"providers": "sk-very-secret"});
    let (_, body) = api.put(PATH, with(valid, mistyped)).await;
    assert_eq!(body["code"], "BAD_REQUEST");
    assert!(!body.to_string().contains("sk-very-secret"));
    assert_eq!(api.get(PATH).await.1, before);
}

#[sqlx::test(migrations = "./migrations")]
async fn templates_can_be_created_edited_and_deleted(pool: PgPool) {
    const PATH: &str = "/api/admin/tts/templates";
    let api = Api::new(pool).await;

    let voices = json!({"voices": {"edge": "pl-PL-ZofiaNeural"}});
    let id = api.create(PATH, with(template("handlebars", "Teraz {{next.title}}"), voices)).await;
    let (status, updated) = api
        .put(
            &format!("{PATH}/{id}"),
            with(template("handlebars", "Teraz {{next.artist}}"), json!({"name": "  Jingle  "})),
        )
        .await;
    assert_eq!(status, 200, "{updated}");
    assert_eq!(updated["name"], "Jingle");
    assert_eq!(updated["content"], "Teraz {{next.artist}}");
    assert_eq!(updated["voices"], json!({}));
    assert_eq!(api.get(PATH).await.1, json!([updated]));

    let (_, options) = api.get(&format!("/api/stations/{}/tts/templates", api.station_id)).await;
    assert_eq!(options, json!([{"id": id, "name": "Jingle", "kind": "handlebars"}]));

    assert_eq!(api.delete(&format!("{PATH}/{id}")).await.0, 204);
    assert_eq!(api.delete(&format!("{PATH}/{id}")).await.0, 404);
    assert_eq!(api.put(&format!("{PATH}/{id}"), template("handlebars", "x")).await.0, 404);
    assert_eq!(api.get(PATH).await.1, json!([]));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_changed_template_forgets_how_long_its_speech_was(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let id = api.template("handlebars", "Hello").await;
    let path = format!("/api/admin/tts/templates/{id}");
    let id: Uuid = id.parse().unwrap();
    let length = async || -> Option<i32> {
        sqlx::query_scalar("SELECT last_clip_ms FROM tts_templates")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let mut saved = template("handlebars", "Hello");
    for (change, expected) in [
        (json!({"name": "Renamed"}), Some(35_000)),
        (json!({"content": "Hi"}), None),
        (json!({"language": "en-US"}), None),
        (json!({"voices": {"edge": "en-US-EmmaNeural"}}), None),
    ] {
        let before = repository::find_template(&pool, id).await.unwrap().unwrap();
        repository::save_clip_length(&pool, &before, 35_000).await.unwrap();
        assert_eq!(length().await, Some(35_000));
        saved = with(saved, change.clone());
        assert_eq!(api.put(&path, saved.clone()).await.0, 200);
        assert_eq!(length().await, expected, "{change}");
        // Speech that was in the making is about the old template.
        repository::save_clip_length(&pool, &before, 34_000).await.unwrap();
        assert_eq!(length().await, expected, "{change}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn invalid_templates_are_rejected(pool: PgPool) {
    let api = Api::new(pool).await;
    let valid = template("handlebars", "Hello");
    for change in [
        json!({"name": "   "}),
        json!({"name": "x".repeat(256)}),
        json!({"content": "x".repeat(100_001)}),
        json!({"content": "{{#if next}}"}),
        json!({"content": "{{nxt.title}}"}),
        json!({"language": ""}),
        json!({"language": "pl_PL"}),
        json!({"language": "a".repeat(36)}),
    ] {
        let (status, body) = api.post("/api/admin/tts/templates", with(valid.clone(), change)).await;
        assert_eq!((status, &body["code"]), (400, &json!("TTS_TEMPLATE_INVALID")), "{body}");
    }
    // The limit counts characters, not bytes.
    api.create("/api/admin/tts/templates", with(valid, json!({"name": "ż".repeat(255)})))
        .await;
}

#[sqlx::test(migrations = "./migrations")]
async fn a_template_used_by_a_rule_cannot_be_deleted(pool: PgPool) {
    let api = Api::new(pool).await;
    let template_id = api.template("handlebars", "Hello").await;
    let rule_id = api.create(&api.rules_path(), rule(&template_id, json!({}))).await;
    let path = format!("/api/admin/tts/templates/{template_id}");

    let (status, body) = api.delete(&path).await;
    assert_eq!((status, &body["code"]), (409, &json!("TTS_TEMPLATE_IN_USE")));

    assert_eq!(api.delete(&format!("{}/{rule_id}", api.rules_path())).await.0, 204);
    assert_eq!(api.delete(&path).await.0, 204);
}

#[sqlx::test(migrations = "./migrations")]
async fn rules_can_be_created_edited_and_deleted(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let template_id = api.template("handlebars", "Hello").await;
    let schedule = rule(
        &template_id,
        json!({"trigger": "schedule", "times": ["08:30", "12:15:30"], "days": [0, 6]}),
    );
    let (status, created) = api.post(&api.rules_path(), schedule).await;
    assert_eq!(status, 201, "{created}");
    assert_eq!(created["times"], json!(["08:30:00", "12:15:30"]));
    assert_eq!(created["days"], json!([0, 6]));
    assert_eq!(created["enabled"], true);

    // Both times may already have passed today; the rule must not catch up.
    let fired = "SELECT songs_counter, last_fired_at > NOW() - INTERVAL '1 minute' FROM station_tts_rules";
    assert_eq!(
        sqlx::query_as::<_, (i32, Option<bool>)>(fired).fetch_one(&pool).await.unwrap(),
        (0, Some(true))
    );
    sqlx::query("UPDATE station_tts_rules SET songs_counter = 3, last_fired_at = NOW() - INTERVAL '1 day'")
        .execute(&pool)
        .await
        .unwrap();

    let path = format!("{}/{}", api.rules_path(), created["id"].as_str().unwrap());
    let change = json!({"match_artist": "  Queen ", "every_n": 4, "window_start": "22:00", "window_end": "06:00"});
    let (status, updated) = api.put(&path, rule(&template_id, change)).await;
    assert_eq!(status, 200, "{updated}");
    assert_eq!(updated["match_artist"], "Queen");
    assert_eq!(updated["every_n"], 4);
    assert_eq!(updated["times"], json!([]));
    assert_eq!(updated["window_start"], "22:00:00");
    assert_eq!(
        sqlx::query_as::<_, (i32, Option<bool>)>(fired).fetch_one(&pool).await.unwrap(),
        (0, Some(true))
    );

    // The slug works wherever the id does.
    let slug: String = sqlx::query_scalar("SELECT slug FROM stations").fetch_one(&pool).await.unwrap();
    assert_eq!(api.get(&format!("/api/stations/{slug}/tts/rules")).await.1, json!([updated]));
    assert_eq!(api.delete(&path).await.0, 204);
    assert_eq!(api.get(&api.rules_path()).await.1, json!([]));
}

#[sqlx::test(migrations = "./migrations")]
async fn invalid_rules_are_rejected(pool: PgPool) {
    let api = Api::new(pool).await;
    let template_id = api.template("handlebars", "Hello").await;
    let playlist_id = api.playlist().await;
    for change in [
        json!({"template_id": Uuid::new_v4()}),
        json!({"playlist_id": Uuid::new_v4()}),
        json!({"trigger": "playlist_start"}),
        json!({"trigger": "playlist_end"}),
        json!({"trigger": "schedule"}),
        json!({"trigger": "schedule", "times": ["08:00"], "playlist_id": playlist_id}),
        json!({"trigger": "schedule", "times": ["08:00"], "match_title": "x"}),
        json!({"days": [7]}),
        json!({"days": [-1]}),
        json!({"days": [1, 1]}),
        json!({"window_start": "08:00"}),
        json!({"window_end": "08:00"}),
        json!({"every_n": 0}),
        json!({"trigger": "interval", "every_minutes": 0}),
        json!({"trigger": "interval", "playlist_id": playlist_id}),
        json!({"mode": "overlay", "overlay_offset_ms": 60_001}),
        json!({"mode": "overlay", "duck_db": 0.5}),
        json!({"every_n": 1001}),
        json!({"pregenerate_songs": 0}),
        json!({"pregenerate_songs": 101}),
        json!({"match_album": "x".repeat(256)}),
        json!({"name": "x".repeat(256)}),
        json!({"valid_from": "2026-02-01", "valid_until": "2026-01-31"}),
    ] {
        let (status, body) = api.post(&api.rules_path(), rule(&template_id, change.clone())).await;
        assert_eq!((status, &body["code"]), (400, &json!("TTS_RULE_INVALID")), "{change}: {body}");
    }
    assert_eq!(api.get(&api.rules_path()).await.1, json!([]));
}

#[sqlx::test(migrations = "./migrations")]
async fn templates_unknown_in_advance_cannot_be_pregenerated(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let playlist_id = api.playlist().await;
    let songs_ahead = json!({"pregenerate": "songs_ahead"});
    let whole_playlist = json!({"pregenerate": "playlist", "playlist_id": playlist_id});

    let python = api.template("python", "print('hello')").await;
    let clock = api.template("handlebars", "Jest {{time}}").await;
    let prev = api.template("handlebars", "To był {{prev.title}}").await;
    let plain = api.template("handlebars", "Hello").await;
    let every_quarter = json!({"pregenerate": "songs_ahead", "trigger": "interval", "every_minutes": 15});
    for (template_id, change, tag) in [
        (&python, &songs_ahead, "python"),
        (&clock, &songs_ahead, "time"),
        (&prev, &whole_playlist, "prev.title"),
        (&plain, &every_quarter, "schedule"),
    ] {
        let request = rule(template_id, change.clone());
        let (status, body) = api.post(&api.rules_path(), request.clone()).await;
        assert_eq!((status, &body["code"]), (409, &json!("TTS_PREGENERATE_CONFLICT")), "{tag}: {body}");
        assert!(body["error"].as_str().unwrap().contains(tag), "{body}");
        let (status, body) = api.post("/api/admin/tts/conflicts", request).await;
        assert_eq!((status, body), (200, json!({"conflicts": [tag]})));
    }

    // A chart is always played in order, so the previous song is known.
    sqlx::query("UPDATE playlists SET mode = 'chart'").execute(&pool).await.unwrap();
    let request = rule(&prev, whole_playlist);
    let (_, body) = api.post("/api/admin/tts/conflicts", request.clone()).await;
    assert_eq!(body, json!({"conflicts": []}));
    api.create(&api.rules_path(), request).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn editing_a_template_respects_the_rules_that_pregenerate_it(pool: PgPool) {
    let api = Api::new(pool).await;
    let template_id = api.template("handlebars", "Hello").await;
    let change = json!({"name": "Morning", "pregenerate": "songs_ahead"});
    let rule_id = api.create(&api.rules_path(), rule(&template_id, change)).await;
    let path = format!("/api/admin/tts/templates/{template_id}");
    let clock = template("handlebars", "Jest {{time}}");

    let (status, body) = api.put(&path, clock.clone()).await;
    assert_eq!((status, &body["code"]), (409, &json!("TTS_PREGENERATE_CONFLICT")), "{body}");
    let message = body["error"].as_str().unwrap();
    assert!(message.contains("Morning") && message.contains("time"), "{message}");
    assert_eq!(api.get("/api/admin/tts/templates").await.1[0]["content"], "Hello");

    let just_in_time = rule(&template_id, json!({}));
    assert_eq!(api.put(&format!("{}/{rule_id}", api.rules_path()), just_in_time).await.0, 200);
    assert_eq!(api.put(&path, clock).await.0, 200);
}

#[sqlx::test(migrations = "./migrations")]
async fn rules_and_blocks_of_another_station_are_not_found(pool: PgPool) {
    let api = Api::new(pool).await;
    let other = api.station("Other Station").await;
    let template_id = api.template("handlebars", "Hello").await;
    let rule_id = api.create(&api.rules_path(), rule(&template_id, json!({}))).await;

    let foreign = format!("/api/stations/{other}/tts/rules/{rule_id}");
    assert_eq!(api.put(&foreign, rule(&template_id, json!({}))).await.0, 404);
    assert_eq!(api.delete(&foreign).await.0, 404);
    assert_eq!(api.get(&api.rules_path()).await.1.as_array().unwrap().len(), 1);
    let missing = format!("/api/stations/{}/tts/rules", Uuid::new_v4());
    assert_eq!(api.get(&missing).await.0, 404);
    assert_eq!(api.post(&missing, rule(&template_id, json!({}))).await.0, 404);

    let blocks = format!("/api/stations/{}/tts/blocks", api.station_id);
    let item_id = api.create(&blocks, json!({ "template_id": template_id })).await;
    let regenerate = |station: &str| format!("/api/stations/{station}/tts/blocks/{item_id}/regenerate");
    assert_eq!(api.request(Method::POST, &regenerate(&other), None).await.0, 404);
    assert_eq!(api.request(Method::POST, &regenerate(&api.station_id), None).await.0, 202);
}

#[sqlx::test(migrations = "./migrations")]
async fn preview_reports_template_errors_in_the_body(pool: PgPool) {
    const PATH: &str = "/api/admin/tts/preview";
    let api = Api::new(pool).await;
    let request = |content: &str| json!({"kind": "handlebars", "content": content, "language": "pl-PL"});

    let (status, body) = api.post(PATH, request("Radio {{station.name}}")).await;
    assert_eq!(status, 200);
    assert!(body["text"].as_str().unwrap().starts_with("Radio "), "{body}");
    assert_eq!(body["error"], Value::Null);

    let (status, body) = api.post(PATH, request("{{#if next}}")).await;
    assert_eq!(status, 200);
    assert_eq!(body["text"], Value::Null);
    assert!(!body["error"].as_str().unwrap().is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn tts_is_closed_to_non_admins(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let template_id = api.template("handlebars", "Hello").await;
    assert_eq!(api.server.get("/api/admin/tts/settings").await.status_code(), 401);
    assert_eq!(api.server.get(&api.rules_path()).await.status_code(), 401);

    sqlx::query("UPDATE users SET role = 'demo'").execute(&pool).await.unwrap();
    for (method, path, body) in [
        (Method::GET, "/api/admin/tts/settings".to_owned(), None),
        (Method::PUT, "/api/admin/tts/settings".to_owned(), Some(settings(json!({})))),
        (Method::GET, "/api/admin/tts/templates".to_owned(), None),
        (
            Method::POST,
            "/api/admin/tts/templates".to_owned(),
            Some(template("python", "print(1)")),
        ),
        (Method::DELETE, format!("/api/admin/tts/templates/{template_id}"), None),
        (
            Method::POST,
            "/api/admin/tts/preview".to_owned(),
            Some(template("python", "print(1)")),
        ),
        (Method::POST, "/api/admin/tts/python/setup".to_owned(), None),
        (
            Method::POST,
            "/api/admin/tts/python/packages".to_owned(),
            Some(json!({"requirement": "feedparser"})),
        ),
        (Method::GET, api.rules_path(), None),
    ] {
        let (status, _) = api.request(method.clone(), &path, body).await;
        assert_eq!(status, 403, "{method} {path}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn speech_can_lie_over_the_program(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let template_id = api.template("handlebars", "Hello").await;
    let play_settings = |value: &Value| json!([value["mode"], value["overlay_offset_ms"], value["duck_db"], value["overlay_target"]]);
    let (_, created) = api.post(&api.rules_path(), rule(&template_id, json!({}))).await;
    assert_eq!(play_settings(&created), json!(["insert", 1000, -12.0, "song"]));
    let change = json!({"mode": "overlay", "overlay_offset_ms": 0, "duck_db": -40, "overlay_target": "block"});
    let path = format!("{}/{}", api.rules_path(), created["id"].as_str().unwrap());
    let (_, updated) = api.put(&path, rule(&template_id, change)).await;
    assert_eq!(play_settings(&updated), json!(["overlay", 0, -40.0, "block"]));
    assert_eq!(api.get(&api.rules_path()).await.1, json!([updated]));

    let blocks = format!("/api/stations/{}/tts/blocks", api.station_id);
    let (status, body) = api.post(&blocks, json!({"template_id": template_id, "mode": "overlay"})).await;
    assert_eq!((status, &body["code"]), (409, &json!("STREAM_NOT_PLAYING")));
    let anchor = api.create(&blocks, json!({ "template_id": template_id })).await;
    let over = json!({"template_id": template_id, "queue_item_id": anchor, "placement": "after", "mode": "overlay", "duck_db": -6});
    api.create(&blocks, over).await;
    let (_, queue) = api.get(&format!("/api/stations/{}/queue", api.station_id)).await;
    let block = &queue[1]["tts"];
    assert_eq!(play_settings(block), json!(["overlay", 1000, -6.0, "song"]));
    assert_eq!((&block["anchor_item_id"], &block["placement"]), (&json!(anchor), &json!("after")));
}

#[sqlx::test(migrations = "./migrations")]
async fn speech_can_be_written_for_one_block(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let lasting = api.template("handlebars", "Hello").await;
    let blocks = format!("/api/stations/{}/tts/blocks", api.station_id);
    let once = |changes: Value| json!({"one_off": with(json!({"content": "Coming up: {{next.title}}.", "language": "en-US"}), changes)});

    api.create(&blocks, once(json!({}))).await;
    let voices = json!({"edge": "en-US-AriaNeural"});
    api.create(&blocks, once(json!({"name": " Concert ", "voices": voices}))).await;
    api.create(&blocks, once(json!({"kind": "python", "content": "print(1)"}))).await;
    let (_, queue) = api.get(&format!("/api/stations/{}/queue", api.station_id)).await;
    let titles = [0, 1, 2].map(|index: usize| queue[index]["title"].as_str().unwrap());
    assert_eq!(titles, ["Coming up: ….", "Concert", "TTS"]);

    // It is there for its block only: not to choose, to edit or to delete.
    let one_off = queue[0]["tts"]["template_id"].as_str().unwrap();
    for path in [
        "/api/admin/tts/templates".to_owned(),
        format!("/api/stations/{}/tts/templates", api.station_id),
    ] {
        let (_, listed) = api.get(&path).await;
        assert_eq!((listed.as_array().unwrap().len(), &listed[0]["id"]), (1, &json!(lasting)), "{path}");
    }
    let path = format!("/api/admin/tts/templates/{one_off}");
    assert_eq!(api.put(&path, template("handlebars", "Changed")).await.0, 404);
    assert_eq!(api.delete(&path).await.0, 404);
    assert_eq!(api.post(&api.rules_path(), rule(one_off, json!({}))).await.0, 400);

    for body in [
        json!({}),
        with(once(json!({})), json!({"template_id": lasting})),
        once(json!({"content": " "})),
        once(json!({"content": "{{nobody.knows}}"})),
        once(json!({"language": "no language"})),
        once(json!({"name": "x".repeat(256)})),
    ] {
        let (status, answer) = api.post(&blocks, body.clone()).await;
        assert_eq!((status, &answer["code"]), (400, &json!("TTS_TEMPLATE_INVALID")), "{body}");
    }
    let templates: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tts_templates")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(templates, 4, "what was refused leaves nothing behind");
}

#[sqlx::test(migrations = "./migrations")]
async fn speech_can_be_marked_to_stay_in_recordings(pool: PgPool) {
    let api = Api::new(pool.clone()).await;
    let template_id = api.template("handlebars", "Hello").await;
    let (status, created) = api.post(&api.rules_path(), rule(&template_id, json!({}))).await;
    assert_eq!((status, &created["keep_in_recordings"]), (201, &json!(false)));
    let path = format!("{}/{}", api.rules_path(), created["id"].as_str().unwrap());
    for (change, expected) in [(json!({"keep_in_recordings": true}), true), (json!({}), false)] {
        let (status, updated) = api.put(&path, rule(&template_id, change)).await;
        assert_eq!((status, &updated["keep_in_recordings"]), (200, &json!(expected)));
        assert_eq!(api.get(&api.rules_path()).await.1, json!([updated]));
    }

    let blocks = format!("/api/stations/{}/tts/blocks", api.station_id);
    let first = api.create(&blocks, json!({ "template_id": template_id })).await;
    let marked = json!({"template_id": template_id, "keep_in_recordings": true});
    api.create(&blocks, marked).await;
    let over = json!({"template_id": template_id, "queue_item_id": first, "mode": "overlay", "keep_in_recordings": true});
    api.create(&blocks, over).await;
    let (_, queue) = api.get(&format!("/api/stations/{}/queue", api.station_id)).await;
    // The overlay stands in front of what it lies over.
    let marks = [0, 1, 2].map(|index: usize| {
        let block = &queue[index]["tts"];
        json!([block["mode"], block["keep_in_recordings"]])
    });
    assert_eq!(marks, [json!(["overlay", true]), json!(["insert", false]), json!(["insert", true])]);

    let kept = async || {
        let station = api.station_id.parse().unwrap();
        let rows = surcast_backend::stations::repository::find_station_song_info(&pool, station, "/music")
            .await
            .unwrap();
        rows.iter().map(|row| row.keep_in_recordings).collect::<Vec<bool>>()
    };
    assert_eq!(kept().await, [true, false, true]);
    // The speech of an ad break is advertising.
    sqlx::query("UPDATE tts_blocks SET ad_group = gen_random_uuid()")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(kept().await, [false, false, false]);
}
