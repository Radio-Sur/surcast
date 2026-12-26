use sqlx::PgPool;
use uuid::Uuid;

use super::models::{RoleDefinition, RoleResponse};
use crate::errors::{AppError, DbResult};

/// Every role, or only the one with `id`, by name.
async fn select_roles(db: &PgPool, id: Option<Uuid>) -> Result<Vec<RoleResponse>, AppError> {
    sqlx::query_as(
        "SELECT r.id, r.name, r.description, r.permissions, r.all_stations_permissions, \
           COALESCE((SELECT jsonb_agg(jsonb_build_object('station_id', rs.station_id, 'permissions', rs.permissions) ORDER BY rs.station_id) \
                     FROM role_stations rs WHERE rs.role_id = r.id), '[]') AS stations, \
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
    let statement = if create {
        "INSERT INTO roles (id, name, description, permissions, all_stations_permissions) VALUES ($1, $2, $3, $4, $5)"
    } else {
        "UPDATE roles SET name = $2, description = $3, permissions = $4, all_stations_permissions = $5, updated_at = NOW() WHERE id = $1"
    };
    let saved = sqlx::query(statement)
        .bind(id)
        .bind(&role.name)
        .bind(&role.description)
        .bind(&role.permissions)
        .bind(&role.all_stations_permissions)
        .execute(&mut *tx)
        .await;
    if let Err(sqlx::Error::Database(error)) = &saved {
        if error.is_unique_violation() {
            return Err(AppError::conflict("A role with this name already exists".into()).with_code("ROLE_NAME_TAKEN"));
        }
    }
    if saved.db_error("failed to save role")?.rows_affected() == 0 {
        return Ok(false);
    }

    sqlx::query("DELETE FROM role_stations WHERE role_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .db_error("failed to clear role stations")?;
    for (station_id, permissions) in &role.stations {
        let granted = sqlx::query("INSERT INTO role_stations (role_id, station_id, permissions) VALUES ($1, $2, $3)")
            .bind(id)
            .bind(station_id)
            .bind(permissions)
            .execute(&mut *tx)
            .await;
        if let Err(sqlx::Error::Database(error)) = &granted {
            if error.is_foreign_key_violation() {
                return Err(AppError::not_found("Station not found".into()));
            }
        }
        granted.db_error("failed to save role station")?;
    }
    tx.commit().await.db_error("commit role save")?;
    Ok(true)
}

pub async fn delete_role(db: &PgPool, id: Uuid) -> Result<bool, AppError> {
    let result = sqlx::query("DELETE FROM roles WHERE id = $1")
        .bind(id)
        .execute(db)
        .await
        .db_error("failed to delete role")?;
    Ok(result.rows_affected() > 0)
}
