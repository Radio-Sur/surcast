//! Files of finished recordings: lookup, retention, and repair after a crash.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use super::recorder::publish;
use super::repository::{self, StoredRecording, PARTIAL_SUFFIX};
use crate::errors::AppError;

pub(crate) const INTERRUPTED: &str = "The server stopped during this recording";

/// Whether a stored error says so. Everything up to that moment was recovered.
pub(crate) fn is_interruption(error: Option<&str>) -> bool {
    error == Some(INTERRUPTED)
}

/// The absolute path of a recording, never outside `root`. `None` when the
/// file does not exist.
pub(super) async fn locate(root: &Path, relative: &str) -> std::io::Result<Option<PathBuf>> {
    let found = async {
        let root = tokio::fs::canonicalize(root).await?;
        let path = tokio::fs::canonicalize(root.join(relative)).await?;
        std::io::Result::Ok(path.starts_with(&root).then_some(path))
    };
    match found.await {
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        result => result,
    }
}

/// Deletes the file and forgets its path.
pub(super) async fn delete(db: &PgPool, root: &Path, broadcast_id: Uuid, relative: &str) -> Result<(), AppError> {
    delete_file(root, relative).await?;
    repository::clear_recording(db, broadcast_id).await
}

/// One that is gone already counts as deleted.
pub(crate) async fn delete_file(root: &Path, relative: &str) -> Result<(), AppError> {
    let deleted = match locate(root, relative).await {
        Ok(Some(path)) => tokio::fs::remove_file(path).await,
        Ok(None) => Ok(()),
        Err(error) => Err(error),
    };
    deleted.map_err(|error| {
        tracing::error!(recording = relative, %error, "failed to delete a recording");
        AppError::internal("Failed to delete a recording".into())
    })
}

/// Deletes recordings of broadcasts that ended more than `days` ago. 0 keeps
/// everything.
pub(crate) async fn prune_recordings(db: &PgPool, recordings_dir: &Path, days: i32) -> Result<(), AppError> {
    if days <= 0 {
        return Ok(());
    }
    for (broadcast_id, path) in repository::find_expired_recordings(db, days).await? {
        // Logged already; the others are still worth deleting.
        let _ = delete(db, recordings_dir, broadcast_id, &path).await;
    }
    Ok(())
}

/// Deletes everything recorded for a station that no longer exists.
pub(crate) async fn delete_station_recordings(recordings_dir: &Path, station_id: Uuid) {
    let folder = recordings_dir.join(station_id.to_string());
    if let Err(error) = tokio::fs::remove_dir_all(&folder).await {
        if error.kind() != ErrorKind::NotFound {
            tracing::warn!(folder = %folder.display(), %error, "failed to delete the recordings of a station");
        }
    }
}

/// Closes the shows and their tracks a crash left open, and keeps what was
/// recorded. Must run before the first station starts.
pub(super) async fn recover(db: &PgPool, recordings_dir: &Path) -> Result<(), AppError> {
    for broadcast in repository::find_unfinished(db).await? {
        let mut last_write = None;
        if let (Some(partial), Some(format)) = (broadcast.recording_path, broadcast.recording_format) {
            match recover_file(recordings_dir, &partial).await {
                Ok(recovered) => {
                    let (path, bytes, modified) = recovered.map_or((None, 0, None), |file| (file.path, file.bytes, Some(file.modified)));
                    // The best guess of when the show ended.
                    last_write = modified;
                    let recording = StoredRecording {
                        path,
                        format,
                        bytes,
                        error: Some(INTERRUPTED.into()),
                        duration_ms: None,
                    };
                    repository::save_recording(db, broadcast.id, &recording).await?;
                }
                Err(error) => tracing::warn!(recording = partial, %error, "failed to recover a recording"),
            }
        }
        let ended_at = match last_write {
            Some(at) => at,
            None => repository::last_heard(db, broadcast.id).await?.unwrap_or_else(Utc::now),
        };
        repository::end_broadcast(db, broadcast.id, ended_at).await?;
        tracing::info!(broadcast_id = %broadcast.id, "closed a show interrupted by a server stop");
    }
    repository::end_abandoned_tracks(db).await
}

pub(crate) struct Recovered {
    pub path: Option<String>,
    pub bytes: i64,
    /// The last write.
    pub modified: DateTime<Utc>,
}

/// Completes what a crash left of a recording. `None` when there is no file.
pub(crate) async fn recover_file(root: &Path, partial: &str) -> std::io::Result<Option<Recovered>> {
    let name = partial.strip_suffix(PARTIAL_SUFFIX).unwrap_or(partial);
    // The crash may also have come between renaming and saving.
    for candidate in [partial, name] {
        let metadata = match tokio::fs::metadata(root.join(candidate)).await {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            result => result?,
        };
        let (path, bytes) = if candidate == partial {
            publish(root, partial).await?
        } else {
            (Some(name.to_owned()), metadata.len() as i64)
        };
        return Ok(Some(Recovered {
            path,
            bytes,
            modified: metadata.modified()?.into(),
        }));
    }
    Ok(None)
}
