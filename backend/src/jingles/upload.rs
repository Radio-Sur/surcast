//! Files of jingles: `<JINGLES_DIR>/<station>/<jingle>.<extension>`.
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use axum::extract::multipart::Field;
use axum::extract::{Multipart, Path as UrlPath, State};
use axum::http::StatusCode;
use axum::Json;
use sqlx::PgPool;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use super::models::{Jingle, UploadFailure, UploadResponse};
use super::repository::{self, NewJingle};
use crate::api::AppState;
use crate::blocks::models::MAX_NAME_CHARS;
use crate::blocks::{find_station, sync_station};
use crate::errors::AppError;
use crate::songs::analysis::analyze_clip;
use crate::songs::handlers::{is_audio_file, mime_from_ext};

const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;

/// A file nothing in the database refers to yet. Deleted when dropped.
struct Unstored {
    path: PathBuf,
    stored: bool,
}

impl Drop for Unstored {
    fn drop(&mut self) {
        if !self.stored {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn write_error(error: std::io::Error) -> AppError {
    AppError::internal(format!("Failed to store a jingle: {error}"))
}

fn invalid_multipart(error: axum::extract::multipart::MultipartError) -> AppError {
    AppError::bad_request(format!("Invalid multipart: {error}"))
}

pub async fn upload_jingles(
    State(state): State<AppState>,
    UrlPath((station, set_id)): UrlPath<(String, Uuid)>,
    multipart: Multipart,
) -> Result<(StatusCode, Json<UploadResponse>), AppError> {
    let station_id = find_station(&state.db, &station).await?;
    repository::find_set(&state.db, station_id, set_id).await?;
    let response = store_files(&state, station_id, set_id, multipart).await?;
    Ok((StatusCode::CREATED, Json(response)))
}

/// Adds the uploaded files to a set, which may belong to a campaign.
pub(crate) async fn store_files(
    state: &AppState,
    station_id: Uuid,
    set_id: Uuid,
    mut multipart: Multipart,
) -> Result<UploadResponse, AppError> {
    let folder = Path::new(&state.config.jingles_dir).join(station_id.to_string());
    tokio::fs::create_dir_all(&folder).await.map_err(write_error)?;

    let mut response = UploadResponse {
        jingles: Vec::new(),
        errors: Vec::new(),
    };
    while let Some(mut field) = multipart.next_field().await.map_err(invalid_multipart)? {
        if field.name() != Some("file") {
            continue;
        }
        let file_name = field.file_name().unwrap_or_default().to_owned();
        let failure = if !is_audio_file(&file_name) {
            Some(UploadFailure {
                file_name,
                code: "JINGLE_FILE_INVALID",
            })
        } else if let Some((id, file, bytes)) = receive(&folder, &file_name, &mut field).await? {
            // In a task, so that a lost connection cannot separate the file
            // from its row.
            let stored = tokio::spawn(store(state.db.clone(), station_id, set_id, id, file, file_name.clone(), bytes))
                .await
                .map_err(|_| AppError::internal("Storing a jingle failed".into()))??;
            match stored {
                Some(jingle) => {
                    response.jingles.push(jingle);
                    None
                }
                None => Some(UploadFailure {
                    file_name,
                    code: "JINGLE_FILE_INVALID",
                }),
            }
        } else {
            Some(UploadFailure {
                file_name,
                code: "JINGLE_FILE_TOO_LARGE",
            })
        };
        response.errors.extend(failure);
    }
    if response.jingles.is_empty() && response.errors.is_empty() {
        return Err(AppError::bad_request("No file provided".into()));
    }
    Ok(response)
}

/// Writes one uploaded file to disk. `None` when it is too large; the rest of
/// it is skipped, because other files may follow.
async fn receive(folder: &Path, file_name: &str, field: &mut Field<'_>) -> Result<Option<(Uuid, Unstored, u64)>, AppError> {
    let id = Uuid::new_v4();
    let extension = file_name.rsplit('.').next().unwrap_or_default().to_lowercase();
    let file = Unstored {
        path: folder.join(format!("{id}.{extension}")),
        stored: false,
    };
    let mut output = tokio::fs::File::create(&file.path).await.map_err(write_error)?;
    let mut bytes = 0;
    while let Some(chunk) = field.chunk().await.map_err(invalid_multipart)? {
        bytes += chunk.len() as u64;
        if bytes <= MAX_FILE_BYTES {
            output.write_all(&chunk).await.map_err(write_error)?;
        }
    }
    output.flush().await.map_err(write_error)?;
    Ok((bytes <= MAX_FILE_BYTES).then_some((id, file, bytes)))
}

/// `None` when the file cannot be played.
async fn store(
    db: PgPool,
    station_id: Uuid,
    set_id: Uuid,
    id: Uuid,
    mut file: Unstored,
    file_name: String,
    bytes: u64,
) -> Result<Option<Jingle>, AppError> {
    let Some(clip) = analyze_clip(&file.path).await else {
        return Ok(None);
    };
    let jingle = NewJingle {
        id,
        name: display_name(&file_name),
        file_path: file.path.to_string_lossy().into_owned(),
        file_size: bytes as i64,
        mime_type: mime_from_ext(&file_name),
        duration_ms: (clip.duration * 1000.0).round() as i32,
        cue_in: clip.cue_in,
        cue_out: clip.cue_out.unwrap_or(0.0),
        loudness: clip.loudness,
        true_peak_db: clip.true_peak_db,
    };
    let jingle = repository::insert_jingle(&db, station_id, set_id, &jingle).await?;
    file.stored = true;
    Ok(Some(jingle))
}

/// The file name without its extension and without what PostgreSQL or a list
/// cannot show.
fn display_name(file_name: &str) -> String {
    let stem = file_name.rsplit_once('.').map_or(file_name, |(stem, _)| stem);
    let name: String = stem.chars().filter(|c| !c.is_control()).take(MAX_NAME_CHARS).collect();
    match name.trim() {
        "" => "Jingle".into(),
        name => name.into(),
    }
}

/// Shows playback the queue without the deleted jingles, then deletes their
/// files. One that is on air has its file open and plays on. Runs to the end
/// even when the client is gone.
pub(crate) async fn finish_deletion(state: AppState, station_id: Uuid, files: Vec<PathBuf>) -> Result<(), AppError> {
    tokio::spawn(async move {
        let synced = sync_station(&state, station_id).await;
        for file in files {
            if let Err(error) = tokio::fs::remove_file(&file).await {
                if error.kind() != ErrorKind::NotFound {
                    tracing::warn!(file = %file.display(), %error, "failed to delete a jingle");
                }
            }
        }
        synced
    })
    .await
    .map_err(|_| AppError::internal("Deleting jingles failed".into()))?
}

/// Deletes the files of a station that no longer exists.
pub(crate) async fn delete_station_jingles(jingles_dir: &Path, station_id: Uuid) {
    let folder = jingles_dir.join(station_id.to_string());
    if let Err(error) = tokio::fs::remove_dir_all(&folder).await {
        if error.kind() != ErrorKind::NotFound {
            tracing::warn!(folder = %folder.display(), %error, "failed to delete the jingles of a station");
        }
    }
}
