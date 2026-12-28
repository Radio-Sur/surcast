use std::sync::Arc;

use axum::extract::Extension;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::NaiveTime;
use sqlx::PgPool;
use uuid::Uuid;

use super::{checked_program, find_station};
use crate::auth::middleware::AuthUser;
use crate::auth::permissions::Access;
use crate::errors::AppError;
use crate::scheduling::models::*;
use crate::scheduling::repository;
use crate::scheduling::service::WeeklyHours;

async fn check_schedule_overlap(db: &PgPool, station_id: Uuid, schedule: &ScheduleInput, exclude_id: Option<Uuid>) -> Result<(), AppError> {
    let hours = WeeklyHours::from(schedule);
    let names: Vec<String> = repository::find_schedules_for_station(db, station_id)
        .await?
        .iter()
        .filter(|other| Some(other.id) != exclude_id)
        .filter(|other| hours.overlaps(WeeklyHours::from(*other)))
        .map(|other| match other.program.playlist_id {
            Some(playlist_id) => playlist_id.to_string(),
            None => other.program.source_type.to_string(),
        })
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    Err(AppError::conflict(format!("Time range overlaps with existing schedule(s): {}", names.join(", "))).with_code("SCHEDULE_OVERLAP"))
}

fn validate_schedule_input(day_of_week: i16, start_time: NaiveTime, end_time: NaiveTime) -> Result<(), AppError> {
    if !(0..=6).contains(&day_of_week) {
        return Err(AppError::bad_request("day_of_week must be 0-6".into()).with_code("INVALID_DAY_OF_WEEK"));
    }

    if end_time == start_time {
        return Err(AppError::bad_request("end_time must differ from start_time".into()).with_code("INVALID_TIME_RANGE"));
    }

    Ok(())
}

fn schedule_response(row: StationSchedule) -> ScheduleResponse {
    ScheduleResponse {
        id: row.id,
        station_id: row.station_id,
        day_of_week: row.day_of_week,
        start_time: row.start_time.format("%H:%M").to_string(),
        end_time: row.end_time.format("%H:%M").to_string(),
        program: row.program,
        limits: row.limits,
        playlist_name: row.playlist_name,
        clock_name: row.clock_name,
    }
}

pub async fn list_schedules(
    Extension(_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
) -> Result<Json<Vec<ScheduleResponse>>, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    let rows = repository::find_schedules_for_station(&db, station_id).await?;

    Ok(Json(rows.into_iter().map(schedule_response).collect()))
}

pub async fn create_schedule(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
    Json(req): Json<CreateScheduleRequest>,
) -> Result<(StatusCode, Json<ScheduleResponse>), AppError> {
    let station_id = find_station(&db, &station_id).await?;
    let start_time = NaiveTime::parse_from_str(&req.start_time, "%H:%M")
        .map_err(|_| AppError::bad_request("Invalid start_time format, use HH:MM".into()))?;

    let end_time = NaiveTime::parse_from_str(&req.end_time, "%H:%M")
        .map_err(|_| AppError::bad_request("Invalid end_time format, use HH:MM".into()))?;

    validate_schedule_input(req.day_of_week, start_time, end_time)?;
    let program = checked_program(&db, &access, station_id, req.program.apply(SlotProgram::default())).await?;

    let schedule = ScheduleInput {
        day_of_week: req.day_of_week,
        start_time,
        end_time,
        program,
        limits: req.limits.apply(DateLimits::default()),
    };
    check_schedule_overlap(&db, station_id, &schedule, None).await?;
    let row = repository::insert_schedule(&db, station_id, &schedule).await?;

    Ok((StatusCode::CREATED, Json(schedule_response(row))))
}

/// Permissions are checked for the station in the path, so the schedule must be its own.
async fn find_station_schedule(db: &PgPool, station_id: Uuid, schedule_id: Uuid) -> Result<StationSchedule, AppError> {
    repository::find_schedule_by_id(db, schedule_id)
        .await?
        .filter(|schedule| schedule.station_id == station_id)
        .ok_or_else(|| AppError::not_found("Schedule not found".into()))
}

pub async fn update_schedule(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    Path((station_id, schedule_id)): Path<(String, Uuid)>,
    Json(req): Json<UpdateScheduleRequest>,
) -> Result<Json<ScheduleResponse>, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    let existing = find_station_schedule(&db, station_id, schedule_id).await?;

    let day_of_week = req.day_of_week.unwrap_or(existing.day_of_week);
    let start_time = match req.start_time {
        Some(ref t) => {
            NaiveTime::parse_from_str(t, "%H:%M").map_err(|_| AppError::bad_request("Invalid start_time format, use HH:MM".into()))?
        }
        None => existing.start_time,
    };
    let end_time = match req.end_time {
        Some(ref t) => {
            NaiveTime::parse_from_str(t, "%H:%M").map_err(|_| AppError::bad_request("Invalid end_time format, use HH:MM".into()))?
        }
        None => existing.end_time,
    };
    validate_schedule_input(day_of_week, start_time, end_time)?;
    let program = checked_program(&db, &access, station_id, req.program.apply(existing.program.clone())).await?;

    let schedule = ScheduleInput {
        day_of_week,
        start_time,
        end_time,
        program,
        limits: req.limits.apply(existing.limits.clone()),
    };
    // A schedule that already overlaps can still get another program or skip a date.
    if WeeklyHours::from(&schedule) != WeeklyHours::from(&existing) {
        check_schedule_overlap(&db, station_id, &schedule, Some(schedule_id)).await?;
    }
    let row = repository::update_schedule(&db, schedule_id, &schedule).await?;

    Ok(Json(schedule_response(row)))
}

pub async fn delete_schedule(
    Extension(_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path((station_id, schedule_id)): Path<(String, Uuid)>,
) -> Result<StatusCode, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    find_station_schedule(&db, station_id, schedule_id).await?;
    repository::delete_schedule(&db, schedule_id).await?;

    Ok(StatusCode::NO_CONTENT)
}
