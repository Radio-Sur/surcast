use std::io::ErrorKind;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::Json;
use futures::TryStreamExt;
use sqlx::PgPool;
use tokio::io::AsyncWriteExt;
use tower_http::services::ServeFile;

use super::archive::{free_bytes, Includes, PartialFile};
use super::create::RESERVED_BYTES;
use super::error::{blocking, BackupError};
use super::models::{Backup, BackupSettings, BackupStatus, RestoreRequested, Trigger, UploadQuery};
use super::repository;
use super::service::{check_name, BackupService};
use crate::errors::AppError;
use crate::events::EventBus;

pub async fn status(State(db): State<PgPool>, State(backups): State<Arc<BackupService>>) -> Result<Json<BackupStatus>, AppError> {
    backups.status(&db).await.map(Json)
}

pub async fn update_settings(State(db): State<PgPool>, Json(mut settings): Json<BackupSettings>) -> Result<Json<BackupSettings>, AppError> {
    settings.validate()?;
    repository::save_settings(&db, &settings).await?;
    Ok(Json(settings))
}

pub async fn create(
    State(db): State<PgPool>,
    State(backups): State<Arc<BackupService>>,
    State(events): State<Arc<EventBus>>,
    Json(includes): Json<Includes>,
) -> Result<StatusCode, AppError> {
    backups.start(db, events, Trigger::Manual, includes).await?;
    Ok(StatusCode::ACCEPTED)
}

pub async fn download(
    State(backups): State<Arc<BackupService>>,
    Path(file_name): Path<String>,
    request: Request,
) -> Result<Response, AppError> {
    let path = backups.existing(&file_name).await?;
    let mut response = ServeFile::new(path)
        .try_call(request)
        .await
        .map_err(|error| AppError::internal(format!("Failed to read a backup: {error}")))?
        .map(Body::new);
    let disposition = HeaderValue::try_from(format!("attachment; filename=\"{file_name}\"")).expect("a checked name is ASCII");
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_DISPOSITION, disposition);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

pub async fn delete(
    State(db): State<PgPool>,
    State(backups): State<Arc<BackupService>>,
    Path(file_name): Path<String>,
) -> Result<StatusCode, AppError> {
    backups.delete(&db, &file_name).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The body is the file. It goes straight to the disk, so its size is only
/// limited by the free space.
pub async fn upload(
    State(backups): State<Arc<BackupService>>,
    Query(query): Query<UploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<Backup>), AppError> {
    let file_name = query.file_name;
    check_name(&file_name)?;
    let announced: u64 = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|length| length.to_str().ok()?.parse().ok())
        .unwrap_or_default();
    let dir = backups.dir();
    let target = dir.join(&file_name);
    let (partial, file) = blocking(move || {
        std::fs::create_dir_all(&dir).map_err(|error| BackupError::io(&dir, error))?;
        if target.exists() {
            return Err(BackupError::NameTaken);
        }
        let (needed, free) = (announced.saturating_add(RESERVED_BYTES), free_bytes(&dir)?);
        if needed > free {
            return Err(BackupError::NoSpace { needed, free });
        }
        PartialFile::create(&dir)
    })
    .await?;

    let mut file = tokio::fs::File::from_std(file);
    let failed = |error: std::io::Error| match error.kind() {
        ErrorKind::StorageFull => BackupError::NoSpace {
            needed: announced,
            free: 0,
        },
        _ => BackupError::io(partial.path(), error),
    };
    let mut content = body.into_data_stream();
    while let Some(chunk) = content
        .try_next()
        .await
        .map_err(|_| AppError::bad_request("The upload broke off".into()))?
    {
        file.write_all(&chunk).await.map_err(failed)?;
    }
    file.flush().await.map_err(failed)?;
    file.sync_all().await.map_err(failed)?;
    drop(file);
    let backup = backups.accept(partial, file_name).await?;
    Ok((StatusCode::CREATED, Json(backup)))
}

/// Answers before the server goes down. It comes back with the restored data.
pub async fn restore(
    State(backups): State<Arc<BackupService>>,
    Path(file_name): Path<String>,
) -> Result<(StatusCode, Json<RestoreRequested>), AppError> {
    let id = backups.request_restore(&file_name).await?;
    Ok((StatusCode::ACCEPTED, Json(RestoreRequested { id })))
}
