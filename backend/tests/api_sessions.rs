//! Sessions: how they start, go on and end.
mod api_common;

use std::net::SocketAddr;
use std::time::Duration;

use axum::extract::connect_info::MockConnectInfo;
use axum_test::{TestResponse, TestServer, TestWebSocket};
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use serde_json::{json, Value};
use sqlx::PgPool;
use surcast_backend::auth::models::Claims;
use uuid::Uuid;

const PASSWORD: &str = "admin123";

/// A server reached as through a reverse proxy.
struct Panel {
    server: TestServer,
    db: PgPool,
}

impl Panel {
    /// With the account `admin`, signed in by the setup.
    async fn new(db: PgPool) -> (Self, Value) {
        let app = api_common::create_test_app(db.clone()).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        let panel = Self {
            server: TestServer::builder().http_transport().build(app),
            db,
        };
        let setup = panel
            .server
            .post("/api/setup/init")
            .json(&json!({"username": "admin", "password": PASSWORD}))
            .await;
        assert_eq!(setup.status_code(), 201, "{}", setup.text());
        let session = setup.json();
        (panel, session)
    }

    async fn login(&self, username: &str) -> Value {
        let answer = self
            .server
            .post("/api/auth/login")
            .json(&json!({"username": username, "password": PASSWORD}))
            .await;
        assert_eq!(answer.status_code(), 200, "{}", answer.text());
        answer.json()
    }

    async fn refresh(&self, token: &Value) -> TestResponse {
        self.server.post("/api/auth/refresh").json(&json!({"refresh_token": token})).await
    }

    async fn sign_out(&self, access_token: &Value) -> TestResponse {
        self.server
            .post("/api/auth/sign-out")
            .add_header("Authorization", bearer(access_token))
            .await
    }

    async fn works(&self, access_token: &Value) -> bool {
        let answer = self
            .server
            .get("/api/auth/me")
            .add_header("Authorization", bearer(access_token))
            .await;
        answer.status_code() == 200
    }

    async fn list(&self, session: &Value) -> Vec<Value> {
        let answer = self
            .server
            .get("/api/account/sessions")
            .add_header("Authorization", bearer(&session["access_token"]))
            .await;
        assert_eq!(answer.status_code(), 200, "{}", answer.text());
        answer.json()
    }

    async fn end(&self, session: &Value, id: &str) -> TestResponse {
        self.server
            .delete(&format!("/api/account/sessions/{id}"))
            .add_header("Authorization", bearer(&session["access_token"]))
            .await
    }

    async fn socket(&self, access_token: &Value) -> TestWebSocket {
        let mut socket = self.server.get_websocket("/api/ws").await.into_websocket().await;
        socket.send_json(&json!({"type": "auth", "token": access_token})).await;
        socket
    }

    async fn count(&self) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM user_sessions")
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    async fn execute(&self, query: &str) {
        sqlx::query(query).execute(&self.db).await.unwrap();
    }

    async fn assert_ended(&self, session: &Value) {
        assert!(!self.works(&session["access_token"]).await);
        assert_refused(&self.refresh(&session["refresh_token"]).await, "AUTH_EXPIRED");
    }
}

fn bearer(access_token: &Value) -> String {
    format!("Bearer {}", access_token.as_str().unwrap())
}

fn assert_refused(answer: &TestResponse, code: &str) {
    assert_eq!(answer.status_code(), 401, "{}", answer.text());
    assert_eq!(answer.json::<Value>()["code"], code);
}

fn claims(token: &Value) -> Claims {
    let secret = api_common::test_config().jwt_secret;
    let key = DecodingKey::from_secret(secret.as_bytes());
    decode(token.as_str().unwrap(), &key, &Validation::default()).unwrap().claims
}

fn sign(claims: &Claims) -> Value {
    let secret = api_common::test_config().jwt_secret;
    json!(encode(&Header::default(), claims, &EncodingKey::from_secret(secret.as_bytes())).unwrap())
}

fn session_id(session: &Value) -> String {
    claims(&session["access_token"]).session.unwrap().to_string()
}

async fn first_message(socket: &mut TestWebSocket) -> Value {
    let text = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let text = socket.receive_text().await;
            // Heartbeat Ping frames have an empty payload.
            if !text.is_empty() {
                return text;
            }
        }
    });
    serde_json::from_str(&text.await.expect("a message within five seconds")).unwrap()
}

/// Ends when the server closed the connection.
async fn wait_for_close(mut socket: TestWebSocket) {
    let reader = tokio::spawn(async move {
        loop {
            // Panics once the stream has ended.
            let _ = socket.receive_message().await;
        }
    });
    let ended = tokio::time::timeout(Duration::from_secs(5), reader).await;
    assert!(ended.expect("the socket must close within five seconds").unwrap_err().is_panic());
}

#[sqlx::test(migrations = "./migrations")]
async fn every_sign_in_is_listed_with_its_device(db: PgPool) {
    let (panel, setup) = Panel::new(db).await;
    assert!(panel.works(&setup["access_token"]).await, "the setup signs in");
    let laptop: Value = panel
        .server
        .post("/api/auth/login")
        .add_header("User-Agent", "Laptop")
        .add_header("X-Forwarded-For", "203.0.113.7")
        .json(&json!({"username": "admin", "password": PASSWORD}))
        .await
        .json();
    let phone = panel.login("admin").await;

    let sessions = panel.list(&laptop).await;
    let ids: Vec<&str> = sessions.iter().map(|session| session["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [session_id(&phone), session_id(&laptop), session_id(&setup)]);
    let current: Vec<&Value> = sessions.iter().map(|session| &session["current"]).collect();
    assert_eq!(current, [false, true, false]);
    assert_eq!(sessions[1]["user_agent"], "Laptop");
    assert_eq!(sessions[1]["address"], "203.0.113.7");

    // Neither the answer nor the database contains anything that signs in.
    let mut fields: Vec<&String> = sessions[0].as_object().unwrap().keys().collect();
    fields.sort();
    assert_eq!(
        fields,
        ["address", "created_at", "current", "expires_at", "id", "last_used_at", "user_agent"]
    );
    let stored: Vec<String> = sqlx::query_scalar("SELECT s::text FROM user_sessions s")
        .fetch_all(&panel.db)
        .await
        .unwrap();
    for session in [&setup, &laptop, &phone] {
        assert!(!stored.join("\n").contains(session["refresh_token"].as_str().unwrap()));
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn an_ended_session_loses_its_tokens_and_its_socket(db: PgPool) {
    let (panel, admin) = Panel::new(db).await;
    for by_signing_out in [true, false] {
        let session = panel.login("admin").await;
        let mut socket = panel.socket(&session["access_token"]).await;
        assert_eq!(first_message(&mut socket).await["type"], "auth_ok");
        let ended = if by_signing_out {
            panel.sign_out(&session["access_token"]).await
        } else {
            panel.end(&admin, &session_id(&session)).await
        };
        assert_eq!(ended.status_code(), 204, "{}", ended.text());
        panel.assert_ended(&session).await;
        wait_for_close(socket).await;
        let mut again = panel.socket(&session["access_token"]).await;
        assert_eq!(first_message(&mut again).await["code"], "UNAUTHORIZED");
        assert!(panel.works(&admin["access_token"]).await, "only that one ends");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn signing_out_works_with_an_expired_token_and_is_recorded_once(db: PgPool) {
    let (panel, admin) = Panel::new(db).await;
    let mut expired = claims(&admin["access_token"]);
    expired.exp = 1_000_000_000;
    let expired = sign(&expired);
    assert!(!panel.works(&expired).await);

    let forged = json!(format!("{}x", expired.as_str().unwrap()));
    assert_refused(&panel.sign_out(&forged).await, "AUTH_EXPIRED");
    assert_refused(&panel.sign_out(&admin["refresh_token"]).await, "AUTH_EXPIRED");
    assert_refused(&panel.server.post("/api/auth/sign-out").await, "AUTH_MISSING");
    assert!(panel.works(&admin["access_token"]).await);

    for _ in 0..3 {
        assert_eq!(panel.sign_out(&expired).await.status_code(), 204);
    }
    panel.assert_ended(&admin).await;
    // The entries are written one after the other, so nothing follows this one.
    let last = panel.login("admin").await;
    let signed_out = panel
        .server
        .post("/api/auth/sign-out")
        .add_header("Authorization", bearer(&last["access_token"]))
        .add_header("X-Forwarded-For", "203.0.113.9")
        .await;
    assert_eq!(signed_out.status_code(), 204);
    let mut entries: Vec<(String, String, i16)> = Vec::new();
    for _ in 0..200 {
        entries = sqlx::query_as("SELECT username, address, status FROM audit_log WHERE route = '/api/auth/sign-out' ORDER BY id")
            .fetch_all(&panel.db)
            .await
            .unwrap();
        if entries.iter().any(|(_, address, _)| address == "203.0.113.9") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let entry = |address: &str| ("admin".to_owned(), address.to_owned(), 204);
    assert_eq!(entries, [entry("127.0.0.1"), entry("203.0.113.9")]);
}

#[sqlx::test(migrations = "./migrations")]
async fn tabs_that_refresh_together_all_stay_signed_in(db: PgPool) {
    let (panel, session) = Panel::new(db).await;
    let old = &session["refresh_token"];
    let answers = futures::future::join_all((0..4).map(|_| panel.refresh(old))).await;
    let mut tokens = Vec::new();
    for answer in &answers {
        assert_eq!(answer.status_code(), 200, "{}", answer.text());
        let answer: Value = answer.json();
        assert!(panel.works(&answer["access_token"]).await);
        assert_eq!(session_id(&answer), session_id(&session));
        tokens.push(answer["refresh_token"].clone());
    }
    assert_ne!(&tokens[0], old);
    assert!(
        tokens.iter().all(|token| token == &tokens[0]),
        "whichever tab stores its answer last"
    );

    // The answer may have been lost. The new token working does not end that.
    panel
        .execute("UPDATE user_sessions SET refreshed_at = refreshed_at - INTERVAL '50 seconds'")
        .await;
    for token in [old, &tokens[0], old] {
        assert_eq!(panel.refresh(token).await.status_code(), 200);
    }
    assert_eq!(panel.count().await, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_replaced_refresh_token_used_later_ends_the_session(db: PgPool) {
    let (panel, session) = Panel::new(db).await;
    let other = panel.login("admin").await;
    let refreshed: Value = panel.refresh(&session["refresh_token"]).await.json();
    assert!(panel.works(&refreshed["access_token"]).await);
    let a_minute_later = "UPDATE user_sessions SET refreshed_at = refreshed_at - INTERVAL '61 seconds'";
    panel.execute(a_minute_later).await;
    let again: Value = panel.refresh(&refreshed["refresh_token"]).await.json();
    assert_ne!(again["refresh_token"], refreshed["refresh_token"]);
    panel.execute(a_minute_later).await;
    assert!(panel.works(&again["access_token"]).await);

    assert_refused(&panel.refresh(&refreshed["refresh_token"]).await, "AUTH_REFRESH_INVALID");
    panel.assert_ended(&again).await;
    assert!(panel.works(&other["access_token"]).await, "the other session is not affected");
}

#[sqlx::test(migrations = "./migrations")]
async fn refreshing_extends_a_session_until_it_is_left_alone(db: PgPool) {
    let (panel, session) = Panel::new(db).await;
    panel
        .execute("UPDATE user_sessions SET expires_at = NOW() + INTERVAL '1 minute'")
        .await;
    let session: Value = panel.refresh(&session["refresh_token"]).await.json();
    let extended: bool = sqlx::query_scalar("SELECT expires_at > NOW() + INTERVAL '23 hours' FROM user_sessions")
        .fetch_one(&panel.db)
        .await
        .unwrap();
    assert!(extended);
    panel.execute("UPDATE user_sessions SET expires_at = NOW()").await;
    panel.assert_ended(&session).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn nobody_reaches_the_sessions_of_others(db: PgPool) {
    let (panel, admin) = Panel::new(db).await;
    let created = panel
        .server
        .post("/api/users")
        .add_header("Authorization", bearer(&admin["access_token"]))
        .json(&json!({"username": "ola", "password": PASSWORD, "role": "user"}))
        .await;
    assert_eq!(created.status_code(), 201, "{}", created.text());
    let ola = panel.login("ola").await;
    for (session, stranger) in [(&ola, &admin), (&admin, &ola)] {
        let listed = panel.list(session).await;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["id"], session_id(session));
        for id in [session_id(stranger), Uuid::new_v4().to_string()] {
            let refused = panel.end(session, &id).await;
            assert_eq!(refused.status_code(), 404);
            assert_eq!(refused.json::<Value>()["code"], "NOT_FOUND");
        }
        assert!(panel.works(&stranger["access_token"]).await);
    }
    assert_eq!(panel.end(&ola, &session_id(&ola)).await.status_code(), 204);
    panel.assert_ended(&ola).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn tokens_without_a_session_are_refused(db: PgPool) {
    let (panel, session) = Panel::new(db).await;
    let without_session = |token: &Value| {
        let mut claims = claims(token);
        claims.session = None;
        sign(&claims)
    };
    let access = without_session(&session["access_token"]);
    let answer = panel.server.get("/api/auth/me").add_header("Authorization", bearer(&access)).await;
    assert_refused(&answer, "AUTH_EXPIRED");
    assert_refused(&panel.sign_out(&access).await, "AUTH_EXPIRED");
    assert_eq!(first_message(&mut panel.socket(&access).await).await["code"], "UNAUTHORIZED");
    let refresh = without_session(&session["refresh_token"]);
    assert_refused(&panel.refresh(&refresh).await, "AUTH_EXPIRED");
    assert!(panel.works(&session["access_token"]).await);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_new_password_keeps_the_current_session_only(db: PgPool) {
    let (panel, session) = Panel::new(db).await;
    let other = panel.login("admin").await;
    let changed = panel
        .server
        .put("/api/account/password")
        .add_header("Authorization", bearer(&session["access_token"]))
        .json(&json!({"current_password": PASSWORD, "new_password": "another-password"}))
        .await;
    assert_eq!(changed.status_code(), 200, "{}", changed.text());
    let changed: Value = changed.json();
    let left = panel.list(&changed).await;
    assert_eq!(left.len(), 1);
    assert_eq!((&left[0]["id"], &left[0]["current"]), (&json!(session_id(&session)), &json!(true)));
    // Whoever copied its tokens is locked out as well, without ending it.
    for old in [&session, &other] {
        panel.assert_ended(old).await;
    }
    let refreshed = panel.refresh(&changed["refresh_token"]).await;
    assert_eq!(refreshed.status_code(), 200, "{}", refreshed.text());
}

#[sqlx::test(migrations = "./migrations")]
async fn a_token_from_before_a_new_password_cannot_end_the_session(db: PgPool) {
    let (panel, session) = Panel::new(db).await;
    let changed = panel
        .server
        .put("/api/account/password")
        .add_header("Authorization", bearer(&session["access_token"]))
        .json(&json!({"current_password": PASSWORD, "new_password": "another-password"}))
        .await;
    assert_eq!(changed.status_code(), 200, "{}", changed.text());
    let changed: Value = changed.json();
    let expired = |token: &Value| {
        let mut claims = claims(token);
        claims.exp = 1_000_000_000;
        sign(&claims)
    };
    for copied in [session["access_token"].clone(), expired(&session["access_token"])] {
        assert_eq!(panel.sign_out(&copied).await.status_code(), 204);
        assert!(panel.works(&changed["access_token"]).await);
    }
    assert_eq!(panel.sign_out(&expired(&changed["access_token"])).await.status_code(), 204);
    panel.assert_ended(&changed).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn what_signs_an_account_out_leaves_no_session(db: PgPool) {
    let (panel, admin) = Panel::new(db).await;
    let created: Value = panel
        .server
        .post("/api/users")
        .add_header("Authorization", bearer(&admin["access_token"]))
        .json(&json!({"username": "ola", "password": PASSWORD, "role": "user"}))
        .await
        .json();
    let account = format!("/api/users/{}", created["id"].as_str().unwrap());
    for change in [
        None,
        Some(json!({"password": PASSWORD})),
        // Last, because nobody signs in after it.
        Some(json!({"is_active": false})),
    ] {
        let ola = panel.login("ola").await;
        assert_eq!(panel.count().await, 2);
        let answer = match &change {
            Some(change) => {
                let request = panel
                    .server
                    .put(&account)
                    .add_header("Authorization", bearer(&admin["access_token"]));
                request.json(change).await
            }
            None => {
                let request = panel.server.post("/api/account/sign-out-everywhere");
                request.add_header("Authorization", bearer(&ola["access_token"])).await
            }
        };
        assert!(answer.status_code().is_success(), "{}", answer.text());
        assert_eq!(panel.count().await, 1, "{change:?}");
        panel.assert_ended(&ola).await;
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn the_last_use_is_written_once_a_minute(db: PgPool) {
    let (panel, session) = Panel::new(db).await;
    let seconds_ago = async || -> f64 {
        sqlx::query_scalar("SELECT EXTRACT(EPOCH FROM NOW() - last_used_at)::float8 FROM user_sessions")
            .fetch_one(&panel.db)
            .await
            .unwrap()
    };
    panel
        .execute("UPDATE user_sessions SET last_used_at = NOW() - INTERVAL '30 seconds'")
        .await;
    assert!(panel.works(&session["access_token"]).await);
    assert!(seconds_ago().await >= 30.0);
    panel
        .execute("UPDATE user_sessions SET last_used_at = NOW() - INTERVAL '61 seconds'")
        .await;
    assert!(panel.works(&session["access_token"]).await);
    assert!(seconds_ago().await < 30.0);
}
