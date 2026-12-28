use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path, Query, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use chrono::{DateTime, Local, NaiveDate, TimeZone, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use super::models::{ListQuery, ProgramFile, ProgramSettings, ProgramState, RecordingPage, SettingsResponse};
use super::{files, repository, setup_for};
use crate::api::StreamersMap;
use crate::config::Config;
use crate::errors::AppError;
use crate::live::handlers::{find_station, running, FinishedRecording};
use crate::live::models::RecordingQuery;
use crate::stations::handlers::stream::StationLifecycleLocks;

pub(super) async fn get_settings(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    Path(station): Path<String>,
) -> Result<Json<SettingsResponse>, AppError> {
    let station_id = find_station(&db, &station).await?;
    describe(&db, &streamers, station_id).await
}

async fn describe(db: &PgPool, streamers: &StreamersMap, station_id: Uuid) -> Result<Json<SettingsResponse>, AppError> {
    let settings = repository::load_settings(db, station_id).await?;
    let (state, error) = match running(streamers, station_id) {
        _ if !settings.enabled => (ProgramState::Off, None),
        None => (ProgramState::Stopped, None),
        Some(streamer) => {
            let report = streamer.recording_status();
            (report.state, report.error)
        }
    };
    Ok(Json(SettingsResponse {
        settings,
        state,
        error,
        used_bytes: repository::used_bytes(db, station_id).await?,
    }))
}

/// Applies to a started station at once.
pub(super) async fn update_settings(
    State(db): State<PgPool>,
    State(config): State<Config>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path(station): Path<String>,
    Json(settings): Json<ProgramSettings>,
) -> Result<Json<SettingsResponse>, AppError> {
    let station_id = find_station(&db, &station).await?;
    settings.validate()?;
    let root = PathBuf::from(config.recordings_dir);
    {
        // For the same reasons as in `mounts::sync_outputs`.
        let _guard = lifecycle.lock(station_id).await;
        repository::save_settings(&db, station_id, &settings).await?;
        if let Some(streamer) = running(&streamers, station_id) {
            streamer.configure_recording(setup_for(&db, &root, station_id).await?);
        }
    }
    files::prune(&db, &root, station_id).await?;
    describe(&db, &streamers, station_id).await
}

/// The first moment of a day on the clock of the server.
fn start_of(day: NaiveDate) -> Option<DateTime<Utc>> {
    // Where the clocks change at midnight, a day may begin an hour late.
    (0..=1).find_map(|hour| Some(Local.from_local_datetime(&day.and_hms_opt(hour, 0, 0)?).earliest()?.to_utc()))
}

pub(super) async fn list(
    State(db): State<PgPool>,
    Path(station): Path<String>,
    Query(query): Query<ListQuery>,
) -> Result<Json<RecordingPage>, AppError> {
    let station_id = find_station(&db, &station).await?;
    let page = query.page.unwrap_or(1).clamp(1, i64::from(i32::MAX));
    let per_page = query.per_page.unwrap_or(50).clamp(1, 200);
    // Files are cut at midnight, so each belongs to the day it begins on.
    let period = match query.day {
        Some(day) => {
            let period = start_of(day).zip(day.succ_opt().and_then(start_of));
            Some(period.ok_or_else(|| AppError::bad_request("This day does not exist".into()).with_code("INVALID_DATE"))?)
        }
        None => None,
    };
    let recordings = repository::list(&db, station_id, period, per_page, (page - 1) * per_page).await?;
    Ok(Json(RecordingPage {
        recordings: recordings.into_iter().map(Into::into).collect(),
        total: repository::count(&db, station_id, period).await?,
        page,
        per_page,
    }))
}

/// A file of this station that is complete.
async fn finished(db: &PgPool, station: &str, id: Uuid) -> Result<ProgramFile, AppError> {
    let station_id = find_station(db, station).await?;
    let file = repository::find(db, station_id, id)
        .await?
        .ok_or_else(|| AppError::not_found("Recording not found".into()).with_code("RECORDING_NOT_FOUND"))?;
    if file.ended_at.is_none() {
        return Err(AppError::conflict("The recording is still running".into()).with_code("RECORDING_IN_PROGRESS"));
    }
    Ok(file)
}

pub(super) async fn serve_file(
    State(db): State<PgPool>,
    State(config): State<Config>,
    Path((station, id)): Path<(String, Uuid)>,
    Query(query): Query<RecordingQuery>,
    request: Request,
) -> Result<Response, AppError> {
    let ProgramFile { path, format, .. } = finished(&db, &station, id).await?;
    FinishedRecording { path, format }.send(config, query.download != 0, request).await
}

pub(super) async fn delete(
    State(db): State<PgPool>,
    State(config): State<Config>,
    Path((station, id)): Path<(String, Uuid)>,
) -> Result<StatusCode, AppError> {
    let file = finished(&db, &station, id).await?;
    files::delete(&db, &PathBuf::from(config.recordings_dir), id, &file.path).await?;
    Ok(StatusCode::NO_CONTENT)
}
