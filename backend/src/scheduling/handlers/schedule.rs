use axum::extract::Extension;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{NaiveTime, Timelike};
use sqlx::PgPool;
use uuid::Uuid;

use super::{checked_program, find_station};
use crate::auth::middleware::AuthUser;
use crate::errors::AppError;
use crate::scheduling::models::*;
use crate::scheduling::repository;

fn to_sec(t: NaiveTime) -> i32 {
    t.hour() as i32 * 3600 + t.minute() as i32 * 60 + t.second() as i32
}

fn ranges_overlap(a_start: i32, a_end: i32, b_start: i32, b_end: i32) -> bool {
    let a_overnight = a_end <= a_start;
    let b_overnight = b_end <= b_start;

    match (a_overnight, b_overnight) {
        (false, false) => a_start < b_end && a_end > b_start,
        (true, false) => b_start < a_end || b_end > a_start,
        (false, true) => a_start < b_end || a_end > b_start,
        (true, true) => true,
    }
}

async fn check_schedule_overlap(
    db: &sqlx::PgPool,
    station_id: Uuid,
    day_of_week: i16,
    start_time: NaiveTime,
    end_time: NaiveTime,
    exclude_id: Option<Uuid>,
) -> Result<Vec<StationSchedule>, AppError> {
    let all = repository::find_schedules_for_station(db, station_id).await?;

    let a_start = to_sec(start_time);
    let a_end = to_sec(end_time);

    let overlapping = all
        .into_iter()
        .filter(|existing| existing.day_of_week == day_of_week && Some(existing.id) != exclude_id)
        .filter(|existing| {
            let b_start = to_sec(existing.start_time);
            let b_end = to_sec(existing.end_time);
            ranges_overlap(a_start, a_end, b_start, b_end)
        })
        .collect();

    Ok(overlapping)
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
    Extension(_user): Extension<AuthUser>,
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
    let program = checked_program(&db, station_id, req.program.apply(SlotProgram::default())).await?;

    let overlapping = check_schedule_overlap(&db, station_id, req.day_of_week, start_time, end_time, None).await?;
    if !overlapping.is_empty() {
        let names: Vec<String> = overlapping
            .iter()
            .map(|s| {
                s.program
                    .playlist_id
                    .map(|pid| format!("{}", pid))
                    .unwrap_or_else(|| s.program.source_type.to_string())
            })
            .collect();
        return Err(
            AppError::conflict(format!("Time range overlaps with existing schedule(s): {}", names.join(", ")))
                .with_code("SCHEDULE_OVERLAP"),
        );
    }

    let schedule = ScheduleInput {
        day_of_week: req.day_of_week,
        start_time,
        end_time,
        program,
    };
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
    Extension(_user): Extension<AuthUser>,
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
    let program = checked_program(&db, station_id, req.program.apply(existing.program)).await?;

    let overlapping = check_schedule_overlap(&db, existing.station_id, day_of_week, start_time, end_time, Some(schedule_id)).await?;
    if !overlapping.is_empty() {
        let names: Vec<String> = overlapping
            .iter()
            .map(|s| {
                s.program
                    .playlist_id
                    .map(|pid| format!("{}", pid))
                    .unwrap_or_else(|| s.program.source_type.to_string())
            })
            .collect();
        return Err(
            AppError::conflict(format!("Time range overlaps with existing schedule(s): {}", names.join(", ")))
                .with_code("SCHEDULE_OVERLAP"),
        );
    }

    let schedule = ScheduleInput {
        day_of_week,
        start_time,
        end_time,
        program,
    };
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
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveTime;

    #[test]
    fn test_to_sec_midnight() {
        let t = NaiveTime::from_hms_opt(0, 0, 0).unwrap();
        assert_eq!(to_sec(t), 0);
    }

    #[test]
    fn test_to_sec_one_thirty() {
        let t = NaiveTime::from_hms_opt(1, 30, 0).unwrap();
        assert_eq!(to_sec(t), 5400);
    }

    #[test]
    fn test_to_sec_almost_midnight() {
        let t = NaiveTime::from_hms_opt(23, 59, 0).unwrap();
        assert_eq!(to_sec(t), 86340);
    }

    #[test]
    fn test_ranges_overlap_full() {
        assert!(ranges_overlap(100, 200, 120, 180));
    }

    #[test]
    fn test_ranges_overlap_partial() {
        assert!(ranges_overlap(100, 200, 150, 250));
    }

    #[test]
    fn test_ranges_overlap_non_overlapping() {
        assert!(!ranges_overlap(100, 200, 200, 300));
        assert!(!ranges_overlap(100, 200, 300, 400));
    }

    #[test]
    fn test_ranges_overlap_adjacent() {
        assert!(!ranges_overlap(100, 200, 200, 300));
    }

    #[test]
    fn test_ranges_overlap_overnight_a() {
        assert!(ranges_overlap(36000, 7200, 0, 3600));
    }

    #[test]
    fn test_ranges_overlap_overnight_b() {
        assert!(ranges_overlap(0, 3600, 36000, 7200));
    }

    #[test]
    fn test_ranges_overlap_both_overnight() {
        assert!(ranges_overlap(36000, 7200, 40000, 6000));
    }
}
