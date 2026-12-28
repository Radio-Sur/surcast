//! Webhooks as the panel manages them. How they are delivered is tested in
//! `src/webhooks/tests.rs`.
mod api_common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::Method;
use axum_test::{TestResponse, TestServer};
use serde_json::{json, Value};
use sqlx::PgPool;
use surcast_backend::events::{EventBus, EventData};
use surcast_backend::webhooks;

const PASSWORD: &str = "safe-password";
const HOOK: &str = "https://example.com/hook";

struct Panel {
    server: TestServer,
    admin: String,
}

impl Panel {
    async fn new(pool: PgPool) -> Self {
        let server = TestServer::new(api_common::create_test_app(pool));
        let mut panel = Self {
            server,
            admin: String::new(),
        };
        let account = json!({"username": "admin", "password": PASSWORD});
        panel.server.post("/api/setup/init").json(&account).await;
        panel.admin = panel.login("admin").await;
        panel
    }

    async fn login(&self, username: &str) -> String {
        let account = json!({"username": username, "password": PASSWORD});
        let response = self.server.post("/api/auth/login").json(&account).await;
        response.json::<Value>()["access_token"].as_str().unwrap().to_owned()
    }

    async fn call(&self, token: &str, method: Method, path: &str, body: Value) -> TestResponse {
        let request = self
            .server
            .method(method, &format!("/api{path}"))
            .add_header("Authorization", format!("Bearer {token}"));
        if body.is_null() {
            request.await
        } else {
            request.json(&body).await
        }
    }

    /// As the administrator, expecting this status.
    async fn expect(&self, status: u16, method: Method, path: &str, body: Value) -> Value {
        let response = self.call(&self.admin, method, path, body).await;
        assert_eq!(response.status_code(), status, "{path}: {}", response.text());
        serde_json::from_str(&response.text()).unwrap_or_default()
    }

    async fn station(&self, name: &str) -> String {
        let station = self.expect(201, Method::POST, "/stations", json!({"name": name})).await;
        station["id"].as_str().unwrap().to_owned()
    }

    /// An account whose only permission is this one on this station.
    async fn manager(&self, username: &str, station: &str, permission: &str) -> String {
        let role = json!({
            "name": username, "description": "", "permissions": [], "all_stations_permissions": [], "all_playlists_permissions": [], "playlists": [],
            "stations": [{"station_id": station, "permissions": [permission]}],
        });
        let role = self.expect(201, Method::POST, "/roles", role).await;
        let user = json!({"username": username, "password": PASSWORD, "role": "user", "role_ids": [role["id"]]});
        self.expect(201, Method::POST, "/users", user).await;
        self.login(username).await
    }
}

fn generic(url: &str) -> Value {
    json!({"name": "Site", "kind": "generic", "events": ["song.changed"], "config": {"url": url}})
}

fn assert_code(response: &TestResponse, status: u16, code: &str) {
    assert_eq!(response.status_code(), status, "{}", response.text());
    assert_eq!(response.json::<Value>()["code"], code);
}

/// A target that keeps the bodies and answers with this status.
async fn target(status: u16) -> (String, Arc<Mutex<Vec<Value>>>) {
    let received = Arc::new(Mutex::new(Vec::new()));
    let notes = received.clone();
    let router = axum::Router::new().fallback(move |axum::Json(body): axum::Json<Value>| async move {
        notes.lock().unwrap().push(body);
        (axum::http::StatusCode::from_u16(status).unwrap(), "details of the target")
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/SECRET", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (url, received)
}

#[sqlx::test(migrations = "./migrations")]
async fn secrets_are_written_but_never_read(pool: PgPool) {
    let panel = Panel::new(pool.clone()).await;
    let base = format!("/stations/{}/webhooks", panel.station("Rock").await);
    let events = json!(["song.changed"]);
    let cases = [
        (
            "generic",
            json!({"url": HOOK, "secret": "SECRET"}),
            json!({"url": HOOK, "has_secret": true}),
        ),
        (
            "discord",
            json!({"url": "https://discord.com/api/webhooks/1/SECRET"}),
            json!({"has_url": true}),
        ),
        (
            "slack",
            json!({"url": "https://hooks.slack.com/services/SECRET"}),
            json!({"has_url": true}),
        ),
        (
            "telegram",
            json!({"chat_id": "-100", "token": "1:SECRET"}),
            json!({"chat_id": "-100", "has_token": true}),
        ),
        (
            "tunein",
            json!({"partner_id": "me", "partner_key": "SECRET", "station_key_id": "s1"}),
            json!({"partner_id": "me", "station_key_id": "s1", "has_partner_key": true}),
        ),
    ];
    for (kind, config, shown) in cases {
        let body = json!({"name": kind, "kind": kind, "events": events, "config": config});
        let created = panel.expect(201, Method::POST, &base, body).await;
        assert_eq!(
            (&created["kind"], &created["config"], &created["enabled"]),
            (&json!(kind), &shown, &json!(true))
        );
        assert_eq!(created["last_delivery"], Value::Null);

        // Absent secrets stay.
        let url = format!("{base}/{}", created["id"].as_str().unwrap());
        let renamed = panel.expect(200, Method::PUT, &url, json!({"name": "New name"})).await;
        assert_eq!((&renamed["name"], &renamed["config"]), (&json!("New name"), &shown));
        let stored: String = sqlx::query_scalar("SELECT config::text FROM webhooks WHERE id = $1::uuid")
            .bind(created["id"].as_str().unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(stored.contains("SECRET"), "{stored}");
        assert!(!(created.to_string() + &renamed.to_string()).contains("SECRET"));
    }

    let list = panel.expect(200, Method::GET, "/stations/rock/webhooks", Value::Null).await;
    assert_eq!(list.as_array().unwrap().len(), 5);
    assert!(!list.to_string().contains("SECRET"), "{list}");

    // Empty removes a secret, unless nothing works without it.
    let id = |index: usize| list[index]["id"].as_str().unwrap();
    let cleared = panel
        .expect(200, Method::PUT, &format!("{base}/{}", id(0)), json!({"config": {"secret": ""}}))
        .await;
    assert_eq!(cleared["config"], json!({"url": HOOK, "has_secret": false}));
    let telegram = panel
        .expect(400, Method::PUT, &format!("{base}/{}", id(3)), json!({"config": {"token": ""}}))
        .await;
    assert_eq!(telegram["code"], "WEBHOOK_INVALID");
}

#[sqlx::test(migrations = "./migrations")]
async fn unusable_settings_are_refused(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let base = format!("/stations/{}/webhooks", panel.station("Rock").await);
    let chat =
        |message: &str| json!({"name": "Chat", "kind": "slack", "events": ["song.changed"], "config": {"url": HOOK}, "message": message});
    let with = |field: &str, value: Value| {
        let mut body = generic(HOOK);
        body[field] = value;
        body
    };
    let telegram = |chat_id: &str, token: &str| json!({"name": "T", "kind": "telegram", "events": ["song.changed"], "config": {"chat_id": chat_id, "token": token}});
    for (body, code) in [
        (with("name", json!(" ")), "WEBHOOK_INVALID"),
        (with("events", json!([])), "WEBHOOK_INVALID"),
        (with("events", json!(["song.unknown"])), "WEBHOOK_INVALID"),
        // Only for webhooks of the server.
        (with("events", json!(["backup.failed"])), "WEBHOOK_INVALID"),
        (
            json!({"name": "x", "events": ["song.changed"], "config": {"url": HOOK}}),
            "WEBHOOK_INVALID",
        ),
        (generic("example.com"), "WEBHOOK_URL_INVALID"),
        (telegram("rock", "1:a"), "WEBHOOK_INVALID"),
        (telegram("@rock", "1:a/../b"), "WEBHOOK_INVALID"),
        (chat("{{titel}}"), "WEBHOOK_TEMPLATE_INVALID"),
        (chat("{{#if title}}"), "WEBHOOK_TEMPLATE_INVALID"),
    ] {
        let refused = panel.expect(400, Method::POST, &base, body.clone()).await;
        assert_eq!(refused["code"], code, "{body}");
    }
    assert_eq!(panel.expect(200, Method::GET, &base, Value::Null).await, json!([]));

    let created = panel.expect(201, Method::POST, &base, chat("{{title}}")).await;
    let url = format!("{base}/{}", created["id"].as_str().unwrap());
    let refused = panel.expect(400, Method::PUT, &url, json!({"kind": "discord"})).await;
    assert_eq!(refused["code"], "WEBHOOK_INVALID");

    for _ in 0..19 {
        panel.expect(201, Method::POST, &base, generic(HOOK)).await;
    }
    let refused = panel.expect(409, Method::POST, &base, generic(HOOK)).await;
    assert_eq!(refused["code"], "WEBHOOK_LIMIT");
    panel.expect(201, Method::POST, "/admin/webhooks", generic(HOOK)).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn managers_stay_within_their_station(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let (rock, jazz) = (panel.station("Rock").await, panel.station("Jazz").await);
    let manager = panel.manager("rocky", &rock, "station.webhooks").await;
    let viewer = panel.manager("viewer", &rock, "station.settings").await;
    let mine = format!("/stations/{rock}/webhooks");
    let created = panel.call(&manager, Method::POST, &mine, generic(HOOK)).await;
    assert_eq!(created.status_code(), 201, "{}", created.text());

    let foreign = panel
        .expect(201, Method::POST, &format!("/stations/{jazz}/webhooks"), generic(HOOK))
        .await;
    let server = panel.expect(201, Method::POST, "/admin/webhooks", generic(HOOK)).await;
    for id in [&foreign["id"], &server["id"]] {
        let id = id.as_str().unwrap();
        // Through the own station as well as through the other one.
        for base in [mine.clone(), format!("/stations/{jazz}/webhooks")] {
            for (method, path, body) in [
                (Method::PUT, format!("{base}/{id}"), generic(HOOK)),
                (Method::DELETE, format!("{base}/{id}"), Value::Null),
                (Method::POST, format!("{base}/{id}/test"), json!({})),
                (Method::GET, format!("{base}/{id}/deliveries"), Value::Null),
            ] {
                let response = panel.call(&manager, method, &path, body).await;
                assert_code(&response, 404, "NOT_FOUND");
            }
        }
    }
    let preview = json!({"event_type": "song.changed"});
    for path in ["", "/preview"] {
        for (token, base) in [(&manager, "/admin/webhooks"), (&viewer, mine.as_str())] {
            let response = panel.call(token, Method::POST, &format!("{base}{path}"), preview.clone()).await;
            assert_code(&response, 403, "PERMISSION_DENIED");
        }
    }
    assert_code(
        &panel.call(&viewer, Method::GET, &mine, Value::Null).await,
        403,
        "PERMISSION_DENIED",
    );
    let list = panel.expect(200, Method::GET, "/admin/webhooks", Value::Null).await;
    assert_eq!(list.as_array().unwrap().len(), 1, "webhooks of stations are not listed here");
    assert_eq!(list[0]["station_id"], Value::Null);
}

#[sqlx::test(migrations = "./migrations")]
async fn only_administrators_reach_the_servers_network(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let rock = panel.station("Rock").await;
    let manager = panel.manager("rocky", &rock, "station.webhooks").await;
    let base = format!("/stations/{rock}/webhooks");
    let (url, received) = target(200).await;
    let refused = panel.call(&manager, Method::POST, &base, generic(&url)).await;
    assert_code(&refused, 400, "WEBHOOK_TARGET_PRIVATE");

    // The name gives nothing away until it is resolved.
    let named = generic(&url.replace("127.0.0.1", "localhost"));
    let created = panel.call(&manager, Method::POST, &base, named.clone()).await;
    assert_eq!(created.status_code(), 201, "{}", created.text());
    let hook = format!("{base}/{}", created.json::<Value>()["id"].as_str().unwrap());
    let result: Value = panel.call(&manager, Method::POST, &format!("{hook}/test"), json!({})).await.json();
    assert_eq!((&result["state"], &result["error"]), (&json!("failed"), &json!("address_refused")));
    assert!(received.lock().unwrap().is_empty());

    // The permission belongs to whoever saved the webhook last.
    panel.expect(200, Method::PUT, &hook, named).await;
    let result = panel.expect(200, Method::POST, &format!("{hook}/test"), json!({})).await;
    assert_eq!(result["state"], "delivered");
    assert_eq!(received.lock().unwrap().len(), 1);

    let private = panel.expect(201, Method::POST, &base, generic(&url)).await;
    let private = format!("{base}/{}", private["id"].as_str().unwrap());
    let renamed = panel.call(&manager, Method::PUT, &private, json!({"name": "Mine"})).await;
    assert_code(&renamed, 400, "WEBHOOK_TARGET_PRIVATE");
    let off = panel.call(&manager, Method::PUT, &private, json!({"enabled": false})).await;
    assert_eq!(off.status_code(), 200, "{}", off.text());
}

#[sqlx::test(migrations = "./migrations")]
async fn a_test_reports_the_answer_but_not_its_text(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let base = format!("/stations/{}/webhooks", panel.station("Rock").await);
    let (url, received) = target(403).await;
    let body = json!({"name": "Chat", "kind": "slack", "events": ["station.started", "station.stopped"], "config": {"url": url}});
    let created = panel.expect(201, Method::POST, &base, body).await;
    let hook = format!("{base}/{}", created["id"].as_str().unwrap());

    let result = panel.expect(200, Method::POST, &format!("{hook}/test"), json!({})).await;
    assert_eq!(
        (
            &result["event_type"],
            &result["state"],
            &result["attempts"],
            &result["response_status"],
            &result["error"]
        ),
        (
            &json!("station.started"),
            &json!("failed"),
            &json!(1),
            &json!(403),
            &json!("status")
        )
    );
    panel
        .expect(200, Method::POST, &format!("{hook}/test"), json!({"event_type": "song.changed"}))
        .await;
    let refused = panel
        .expect(400, Method::POST, &format!("{hook}/test"), json!({"event_type": "backup.failed"}))
        .await;
    assert_eq!(refused["code"], "WEBHOOK_INVALID");
    assert_eq!(
        *received.lock().unwrap(),
        [
            json!({"text": "Rock is on air."}),
            json!({"text": "Now playing on Rock: Paper Lanterns – Midnight Signal"})
        ]
    );

    let page = panel
        .expect(200, Method::GET, &format!("{hook}/deliveries?per_page=1"), Value::Null)
        .await;
    assert_eq!(
        (&page["total"], &page["page"], &page["per_page"]),
        (&json!(2), &json!(1), &json!(1))
    );
    assert_eq!(page["deliveries"][0]["event_type"], "song.changed");
    let list = panel.expect(200, Method::GET, &base, Value::Null).await;
    assert_eq!(list[0]["last_delivery"], page["deliveries"][0]);
    for answer in [&result, &page, &list] {
        assert!(
            !answer.to_string().contains("SECRET") && !answer.to_string().contains("details"),
            "{answer}"
        );
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn the_preview_shows_the_text_or_the_mistake(pool: PgPool) {
    let panel = Panel::new(pool).await;
    let base = format!("/stations/{}/webhooks", panel.station("Rock & Roll").await);
    for (path, event, message, expected) in [
        (
            &*base,
            "song.changed",
            "{{station}}: {{title}}",
            json!({"text": "Rock & Roll: Midnight Signal", "error": null}),
        ),
        (
            &*base,
            "station.started",
            "",
            json!({"text": "Rock & Roll is on air.", "error": null}),
        ),
        (
            &*base,
            "song.changed",
            "{{nope}}",
            json!({"text": null, "error": "unknown tag \"nope\""}),
        ),
        (
            "/admin/webhooks",
            "backup.failed",
            "{{error}}",
            json!({"text": "No space left on the disk", "error": null}),
        ),
    ] {
        let body = json!({"event_type": event, "message": message});
        assert_eq!(panel.expect(200, Method::POST, &format!("{path}/preview"), body).await, expected);
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn saved_webhooks_get_events(pool: PgPool) {
    let panel = Panel::new(pool.clone()).await;
    let rock = panel.station("Rock").await;
    let events = EventBus::new();
    webhooks::spawn(pool, events.clone());
    let base = format!("/stations/{rock}/webhooks");
    let (url, received) = target(200).await;
    let mut body = generic(&url);
    body["events"] = json!(["station.stopped", "station.started", "station.started"]);
    let created = panel.expect(201, Method::POST, &base, body).await;
    assert_eq!(created["events"], json!(["station.started", "station.stopped"]));

    events.publish(rock.parse().ok(), EventData::StationStarted {});
    let hook = format!("{base}/{}", created["id"].as_str().unwrap());
    for _ in 0..200 {
        let list = panel.expect(200, Method::GET, &base, Value::Null).await;
        if list[0]["last_delivery"]["state"] == "delivered" {
            assert_eq!(received.lock().unwrap()[0]["station"], json!({"name": "Rock", "slug": "rock"}));
            panel.expect(204, Method::DELETE, &hook, Value::Null).await;
            panel.expect(404, Method::DELETE, &hook, Value::Null).await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the event did not arrive");
}
