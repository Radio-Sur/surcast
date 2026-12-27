use std::sync::Arc;

use axum::extract::{Multipart, Query, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use super::assign::{assign_song_to_stations, assignable_stations};
use crate::auth::middleware::AuthUser;
use crate::auth::permissions::Access;
use crate::config::Config;
use crate::errors::AppError;
use crate::songs::import::{discard_upload, store_upload_bytes, DuplicateInfo, ImportOrigin, ImportOutcome, ImportRequest, StoredUpload};
use crate::songs::models::*;
use crate::songs::repository;

#[derive(Debug, Default, Deserialize)]
pub struct UploadFlags {
    /// When true, an already-known audio hash inserts a second song row
    /// (sharing the file) instead of reporting the duplicate.
    #[serde(default)]
    pub allow_duplicate: bool,
}

/// Unified single-upload result. `duplicate` is `Some` exactly when the
/// uploaded bytes matched an already-known song and `allow_duplicate`
/// was not set — `song` then carries the existing row.
#[derive(Debug, Serialize)]
pub struct UploadSongResult {
    pub created: bool,
    pub song: SongResponse,
    pub duplicate: Option<DuplicateInfo>,
}

fn overrides(title: &str, artist: &str, album: &str) -> (Option<String>, Option<String>, Option<String>) {
    (
        if title.is_empty() { None } else { Some(title.to_string()) },
        if artist.is_empty() { None } else { Some(artist.to_string()) },
        if album.is_empty() { None } else { Some(album.to_string()) },
    )
}

async fn fetch_response(db: &PgPool, song_id: Uuid, station_ids: &[Uuid]) -> Result<SongResponse, AppError> {
    let assigned = assign_song_to_stations(db, song_id, station_ids).await?;
    let song = repository::find_song_by_id(db, song_id).await?.ok_or_else(|| {
        tracing::error!("Insert succeeded but fetch returned None");
        AppError::internal("".into())
    })?;
    Ok(SongResponse::from((song, assigned)))
}

async fn import_stored_file(
    db: &PgPool,
    config: &Config,
    user_id: Uuid,
    upload: StoredUpload,
    allow_duplicate: bool,
    title_override: Option<String>,
    artist_override: Option<String>,
    album_override: Option<String>,
    station_ids: &[Uuid],
) -> Result<UploadSongResult, AppError> {
    let outcome = crate::songs::import::import_song_file(
        db,
        &config.music_dir,
        &ImportRequest {
            relative_path: upload.relative_path.clone(),
            origin: ImportOrigin::Api,
            uploaded_by: Some(user_id),
            allow_duplicate,
            title_override,
            artist_override,
            album_override,
            lastfm_api_key: config.lastfm_api_key.clone(),
        },
    )
    .await?;

    match outcome {
        ImportOutcome::Created { song_id } => Ok(UploadSongResult {
            created: true,
            song: fetch_response(db, song_id, station_ids).await?,
            duplicate: None,
        }),
        ImportOutcome::Duplicate { duplicate } => {
            discard_upload(db, &config.music_dir, &upload, &duplicate).await;
            Ok(UploadSongResult {
                created: false,
                song: fetch_response(db, duplicate.song_id, station_ids).await?,
                duplicate: Some(duplicate),
            })
        }
    }
}

pub async fn upload_song(
    Extension(auth_user): Extension<AuthUser>,
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    State(config): State<Config>,
    Query(flags): Query<UploadFlags>,
    mut multipart: Multipart,
) -> Result<(StatusCode, Json<UploadSongResult>), AppError> {
    let mut file_bytes: Option<Vec<u8>> = None;
    let mut original_name = String::new();
    let mut title = String::new();
    let mut artist = String::new();
    let mut album = String::new();
    let mut assign_to_all = false;
    let mut station_ids: Vec<Uuid> = Vec::new();

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::bad_request(format!("Invalid multipart: {e}")))?
    {
        let name = field.name().unwrap_or("").to_string();
        match name.as_str() {
            "file" => {
                original_name = field.file_name().unwrap_or("unknown").to_string();
                file_bytes = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|e| AppError::bad_request(format!("Failed to read file: {e}")))?
                        .to_vec(),
                );
            }
            "title" => title = field.text().await.unwrap_or_default(),
            "artist" => artist = field.text().await.unwrap_or_default(),
            "album" => album = field.text().await.unwrap_or_default(),
            "assign_to_all" => assign_to_all = field.text().await.unwrap_or_default() == "true",
            "station_ids" => {
                let text = field.text().await.unwrap_or_default();
                if !text.is_empty() {
                    station_ids =
                        serde_json::from_str(&text).map_err(|e| AppError::bad_request(format!("Invalid station_ids JSON: {e}")))?;
                }
            }
            _ => {}
        }
    }

    let bytes = file_bytes.ok_or_else(|| AppError::bad_request("No file provided".into()))?;

    let station_ids = assignable_stations(&db, &access, station_ids, assign_to_all).await?;

    let upload = store_upload_bytes(&config.music_dir, &original_name, &bytes).await?;
    let (title_override, artist_override, album_override) = overrides(&title, &artist, &album);
    let result = import_stored_file(
        &db,
        &config,
        auth_user.id,
        upload,
        flags.allow_duplicate,
        title_override,
        artist_override,
        album_override,
        &station_ids,
    )
    .await?;

    let status = if result.created { StatusCode::CREATED } else { StatusCode::OK };
    Ok((status, Json(result)))
}

pub async fn upload_zip(
    Extension(auth_user): Extension<AuthUser>,
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    State(config): State<Config>,
    Query(flags): Query<UploadFlags>,
    mut multipart: Multipart,
) -> Result<(StatusCode, Json<Vec<UploadSongResult>>), AppError> {
    let mut zip_bytes: Option<Vec<u8>> = None;
    let mut assign_to_all = false;
    let mut station_ids: Vec<Uuid> = Vec::new();

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::bad_request(format!("Invalid multipart: {e}")))?
    {
        let name = field.name().unwrap_or("").to_string();
        match name.as_str() {
            "file" => {
                zip_bytes = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|e| AppError::bad_request(format!("Failed to read zip: {e}")))?
                        .to_vec(),
                );
            }
            "assign_to_all" => assign_to_all = field.text().await.unwrap_or_default() == "true",
            "station_ids" => {
                let text = field.text().await.unwrap_or_default();
                if !text.is_empty() {
                    station_ids =
                        serde_json::from_str(&text).map_err(|e| AppError::bad_request(format!("Invalid station_ids JSON: {e}")))?;
                }
            }
            _ => {}
        }
    }

    let bytes = zip_bytes.ok_or_else(|| AppError::bad_request("No zip file provided".into()))?;

    let station_ids = assignable_stations(&db, &access, station_ids, assign_to_all).await?;

    let entries = tokio::task::spawn_blocking(move || super::upload_helper::expand_files(vec![("upload.zip".into(), bytes)], None))
        .await
        .map_err(|e| AppError::internal(format!("Archive task failed: {e}")))??;

    if entries.is_empty() {
        return Err(AppError::bad_request("No audio files found in archive".into()));
    }

    let mut results: Vec<UploadSongResult> = Vec::with_capacity(entries.len());

    for entry in entries {
        let upload = store_upload_bytes(&config.music_dir, &entry.name, &entry.bytes).await?;
        let name_without_ext = match entry.name.rfind('.') {
            Some(dot) => entry.name[..dot].to_string(),
            None => entry.name,
        };
        results.push(
            import_stored_file(
                &db,
                &config,
                auth_user.id,
                upload,
                flags.allow_duplicate,
                Some(name_without_ext),
                None,
                None,
                &station_ids,
            )
            .await?,
        );
    }

    let status = if results.iter().any(|r| r.created) {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(results)))
}
