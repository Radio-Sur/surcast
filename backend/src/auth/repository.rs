use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use crate::auth::models::*;
use crate::auth::sessions;
use crate::db::limit_lock_waits;
use crate::errors::{AppError, DbResult};

const USER_RESPONSE: &str = "SELECT u.id, u.username, u.display_name, u.role, u.is_active, u.last_login_at, u.created_at, \
    ARRAY(SELECT role_id FROM user_roles WHERE user_id = u.id ORDER BY role_id) AS role_ids, \
    EXISTS(SELECT 1 FROM user_two_factor WHERE user_id = u.id AND confirmed_at IS NOT NULL) AS two_factor_enabled FROM users u";

pub async fn count_users(db: &PgPool) -> Result<i64, AppError> {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users")
        .fetch_one(db)
        .await
        .db_error("failed to query user count")
}

pub async fn find_user_by_username(db: &PgPool, username: &str) -> Result<Option<User>, AppError> {
    sqlx::query_as::<_, User>("SELECT * FROM users WHERE username = $1")
        .bind(username)
        .fetch_optional(db)
        .await
        .db_error("failed to find user for login")
}

pub async fn find_user_by_id(db: &PgPool, id: Uuid) -> Result<Option<User>, AppError> {
    sqlx::query_as::<_, User>("SELECT * FROM users WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
        .db_error("failed to find user")
}

/// An account together with one of its sessions.
#[derive(sqlx::FromRow)]
pub struct SignedIn {
    #[sqlx(flatten)]
    pub user: User,
    /// `false` when the session has ended or never was.
    pub has_session: bool,
    pub last_use_outdated: bool,
}

pub async fn find_session(db: &PgPool, user_id: Uuid, session: Uuid) -> Result<Option<SignedIn>, AppError> {
    sqlx::query_as(
        "SELECT u.*, s.id IS NOT NULL AS has_session, COALESCE(s.last_used_at < NOW() - INTERVAL '1 minute', false) AS last_use_outdated \
         FROM users u LEFT JOIN user_sessions s ON s.id = $2 AND s.user_id = u.id AND s.expires_at > NOW() \
         WHERE u.id = $1",
    )
    .bind(user_id)
    .bind(session)
    .fetch_optional(db)
    .await
    .db_error("failed to find user and session")
}

/// Writes at most once a minute, even when many requests come at once.
pub async fn note_session_use(db: &PgPool, session: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE user_sessions SET last_used_at = NOW() WHERE id = $1 AND last_used_at < NOW() - INTERVAL '1 minute'")
        .bind(session)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn find_user_response(db: &PgPool, id: Uuid) -> Result<Option<UserResponse>, AppError> {
    sqlx::query_as(&format!("{USER_RESPONSE} WHERE u.id = $1"))
        .bind(id)
        .fetch_optional(db)
        .await
        .db_error("failed to load user")
}

pub async fn list_users(db: &PgPool) -> Result<Vec<UserResponse>, AppError> {
    sqlx::query_as(&format!("{USER_RESPONSE} ORDER BY u.created_at DESC"))
        .fetch_all(db)
        .await
        .db_error("failed to list users")
}

pub struct NewUser<'a> {
    pub id: Uuid,
    pub username: &'a str,
    pub password_hash: &'a str,
    pub role: Role,
    pub display_name: &'a str,
    pub role_ids: &'a [Uuid],
}

pub async fn create_user(db: &PgPool, user: &NewUser<'_>) -> Result<(), AppError> {
    let mut tx = db.begin().await.db_error("begin user creation")?;
    let result = sqlx::query("INSERT INTO users (id, username, password_hash, role, display_name) VALUES ($1, $2, $3, $4, $5)")
        .bind(user.id)
        .bind(user.username)
        .bind(user.password_hash)
        .bind(user.role)
        .bind(user.display_name)
        .execute(&mut *tx)
        .await;
    if let Err(sqlx::Error::Database(error)) = &result {
        if error.is_unique_violation() {
            return Err(AppError::conflict("Username already exists".into()).with_code("USERNAME_TAKEN"));
        }
    }
    result.db_error("failed to create user")?;
    if user.role == Role::User {
        replace_roles(&mut tx, user.id, user.role_ids).await?;
    }
    tx.commit().await.db_error("commit user creation")
}

pub async fn insert_user(db: &PgPool, id: Uuid, username: &str, password_hash: &str, role: &Role) -> Result<(), AppError> {
    create_user(
        db,
        &NewUser {
            id,
            username,
            password_hash,
            role: *role,
            display_name: "",
            role_ids: &[],
        },
    )
    .await
}

/// What to change about an account; `None` keeps the value.
#[derive(Default)]
pub struct UserChanges {
    pub role: Option<Role>,
    pub display_name: Option<String>,
    pub is_active: Option<bool>,
    pub role_ids: Option<Vec<Uuid>>,
    pub password_hash: Option<String>,
}

pub async fn update_user(db: &PgPool, id: Uuid, changes: &UserChanges) -> Result<(), AppError> {
    let mut tx = db.begin().await.db_error("begin user update")?;
    update_user_in(&mut tx, id, changes).await?;
    tx.commit().await.db_error("commit user update")
}

pub(crate) async fn update_user_in(conn: &mut PgConnection, id: Uuid, changes: &UserChanges) -> Result<(), AppError> {
    lock_roles(&mut *conn).await?;
    let (old_role, was_active): (Role, bool) = sqlx::query_as("SELECT role, is_active FROM users WHERE id = $1")
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
        .db_error("failed to find user")?
        .ok_or_else(user_not_found)?;
    let role = changes.role.unwrap_or(old_role);
    let is_active = changes.is_active.unwrap_or(was_active);
    if role != Role::Admin || !is_active {
        protect_last_admin(&mut *conn, id).await?;
    }
    let sign_out = changes.password_hash.is_some() || changes.is_active == Some(false);
    sqlx::query(
        "UPDATE users SET role = $2, is_active = $3, display_name = COALESCE($4, display_name), \
         password_hash = COALESCE($5, password_hash), token_version = token_version + $6, updated_at = NOW() WHERE id = $1",
    )
    .bind(id)
    .bind(role)
    .bind(is_active)
    .bind(&changes.display_name)
    .bind(&changes.password_hash)
    .bind(i32::from(sign_out))
    .execute(&mut *conn)
    .await
    .db_error("failed to update user")?;
    if sign_out {
        sessions::end_all(&mut *conn, id).await?;
    }
    if role != Role::User {
        replace_roles(&mut *conn, id, &[]).await?;
    } else if let Some(role_ids) = &changes.role_ids {
        replace_roles(&mut *conn, id, role_ids).await?;
    }
    if role == Role::Demo {
        // Many people share a demo account, and none of them could turn it off.
        remove_two_factor(conn, id).await?;
    }
    Ok(())
}

async fn replace_roles(conn: &mut PgConnection, user_id: Uuid, role_ids: &[Uuid]) -> Result<(), AppError> {
    sqlx::query("DELETE FROM user_roles WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut *conn)
        .await
        .db_error("failed to clear user roles")?;
    let result = sqlx::query("INSERT INTO user_roles (user_id, role_id) SELECT DISTINCT $1::uuid, id FROM unnest($2::uuid[]) AS id")
        .bind(user_id)
        .bind(role_ids)
        .execute(conn)
        .await;
    if let Err(sqlx::Error::Database(error)) = &result {
        if error.is_foreign_key_violation() {
            return Err(AppError::not_found("Role not found".into()));
        }
    }
    result.db_error("failed to assign roles")?;
    Ok(())
}

/// Notes the login of an account whose password was checked. `None` when it was
/// disabled, deleted or signed out in the meantime.
pub async fn record_login(db: impl PgExecutor<'_>, user: &User) -> Result<Option<User>, AppError> {
    sqlx::query_as("UPDATE users SET last_login_at = NOW() WHERE id = $1 AND token_version = $2 AND is_active RETURNING *")
        .bind(user.id)
        .bind(user.token_version)
        .fetch_optional(db)
        .await
        .db_error("failed to record login")
}

pub async fn set_display_name(db: &PgPool, id: Uuid, display_name: &str) -> Result<(), AppError> {
    sqlx::query("UPDATE users SET display_name = $2, updated_at = NOW() WHERE id = $1")
        .bind(id)
        .bind(display_name)
        .execute(db)
        .await
        .db_error("failed to update display name")?;
    Ok(())
}

/// Replaces the password that was checked on `user`, after which no token
/// issued before works. `None` when the account changed in the meantime.
pub async fn change_password(conn: &mut PgConnection, user: &User, password_hash: &str) -> Result<Option<User>, AppError> {
    sqlx::query_as(
        "UPDATE users SET password_hash = $3, token_version = token_version + 1, updated_at = NOW() \
         WHERE id = $1 AND token_version = $2 AND is_active RETURNING *",
    )
    .bind(user.id)
    .bind(user.token_version)
    .bind(password_hash)
    .fetch_optional(conn)
    .await
    .db_error("failed to change password")
}

/// Stores the same password in another way, unless it was changed since
/// `user` was loaded. Nobody is signed out.
pub async fn replace_password_hash(db: &PgPool, user: &User, password_hash: &str) -> Result<(), AppError> {
    sqlx::query("UPDATE users SET password_hash = $3 WHERE id = $1 AND password_hash = $2")
        .bind(user.id)
        .bind(&user.password_hash)
        .bind(password_hash)
        .execute(db)
        .await
        .db_error("failed to replace a password hash")?;
    Ok(())
}

/// `false` when there is no such account.
pub async fn sign_out_everywhere(conn: &mut PgConnection, id: Uuid) -> Result<bool, AppError> {
    let result = sqlx::query("UPDATE users SET token_version = token_version + 1 WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await
        .db_error("failed to sign out")?;
    sessions::end_all(conn, id).await?;
    Ok(result.rows_affected() > 0)
}

/// The stored state of the codes from an authenticator app.
#[derive(sqlx::FromRow)]
pub struct TwoFactor {
    pub secret: String,
    /// Not asked for at the login before the first code was entered.
    pub confirmed: bool,
    pub last_used_step: i64,
}

pub async fn has_two_factor(db: &PgPool, user_id: Uuid) -> Result<bool, AppError> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM user_two_factor WHERE user_id = $1 AND confirmed_at IS NOT NULL)")
        .bind(user_id)
        .fetch_one(db)
        .await
        .db_error("failed to check for two-factor sign-in")
}

pub async fn two_factor_status(db: &PgPool, user_id: Uuid) -> Result<TwoFactorStatus, AppError> {
    sqlx::query_as(
        "SELECT EXISTS(SELECT 1 FROM user_two_factor WHERE user_id = $1 AND confirmed_at IS NOT NULL) AS enabled, \
         (SELECT COUNT(*) FROM user_recovery_codes WHERE user_id = $1) AS recovery_codes_left",
    )
    .bind(user_id)
    .fetch_one(db)
    .await
    .db_error("failed to load two-factor sign-in")
}

/// Stores a secret that still has to be confirmed, in place of an earlier
/// unconfirmed one. `false` when two-factor sign-in is already on.
pub async fn start_two_factor(db: &PgPool, user_id: Uuid, secret: &str) -> Result<bool, AppError> {
    let result = sqlx::query(
        "INSERT INTO user_two_factor (user_id, secret) VALUES ($1, $2) \
         ON CONFLICT (user_id) DO UPDATE SET secret = EXCLUDED.secret, created_at = NOW() WHERE user_two_factor.confirmed_at IS NULL",
    )
    .bind(user_id)
    .bind(secret)
    .execute(db)
    .await
    .db_error("failed to store a two-factor secret")?;
    Ok(result.rows_affected() > 0)
}

/// Locks the state until the end of the transaction: codes entered at the same
/// time are checked one after the other, so that none works twice.
pub async fn lock_two_factor(conn: &mut PgConnection, user_id: Uuid) -> Result<Option<TwoFactor>, AppError> {
    sqlx::query_as(
        "SELECT secret, confirmed_at IS NOT NULL AS confirmed, last_used_step FROM user_two_factor WHERE user_id = $1 FOR UPDATE",
    )
    .bind(user_id)
    .fetch_optional(conn)
    .await
    .db_error("failed to lock two-factor sign-in")
}

/// Notes the step of an accepted code. The first one turns two-factor sign-in on.
pub async fn use_two_factor_step(conn: &mut PgConnection, user_id: Uuid, step: i64) -> Result<(), AppError> {
    sqlx::query("UPDATE user_two_factor SET last_used_step = $2, confirmed_at = COALESCE(confirmed_at, NOW()) WHERE user_id = $1")
        .bind(user_id)
        .bind(step)
        .execute(conn)
        .await
        .db_error("failed to note a used code")?;
    Ok(())
}

/// Uses up a recovery code; `false` when there is none like it.
pub async fn use_recovery_code(conn: &mut PgConnection, user_id: Uuid, code_hash: &str) -> Result<bool, AppError> {
    let result = sqlx::query("DELETE FROM user_recovery_codes WHERE user_id = $1 AND code_hash = $2")
        .bind(user_id)
        .bind(code_hash)
        .execute(conn)
        .await
        .db_error("failed to use a recovery code")?;
    Ok(result.rows_affected() > 0)
}

pub async fn replace_recovery_codes(conn: &mut PgConnection, user_id: Uuid, code_hashes: &[String]) -> Result<(), AppError> {
    sqlx::query("DELETE FROM user_recovery_codes WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut *conn)
        .await
        .db_error("failed to clear recovery codes")?;
    sqlx::query("INSERT INTO user_recovery_codes (user_id, code_hash) SELECT $1, unnest($2::text[])")
        .bind(user_id)
        .bind(code_hashes)
        .execute(conn)
        .await
        .db_error("failed to store recovery codes")?;
    Ok(())
}

pub async fn remove_two_factor(conn: &mut PgConnection, user_id: Uuid) -> Result<(), AppError> {
    for statement in [
        "DELETE FROM user_two_factor WHERE user_id = $1",
        "DELETE FROM user_recovery_codes WHERE user_id = $1",
    ] {
        sqlx::query(statement)
            .bind(user_id)
            .execute(&mut *conn)
            .await
            .db_error("failed to remove two-factor sign-in")?;
    }
    Ok(())
}

/// Makes the tokens issued before `user` was loaded worthless, whatever
/// session they belong to. `None` when the account changed in the meantime.
pub async fn invalidate_tokens(conn: &mut PgConnection, user: &User) -> Result<Option<User>, AppError> {
    sqlx::query_as(
        "UPDATE users SET token_version = token_version + 1 \
         WHERE id = $1 AND token_version = $2 AND is_active AND role <> 'demo' RETURNING *",
    )
    .bind(user.id)
    .bind(user.token_version)
    .fetch_optional(conn)
    .await
    .db_error("failed to invalidate tokens")
}

/// Turns two-factor sign-in off for someone else and signs the account out
/// everywhere. `false` when there is no such account.
pub async fn reset_two_factor(db: &PgPool, user_id: Uuid) -> Result<bool, AppError> {
    let mut tx = db.begin().await.db_error("begin two-factor reset")?;
    let found = sign_out_everywhere(&mut tx, user_id).await?;
    remove_two_factor(&mut tx, user_id).await?;
    tx.commit().await.db_error("commit two-factor reset")?;
    Ok(found)
}

/// Deletes the account. Its stations and playlists stay: another administrator
/// takes them over, otherwise the foreign keys would delete stations on air.
pub async fn delete_user(db: &PgPool, id: Uuid) -> Result<u64, AppError> {
    let mut tx = db.begin().await.db_error("begin user deletion")?;
    let deleted = delete_user_in(&mut tx, id).await?;
    tx.commit().await.db_error("commit user deletion")?;
    Ok(deleted)
}

pub(crate) async fn delete_user_in(conn: &mut PgConnection, id: Uuid) -> Result<u64, AppError> {
    lock_roles(&mut *conn).await?;
    protect_last_admin(&mut *conn, id).await?;
    // Nothing new can belong to the account from here on.
    sqlx::query("SELECT id FROM users WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *conn)
        .await
        .db_error("lock user to delete")?;
    let heir: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM users WHERE role = 'admin' AND is_active AND id <> $1 ORDER BY created_at, id LIMIT 1")
            .bind(id)
            .fetch_optional(&mut *conn)
            .await
            .db_error("find administrator to take over")?;
    for statement in [
        "UPDATE stations SET created_by = $2 WHERE created_by = $1",
        "UPDATE playlists SET created_by = $2 WHERE created_by = $1",
        "UPDATE songs SET uploaded_by = $2 WHERE uploaded_by = $1",
    ] {
        sqlx::query(statement)
            .bind(id)
            .bind(heir)
            .execute(&mut *conn)
            .await
            .db_error("failed to hand over content of a deleted user")?;
    }
    let result = sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(id)
        .execute(conn)
        .await
        .db_error("failed to delete user")?;
    Ok(result.rows_affected())
}

pub fn user_not_found() -> AppError {
    AppError::not_found("User not found".into())
}

/// Serializes changes that could remove an administrator. Not with a lock on
/// `users`: sign-ins write there as well, and would wait behind it for
/// whatever has rows of the table. The rows that follow, also those of
/// stations, are waited for only briefly.
async fn lock_roles(conn: &mut PgConnection) -> Result<(), AppError> {
    limit_lock_waits(&mut *conn).await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('user_roles', 0))")
        .execute(conn)
        .await
        .db_error("lock user roles")?;
    Ok(())
}

/// Refuses to take the rights from the only active administrator. Requires
/// [`lock_roles`].
async fn protect_last_admin(conn: &mut PgConnection, id: Uuid) -> Result<(), AppError> {
    let last: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM users WHERE id = $1 AND role = 'admin' AND is_active) \
         AND NOT EXISTS(SELECT 1 FROM users WHERE id <> $1 AND role = 'admin' AND is_active)",
    )
    .bind(id)
    .fetch_one(conn)
    .await
    .db_error("check last administrator")?;
    if last {
        return Err(AppError::conflict("The last administrator cannot be removed or demoted".into()).with_code("LAST_ADMIN"));
    }
    Ok(())
}
