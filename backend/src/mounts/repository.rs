use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use super::models::{default_required, Mount, MountSettings, UpdateMountRequest};
use crate::errors::{AppError, DbResult};

pub async fn find_by_station(db: &PgPool, station_id: Uuid) -> Result<Vec<Mount>, AppError> {
    sqlx::query_as("SELECT * FROM station_mounts WHERE station_id = $1 ORDER BY position, created_at")
        .bind(station_id)
        .fetch_all(db)
        .await
        .db_error("failed to list mounts")
}

pub async fn find_enabled(db: &PgPool) -> Result<Vec<Mount>, AppError> {
    sqlx::query_as("SELECT * FROM station_mounts WHERE enabled ORDER BY station_id, position, created_at")
        .fetch_all(db)
        .await
        .db_error("failed to list enabled mounts")
}

/// Whether an enabled mount of any station has this path.
pub(crate) async fn is_on_offer(db: &PgPool, path: &str) -> Result<bool, AppError> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM station_mounts WHERE path = $1 AND enabled)")
        .bind(path)
        .fetch_one(db)
        .await
        .db_error("failed to look up an enabled mount")
}

pub async fn path_owner(db: impl PgExecutor<'_>, path: &str) -> Result<Option<Uuid>, AppError> {
    sqlx::query_scalar("SELECT id FROM station_mounts WHERE path = $1")
        .bind(path)
        .fetch_optional(db)
        .await
        .db_error("failed to look up a mount path")
}

/// The default mount of a station that is being created.
pub(crate) async fn insert_first(conn: &mut PgConnection, station_id: Uuid, path: &str) -> Result<(), AppError> {
    sqlx::query("INSERT INTO station_mounts (station_id, path, is_default) VALUES ($1, $2, true)")
        .bind(station_id)
        .bind(path)
        .execute(conn)
        .await
        .map_err(|error| write_error(error, path))?;
    Ok(())
}

pub async fn insert(db: &PgPool, station_id: Uuid, settings: &MountSettings) -> Result<Mount, AppError> {
    let mut tx = db.begin().await.db_error("failed to begin mount creation")?;
    lock_station(&mut tx, station_id).await?;
    let mount = insert_in(&mut tx, station_id, settings).await?;
    tx.commit().await.db_error("failed to create the mount")?;
    Ok(mount)
}

/// For a transaction of the caller, in which no one else changes the mounts
/// of this station.
pub(crate) async fn insert_in(conn: &mut PgConnection, station_id: Uuid, settings: &MountSettings) -> Result<Mount, AppError> {
    if settings.is_default {
        clear_default(&mut *conn, station_id).await?;
    }
    sqlx::query_as(
        "INSERT INTO station_mounts
             (station_id, path, name, format, bitrate_kbps, sample_rate, channels, enabled, is_default, is_public, position)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10,
             (SELECT COALESCE(MAX(position) + 1, 0) FROM station_mounts WHERE station_id = $1))
         RETURNING *",
    )
    .bind(station_id)
    .bind(&settings.path)
    .bind(&settings.name)
    .bind(settings.format)
    .bind(settings.bitrate_kbps)
    .bind(settings.sample_rate)
    .bind(settings.channels)
    .bind(settings.enabled)
    .bind(settings.is_default)
    .bind(settings.is_public)
    .fetch_one(conn)
    .await
    .map_err(|error| write_error(error, &settings.path))
}

pub async fn update(db: &PgPool, station_id: Uuid, mount_id: Uuid, request: UpdateMountRequest) -> Result<Mount, AppError> {
    let mut tx = db.begin().await.db_error("failed to begin mount update")?;
    lock_station(&mut tx, station_id).await?;
    let current = find(&mut tx, station_id, mount_id).await?;
    let settings = request.into_settings(&current)?;
    if settings.is_default && !current.is_default {
        clear_default(&mut tx, station_id).await?;
    }
    let mount = sqlx::query_as(
        "UPDATE station_mounts SET path = $2, name = $3, format = $4, bitrate_kbps = $5, sample_rate = $6, channels = $7,
             enabled = $8, is_default = $9, is_public = $10, updated_at = NOW()
         WHERE id = $1 RETURNING *",
    )
    .bind(mount_id)
    .bind(&settings.path)
    .bind(&settings.name)
    .bind(settings.format)
    .bind(settings.bitrate_kbps)
    .bind(settings.sample_rate)
    .bind(settings.channels)
    .bind(settings.enabled)
    .bind(settings.is_default)
    .bind(settings.is_public)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| write_error(error, &settings.path))?;
    tx.commit().await.db_error("failed to update the mount")?;
    Ok(mount)
}

pub async fn delete(db: &PgPool, station_id: Uuid, mount_id: Uuid) -> Result<(), AppError> {
    let mut tx = db.begin().await.db_error("failed to begin mount deletion")?;
    lock_station(&mut tx, station_id).await?;
    if find(&mut tx, station_id, mount_id).await?.is_default {
        return Err(default_required());
    }
    sqlx::query("DELETE FROM station_mounts WHERE id = $1")
        .bind(mount_id)
        .execute(&mut *tx)
        .await
        .db_error("failed to delete the mount")?;
    tx.commit().await.db_error("failed to delete the mount")
}

/// Mounts of one station change one at a time, so it keeps exactly one
/// default. Also reports a missing station.
async fn lock_station(conn: &mut PgConnection, station_id: Uuid) -> Result<(), AppError> {
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM stations WHERE id = $1 FOR NO KEY UPDATE")
        .bind(station_id)
        .fetch_optional(conn)
        .await
        .db_error("failed to lock the station")?
        .map(|_| ())
        .ok_or_else(|| AppError::not_found("Station not found".into()))
}

async fn find(conn: &mut PgConnection, station_id: Uuid, mount_id: Uuid) -> Result<Mount, AppError> {
    sqlx::query_as("SELECT * FROM station_mounts WHERE id = $1 AND station_id = $2")
        .bind(mount_id)
        .bind(station_id)
        .fetch_optional(conn)
        .await
        .db_error("failed to find the mount")?
        .ok_or_else(|| AppError::not_found("Mount not found".into()))
}

async fn clear_default(conn: &mut PgConnection, station_id: Uuid) -> Result<(), AppError> {
    sqlx::query("UPDATE station_mounts SET is_default = false, updated_at = NOW() WHERE station_id = $1 AND is_default")
        .bind(station_id)
        .execute(conn)
        .await
        .db_error("failed to change the default mount")?;
    Ok(())
}

/// The constraint decides who gets a path, also when two requests race.
fn write_error(error: sqlx::Error, path: &str) -> AppError {
    let taken = error
        .as_database_error()
        .is_some_and(|error| error.constraint() == Some("station_mounts_path_key"));
    if taken {
        return AppError::conflict(format!("Mount {path} is already in use")).with_code("MOUNT_IN_USE");
    }
    tracing::error!(%error, path, "failed to save a mount");
    AppError::internal("Database operation failed".into()).with_code("DB_ERROR")
}
