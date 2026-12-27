use std::sync::Arc;

use axum::extract::State;
use axum::http::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use jsonwebtoken::{decode, DecodingKey, Validation};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::api::AppState;
use crate::auth::models::{Claims, Role, TokenPurpose, User};
use crate::auth::repository;
use crate::auth::scopes::Scope;
use crate::errors::{AppError, DbResult};

#[derive(Debug)]
pub struct TokenVerificationFailed;

/// The content of a token with a valid signature. It says nothing about the
/// account today: [`current_account`] compares it with the database.
#[derive(Debug, Clone, Copy)]
pub struct VerifiedToken {
    pub id: Uuid,
    pub token_version: i32,
    /// `None` in tokens from before sessions existed.
    pub session: Option<Uuid>,
}

/// Verify the signature and lifetime of an access token. Does NOT support API keys.
pub fn verify_token(token: &str, jwt_secret: &str) -> Result<VerifiedToken, TokenVerificationFailed> {
    decode_token(token, jwt_secret, TokenPurpose::Access)
}

pub(super) fn decode_token(token: &str, jwt_secret: &str, purpose: TokenPurpose) -> Result<VerifiedToken, TokenVerificationFailed> {
    decode_with(&Validation::default(), token, jwt_secret, purpose)
}

/// Like [`decode_token`], but the token may have expired.
pub(super) fn decode_signed(token: &str, jwt_secret: &str, purpose: TokenPurpose) -> Result<VerifiedToken, TokenVerificationFailed> {
    let mut validation = Validation::default();
    validation.validate_exp = false;
    decode_with(&validation, token, jwt_secret, purpose)
}

fn decode_with(
    validation: &Validation,
    token: &str,
    jwt_secret: &str,
    purpose: TokenPurpose,
) -> Result<VerifiedToken, TokenVerificationFailed> {
    let claims = decode::<Claims>(token, &DecodingKey::from_secret(jwt_secret.as_bytes()), validation)
        .map_err(|_| TokenVerificationFailed)?
        .claims;
    if claims.purpose != purpose {
        return Err(TokenVerificationFailed);
    }
    Ok(VerifiedToken {
        id: Uuid::parse_str(&claims.sub).map_err(|_| TokenVerificationFailed)?,
        token_version: claims.token_version,
        session: claims.session,
    })
}

/// The account and the session behind a token, as long as the account is
/// active and neither was signed out since the token was issued.
pub async fn current_account(db: &PgPool, token: VerifiedToken) -> Result<(User, Uuid), AppError> {
    let session = token.session.ok_or_else(session_expired)?;
    let found = repository::find_session(db, token.id, session)
        .await?
        .ok_or_else(|| AppError::unauthorized("User not found".into()).with_code("AUTH_UNKNOWN_USER"))?;
    let user = found.user;
    if !found.has_session || !user.is_active || user.token_version != token.token_version {
        return Err(session_expired());
    }
    if found.last_use_outdated {
        if let Err(error) = repository::note_session_use(db, session).await {
            tracing::warn!(%error, "failed to update when a session was last used");
        }
    }
    Ok((user, session))
}

/// The full check of an access token: signature, lifetime, account and session.
pub async fn authenticate(db: &PgPool, token: &str, jwt_secret: &str) -> Result<User, AppError> {
    let (user, _) = authenticate_session(db, token, jwt_secret).await?;
    Ok(user)
}

async fn authenticate_session(db: &PgPool, token: &str, jwt_secret: &str) -> Result<(User, Uuid), AppError> {
    let verified = verify_token(token, jwt_secret).map_err(|_| session_expired())?;
    current_account(db, verified).await
}

pub(super) fn session_expired() -> AppError {
    AppError::unauthorized("Invalid or expired token".into()).with_code("AUTH_EXPIRED")
}

/// The session a request belongs to. Missing when it came with an API token.
#[derive(Debug, Clone, Copy)]
pub struct CurrentSession(pub Uuid);

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub id: Uuid,
    pub role: Role,
    /// Set when the request came with an API token instead of a session.
    pub token: Option<Arc<TokenGrant>>,
}

/// An API token and what it is limited to, within what its account may do.
#[derive(Debug, Clone)]
pub struct TokenGrant {
    pub id: Uuid,
    pub name: String,
    /// `None` means everything.
    pub scopes: Option<Vec<Scope>>,
    pub station_ids: Option<Vec<Uuid>>,
}

impl TokenGrant {
    pub fn allows(&self, needed: Scope) -> bool {
        match &self.scopes {
            Some(scopes) => scopes.iter().any(|scope| scope.includes(needed)),
            None => true,
        }
    }
}

/// The account behind an API token (`sur_...`).
pub async fn authenticate_api_token(db: &PgPool, token: &str) -> Result<AuthUser, AppError> {
    type Row = (Uuid, Role, Uuid, String, Option<Vec<String>>, Option<Vec<Uuid>>, bool);
    let hash = hex::encode(Sha256::digest(token.as_bytes()));
    let row: Option<Row> = sqlx::query_as(
        "SELECT u.id, u.role, ak.id, ak.name, ak.scopes, ak.station_ids, \
                ak.last_used_at IS NULL OR ak.last_used_at < NOW() - INTERVAL '1 minute' \
         FROM api_keys ak JOIN users u ON u.id = ak.user_id \
         WHERE ak.key_hash = $1 AND ak.is_active AND u.is_active AND (ak.expires_at IS NULL OR ak.expires_at > NOW())",
    )
    .bind(&hash)
    .fetch_optional(db)
    .await
    .db_error("failed to check an API token")?;
    let Some((id, role, token_id, name, scopes, station_ids, last_use_outdated)) = row else {
        return Err(AppError::unauthorized("Invalid or inactive API key".into()).with_code("AUTH_INVALID_KEY"));
    };
    if role == Role::Demo {
        return Err(crate::demo::unavailable());
    }
    if last_use_outdated {
        if let Err(error) = sqlx::query("UPDATE api_keys SET last_used_at = NOW() WHERE id = $1")
            .bind(token_id)
            .execute(db)
            .await
        {
            tracing::warn!(%error, "failed to update when an API token was last used");
        }
    }
    Ok(AuthUser {
        id,
        role,
        token: Some(Arc::new(TokenGrant {
            id: token_id,
            name,
            // Unknown names (a scope removed in a later version) grant nothing.
            scopes: scopes.map(|names| names.iter().filter_map(|name| Scope::parse(name)).collect()),
            station_ids,
        })),
    })
}

/// Error response in the shared `{error, code, category}` envelope so the
/// frontend can categorize auth failures like any other API error.
fn auth_error(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({ "error": message, "code": code, "category": "auth" }))).into_response()
}

pub async fn auth_middleware(State(state): State<AppState>, mut req: Request<axum::body::Body>, next: Next) -> Response {
    // Came with an API token, which `api::public` checked before routing.
    if req.extensions().get::<AuthUser>().is_some() {
        return next.run(req).await;
    }
    let Some(auth_header) = req.headers().get("Authorization").and_then(|v| v.to_str().ok()) else {
        return auth_error(StatusCode::UNAUTHORIZED, "AUTH_MISSING", "Missing Authorization header");
    };

    let Some(token) = auth_header.strip_prefix("Bearer ") else {
        return auth_error(StatusCode::UNAUTHORIZED, "AUTH_MALFORMED", "Invalid Authorization header format");
    };

    let (user, session) = match authenticate_session(&state.auth_db, token, &state.config.jwt_secret).await {
        Ok(found) => found,
        Err(error) => return error.into_response(),
    };
    if user.role == Role::Demo && state.sandbox != Some(user.id) && req.uri().path() != "/api/auth/me" {
        return auth_error(StatusCode::FORBIDDEN, "DEMO_NOT_READY", "Demo sandbox is not yet configured");
    }
    req.extensions_mut().insert(CurrentSession(session));
    req.extensions_mut().insert(AuthUser {
        id: user.id,
        role: user.role,
        token: None,
    });
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{encode, EncodingKey, Header};

    fn make_token(sub: &str, secret: &str, exp: usize) -> String {
        let claims = Claims {
            sub: sub.to_string(),
            exp,
            iat: 1_000_000_000,
            purpose: TokenPurpose::Access,
            token_version: 3,
            session: Some(Uuid::from_u128(5)),
            replaces: None,
        };
        encode(&Header::default(), &claims, &EncodingKey::from_secret(secret.as_bytes())).unwrap()
    }

    #[test]
    fn test_verify_token_valid() {
        let sub = "550e8400-e29b-41d4-a716-446655440000";
        let secret = "mysecret";
        let token = make_token(sub, secret, 9_999_999_999);
        let verified = verify_token(&token, secret).unwrap();
        assert_eq!(verified.id.to_string(), sub);
        assert_eq!(verified.token_version, 3);
        assert_eq!(verified.session, Some(Uuid::from_u128(5)));
    }

    #[test]
    fn tokens_of_older_versions_can_be_read_but_have_no_session() {
        let claims = json!({
            "sub": "550e8400-e29b-41d4-a716-446655440000",
            "exp": 9_999_999_999_u64,
            "iat": 1_000_000_000,
            "purpose": "access",
        });
        let token = encode(&Header::default(), &claims, &EncodingKey::from_secret(b"mysecret")).unwrap();
        let verified = verify_token(&token, "mysecret").unwrap();
        assert_eq!((verified.token_version, verified.session), (0, None));
    }

    #[test]
    fn an_expired_token_is_only_good_for_what_takes_the_signature_alone() {
        let token = make_token("550e8400-e29b-41d4-a716-446655440000", "mysecret", 1_000_000_000);
        assert!(decode_token(&token, "mysecret", TokenPurpose::Access).is_err());
        assert!(decode_signed(&token, "mysecret", TokenPurpose::Access).is_ok());
        assert!(decode_signed(&token, "wrongsecret", TokenPurpose::Access).is_err());
        assert!(decode_signed(&token, "mysecret", TokenPurpose::Refresh).is_err());
    }

    #[test]
    fn test_verify_token_expired() {
        let secret = "mysecret";
        let token = make_token("550e8400-e29b-41d4-a716-446655440000", secret, 1_000_000_000);
        let result = verify_token(&token, secret);
        assert!(result.is_err());
    }

    #[test]
    fn test_verify_token_wrong_secret() {
        let secret = "mysecret";
        let token = make_token("550e8400-e29b-41d4-a716-446655440000", secret, 9_999_999_999);
        let result = verify_token(&token, "wrongsecret");
        assert!(result.is_err());
    }

    #[test]
    fn test_verify_token_malformed() {
        let result = verify_token("not.a.token", "mysecret");
        assert!(result.is_err());
    }

    #[test]
    fn test_verify_token_no_sub() {
        let secret = "mysecret";
        let token = make_token("not-a-uuid", secret, 9_999_999_999);
        let result = verify_token(&token, secret);
        assert!(result.is_err());
    }
}
