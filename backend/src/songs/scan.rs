use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::errors::{AppError, DbResult};
use crate::songs::artist_lists;
use crate::songs::cover::read_embedded_cover;
use crate::songs::handlers::is_audio_file;
use crate::songs::import::{import_song_file, sha256_file, ImportOrigin, ImportOutcome, ImportRequest};
use crate::songs::repository;
use crate::songs::tagging::LIBRARY_FILES;
use crate::util::normalize_lexically;

/// Minimum seconds between two full scans; more frequent calls get a cached
/// `throttled` report instead of touching the disk again.
pub const SCAN_THROTTLE_SECS: i64 = 60;
/// Files modified more recently than this are still being written (e.g. an
/// FTP upload in progress) and are skipped until the next scan.
pub const SCAN_STABLE_SECS: u64 = 30;
/// Caps the one-time hash backfill of pre-existing rows per scan so the
/// first library open on a huge collection stays fast.
pub const BACKFILL_PER_SCAN: i64 = 100;

#[derive(Debug, Default, Serialize)]
pub struct ScanReport {
    pub throttled: bool,
    pub scanned_files: i64,
    pub added: i64,
    pub renamed: i64,
    pub reimported: i64,
    pub marked_missing: i64,
    pub restored: i64,
    pub skipped_duplicates: i64,
    pub backfilled: i64,
}

struct DiskFile {
    path: PathBuf,
    relative_path: String,
    size: i64,
    mtime: i64,
}

impl DiskFile {
    /// Whether it is still the file that was listed.
    async fn is_current(&self) -> bool {
        tokio::fs::symlink_metadata(&self.path)
            .await
            .is_ok_and(|metadata| (metadata.len() as i64, unix_mtime(&metadata)) == (self.size, self.mtime))
    }
}

pub(crate) fn unix_mtime(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Recursively lists audio files under the music directory. Symlinks are
/// never followed; hidden and temporary/partial files are ignored. Paths
/// come back relative to `music_dir` with `/` separators.
async fn list_disk_files(music_dir: &str) -> Result<Vec<DiskFile>, AppError> {
    let base = normalize_lexically(&PathBuf::from(music_dir));
    tokio::fs::create_dir_all(&base)
        .await
        .map_err(|e| AppError::internal(format!("Failed to prepare music directory: {e}")))?;

    let mut out = Vec::new();
    let mut stack = vec![base.clone()];
    while let Some(dir) = stack.pop() {
        let mut entries = tokio::fs::read_dir(&dir)
            .await
            .map_err(|e| AppError::internal(format!("Failed to list music directory: {e}")))?;
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|e| AppError::internal(format!("Failed to list music directory: {e}")))?
        {
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if file_name.starts_with('.') {
                continue;
            }
            let symlink_meta = tokio::fs::symlink_metadata(entry.path())
                .await
                .map_err(|e| AppError::internal(format!("Failed to stat library file: {e}")))?;
            if symlink_meta.file_type().is_symlink() {
                continue;
            }
            if symlink_meta.is_dir() {
                stack.push(entry.path());
                continue;
            }
            if !symlink_meta.is_file() || !is_audio_file(&file_name) {
                continue;
            }
            let lower = file_name.to_lowercase();
            if lower.ends_with(".part") || lower.ends_with(".tmp") || lower.ends_with(".crdownload") {
                continue;
            }
            let relative = entry
                .path()
                .strip_prefix(&base)
                .map_err(|_| AppError::internal("Library file escaped the music directory".into()))?
                .to_string_lossy()
                .replace('\\', "/");
            out.push(DiskFile {
                path: entry.path(),
                relative_path: relative,
                size: symlink_meta.len() as i64,
                mtime: unix_mtime(&symlink_meta),
            });
        }
    }
    Ok(out)
}

/// Taken by the scan that runs, whichever process it runs in.
const SCAN_LOCK: &str = "SELECT pg_try_advisory_xact_lock(hashtextextended('library_scan:' || current_schema(), 0))";

fn throttled() -> ScanReport {
    ScanReport {
        throttled: true,
        ..Default::default()
    }
}

/// Lazy library scan. Imports files dropped into the music directory
/// (FTP/manual copies), follows renames/moves by content hash, refreshes
/// changed files in place and flags deleted ones as missing. Never runs
/// autocue analysis — that happens when a song reaches a station queue.
/// Does nothing while another scan runs: both would import the same files.
pub async fn scan_library(db: &PgPool, music_dir: &str, lastfm_api_key: Option<&str>) -> Result<ScanReport, AppError> {
    // The transaction only holds the lock, so that it is released whatever
    // happens to this request.
    let mut lock = db.begin().await.db_error("failed to begin library scan")?;
    let is_free: bool = sqlx::query_scalar(SCAN_LOCK)
        .fetch_one(&mut *lock)
        .await
        .db_error("failed to lock the library for a scan")?;
    if !is_free {
        return Ok(throttled());
    }
    let report = scan_locked(db, music_dir, lastfm_api_key).await;
    // Otherwise the lock would outlive this call for a moment.
    lock.commit().await.db_error("failed to end library scan")?;
    report
}

async fn scan_locked(db: &PgPool, music_dir: &str, lastfm_api_key: Option<&str>) -> Result<ScanReport, AppError> {
    if let Some(last) = repository::get_last_scan_at(db).await? {
        let age = now_unix() - last.timestamp();
        if age < SCAN_THROTTLE_SECS {
            return Ok(throttled());
        }
    }

    let disk = list_disk_files(music_dir).await?;
    let report = take_over(db, music_dir, lastfm_api_key, &disk).await?;
    repository::set_last_scan_at(db).await?;
    Ok(report)
}

/// Brings the library in line with the files that were found. More of them may
/// have been added since.
async fn take_over(db: &PgPool, music_dir: &str, lastfm_api_key: Option<&str>, disk: &[DiskFile]) -> Result<ScanReport, AppError> {
    let mut report = ScanReport {
        scanned_files: disk.len() as i64,
        ..Default::default()
    };

    let known: HashMap<String, repository::LibraryFile> = repository::list_library_files(db)
        .await?
        .into_iter()
        .map(|row| (row.path.clone(), row))
        .collect();
    let seen_paths: HashSet<&str> = disk.iter().map(|file| file.relative_path.as_str()).collect();
    let stable_before = now_unix() - SCAN_STABLE_SECS as i64;

    for file in disk {
        // Tags may be written between two files. What was read of such a file
        // above is outdated and must not be saved; the next scan sees it.
        let _turn = LIBRARY_FILES.lock().await;
        if !file.is_current().await {
            continue;
        }
        match known.get(&file.relative_path) {
            // Known path, untouched: nothing to do (clears a stale missing
            // flag — the file is provably back).
            Some(row) if row.file_size == file.size && row.mtime == file.mtime => {
                if let Some(song_id) = row.song_id {
                    if let Some(song) = repository::find_song_by_id(db, song_id).await? {
                        if song.missing_since.is_some() {
                            repository::clear_song_missing(db, song_id).await?;
                            report.restored += 1;
                        }
                    }
                }
                repository::upsert_library_file(db, &file.relative_path, row.song_id, row.file_hash.clone(), file.size, file.mtime).await?;
            }
            // Same path, content changed (or first sight of a pre-existing
            // row): re-hash, then re-import in place or fix the tracking row.
            Some(row) => {
                if file.mtime > stable_before {
                    continue;
                }
                let full = crate::songs::import::resolve_music_path(music_dir, &file.relative_path)?;
                let hash = sha256_file(&full).await?;
                let song = match row.song_id {
                    Some(song_id) => repository::find_song_by_id(db, song_id).await?,
                    None => None,
                };
                // The song has another hash than its row when the server was
                // killed while tags were written. The file is either of them.
                let own = song.as_ref().filter(|song| song.file_path == file.relative_path);
                let is_in_library = own.is_some_and(|song| song.audio_hash.as_ref() == Some(&hash));
                if is_in_library || row.file_hash.as_ref() == Some(&hash) {
                    if own.is_some() && !is_in_library {
                        let rewritten = repository::RewrittenFile {
                            hash: hash.clone(),
                            size: file.size,
                            mtime: file.mtime,
                            has_cover: read_embedded_cover(full).await.is_some(),
                        };
                        let mut tx = db.begin().await.db_error("failed to begin following written tags")?;
                        repository::update_rewritten_file(&mut tx, &file.relative_path, &rewritten).await?;
                        tx.commit().await.db_error("failed to follow written tags")?;
                    }
                    repository::upsert_library_file(db, &file.relative_path, row.song_id, Some(hash), file.size, file.mtime).await?;
                    continue;
                }
                match song {
                    Some(song) => {
                        refresh_track(db, music_dir, lastfm_api_key, song.id, &file.relative_path, file.size).await?;
                        repository::upsert_library_file(db, &file.relative_path, Some(song.id), Some(hash), file.size, file.mtime).await?;
                        report.reimported += 1;
                    }
                    None => {
                        import_new_track(db, music_dir, lastfm_api_key, &file.relative_path, &mut report).await?;
                    }
                }
            }
            // Unknown path: brand-new file, or a rename/move/copy. Hash this
            // one file and match by content — the rest of the library is
            // never re-read.
            None => {
                if file.mtime > stable_before {
                    continue;
                }
                let full = crate::songs::import::resolve_music_path(music_dir, &file.relative_path)?;
                let hash = sha256_file(&full).await?;
                match repository::find_song_by_audio_hash(db, &hash).await? {
                    Some(song) if song.file_path != file.relative_path => {
                        // Rename/move when the old path is gone, a copy when
                        // it is still there.
                        if !seen_paths.contains(song.file_path.as_str()) {
                            repository::update_song_path(db, song.id, &file.relative_path, file.size).await?;
                            repository::delete_library_file(db, &song.file_path).await?;
                            repository::upsert_library_file(db, &file.relative_path, Some(song.id), Some(hash), file.size, file.mtime)
                                .await?;
                            report.renamed += 1;
                        } else {
                            repository::upsert_library_file(db, &file.relative_path, Some(song.id), Some(hash), file.size, file.mtime)
                                .await?;
                            report.skipped_duplicates += 1;
                        }
                    }
                    Some(song) => {
                        // Same path re-appeared (e.g. after a deletion flag).
                        repository::upsert_library_file(db, &file.relative_path, Some(song.id), Some(hash), file.size, file.mtime).await?;
                        if song.missing_since.is_some() {
                            repository::clear_song_missing(db, song.id).await?;
                            report.restored += 1;
                        }
                    }
                    None => {
                        import_new_track(db, music_dir, lastfm_api_key, &file.relative_path, &mut report).await?;
                    }
                }
            }
        }
    }

    // Tracked paths with no file on disk that were not consumed as rename
    // sources: deleted. The song row (and its history) stays, flagged.
    for (path, row) in &known {
        if seen_paths.contains(path.as_str()) {
            continue;
        }
        // A file that is being deleted is hidden, and comes back when the
        // database refuses.
        let _turn = LIBRARY_FILES.lock().await;
        if let Some(song_id) = row.song_id {
            // Only flag when the song's own path is gone (rename targets
            // were already handled above).
            if let Some(song) = repository::find_song_by_id(db, song_id).await? {
                if song.file_path == *path && song.missing_since.is_none() && !is_on_disk(music_dir, path).await {
                    repository::mark_song_missing(db, song_id).await?;
                    report.marked_missing += 1;
                }
                continue;
            }
        }
        repository::delete_library_file(db, path).await?;
    }

    // One-time backfill of content hashes for rows imported before hashing
    // existed (capped per scan). Needed so future renames match by content.
    report.backfilled = backfill_hashes(db, music_dir).await?;
    Ok(report)
}

/// An upload may have added the file after the folders were listed.
async fn is_on_disk(music_dir: &str, relative_path: &str) -> bool {
    let Ok(path) = crate::songs::import::resolve_music_path(music_dir, relative_path) else {
        return false;
    };
    tokio::fs::metadata(path).await.is_ok_and(|metadata| metadata.is_file())
}

async fn import_new_track(
    db: &PgPool,
    music_dir: &str,
    lastfm_api_key: Option<&str>,
    relative_path: &str,
    report: &mut ScanReport,
) -> Result<(), AppError> {
    let req = ImportRequest {
        relative_path: relative_path.to_string(),
        origin: ImportOrigin::Directory,
        uploaded_by: None,
        allow_duplicate: false,
        title_override: None,
        artist_override: None,
        album_override: None,
        lastfm_api_key: lastfm_api_key.map(str::to_string),
    };
    match import_song_file(db, music_dir, &req).await? {
        ImportOutcome::Created { song_id } => {
            let full = crate::songs::import::resolve_music_path(music_dir, relative_path)?;
            let meta = tokio::fs::metadata(&full)
                .await
                .map_err(|e| AppError::internal(format!("Failed to stat new song: {e}")))?;
            let hash = sha256_file(&full).await?;
            repository::upsert_library_file(db, relative_path, Some(song_id), Some(hash), meta.len() as i64, unix_mtime(&meta)).await?;
            report.added += 1;
        }
        ImportOutcome::Duplicate { duplicate } => {
            let full = crate::songs::import::resolve_music_path(music_dir, relative_path)?;
            let meta = tokio::fs::metadata(&full)
                .await
                .map_err(|e| AppError::internal(format!("Failed to stat new song: {e}")))?;
            let hash = sha256_file(&full).await?;
            repository::upsert_library_file(
                db,
                relative_path,
                Some(duplicate.song_id),
                Some(hash),
                meta.len() as i64,
                unix_mtime(&meta),
            )
            .await?;
            report.skipped_duplicates += 1;
        }
    }
    Ok(())
}

async fn refresh_track(
    db: &PgPool,
    music_dir: &str,
    lastfm_api_key: Option<&str>,
    song_id: Uuid,
    relative_path: &str,
    file_size: i64,
) -> Result<(), AppError> {
    use crate::songs::handlers::mime_from_ext;
    use crate::songs::upload::{enrich_from_external, resolve_song_metadata, sanitize_metadata};

    let full = crate::songs::import::resolve_music_path(music_dir, relative_path)?;
    let hash = sha256_file(&full).await?;
    let discovered = crate::songs::analysis::discover_media(&full).await;
    let file_name = relative_path.rsplit('/').next().unwrap_or(relative_path);
    let resolved = resolve_song_metadata(file_name, None, None, None, &discovered);
    let resolved = if let Some(api_key) = lastfm_api_key {
        enrich_from_external(api_key, &resolved).await
    } else {
        resolved
    };
    let resolved = sanitize_metadata(resolved);
    let has_cover = discovered.cover_data.is_some();

    repository::refresh_song_file(
        db,
        song_id,
        &resolved.title,
        &resolved.artist,
        &resolved.album,
        discovered.duration.unwrap_or(1).max(1),
        file_size,
        mime_from_ext(relative_path),
        Some(hash),
        has_cover,
    )
    .await?;
    artist_lists::settle(db, Some(music_dir), song_id).await
}

async fn backfill_hashes(db: &PgPool, music_dir: &str) -> Result<i64, AppError> {
    let rows: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, file_path FROM songs WHERE audio_hash IS NULL AND missing_since IS NULL LIMIT $1")
            .bind(BACKFILL_PER_SCAN)
            .fetch_all(db)
            .await
            .map_err(|e| AppError::internal(format!("Failed to list songs for hash backfill: {e}")))?;
    let mut done = 0i64;
    for (id, file_path) in rows {
        // Legacy rows either keep a bare UUID filename inside the music dir
        // or (rarely) an absolute path from the old escape hatch.
        let full = if PathBuf::from(&file_path).is_absolute() {
            file_path.clone()
        } else {
            match crate::songs::import::resolve_music_path(music_dir, &file_path) {
                Ok(p) => p,
                Err(_) => continue,
            }
        };
        if !tokio::fs::try_exists(&full).await.unwrap_or(false) {
            continue;
        }
        let Ok(hash) = sha256_file(&full).await else {
            continue;
        };
        sqlx::query("UPDATE songs SET audio_hash = $1 WHERE id = $2 AND audio_hash IS NULL")
            .bind(&hash)
            .bind(id)
            .execute(db)
            .await
            .map_err(|e| AppError::internal(format!("Failed to backfill song hash: {e}")))?;
        done += 1;
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file that is no longer being written.
    fn drop_file(music_dir: &std::path::Path, name: &str) {
        let path = music_dir.join(name);
        std::fs::write(&path, name).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - std::time::Duration::from_secs(300)).unwrap();
    }

    async fn songs(db: &PgPool) -> Vec<String> {
        sqlx::query_scalar("SELECT file_path FROM songs ORDER BY file_path")
            .fetch_all(db)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn only_one_scan_runs_at_a_time() {
        crate::test_db::run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let music_dir = dir.path().to_str().unwrap();
            for number in 0..5 {
                drop_file(dir.path(), &format!("{number}.mp3"));
            }

            // Another process is at it.
            let mut other = db.begin().await.unwrap();
            assert!(sqlx::query_scalar::<_, bool>(SCAN_LOCK).fetch_one(&mut *other).await.unwrap());
            let report = scan_library(db, music_dir, None).await.unwrap();
            assert!(report.throttled && report.added == 0);
            assert!(songs(db).await.is_empty());
            other.rollback().await.unwrap();

            let (first, second) = tokio::join!(scan_library(db, music_dir, None), scan_library(db, music_dir, None));
            let (first, second) = (first.unwrap(), second.unwrap());
            assert!(first.throttled != second.throttled, "{first:?} {second:?}");
            assert_eq!(first.added + second.added, 5);
            assert_eq!(songs(db).await, ["0.mp3", "1.mp3", "2.mp3", "3.mp3", "4.mp3"]);

            // The lock is free right after a scan.
            sqlx::query("DELETE FROM library_scan").execute(db).await.unwrap();
            drop_file(dir.path(), "5.mp3");
            let report = scan_library(db, music_dir, None).await.unwrap();
            assert_eq!((report.throttled, report.added), (false, 1));
        })
        .await;
    }

    #[tokio::test]
    async fn a_song_uploaded_during_a_scan_is_not_missing() {
        crate::test_db::run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let music_dir = dir.path().to_str().unwrap();
            let listed = list_disk_files(music_dir).await.unwrap();
            drop_file(dir.path(), "new.mp3");
            sqlx::query(
                "WITH song AS (INSERT INTO songs (title, file_path) VALUES ('New', 'new.mp3') RETURNING id)
                 INSERT INTO library_files (path, song_id) SELECT 'new.mp3', id FROM song",
            )
            .execute(db)
            .await
            .unwrap();
            let report = take_over(db, music_dir, None, &listed).await.unwrap();
            assert_eq!(report.marked_missing, 0);

            std::fs::remove_file(dir.path().join("new.mp3")).unwrap();
            let report = take_over(db, music_dir, None, &listed).await.unwrap();
            assert_eq!(report.marked_missing, 1);
        })
        .await;
    }
}
