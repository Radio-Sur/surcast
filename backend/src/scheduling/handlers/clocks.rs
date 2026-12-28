use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::{find_station, MAX_NAME_CHARS};
use crate::auth::permissions::Access;
use crate::errors::{AppError, DbResult};
use crate::playlists::access::check_use;
use crate::scheduling::models::*;
use crate::scheduling::repository;

const MAX_ITEMS: usize = 100;

pub(super) fn clock_invalid(message: &str) -> AppError {
    AppError::bad_request(message.into()).with_code("CLOCK_INVALID")
}

fn name_taken() -> AppError {
    AppError::conflict("Another clock has this name".into()).with_code("CLOCK_NAME_TAKEN")
}

fn clock_not_found() -> AppError {
    AppError::not_found("Clock not found".into())
}

async fn check_playlists(db: &PgPool, access: &Access, station_id: Uuid, request: &SaveClockRequest) -> Result<(), AppError> {
    for item in request.items.iter().take(MAX_ITEMS) {
        check_use(db, access, station_id, item.playlist_id).await?;
    }
    Ok(())
}

async fn validate(conn: &mut PgConnection, station_id: Uuid, request: &mut SaveClockRequest) -> Result<(), AppError> {
    request.name = request.name.trim().to_owned();
    if request.name.is_empty() || request.name.chars().count() > MAX_NAME_CHARS {
        return Err(clock_invalid("name must have 1-255 characters"));
    }
    if request.items.len() > MAX_ITEMS {
        return Err(clock_invalid("a clock has at most 100 items"));
    }
    // Jingles do not count as songs, so such a clock would never fill the queue.
    if request.items.iter().all(|item| item.source_type == ClockSource::JingleSet) {
        return Err(clock_invalid("a clock needs an item with songs"));
    }
    for item in &request.items {
        if !(1..=50).contains(&item.count) {
            return Err(clock_invalid("count must be 1-50"));
        }
        if (item.source_type == ClockSource::Playlist) != item.playlist_id.is_some() {
            return Err(clock_invalid("playlist_id belongs to the source playlist"));
        }
        if (item.source_type == ClockSource::JingleSet) != item.jingle_set_id.is_some() {
            return Err(clock_invalid("jingle_set_id belongs to the source jingle_set"));
        }
    }
    let playlists: Vec<Uuid> = request.items.iter().filter_map(|item| item.playlist_id).collect();
    let jingle_sets: Vec<Uuid> = request.items.iter().filter_map(|item| item.jingle_set_id).collect();
    if !repository::clock_references_exist(conn, station_id, &playlists, &jingle_sets).await? {
        return Err(clock_invalid("a playlist or a jingle set of the clock does not exist"));
    }
    Ok(())
}

pub async fn list_clocks(State(db): State<PgPool>, Path(station_id): Path<String>) -> Result<Json<Vec<Clock>>, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    Ok(Json(repository::list_clocks(&db, station_id).await?))
}

pub async fn create_clock(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
    Json(mut request): Json<SaveClockRequest>,
) -> Result<(StatusCode, Json<Clock>), AppError> {
    let station_id = find_station(&db, &station_id).await?;
    check_playlists(&db, &access, station_id, &request).await?;
    let mut transaction = db.begin().await.db_error("failed to begin clock create")?;
    validate(&mut transaction, station_id, &mut request).await?;
    let clock = repository::insert_clock(&mut transaction, station_id, &request.name)
        .await?
        .ok_or_else(name_taken)?;
    let items = repository::replace_clock_items(&mut transaction, clock.id, &request.items).await?;
    transaction.commit().await.db_error("failed to commit clock create")?;
    Ok((StatusCode::CREATED, Json(Clock { clock, items })))
}

pub async fn update_clock(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    Path((station_id, clock_id)): Path<(String, Uuid)>,
    Json(mut request): Json<SaveClockRequest>,
) -> Result<Json<Clock>, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    check_playlists(&db, &access, station_id, &request).await?;
    let mut transaction = db.begin().await.db_error("failed to begin clock update")?;
    if !repository::lock_clock(&mut transaction, station_id, clock_id).await? {
        return Err(clock_not_found());
    }
    validate(&mut transaction, station_id, &mut request).await?;
    let clock = repository::rename_clock(&mut transaction, clock_id, &request.name)
        .await?
        .ok_or_else(name_taken)?;
    let items = repository::replace_clock_items(&mut transaction, clock_id, &request.items).await?;
    transaction.commit().await.db_error("failed to commit clock update")?;
    Ok(Json(Clock { clock, items }))
}

pub async fn delete_clock(State(db): State<PgPool>, Path((station_id, clock_id)): Path<(String, Uuid)>) -> Result<StatusCode, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    let mut transaction = db.begin().await.db_error("failed to begin clock delete")?;
    if !repository::lock_clock(&mut transaction, station_id, clock_id).await? {
        return Err(clock_not_found());
    }
    if repository::clock_in_use(&mut transaction, clock_id).await? {
        return Err(AppError::conflict("The clock is used by AutoDJ or the schedule".into()).with_code("CLOCK_IN_USE"));
    }
    repository::delete_clock(&mut transaction, clock_id).await?;
    transaction.commit().await.db_error("failed to commit clock delete")?;
    Ok(StatusCode::NO_CONTENT)
}
