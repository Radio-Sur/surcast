use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::models::{GrantsById, RoleDefinition, RoleResponse};
use crate::errors::{AppError, DbResult};

/// Every role, or only the one with `id`, by name.
async fn select_roles(db: &PgPool, id: Option<Uuid>) -> Result<Vec<RoleResponse>, AppError> {
    sqlx::query_as(
        "SELECT r.id, r.name, r.description, r.permissions, r.all_stations_permissions, r.all_playlists_permissions, \
           COALESCE((SELECT jsonb_agg(jsonb_build_object('station_id', rs.station_id, 'permissions', rs.permissions) ORDER BY rs.station_id) \
                     FROM role_stations rs WHERE rs.role_id = r.id), '[]') AS stations, \
           COALESCE((SELECT jsonb_agg(jsonb_build_object('playlist_id', rp.playlist_id, 'permissions', rp.permissions) ORDER BY rp.playlist_id) \
                     FROM role_playlists rp WHERE rp.role_id = r.id), '[]') AS playlists, \
           (SELECT COUNT(*) FROM user_roles ur WHERE ur.role_id = r.id) AS user_count \
         FROM roles r WHERE $1::uuid IS NULL OR r.id = $1 ORDER BY LOWER(r.name), r.id",
    )
    .bind(id)
    .fetch_all(db)
    .await
    .db_error("failed to load roles")
}

pub async fn list_roles(db: &PgPool) -> Result<Vec<RoleResponse>, AppError> {
    select_roles(db, None).await
}

pub async fn find_role(db: &PgPool, id: Uuid) -> Result<Option<RoleResponse>, AppError> {
    Ok(select_roles(db, Some(id)).await?.pop())
}

/// Creates the role `id` or replaces it. False when `create` is off and the
/// role does not exist.
pub async fn save_role(db: &PgPool, id: Uuid, role: &RoleDefinition, create: bool) -> Result<bool, AppError> {
    let mut tx = db.begin().await.db_error("begin role save")?;
    let saved = write_role(&mut tx, id, role, create).await?;
    tx.commit().await.db_error("commit role save")?;
    Ok(saved)
}

/// [`save_role`] as part of a transaction, which cannot go on after an error.
pub(crate) async fn write_role(conn: &mut PgConnection, id: Uuid, role: &RoleDefinition, create: bool) -> Result<bool, AppError> {
    let statement = if create {
        "INSERT INTO roles (id, name, description, permissions, all_stations_permissions, all_playlists_permissions) \
         VALUES ($1, $2, $3, $4, $5, $6)"
    } else {
        "UPDATE roles SET name = $2, description = $3, permissions = $4, all_stations_permissions = $5, \
             all_playlists_permissions = $6, updated_at = NOW() WHERE id = $1"
    };
    let saved = sqlx::query(statement)
        .bind(id)
        .bind(&role.name)
        .bind(&role.description)
        .bind(&role.permissions)
        .bind(&role.all_stations_permissions)
        .bind(&role.all_playlists_permissions)
        .execute(&mut *conn)
        .await;
    if let Err(sqlx::Error::Database(error)) = &saved {
        if error.is_unique_violation() {
            return Err(AppError::conflict("A role with this name already exists".into()).with_code("ROLE_NAME_TAKEN"));
        }
    }
    if saved.db_error("failed to save role")?.rows_affected() == 0 {
        return Ok(false);
    }

    save_grants(conn, id, ("role_stations", "station_id"), &role.stations, "Station not found").await?;
    save_grants(conn, id, ("role_playlists", "playlist_id"), &role.playlists, "Playlist not found").await?;
    Ok(true)
}

/// Replaces what the role grants on single stations or playlists.
async fn save_grants(
    conn: &mut PgConnection,
    role: Uuid,
    (table, column): (&'static str, &'static str),
    grants: &GrantsById,
    not_found: &str,
) -> Result<(), AppError> {
    sqlx::query(&format!("DELETE FROM {table} WHERE role_id = $1"))
        .bind(role)
        .execute(&mut *conn)
        .await
        .db_error("failed to clear the grants of a role")?;
    let insert = format!("INSERT INTO {table} (role_id, {column}, permissions) VALUES ($1, $2, $3)");
    for (object, permissions) in grants {
        let granted = sqlx::query(&insert)
            .bind(role)
            .bind(object)
            .bind(permissions)
            .execute(&mut *conn)
            .await;
        if let Err(sqlx::Error::Database(error)) = &granted {
            if error.is_foreign_key_violation() {
                return Err(AppError::not_found(not_found.into()));
            }
        }
        granted.db_error("failed to save a grant of a role")?;
    }
    Ok(())
}

pub async fn delete_role(db: &PgPool, id: Uuid) -> Result<bool, AppError> {
    let result = sqlx::query("DELETE FROM roles WHERE id = $1")
        .bind(id)
        .execute(db)
        .await
        .db_error("failed to delete role")?;
    Ok(result.rows_affected() > 0)
}
