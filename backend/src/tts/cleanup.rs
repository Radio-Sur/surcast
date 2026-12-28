//! Deletes speech nobody needs any more: synthesized audio, and templates that
//! were written for one block.
use std::collections::HashSet;
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use sqlx::PgPool;

use super::TtsService;
use crate::errors::{AppError, DbResult};

/// A clip file is written before its row; younger files may be in progress.
const ORPHAN_AGE: Duration = Duration::from_secs(10 * 60);

/// Removes clips that played, or were last used, longer ago than the
/// retention time, and files without a clip. Clips of queued blocks stay.
pub async fn cleanup_clips(db: &PgPool, service: &TtsService) -> Result<(), AppError> {
    // A clip that played before but was rendered again lately is about to be
    // reused, hence GREATEST. Unplayed ones get at least a day to be needed.
    let expired: Vec<String> = sqlx::query_scalar(
        "DELETE FROM tts_clips c USING tts_settings s
         WHERE NOT EXISTS (SELECT 1 FROM tts_blocks b WHERE b.clip_id = c.id)
           AND CASE WHEN c.played_at IS NULL
                    THEN c.last_used_at < NOW() - make_interval(hours => GREATEST(s.retention_hours, 24))
                    ELSE GREATEST(c.played_at, c.last_used_at) < NOW() - make_interval(hours => s.retention_hours)
               END
         RETURNING c.file_path",
    )
    .fetch_all(db)
    .await
    .db_error("failed to delete expired TTS clips")?;
    for path in &expired {
        remove_file(Path::new(path)).await;
    }

    let clips_dir = service.clips_dir();
    let old_files = match old_files(&clips_dir).await {
        Ok(files) if files.is_empty() => return Ok(()),
        Ok(files) => files,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            tracing::warn!(dir = %clips_dir.display(), %error, "failed to list TTS clips");
            return Ok(());
        }
    };
    let paths: Vec<String> = sqlx::query_scalar("SELECT file_path FROM tts_clips")
        .fetch_all(db)
        .await
        .db_error("failed to list TTS clips")?;
    let known: HashSet<_> = paths.iter().filter_map(|path| Path::new(path).file_name()).collect();
    for name in old_files.iter().filter(|name| !known.contains(name.as_os_str())) {
        remove_file(&clips_dir.join(name)).await;
    }
    Ok(())
}

/// Removes the templates of one-off blocks that have left their queue.
pub async fn cleanup_one_off_templates(db: &PgPool) -> Result<(), AppError> {
    sqlx::query("DELETE FROM tts_templates t WHERE t.one_off AND NOT EXISTS (SELECT 1 FROM tts_blocks b WHERE b.template_id = t.id)")
        .execute(db)
        .await
        .db_error("failed to delete one-off TTS templates")?;
    Ok(())
}

async fn old_files(dir: &Path) -> std::io::Result<Vec<OsString>> {
    let mut entries = tokio::fs::read_dir(dir).await?;
    let mut names = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        let Ok(metadata) = entry.metadata().await else {
            continue;
        };
        let age = metadata.modified()?.elapsed().unwrap_or_default();
        if metadata.is_file() && age > ORPHAN_AGE {
            names.push(entry.file_name());
        }
    }
    Ok(names)
}

async fn remove_file(path: &Path) {
    if let Err(error) = tokio::fs::remove_file(path).await {
        if error.kind() != ErrorKind::NotFound {
            tracing::warn!(path = %path.display(), %error, "failed to delete TTS clip");
        }
    }
}
