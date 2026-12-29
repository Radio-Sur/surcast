use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Local;
use sqlx::PgPool;
use tower_http::services::ServeFile;
use uuid::Uuid;

use super::models::*;
use super::repository::{self, RecordingFile, StreamerChanges};
use super::{credentials, recordings, LiveStatus};
use crate::api::StreamersMap;
use crate::broadcast::format::AudioFormat;
use crate::config::Config;
use crate::errors::AppError;
use crate::stations::handlers::resolve_station_id;
use crate::streamer::StationStreamer;

pub(crate) async fn find_station(db: &PgPool, id_or_slug: &str) -> Result<Uuid, AppError> {
    let id = resolve_station_id(db, id_or_slug).await?;
    if repository::station_exists(db, id).await? {
        Ok(id)
    } else {
        Err(AppError::not_found("Station not found".into()))
    }
}

/// `None` when the station is not started.
pub(crate) fn running(streamers: &StreamersMap, station_id: Uuid) -> Option<Arc<StationStreamer>> {
    streamers
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&station_id)
        .cloned()
}

pub async fn get_settings(
    State(db): State<PgPool>,
    State(config): State<Config>,
    Path(station): Path<String>,
) -> Result<Json<LiveSettingsResponse>, AppError> {
    let station_id = find_station(&db, &station).await?;
    settings_response(&db, &config, station_id).await
}

async fn settings_response(db: &PgPool, config: &Config, station_id: Uuid) -> Result<Json<LiveSettingsResponse>, AppError> {
    Ok(Json(LiveSettingsResponse {
        settings: repository::load_settings(db, station_id).await?,
        connection: LiveConnection {
            port: config.live_port,
            mount: repository::connection_mount(db, station_id).await?,
        },
    }))
}

/// Applies to the next DJ, except that disabling disconnects the current one.
pub async fn update_settings(
    State(db): State<PgPool>,
    State(config): State<Config>,
    State(streamers): State<StreamersMap>,
    Path(station): Path<String>,
    Json(request): Json<SaveLiveSettings>,
) -> Result<Json<LiveSettingsResponse>, AppError> {
    let station_id = find_station(&db, &station).await?;
    request.settings.validate()?;
    repository::save_settings(&db, station_id, &request).await?;
    if let Some(streamer) = running(&streamers, station_id) {
        streamer.refresh_shows();
        if !request.settings.enabled {
            streamer.disconnect_live();
        }
    }
    settings_response(&db, &config, station_id).await
}

#[derive(serde::Serialize)]
pub struct LiveStatusResponse {
    live: Option<LiveStatus>,
}

pub async fn status(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    Path(station): Path<String>,
) -> Result<Json<LiveStatusResponse>, AppError> {
    let station_id = find_station(&db, &station).await?;
    let live = running(&streamers, station_id).and_then(|streamer| streamer.live_status());
    Ok(Json(LiveStatusResponse { live }))
}

pub async fn disconnect(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    Path(station): Path<String>,
) -> Result<StatusCode, AppError> {
    let station_id = find_station(&db, &station).await?;
    if running(&streamers, station_id).is_some_and(|streamer| streamer.disconnect_live()) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::conflict("No DJ is on air".into()).with_code("LIVE_NOT_ON_AIR"))
    }
}

pub async fn list_streamers(State(db): State<PgPool>, Path(station): Path<String>) -> Result<Json<Vec<Streamer>>, AppError> {
    let station_id = find_station(&db, &station).await?;
    Ok(Json(repository::find_streamers(&db, station_id).await?))
}

fn validate_names(request: &SaveStreamerRequest) -> Result<(), AppError> {
    if let Some(username) = &request.username {
        let forbidden = |c: char| c.is_whitespace() || c.is_control() || matches!(c, ':' | '/');
        if !(1..=100).contains(&username.chars().count()) || username.contains(forbidden) {
            return Err(
                AppError::bad_request("Username must contain 1-100 characters, without spaces, ':' and '/'".into())
                    .with_code("STREAMER_USERNAME_INVALID"),
            );
        }
    }
    if request.display_name.as_ref().is_some_and(|name| name.chars().count() > 255) {
        return Err(AppError::bad_request("Display name must not exceed 255 characters".into()).with_code("STREAMER_NAME_TOO_LONG"));
    }
    Ok(())
}

/// Validates the request and hashes the password.
async fn prepare(request: &mut SaveStreamerRequest) -> Result<(Option<String>, Option<Vec<ScheduleEntry>>), AppError> {
    validate_names(request)?;
    let schedule = request
        .schedule
        .as_ref()
        .map(|entries| entries.iter().map(ScheduleEntryRequest::parse).collect())
        .transpose()?;
    let password_hash = match request.password.take() {
        Some(password) => Some(credentials::hash(password).await?),
        None => None,
    };
    Ok((password_hash, schedule))
}

fn changes<'a>(
    request: &'a SaveStreamerRequest,
    password_hash: Option<&'a str>,
    schedule: Option<&'a [ScheduleEntry]>,
) -> StreamerChanges<'a> {
    StreamerChanges {
        username: request.username.as_deref(),
        password_hash,
        display_name: request.display_name.as_deref().map(str::trim),
        comments: request.comments.as_deref(),
        is_active: request.is_active,
        enforce_schedule: request.enforce_schedule,
        record_clean: request.record_clean,
        tracklist: request.tracklist,
        schedule,
    }
}

async fn find_streamer(db: &PgPool, station_id: Uuid, id: Uuid) -> Result<Streamer, AppError> {
    repository::find_streamer(db, station_id, id).await?.ok_or_else(streamer_not_found)
}

fn streamer_not_found() -> AppError {
    AppError::not_found("DJ account not found".into())
}

pub async fn create_streamer(
    State(db): State<PgPool>,
    Path(station): Path<String>,
    Json(mut request): Json<SaveStreamerRequest>,
) -> Result<(StatusCode, Json<Streamer>), AppError> {
    let station_id = find_station(&db, &station).await?;
    // An absent field fails the same check as an unusable one.
    request.username.get_or_insert_default();
    request.password.get_or_insert_default();
    let (password_hash, schedule) = prepare(&mut request).await?;
    let changes = changes(&request, password_hash.as_deref(), schedule.as_deref());
    let id = repository::insert_streamer(&db, station_id, &changes).await?;
    Ok((StatusCode::CREATED, Json(find_streamer(&db, station_id, id).await?)))
}

pub async fn update_streamer(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    Path((station, id)): Path<(String, Uuid)>,
    Json(mut request): Json<SaveStreamerRequest>,
) -> Result<Json<Streamer>, AppError> {
    let station_id = find_station(&db, &station).await?;
    let current = find_streamer(&db, station_id, id).await?;
    // Imported names may break today's rules. They stay valid until somebody
    // changes them.
    if request.username.as_ref() == Some(&current.username) {
        request.username = None;
    }
    let (password_hash, schedule) = prepare(&mut request).await?;
    let changes = changes(&request, password_hash.as_deref(), schedule.as_deref());
    if !repository::update_streamer(&db, station_id, id, &changes).await? {
        return Err(streamer_not_found());
    }
    let saved = find_streamer(&db, station_id, id).await?;
    let in_slot = || slot_end(&saved.schedule, Local::now().naive_local()).is_some();
    // Whoever is on air with the old password may not be the DJ.
    if password_hash.is_some() || !saved.is_active || (saved.enforce_schedule && !in_slot()) {
        kick(&streamers, station_id, id);
    }
    Ok(Json(saved))
}

pub async fn delete_streamer(
    State(db): State<PgPool>,
    State(streamers): State<StreamersMap>,
    Path((station, id)): Path<(String, Uuid)>,
) -> Result<StatusCode, AppError> {
    let station_id = find_station(&db, &station).await?;
    if !repository::delete_streamer(&db, station_id, id).await? {
        return Err(streamer_not_found());
    }
    kick(&streamers, station_id, id);
    Ok(StatusCode::NO_CONTENT)
}

/// Disconnects this DJ, but nobody else.
fn kick(streamers: &StreamersMap, station_id: Uuid, streamer_id: Uuid) {
    if let Some(streamer) = running(streamers, station_id) {
        if streamer.connected_streamer() == Some(streamer_id) {
            streamer.disconnect_live();
        }
    }
}

pub async fn list_broadcasts(
    State(db): State<PgPool>,
    Path(station): Path<String>,
    Query(query): Query<BroadcastQuery>,
) -> Result<Json<BroadcastPage>, AppError> {
    let station_id = find_station(&db, &station).await?;
    let page = query.page.unwrap_or(1).clamp(1, i64::from(i32::MAX));
    let per_page = query.per_page.unwrap_or(50).clamp(1, 200);
    Ok(Json(BroadcastPage {
        broadcasts: repository::find_broadcasts(&db, station_id, query.streamer_id, query.kind, per_page, (page - 1) * per_page).await?,
        total: repository::count_broadcasts(&db, station_id, query.streamer_id, query.kind).await?,
        page,
        per_page,
    }))
}

pub(crate) struct FinishedRecording {
    /// Relative to the recordings directory.
    pub path: String,
    pub format: AudioFormat,
}

impl FinishedRecording {
    /// `None` stands for a broadcast that was not found.
    pub(super) fn of(file: Option<RecordingFile>) -> Result<Self, AppError> {
        let file = file.ok_or_else(|| AppError::not_found("Broadcast not found".into()))?;
        if file.in_progress() {
            return Err(AppError::conflict("The recording is still running".into()).with_code("RECORDING_IN_PROGRESS"));
        }
        match (file.recording_path, file.recording_format) {
            (Some(path), Some(format)) => Ok(Self { path, format }),
            _ => Err(recording_not_found()),
        }
    }

    /// Answers `request` with the file, or the part of it that it asks for.
    pub(crate) async fn send(self, config: Config, download: bool, request: Request) -> Result<Response, AppError> {
        let path = recordings::locate(&PathBuf::from(config.recordings_dir), &self.path)
            .await
            .map_err(|error| AppError::internal(format!("Failed to open a recording: {error}")))?
            .ok_or_else(recording_not_found)?;
        let mime = file_type(self.format).parse().expect("a valid type");
        // Takes care of ranges and of conditional requests.
        let mut response = ServeFile::new_with_mime(path, &mime)
            .try_call(request)
            .await
            .map_err(|error| AppError::internal(format!("Failed to read a recording: {error}")))?
            .map(Body::new);
        if download {
            let name = self.path.rsplit('/').next().unwrap_or_default();
            let disposition = format!("attachment; filename*=UTF-8''{}", crate::util::url_encode(name));
            let disposition = HeaderValue::try_from(disposition).expect("an encoded name is ASCII");
            response.headers_mut().insert(header::CONTENT_DISPOSITION, disposition);
        }
        Ok(response.into_response())
    }
}

/// The finished recording of a broadcast of this station.
async fn finished_recording(db: &PgPool, station: &str, broadcast_id: Uuid) -> Result<FinishedRecording, AppError> {
    let station_id = find_station(db, station).await?;
    FinishedRecording::of(repository::find_recording(db, station_id, broadcast_id).await?)
}

fn recording_not_found() -> AppError {
    AppError::not_found("There is no recording of this broadcast".into()).with_code("RECORDING_NOT_FOUND")
}

/// `Content-Type` of a file, where some formats differ from a stream.
fn file_type(format: AudioFormat) -> &'static str {
    match format {
        AudioFormat::Flac => "audio/flac",
        AudioFormat::Vorbis | AudioFormat::Opus => "audio/ogg",
        AudioFormat::Mp3 | AudioFormat::Aac => format.content_type(),
    }
}

pub async fn serve_recording(
    State(db): State<PgPool>,
    State(config): State<Config>,
    Path((station, broadcast_id)): Path<(String, Uuid)>,
    Query(query): Query<RecordingQuery>,
    request: Request,
) -> Result<Response, AppError> {
    let recording = finished_recording(&db, &station, broadcast_id).await?;
    recording.send(config, query.download != 0, request).await
}

pub async fn delete_recording(
    State(db): State<PgPool>,
    State(config): State<Config>,
    Path((station, broadcast_id)): Path<(String, Uuid)>,
) -> Result<StatusCode, AppError> {
    let recording = finished_recording(&db, &station, broadcast_id).await?;
    recordings::delete(&db, &PathBuf::from(config.recordings_dir), broadcast_id, &recording.path).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::broadcast::engine::LiveSession;
    use crate::broadcast::mixer::LiveTransition;
    use crate::events::testsupport::{station, user};
    use crate::stations::handlers::stream::tests::recording_streamer;
    use crate::streamer::testsupport::RecordingPipeline;

    #[sqlx::test(migrations = "./migrations")]
    async fn a_new_password_disconnects_the_dj_on_air(db: PgPool) {
        let station_id = station(&db, "Radio", user(&db, "owner", "user").await).await;
        let id: Uuid =
            sqlx::query_scalar("INSERT INTO station_streamers (station_id, username, password_hash) VALUES ($1, 'nova', 'x') RETURNING id")
                .bind(station_id)
                .fetch_one(&db)
                .await
                .unwrap();
        let (streamer, _keepalive) = recording_streamer(&db, station_id, Arc::new(RecordingPipeline::new())).await;
        let streamers = StreamersMap::default();
        streamers.lock().unwrap().insert(station_id, streamer.clone());
        let session = LiveSession {
            broadcast_id: Uuid::new_v4(),
            streamer_id: id,
            streamer_name: "nova".into(),
            transition: LiveTransition {
                buffer: Duration::from_millis(20),
                before: None,
                after: None,
            },
        };
        let input = streamer.connect_live(session).await.expect("nobody else is on air");
        let save = async |body| {
            let request = Json(serde_json::from_value(body).unwrap());
            let path = Path((station_id.to_string(), id));
            let _ = update_streamer(State(db.clone()), State(streamers.clone()), path, request)
                .await
                .unwrap();
        };

        save(json!({ "display_name": "Nova" })).await;
        assert_eq!(streamer.connected_streamer(), Some(id), "other changes leave the show alone");
        save(json!({ "password": "another-password" })).await;
        assert_eq!(streamer.connected_streamer(), None);
        drop(input);
        streamer.shutdown().await;
    }
}
