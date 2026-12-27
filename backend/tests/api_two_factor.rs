mod api_common;

use std::net::SocketAddr;

use axum::extract::connect_info::MockConnectInfo;
use axum_test::{TestResponse, TestServer};
use chrono::Utc;
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use serde_json::{json, Value};
use sqlx::PgPool;
use surcast_backend::auth::models::Claims;
use surcast_backend::auth::two_factor::Secret;

const PASSWORD: &str = "admin123";

/// A server with the account `admin`, reached as through a reverse proxy.
struct Panel {
    server: TestServer,
    db: PgPool,
}

impl Panel {
    async fn new(db: PgPool) -> Self {
        let app = api_common::create_test_app(db.clone()).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
        let panel = Self {
            server: TestServer::new(app),
            db,
        };
        panel
            .post("/api/setup/init", None, json!({"username": "admin", "password": PASSWORD}))
            .await;
        panel
    }

    async fn post(&self, path: &str, session: Option<&Value>, body: Value) -> TestResponse {
        let request = self.server.post(path).json(&body);
        match session {
            Some(session) => request.add_header("Authorization", bearer(session)).await,
            None => request.await,
        }
    }

    async fn login(&self, username: &str, password: &str) -> TestResponse {
        self.post("/api/auth/login", None, json!({"username": username, "password": password}))
            .await
    }

    async fn second_step(&self, challenge: &Value, code: &str, address: &str) -> TestResponse {
        self.server
            .post("/api/auth/login/two-factor")
            .add_header("X-Forwarded-For", address)
            .json(&json!({"challenge": challenge, "code": code}))
            .await
    }

    async fn challenge(&self) -> Value {
        let answer: Value = self.login("admin", PASSWORD).await.json();
        assert_eq!(answer["two_factor_required"], true, "{answer}");
        answer["challenge"].clone()
    }

    async fn works(&self, session: &Value) -> bool {
        let response = self.server.get("/api/auth/me").add_header("Authorization", bearer(session)).await;
        response.status_code() == 200
    }

    async fn status(&self, session: &Value) -> Value {
        self.server
            .get("/api/account/two-factor")
            .add_header("Authorization", bearer(session))
            .await
            .json()
    }

    /// Lets the current code be used again, as if time had passed.
    async fn next_code(&self, app: &Secret) -> String {
        sqlx::query("UPDATE user_two_factor SET last_used_step = 0")
            .execute(&self.db)
            .await
            .unwrap();
        code(app, 0)
    }

    /// Turns it on for `admin`: the app, the recovery codes and the session.
    async fn enable(&self) -> (Secret, Vec<String>, Value) {
        let session: Value = self.login("admin", PASSWORD).await.json();
        let app = self.setup(&session).await;
        let enabled = self
            .post("/api/account/two-factor/enable", Some(&session), json!({"code": code(&app, 0)}))
            .await;
        assert_eq!(enabled.status_code(), 200, "{}", enabled.text());
        let session: Value = enabled.json();
        let codes = serde_json::from_value(session["recovery_codes"].clone()).unwrap();
        (app, codes, session)
    }

    async fn setup(&self, session: &Value) -> Secret {
        let answer = self
            .post("/api/account/two-factor/setup", Some(session), json!({"password": PASSWORD}))
            .await;
        assert_eq!(answer.status_code(), 200, "{}", answer.text());
        let answer: Value = answer.json();
        let secret = answer["secret"].as_str().unwrap();
        assert!(answer["uri"]
            .as_str()
            .unwrap()
            .starts_with(&format!("otpauth://totp/Surcast:admin?secret={secret}&")));
        Secret::parse(secret).unwrap()
    }
}

fn bearer(session: &Value) -> String {
    format!("Bearer {}", session["access_token"].as_str().unwrap())
}

/// What the app shows `steps` from now.
fn code(app: &Secret, steps: i64) -> String {
    format!("{:06}", app.code(Utc::now().timestamp() / 30 + steps))
}

/// A code the app does not show anywhere near now.
fn wrong_code(app: &Secret) -> String {
    let near: Vec<String> = (-3..=3).map(|steps| code(app, steps)).collect();
    (0..)
        .map(|number| format!("{number:06}"))
        .find(|code| !near.contains(code))
        .unwrap()
}

fn assert_refused(response: &TestResponse, status: u16, code: &str) {
    assert_eq!(response.json::<Value>()["code"], code);
    assert_eq!(response.status_code().as_u16(), status);
}

#[sqlx::test(migrations = "./migrations")]
async fn signing_in_takes_a_code_once_it_is_confirmed(db: PgPool) {
    let panel = Panel::new(db).await;
    let session: Value = panel.login("admin", PASSWORD).await.json();
    let other: Value = panel.login("admin", PASSWORD).await.json();
    assert_eq!(session["user"]["two_factor_enabled"], false);

    let enable = |code: String| panel.post("/api/account/two-factor/enable", Some(&session), json!({ "code": code }));
    assert_refused(&enable("123456".into()).await, 409, "TWO_FACTOR_NOT_STARTED");
    let refused = panel
        .post("/api/account/two-factor/setup", Some(&session), json!({"password": "not-this-one"}))
        .await;
    assert_refused(&refused, 400, "PASSWORD_WRONG");
    let abandoned = panel.setup(&session).await;
    let app = panel.setup(&session).await;
    // Whoever loses the QR code before confirming it is not locked out.
    assert!(panel.login("admin", PASSWORD).await.json::<Value>()["access_token"].is_string());
    assert_eq!(panel.status(&session).await, json!({"enabled": false, "recovery_codes_left": 0}));
    assert_refused(&enable(code(&abandoned, 0)).await, 400, "TWO_FACTOR_INVALID");
    assert!(panel.works(&session).await, "a wrong code changes nothing");

    let enabled = enable(code(&app, 0)).await;
    assert_eq!(enabled.status_code(), 200, "{}", enabled.text());
    let enabled: Value = enabled.json();
    assert_eq!(enabled["user"]["two_factor_enabled"], true);
    assert_eq!(enabled["recovery_codes"].as_array().unwrap().len(), 10);
    assert!(panel.works(&enabled).await, "the session that turned it on continues");
    assert!(!panel.works(&session).await && !panel.works(&other).await);
    assert_eq!(panel.status(&enabled).await, json!({"enabled": true, "recovery_codes_left": 10}));
    let sessions = async || -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM user_sessions")
            .fetch_one(&panel.db)
            .await
            .unwrap()
    };
    assert_eq!(sessions().await, 1);
    let again = panel
        .post("/api/account/two-factor/setup", Some(&enabled), json!({"password": PASSWORD}))
        .await;
    assert_refused(&again, 409, "TWO_FACTOR_ALREADY_ENABLED");

    // A wrong password looks like that of any account.
    let wrong = panel.login("admin", "not-this-one").await;
    let stranger = panel.login("nobody", "not-this-one").await;
    assert_eq!((wrong.status_code(), wrong.text()), (stranger.status_code(), stranger.text()));

    let last_login = || sqlx::query_scalar::<_, chrono::DateTime<Utc>>("SELECT last_login_at FROM users").fetch_one(&panel.db);
    let before = last_login().await.unwrap();
    let answer: Value = panel.login("admin", PASSWORD).await.json();
    let mut fields: Vec<&String> = answer.as_object().unwrap().keys().collect();
    fields.sort();
    assert_eq!(fields, ["challenge", "two_factor_required"]);
    let challenge = &answer["challenge"];
    let wrong = panel.second_step(challenge, &wrong_code(&app), "192.0.2.1").await;
    assert_refused(&wrong, 401, "TWO_FACTOR_INVALID");
    assert_eq!(last_login().await.unwrap(), before);
    assert_eq!(sessions().await, 1, "the password alone starts none");

    let signed_in = panel.second_step(challenge, &panel.next_code(&app).await, "192.0.2.1").await;
    assert_eq!(signed_in.status_code(), 200, "{}", signed_in.text());
    let signed_in: Value = signed_in.json();
    assert_eq!(signed_in["user"]["username"], "admin");
    assert!(panel.works(&signed_in).await);
    assert_eq!(sessions().await, 2);
    assert!(last_login().await.unwrap() > before);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_code_works_once_even_when_sent_many_times_at_once(db: PgPool) {
    let panel = Panel::new(db).await;
    let (app, recovery_codes, _) = panel.enable().await;
    let challenge = panel.challenge().await;
    for code in [panel.next_code(&app).await, recovery_codes[0].clone()] {
        let attempts = (1..=4).map(|number| {
            let (panel, challenge, code) = (&panel, &challenge, &code);
            async move { panel.second_step(challenge, code, &format!("192.0.2.{number}")).await }
        });
        let answers = futures::future::join_all(attempts).await;
        let accepted = answers.iter().filter(|answer| answer.status_code() == 200).count();
        assert_eq!(accepted, 1);
        for refused in answers.iter().filter(|answer| answer.status_code() != 200) {
            assert_refused(refused, 401, "TWO_FACTOR_INVALID");
        }
        let later = panel.second_step(&challenge, &code, "192.0.2.9").await;
        assert_refused(&later, 401, "TWO_FACTOR_INVALID");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn a_challenge_is_good_for_the_second_step_only(db: PgPool) {
    let panel = Panel::new(db).await;
    let (app, _, session) = panel.enable().await;
    let challenge = panel.challenge().await;
    assert!(!panel.works(&json!({"access_token": challenge})).await);
    let refreshed = panel.post("/api/auth/refresh", None, json!({"refresh_token": challenge})).await;
    assert_refused(&refreshed, 401, "AUTH_REFRESH_INVALID");

    let secret = api_common::test_config().jwt_secret;
    let claims = || {
        let key = DecodingKey::from_secret(secret.as_bytes());
        decode::<Claims>(challenge.as_str().unwrap(), &key, &Validation::default())
            .unwrap()
            .claims
    };
    let sign = |claims: Claims, secret: &str| encode(&Header::default(), &claims, &EncodingKey::from_secret(secret.as_bytes())).unwrap();
    let fresh = claims();
    assert_eq!(fresh.exp - fresh.iat, 5 * 60);
    let mut expired = claims();
    expired.exp = expired.iat - 120;
    let mut stranger = claims();
    stranger.sub = uuid::Uuid::new_v4().to_string();
    for challenge in [
        json!(sign(expired, &secret)),
        json!(sign(stranger, &secret)),
        json!(sign(claims(), "another-secret-another-secret-another")),
        session["access_token"].clone(),
        session["refresh_token"].clone(),
        json!("nonsense"),
    ] {
        let refused = panel.second_step(&challenge, &panel.next_code(&app).await, "192.0.2.1").await;
        assert_refused(&refused, 401, "TWO_FACTOR_EXPIRED");
    }
    let accepted = panel.second_step(&challenge, &panel.next_code(&app).await, "192.0.2.1").await;
    assert_eq!(accepted.status_code(), 200);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_changed_password_ends_a_pending_challenge(db: PgPool) {
    let panel = Panel::new(db).await;
    let (app, _, session) = panel.enable().await;
    let challenge = panel.challenge().await;
    let changed = panel
        .server
        .put("/api/account/password")
        .add_header("Authorization", bearer(&session))
        .json(&json!({"current_password": PASSWORD, "new_password": "another-password"}))
        .await;
    assert_eq!(changed.status_code(), 200);
    let refused = panel.second_step(&challenge, &panel.next_code(&app).await, "192.0.2.1").await;
    assert_refused(&refused, 401, "TWO_FACTOR_EXPIRED");
}

#[sqlx::test(migrations = "./migrations")]
async fn recovery_codes_work_once_and_can_be_renewed(db: PgPool) {
    let panel = Panel::new(db).await;
    let (app, codes, session) = panel.enable().await;
    let challenge = panel.challenge().await;
    let stored: Vec<String> = sqlx::query_scalar("SELECT code_hash FROM user_recovery_codes")
        .fetch_all(&panel.db)
        .await
        .unwrap();
    assert!(!stored.iter().any(|stored| codes.contains(stored)));

    let typed = format!(" {} ", codes[0].to_uppercase().replace('-', " "));
    assert_eq!(panel.second_step(&challenge, &typed, "192.0.2.1").await.status_code(), 200);
    assert_refused(
        &panel.second_step(&challenge, &codes[0], "192.0.2.1").await,
        401,
        "TWO_FACTOR_INVALID",
    );
    assert_eq!(panel.status(&session).await["recovery_codes_left"], 9);

    let renew = |code: String| panel.post("/api/account/two-factor/recovery-codes", Some(&session), json!({ "code": code }));
    assert_refused(&renew(wrong_code(&app)).await, 400, "TWO_FACTOR_INVALID");
    let renewed: Value = renew(panel.next_code(&app).await).await.json();
    let renewed: Vec<String> = serde_json::from_value(renewed["recovery_codes"].clone()).unwrap();
    assert_eq!(panel.status(&session).await["recovery_codes_left"], 10);
    let old = panel.second_step(&challenge, &codes[1], "192.0.2.1").await;
    assert_refused(&old, 401, "TWO_FACTOR_INVALID");
    assert_eq!(panel.second_step(&challenge, &renewed[1], "192.0.2.1").await.status_code(), 200);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_stolen_password_does_not_give_unlimited_guesses(db: PgPool) {
    let panel = Panel::new(db).await;
    let (app, recovery_codes, _) = panel.enable().await;
    // Strangers cannot use up the attempts of the owner.
    for number in 1..=10 {
        let refused = panel
            .second_step(&json!("made-up"), "000000", &format!("198.51.100.{number}"))
            .await;
        assert_refused(&refused, 401, "TWO_FACTOR_EXPIRED");
    }
    let challenge = panel.challenge().await;
    for number in 1..=10 {
        let refused = panel.second_step(&challenge, &wrong_code(&app), &format!("192.0.2.{number}")).await;
        assert_refused(&refused, 401, "TWO_FACTOR_INVALID");
    }
    let right = panel.next_code(&app).await;
    for code in [&right, &recovery_codes[0]] {
        // Neither a new address nor a new challenge helps.
        let refused = panel.second_step(&panel.challenge().await, code, "192.0.2.200").await;
        assert_refused(&refused, 429, "TWO_FACTOR_THROTTLED");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn wrong_codes_and_wrong_passwords_share_the_limit_of_an_address(db: PgPool) {
    let panel = Panel::new(db).await;
    let (app, _, _) = panel.enable().await;
    let login = |password: &'static str| {
        panel
            .server
            .post("/api/auth/login")
            .add_header("X-Forwarded-For", "192.0.2.1")
            .json(&json!({"username": "admin", "password": password}))
    };
    for _ in 0..5 {
        assert_eq!(login("not-this-one").await.status_code(), 401);
        // The right password in between does not start the count again.
        let challenge = login(PASSWORD).await.json::<Value>()["challenge"].clone();
        let refused = panel.second_step(&challenge, &wrong_code(&app), "192.0.2.1").await;
        assert_refused(&refused, 401, "TWO_FACTOR_INVALID");
    }
    assert_refused(&login(PASSWORD).await, 429, "LOGIN_THROTTLED");
    let challenge = panel.challenge().await;
    let refused = panel.second_step(&challenge, &panel.next_code(&app).await, "192.0.2.1").await;
    assert_refused(&refused, 429, "LOGIN_THROTTLED");
    let owner = panel.second_step(&challenge, &panel.next_code(&app).await, "192.0.2.2").await;
    assert_eq!(owner.status_code(), 200);
}

#[sqlx::test(migrations = "./migrations")]
async fn turning_it_off_takes_the_password_and_a_code(db: PgPool) {
    let panel = Panel::new(db).await;
    let (app, _, session) = panel.enable().await;
    let disable = |password: &str, code: String| {
        panel.post(
            "/api/account/two-factor/disable",
            Some(&session),
            json!({"password": password, "code": code}),
        )
    };
    let right = panel.next_code(&app).await;
    assert_refused(&disable("not-this-one", right.clone()).await, 400, "PASSWORD_WRONG");
    assert_refused(&disable(PASSWORD, wrong_code(&app)).await, 400, "TWO_FACTOR_INVALID");
    assert_eq!(panel.status(&session).await["enabled"], true);
    assert_eq!(disable(PASSWORD, right).await.status_code(), 204);
    assert_eq!(panel.status(&session).await, json!({"enabled": false, "recovery_codes_left": 0}));
    assert!(panel.login("admin", PASSWORD).await.json::<Value>()["access_token"].is_string());
    assert_refused(&disable(PASSWORD, code(&app, 1)).await, 409, "TWO_FACTOR_NOT_ENABLED");
}

#[sqlx::test(migrations = "./migrations")]
async fn an_administrator_can_reset_it_for_others(db: PgPool) {
    let panel = Panel::new(db).await;
    let (_, _, owner) = panel.enable().await;
    let created: Value = panel
        .post(
            "/api/users",
            Some(&owner),
            json!({"username": "second", "password": PASSWORD, "role": "admin"}),
        )
        .await
        .json();
    let second: Value = panel.login("second", PASSWORD).await.json();
    let reset = |session: &Value, id: &Value| {
        panel
            .server
            .delete(&format!("/api/users/{}/two-factor", id.as_str().unwrap()))
            .add_header("Authorization", bearer(session))
    };
    let owner_id = &owner["user"]["id"];
    let enabled_accounts = async || -> Vec<Value> {
        let users = panel.server.get("/api/users").add_header("Authorization", bearer(&second)).await;
        let users: Vec<Value> = users.json();
        users.into_iter().filter(|user| user["two_factor_enabled"] == true).collect()
    };
    assert_eq!(enabled_accounts().await[0]["username"], "admin");
    assert_refused(&reset(&owner, owner_id).await, 403, "TWO_FACTOR_OWN_RESET");
    assert_eq!(reset(&second, &json!(uuid::Uuid::new_v4())).await.status_code(), 404);

    let challenge = panel.challenge().await;
    assert_eq!(reset(&second, owner_id).await.status_code(), 204);
    assert!(!panel.works(&owner).await);
    assert!(enabled_accounts().await.is_empty());
    let pending = panel.second_step(&challenge, "123456", "192.0.2.1").await;
    assert_refused(&pending, 401, "TWO_FACTOR_EXPIRED");
    let owner: Value = panel.login("admin", PASSWORD).await.json();
    assert!(panel.works(&owner).await);

    sqlx::query("UPDATE users SET role = 'user' WHERE username = 'second'")
        .execute(&panel.db)
        .await
        .unwrap();
    assert_eq!(reset(&second, &owner["user"]["id"]).await.status_code(), 403);
    assert_eq!(created["two_factor_enabled"], false);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_demo_account_has_no_second_step(db: PgPool) {
    let panel = Panel::new(db).await;
    let (_, _, owner) = panel.enable().await;
    let second = panel
        .post(
            "/api/users",
            Some(&owner),
            json!({"username": "second", "password": PASSWORD, "role": "admin"}),
        )
        .await;
    assert_eq!(second.status_code(), 201);
    let second: Value = panel.login("second", PASSWORD).await.json();
    let changed = panel
        .server
        .put(&format!("/api/users/{}", owner["user"]["id"].as_str().unwrap()))
        .add_header("Authorization", bearer(&second))
        .json(&json!({"role": "demo"}))
        .await;
    assert_eq!(changed.json::<Value>()["two_factor_enabled"], false, "{}", changed.text());
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_recovery_codes")
        .fetch_one(&panel.db)
        .await
        .unwrap();
    assert_eq!(left, 0);
    let setup = panel
        .post("/api/account/two-factor/setup", Some(&owner), json!({"password": PASSWORD}))
        .await;
    assert_refused(&setup, 403, "DEMO_RESTRICTED");
}
