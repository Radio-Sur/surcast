use std::sync::Arc;

use axum::extract::Extension;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{NaiveDate, NaiveTime};
use sqlx::PgPool;
use uuid::Uuid;

use super::{checked_program, find_station};
use crate::auth::middleware::AuthUser;
use crate::auth::permissions::Access;
use crate::errors::AppError;
use crate::scheduling::models::*;
use crate::scheduling::repository;
use crate::scheduling::service::Series;

fn validate_times(start_time: NaiveTime, end_time: NaiveTime) -> Result<(), AppError> {
    if end_time == start_time {
        return Err(AppError::bad_request("end_time must differ from start_time".into()).with_code("INVALID_TIME_RANGE"));
    }
    Ok(())
}

async fn check_event_overlap(db: &PgPool, station_id: Uuid, event: &EventInput, exclude_id: Option<Uuid>) -> Result<(), AppError> {
    let series = Series::from(event);
    let conflicts: Vec<String> = repository::find_events_for_station(db, station_id)
        .await?
        .iter()
        .filter(|other| Some(other.id) != exclude_id)
        .filter_map(|other| {
            let date = series.first_overlap(&Series::from(other))?;
            Some(format!(
                "{} ({}–{} on {date})",
                other.title.as_deref().unwrap_or("playlist"),
                other.start_time.format("%H:%M"),
                other.end_time.format("%H:%M"),
            ))
        })
        .collect();
    if conflicts.is_empty() {
        return Ok(());
    }
    Err(AppError::conflict(format!("Time range overlaps with existing event(s): {}", conflicts.join(", "))).with_code("SCHEDULE_OVERLAP"))
}

/// As stored in `recurrence_days`.
fn join_days(days: &[i32]) -> String {
    days.iter().map(i32::to_string).collect::<Vec<_>>().join(",")
}

fn event_response(row: StationScheduleEvent) -> ScheduleEventResponse {
    let recurrence = row.recurrence;
    ScheduleEventResponse {
        id: row.id,
        station_id: row.station_id,
        title: row.title,
        start_date: row.start_date.format("%Y-%m-%d").to_string(),
        start_time: row.start_time.format("%H:%M").to_string(),
        end_time: row.end_time.format("%H:%M").to_string(),
        program: row.program,
        limits: row.limits,
        playlist_name: row.playlist_name,
        clock_name: row.clock_name,
        recurrence_type: recurrence.recurrence_type,
        recurrence_interval: recurrence.recurrence_interval,
        recurrence_days: recurrence
            .recurrence_days
            .map(|days| days.split(',').filter_map(|day| day.trim().parse().ok()).collect()),
        recurrence_end_date: recurrence.recurrence_end_date.map(|d| d.format("%Y-%m-%d").to_string()),
        recurrence_count: recurrence.recurrence_count,
        created_at: row.created_at,
    }
}

pub async fn list_schedule_events(
    Extension(_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
) -> Result<Json<Vec<ScheduleEventResponse>>, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    let rows = repository::find_events_for_station(&db, station_id).await?;

    Ok(Json(rows.into_iter().map(event_response).collect()))
}

pub async fn create_schedule_event(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    Path(station_id): Path<String>,
    Json(req): Json<CreateScheduleEventRequest>,
) -> Result<(StatusCode, Json<ScheduleEventResponse>), AppError> {
    let station_id = find_station(&db, &station_id).await?;
    let start_date = NaiveDate::parse_from_str(&req.start_date, "%Y-%m-%d")
        .map_err(|_| AppError::bad_request("Invalid start_date format, use YYYY-MM-DD".into()))?;

    let start_time = NaiveTime::parse_from_str(&req.start_time, "%H:%M")
        .map_err(|_| AppError::bad_request("Invalid start_time format, use HH:MM".into()))?;

    let end_time = NaiveTime::parse_from_str(&req.end_time, "%H:%M")
        .map_err(|_| AppError::bad_request("Invalid end_time format, use HH:MM".into()))?;

    validate_times(start_time, end_time)?;
    let program = checked_program(&db, &access, station_id, req.program.apply(SlotProgram::default())).await?;

    let recurrence_days = req.recurrence_days.as_deref().map(join_days);

    let recurrence_end_date = match req.recurrence_end_date {
        Some(ref d) => Some(
            NaiveDate::parse_from_str(d, "%Y-%m-%d")
                .map_err(|_| AppError::bad_request("Invalid recurrence_end_date format, use YYYY-MM-DD".into()))?,
        ),
        None => None,
    };

    let event = EventInput {
        title: req.title,
        start_date,
        start_time,
        end_time,
        program,
        recurrence: Recurrence {
            recurrence_type: req.recurrence_type.unwrap_or(RecurrenceType::None),
            recurrence_interval: req.recurrence_interval,
            recurrence_days,
            recurrence_end_date,
            recurrence_count: req.recurrence_count,
        },
        limits: req.limits.apply(DateLimits::default()),
    };
    check_event_overlap(&db, station_id, &event, None).await?;
    let row = repository::insert_event(&db, station_id, &event).await?;

    Ok((StatusCode::CREATED, Json(event_response(row))))
}

/// Permissions are checked for the station in the path, so the event must be its own.
async fn find_station_event(db: &PgPool, station_id: Uuid, event_id: Uuid) -> Result<StationScheduleEvent, AppError> {
    repository::find_event_by_id(db, event_id)
        .await?
        .filter(|event| event.station_id == station_id)
        .ok_or_else(|| AppError::not_found("Schedule event not found".into()))
}

pub async fn update_schedule_event(
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    Path((station_id, event_id)): Path<(String, Uuid)>,
    Json(req): Json<UpdateScheduleEventRequest>,
) -> Result<Json<ScheduleEventResponse>, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    let existing = find_station_event(&db, station_id, event_id).await?;

    let start_date = match req.start_date {
        Some(ref d) => NaiveDate::parse_from_str(d, "%Y-%m-%d").map_err(|_| AppError::bad_request("Invalid start_date format".into()))?,
        None => existing.start_date,
    };

    let start_time = match req.start_time {
        Some(ref t) => NaiveTime::parse_from_str(t, "%H:%M").map_err(|_| AppError::bad_request("Invalid start_time".into()))?,
        None => existing.start_time,
    };

    let end_time = match req.end_time {
        Some(ref t) => NaiveTime::parse_from_str(t, "%H:%M").map_err(|_| AppError::bad_request("Invalid end_time".into()))?,
        None => existing.end_time,
    };

    validate_times(start_time, end_time)?;
    let program = checked_program(&db, &access, station_id, req.program.apply(existing.program.clone())).await?;

    let recurrence_days = match req.recurrence_days {
        Some(days) => days.as_deref().map(join_days),
        None => existing.recurrence.recurrence_days.clone(),
    };

    let recurrence_end_date = match req.recurrence_end_date {
        Some(Some(ref d)) => {
            Some(NaiveDate::parse_from_str(d, "%Y-%m-%d").map_err(|_| AppError::bad_request("Invalid recurrence_end_date".into()))?)
        }
        Some(None) => None,
        None => existing.recurrence.recurrence_end_date,
    };

    let event = EventInput {
        title: req.title.unwrap_or_else(|| existing.title.clone()),
        start_date,
        start_time,
        end_time,
        program,
        recurrence: Recurrence {
            recurrence_type: req.recurrence_type.unwrap_or_else(|| existing.recurrence.recurrence_type.clone()),
            recurrence_interval: req.recurrence_interval.unwrap_or(existing.recurrence.recurrence_interval),
            recurrence_days,
            recurrence_end_date,
            recurrence_count: req.recurrence_count.unwrap_or(existing.recurrence.recurrence_count),
        },
        limits: req.limits.apply(existing.limits.clone()),
    };
    // An event that already overlaps can still be renamed or skip a date.
    if !Series::from(&event).is_part_of(&Series::from(&existing)) {
        check_event_overlap(&db, station_id, &event, Some(event_id)).await?;
    }
    let row = repository::update_event(&db, event_id, &event).await?;

    Ok(Json(event_response(row)))
}

pub async fn delete_schedule_event(
    Extension(_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path((station_id, event_id)): Path<(String, Uuid)>,
) -> Result<StatusCode, AppError> {
    let station_id = find_station(&db, &station_id).await?;
    find_station_event(&db, station_id, event_id).await?;
    repository::delete_event(&db, event_id).await?;

    Ok(StatusCode::NO_CONTENT)
}
