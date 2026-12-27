//! Signed-in browsers and programs. Every access and refresh token names its
//! session and stops working when that ends.

use std::convert::Infallible;
use std::net::IpAddr;

use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, StatusCode};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, TimeDelta, Utc};
use jsonwebtoken::{encode, EncodingKey, Header};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::api::AppState;
use crate::auth::middleware::{decode_signed, session_expired, AuthUser, CurrentSession, VerifiedToken};
use crate::auth::models::{Claims, TokenPurpose, User};
use crate::auth::throttle::ClientAddress;
use crate::config::Config;
use crate::errors::{AppError, DbResult};
use crate::logs::audit::Actor;

/// How long a replaced refresh token still works: several tabs refresh at the
/// same time, and answers get lost.
const GRACE: TimeDelta = TimeDelta::seconds(60);

/// Longer user agents are cut off.
const MAX_USER_AGENT: usize = 500;

/// `/api/account/sessions`: where the account is signed in.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/account/sessions", get(list))
        .route("/api/account/sessions/{session_id}", delete(end_own))
}

/// Not behind authentication, because an expired access token is good enough.
pub fn sign_out_routes() -> Router<AppState> {
    Router::new().route("/api/auth/sign-out", post(sign_out))
}

/// Who holds a session, as far as the request tells.
#[derive(Debug, Default)]
pub struct Client {
    pub address: Option<IpAddr>,
    pub user_agent: Option<String>,
}

impl<S: Send + Sync> FromRequestParts<S> for Client {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let ClientAddress(address) = ClientAddress::from_request_parts(parts, state).await?;
        let user_agent = parts.headers.get(header::USER_AGENT).and_then(|value| value.to_str().ok());
        Ok(Self {
            address,
            user_agent: user_agent.map(|agent| agent.chars().take(MAX_USER_AGENT).collect()),
        })
    }
}

/// What a client gets when it signs in or refreshes.
pub(crate) struct Tokens {
    pub access: String,
    pub refresh: String,
}

pub(super) fn sign(config: &Config, claims: &Claims) -> Result<String, AppError> {
    encode(&Header::default(), claims, &EncodingKey::from_secret(config.jwt_secret.as_bytes())).db_error("failed to sign token")
}

fn access_token(config: &Config, user: &User, session: Uuid) -> Result<String, AppError> {
    let now = Utc::now().timestamp();
    let claims = Claims {
        sub: user.id.to_string(),
        exp: (now + config.jwt_access_expiry) as usize,
        iat: now as usize,
        purpose: TokenPurpose::Access,
        token_version: user.token_version,
        session: Some(session),
        replaces: None,
    };
    sign(config, &claims)
}

/// The refresh token of a session from one refresh to the next. The same
/// values give the same token, so it can be handed out again without being
/// stored anywhere.
fn refresh_token(
    config: &Config,
    user: &User,
    session: Uuid,
    issued_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    replaces: Option<String>,
) -> Result<String, AppError> {
    let claims = Claims {
        sub: user.id.to_string(),
        exp: expires_at.timestamp() as usize,
        iat: issued_at.timestamp() as usize,
        purpose: TokenPurpose::Refresh,
        token_version: user.token_version,
        session: Some(session),
        replaces,
    };
    sign(config, &claims)
}

fn hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// Starts a session. Belongs into the transaction that wrote to the account:
/// whoever ends all of its sessions meanwhile then waits and sees this one.
pub(crate) async fn start(conn: &mut PgConnection, config: &Config, user: &User, client: &Client) -> Result<Tokens, AppError> {
    let id = Uuid::new_v4();
    let now = Utc::now();
    let expires_at = now + TimeDelta::seconds(config.jwt_refresh_expiry);
    let refresh = refresh_token(config, user, id, now, expires_at, None)?;
    sqlx::query("INSERT INTO user_sessions (id, user_id, expires_at, user_agent, address, refresh_hash) VALUES ($1, $2, $3, $4, $5, $6)")
        .bind(id)
        .bind(user.id)
        .bind(expires_at)
        .bind(&client.user_agent)
        .bind(client.address.map(|address| address.to_string()))
        .bind(hash(&refresh))
        .execute(conn)
        .await
        .db_error("failed to start a session")?;
    Ok(Tokens {
        access: access_token(config, user, id)?,
        refresh,
    })
}

/// What is known about the refresh tokens of a session.
#[derive(Debug, sqlx::FromRow)]
struct Stored {
    refresh_hash: String,
    previous_refresh_hash: Option<String>,
    refreshed_at: Option<DateTime<Utc>>,
    expires_at: DateTime<Utc>,
    /// The clock of the database, which also wrote the other times.
    now: DateTime<Utc>,
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// The current token: a new one takes its place.
    Replace,
    /// Replaced at this time, a moment ago: hand out the same token again.
    Repeat(DateTime<Utc>),
    /// Someone kept a token that was replaced long ago.
    Copied,
}

impl Stored {
    fn judge(&self, presented: &str) -> Verdict {
        let current = presented == self.refresh_hash;
        let previous = self.previous_refresh_hash.as_deref() == Some(presented);
        match self.refreshed_at.filter(|at| self.now - *at < GRACE) {
            // Also for the current one: replacing it this soon would cut short
            // the minute of the one before.
            Some(refreshed_at) if current || previous => Verdict::Repeat(refreshed_at),
            _ if current => Verdict::Replace,
            _ => Verdict::Copied,
        }
    }
}

/// Requests of the same session wait for each other from here on.
async fn lock(conn: &mut PgConnection, session: Uuid) -> Result<Stored, AppError> {
    sqlx::query_as(
        "SELECT refresh_hash, previous_refresh_hash, refreshed_at, expires_at, NOW() AS now FROM user_sessions WHERE id = $1 FOR UPDATE",
    )
    .bind(session)
    .fetch_optional(conn)
    .await
    .db_error("failed to lock a session")?
    .ok_or_else(session_expired)
}

/// Puts a new refresh token in the place of the current one and extends the session.
async fn replace(
    conn: &mut PgConnection,
    config: &Config,
    user: &User,
    session: Uuid,
    stored: Stored,
    client: &Client,
) -> Result<String, AppError> {
    let expires_at = stored.now + TimeDelta::seconds(config.jwt_refresh_expiry);
    let token = refresh_token(config, user, session, stored.now, expires_at, Some(stored.refresh_hash))?;
    sqlx::query(
        "UPDATE user_sessions SET previous_refresh_hash = refresh_hash, refresh_hash = $2, refreshed_at = $3, last_used_at = $3, \
         expires_at = $4, user_agent = $5, address = $6 WHERE id = $1",
    )
    .bind(session)
    .bind(hash(&token))
    .bind(stored.now)
    .bind(expires_at)
    .bind(&client.user_agent)
    .bind(client.address.map(|address| address.to_string()))
    .execute(conn)
    .await
    .db_error("failed to refresh a session")?;
    Ok(token)
}

/// New tokens for a refresh token whose signature, account and session were
/// checked.
pub(super) async fn refresh(
    db: &PgPool,
    config: &Config,
    user: &User,
    session: Uuid,
    presented: &str,
    client: &Client,
) -> Result<Tokens, AppError> {
    let mut tx = db.begin().await.db_error("begin refresh")?;
    let stored = lock(&mut tx, session).await?;
    let refresh = match stored.judge(&hash(presented)) {
        Verdict::Replace => replace(&mut tx, config, user, session, stored, client).await?,
        Verdict::Repeat(refreshed_at) => {
            refresh_token(config, user, session, refreshed_at, stored.expires_at, stored.previous_refresh_hash)?
        }
        Verdict::Copied => {
            end(&mut tx, user.id, session).await?;
            tx.commit().await.db_error("commit the end of a session")?;
            tracing::warn!(user_id = %user.id, "a refresh token was used again after it had been replaced, so its session was ended");
            return Err(refresh_invalid());
        }
    };
    tx.commit().await.db_error("commit refresh")?;
    Ok(Tokens {
        access: access_token(config, user, session)?,
        refresh,
    })
}

pub(super) fn refresh_invalid() -> AppError {
    AppError::unauthorized("Invalid refresh token".into()).with_code("AUTH_REFRESH_INVALID")
}

/// Ends every session of the account but this one, which goes on with new
/// tokens. `user` is the account after the change that made the old tokens
/// invalid, in the same transaction.
pub(super) async fn keep_only(
    conn: &mut PgConnection,
    config: &Config,
    user: &User,
    session: Uuid,
    client: &Client,
) -> Result<Tokens, AppError> {
    sqlx::query("DELETE FROM user_sessions WHERE user_id = $1 AND id <> $2")
        .bind(user.id)
        .bind(session)
        .execute(&mut *conn)
        .await
        .db_error("failed to end the other sessions")?;
    let stored = lock(conn, session).await?;
    Ok(Tokens {
        refresh: replace(conn, config, user, session, stored, client).await?,
        access: access_token(config, user, session)?,
    })
}

pub(super) async fn end_all(conn: &mut PgConnection, user_id: Uuid) -> Result<(), AppError> {
    sqlx::query("DELETE FROM user_sessions WHERE user_id = $1")
        .bind(user_id)
        .execute(conn)
        .await
        .db_error("failed to end sessions")?;
    Ok(())
}

/// Ends a session of the account; `false` when it has none like it.
async fn end(conn: &mut PgConnection, user_id: Uuid, session: Uuid) -> Result<bool, AppError> {
    let result = sqlx::query("DELETE FROM user_sessions WHERE id = $1 AND user_id = $2")
        .bind(session)
        .bind(user_id)
        .execute(conn)
        .await
        .db_error("failed to end a session")?;
    Ok(result.rows_affected() > 0)
}

/// Ends the session of an access token, unless the token was made invalid by a
/// new password or the like: a copy of it must not end the session that went on.
async fn end_with_token(conn: &mut PgConnection, token: VerifiedToken, session: Uuid) -> Result<bool, AppError> {
    // The lock waits for a change of the account that is under way.
    let result = sqlx::query(
        "WITH account AS MATERIALIZED (SELECT id FROM users WHERE id = $2 AND token_version = $3 FOR SHARE) \
         DELETE FROM user_sessions s USING account a WHERE s.id = $1 AND s.user_id = a.id",
    )
    .bind(session)
    .bind(token.id)
    .bind(token.token_version)
    .execute(conn)
    .await
    .db_error("failed to sign out")?;
    Ok(result.rows_affected() > 0)
}

/// Expired sessions are refused in any case; this only tidies up.
pub(crate) async fn delete_expired(db: &PgPool) -> Result<u64, AppError> {
    let result = sqlx::query("DELETE FROM user_sessions WHERE expires_at <= NOW()")
        .execute(db)
        .await
        .db_error("failed to delete expired sessions")?;
    Ok(result.rows_affected())
}

#[derive(Debug, Serialize, sqlx::FromRow)]
struct SessionResponse {
    id: Uuid,
    created_at: DateTime<Utc>,
    last_used_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    user_agent: Option<String>,
    address: Option<String>,
    /// The one that asks.
    current: bool,
}

async fn list(
    Extension(auth_user): Extension<AuthUser>,
    Extension(CurrentSession(current)): Extension<CurrentSession>,
    State(db): State<PgPool>,
) -> Result<Json<Vec<SessionResponse>>, AppError> {
    let sessions = sqlx::query_as(
        "SELECT id, created_at, last_used_at, expires_at, user_agent, address, id = $2 AS current \
         FROM user_sessions WHERE user_id = $1 AND expires_at > NOW() ORDER BY created_at DESC, id",
    )
    .bind(auth_user.id)
    .bind(current)
    .fetch_all(&db)
    .await
    .db_error("failed to list sessions")?;
    Ok(Json(sessions))
}

async fn end_own(
    Extension(auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path(session): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let mut conn = db.acquire().await.db_error("connect to end a session")?;
    if !end(&mut conn, auth_user.id, session).await? {
        return Err(AppError::not_found("Session not found".into()));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn sign_out(
    State(state): State<AppState>,
    ClientAddress(address): ClientAddress,
    headers: HeaderMap,
) -> Result<StatusCode, AppError> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(|| AppError::unauthorized("Missing Authorization header".into()).with_code("AUTH_MISSING"))?;
    let token = decode_signed(token, &state.config.jwt_secret, TokenPurpose::Access).map_err(|_| session_expired())?;
    let session = token.session.ok_or_else(session_expired)?;
    let work = async move {
        let mut conn = state.auth_db.acquire().await.db_error("connect to sign out")?;
        // Only the first time, or an old token could fill the activity log.
        if end_with_token(&mut conn, token, session).await? {
            let actor = Actor {
                user_id: token.id,
                token: None,
                address,
            };
            state.services.logs.audit().signed_out(&state.auth_db, &actor);
        }
        Ok::<_, AppError>(StatusCode::NO_CONTENT)
    };
    // Detached: many close the page right after, which must not interrupt it.
    tokio::spawn(work)
        .await
        .map_err(|error| AppError::internal(format!("sign-out failed: {error}")))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::models::Role;

    fn stored(refreshed_seconds_ago: Option<i64>) -> Stored {
        let now = Utc::now();
        Stored {
            refresh_hash: "current".into(),
            previous_refresh_hash: refreshed_seconds_ago.map(|_| "previous".into()),
            refreshed_at: refreshed_seconds_ago.map(|seconds| now - TimeDelta::seconds(seconds)),
            expires_at: now + TimeDelta::days(7),
            now,
        }
    }

    #[test]
    fn the_first_refresh_replaces_the_token_of_the_sign_in() {
        assert_eq!(stored(None).judge("current"), Verdict::Replace);
        assert_eq!(stored(None).judge("another"), Verdict::Copied);
    }

    #[test]
    fn a_replaced_token_works_for_a_minute() {
        // Another request may have started later but got the lock earlier.
        for seconds in [-1, 0, 59] {
            let stored = stored(Some(seconds));
            let repeat = Verdict::Repeat(stored.refreshed_at.unwrap());
            assert_eq!(stored.judge("previous"), repeat, "{seconds}");
            assert_eq!(stored.judge("current"), repeat, "{seconds}");
            assert_eq!(stored.judge("older"), Verdict::Copied, "{seconds}");
        }
        assert_eq!(stored(Some(60)).judge("previous"), Verdict::Copied);
        assert_eq!(stored(Some(60)).judge("current"), Verdict::Replace);
    }

    #[test]
    fn a_refresh_token_can_be_made_again_but_differs_from_the_one_before() {
        let config = Config::for_tests("/nowhere");
        let user = User {
            id: Uuid::from_u128(1),
            username: "ana".into(),
            password_hash: String::new(),
            role: Role::User,
            is_active: true,
            token_version: 0,
        };
        let (session, now) = (Uuid::from_u128(2), Utc::now());
        // The database keeps microseconds.
        let read_back = DateTime::from_timestamp_micros(now.timestamp_micros()).unwrap();
        let make = |at: DateTime<Utc>, replaces: Option<&str>| {
            refresh_token(&config, &user, session, at, at + TimeDelta::days(7), replaces.map(str::to_owned)).unwrap()
        };
        let first = make(now, None);
        let second = make(now, Some(&hash(&first)));
        assert_ne!(first, second, "within the same second");
        assert_eq!(second, make(read_back, Some(&hash(&first))));
    }
}
