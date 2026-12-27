use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::{Multipart, Path, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use super::assign::{assign_song_to_stations, assignable_stations};
use super::upload_helper::{expand_files, UploadEntry};
use crate::auth::middleware::AuthUser;
use crate::auth::permissions::Access;
use crate::config::Config;
use crate::errors::{AppError, DbResult};
use crate::songs::import::{
    discard_upload, import_song_file, store_upload_bytes, DuplicateInfo, ImportOrigin, ImportOutcome, ImportRequest,
};

#[derive(Serialize)]
pub struct UploadJobCreated {
    pub job_id: Uuid,
}

/// A file that was not imported because its audio is known. Names the file, so
/// that it can be sent again alone.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefusedUpload {
    #[serde(flatten)]
    pub duplicate: DuplicateInfo,
    /// Which `file` of the request it is or was in, counted from 0.
    #[serde(default)]
    pub file_index: usize,
    /// Its path in the archive, for `zip_entries`.
    #[serde(default)]
    pub zip_entry: Option<String>,
}

#[derive(Serialize)]
pub struct UploadJobStatus {
    pub id: Uuid,
    pub status: String,
    pub total: i32,
    pub processed: i32,
    pub failed: i32,
    pub skipped: i32,
    pub current_file: Option<String>,
    pub error: Option<String>,
    pub error_code: Option<&'static str>,
    pub song_ids: Vec<Uuid>,
    pub duplicates: Vec<RefusedUpload>,
}

pub async fn start_upload(
    Extension(auth_user): Extension<AuthUser>,
    Extension(access): Extension<Arc<Access>>,
    State(db): State<PgPool>,
    State(config): State<Config>,
    mut multipart: Multipart,
) -> Result<(StatusCode, Json<UploadJobCreated>), AppError> {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut assign_to_all = false;
    let mut allow_duplicate = false;
    let mut station_ids: Vec<Uuid> = Vec::new();
    let mut zip_entries: Option<HashSet<String>> = None;
    let mut title_override: Option<String> = None;
    let mut artist_override: Option<String> = None;
    let mut album_override: Option<String> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::bad_request(format!("Invalid multipart: {e}")))?
    {
        match field.name().unwrap_or("") {
            "file" => {
                let name = field.file_name().unwrap_or("unknown").to_string();
                let bytes = field
                    .bytes()
                    .await
                    .map_err(|e| AppError::bad_request(format!("Failed to read file: {e}")))?
                    .to_vec();
                files.push((name, bytes));
            }
            "title" => title_override = Some(field.text().await.unwrap_or_default()),
            "artist" => artist_override = Some(field.text().await.unwrap_or_default()),
            "album" => album_override = Some(field.text().await.unwrap_or_default()),
            "assign_to_all" => assign_to_all = field.text().await.unwrap_or_default() == "true",
            "allow_duplicate" => allow_duplicate = field.text().await.unwrap_or_default() == "true",
            "station_ids" => {
                let text = field.text().await.unwrap_or_default();
                if !text.is_empty() {
                    station_ids =
                        serde_json::from_str(&text).map_err(|e| AppError::bad_request(format!("Invalid station_ids JSON: {e}")))?;
                }
            }
            "zip_entries" => {
                let text = field.text().await.unwrap_or_default();
                zip_entries =
                    Some(serde_json::from_str(&text).map_err(|e| AppError::bad_request(format!("Invalid zip_entries JSON: {e}")))?);
            }
            _ => {}
        }
    }

    if files.is_empty() {
        return Err(AppError::bad_request("No files provided".into()));
    }

    let entries = tokio::task::spawn_blocking(move || expand_files(files, zip_entries.as_ref()))
        .await
        .map_err(|e| AppError::internal(format!("Archive task failed: {e}")))??;

    if entries.is_empty() {
        return Err(AppError::bad_request("No audio files found".into()));
    }

    let station_ids = assignable_stations(&db, &access, station_ids, assign_to_all).await?;

    let single_meta = if single_override(entries.len(), &title_override, &artist_override, &album_override) {
        Some((title_override, artist_override, album_override))
    } else {
        None
    };

    let job_id = create_job(&db, auth_user.id, entries.len() as i32).await?;

    tokio::spawn(run_job(
        db.clone(),
        config.clone(),
        job_id,
        auth_user.id,
        entries,
        station_ids,
        single_meta,
        allow_duplicate,
    ));

    Ok((StatusCode::ACCEPTED, Json(UploadJobCreated { job_id })))
}

/// Manual title/artist/album overrides only apply when a single entry is
/// uploaded; for a batch each file keeps its own tag-derived metadata.
fn single_override(count: usize, title: &Option<String>, artist: &Option<String>, album: &Option<String>) -> bool {
    count == 1 && (title.is_some() || artist.is_some() || album.is_some())
}

pub async fn get_upload_job(
    Extension(auth_user): Extension<AuthUser>,
    State(db): State<PgPool>,
    Path(job_id): Path<Uuid>,
) -> Result<Json<UploadJobStatus>, AppError> {
    let row = sqlx::query_as::<
        _,
        (
            Uuid,
            Uuid,
            String,
            i32,
            i32,
            i32,
            i32,
            Option<String>,
            Option<String>,
            Option<serde_json::Value>,
            Option<serde_json::Value>,
        ),
    >(
        "SELECT id, user_id, status, total, processed, failed, skipped, current_file, error, song_ids, duplicates
         FROM upload_jobs WHERE id = $1",
    )
    .bind(job_id)
    .fetch_optional(&db)
    .await
    .db_error("failed to query upload job")?;

    let Some((id, owner_id, status, total, processed, failed, skipped, current_file, error, song_ids, duplicates)) = row else {
        return Err(AppError::not_found("Upload job not found".into()));
    };

    if owner_id != auth_user.id {
        return Err(AppError::not_found("Upload job not found".into()));
    }

    let song_ids: Vec<Uuid> = song_ids.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    let duplicates: Vec<RefusedUpload> = duplicates.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();

    Ok(Json(UploadJobStatus {
        id,
        status,
        total,
        processed,
        failed,
        skipped,
        current_file,
        error_code: error.as_ref().map(|_| "UPLOAD_FAILED"),
        error,
        song_ids,
        duplicates,
    }))
}

async fn create_job(db: &PgPool, user_id: Uuid, total: i32) -> Result<Uuid, AppError> {
    sqlx::query_scalar::<_, Uuid>("INSERT INTO upload_jobs (user_id, total) VALUES ($1, $2) RETURNING id")
        .bind(user_id)
        .bind(total)
        .fetch_one(db)
        .await
        .db_error("failed to create upload job")
}

async fn set_current_file(db: &PgPool, job_id: Uuid, name: &str) {
    let _ = sqlx::query("UPDATE upload_jobs SET current_file = $1, updated_at = now() WHERE id = $2")
        .bind(name)
        .bind(job_id)
        .execute(db)
        .await;
}

async fn update_progress(db: &PgPool, job_id: Uuid, processed: i32, failed: i32, skipped: i32) {
    let _ = sqlx::query("UPDATE upload_jobs SET processed = $1, failed = $2, skipped = $3, updated_at = now() WHERE id = $4")
        .bind(processed)
        .bind(failed)
        .bind(skipped)
        .bind(job_id)
        .execute(db)
        .await;
}

async fn finish_job(
    db: &PgPool,
    job_id: Uuid,
    status: &str,
    error: Option<&str>,
    song_ids: &[Uuid],
    duplicates: &[RefusedUpload],
    processed: i32,
    failed: i32,
    skipped: i32,
) {
    let ids = serde_json::to_string(song_ids).unwrap_or_else(|_| "[]".to_string());
    let dupes = serde_json::to_string(duplicates).unwrap_or_else(|_| "[]".to_string());
    let _ = sqlx::query(
        "UPDATE upload_jobs SET status = $1, error = $2, song_ids = $3::jsonb, duplicates = $4::jsonb, processed = $5, failed = $6, skipped = $7, current_file = NULL, updated_at = now() WHERE id = $8",
    )
    .bind(status)
    .bind(error)
    .bind(ids)
    .bind(dupes)
    .bind(processed)
    .bind(failed)
    .bind(skipped)
    .bind(job_id)
    .execute(db)
    .await;
}

async fn run_job(
    db: PgPool,
    config: Config,
    job_id: Uuid,
    user_id: Uuid,
    entries: Vec<UploadEntry>,
    station_ids: Vec<Uuid>,
    single_meta: Option<(Option<String>, Option<String>, Option<String>)>,
    allow_duplicate: bool,
) {
    let mut processed = 0i32;
    let mut failed = 0i32;
    let mut skipped = 0i32;
    let mut song_ids: Vec<Uuid> = Vec::new();
    let mut duplicates: Vec<RefusedUpload> = Vec::new();
    let mut last_error: Option<String> = None;

    let (title_override, artist_override, album_override) = single_meta.unwrap_or((None, None, None));

    for entry in entries {
        let original_name = entry.name;
        set_current_file(&db, job_id, &original_name).await;

        let stored = store_upload_bytes(&config.music_dir, &original_name, &entry.bytes).await;
        let upload = match stored {
            Ok(upload) => upload,
            Err(e) => {
                tracing::warn!(file = %original_name, "Song upload failed: {e}");
                failed += 1;
                if last_error.is_none() {
                    last_error = Some(e.to_string());
                }
                update_progress(&db, job_id, processed, failed, skipped).await;
                continue;
            }
        };

        match import_song_file(
            &db,
            &config.music_dir,
            &ImportRequest {
                relative_path: upload.relative_path.clone(),
                origin: ImportOrigin::Api,
                uploaded_by: Some(user_id),
                allow_duplicate,
                title_override: title_override.clone(),
                artist_override: artist_override.clone(),
                album_override: album_override.clone(),
                lastfm_api_key: config.lastfm_api_key.clone(),
            },
        )
        .await
        {
            Ok(ImportOutcome::Created { song_id }) => {
                if let Err(e) = assign_song_to_stations(&db, song_id, &station_ids).await {
                    tracing::warn!(song = %song_id, "failed to assign song after upload: {e}");
                }
                song_ids.push(song_id);
                processed += 1;
            }
            Ok(ImportOutcome::Duplicate { duplicate }) => {
                discard_upload(&db, &config.music_dir, &upload, &duplicate).await;
                if let Err(e) = assign_song_to_stations(&db, duplicate.song_id, &station_ids).await {
                    tracing::warn!(song = %duplicate.song_id, "failed to assign duplicate song after upload: {e}");
                }
                song_ids.push(duplicate.song_id);
                duplicates.push(RefusedUpload {
                    duplicate,
                    file_index: entry.file_index,
                    zip_entry: entry.is_archived.then_some(original_name),
                });
                skipped += 1;
            }
            Err(e) => {
                tracing::warn!(file = %original_name, "Song import failed: {e}");
                failed += 1;
                if last_error.is_none() {
                    last_error = Some(e.to_string());
                }
            }
        }

        update_progress(&db, job_id, processed, failed, skipped).await;
    }

    finish_job(
        &db,
        job_id,
        "done",
        last_error.as_deref(),
        &song_ids,
        &duplicates,
        processed,
        failed,
        skipped,
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn names(entries: &[UploadEntry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.name.as_str()).collect()
    }

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let cursor = std::io::Cursor::new(Vec::<u8>::new());
        let mut writer = zip::ZipWriter::new(cursor);
        let options = zip::write::SimpleFileOptions::default();
        for (name, data) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn expand_files_keeps_multiple_single_tracks() {
        let files = vec![
            ("a.mp3".to_string(), b"a".to_vec()),
            ("b.wav".to_string(), b"b".to_vec()),
            ("c.flac".to_string(), b"c".to_vec()),
            ("d.opus".to_string(), b"d".to_vec()),
        ];
        let entries = expand_files(files, None).unwrap();
        assert_eq!(names(&entries), ["a.mp3", "b.wav", "c.flac", "d.opus"]);
    }

    #[test]
    fn expand_files_skips_non_audio() {
        let files = vec![
            ("a.mp3".to_string(), b"a".to_vec()),
            ("notes.txt".to_string(), b"n".to_vec()),
            ("cover.jpg".to_string(), b"j".to_vec()),
            ("noext".to_string(), b"x".to_vec()),
        ];
        let entries = expand_files(files, None).unwrap();
        assert_eq!(names(&entries), ["a.mp3"]);
    }

    #[test]
    fn expand_files_mixes_zip_with_single_tracks() {
        let zip_bytes = make_zip(&[("inside/one.mp3", b"1"), ("two.flac", b"2"), ("doc.txt", b"d")]);
        let files = vec![("batch.zip".to_string(), zip_bytes), ("standalone.wav".to_string(), b"w".to_vec())];
        let entries = expand_files(files.clone(), None).unwrap();
        assert_eq!(names(&entries), ["inside/one.mp3", "two.flac", "standalone.wav"]);
        let places: Vec<_> = entries.iter().map(|entry| (entry.file_index, entry.is_archived)).collect();
        assert_eq!(places, [(0, true), (0, true), (1, false)]);

        // Only the named entries of archives; other files were chosen one by one.
        let wanted = HashSet::from(["two.flac".to_string()]);
        let entries = expand_files(files, Some(&wanted)).unwrap();
        assert_eq!(names(&entries), ["two.flac", "standalone.wav"]);
    }

    #[test]
    fn expand_files_empty_zip_yields_empty() {
        let zip_bytes = make_zip(&[("doc.txt", b"d")]);
        let files = vec![("empty.zip".to_string(), zip_bytes)];
        assert!(expand_files(files, None).unwrap().is_empty());
    }

    #[test]
    fn expand_files_rejects_broken_zip() {
        let files = vec![("broken.zip".to_string(), b"PK\x03\x04garbage".to_vec())];
        assert!(expand_files(files, None).is_err());
    }

    #[test]
    fn single_override_only_for_one_entry() {
        assert!(single_override(1, &Some("t".into()), &None, &None));
        assert!(single_override(1, &None, &Some("a".into()), &None));
        assert!(single_override(1, &None, &None, &Some("l".into())));
        assert!(!single_override(2, &Some("t".into()), &None, &None));
        assert!(!single_override(1, &None, &None, &None));
        assert!(!single_override(0, &Some("t".into()), &None, &None));
    }
}
