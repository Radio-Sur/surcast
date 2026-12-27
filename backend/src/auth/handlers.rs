use std::net::IpAddr;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use bcrypt::{hash, verify, DEFAULT_COST};
use chrono::Utc;
use sqlx::PgPool;
use uuid::Uuid;

use crate::api::AppState;
use crate::auth::middleware::{current_account, decode_token, AuthUser, CurrentSession};
use crate::auth::models::*;
use crate::auth::permissions::Access;
use crate::auth::repository::{self, user_not_found, NewUser, UserChanges};
use crate::auth::sessions::{self, Client, Tokens};
use crate::auth::throttle::{LoginThrottle, ThrottleKey};
use crate::config::Config;
use crate::errors::{AppError, DbResult};

/// Checked when the username is unknown, so that the answer takes as long as
/// for a wrong password. The hash of a random, discarded password.
const UNKNOWN_USER_HASH: &str = "$2y$12$fPPzIGnRTlNxYumI.WiSkeq4b8h5Q.uxXb1GxGeMyxfB6//YV/CvS";

/// How long the second step of a login may take.
const CHALLENGE_SECONDS: usize = 5 * 60;

pub async fn setup_status(State(db): State<PgPool>) -> Result<Json<SetupStatus>, AppError> {
    let count = repository::count_users(&db).await?;
    Ok(Json(SetupStatus { setup_complete: count > 0 }))
}

/// Creates the first account and signs it in.
pub async fn setup_init(
    State(db): State<PgPool>,
    State(config): State<Config>,
    client: Client,
    Json(req): Json<SetupRequest>,
) -> Result<(StatusCode, Json<AuthResponse>), AppError> {
    validate_credentials(&req.username, &req.password)?;
    if repository::count_users(&db).await? > 0 {
        return Err(AppError::bad_request("Setup already completed".into()).with_code("SETUP_ALREADY_COMPLETE"));
    }
    let password_hash = hash_password(req.password).await?;
    let user_id = Uuid::new_v4();
    let mut tx = db.begin().await.db_error("begin initial setup")?;
    sqlx::query("LOCK TABLE users IN EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await
        .db_error("lock initial setup")?;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&mut *tx)
        .await
        .db_error("check initial setup")?;
    if count > 0 {
        return Err(AppError::bad_request("Setup already completed".into()).with_code("SETUP_ALREADY_COMPLETE"));
    }
    let user: User =
        sqlx::query_as("INSERT INTO users(id,username,password_hash,role,last_login_at) VALUES($1,$2,$3,'admin',NOW()) RETURNING *")
            .bind(user_id)
            .bind(req.username.trim())
            .bind(password_hash)
            .fetch_one(&mut *tx)
            .await
            .db_error("create initial admin")?;
    let tokens = sessions::start(&mut tx, &config, &user, &client).await?;
    tx.commit().await.db_error("commit initial setup")?;
    Ok((StatusCode::CREATED, Json(signed_in(&db, &user, tokens).await?)))
}

fn invalid_credentials() -> AppError {
    AppError::unauthorized("Invalid username or password".into()).with_code("AUTH_INVALID_CREDENTIALS")
}

pub async fn login(
    State(db): State<PgPool>,
    State(config): State<Config>,
    Extension(throttle): Extension<Arc<LoginThrottle>>,
    client: Client,
    Json(req): Json<LoginRequest>,
) -> Result<Json<LoginResponse>, AppError> {
    let attempt = ThrottleKey::new(&req.username, client.address);
    throttle.attempt(attempt)?;

    let user = repository::find_user_by_username(&db, &req.username).await?;
    let password_hash = user
        .as_ref()
        .map_or_else(|| UNKNOWN_USER_HASH.to_owned(), |user| user.password_hash.clone());
    let valid = verify_password(req.password, password_hash).await?;
    let user = user.filter(|_| valid).ok_or_else(invalid_credentials)?;
    let needs_code = repository::has_two_factor(&db, user.id).await?;
    if needs_code {
        // Forgetting the failures here would give someone who knows the
        // password as many codes to try as they like.
        throttle.take_back(attempt);
    } else {
        throttle.succeeded(attempt);
    }

    if !user.is_active {
        return Err(AppError::forbidden("This account is disabled".into()).with_code("ACCOUNT_DISABLED"));
    }
    require_demo_ready(&db, &user).await?;
    if needs_code {
        return Ok(Json(LoginResponse::Challenge {
            two_factor_required: true,
            challenge: challenge(&user, &config)?,
        }));
    }
    let mut tx = db.begin().await.db_error("begin login")?;
    let user = repository::record_login(&mut *tx, &user).await?.ok_or_else(invalid_credentials)?;
    let tokens = sessions::start(&mut tx, &config, &user, &client).await?;
    tx.commit().await.db_error("commit login")?;
    Ok(Json(LoginResponse::SignedIn(Box::new(signed_in(&db, &user, tokens).await?))))
}

pub async fn refresh(
    State(db): State<PgPool>,
    State(config): State<Config>,
    client: Client,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<AuthResponse>, AppError> {
    let refresh_token = body
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::bad_request("refresh_token required".into()).with_code("AUTH_REFRESH_REQUIRED"))?;

    let token = decode_token(refresh_token, &config.jwt_secret, TokenPurpose::Refresh).map_err(|_| sessions::refresh_invalid())?;
    let (user, session) = current_account(&db, token).await?;
    require_demo_ready(&db, &user).await?;
    let tokens = sessions::refresh(&db, &config, &user, session, refresh_token, &client).await?;
    Ok(Json(signed_in(&db, &user, tokens).await?))
}

pub async fn me(Extension(auth_user): Extension<AuthUser>, State(db): State<PgPool>) -> Result<Json<CurrentUserResponse>, AppError> {
    Ok(Json(current_user(&db, &auth_user).await?))
}

pub async fn update_account(
    Extension(auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Json(req): Json<UpdateAccountRequest>,
) -> Result<Json<CurrentUserResponse>, AppError> {
    if let Some(display_name) = &req.display_name {
        repository::set_display_name(&db, auth_user.id, valid_display_name(display_name)?).await?;
    }
    Ok(Json(current_user(&db, &auth_user).await?))
}

pub async fn change_password(
    Extension(auth_user): Extension<AuthUser>,
    Extension(CurrentSession(session)): Extension<CurrentSession>,
    State(db): State<PgPool>,
    State(config): State<Config>,
    Extension(throttle): Extension<Arc<LoginThrottle>>,
    client: Client,
    Json(req): Json<ChangePasswordRequest>,
) -> Result<Json<AuthResponse>, AppError> {
    validate_password(&req.new_password)?;
    let user = repository::find_user_by_id(&db, auth_user.id).await?.ok_or_else(user_not_found)?;

    confirm_password(&throttle, &user, req.current_password, client.address).await?;

    let password_hash = hash_password(req.new_password).await?;
    let mut tx = db.begin().await.db_error("begin password change")?;
    let user = repository::change_password(&mut tx, &user, &password_hash)
        .await?
        .ok_or_else(changed_meanwhile)?;
    let tokens = sessions::keep_only(&mut tx, &config, &user, session, &client).await?;
    tx.commit().await.db_error("commit password change")?;
    Ok(Json(signed_in(&db, &user, tokens).await?))
}

/// Asks for the password again before something that a stolen session must not do.
pub(super) async fn confirm_password(
    throttle: &LoginThrottle,
    user: &User,
    password: String,
    address: Option<IpAddr>,
) -> Result<(), AppError> {
    // Otherwise a stolen session could guess the password without a limit.
    let attempt = ThrottleKey::new(&user.username, address);
    throttle.attempt(attempt)?;
    if !verify_password(password, user.password_hash.clone()).await? {
        return Err(AppError::bad_request("The current password is wrong".into()).with_code("PASSWORD_WRONG"));
    }
    throttle.succeeded(attempt);
    Ok(())
}

pub(super) fn changed_meanwhile() -> AppError {
    AppError::conflict("The account was changed in the meantime".into())
}

pub async fn sign_out_everywhere(Extension(auth_user): Extension<AuthUser>, State(db): State<PgPool>) -> Result<StatusCode, AppError> {
    let mut tx = db.begin().await.db_error("begin sign-out")?;
    repository::sign_out_everywhere(&mut tx, auth_user.id).await?;
    tx.commit().await.db_error("commit sign-out")?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn list_users(State(db): State<PgPool>) -> Result<Json<Vec<UserResponse>>, AppError> {
    Ok(Json(repository::list_users(&db).await?))
}

pub async fn create_user(
    State(db): State<PgPool>,
    Json(req): Json<CreateUserRequest>,
) -> Result<(StatusCode, Json<UserResponse>), AppError> {
    let username = req.username.trim();
    validate_credentials(username, &req.password)?;
    let role = parse_role(&req.role)?;
    let display_name = valid_display_name(&req.display_name)?;
    let password_hash = hash_password(req.password).await?;
    let id = Uuid::new_v4();
    repository::create_user(
        &db,
        &NewUser {
            id,
            username,
            password_hash: &password_hash,
            role,
            display_name,
            role_ids: &req.role_ids,
        },
    )
    .await?;
    Ok((StatusCode::CREATED, user_response(&db, id).await?))
}

pub async fn update_user(
    State(state): State<AppState>,
    State(db): State<PgPool>,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateUserRequest>,
) -> Result<Json<UserResponse>, AppError> {
    let role = req.role.as_deref().map(parse_role).transpose()?;
    let display_name = req.display_name.as_deref().map(valid_display_name).transpose()?.map(str::to_owned);
    let password_hash = match req.password {
        Some(password) => {
            validate_password(&password)?;
            Some(hash_password(password).await?)
        }
        None => None,
    };
    let changes = UserChanges {
        role,
        display_name,
        is_active: req.is_active,
        role_ids: req.role_ids,
        password_hash,
    };
    let previous = repository::update_user(&db, id, &changes).await?;
    if previous == Role::Demo && role.is_some_and(|role| role != Role::Demo) {
        crate::demo::retire(&state, id).await?;
    }
    user_response(&db, id).await
}

pub async fn delete_user(State(db): State<PgPool>, State(state): State<AppState>, Path(id): Path<Uuid>) -> Result<StatusCode, AppError> {
    crate::demo::retire(&state, id).await?;
    if repository::delete_user(&db, id).await? == 0 {
        return Err(user_not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn user_response(db: &PgPool, id: Uuid) -> Result<Json<UserResponse>, AppError> {
    repository::find_user_response(db, id).await?.map(Json).ok_or_else(user_not_found)
}

async fn current_user(db: &PgPool, user: &AuthUser) -> Result<CurrentUserResponse, AppError> {
    let access = Access::load(db, user).await?;
    Ok(CurrentUserResponse {
        user: repository::find_user_response(db, user.id).await?.ok_or_else(user_not_found)?,
        permissions: access.summary(),
    })
}

async fn require_demo_ready(db: &PgPool, user: &User) -> Result<(), AppError> {
    if user.role == Role::Demo && !crate::demo::ready(db, user.id).await? {
        return Err(AppError::forbidden("Demo sandbox is not yet configured".into()).with_code("DEMO_NOT_READY"));
    }
    Ok(())
}

/// The tokens of a session together with the account they belong to.
pub(super) async fn signed_in(db: &PgPool, user: &User, tokens: Tokens) -> Result<AuthResponse, AppError> {
    let auth_user = AuthUser {
        id: user.id,
        role: user.role,
        token: None,
    };
    Ok(AuthResponse {
        access_token: tokens.access,
        refresh_token: tokens.refresh,
        user: current_user(db, &auth_user).await?,
    })
}

/// Proves to the second step that the password was right.
fn challenge(user: &User, config: &Config) -> Result<String, AppError> {
    let now = Utc::now().timestamp() as usize;
    let claims = Claims {
        sub: user.id.to_string(),
        exp: now + CHALLENGE_SECONDS,
        iat: now,
        purpose: TokenPurpose::TwoFactor,
        token_version: user.token_version,
        session: None,
        replaces: None,
    };
    sessions::sign(config, &claims)
}

fn parse_role(role: &str) -> Result<Role, AppError> {
    role.parse()
        .map_err(|_| AppError::bad_request("Role must be admin, user or demo".into()).with_code("ROLE_INVALID"))
}

fn valid_display_name(display_name: &str) -> Result<&str, AppError> {
    let display_name = display_name.trim();
    if display_name.chars().count() > 255 {
        return Err(AppError::bad_request("Display name must not exceed 255 characters".into()).with_code("DISPLAY_NAME_INVALID"));
    }
    Ok(display_name)
}

fn validate_credentials(username: &str, password: &str) -> Result<(), AppError> {
    if username.trim().is_empty() || username.trim().len() > 255 {
        return Err(AppError::bad_request("Username must contain 1–255 bytes".into()).with_code("USERNAME_INVALID"));
    }
    validate_password(password)
}

fn validate_password(password: &str) -> Result<(), AppError> {
    if !(8..=72).contains(&password.len()) {
        return Err(AppError::bad_request("Password must contain 8–72 bytes".into()).with_code("PASSWORD_INVALID"));
    }
    Ok(())
}

async fn hash_password(password: String) -> Result<String, AppError> {
    tokio::task::spawn_blocking(move || hash(password, DEFAULT_COST))
        .await
        .map_err(|_| AppError::internal("Password hashing task failed".into()))?
        .db_error("failed to hash password")
}

async fn verify_password(password: String, password_hash: String) -> Result<bool, AppError> {
    tokio::task::spawn_blocking(move || verify(password, &password_hash))
        .await
        .map_err(|_| AppError::internal("Password verification task failed".into()))?
        .db_error("failed to verify password")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Another cost would tell unknown usernames apart by the response time.
    #[test]
    fn the_hash_for_unknown_users_costs_as_much_as_a_real_one() {
        let parts: bcrypt::HashParts = UNKNOWN_USER_HASH.parse().unwrap();
        assert_eq!(parts.get_cost(), DEFAULT_COST);
        assert!(!verify("password123", UNKNOWN_USER_HASH).unwrap());
    }
}
