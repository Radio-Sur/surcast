use axum::extract::Extension;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{Local, NaiveDate, NaiveTime};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

use super::auto_fill::times_overlap;
use super::checked_program;
use crate::auth::middleware::AuthUser;
use crate::errors::AppError;
use crate::scheduling::models::*;
use crate::scheduling::repository;
use crate::scheduling::service::matches_recurrence;

struct EventOverlapParams {
    db: PgPool,
    station_id: Uuid,
    start_date: NaiveDate,
    start_time: NaiveTime,
    end_time: NaiveTime,
    recurrence: Recurrence,
    exclude_id: Option<Uuid>,
}

fn validate_times(start_time: NaiveTime, end_time: NaiveTime) -> Result<(), AppError> {
    if end_time == start_time {
        return Err(AppError::bad_request("end_time must differ from start_time".into()).with_code("INVALID_TIME_RANGE"));
    }
    Ok(())
}

async fn check_event_overlap(params: &EventOverlapParams) -> Result<(), AppError> {
    let all = repository::find_events_for_station(&params.db, params.station_id).await?;

    if all.is_empty() {
        return Ok(());
    }

    let exclude = params.exclude_id.unwrap_or_default();
    let mut conflicts = Vec::new();

    for event in &all {
        if event.id == exclude {
            continue;
        }

        for day_offset in 0..365 {
            let date = params.start_date + chrono::Duration::days(day_offset);

            if !matches_recurrence(date, params.start_date, &params.recurrence)
                || !matches_recurrence(date, event.start_date, &event.recurrence)
            {
                continue;
            }

            if times_overlap(params.start_time, params.end_time, event.start_time, event.end_time) {
                let label = event.title.as_deref().unwrap_or("playlist");
                let detail = format!(
                    "{} ({}–{} on {})",
                    label,
                    event.start_time.format("%H:%M"),
                    event.end_time.format("%H:%M"),
                    date
                );
                conflicts.push(detail);
                break;
            }
        }
    }

    if !conflicts.is_empty() {
        return Err(
            AppError::conflict(format!("Time range overlaps with existing event(s): {}", conflicts.join(", ")))
                .with_code("SCHEDULE_OVERLAP"),
        );
    }

    Ok(())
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
    Path(station_id): Path<Uuid>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Vec<ScheduleEventResponse>>, AppError> {
    let _from = params
        .get("from")
        .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
        .unwrap_or_else(|| Local::now().date_naive());
    let _to = params
        .get("to")
        .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
        .unwrap_or_else(|| _from + chrono::Duration::days(7));

    let rows = repository::find_events_for_station(&db, station_id).await?;

    Ok(Json(rows.into_iter().map(event_response).collect()))
}

pub async fn create_schedule_event(
    Extension(_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path(station_id): Path<Uuid>,
    Json(req): Json<CreateScheduleEventRequest>,
) -> Result<(StatusCode, Json<ScheduleEventResponse>), AppError> {
    let start_date = NaiveDate::parse_from_str(&req.start_date, "%Y-%m-%d")
        .map_err(|_| AppError::bad_request("Invalid start_date format, use YYYY-MM-DD".into()))?;

    let start_time = NaiveTime::parse_from_str(&req.start_time, "%H:%M")
        .map_err(|_| AppError::bad_request("Invalid start_time format, use HH:MM".into()))?;

    let end_time = NaiveTime::parse_from_str(&req.end_time, "%H:%M")
        .map_err(|_| AppError::bad_request("Invalid end_time format, use HH:MM".into()))?;

    validate_times(start_time, end_time)?;
    let program = checked_program(&db, station_id, req.program.apply(SlotProgram::default())).await?;

    let recurrence_days = req.recurrence_days.as_deref().map(join_days);

    let recurrence_end_date = match req.recurrence_end_date {
        Some(ref d) => Some(
            NaiveDate::parse_from_str(d, "%Y-%m-%d")
                .map_err(|_| AppError::bad_request("Invalid recurrence_end_date format, use YYYY-MM-DD".into()))?,
        ),
        None => None,
    };

    let recurrence = Recurrence {
        recurrence_type: req.recurrence_type.unwrap_or(RecurrenceType::None),
        recurrence_interval: req.recurrence_interval,
        recurrence_days,
        recurrence_end_date,
        recurrence_count: req.recurrence_count,
    };
    check_event_overlap(&EventOverlapParams {
        db: db.clone(),
        station_id,
        start_date,
        start_time,
        end_time,
        recurrence: recurrence.clone(),
        exclude_id: None,
    })
    .await?;

    let event = EventInput {
        title: req.title,
        start_date,
        start_time,
        end_time,
        program,
        recurrence,
    };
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
    Extension(_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path((station_id, event_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<UpdateScheduleEventRequest>,
) -> Result<Json<ScheduleEventResponse>, AppError> {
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
    let program = checked_program(&db, station_id, req.program.apply(existing.program)).await?;

    let recurrence_days = match req.recurrence_days {
        Some(days) => days.as_deref().map(join_days),
        None => existing.recurrence.recurrence_days,
    };

    let recurrence_end_date = match req.recurrence_end_date {
        Some(Some(ref d)) => {
            Some(NaiveDate::parse_from_str(d, "%Y-%m-%d").map_err(|_| AppError::bad_request("Invalid recurrence_end_date".into()))?)
        }
        Some(None) => None,
        None => existing.recurrence.recurrence_end_date,
    };

    let recurrence = Recurrence {
        recurrence_type: req.recurrence_type.unwrap_or(existing.recurrence.recurrence_type),
        recurrence_interval: req.recurrence_interval.unwrap_or(existing.recurrence.recurrence_interval),
        recurrence_days,
        recurrence_end_date,
        recurrence_count: req.recurrence_count.unwrap_or(existing.recurrence.recurrence_count),
    };
    check_event_overlap(&EventOverlapParams {
        db: db.clone(),
        station_id,
        start_date,
        start_time,
        end_time,
        recurrence: recurrence.clone(),
        exclude_id: Some(existing.id),
    })
    .await?;

    let event = EventInput {
        title: req.title.unwrap_or(existing.title),
        start_date,
        start_time,
        end_time,
        program,
        recurrence,
    };
    let row = repository::update_event(&db, event_id, &event).await?;

    Ok(Json(event_response(row)))
}

pub async fn delete_schedule_event(
    Extension(_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path((station_id, event_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, AppError> {
    find_station_event(&db, station_id, event_id).await?;
    repository::delete_event(&db, event_id).await?;

    Ok(StatusCode::NO_CONTENT)
}
