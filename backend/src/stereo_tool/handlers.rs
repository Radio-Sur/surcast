use std::path::Path as FilePath;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use futures::TryStreamExt;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

use super::program::{self, CheckError};
use super::session::ProcessingState;
use super::{remove, repository, running_streamer, sync_all, sync_station, Installation};
use crate::api::StreamersMap;
use crate::config::Config;
use crate::errors::AppError;
use crate::mastering;
use crate::stations::handlers::stream::{resolve_station_id, StationLifecycleLocks};

/// Version 11 has 42 MB.
const MAX_PROGRAM_BYTES: usize = 150 * 1024 * 1024;
/// Enough for the parts of the header that are looked at.
const HEADER_BYTES: u64 = 64;
const MAX_LICENSE_KEY_CHARS: usize = 1000;
const MAX_PRESET_NAME_CHARS: usize = 200;

#[derive(Serialize)]
pub(super) struct SoftwareResponse {
    installed: bool,
    version: Option<String>,
    has_license_key: bool,
    /// `<code>: <detail in English>`.
    error: Option<&'static str>,
}

#[derive(Deserialize)]
pub(super) struct UpdateSoftwareRequest {
    /// Absent keeps it, empty removes it.
    license_key: Option<String>,
}

#[derive(Serialize)]
pub(super) struct StationResponse {
    installed: bool,
    enabled: bool,
    preset_name: Option<String>,
    state: ProcessingState,
    error: Option<String>,
    delay_ms: Option<u64>,
}

#[derive(Deserialize)]
pub(super) struct UpdateStationRequest {
    enabled: bool,
}

#[derive(Deserialize)]
pub(super) struct PresetQuery {
    file_name: String,
}

fn write_error(error: std::io::Error) -> AppError {
    AppError::internal(format!("failed to write to the Stereo Tool directory: {error}"))
}

async fn describe_software(db: &PgPool, installation: &Installation) -> Result<Json<SoftwareResponse>, AppError> {
    let settings = repository::settings(db).await?;
    let installed = installation.is_installed().await;
    let error = if !installed && !settings.version.is_empty() {
        Some("missing: the program is no longer in its directory")
    } else if installed && settings.key_rejected {
        Some("license_key: the program rejects the licence key")
    } else {
        None
    };
    Ok(Json(SoftwareResponse {
        installed,
        version: Some(settings.version).filter(|version| installed && !version.is_empty()),
        has_license_key: !settings.license_key.is_empty(),
        error,
    }))
}

pub(super) async fn get_software(State(db): State<PgPool>, State(config): State<Config>) -> Result<Json<SoftwareResponse>, AppError> {
    describe_software(&db, &Installation::new(config.stereo_tool_dir)).await
}

pub(super) async fn update_license_key(
    State(db): State<PgPool>,
    State(config): State<Config>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Json(request): Json<UpdateSoftwareRequest>,
) -> Result<Json<SoftwareResponse>, AppError> {
    let installation = Installation::new(config.stereo_tool_dir);
    if let Some(license_key) = request.license_key {
        let license_key = license_key.trim();
        let rejected = || AppError::bad_request("The licence key is not valid".into()).with_code("STEREO_TOOL_KEY_INVALID");
        if !license_key.is_empty() {
            let is_key = license_key.starts_with('<') && license_key.ends_with('>') && !license_key.chars().any(char::is_control);
            if !is_key || license_key.chars().count() > MAX_LICENSE_KEY_CHARS {
                return Err(rejected());
            }
            if installation.is_installed().await {
                let software = installation.software(installation.program(), license_key.to_owned());
                // Any other problem is not one of the key.
                if let Err(CheckError::KeyRejected) = program::check(&software).await {
                    return Err(rejected());
                }
            }
        }
        repository::set_license_key(&db, license_key).await?;
        sync_all(&db, &streamers, &lifecycle, &installation).await?;
    }
    describe_software(&db, &installation).await
}

/// Replaces the program only after the new one has answered.
pub(super) async fn install_software(
    State(db): State<PgPool>,
    State(config): State<Config>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    body: Body,
) -> Result<Json<SoftwareResponse>, AppError> {
    let installation = Installation::new(config.stereo_tool_dir);
    installation.create().await.map_err(write_error)?;
    let upload = Upload(installation.dir.join(format!("upload-{}", Uuid::new_v4())));
    receive(body, &upload.0).await?;
    if !is_program(&upload.0).await.map_err(write_error)? {
        return Err(
            AppError::bad_request("The file is not a Linux program for the processor of this server".into())
                .with_code("STEREO_TOOL_FILE_INVALID"),
        );
    }

    let license_key = repository::settings(&db).await?.license_key;
    let mut software = installation.software(upload.0.clone(), license_key);
    let mut checked = program::check(&software).await;
    let key_rejected = matches!(checked, Err(CheckError::KeyRejected));
    if key_rejected {
        software.license_key.clear();
        checked = program::check(&software).await;
    }
    let version = checked.map_err(|error| {
        let reason = match error {
            CheckError::Unusable(reason) => reason,
            CheckError::KeyRejected => "it asks for a licence key".to_owned(),
        };
        tracing::warn!(%reason, "An uploaded Stereo Tool program does not work");
        AppError::bad_request(format!("The program does not work: {reason}")).with_code("STEREO_TOOL_CHECK_FAILED")
    })?;
    // Processes of the old file keep running until their station restarts them.
    tokio::fs::rename(&upload.0, installation.program()).await.map_err(write_error)?;
    repository::set_installed(&db, &version, key_rejected).await?;
    tracing::info!(%version, "Stereo Tool installed");
    sync_all(&db, &streamers, &lifecycle, &installation).await?;
    describe_software(&db, &installation).await
}

pub(super) async fn remove_software(
    State(db): State<PgPool>,
    State(config): State<Config>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
) -> Result<StatusCode, AppError> {
    let installation = Installation::new(config.stereo_tool_dir);
    match tokio::fs::remove_file(installation.program()).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(write_error(error)),
        _ => {}
    }
    repository::set_removed(&db).await?;
    sync_all(&db, &streamers, &lifecycle, &installation).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Deleted when dropped, unless it was moved.
struct Upload(std::path::PathBuf);

impl Drop for Upload {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn receive(body: Body, path: &FilePath) -> Result<(), AppError> {
    let mut file = tokio::fs::File::options()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(path)
        .await
        .map_err(write_error)?;
    let mut body = body.into_data_stream();
    let mut length = 0;
    while let Some(chunk) = body
        .try_next()
        .await
        .map_err(|_| AppError::bad_request("The upload was interrupted".into()))?
    {
        length += chunk.len();
        if length > MAX_PROGRAM_BYTES {
            return Err(AppError::bad_request("The file is too large".into()).with_code("PAYLOAD_TOO_LARGE"));
        }
        file.write_all(&chunk).await.map_err(write_error)?;
    }
    file.sync_all().await.map_err(write_error)
}

async fn is_program(path: &FilePath) -> std::io::Result<bool> {
    let header = |path: std::path::PathBuf| async {
        let mut header = Vec::new();
        tokio::fs::File::open(path)
            .await?
            .take(HEADER_BYTES)
            .read_to_end(&mut header)
            .await?;
        std::io::Result::Ok(header)
    };
    let (file, server) = tokio::try_join!(header(path.to_owned()), header("/proc/self/exe".into()))?;
    Ok(program::is_program_for_this_machine(&file, &server))
}

async fn describe_station(
    db: &PgPool,
    streamers: &StreamersMap,
    installation: &Installation,
    station_id: Uuid,
) -> Result<Json<StationResponse>, AppError> {
    let settings = repository::station(db, station_id).await?;
    let status = running_streamer(streamers, station_id).map(|streamer| streamer.processing_status());
    let delay = status.as_ref().map(|status| status.delay).filter(|delay| !delay.is_zero());
    Ok(Json(StationResponse {
        installed: installation.is_installed().await,
        enabled: settings.enabled,
        preset_name: Some(settings.preset_name).filter(|name| !name.is_empty()),
        state: status.as_ref().map_or(ProcessingState::Off, |status| status.state),
        error: status.and_then(|status| status.error),
        delay_ms: delay.map(|delay| delay.as_millis() as u64),
    }))
}

pub(super) async fn get_station(
    State(db): State<PgPool>,
    State(config): State<Config>,
    State(streamers): State<StreamersMap>,
    Path(id): Path<String>,
) -> Result<Json<StationResponse>, AppError> {
    let station_id = resolve_station_id(&db, &id).await?;
    describe_station(&db, &streamers, &Installation::new(config.stereo_tool_dir), station_id).await
}

/// Turning it on turns master_me off. Turning it on again also ends the pause
/// after repeated failures.
pub(super) async fn update_station(
    State(db): State<PgPool>,
    State(config): State<Config>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path(id): Path<String>,
    Json(request): Json<UpdateStationRequest>,
) -> Result<Json<StationResponse>, AppError> {
    let station_id = resolve_station_id(&db, &id).await?;
    let installation = Installation::new(config.stereo_tool_dir);
    let _guard = lifecycle.lock(station_id).await;
    repository::station(&db, station_id).await?;
    repository::set_enabled(&db, station_id, request.enabled).await?;
    if request.enabled {
        mastering::repository::turn_off(&db, station_id).await?;
        mastering::sync_station(&db, &streamers, station_id).await?;
    }
    sync_station(&db, &streamers, &installation, station_id).await?;
    describe_station(&db, &streamers, &installation, station_id).await
}

pub(super) async fn upload_preset(
    State(db): State<PgPool>,
    State(config): State<Config>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path(id): Path<String>,
    Query(query): Query<PresetQuery>,
    file: Bytes,
) -> Result<Json<StationResponse>, AppError> {
    let station_id = resolve_station_id(&db, &id).await?;
    let invalid = |message: &str| AppError::bad_request(message.into()).with_code("STEREO_TOOL_PRESET_INVALID");
    let name = query.file_name.trim();
    if name.is_empty() || name.chars().count() > MAX_PRESET_NAME_CHARS || name.chars().any(char::is_control) {
        return Err(invalid("The name of the file is missing or not usable"));
    }
    let preset = program::sound_settings(&file).ok_or_else(|| invalid("The file is not a Stereo Tool preset"))?;

    let installation = Installation::new(config.stereo_tool_dir);
    let _guard = lifecycle.lock(station_id).await;
    repository::station(&db, station_id).await?;
    installation.create().await.map_err(write_error)?;
    let path = installation.preset(station_id);
    // A program that starts right now must not read half a file.
    let upload = Upload(path.with_extension("upload"));
    save(&upload.0, &preset).await.map_err(write_error)?;
    tokio::fs::rename(&upload.0, &path).await.map_err(write_error)?;
    repository::set_preset(&db, station_id, name).await?;
    sync_station(&db, &streamers, &installation, station_id).await?;
    describe_station(&db, &streamers, &installation, station_id).await
}

async fn save(path: &FilePath, content: &[u8]) -> std::io::Result<()> {
    let mut file = tokio::fs::File::options()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .await?;
    file.write_all(content).await?;
    file.flush().await
}

pub(super) async fn remove_preset(
    State(db): State<PgPool>,
    State(config): State<Config>,
    State(streamers): State<StreamersMap>,
    State(lifecycle): State<Arc<StationLifecycleLocks>>,
    Path(id): Path<String>,
) -> Result<StatusCode, AppError> {
    let station_id = resolve_station_id(&db, &id).await?;
    let installation = Installation::new(config.stereo_tool_dir);
    let _guard = lifecycle.lock(station_id).await;
    repository::station(&db, station_id).await?;
    repository::set_preset(&db, station_id, "").await?;
    sync_station(&db, &streamers, &installation, station_id).await?;
    remove(&installation.preset(station_id)).await;
    Ok(StatusCode::NO_CONTENT)
}
