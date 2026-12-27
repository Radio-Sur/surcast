use std::net::SocketAddr;

use futures::SinkExt;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite;

use super::*;
use crate::auth::sessions::{self, Client as SessionClient};
use crate::events::testsupport::{is_documented, state, station, user, Radio};
use crate::test_db::run_with_test_db;

/// So that the tests need not wait. Rate and heartbeat are out of the way.
const FAST: Limits = Limits {
    identify: Duration::from_millis(500),
    refresh: Duration::from_millis(50),
    burst: 1000,
    ..LIMITS
};

struct Server {
    state: AppState,
    address: SocketAddr,
}

impl Server {
    async fn start(state: AppState, limits: Limits) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = routes_with(limits).with_state(state.clone());
        tokio::spawn(async move { axum::serve(listener, router).await });
        Self { state, address }
    }

    fn publish(&self, station: Uuid, data: EventData) {
        self.state.services.events.publish(Some(station), data);
    }

    /// The access token of a new session.
    async fn session(&self, user: Uuid) -> String {
        let user = find_user_by_id(&self.state.db, user).await.unwrap().unwrap();
        let mut conn = self.state.db.acquire().await.unwrap();
        let tokens = sessions::start(&mut conn, &self.state.config, &user, &SessionClient::default()).await;
        tokens.unwrap().access
    }

    async fn api_token(&self, user: Uuid, scopes: Option<&[&str]>, stations: Option<&[Uuid]>) -> String {
        let token = format!("sur_{}", Uuid::new_v4().simple());
        sqlx::query(
            "INSERT INTO api_keys (user_id, name, key_hash, key_prefix, scopes, station_ids) VALUES ($1, 'test', $2, 'sur_', $3, $4)",
        )
        .bind(user)
        .bind(hex::encode(Sha256::digest(token.as_bytes())))
        .bind(scopes)
        .bind(stations)
        .execute(&self.state.db)
        .await
        .unwrap();
        token
    }

    async fn execute(&self, query: &str) {
        sqlx::query(query).execute(&self.state.db).await.unwrap();
    }

    /// Connected and greeted.
    async fn connect(&self) -> Client {
        let url = format!("ws://{}/api/v1/gateway", self.address);
        let stream = TcpStream::connect(self.address).await.unwrap();
        let (socket, _) = tokio_tungstenite::client_async(url, stream).await.unwrap();
        let mut client = Client { socket };
        assert_eq!(client.next().await["op"], "hello");
        client
    }

    async fn identified(&self, token: &str, selection: Value) -> (Client, Value) {
        let mut client = self.connect().await;
        let ready = client.identify(token, selection).await;
        (client, ready)
    }
}

fn with(mut fields: Value, more: Value) -> Value {
    fields.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    fields
}

struct Client {
    socket: tokio_tungstenite::WebSocketStream<TcpStream>,
}

impl Client {
    async fn send(&mut self, message: Value) {
        self.socket.send(tungstenite::Message::Text(message.to_string())).await.unwrap();
    }

    /// The next message, which has to be as documented.
    async fn next(&mut self) -> Value {
        match self.frame().await {
            tungstenite::Message::Text(text) => {
                let message = serde_json::from_str(&text).unwrap();
                assert!(is_documented("GatewayServerMessage", &message), "{message}");
                message
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    async fn frame(&mut self) -> tungstenite::Message {
        let frame = timeout(Duration::from_secs(15), self.socket.next()).await;
        frame.expect("a message in time").expect("an open connection").unwrap()
    }

    /// The type of the next event.
    async fn event(&mut self) -> String {
        let message = self.next().await;
        assert_eq!(message["op"], "event", "{message}");
        message["d"]["type"].as_str().unwrap().to_owned()
    }

    /// Nothing but the answer to a heartbeat is on its way.
    async fn is_quiet(&mut self) {
        self.send(json!({ "op": "heartbeat" })).await;
        let message = self.next().await;
        assert_eq!(message["op"], "heartbeat_ack", "{message}");
    }

    async fn identify(&mut self, token: &str, selection: Value) -> Value {
        let identify = with(json!({ "token": token }), selection);
        self.send(json!({ "op": "identify", "d": identify })).await;
        let ready = self.next().await;
        assert_eq!(ready["op"], "ready", "{ready}");
        ready["d"].clone()
    }

    async fn command(&mut self, command: &str, station: Uuid) -> Value {
        let id = json!({ "nested": command });
        self.send(json!({ "op": "command", "id": id, "d": { "command": command, "station_id": station } }))
            .await;
        loop {
            let message = self.next().await;
            if message["op"] == "result" {
                assert_eq!(message["id"], id);
                return message;
            }
        }
    }

    /// The code of a refused command.
    async fn refusal(&mut self, command: &str, station: Uuid) -> String {
        let result = self.command(command, station).await;
        assert_eq!(result["ok"], false, "{result}");
        result["error"]["code"].as_str().unwrap().to_owned()
    }

    /// Skips to the end of the connection.
    async fn close_code(mut self) -> u16 {
        loop {
            if let tungstenite::Message::Close(frame) = self.frame().await {
                return frame.expect("a code").code.into();
            }
        }
    }
}

#[tokio::test]
async fn programs_and_sessions_identify_themselves() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let (admin, owner) = (user(db, "admin", "admin").await, user(db, "ana", "user").await);
        let (mine, other) = (station(db, "Mine", owner).await, station(db, "Other", admin).await);
        let server = Server::start(state(db, "/nowhere"), FAST).await;
        server.publish(mine, EventData::StationStarted {});

        for token in [server.session(owner).await, server.api_token(owner, None, None).await] {
            let (mut client, ready) = server.identified(&token, json!({})).await;
            assert_eq!(ready["user"], json!({ "id": owner, "username": "ana" }));
            assert_eq!(
                ready["stations"],
                json!([{ "id": mine, "name": "Mine", "slug": "mine", "is_started": false, "now_playing": null }])
            );
            assert_eq!(ready["session_id"], json!(server.state.services.events.epoch()));
            let seq = ready["seq"].as_u64().unwrap();
            server.publish(other, EventData::StationStarted {});
            server.publish(mine, EventData::StationStopped {});
            server
                .state
                .services
                .events
                .publish(None, EventData::BackupFailed { error: "disk".into() });
            let message = client.next().await;
            assert_eq!(
                (&message["d"]["type"], &message["d"]["seq"]),
                (&json!("station.stopped"), &json!(seq + 2))
            );
            client.is_quiet().await;
        }

        let (mut client, ready) = server.identified(&server.session(admin).await, json!({})).await;
        assert_eq!(ready["stations"].as_array().unwrap().len(), 2);
        server
            .state
            .services
            .events
            .publish(None, EventData::BackupFailed { error: "disk".into() });
        assert_eq!(client.event().await, "backup.failed");
    })
    .await;
}

#[tokio::test]
async fn others_are_turned_away() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let (owner, demo) = (user(db, "ana", "user").await, user(db, "demo", "demo").await);
        let server = Server::start(state(db, "/nowhere"), FAST).await;
        let token = server.session(owner).await;
        let expired = server.api_token(owner, None, None).await;
        server.execute("UPDATE api_keys SET expires_at = NOW() - INTERVAL '1 minute'").await;

        let identify = |token: &str| json!({ "op": "identify", "d": { "token": token } });
        let large = json!({ "op": "heartbeat", "padding": "x".repeat(LIMITS.message_bytes) });
        for (message, code) in [
            (identify("sur_unknown"), 4001),
            (identify("unknown"), 4001),
            (identify(&expired), 4001),
            (identify(&server.session(demo).await), 4001),
            (identify(&server.api_token(demo, None, None).await), 4001),
            (json!({ "op": "identify", "d": {} }), 4002),
            (json!({ "op": "dance" }), 4002),
            (json!("identify"), 4002),
            (
                json!({ "op": "identify", "d": { "token": token, "events": ["song.unchanged"] } }),
                4002,
            ),
            (large, 4002),
            (json!({ "op": "subscribe", "d": {} }), 4003),
            (
                json!({ "op": "command", "id": 1, "d": { "command": "stop", "station_id": owner } }),
                4003,
            ),
        ] {
            let mut client = server.connect().await;
            client.send(message.clone()).await;
            assert_eq!(client.close_code().await, code, "{message}");
        }
        let started = Instant::now();
        assert_eq!(server.connect().await.close_code().await, 4003);
        assert!(started.elapsed() >= FAST.identify);
    })
    .await;
}

#[tokio::test]
async fn filters_select_events_and_stations() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let owner = user(db, "ana", "user").await;
        let (first, second) = (station(db, "First", owner).await, station(db, "Second", owner).await);
        let server = Server::start(state(db, "/nowhere"), FAST).await;
        let selection = json!({ "events": ["station.started", "queue.changed"], "station_ids": [first] });
        let (mut client, ready) = server.identified(&server.session(owner).await, selection).await;
        assert_eq!(ready["stations"].as_array().unwrap().len(), 1);

        let publish_all = || {
            for station in [first, second] {
                server.publish(station, EventData::StationStarted {});
                server.publish(station, EventData::StationStopped {});
            }
        };
        publish_all();
        assert_eq!(client.event().await, "station.started");
        client.is_quiet().await;

        client
            .send(json!({ "op": "subscribe", "d": { "events": ["station.stopped", "backup.failed"] } }))
            .await;
        let subscribed = client.next().await;
        assert_eq!(subscribed["d"], json!({ "events": ["station.stopped"], "station_ids": null }));
        publish_all();
        for _ in 0..2 {
            assert_eq!(client.event().await, "station.stopped");
        }
        client.is_quiet().await;
    })
    .await;
}

#[tokio::test]
async fn permissions_and_tokens_are_followed_while_connected() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let (admin, member) = (user(db, "admin", "admin").await, user(db, "ben", "user").await);
        let shared = station(db, "Shared", admin).await;
        let server = Server::start(state(db, "/nowhere"), FAST).await;
        server
            .execute("INSERT INTO roles (name, all_stations_permissions) VALUES ('Listener', '{station.view}')")
            .await;
        let grant = "INSERT INTO user_roles (user_id, role_id) SELECT u.id, r.id FROM users u, roles r WHERE u.username = 'ben'";
        server.execute(grant).await;
        let token = server.api_token(member, None, None).await;
        let (mut client, _) = server.identified(&token, json!({})).await;
        assert_eq!(client.refusal("skip", shared).await, "PERMISSION_DENIED");
        server.publish(shared, EventData::QueueChanged { songs_ahead: 1 });
        assert_eq!(client.event().await, "queue.changed");

        let settle = async || sleep(FAST.refresh * 10).await;
        server.execute("DELETE FROM user_roles").await;
        settle().await;
        server.publish(shared, EventData::StationStarted {});
        client.is_quiet().await;
        assert_eq!(client.refusal("skip", shared).await, "NOT_FOUND");

        server.execute(grant).await;
        settle().await;
        server.publish(shared, EventData::StationStopped {});
        assert_eq!(client.event().await, "station.stopped");

        let (session, _) = server.identified(&server.session(member).await, json!({})).await;
        server.execute("UPDATE api_keys SET is_active = false").await;
        assert_eq!(client.close_code().await, 4001);
        server.execute("UPDATE users SET is_active = false WHERE username = 'ben'").await;
        assert_eq!(session.close_code().await, 4001);
    })
    .await;
}

#[tokio::test]
async fn tokens_need_a_scope_for_events_and_commands() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let admin = user(db, "admin", "admin").await;
        let (allowed, other) = (station(db, "Allowed", admin).await, station(db, "Other", admin).await);
        let server = Server::start(state(db, "/nowhere"), FAST).await;
        let subscribed = async |client: &mut Client| {
            client.send(json!({ "op": "subscribe", "d": {} })).await;
            client.next().await["d"]["events"].clone()
        };
        let metadata = [
            "song.changed",
            "station.started",
            "station.stopped",
            "playback.paused",
            "playback.resumed",
            "playback.failed",
            "playback.recovered",
            "emergency.started",
            "emergency.ended",
            "live.started",
            "live.ended",
        ];
        let added = |more: &[&str]| -> Value {
            let types = EventData::TYPES
                .iter()
                .filter(|name| metadata.contains(name) || more.contains(name));
            types.copied().collect()
        };
        for (scope, more) in [
            ("metadata:read", &[] as &[&str]),
            ("queue:write", &["queue.changed"]),
            ("reports:read", &["listeners.changed"]),
            ("mounts:read", &["mount.connected", "mount.disconnected"]),
            ("recordings:read", &["recording.ready"]),
            ("system:read", &["backup.completed", "backup.failed"]),
            ("from:the:future", &[]),
        ] {
            let token = server.api_token(admin, Some(&[scope]), None).await;
            let (mut client, _) = server.identified(&token, json!({})).await;
            let expected = if scope.starts_with("from") { json!([]) } else { added(more) };
            assert_eq!(subscribed(&mut client).await, expected, "{scope}");
        }

        let token = server.api_token(admin, Some(&["metadata:read"]), Some(&[allowed])).await;
        let (mut client, ready) = server.identified(&token, json!({})).await;
        assert_eq!(ready["stations"].as_array().unwrap().len(), 1);
        server.publish(allowed, EventData::QueueChanged { songs_ahead: 1 });
        server.publish(other, EventData::StationStarted {});
        server.publish(allowed, EventData::StationStopped {});
        assert_eq!(client.event().await, "station.stopped");
        client.is_quiet().await;
        assert_eq!(client.refusal("stop", allowed).await, "TOKEN_SCOPE_MISSING");

        server.execute("UPDATE api_keys SET scopes = '{playback:write,queue:read}'").await;
        sleep(FAST.refresh * 10).await;
        server.publish(allowed, EventData::QueueChanged { songs_ahead: 1 });
        assert_eq!(client.event().await, "queue.changed");
        assert_eq!(client.command("stop", allowed).await["ok"], true);
        assert_eq!(client.refusal("stop", other).await, "NOT_FOUND");
    })
    .await;
}

#[tokio::test]
async fn an_interrupted_client_catches_up_without_gaps_or_duplicates() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let owner = user(db, "ana", "user").await;
        let mine = station(db, "Mine", owner).await;
        let server = Server::start(state(db, "/nowhere"), FAST).await;
        let token = server.session(owner).await;
        let queue = |songs_ahead| server.publish(mine, EventData::QueueChanged { songs_ahead });
        let (mut client, ready) = server.identified(&token, json!({})).await;
        queue(1);
        let seq = client.next().await["d"]["seq"].clone();
        drop(client);
        queue(2);
        server.publish(Uuid::new_v4(), EventData::StationStarted {});
        server.publish(mine, EventData::StationStarted {});
        queue(3);

        let mut client = server.connect().await;
        let resume = |session_id: &Value, seq: &Value| {
            json!({ "op": "resume", "d": { "token": token, "session_id": session_id, "seq": seq, "events": ["queue.changed"] } })
        };
        client.send(resume(&ready["session_id"], &seq)).await;
        assert_eq!(client.next().await, json!({ "op": "resumed", "d": { "replayed": 2 } }));
        queue(4);
        for songs_ahead in 2..=4 {
            assert_eq!(client.next().await["d"]["data"], json!({ "songs_ahead": songs_ahead }));
        }
        client.is_quiet().await;

        // From another run of the server, too old, or never sent.
        for _ in 0..1000 {
            server.publish(mine, EventData::StationStarted {});
        }
        let session_id = &ready["session_id"];
        for (session_id, seq) in [(&json!(mine), &seq), (session_id, &seq), (session_id, &json!(1_000_000))] {
            let mut client = server.connect().await;
            client.send(resume(session_id, seq)).await;
            assert_eq!(client.next().await, json!({ "op": "invalid_session" }));
            client.identify(&token, json!({})).await;
            queue(5);
            assert_eq!(client.event().await, "queue.changed");
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commands_control_a_station_unless_a_dj_is_on_air() {
    use crate::broadcast::engine::LiveSession;
    use crate::broadcast::mixer::LiveTransition;

    run_with_test_db(async |db| {
        let radio = Radio::new(&db.pool).await;
        let server = Server::start(radio.state.clone(), FAST).await;
        let token = server.api_token(radio.owner, Some(&["playback:write"]), None).await;
        let (mut client, _) = server.identified(&token, json!({ "events": [] })).await;
        let station = radio.station;
        for command in ["pause", "skip"] {
            assert_eq!(client.refusal(command, station).await, "STREAM_NOT_PLAYING");
        }
        assert_eq!(client.refusal("start", Uuid::new_v4()).await, "NOT_FOUND");
        client.send(json!({ "op": "subscribe", "d": { "events": ["song.changed"] } })).await;
        client.next().await;
        for command in ["start", "pause", "play"] {
            assert_eq!(client.command(command, station).await["ok"], true, "{command}");
        }
        let streamer = radio.state.streamers.lock().unwrap()[&station].clone();
        while streamer.now_playing().is_none() {
            sleep(Duration::from_millis(10)).await;
        }
        let (mut late, ready) = server.identified(&token, json!({ "events": ["song.changed"] })).await;
        assert_eq!(ready["stations"][0]["is_started"], true);
        assert_eq!(ready["stations"][0]["now_playing"]["title"], "First");
        assert_eq!(late.command("skip", station).await["ok"], true);
        while streamer.now_playing().is_none_or(|event| !format!("{event:?}").contains("Second")) {
            sleep(Duration::from_millis(10)).await;
        }

        let session = LiveSession {
            broadcast_id: Uuid::new_v4(),
            streamer_id: Uuid::new_v4(),
            streamer_name: "Ana".into(),
            transition: LiveTransition {
                buffer: Duration::from_millis(20),
                before: None,
                after: None,
            },
        };
        let input = streamer.connect_live(session).await.unwrap();
        input.push(&[0; 200 * crate::broadcast::BLOCK_SAMPLES]);
        while streamer.live_status().is_none() {
            sleep(Duration::from_millis(5)).await;
        }
        for command in ["play", "start", "pause", "skip"] {
            assert_eq!(client.refusal(command, station).await, "LIVE_ON_AIR");
        }
        assert_eq!(client.command("stop", station).await["ok"], true);
        assert!(radio.state.streamers.lock().unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_client_that_does_not_read_is_dropped() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let owner = user(db, "ana", "user").await;
        let mine = station(db, "Mine", owner).await;
        let limits = Limits {
            send: Duration::from_millis(500),
            ..FAST
        };
        let server = Server::start(state(db, "/nowhere"), limits).await;
        let (client, _) = server.identified(&server.session(owner).await, json!({})).await;
        let (mut reader, _) = server.identified(&server.session(owner).await, json!({})).await;
        // More than the buffers of both ends hold.
        for number in 0..20 {
            server.publish(
                mine,
                EventData::MountDisconnected {
                    mount_id: mine,
                    path: format!("/{number}"),
                    error: Some("x".repeat(1_000_000)),
                },
            );
        }
        let late = async {
            sleep(limits.send * 2).await;
            client.close_code().await
        };
        let others = async {
            for number in 0..20 {
                assert_eq!(reader.next().await["d"]["data"]["path"], format!("/{number}"));
            }
        };
        assert_eq!(tokio::join!(late, others).0, 4008);
    })
    .await;
}

#[tokio::test]
async fn a_client_that_falls_behind_is_dropped_instead_of_missing_events() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let owner = user(db, "ana", "user").await;
        let mine = station(db, "Mine", owner).await;
        let server = Server::start(state(db, "/nowhere"), FAST).await;
        let (client, _) = server.identified(&server.session(owner).await, json!({})).await;
        // At once: the single thread of this test serves nobody meanwhile.
        for songs_ahead in 0..3000 {
            server.publish(mine, EventData::QueueChanged { songs_ahead });
        }
        assert_eq!(client.close_code().await, 4008);
    })
    .await;
}

#[tokio::test]
async fn noisy_silent_and_too_many_clients_are_dropped() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let owner = user(db, "ana", "user").await;
        let limits = Limits {
            heartbeat: Duration::from_millis(300),
            burst: 5,
            pace: Duration::from_millis(100),
            connections: 2,
            ..FAST
        };
        let server = Server::start(state(db, "/nowhere"), limits).await;
        let token = server.session(owner).await;

        // At the allowed pace a client may go on forever.
        let (mut steady, _) = server.identified(&token, json!({})).await;
        for _ in 0..10 {
            steady.is_quiet().await;
            sleep(limits.pace * 3 / 2).await;
        }
        let (mut noisy, _) = server.identified(&token, json!({})).await;
        let mut excess = server.connect().await;
        excess.send(json!({ "op": "identify", "d": { "token": token } })).await;
        assert_eq!(excess.close_code().await, 4008);

        for _ in 0..10 {
            noisy.send(json!({ "op": "heartbeat" })).await;
        }
        assert_eq!(noisy.close_code().await, 4008);
        // Its place is free again.
        steady.is_quiet().await;
        let (silent, _) = server.identified(&token, json!({})).await;
        let started = Instant::now();
        assert_eq!(silent.close_code().await, 4004);
        assert!(started.elapsed() > limits.heartbeat);
    })
    .await;
}

#[tokio::test]
async fn the_end_of_the_server_is_announced_to_everyone() {
    run_with_test_db(async |db| {
        let db = &db.pool;
        let owner = user(db, "ana", "user").await;
        let mine = station(db, "Mine", owner).await;
        let server = Server::start(state(db, "/nowhere"), FAST).await;
        let waiting = server.connect().await;
        let (mut client, _) = server.identified(&server.session(owner).await, json!({})).await;
        server.publish(mine, EventData::StationStopped {});
        server.state.services.events.close();
        assert_eq!(client.event().await, "station.stopped");
        assert_eq!(client.close_code().await, 1001);
        assert_eq!(waiting.close_code().await, 1001);
    })
    .await;
}
