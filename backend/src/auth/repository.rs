use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::auth::models::*;
use crate::errors::{AppError, DbResult};

const USER_RESPONSE: &str = "SELECT u.id, u.username, u.display_name, u.role, u.is_active, u.last_login_at, u.created_at, \
    ARRAY(SELECT role_id FROM user_roles WHERE user_id = u.id ORDER BY role_id) AS role_ids FROM users u";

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

/// Applies the changes and returns the type the account had before.
pub async fn update_user(db: &PgPool, id: Uuid, changes: &UserChanges) -> Result<Role, AppError> {
    let mut tx = db.begin().await.db_error("begin user update")?;
    lock_users(&mut tx).await?;
    let (previous, was_active): (Role, bool) = sqlx::query_as("SELECT role, is_active FROM users WHERE id = $1")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .db_error("failed to find user")?
        .ok_or_else(user_not_found)?;
    let role = changes.role.unwrap_or(previous);
    let is_active = changes.is_active.unwrap_or(was_active);
    if role != Role::Admin || !is_active {
        protect_last_admin(&mut tx, id).await?;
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
    .execute(&mut *tx)
    .await
    .db_error("failed to update user")?;
    if role != Role::User {
        replace_roles(&mut tx, id, &[]).await?;
    } else if let Some(role_ids) = &changes.role_ids {
        replace_roles(&mut tx, id, role_ids).await?;
    }
    tx.commit().await.db_error("commit user update")?;
    Ok(previous)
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
pub async fn record_login(db: &PgPool, user: &User) -> Result<Option<User>, AppError> {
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

/// Replaces the password that was checked on `user` and ends all sessions.
/// `None` when the account changed in the meantime.
pub async fn change_password(db: &PgPool, user: &User, password_hash: &str) -> Result<Option<User>, AppError> {
    sqlx::query_as(
        "UPDATE users SET password_hash = $3, token_version = token_version + 1, updated_at = NOW() \
         WHERE id = $1 AND token_version = $2 AND is_active RETURNING *",
    )
    .bind(user.id)
    .bind(user.token_version)
    .bind(password_hash)
    .fetch_optional(db)
    .await
    .db_error("failed to change password")
}

pub async fn sign_out_everywhere(db: &PgPool, id: Uuid) -> Result<(), AppError> {
    sqlx::query("UPDATE users SET token_version = token_version + 1 WHERE id = $1")
        .bind(id)
        .execute(db)
        .await
        .db_error("failed to sign out")?;
    Ok(())
}

/// Deletes the account. Its stations and playlists stay: another administrator
/// takes them over, otherwise the foreign keys would delete stations on air.
pub async fn delete_user(db: &PgPool, id: Uuid) -> Result<u64, AppError> {
    let mut tx = db.begin().await.db_error("begin user deletion")?;
    lock_users(&mut tx).await?;
    protect_last_admin(&mut tx, id).await?;
    let heir: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM users WHERE role = 'admin' AND is_active AND id <> $1 ORDER BY created_at, id LIMIT 1")
            .bind(id)
            .fetch_optional(&mut *tx)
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
            .execute(&mut *tx)
            .await
            .db_error("failed to hand over content of a deleted user")?;
    }
    let result = sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .db_error("failed to delete user")?;
    tx.commit().await.db_error("commit user deletion")?;
    Ok(result.rows_affected())
}

pub fn user_not_found() -> AppError {
    AppError::not_found("User not found".into())
}

/// Serializes changes that could remove an administrator.
async fn lock_users(conn: &mut PgConnection) -> Result<(), AppError> {
    sqlx::query("LOCK TABLE users IN EXCLUSIVE MODE")
        .execute(conn)
        .await
        .db_error("lock user roles")?;
    Ok(())
}

/// Refuses to take the rights from the only active administrator. Requires
/// [`lock_users`].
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
