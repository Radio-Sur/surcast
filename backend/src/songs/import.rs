use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::errors::AppError;
use crate::songs::analysis::discover_media;
use crate::songs::artist_lists;
use crate::songs::handlers::{is_audio_file, mime_from_ext, resolve_audio_path};
use crate::songs::models::SongOrigin;
use crate::songs::repository;
use crate::songs::upload::{enrich_from_external, resolve_song_metadata, sanitize_metadata};
use crate::util::normalize_lexically;

/// Held to add a song for a file that is there, and to delete a file no song
/// has: an upload may use the file of another one that is refused. The scanner
/// has [`LIBRARY_FILES`](crate::songs::tagging::LIBRARY_FILES) while it
/// imports, so that is taken first by whoever needs both.
pub(crate) static FILES_OF_SONGS: Mutex<()> = Mutex::const_new(());

/// How the song file reached the music directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportOrigin {
    Api,
    Directory,
}

impl ImportOrigin {
    fn song_origin(self) -> SongOrigin {
        match self {
            Self::Api => SongOrigin::Api,
            Self::Directory => SongOrigin::Directory,
        }
    }
}

/// Everything the importer needs. The file must already exist on disk at
/// `music_dir/relative_path` (written by the API upload or dropped in
/// manually, e.g. over FTP). Tags and the filename are never modified.
pub struct ImportRequest {
    pub relative_path: String,
    pub origin: ImportOrigin,
    pub uploaded_by: Option<Uuid>,
    /// When false (default), an already-known audio hash stops the import
    /// with [`ImportOutcome::Duplicate`] instead of inserting a second row.
    pub allow_duplicate: bool,
    pub title_override: Option<String>,
    pub artist_override: Option<String>,
    pub album_override: Option<String>,
    pub lastfm_api_key: Option<String>,
}

/// Info about the already-known song blocking a duplicate import. Shown to
/// the user (panel notification) or returned to API callers so they can
/// confirm with `allow_duplicate`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplicateInfo {
    pub song_id: Uuid,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub artists: Vec<String>,
    pub file_path: String,
}

pub enum ImportOutcome {
    Created { song_id: Uuid },
    Duplicate { duplicate: DuplicateInfo },
}

/// Resolves a library-relative path against the music directory. Rejects
/// absolute paths and anything escaping the directory (`..`).
pub fn resolve_music_path(music_dir: &str, relative_path: &str) -> Result<String, AppError> {
    crate::songs::files::resolve_library_path(music_dir, relative_path).map(|path| path.to_string_lossy().into_owned())
}

/// Sanitizes one path component: no separators, no NUL, never `.`/`..`.
fn sanitize_component(component: &str) -> String {
    let cleaned: String = component.chars().filter(|c| *c != '\0' && *c != '/').collect();
    let cleaned = cleaned.trim().to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "untitled".to_string()
    } else if cleaned.len() > 200 {
        let mut end = 200;
        while !cleaned.is_char_boundary(end) {
            end -= 1;
        }
        cleaned[..end].to_string()
    } else {
        cleaned
    }
}

/// Turns a user-supplied name (multipart filename, ZIP entry) into a safe
/// library-relative path, preserving subfolders. Returns an error for
/// absolute paths and for names that sanitize down to nothing useful.
pub fn sanitize_relative_path(name: &str) -> Result<String, AppError> {
    let path = PathBuf::from(name);
    if path.is_absolute() {
        return Err(AppError::bad_request(format!("Absolute paths are not allowed: {name}")));
    }
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(sanitize_component(&part.to_string_lossy())),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(AppError::bad_request(format!("Invalid path in upload name: {name}")));
            }
        }
    }
    if parts.is_empty() {
        return Err(AppError::bad_request(format!("Invalid upload name: {name}")));
    }
    Ok(parts.join("/"))
}

/// Where the bytes of an upload are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredUpload {
    pub relative_path: String,
    /// False when an identical file was there before.
    pub is_new: bool,
}

/// Writes upload bytes into the music directory under the original name
/// (subfolders preserved). On a name collision with *different* content a
/// ` (2)`-style counter is appended; identical content reuses the path so
/// the importer can report the duplicate instead of writing twice.
pub async fn store_upload_bytes(music_dir: &str, original_name: &str, bytes: &[u8]) -> Result<StoredUpload, AppError> {
    let relative = sanitize_relative_path(original_name)?;
    let new_hash = hex::encode(Sha256::digest(bytes));

    let mut candidate = relative.clone();
    let mut counter = 1u32;
    loop {
        let full = resolve_music_path(music_dir, &candidate)?;
        if let Some(parent) = PathBuf::from(&full).parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| AppError::internal(format!("Failed to prepare music directory: {e}")))?;
        }
        match tokio::fs::OpenOptions::new().write(true).create_new(true).open(&full).await {
            Ok(mut file) => {
                use tokio::io::AsyncWriteExt;
                let written = async {
                    file.write_all(bytes).await?;
                    file.flush().await
                }
                .await;
                if let Err(error) = written {
                    if let Err(cleanup) = tokio::fs::remove_file(&full).await {
                        tracing::error!(%cleanup, %full, "failed to remove incomplete upload");
                    }
                    return Err(AppError::internal(format!("Failed to save uploaded file: {error}")));
                }
                return Ok(StoredUpload {
                    relative_path: candidate,
                    is_new: true,
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if sha256_file(&full).await? == new_hash {
                    return Ok(StoredUpload {
                        relative_path: candidate,
                        is_new: false,
                    });
                }
                counter += 1;
                if counter > 10_000 {
                    return Err(AppError::internal("Too many files with the same name".into()));
                }
                candidate = suffixed_name(&relative, counter);
            }
            Err(error) => return Err(AppError::internal(format!("Failed to save uploaded file: {error}"))),
        }
    }
}

/// Deletes the file of an upload that was refused because `known` has the same
/// audio. A failure is only logged: the upload was answered correctly.
pub(crate) async fn discard_upload(db: &PgPool, music_dir: &str, upload: &StoredUpload, known: &DuplicateInfo) {
    let discarded = async {
        let _turn = FILES_OF_SONGS.lock().await;
        // This is the only copy when the known song was deleted meanwhile, its
        // file being next, or when its file is gone. The next scan takes it.
        let known = repository::find_song_by_id(db, known.song_id).await?;
        let is_spare = match known {
            Some(known) if upload.is_new => tokio::fs::try_exists(resolve_audio_path(music_dir, &known.file_path))
                .await
                .unwrap_or(false),
            _ => false,
        };
        // The same file may have been uploaded twice at the same moment, and
        // the other request was faster with the song.
        if is_spare {
            delete_if_unused(db, music_dir, &upload.relative_path).await?;
        }
        Ok::<_, AppError>(())
    };
    if let Err(error) = discarded.await {
        tracing::warn!(path = %upload.relative_path, %error, "a refused upload stays in the music directory");
    }
}

/// Deletes a file unless a song plays it. Returns false if one does.
pub(crate) async fn delete_unused_file(db: &PgPool, music_dir: &str, file_path: &str) -> Result<bool, AppError> {
    let _turn = FILES_OF_SONGS.lock().await;
    delete_if_unused(db, music_dir, file_path).await
}

/// [`delete_unused_file`] for a caller that has [`FILES_OF_SONGS`].
async fn delete_if_unused(db: &PgPool, music_dir: &str, file_path: &str) -> Result<bool, AppError> {
    let target = canonical_path(music_dir, file_path).await;
    // Old libraries have absolute paths, too, so the texts may differ.
    let file_name = file_path.rsplit('/').next().unwrap_or(file_path);
    for path in repository::find_paths_with_file_name(db, file_name).await? {
        if canonical_path(music_dir, &path).await == target {
            return Ok(false);
        }
    }
    match tokio::fs::remove_file(path_to_delete(music_dir, file_path).await?).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(AppError::internal(format!("Failed to delete audio file: {error}")))
        }
        _ => Ok(true),
    }
}

/// Like [`resolve_music_path`], but also takes the absolute paths of old
/// libraries, as long as they lead into the music directory.
async fn path_to_delete(music_dir: &str, file_path: &str) -> Result<String, AppError> {
    let path = Path::new(file_path);
    if let (true, Some(folder), Some(name)) = (path.is_absolute(), path.parent(), path.file_name()) {
        let folder = tokio::fs::canonicalize(folder).await;
        let library = tokio::fs::canonicalize(music_dir).await;
        if let (Ok(folder), Ok(library)) = (folder, library) {
            if let Ok(inside) = folder.strip_prefix(&library) {
                return resolve_music_path(music_dir, &inside.join(name).to_string_lossy());
            }
        }
    }
    resolve_music_path(music_dir, file_path)
}

/// The one path of a file, however a song names it.
async fn canonical_path(music_dir: &str, file_path: &str) -> PathBuf {
    let path = resolve_audio_path(music_dir, file_path);
    // Fails for files that are gone.
    let canonical = tokio::fs::canonicalize(&path).await;
    canonical.unwrap_or_else(|_| normalize_lexically(Path::new(&path)))
}

pub(crate) fn suffixed_name(relative: &str, counter: u32) -> String {
    match relative.rfind('.') {
        Some(dot) if dot > 0 => format!("{} ({}).{}", &relative[..dot], counter, &relative[dot + 1..]),
        _ => format!("{relative} ({counter})"),
    }
}

/// Streams a file through SHA-256 without loading it into memory.
pub async fn sha256_file(absolute_path: &str) -> Result<String, AppError> {
    let path = absolute_path.to_string();
    tokio::task::spawn_blocking(move || sha256_blocking(Path::new(&path)))
        .await
        .map_err(|e| AppError::internal(format!("Hash task failed: {e}")))?
        .map_err(|e| AppError::internal(format!("Failed to hash file: {e}")))
}

pub(crate) fn sha256_blocking(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(hex::encode(hasher.finalize()));
        }
        hasher.update(&buf[..n]);
    }
}

/// Imports one file that already sits in the music directory. Never touches
/// tags or the filename; never runs autocue analysis (that happens when the
/// song reaches a station queue).
pub async fn import_song_file(db: &PgPool, music_dir: &str, req: &ImportRequest) -> Result<ImportOutcome, AppError> {
    if !is_audio_file(&req.relative_path) {
        return Err(AppError::bad_request(format!("Not an audio file: {}", req.relative_path)));
    }
    let audio_full_path = resolve_music_path(music_dir, &req.relative_path)?;
    let metadata = tokio::fs::metadata(&audio_full_path)
        .await
        .map_err(|e| AppError::not_found(format!("Song file not found on disk: {e}")))?;
    if !metadata.is_file() {
        return Err(AppError::bad_request(format!("Not a file: {}", req.relative_path)));
    }
    let file_size = metadata.len() as i64;

    let audio_hash = sha256_file(&audio_full_path).await?;
    if !req.allow_duplicate {
        if let Some(existing) = repository::find_song_by_audio_hash(db, &audio_hash).await? {
            return Ok(ImportOutcome::Duplicate {
                duplicate: DuplicateInfo {
                    song_id: existing.id,
                    artists: existing.artist_list(),
                    title: existing.title,
                    artist: existing.artist,
                    file_path: existing.file_path,
                },
            });
        }
    }

    let file_name = PathBuf::from(&req.relative_path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| req.relative_path.clone());

    let discovered = discover_media(&audio_full_path).await;
    let resolved = resolve_song_metadata(
        &file_name,
        req.title_override.as_deref(),
        req.artist_override.as_deref(),
        req.album_override.as_deref(),
        &discovered,
    );
    let resolved = if let Some(api_key) = req.lastfm_api_key.as_deref() {
        enrich_from_external(api_key, &resolved).await
    } else {
        resolved
    };
    let resolved = sanitize_metadata(resolved);
    let has_cover = discovered.cover_data.is_some();

    let duration = discovered.duration.unwrap_or(1).max(1);
    let mime = mime_from_ext(&req.relative_path).to_string();
    let song_id = Uuid::new_v4();

    let _turn = FILES_OF_SONGS.lock().await;
    if !tokio::fs::try_exists(&audio_full_path).await.unwrap_or(false) {
        return Err(AppError::conflict(format!(
            "The file was deleted while it was imported: {}",
            req.relative_path
        )));
    }
    repository::insert_song_record(
        db,
        &repository::InsertSongParams {
            id: song_id,
            title: resolved.title,
            artist: resolved.artist,
            album: resolved.album,
            has_cover,
            file_path: req.relative_path.clone(),
            file_size,
            mime_type: mime,
            duration,
            uploaded_by: req.uploaded_by,
            origin: req.origin.song_origin().as_str().to_string(),
            audio_hash: Some(audio_hash),
            ..Default::default()
        },
    )
    .await?;
    // The song is there; the background job does this again.
    if let Err(error) = artist_lists::settle(db, Some(music_dir), song_id).await {
        tracing::warn!(%song_id, %error, "a new song has no list of artists yet");
    }

    Ok(ImportOutcome::Created { song_id })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_relative_path_keeps_subfolders() {
        assert_eq!(sanitize_relative_path("rock/ballads/song.mp3").unwrap(), "rock/ballads/song.mp3");
    }

    #[test]
    fn sanitize_relative_path_rejects_escape() {
        assert!(sanitize_relative_path("../evil.mp3").is_err());
        assert!(sanitize_relative_path("/absolute/song.mp3").is_err());
        assert!(sanitize_relative_path("ok/../../evil.mp3").is_err());
    }

    #[test]
    fn sanitize_relative_path_never_empty() {
        assert!(sanitize_relative_path("...").is_err() || !sanitize_relative_path("...").unwrap().is_empty());
        assert!(sanitize_relative_path("").is_err());
    }

    #[test]
    fn resolve_music_path_blocks_escape() {
        assert!(resolve_music_path("/music", "sub/song.mp3").is_ok());
        assert!(resolve_music_path("/music", "../evil.mp3").is_err());
        assert!(resolve_music_path("/music", "/etc/passwd").is_err());
    }

    #[test]
    fn suffixed_name_appends_counter_before_extension() {
        assert_eq!(suffixed_name("song.mp3", 2), "song (2).mp3");
        assert_eq!(suffixed_name("noext", 3), "noext (3)");
    }

    async fn insert_song(db: &PgPool, path: &str) -> Uuid {
        sqlx::query_scalar("INSERT INTO songs (title, file_path) VALUES ('Song', $1) RETURNING id")
            .bind(path)
            .fetch_one(db)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_refused_upload_and_another_one_do_not_race_for_a_file() {
        crate::test_db::run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let music_dir = dir.path().to_str().unwrap();
            std::fs::write(dir.path().join("known.mp3"), "audio").unwrap();
            let known = DuplicateInfo {
                song_id: insert_song(db, "known.mp3").await,
                title: String::new(),
                artist: String::new(),
                artists: Vec::new(),
                file_path: "known.mp3".into(),
            };
            let refused = store_upload_bytes(music_dir, "x.mp3", b"audio").await.unwrap();
            assert!(refused.is_new);
            let file = dir.path().join("x.mp3");
            let pause = std::time::Duration::from_millis(500);

            // Another upload adds its song for the file, and nobody deletes it
            // meanwhile.
            let turn = FILES_OF_SONGS.lock().await;
            let mut discard = std::pin::pin!(discard_upload(db, music_dir, &refused, &known));
            assert!(tokio::time::timeout(pause, &mut discard).await.is_err());
            insert_song(db, "x.mp3").await;
            drop(turn);
            discard.await;
            assert!(file.exists());

            sqlx::query("DELETE FROM songs WHERE file_path = 'x.mp3'")
                .execute(db)
                .await
                .unwrap();

            // The file of the known song goes meanwhile, so this is the last
            // copy.
            let turn = FILES_OF_SONGS.lock().await;
            let mut discard = std::pin::pin!(discard_upload(db, music_dir, &refused, &known));
            assert!(tokio::time::timeout(pause, &mut discard).await.is_err());
            std::fs::remove_file(dir.path().join("known.mp3")).unwrap();
            drop(turn);
            discard.await;
            assert!(file.exists());

            // The same when that song is deleted and its file is next.
            std::fs::write(dir.path().join("known.mp3"), "audio").unwrap();
            sqlx::query("DELETE FROM songs").execute(db).await.unwrap();
            discard_upload(db, music_dir, &refused, &known).await;
            assert!(file.exists());

            // The file is deleted before another upload adds its song for it.
            let request = ImportRequest {
                relative_path: "x.mp3".into(),
                origin: ImportOrigin::Api,
                uploaded_by: None,
                allow_duplicate: true,
                title_override: None,
                artist_override: None,
                album_override: None,
                lastfm_api_key: None,
            };
            let turn = FILES_OF_SONGS.lock().await;
            let mut import = std::pin::pin!(import_song_file(db, music_dir, &request));
            assert!(tokio::time::timeout(pause, &mut import).await.is_err());
            std::fs::remove_file(&file).unwrap();
            drop(turn);
            assert!(import.await.is_err());
            let songs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM songs").fetch_one(db).await.unwrap();
            assert_eq!(songs, 0, "a song without a file");
        })
        .await;
    }

    #[tokio::test]
    async fn a_file_stays_as_long_as_a_song_plays_it_under_any_path() {
        crate::test_db::run_with_test_db(async |db| {
            let db = &db.pool;
            let dir = tempfile::tempdir().unwrap();
            let music_dir = dir.path().to_str().unwrap();
            let file = dir.path().join("Album/x.mp3");
            std::fs::create_dir(dir.path().join("Album")).unwrap();
            std::fs::write(&file, "audio").unwrap();
            // The same name elsewhere is another file.
            std::fs::write(dir.path().join("x.mp3"), "other").unwrap();
            insert_song(db, "x.mp3").await;
            for path in [format!("{music_dir}/Album/x.mp3"), "Album/x.mp3".into(), "./Album//x.mp3".into()] {
                insert_song(db, &path).await;
                assert!(!delete_unused_file(db, music_dir, "Album/x.mp3").await.unwrap(), "{path}");
                assert!(file.exists(), "{path}");
                sqlx::query("DELETE FROM songs WHERE file_path = $1")
                    .bind(&path)
                    .execute(db)
                    .await
                    .unwrap();
            }
            assert!(delete_unused_file(db, music_dir, "Album/x.mp3").await.unwrap());
            assert!(!file.exists() && dir.path().join("x.mp3").exists());

            std::fs::write(&file, "audio").unwrap();
            assert!(delete_unused_file(db, music_dir, file.to_str().unwrap()).await.unwrap());
            assert!(!file.exists());
            let outside = tempfile::NamedTempFile::new().unwrap();
            assert!(delete_unused_file(db, music_dir, outside.path().to_str().unwrap()).await.is_err());
            assert!(outside.path().exists());
        })
        .await;
    }
}
