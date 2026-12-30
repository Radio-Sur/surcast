//! The worker with a real database and a target that only takes notes.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::Router;
use chrono::Utc;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::PgPool;
use uuid::Uuid;

use super::sender::Sender;
use super::worker::Worker;
use crate::events::{EventBus, EventData, OnAirKind};
use crate::test_db::run_with_test_db;

struct Received {
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
}

impl Received {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }

    /// Title of a generic delivery.
    fn title(&self) -> String {
        self.json()["data"]["title"].as_str().unwrap_or_default().to_owned()
    }
}

#[derive(Default)]
struct Notes {
    received: Vec<Received>,
    /// Status and `Retry-After` or `Location` of the next answers, then 204.
    answers: VecDeque<(u16, &'static str)>,
}

/// `/slow` never answers.
#[derive(Clone)]
struct Target {
    port: u16,
    notes: Arc<Mutex<Notes>>,
}

impl Target {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = Self {
            port: listener.local_addr().unwrap().port(),
            notes: Arc::default(),
        };
        let router = Router::new().fallback(Self::answer).with_state(target.clone());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        target
    }

    async fn answer(State(target): State<Self>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> impl IntoResponse {
        let slow = uri.path() == "/slow";
        let (status, detail) = {
            let mut notes = target.notes.lock().unwrap();
            notes.received.push(Received {
                method,
                uri,
                headers,
                body,
            });
            notes.answers.pop_front().unwrap_or((204, ""))
        };
        if slow {
            std::future::pending::<()>().await;
        }
        let header = if (300..400).contains(&status) { "location" } else { "retry-after" };
        (StatusCode::from_u16(status).unwrap(), [(header, detail)], "a body with details")
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn answer_with(&self, answers: &[(u16, &'static str)]) {
        self.notes.lock().unwrap().answers.extend(answers);
    }

    fn count(&self) -> usize {
        self.notes.lock().unwrap().received.len()
    }

    async fn take(&self, count: usize) -> Vec<Received> {
        eventually("requests at the target", async || self.count() >= count).await;
        std::mem::take(&mut self.notes.lock().unwrap().received)
    }
}

async fn eventually(what: &str, condition: impl AsyncFn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !condition().await {
        assert!(Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

struct Setup {
    db: PgPool,
    events: Arc<EventBus>,
    worker: Arc<Worker>,
    target: Target,
    station: Uuid,
}

impl Setup {
    async fn new(db: &PgPool) -> Self {
        let user: Uuid = sqlx::query_scalar("INSERT INTO users (username, password_hash) VALUES ('owner', 'x') RETURNING id")
            .fetch_one(db)
            .await
            .unwrap();
        let station = sqlx::query_scalar("INSERT INTO stations (name, slug, created_by) VALUES ('Rock <FM>', 'rock', $1) RETURNING id")
            .bind(user)
            .fetch_one(db)
            .await
            .unwrap();
        let target = Target::start().await;
        let base = target.url("");
        let sender: &'static Sender = Box::leak(Box::new(Sender::new(&base, &base)));
        Self {
            db: db.clone(),
            events: EventBus::new(),
            worker: Worker::new(db.clone(), sender),
            target,
            station,
        }
    }

    async fn started(db: &PgPool) -> Self {
        let setup = Self::new(db).await;
        setup.worker.clone().start(&setup.events);
        setup
    }

    async fn webhook(&self, station: Option<Uuid>, kind: &str, events: &[&str], config: Value) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO webhooks (station_id, name, kind, events, config, allow_private_targets) VALUES ($1, 'Test', $2, $3, $4, true) RETURNING id",
        )
        .bind(station)
        .bind(kind)
        .bind(events)
        .bind(config)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }

    async fn generic(&self, path: &str) -> Uuid {
        self.webhook(
            Some(self.station),
            "generic",
            EventData::TYPES,
            json!({ "url": self.target.url(path) }),
        )
        .await
    }

    fn song(&self, title: &str) {
        self.on_air(OnAirKind::Song, title);
    }

    fn on_air(&self, kind: OnAirKind, title: &str) {
        self.events.publish(
            Some(self.station),
            EventData::SongChanged {
                kind,
                queue_item_id: None,
                song_id: None,
                title: title.into(),
                artist: "A & B".into(),
                artists: vec!["A".into(), "B".into()],
                album: String::new(),
                playlist_name: String::new(),
                duration: 61,
                started_at: Utc::now(),
            },
        );
    }

    /// `(state, attempts, status, error)` of every delivery, oldest first.
    async fn history(&self, webhook: Uuid) -> Vec<(String, i32, Option<i32>, Option<String>)> {
        sqlx::query_as("SELECT state, attempts, response_status, error FROM webhook_deliveries WHERE webhook_id = $1 ORDER BY id")
            .bind(webhook)
            .fetch_all(&self.db)
            .await
            .unwrap()
    }

    /// The delivery is waiting after `attempts` failures, or over.
    async fn settled(&self, webhook: Uuid, attempts: i32) {
        eventually("the result of the delivery", async || {
            sqlx::query_scalar(
                "SELECT attempts >= $2 AND (state <> 'pending' OR error IS NOT NULL) FROM webhook_deliveries WHERE webhook_id = $1 ORDER BY id LIMIT 1",
            )
            .bind(webhook)
            .bind(attempts)
            .fetch_optional(&self.db)
            .await
            .unwrap()
            .unwrap_or(false)
        })
        .await;
    }

    async fn all_over(&self, webhook: Uuid, count: usize) {
        eventually("the end of all deliveries", async || {
            let history = self.history(webhook).await;
            history.len() == count && history.iter().all(|(state, ..)| state != "pending")
        })
        .await;
    }

    /// Everything stored so far happened this much earlier.
    async fn pass(&self, seconds: i32) {
        sqlx::query(
            "UPDATE webhook_deliveries SET created_at = created_at - make_interval(secs => $1), next_attempt_at = next_attempt_at - make_interval(secs => $1)",
        )
        .bind(f64::from(seconds))
        .execute(&self.db)
        .await
        .unwrap();
        self.worker.wake.notify_one();
    }
}

#[tokio::test]
async fn a_generic_webhook_gets_the_signed_event() {
    run_with_test_db(async |db| {
        let setup = Setup::started(&db.pool).await;
        let config = json!({ "url": setup.target.url("/hook?a=1"), "secret": "s3cret" });
        let webhook = setup
            .webhook(Some(setup.station), "generic", &["song.changed", "station.started"], config)
            .await;
        setup.events.publish(Some(setup.station), EventData::StationStopped {});
        setup.events.publish(Some(Uuid::new_v4()), EventData::StationStarted {});
        setup.on_air(OnAirKind::Jingle, "Ident");
        let request = setup.target.take(1).await.remove(0);
        assert_eq!((request.method.as_str(), request.uri.to_string().as_str()), ("POST", "/hook?a=1"));
        assert_eq!(request.headers["content-type"], "application/json");
        assert_eq!(request.headers["x-surcast-event"], "song.changed");

        let mut mac = Hmac::<Sha256>::new_from_slice(b"s3cret").unwrap();
        mac.update(&request.body);
        let expected = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
        assert_eq!(request.headers["x-surcast-signature"], expected.as_str());

        let event = request.json();
        assert_eq!(event["type"], "song.changed");
        assert_eq!(event["data"]["kind"], "jingle");
        assert_eq!(event["data"]["title"], "Ident");
        assert_eq!(event["seq"], 3);
        assert_eq!(event["station_id"], setup.station.to_string());
        assert_eq!(event["station"], json!({ "name": "Rock <FM>", "slug": "rock" }));
        assert!(event["id"].is_string() && event["time"].is_string());

        setup.all_over(webhook, 1).await;
        assert_eq!(setup.history(webhook).await, [("delivered".into(), 1, Some(204), None)]);
        assert_eq!(setup.target.count(), 0, "neither other events nor other stations");
    })
    .await;
}

#[tokio::test]
async fn every_service_gets_its_own_format() {
    run_with_test_db(async |db| {
        let setup = Setup::started(&db.pool).await;
        let song = &["song.changed"];
        let url = |path| json!({ "url": setup.target.url(path) });
        setup.webhook(Some(setup.station), "discord", song, url("/discord")).await;
        setup.webhook(None, "slack", song, url("/slack")).await;
        setup
            .webhook(
                Some(setup.station),
                "telegram",
                song,
                json!({ "chat_id": "@rock", "token": "12:ab" }),
            )
            .await;
        let tunein = json!({ "partner_id": "me", "partner_key": "k&y", "station_key_id": "s1" });
        setup.webhook(Some(setup.station), "tunein", song, tunein).await;

        // Only programs care about jingles and speech.
        setup.on_air(OnAirKind::Tts, "News");
        setup.on_air(OnAirKind::Jingle, "Ident");
        setup.song("*One* <3");
        let mut requests = setup.target.take(4).await;
        requests.sort_by_key(|request| request.uri.path().to_owned());
        let paths: Vec<_> = requests.iter().map(|request| request.uri.path()).collect();
        assert_eq!(paths, ["/Playing.ashx", "/bot12:ab/sendMessage", "/discord", "/slack"]);

        assert_eq!(requests[0].method, Method::GET);
        assert_eq!(
            requests[0].uri.query(),
            Some("partnerId=me&partnerKey=k%26y&id=s1&title=*One*+%3C3&artist=A+%26+B")
        );
        assert_eq!(
            requests[1].json(),
            json!({
                "chat_id": "@rock", "parse_mode": "HTML", "link_preview_options": { "is_disabled": true },
                "text": "Now playing on Rock &lt;FM&gt;: A &amp; B – *One* &lt;3",
            })
        );
        let discord = requests[2].json();
        assert_eq!(discord["allowed_mentions"], json!({ "parse": [] }));
        assert_eq!(
            discord["embeds"][0]["description"],
            "Now playing on Rock \\<FM\\>: A & B – \\*One\\* \\<3"
        );
        assert_eq!(
            requests[3].json(),
            json!({ "text": "Now playing on Rock &lt;FM&gt;: A &amp; B – *One* &lt;3" })
        );

        setup.on_air(OnAirKind::Live, "Night show");
        let live = setup.target.take(3).await;
        assert!(live.iter().all(|request| request.uri.path() != "/Playing.ashx"));
        assert!(live
            .iter()
            .any(|request| request.json()["text"] == "A &amp; B is live on Rock &lt;FM&gt;: Night show"));
    })
    .await;
}

#[tokio::test]
async fn events_of_the_server_only_reach_webhooks_of_the_server() {
    run_with_test_db(async |db| {
        let setup = Setup::started(&db.pool).await;
        setup.generic("/station").await;
        let server = json!({ "url": setup.target.url("/server") });
        setup.webhook(None, "generic", &["backup.failed", "station.started"], server).await;
        let error = "disk full".to_owned();
        setup.events.publish(None, EventData::BackupFailed { error });
        setup.events.publish(Some(setup.station), EventData::StationStarted {});

        let requests = setup.target.take(3).await;
        let mut seen: Vec<_> = requests
            .iter()
            .map(|request| (request.uri.path().to_owned(), request.json()["type"].as_str().unwrap().to_owned()))
            .collect();
        seen.sort();
        let expected = [
            ("/server", "backup.failed"),
            ("/server", "station.started"),
            ("/station", "station.started"),
        ];
        assert_eq!(seen, expected.map(|(path, event)| (path.to_owned(), event.to_owned())));
        let backup = requests.iter().find(|request| request.json()["type"] == "backup.failed").unwrap();
        assert_eq!(backup.json()["station"], Value::Null);
    })
    .await;
}

#[tokio::test]
async fn failures_are_repeated_and_later_events_wait() {
    run_with_test_db(async |db| {
        let setup = Setup::started(&db.pool).await;
        let webhook = setup.generic("/").await;
        setup.target.answer_with(&[(500, ""), (503, "")]);
        setup.events.publish(Some(setup.station), EventData::StationStarted {});
        setup.settled(webhook, 1).await;
        setup.events.publish(Some(setup.station), EventData::StationStopped {});
        eventually("both deliveries", async || setup.history(webhook).await.len() == 2).await;

        setup.pass(28).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(setup.target.count(), 1, "the first pause is 30 seconds and nobody overtakes");
        assert_eq!(
            setup.history(webhook).await[0],
            ("pending".into(), 1, Some(500), Some("status".into()))
        );

        setup.pass(2).await;
        setup.settled(webhook, 2).await;
        setup.pass(120).await;
        setup.all_over(webhook, 2).await;
        let types: Vec<_> = setup
            .target
            .take(4)
            .await
            .iter()
            .map(|request| request.json()["type"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(types, ["station.started", "station.started", "station.started", "station.stopped"]);
        assert_eq!(
            setup.history(webhook).await,
            [("delivered".into(), 3, Some(204), None), ("delivered".into(), 1, Some(204), None)]
        );
    })
    .await;
}

#[tokio::test]
async fn attempts_end_after_five_or_at_once_when_pointless() {
    run_with_test_db(async |db| {
        let setup = Setup::started(&db.pool).await;
        let webhook = setup.generic("/").await;
        setup.target.answer_with(&[(500, ""); 5]);
        setup.events.publish(Some(setup.station), EventData::StationStarted {});
        for (attempt, pause) in [(1, 30), (2, 120), (3, 600), (4, 2700)] {
            setup.settled(webhook, attempt).await;
            assert_eq!(setup.history(webhook).await[0].0, "pending");
            setup.pass(pause).await;
        }
        setup.all_over(webhook, 1).await;
        assert_eq!(
            setup.history(webhook).await[0],
            ("failed".into(), 5, Some(500), Some("status".into()))
        );

        setup.target.answer_with(&[(404, ""), (302, "http://127.0.0.1:1/")]);
        setup.events.publish(Some(setup.station), EventData::StationStarted {});
        setup.events.publish(Some(setup.station), EventData::StationStarted {});
        setup.all_over(webhook, 3).await;
        assert_eq!(
            setup.history(webhook).await[1..],
            [
                ("failed".into(), 1, Some(404), Some("status".into())),
                ("failed".into(), 1, Some(302), Some("redirect".into())),
            ]
        );
        assert_eq!(setup.target.count(), 7);
    })
    .await;
}

#[tokio::test]
async fn the_target_can_ask_for_a_pause() {
    run_with_test_db(async |db| {
        let setup = Setup::started(&db.pool).await;
        let webhook = setup.generic("/").await;
        setup.target.answer_with(&[(429, "1000")]);
        setup.events.publish(Some(setup.station), EventData::StationStarted {});
        setup.settled(webhook, 1).await;
        setup.pass(990).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(setup.target.count(), 1);
        setup.pass(10).await;
        setup.all_over(webhook, 1).await;
        assert_eq!(setup.target.count(), 2);
    })
    .await;
}

#[tokio::test]
async fn a_dead_target_holds_up_nobody_else() {
    run_with_test_db(async |db| {
        let setup = Setup::started(&db.pool).await;
        setup.generic("/slow").await;
        let healthy = setup.generic("/fast").await;
        let titles: Vec<String> = (0..20).map(|n| format!("Song {n}")).collect();
        for title in &titles {
            setup.song(title);
        }
        setup.all_over(healthy, titles.len()).await;
        let requests = setup.target.take(titles.len() + 1).await;
        let (slow, fast): (Vec<_>, Vec<_>) = requests.iter().partition(|request| request.uri.path() == "/slow");
        assert_eq!(slow.len(), 1, "one request at a time");
        assert_eq!(fast.iter().map(|request| request.title()).collect::<Vec<_>>(), titles);
    })
    .await;
}

#[tokio::test]
async fn waiting_deliveries_survive_a_restart_unless_they_are_old_news() {
    run_with_test_db(async |db| {
        let setup = Setup::new(&db.pool).await;
        let webhook = setup.generic("/").await;
        // Stored, but the server stops before it can send anything.
        let (_, mut stored) = setup.events.subscribe();
        setup.song("Old song");
        setup.events.publish(Some(setup.station), EventData::StationStopped {});
        while let Ok(event) = stored.try_recv() {
            super::repository::enqueue(&setup.db, &event).await.unwrap();
        }
        setup.pass(301).await;

        setup.worker.clone().start(&setup.events);
        setup.all_over(webhook, 2).await;
        let requests = setup.target.take(1).await;
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].json()["type"], "station.stopped");
        assert_eq!(setup.history(webhook).await[0], ("failed".into(), 0, None, Some("outdated".into())));
    })
    .await;
}

#[tokio::test]
async fn switching_off_drops_what_is_waiting() {
    run_with_test_db(async |db| {
        let setup = Setup::started(&db.pool).await;
        let webhook = setup.generic("/").await;
        setup.target.answer_with(&[(500, "")]);
        setup.events.publish(Some(setup.station), EventData::StationStarted {});
        setup.settled(webhook, 1).await;
        sqlx::query("UPDATE webhooks SET enabled = false").execute(&setup.db).await.unwrap();
        setup.pass(30).await;
        setup.all_over(webhook, 1).await;
        setup.events.publish(Some(setup.station), EventData::StationStopped {});
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(setup.history(webhook).await, [("failed".into(), 1, None, Some("disabled".into()))]);
        assert_eq!(setup.target.count(), 1);
    })
    .await;
}

#[tokio::test]
async fn the_history_is_limited() {
    run_with_test_db(async |db| {
        let setup = Setup::started(&db.pool).await;
        let webhook = setup.generic("/").await;
        sqlx::query(
            "INSERT INTO webhook_deliveries (webhook_id, event_id, event_type, payload, state, finished_at)
             SELECT $1, uuid_generate_v4(), 'old', '{}', 'delivered', NOW() - make_interval(hours => n) FROM generate_series(0, 104) n",
        )
        .bind(webhook)
        .execute(&setup.db)
        .await
        .unwrap();
        setup.events.publish(Some(setup.station), EventData::StationStarted {});
        eventually("the shortened history", async || setup.history(webhook).await.len() == 100).await;
        // Rows 6-104 are left of the old ones.
        sqlx::query("UPDATE webhook_deliveries SET finished_at = finished_at - INTERVAL '30 days' WHERE finished_at < NOW() - INTERVAL '49.5 hours'")
            .execute(&setup.db)
            .await
            .unwrap();
        super::repository::delete_expired(&setup.db).await.unwrap();
        assert_eq!(setup.history(webhook).await.len(), 44 + 1);
    })
    .await;
}

#[tokio::test]
async fn the_servers_own_network_is_out_of_reach() {
    run_with_test_db(async |db| {
        let setup = Setup::started(&db.pool).await;
        let port = setup.target.port;
        let mut webhooks = Vec::new();
        for host in ["localhost", "127.0.0.1", "[::1]", "[::ffff:127.0.0.1]", "2130706433"] {
            let config = json!({ "url": format!("http://{host}:{port}/") });
            webhooks.push(setup.webhook(Some(setup.station), "generic", &["station.started"], config).await);
        }
        sqlx::query("UPDATE webhooks SET allow_private_targets = false")
            .execute(&setup.db)
            .await
            .unwrap();
        let config = json!({ "url": format!("http://localhost:{port}/allowed") });
        setup.webhook(Some(setup.station), "generic", &["station.started"], config).await;
        setup.events.publish(Some(setup.station), EventData::StationStarted {});
        for webhook in webhooks {
            setup.all_over(webhook, 1).await;
            assert_eq!(
                setup.history(webhook).await,
                [("failed".into(), 1, None, Some("address_refused".into()))]
            );
        }
        let reached = setup.target.take(1).await;
        assert_eq!(reached.len(), 1);
        assert_eq!(reached[0].uri.path(), "/allowed");
    })
    .await;
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn secrets_never_reach_the_log() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    // The test runs on one thread, so this covers the worker too.
    let _guard = tracing::subscriber::set_default(subscriber);
    run_with_test_db(async |db| {
        let setup = Setup::started(&db.pool).await;
        let event = &["song.changed"];
        let telegram = json!({ "chat_id": "1", "token": "1:HIDDEN" });
        let refused = setup.webhook(Some(setup.station), "telegram", event, telegram).await;
        let tunein = json!({ "partner_id": "me", "partner_key": "HIDDEN", "station_key_id": "s1" });
        setup.webhook(Some(setup.station), "tunein", event, tunein).await;
        // Nothing listens there, and one host does not exist.
        let mut gone = Vec::new();
        for url in ["http://127.0.0.1:1/HIDDEN", "http://nowhere.invalid/HIDDEN"] {
            gone.push(setup.webhook(Some(setup.station), "discord", event, json!({ "url": url })).await);
        }
        setup.target.answer_with(&[(401, ""), (401, "")]);
        // Tests without a log may have marked the message as unwanted.
        tracing::callsite::rebuild_interest_cache();
        setup.song("One");
        setup.all_over(refused, 1).await;
        for webhook in gone {
            setup.settled(webhook, 1).await;
            assert_eq!(
                setup.history(webhook).await,
                [("pending".into(), 1, None, Some("connection".into()))]
            );
        }
    })
    .await;
    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("webhook delivery failed"), "{log}");
    assert!(!log.contains("HIDDEN"), "{log}");
}
