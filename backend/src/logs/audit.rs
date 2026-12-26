//! Who changed what, through the panel or the API.

mod list;

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, OnceLock};

use axum::body::{to_bytes, Body};
use axum::extract::{MatchedPath, Query, RawPathParams, Request, State};
use axum::http::{Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use chrono::{DateTime, Utc};
use jsonwebtoken::{decode, DecodingKey, Validation};
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::api::AppState;
use crate::auth::middleware::{AuthUser, TokenGrant};
use crate::auth::throttle::ClientAddress;
use crate::errors::{generic_code, AppError, DbResult, ErrorCode};

const QUEUE: usize = 1024;
/// Longer paths and names are cut off.
const MAX_TEXT: usize = 500;
/// Requests and answers of a sign-in are far smaller.
const MAX_SIGN_IN_BODY: usize = 64 * 1024;

/// The client went away before the answer; the change may still have happened.
const NO_ANSWER: u16 = 499;

const LOGIN: &str = "/api/auth/login";
const SECOND_STEP: &str = "/api/auth/login/two-factor";
const SETUP: &str = "/api/setup/init";

/// They answer a question and change nothing.
const NOT_CHANGES: [&str; 7] = [
    "/api/songs/count",
    "/api/admin/webhooks/preview",
    "/api/stations/{id}/webhooks/preview",
    "/api/admin/icecast/test",
    "/api/admin/tts/preview",
    "/api/admin/tts/conflicts",
    "/api/admin/tts/python/assist",
];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/admin/audit", get(list::list))
        .route("/api/auth/sign-out", post(sign_out))
}

/// The panel forgets its tokens on its own. This is how the log learns of it.
async fn sign_out() -> StatusCode {
    StatusCode::NO_CONTENT
}

/// Who does something, and from where.
#[derive(Clone, Debug)]
pub struct Actor {
    pub user_id: Uuid,
    pub token: Option<Arc<TokenGrant>>,
    pub address: Option<IpAddr>,
}

#[derive(Debug)]
enum Account {
    Known {
        id: Uuid,
        /// Read before the change, which may delete the account.
        username: Option<String>,
    },
    /// Entered at a sign-in. Kept only if there is such an account: people
    /// type their password into the wrong field.
    Entered(String),
}

#[derive(Debug)]
struct Record {
    created_at: DateTime<Utc>,
    account: Account,
    token: Option<Arc<TokenGrant>>,
    address: Option<IpAddr>,
    method: String,
    route: String,
    path: String,
    station_id: Option<Uuid>,
    station_name: Option<String>,
    object: Option<String>,
    status: u16,
    error_code: Option<&'static str>,
}

impl Record {
    fn new(account: Account, address: Option<IpAddr>, method: &Method, route: String, path: &str) -> Self {
        Self {
            created_at: Utc::now(),
            account,
            token: None,
            address,
            method: method.to_string(),
            route,
            path: shorten(path.to_owned()),
            station_id: None,
            station_name: None,
            object: None,
            status: NO_ANSWER,
            error_code: None,
        }
    }
}

fn shorten(mut text: String) -> String {
    text.truncate(text.floor_char_boundary(MAX_TEXT));
    text
}

/// Writes entries in the background, so that no request waits for them.
#[derive(Default)]
pub struct AuditLog {
    queue: OnceLock<mpsc::Sender<Record>>,
}

impl AuditLog {
    fn queue(&self, db: &PgPool) -> &mpsc::Sender<Record> {
        self.queue.get_or_init(|| {
            let (sender, records) = mpsc::channel(QUEUE);
            tokio::spawn(write_all(db.clone(), records));
            sender
        })
    }

    /// A playback command that came through a WebSocket. Listed like the HTTP
    /// request that does the same: `command` is the last part of its path, or
    /// `start` for `play`.
    pub fn command(&self, db: &PgPool, actor: &Actor, command: &str, station_id: Uuid, outcome: Result<(), &AppError>) {
        let account = Account::Known {
            id: actor.user_id,
            username: None,
        };
        let command = if command == "start" { "play" } else { command };
        let route = format!("/api/stations/{{id}}/stream/{command}");
        let path = format!("/api/stations/{station_id}/stream/{command}");
        let mut record = Record::new(account, actor.address, &Method::POST, route, &path);
        record.token.clone_from(&actor.token);
        record.station_id = Some(station_id);
        (record.status, record.error_code) = match outcome {
            Ok(()) => (StatusCode::OK.as_u16(), None),
            Err(error) => (error.status().as_u16(), Some(error.code())),
        };
        send(self.queue(db), record);
    }
}

fn send(queue: &mpsc::Sender<Record>, record: Record) {
    if let Err(error) = queue.try_send(record) {
        let record = error.into_inner();
        tracing::error!(
            record.method,
            record.path,
            record.status,
            "the activity log is overloaded, an entry is missing"
        );
    }
}

async fn write_all(db: PgPool, mut records: mpsc::Receiver<Record>) {
    while let Some(record) = records.recv().await {
        // Logged by `db_error`; the next one may work again.
        let _ = write(&db, &record).await;
    }
}

/// Refused sign-ins that anybody can cause without end are stored once a
/// minute per address.
const INSERT: &str = "INSERT INTO audit_log \
        (created_at, user_id, username, token_name, token_prefix, address, method, route, path, \
         station_id, station_name, object, status, error_code) \
     SELECT $1, u.id, COALESCE(u.username, $4, ''), $5, (SELECT key_prefix FROM api_keys WHERE id = $6), $7, $8, $9, $10, \
         s.id, COALESCE($12, s.name), $13, $14, $15 \
     FROM (SELECT 1) one \
     LEFT JOIN users u ON u.id = $2 OR u.username = $3 \
     LEFT JOIN stations s ON s.id = $11 \
     WHERE $3::text IS NULL OR (u.id IS NOT NULL AND $14 <> 429) OR NOT EXISTS ( \
         SELECT 1 FROM audit_log a \
         WHERE a.created_at > $1 - INTERVAL '1 minute' AND a.route = $9 AND a.username = COALESCE(u.username, '') \
           AND a.address IS NOT DISTINCT FROM $7 AND a.error_code IS NOT DISTINCT FROM $15)";

async fn write(db: &PgPool, record: &Record) -> Result<(), AppError> {
    let (user_id, entered, username) = match &record.account {
        Account::Known { id, username } => (Some(id), None, username.as_deref()),
        Account::Entered(name) => (None, Some(name), None),
    };
    sqlx::query(INSERT)
        .bind(record.created_at)
        .bind(user_id)
        .bind(entered)
        .bind(username)
        .bind(record.token.as_ref().map(|token| &token.name))
        .bind(record.token.as_ref().map(|token| token.id))
        .bind(record.address.map(|address| address.to_string()))
        .bind(&record.method)
        .bind(&record.route)
        .bind(&record.path)
        .bind(record.station_id)
        .bind(&record.station_name)
        .bind(&record.object)
        .bind(record.status as i16)
        .bind(record.error_code)
        .execute(db)
        .await
        .db_error("failed to write the activity log")?;
    Ok(())
}

/// Sends its record when dropped, so that nobody avoids the log by closing the
/// connection early.
struct Pending {
    record: Option<Record>,
    queue: mpsc::Sender<Record>,
}

impl Pending {
    fn finish(mut self, response: &Response, error_code: Option<&'static str>) {
        if let Some(record) = &mut self.record {
            record.status = response.status().as_u16();
            record.error_code = error_code;
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(mut record) = self.record.take() {
            if std::thread::panicking() {
                record.status = StatusCode::INTERNAL_SERVER_ERROR.as_u16();
            }
            send(&self.queue, record);
        }
    }
}

fn error_code(response: &Response) -> Option<&'static str> {
    let status = response.status();
    let failed = status.is_client_error() || status.is_server_error();
    failed.then(|| {
        let code = response.extensions().get::<ErrorCode>();
        code.map_or_else(|| generic_code(status).0, |code| code.0)
    })
}

fn matched_route(request: &Request<Body>) -> String {
    let matched = request.extensions().get::<MatchedPath>();
    matched.map(|route| route.as_str().to_owned()).unwrap_or_default()
}

/// Runs behind authentication and around the permission check, so that refused
/// attempts are seen too.
pub async fn record(
    State(state): State<AppState>,
    ClientAddress(address): ClientAddress,
    params: RawPathParams,
    request: Request<Body>,
    next: Next,
) -> Response {
    let route = matched_route(&request);
    let user = request.extensions().get::<AuthUser>().cloned();
    // Demo accounts only change their own sandbox.
    let recorded = !request.method().is_safe() && state.sandbox.is_none() && !NOT_CHANGES.contains(&route.as_str());
    let Some(user) = user.filter(|_| recorded) else {
        return next.run(request).await;
    };

    // Before the change: afterwards the names may be gone.
    let names = Names::find(&state.auth_db, user.id, &route, &params, request.uri()).await;
    let account = Account::Known {
        id: user.id,
        username: names.username,
    };
    let mut record = Record::new(account, address, request.method(), route, request.uri().path());
    record.token = user.token;
    record.station_id = names.station_id;
    record.station_name = names.station_name;
    record.object = names.object.map(shorten);
    let pending = Pending {
        record: Some(record),
        queue: state.services.logs.audit().queue(&state.auth_db).clone(),
    };
    let response = next.run(request).await;
    pending.finish(&response, error_code(&response));
    response
}

/// What a route changes, besides the station.
#[derive(Debug, PartialEq, Eq)]
enum Object {
    /// Parameter, table and the column with the name.
    Row(&'static str, &'static str, &'static str),
    /// The parameter is the name.
    Parameter(&'static str),
    /// A path in the library.
    File,
}

fn object(route: &str) -> Option<Object> {
    use Object::{File, Parameter, Row};
    let parts: Vec<&str> = route.strip_prefix("/api/")?.split('/').collect();
    Some(match parts.as_slice() {
        ["users", "{id}", ..] => Row("id", "users", "username"),
        ["roles", "{id}", ..] => Row("id", "roles", "name"),
        ["api-keys", "{id}", ..] => Row("id", "api_keys", "name"),
        ["playlists", "{id}", ..] => Row("id", "playlists", "name"),
        ["songs", "{id}", ..] => Row("id", "songs", "title"),
        ["files", ..] => File,
        ["admin", "tts", "templates", "{id}", ..] => Row("id", "tts_templates", "name"),
        ["admin", "tts", "python", "packages", "{name}"] => Parameter("name"),
        ["admin", "backups", "{file_name}", ..] => Parameter("file_name"),
        ["admin", "webhooks", "{webhook_id}", ..] => Row("webhook_id", "webhooks", "name"),
        ["stations", "{id}", rest @ ..] => match rest {
            ["mounts", "{mount_id}", ..] => Row("mount_id", "station_mounts", "path"),
            ["streamers", "{streamer_id}", ..] => Row("streamer_id", "station_streamers", "username"),
            ["webhooks", "{webhook_id}", ..] => Row("webhook_id", "webhooks", "name"),
            ["jingles", "sets", "{set_id}", ..] => Row("set_id", "station_jingle_sets", "name"),
            ["jingles", "items", "{jingle_id}", ..] => Row("jingle_id", "station_jingles", "name"),
            ["clocks", "{clock_id}", ..] => Row("clock_id", "station_clocks", "name"),
            ["rotations", "{rotation_id}", ..] => Row("rotation_id", "station_rotations", "name"),
            ["schedule-events", "{event_id}", ..] => Row("event_id", "station_schedule_events", "title"),
            ["songs", "{song_id}", ..] => Row("song_id", "songs", "title"),
            ["auto-fill" | "queue", "playlists" | "playlist", "{playlist_id}"] => Row("playlist_id", "playlists", "name"),
            _ => return None,
        },
        _ => return None,
    })
}

/// Names as of before the change.
#[derive(Debug, Default, sqlx::FromRow)]
struct Names {
    username: Option<String>,
    station_id: Option<Uuid>,
    station_name: Option<String>,
    object: Option<String>,
}

impl Names {
    async fn find(db: &PgPool, user_id: Uuid, route: &str, params: &RawPathParams, uri: &Uri) -> Self {
        let param = |name: &str| params.iter().find(|(key, _)| *key == name).map(|(_, value)| value);
        let station = param("station_id").or_else(|| param("id").filter(|_| route.starts_with("/api/stations/{id}")));
        let station_id = station.and_then(|station| Uuid::parse_str(station).ok());
        let mut row = None;
        let mut known = None;
        match object(route) {
            Some(Object::Row(name, table, column)) => {
                row = param(name).and_then(|id| Uuid::parse_str(id).ok()).map(|id| (id, table, column));
            }
            Some(Object::Parameter(name)) => known = param(name).map(str::to_owned),
            Some(Object::File) => {
                let query = Query::<HashMap<String, String>>::try_from_uri(uri).ok();
                known = query.and_then(|Query(mut query)| query.remove("path"));
            }
            None => {}
        }
        let (id, name) = match row {
            Some((id, table, column)) => (Some(id), format!("(SELECT {column}::text FROM {table} WHERE id = $4)")),
            None => (None, "$4::uuid::text".to_owned()),
        };
        let names = sqlx::query_as::<_, Self>(&format!(
            "SELECT (SELECT username::text FROM users WHERE id = $1) AS username, \
                    s.id AS station_id, s.name::text AS station_name, {name} AS object \
             FROM (SELECT 1) one LEFT JOIN stations s ON s.id = $2 OR s.slug = $3 LIMIT 1"
        ))
        .bind(user_id)
        .bind(station_id)
        .bind(station.filter(|_| station_id.is_none()))
        .bind(id)
        .fetch_one(db)
        .await
        .db_error("failed to look up names for the activity log")
        .unwrap_or_default();
        Self {
            object: known.or(names.object),
            ..names
        }
    }
}

/// Records sign-ins, which have no session yet. Runs around the public routes.
pub async fn record_sign_in(
    State(state): State<AppState>,
    ClientAddress(address): ClientAddress,
    request: Request<Body>,
    next: Next,
) -> Response {
    let route = matched_route(&request);
    if request.method() != Method::POST || !matches!(route.as_str(), LOGIN | SECOND_STEP | SETUP) {
        return next.run(request).await;
    }
    let (parts, body) = request.into_parts();
    let Ok(body) = to_bytes(body, MAX_SIGN_IN_BODY).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let account = entered_account(&body, &state.config.jwt_secret);
    let record = Record::new(account, address, &parts.method, route, parts.uri.path());
    let pending = Pending {
        record: Some(record),
        queue: state.services.logs.audit().queue(&state.auth_db).clone(),
    };
    let response = next.run(Request::from_parts(parts, body.into())).await;
    if !response.status().is_success() {
        pending.finish(&response, error_code(&response));
        return response;
    }
    // A right password is not a sign-in yet when a code is needed as well.
    let (parts, body) = response.into_parts();
    let Ok(body) = to_bytes(body, usize::MAX).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let answer = serde_json::from_slice::<Value>(&body).unwrap_or_default();
    let unfinished = answer["two_factor_required"] == true;
    let response = Response::from_parts(parts, body.into());
    pending.finish(&response, unfinished.then_some("TWO_FACTOR_REQUIRED"));
    response
}

/// The account a sign-in is about: its name with the password, its id within
/// the signed challenge of the second step. Nothing else is read.
fn entered_account(body: &[u8], jwt_secret: &str) -> Account {
    #[derive(Deserialize)]
    struct Entered {
        username: Option<String>,
        challenge: Option<String>,
    }
    #[derive(Deserialize)]
    struct Subject {
        sub: Uuid,
    }
    let Ok(entered) = serde_json::from_slice::<Entered>(body) else {
        return Account::Entered(String::new());
    };
    // Also of an expired one: it is still known whose it was.
    let mut validation = Validation::default();
    validation.validate_exp = false;
    let key = DecodingKey::from_secret(jwt_secret.as_bytes());
    let subject = entered
        .challenge
        .and_then(|challenge| decode::<Subject>(&challenge, &key, &validation).ok());
    match subject {
        Some(token) => Account::Known {
            id: token.claims.sub,
            username: None,
        },
        None => Account::Entered(entered.username.unwrap_or_default().trim().to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_belongs_to_what_the_route_changes() {
        for (route, expected) in [
            ("/api/users/{id}/sandbox/reset", Some(Object::Row("id", "users", "username"))),
            ("/api/stations/{id}", None),
            ("/api/stations/{id}/stream/skip", None),
            (
                "/api/stations/{id}/mounts/{mount_id}",
                Some(Object::Row("mount_id", "station_mounts", "path")),
            ),
            (
                "/api/stations/{id}/queue/playlist/{playlist_id}",
                Some(Object::Row("playlist_id", "playlists", "name")),
            ),
            ("/api/admin/backups/{file_name}/restore", Some(Object::Parameter("file_name"))),
            ("/api/admin/backups/settings", None),
        ] {
            assert_eq!(object(route), expected, "{route}");
        }
    }

    async fn rows(db: &PgPool, count: usize) -> Vec<(String, String, Option<String>, i16, Option<String>)> {
        for _ in 0..200 {
            let rows: Vec<_> = sqlx::query_as("SELECT username, path, station_name, status, error_code FROM audit_log ORDER BY id")
                .fetch_all(db)
                .await
                .unwrap();
            if rows.len() >= count {
                return rows;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("fewer than {count} entries");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn socket_commands_look_like_requests_and_broken_off_requests_are_kept(db: PgPool) {
        let (user_id, station): (Uuid, Uuid) = sqlx::query_as(
            "WITH u AS (INSERT INTO users (username, password_hash) VALUES ('ola', 'x') RETURNING id) \
             INSERT INTO stations (name, created_by) SELECT 'Radio', id FROM u RETURNING created_by, id",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        let log = AuditLog::default();
        let actor = Actor {
            user_id,
            token: None,
            address: None,
        };
        log.command(&db, &actor, "start", station, Ok(()));
        let refused = AppError::conflict("A DJ is on air".into()).with_code("LIVE_ON_AIR");
        log.command(&db, &actor, "pause", station, Err(&refused));
        drop(Pending {
            record: Some(Record::new(
                Account::Entered("ola".into()),
                None,
                &Method::POST,
                LOGIN.into(),
                LOGIN,
            )),
            queue: log.queue(&db).clone(),
        });

        let station_name = Some("Radio".to_owned());
        let path = |command: &str| format!("/api/stations/{station}/stream/{command}");
        assert_eq!(
            rows(&db, 3).await,
            [
                ("ola".into(), path("play"), station_name.clone(), 200, None),
                ("ola".into(), path("pause"), station_name, 409, Some("LIVE_ON_AIR".into())),
                ("ola".into(), LOGIN.into(), None, 499, None),
            ]
        );
    }

    #[test]
    fn the_second_step_names_the_account_only_with_a_genuine_challenge() {
        use jsonwebtoken::{encode, EncodingKey, Header};
        use serde_json::json;

        let id = Uuid::from_u128(7);
        let body = |secret: &str| {
            // Expired long ago.
            let claims = json!({ "sub": id, "exp": 1_000_000_000, "purpose": "two_factor" });
            let challenge = encode(&Header::default(), &claims, &EncodingKey::from_secret(secret.as_bytes())).unwrap();
            json!({ "challenge": challenge, "code": "123456" }).to_string()
        };
        assert!(matches!(entered_account(body("right").as_bytes(), "right"), Account::Known { id: known, .. } if known == id));
        assert!(matches!(entered_account(body("wrong").as_bytes(), "right"), Account::Entered(name) if name.is_empty()));
        assert!(matches!(entered_account(b"[not json", "right"), Account::Entered(name) if name.is_empty()));
    }

    /// The names of tables and columns are not checked by the compiler.
    #[sqlx::test(migrations = "./migrations")]
    async fn every_name_can_be_looked_up(db: PgPool) {
        for route in [
            "users/{id}",
            "roles/{id}",
            "api-keys/{id}",
            "playlists/{id}",
            "songs/{id}",
            "admin/tts/templates/{id}",
            "admin/webhooks/{webhook_id}",
            "stations/{id}/mounts/{mount_id}",
            "stations/{id}/streamers/{streamer_id}",
            "stations/{id}/webhooks/{webhook_id}/test",
            "stations/{id}/jingles/sets/{set_id}/order",
            "stations/{id}/jingles/items/{jingle_id}",
            "stations/{id}/clocks/{clock_id}",
            "stations/{id}/rotations/{rotation_id}",
            "stations/{id}/schedule-events/{event_id}",
            "stations/{id}/songs/{song_id}",
            "stations/{id}/auto-fill/playlists/{playlist_id}",
        ] {
            let Some(Object::Row(_, table, column)) = object(&format!("/api/{route}")) else {
                panic!("{route} has a name");
            };
            sqlx::query(&format!("SELECT {column}::text FROM {table} WHERE id = $1"))
                .bind(Uuid::nil())
                .execute(&db)
                .await
                .unwrap();
        }
    }
}
