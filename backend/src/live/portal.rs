//! The page for DJs. Their accounts cannot sign in to the panel, and accounts
//! of the panel cannot sign in here: the tokens have a purpose of their own.

use std::sync::Arc;

use axum::extract::{FromRequestParts, Path, Query, Request, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Local, NaiveDateTime, TimeDelta, TimeZone, Utc};
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use super::handlers::{running, FinishedRecording};
use super::models::*;
use super::repository::{self, Account};
use super::{credentials, LiveStatus};
use crate::api::AppState;
use crate::auth::models::TokenPurpose;
use crate::auth::passwords;
use crate::auth::throttle::{ClientAddress, LoginThrottle, ThrottleKey};
use crate::broadcast::format::AudioFormat;
use crate::config::Config;
use crate::errors::{AppError, DbResult};
use crate::jingles::deck::{self, DeckSet, PlayJingle};

/// Long enough for a show. There is no way to renew a token.
const TOKEN_HOURS: i64 = 12;

/// The only routes a DJ's token opens. They check it themselves, see
/// [`Account::from_request_parts`].
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/dj/login", post(login))
        .route("/api/dj/logout", post(logout))
        .route("/api/dj/me", get(status))
        .route("/api/dj/recordings", get(list_recordings))
        .route("/api/dj/recordings/{broadcast_id}/file", get(serve_recording))
        .route("/api/dj/jingles", get(list_jingles))
        .route("/api/dj/jingles/play", post(play_jingle))
        .route("/api/dj/jingles/stop", post(stop_jingle))
}

#[derive(Serialize, Deserialize)]
struct Claims {
    sub: Uuid,
    exp: i64,
    iat: i64,
    purpose: TokenPurpose,
    #[serde(rename = "sid")]
    session: Uuid,
}

fn sign_token(streamer_id: Uuid, session: Uuid, expires_at: DateTime<Utc>, secret: &str) -> Result<String, AppError> {
    let claims = Claims {
        sub: streamer_id,
        exp: expires_at.timestamp(),
        iat: Utc::now().timestamp(),
        purpose: TokenPurpose::Dj,
        session,
    };
    encode(&Header::default(), &claims, &EncodingKey::from_secret(secret.as_bytes())).db_error("failed to sign a DJ token")
}

fn read_token(token: &str, secret: &str, validation: &Validation) -> Option<Claims> {
    let key = DecodingKey::from_secret(secret.as_bytes());
    let claims = decode::<Claims>(token, &key, validation).ok()?.claims;
    (claims.purpose == TokenPurpose::Dj).then_some(claims)
}

fn bearer(headers: &HeaderMap) -> Result<&str, AppError> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(|| AppError::unauthorized("Not signed in".into()).with_code("AUTH_MISSING"))
}

fn session_ended() -> AppError {
    AppError::unauthorized("Invalid or expired token".into()).with_code("AUTH_EXPIRED")
}

/// The DJ who sent a request. Looked up every time, because a session ends
/// with a sign-out, with the account and with its password.
impl FromRequestParts<AppState> for Account {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        let token = bearer(&parts.headers)?;
        let claims = read_token(token, &state.config.jwt_secret, &Validation::default()).ok_or_else(session_ended)?;
        repository::find_signed_in(&state.db, claims.session)
            .await?
            .ok_or_else(session_ended)
    }
}

/// The station as it is looked up at a sign-in. DJs type it like the mount.
pub(crate) fn entered_station(station: &str) -> String {
    station.trim().trim_matches('/').to_ascii_lowercase()
}

async fn login(
    State(db): State<PgPool>,
    State(config): State<Config>,
    Extension(throttle): Extension<Arc<LoginThrottle>>,
    ClientAddress(address): ClientAddress,
    Json(request): Json<DjLoginRequest>,
) -> Result<Json<DjSession>, AppError> {
    // Counted apart from accounts of the panel with the same name.
    let attempt = ThrottleKey::new(&format!("dj\0{}", request.username), address);
    throttle.attempt(attempt)?;
    passwords::hold_refusal(check_login(&db, &config, &throttle, attempt, &request))
        .await
        .map(Json)
}

async fn check_login(
    db: &PgPool,
    config: &Config,
    throttle: &LoginThrottle,
    attempt: ThrottleKey,
    request: &DjLoginRequest,
) -> Result<DjSession, AppError> {
    let station = entered_station(&request.station);
    let refused = || AppError::unauthorized("Wrong station, username or password".into()).with_code("DJ_CREDENTIALS_INVALID");
    let login = credentials::verify(db, &station, &request.username, &request.password)
        .await?
        .ok_or_else(refused)?;
    let account = repository::find_account(db, login.streamer_id)
        .await?
        // DJ software may put the name into the password, this form may not:
        // it would get around the limit for that name.
        .filter(|account| account.username == request.username)
        .ok_or_else(refused)?;
    // The failures before are kept: a DJ of one station must not get more
    // guesses at a DJ with the same name on another.
    throttle.take_back(attempt);
    if !account.is_active {
        return Err(AppError::forbidden("This account is disabled".into()).with_code("ACCOUNT_DISABLED"));
    }
    let expires_at = Utc::now() + TimeDelta::hours(TOKEN_HOURS);
    let session = repository::start_session(db, &login, expires_at).await?.ok_or_else(refused)?;
    Ok(DjSession {
        token: sign_token(account.id, session, expires_at, &config.jwt_secret)?,
        expires_at,
    })
}

/// Ends this session only. Also takes the token of one that is over already.
async fn logout(State(db): State<PgPool>, State(config): State<Config>, headers: HeaderMap) -> Result<StatusCode, AppError> {
    let mut validation = Validation::default();
    validation.validate_exp = false;
    let claims = read_token(bearer(&headers)?, &config.jwt_secret, &validation).ok_or_else(session_ended)?;
    repository::end_session(&db, claims.session).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The DJ who is heard on a station.
fn on_air(state: &AppState, station_id: Uuid) -> Option<LiveStatus> {
    running(&state.streamers, station_id).and_then(|streamer| streamer.live_status())
}

async fn status(account: Account, State(state): State<AppState>) -> Result<Json<DjStatus>, AppError> {
    let station_id = account.station_id;
    let settings = repository::load_settings(&state.db, station_id).await?;
    let schedule = repository::find_schedule(&state.db, account.id).await?;
    let address = repository::public_address(&state.db).await?;
    let connection = DjConnection {
        host: address.parse::<Uri>().ok().and_then(|uri| uri.host().map(str::to_owned)),
        port: state.config.live_port,
        mount: repository::connection_mount(&state.db, station_id).await?,
        username: account.username,
        formats: AudioFormat::ALL,
    };

    let local = Local::now();
    let now = local.with_timezone(&Utc);
    let (current, next) = slots_at(&schedule, local.naive_local());
    let moment = |time: NaiveDateTime| {
        moment(time, now, |time| {
            Local.from_local_datetime(time).map(|time| time.with_timezone(&Utc))
        })
    };
    Ok(Json(DjStatus {
        now,
        id: account.id,
        name: account.name,
        station: DjStation {
            id: station_id,
            name: account.station_name,
            is_started: running(&state.streamers, station_id).is_some(),
        },
        live_enabled: settings.enabled,
        connection,
        enforce_schedule: account.enforce_schedule,
        current_slot: current.map(|slot| CurrentSlot {
            ends_at: slot.ends_at.map(moment),
        }),
        next_slot: next.map(|slot| NextSlot {
            starts_at: moment(slot.starts_at),
            ends_at: moment(slot.ends_at),
        }),
        on_air: on_air(&state, station_id),
        jingles_enabled: settings.dj_jingles,
    }))
}

async fn list_recordings(
    account: Account,
    State(db): State<PgPool>,
    Query(query): Query<DjRecordingsQuery>,
) -> Result<Json<BroadcastPage>, AppError> {
    let page = query.page.unwrap_or(1).clamp(1, i64::from(i32::MAX));
    let per_page = query.per_page.unwrap_or(20).clamp(1, 200);
    Ok(Json(BroadcastPage {
        broadcasts: repository::find_own_recordings(&db, account.id, per_page, (page - 1) * per_page).await?,
        total: repository::count_own_recordings(&db, account.id).await?,
        page,
        per_page,
    }))
}

async fn serve_recording(
    account: Account,
    State(db): State<PgPool>,
    State(config): State<Config>,
    Path(broadcast_id): Path<Uuid>,
    Query(query): Query<RecordingQuery>,
    request: Request,
) -> Result<Response, AppError> {
    let file = repository::find_own_recording(&db, account.id, broadcast_id).await?;
    FinishedRecording::of(file)?.send(config, query.download != 0, request).await
}

/// Jingles are for the DJ on air, if the station lets DJs play them.
async fn require_jingles(state: &AppState, account: &Account) -> Result<(), AppError> {
    if !repository::load_settings(&state.db, account.station_id).await?.dj_jingles {
        return Err(AppError::forbidden("This station does not let DJs play jingles".into()).with_code("DJ_JINGLES_DISABLED"));
    }
    if on_air(state, account.station_id).is_none_or(|live| live.streamer_id != account.id) {
        return Err(AppError::conflict("You are not on air".into()).with_code("DJ_NOT_ON_AIR"));
    }
    Ok(())
}

async fn list_jingles(account: Account, State(state): State<AppState>) -> Result<Json<Vec<DeckSet>>, AppError> {
    require_jingles(&state, &account).await?;
    Ok(Json(deck::list(&state.db, account.station_id).await?))
}

async fn play_jingle(account: Account, State(state): State<AppState>, Json(request): Json<PlayJingle>) -> Result<StatusCode, AppError> {
    require_jingles(&state, &account).await?;
    deck::play(&state, account.station_id, request).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn stop_jingle(account: Account, State(state): State<AppState>) -> Result<StatusCode, AppError> {
    require_jingles(&state, &account).await?;
    deck::stop(&state, account.station_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum_test::{TestResponse, TestServer};
    use serde_json::{json, Value};

    use super::*;
    use crate::api::router::router_for_state;
    use crate::auth::middleware::verify_token;
    use crate::broadcast::engine::LiveSession;
    use crate::broadcast::mixer::LiveTransition;
    use crate::events::testsupport::{state, station, user};
    use crate::stations::handlers::stream::tests::recording_streamer;
    use crate::streamer::testsupport::{wait_for, write_wav, RecordingPipeline};

    const SECRET: &str = "test-secret-thirtytwo-chars-minimum!!";

    fn token(purpose: &str) -> String {
        let claims = json!({
            "sub": Uuid::from_u128(1),
            "exp": 9_999_999_999_u64,
            "iat": 1_000_000_000,
            "purpose": purpose,
            "sid": Uuid::from_u128(2),
        });
        encode(&Header::default(), &claims, &EncodingKey::from_secret(SECRET.as_bytes())).unwrap()
    }

    #[test]
    fn a_token_opens_either_the_panel_or_the_dj_page() {
        let read = |token: &str, secret| read_token(token, secret, &Validation::default());
        assert!(verify_token(&token("access"), SECRET).is_ok());
        assert!(verify_token(&token("dj"), SECRET).is_err());
        assert!(read(&token("dj"), SECRET).is_some());
        for purpose in ["access", "refresh", "two_factor"] {
            assert!(read(&token(purpose), SECRET).is_none(), "{purpose}");
        }
        assert!(read(&token("dj"), "another-secret").is_none());
    }

    struct Page {
        server: TestServer,
        token: String,
    }

    impl Page {
        async fn request(&self, method: &str, path: &str, body: Option<Value>) -> TestResponse {
            let request = self
                .server
                .method(method.parse().unwrap(), &format!("/api/dj/{path}"))
                .add_header("Authorization", format!("Bearer {}", self.token));
            match body {
                Some(body) => request.json(&body).await,
                None => request.await,
            }
        }

        async fn refusal(&self, method: &str, path: &str, body: Option<Value>) -> (u16, String) {
            let answer = self.request(method, path, body).await;
            let code = answer.json::<Value>()["code"].as_str().unwrap().to_owned();
            (answer.status_code().as_u16(), code)
        }
    }

    /// Creates a DJ and signs them in.
    async fn sign_in(state: &AppState, station_id: Uuid, username: &str) -> (Uuid, Page) {
        let id = sqlx::query_scalar("INSERT INTO station_streamers (station_id, username, password_hash) VALUES ($1, $2, $3) RETURNING id")
            .bind(station_id)
            .bind(username)
            .bind(credentials::hash("password".into()).await.unwrap())
            .fetch_one(&state.db)
            .await
            .unwrap();
        let throttle = Extension(Arc::new(LoginThrottle::default()));
        let server = TestServer::new(router_for_state(state.clone()).layer(throttle));
        let login = json!({ "station": "radio", "username": username, "password": "password" });
        let session = server.post("/api/dj/login").json(&login).await.json::<Value>();
        let token = session["token"].as_str().unwrap().to_owned();
        (id, Page { server, token })
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_refused_login_does_not_tell_how_the_password_is_stored(db: PgPool) {
        let music = tempfile::tempdir().unwrap();
        let state = state(&db, &music.path().to_string_lossy());
        let station_id = station(&db, "Radio", user(&db, "owner", "user").await).await;
        // Checked much faster than others.
        let hash = "$argon2i$v=19$m=1024,t=2,p=1$UGhwU2FsdE9mMTZCeXRlcw$mqQd6P9BAfeNM/7omCx6y3P/qxxzSc3vYS6aHqT0tD4";
        sqlx::query("INSERT INTO station_streamers (station_id, username, password_hash) VALUES ($1, 'ana', $2)")
            .bind(station_id)
            .bind(hash)
            .execute(&db)
            .await
            .unwrap();
        let throttle = Extension(Arc::new(LoginThrottle::default()));
        let server = TestServer::new(router_for_state(state).layer(throttle));
        for username in ["ana", "nobody"] {
            let started = std::time::Instant::now();
            let login = json!({ "station": "radio", "username": username, "password": "wrong horse" });
            let answer = server.post("/api/dj/login").json(&login).await;
            assert_eq!(answer.json::<Value>()["code"], "DJ_CREDENTIALS_INVALID", "{username}");
            assert!(started.elapsed() >= passwords::REFUSAL_TIME, "{username}");
        }
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn jingles_are_for_the_dj_on_air_and_only_when_allowed(db: PgPool) {
        let music = tempfile::tempdir().unwrap();
        let state = state(&db, &music.path().to_string_lossy());
        let station_id = station(&db, "Radio", user(&db, "owner", "user").await).await;
        let set: Uuid = sqlx::query_scalar("INSERT INTO station_jingle_sets (station_id, name) VALUES ($1, 'Idents') RETURNING id")
            .bind(station_id)
            .fetch_one(&db)
            .await
            .unwrap();
        let file = music.path().join("hello.wav");
        write_wav(&file, Duration::from_secs(1), 2_000);
        let jingle: Uuid = sqlx::query_scalar(
            "INSERT INTO station_jingles (set_id, name, file_path, duration_ms) VALUES ($1, 'Hello', $2, 1000) RETURNING id",
        )
        .bind(set)
        .bind(file.to_string_lossy())
        .fetch_one(&db)
        .await
        .unwrap();
        let (ana_id, ana) = sign_in(&state, station_id, "ana").await;
        let (_, ben) = sign_in(&state, station_id, "ben").await;
        let unknown = || Some(json!({ "jingle_id": Uuid::nil() }));
        let not_on_air = (409, "DJ_NOT_ON_AIR".to_owned());
        assert_eq!(ana.refusal("GET", "jingles", None).await, not_on_air, "the station is stopped");

        let pipeline = Arc::new(RecordingPipeline::new());
        let (streamer, _keepalive) = recording_streamer(&db, station_id, pipeline).await;
        state.streamers.lock().unwrap().insert(station_id, streamer.clone());
        assert_eq!(ana.refusal("GET", "jingles", None).await, not_on_air);
        let me = ana.request("GET", "me", None).await.json::<Value>();
        assert_eq!((&me["station"]["is_started"], &me["on_air"]), (&json!(true), &Value::Null));

        let session = LiveSession {
            broadcast_id: Uuid::new_v4(),
            streamer_id: ana_id,
            streamer_name: "Ana".into(),
            transition: LiveTransition {
                buffer: Duration::from_millis(20),
                before: None,
                after: None,
            },
        };
        let input = streamer.connect_live(session).await.expect("nobody else is on air");
        input.push(&[0; 200 * crate::broadcast::BLOCK_SAMPLES]);
        wait_for("the DJ to be heard", || streamer.live_status().is_some()).await;

        let me = ben.request("GET", "me", None).await.json::<Value>();
        assert_eq!(me["on_air"]["streamer_id"], json!(ana_id));
        let sets = ana.request("GET", "jingles", None).await.json::<Value>();
        assert_eq!(sets[0]["name"], "Idents");
        assert_eq!(sets[0]["jingles"][0]["name"], "Hello");
        let missing = ana.refusal("POST", "jingles/play", unknown()).await;
        assert_eq!(missing, (404, "NOT_FOUND".to_owned()), "it got as far as looking for the jingle");

        let hello = json!({ "jingle_id": jingle });
        assert_eq!(ana.request("POST", "jingles/play", Some(hello)).await.status_code(), 204);
        // Stored once it is over.
        let played = async {
            loop {
                let title: Option<String> =
                    sqlx::query_scalar("SELECT title FROM play_history WHERE station_id = $1 AND kind = 'jingle' AND ended_at IS NOT NULL")
                        .bind(station_id)
                        .fetch_optional(&db)
                        .await
                        .unwrap();
                if let Some(title) = title {
                    break title;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let played = tokio::time::timeout(Duration::from_secs(10), played).await;
        assert_eq!(played.expect("the jingle must be in the history"), "Hello");
        assert_eq!(ana.request("POST", "jingles/stop", None).await.status_code(), 204);
        for (method, path, body) in [
            ("GET", "jingles", None),
            ("POST", "jingles/play", unknown()),
            ("POST", "jingles/stop", None),
        ] {
            assert_eq!(ben.refusal(method, path, body).await, not_on_air, "{path} by another DJ");
        }

        let settings = SaveLiveSettings {
            settings: LiveSettings {
                enabled: true,
                ..LiveSettings::default()
            },
            dj_jingles: Some(false),
        };
        repository::save_settings(&db, station_id, &settings).await.unwrap();
        for (method, path, body) in [
            ("GET", "jingles", None),
            ("POST", "jingles/play", unknown()),
            ("POST", "jingles/stop", None),
        ] {
            let refusal = ana.refusal(method, path, body).await;
            assert_eq!(refusal, (403, "DJ_JINGLES_DISABLED".to_owned()), "{path}");
        }
        assert_eq!(ana.request("GET", "me", None).await.json::<Value>()["jingles_enabled"], false);
        drop(input);
        streamer.shutdown().await;
    }
}
