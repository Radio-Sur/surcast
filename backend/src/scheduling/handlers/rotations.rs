use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use sqlx::PgPool;
use uuid::Uuid;

use super::{find_station, MAX_NAME_CHARS};
use crate::auth::permissions::Access;
use crate::errors::{AppError, DbResult};
use crate::playlists::access::check_use;
use crate::scheduling::models::*;
use crate::scheduling::repository;
use crate::scheduling::service::auto_fill::lock_station_queue;

fn rotation_invalid(message: &str) -> AppError {
    AppError::bad_request(message.into()).with_code("ROTATION_INVALID")
}

fn rotation_not_found() -> AppError {
    AppError::not_found("Rotation not found".into())
}

async fn validate(db: &PgPool, access: &Access, station_id: Uuid, request: &mut SaveRotationRequest) -> Result<(), AppError> {
    request.name = request.name.trim().to_owned();
    if request.name.chars().count() > MAX_NAME_CHARS {
        return Err(rotation_invalid("name must not exceed 255 characters"));
    }
    if !(1..=1440).contains(&request.every) {
        return Err(rotation_invalid("every must be 1-1440"));
    }
    if !(0..=59).contains(&request.minute_of_hour) {
        return Err(rotation_invalid("minute_of_hour must be 0-59"));
    }
    let days: HashSet<i16> = request.days.iter().copied().collect();
    if days.len() != request.days.len() || !days.iter().all(|day| (0..7).contains(day)) {
        return Err(rotation_invalid("days must be unique numbers 0-6"));
    }
    if request.window_start.is_some() != request.window_end.is_some() {
        return Err(rotation_invalid("window_start and window_end must be set together"));
    }
    check_use(db, access, station_id, Some(request.playlist_id)).await?;
    if repository::find_playlist_name(db, request.playlist_id).await?.is_none() {
        return Err(rotation_invalid("playlist_id does not exist"));
    }
    Ok(())
}

pub async fn list_rotations(State(db): State<PgPool>, Path(station_id): Path<String>) -> Result<Json<Vec<Rotation>>, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    Ok(Json(repository::list_rotations(&db, station_id).await?))
}

pub async fn create_rotation(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
    Json(mut request): Json<SaveRotationRequest>,
) -> Result<(StatusCode, Json<Rotation>), AppError> {
    let station_id = find_station(&db, &station_id).await?;
    validate(&db, &access, station_id, &mut request).await?;
    let rotation = repository::insert_rotation(&db, station_id, &request).await?;
    Ok((StatusCode::CREATED, Json(rotation)))
}

pub async fn update_rotation(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    Path((station_id, rotation_id)): Path<(String, Uuid)>,
    Json(mut request): Json<SaveRotationRequest>,
) -> Result<Json<Rotation>, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    validate(&db, &access, station_id, &mut request).await?;
    repository::update_rotation(&db, station_id, rotation_id, &request)
        .await?
        .map(Json)
        .ok_or_else(rotation_not_found)
}

pub async fn delete_rotation(
    State(db): State<PgPool>,
    Path((station_id, rotation_id)): Path<(String, Uuid)>,
) -> Result<StatusCode, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    if repository::delete_rotation(&db, station_id, rotation_id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(rotation_not_found())
    }
}

pub async fn reorder_rotations(
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
    Json(request): Json<RotationOrderRequest>,
) -> Result<Json<Vec<Rotation>>, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    let mut transaction = db.begin().await.db_error("failed to begin rotation reorder")?;
    // A fill updates the same rows, in another order.
    lock_station_queue(&mut transaction, station_id).await?;
    let mut present: Vec<Uuid> = repository::list_rotations(&mut *transaction, station_id)
        .await?
        .into_iter()
        .map(|rotation| rotation.id)
        .collect();
    let mut requested = request.rotation_ids.clone();
    present.sort_unstable();
    requested.sort_unstable();
    if present != requested {
        return Err(rotation_invalid("rotation_ids must list every rotation of the station once"));
    }
    repository::reorder_rotations(&mut transaction, &request.rotation_ids).await?;
    let rotations = repository::list_rotations(&mut *transaction, station_id).await?;
    transaction.commit().await.db_error("failed to commit rotation reorder")?;
    Ok(Json(rotations))
}
