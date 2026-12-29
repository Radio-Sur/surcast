use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::{Extension, Json};
use futures::TryStreamExt;
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use super::models::{ArchiveInfo, ImportStatus, Inventory, Selection, UploadQuery};
use super::service::AzuracastService;
use crate::auth::middleware::AuthUser;
use crate::errors::AppError;
use crate::web::TlsService;

#[derive(Debug, Serialize)]
pub struct ImportStarted {
    /// `last_import.id` once it is over.
    id: Uuid,
}

pub async fn status(State(azuracast): State<Arc<AzuracastService>>) -> Result<Json<ImportStatus>, AppError> {
    Ok(Json(azuracast.status().await?))
}

pub async fn contents(State(azuracast): State<Arc<AzuracastService>>, Path(file_name): Path<String>) -> Result<Json<Inventory>, AppError> {
    Ok(Json(azuracast.contents(file_name).await?))
}

/// The body is the file. It goes straight to the disk, so its size is only
/// limited by the free space.
pub async fn upload(
    State(azuracast): State<Arc<AzuracastService>>,
    Query(query): Query<UploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<ArchiveInfo>), AppError> {
    let announced: u64 = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|length| length.to_str().ok()?.parse().ok())
        .unwrap_or_default();
    let mut upload = azuracast.receive(&query.file_name, announced).await?;
    let mut content = body.into_data_stream();
    while let Some(chunk) = content
        .try_next()
        .await
        .map_err(|_| AppError::bad_request("The upload broke off".into()))?
    {
        upload.write(&chunk).await?;
    }
    let info = azuracast.accept(upload, query.file_name).await?;
    Ok((StatusCode::CREATED, Json(info)))
}

pub async fn import(
    State(db): State<PgPool>,
    State(tls): State<Arc<TlsService>>,
    State(azuracast): State<Arc<AzuracastService>>,
    Extension(user): Extension<AuthUser>,
    Path(file_name): Path<String>,
    Json(selection): Json<Selection>,
) -> Result<(StatusCode, Json<ImportStarted>), AppError> {
    let id = azuracast.start(db, tls, file_name, selection, user.id).await?;
    Ok((StatusCode::ACCEPTED, Json(ImportStarted { id })))
}

pub async fn cancel(State(azuracast): State<Arc<AzuracastService>>) -> StatusCode {
    azuracast.cancel();
    StatusCode::NO_CONTENT
}

pub async fn delete(State(azuracast): State<Arc<AzuracastService>>, Path(file_name): Path<String>) -> Result<StatusCode, AppError> {
    azuracast.delete(file_name).await?;
    Ok(StatusCode::NO_CONTENT)
}
