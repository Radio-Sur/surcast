//! Filesystem browser and mutations for the music library.
//!
//! Folders are implicit: there is no folder table, only each file's relative
//! `path`. This module treats the music directory on disk as the source of
//! truth, which makes empty folders visible and lets the panel create, move
//! and delete them. Song rows and `library_files` entries are kept in sync on
//! mutations so the lazy scanner does not mistake them for external changes.

use std::collections::{HashMap, HashSet};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::errors::{AppError, DbResult};
use crate::songs::cover;
use crate::songs::handlers::is_audio_file;
use crate::songs::import::FILES_OF_SONGS;
use crate::songs::models::Song;
use crate::songs::repository;
use crate::songs::tagging::LIBRARY_FILES;
use crate::util::normalize_lexically;

const MAX_FOLDER_COVERS: usize = 4;
/// Upper bound on tag reads when a folder's songs all share the same art.
const MAX_COVER_SCAN: usize = 64;

#[derive(Debug, Clone, Copy)]
pub enum FileSort {
    Name,
    Size,
    Modified,
    Type,
}

impl FileSort {
    pub fn parse(value: Option<&str>) -> Self {
        match value.unwrap_or("name") {
            "size" => Self::Size,
            "modified" => Self::Modified,
            "type" => Self::Type,
            _ => Self::Name,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum SortOrder {
    Asc,
    Desc,
}

impl SortOrder {
    pub fn parse(value: Option<&str>) -> Self {
        match value.unwrap_or("asc") {
            "desc" => Self::Desc,
            _ => Self::Asc,
        }
    }
}

/// Song metadata attached to a library file.
#[derive(Debug, Serialize)]
pub struct FileSong {
    pub id: Uuid,
    pub title: String,
    pub artist: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration: i32,
    pub has_cover: bool,
    pub origin: String,
    pub missing_since: Option<chrono::DateTime<chrono::Utc>>,
}

impl From<&Song> for FileSong {
    fn from(song: &Song) -> Self {
        Self {
            id: song.id,
            title: song.title.clone(),
            artist: song.artist.clone(),
            artists: song.artist_list(),
            album: song.album.clone(),
            duration: song.duration,
            has_cover: song.has_cover,
            origin: song.origin.clone(),
            missing_since: song.missing_since,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct FolderEntry {
    pub name: String,
    pub path: String,
    /// Up to [`MAX_FOLDER_COVERS`] song ids whose embedded art is distinct and
    /// representative of this folder's contents (recursive).
    pub covers: Vec<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub size: i64,
    pub modified_at: Option<i64>,
    pub is_audio: bool,
    pub song: Option<FileSong>,
}

#[derive(Debug, Serialize)]
pub struct DirectoryListing {
    pub path: String,
    pub parent: Option<String>,
    pub folders: Vec<FolderEntry>,
    pub files: Vec<FileEntry>,
}

/// Validates a client-supplied library-relative path. Rejects absolute paths,
/// `..`, backslashes and NUL. Returns the normalized `a/b/c` form; the root is
/// the empty string.
pub fn validate_relative_path(rel: &str) -> Result<String, AppError> {
    if rel.contains('\0') || rel.contains('\\') {
        return Err(AppError::bad_request("Invalid path".into()));
    }
    if rel.starts_with('/') {
        return Err(AppError::bad_request("Absolute paths are not allowed".into()));
    }
    let mut parts = Vec::new();
    for part in rel.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err(AppError::bad_request("Path escapes the music directory".into())),
            _ => parts.push(part),
        }
    }
    Ok(parts.join("/"))
}

/// Resolves a validated relative path against the music directory. The root
/// (empty path) resolves to the music directory itself.
pub fn resolve_library_path(music_dir: &str, rel: &str) -> Result<PathBuf, AppError> {
    let rel = validate_relative_path(rel)?;
    let base = normalize_lexically(Path::new(music_dir));
    // shortcut: external writers must not swap directories during requests; use no-follow directory handles for hostile filesystem access.
    let mut current = base.clone();
    for component in Path::new(&rel).components() {
        current.push(component);
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(AppError::bad_request("Symlinks are not allowed in library paths".into()));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => return Err(AppError::internal(format!("Failed to inspect library path: {error}"))),
        }
    }
    let joined = if rel.is_empty() {
        base.clone()
    } else {
        normalize_lexically(&base.join(&rel))
    };
    if joined == base || joined.starts_with(&base) {
        Ok(joined)
    } else {
        Err(AppError::bad_request("Path escapes the music directory".into()))
    }
}

fn join_relative(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

fn parent_of(rel: &str) -> Option<String> {
    if rel.is_empty() {
        None
    } else if let Some((parent, _)) = rel.rsplit_once('/') {
        Some(parent.to_string())
    } else {
        Some(String::new())
    }
}

fn unix_mtime(metadata: &std::fs::Metadata) -> Option<i64> {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
}

/// Lists the immediate children of `path` (empty = library root). Audio files
/// get their song metadata attached. Symlinks and hidden entries are skipped,
/// matching the scanner.
pub async fn list_directory(
    db: &PgPool,
    music_dir: &str,
    path: &str,
    sort: FileSort,
    order: SortOrder,
) -> Result<DirectoryListing, AppError> {
    list_directory_scoped(db, music_dir, path, sort, order, None).await
}

async fn playlist_visible_songs(db: &PgPool) -> Result<Vec<Song>, AppError> {
    sqlx::query_as::<_, Song>(
        "SELECT s.* FROM songs s WHERE EXISTS (SELECT 1 FROM playlist_songs ps WHERE ps.song_id=s.id) ORDER BY s.file_path, s.id",
    )
    .fetch_all(db)
    .await
    .db_error("list playlist-visible files")
}

/// Demo browsing is an allowlist derived from its own playlists, not a view
/// of every file physically present in its library directory.
pub async fn list_playlist_directory(
    db: &PgPool,
    music_dir: &str,
    path: &str,
    sort: FileSort,
    order: SortOrder,
) -> Result<DirectoryListing, AppError> {
    let songs = playlist_visible_songs(db).await?;
    list_directory_scoped(db, music_dir, path, sort, order, Some(&songs)).await
}

pub async fn list_playlist_folders(db: &PgPool, music_dir: &str) -> Result<Vec<String>, AppError> {
    let songs = playlist_visible_songs(db).await?;
    let mut candidates = HashSet::new();
    for song in songs {
        let path = validate_relative_path(&song.file_path)?;
        if path.split('/').any(|part| part.starts_with('.')) {
            continue;
        }
        let mut parent = parent_of(&path);
        while let Some(path) = parent.filter(|path| !path.is_empty()) {
            parent = parent_of(&path);
            candidates.insert(path);
        }
    }
    let mut folders = Vec::new();
    for path in candidates {
        let absolute = resolve_library_path(music_dir, &path)?;
        if tokio::fs::symlink_metadata(absolute)
            .await
            .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink())
        {
            folders.push(path);
        }
    }
    folders.sort_by_cached_key(|path| path.to_lowercase());
    Ok(folders)
}

async fn list_directory_scoped(
    db: &PgPool,
    music_dir: &str,
    path: &str,
    sort: FileSort,
    order: SortOrder,
    visible_songs: Option<&[Song]>,
) -> Result<DirectoryListing, AppError> {
    let rel = validate_relative_path(path)?;
    let allowed_paths: Option<HashSet<&str>> = visible_songs.map(|songs| songs.iter().map(|song| song.file_path.as_str()).collect());
    if let Some(paths) = &allowed_paths {
        let prefix = format!("{rel}/");
        if !rel.is_empty() && !paths.iter().any(|path| path.starts_with(&prefix)) {
            return Err(AppError::not_found("Folder not found".into()));
        }
    }
    let dir = resolve_library_path(music_dir, &rel)?;
    let metadata = tokio::fs::symlink_metadata(&dir)
        .await
        .map_err(|_| AppError::not_found("Folder not found".into()))?;
    if !metadata.is_dir() {
        return Err(AppError::not_found("Folder not found".into()));
    }

    let mut folders = Vec::new();
    let mut files = Vec::new();
    let mut audio_paths = Vec::new();

    let mut entries = tokio::fs::read_dir(&dir)
        .await
        .map_err(|e| AppError::internal(format!("Failed to list folder: {e}")))?;
    while let Some(entry) = entries
        .next_entry()
        .await
        .map_err(|e| AppError::internal(format!("Failed to list folder: {e}")))?
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let entry_path = join_relative(&rel, &name);
        if let Some(paths) = &allowed_paths {
            let prefix = format!("{entry_path}/");
            if !paths.contains(entry_path.as_str()) && !paths.iter().any(|path| path.starts_with(&prefix)) {
                continue;
            }
        }
        let entry_meta = tokio::fs::symlink_metadata(entry.path())
            .await
            .map_err(|e| AppError::internal(format!("Failed to stat entry: {e}")))?;
        if entry_meta.file_type().is_symlink() {
            continue;
        }
        if entry_meta.is_dir() {
            folders.push(FolderEntry {
                name,
                path: entry_path,
                covers: Vec::new(),
            });
            continue;
        }
        if !entry_meta.is_file() {
            continue;
        }
        let is_audio = is_audio_file(&name);
        if is_audio {
            audio_paths.push(entry_path.clone());
        }
        files.push(FileEntry {
            name,
            path: entry_path,
            size: entry_meta.len() as i64,
            modified_at: unix_mtime(&entry_meta),
            is_audio,
            song: None,
        });
    }

    if !audio_paths.is_empty() {
        let loaded;
        let songs = if let Some(songs) = visible_songs {
            songs
        } else {
            loaded = repository::find_songs_by_paths(db, &audio_paths).await?;
            &loaded
        };
        let by_path: HashMap<&str, &Song> = songs.iter().map(|song| (song.file_path.as_str(), song)).collect();
        for file in &mut files {
            if let Some(song) = by_path.get(file.path.as_str()) {
                file.song = Some(FileSong::from(*song));
            }
        }
    }

    if let Some(songs) = visible_songs {
        // Do not reuse the unrestricted folder-cover cache: it could contain
        // IDs and artwork belonging to songs outside the demo playlists.
        for folder in &mut folders {
            let prefix = format!("{}/", folder.path);
            let candidates = songs
                .iter()
                .filter(|song| song.has_cover && song.file_path.starts_with(&prefix))
                .map(|song| (song.id, song.file_path.clone()))
                .collect();
            folder.covers = read_distinct_covers(music_dir, candidates).await?;
        }
    } else {
        attach_folder_covers(db, music_dir, &rel, &mut folders).await?;
    }

    folders.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.name.cmp(&b.name)));
    files.sort_by(|a, b| compare_files(a, b, sort, order));

    Ok(DirectoryListing {
        path: rel.clone(),
        parent: parent_of(&rel),
        folders,
        files,
    })
}

/// Fills in `covers` for every listed folder, using the cache when the songs
/// below the folder have not changed since it was written.
async fn attach_folder_covers(db: &PgPool, music_dir: &str, rel: &str, folders: &mut [FolderEntry]) -> Result<(), AppError> {
    if folders.is_empty() {
        return Ok(());
    }

    let signatures = repository::folder_cover_signatures(db, rel).await?;
    let signatures: HashMap<String, String> = signatures
        .into_iter()
        .map(|row| {
            (
                join_relative(rel, &row.folder),
                format!("{}:{}", row.song_count, row.max_updated_at.timestamp_millis()),
            )
        })
        .collect();

    let paths: Vec<String> = folders.iter().map(|folder| folder.path.clone()).collect();
    let cached = repository::find_folder_cover_cache(db, &paths).await?;
    let cached: HashMap<String, repository::FolderCoverCacheRow> = cached.into_iter().map(|row| (row.folder_path.clone(), row)).collect();

    for folder in folders.iter_mut() {
        let signature = signatures.get(&folder.path).cloned().unwrap_or_else(|| "0:0".to_string());

        if let Some(row) = cached.get(&folder.path) {
            if row.signature == signature {
                folder.covers = row.covers.clone();
                continue;
            }
        }

        let covers = compute_folder_covers(db, music_dir, &folder.path).await?;
        repository::upsert_folder_cover_cache(db, &folder.path, &signature, &covers).await?;
        folder.covers = covers;
    }

    Ok(())
}

/// Reads embedded art for a folder's songs until [`MAX_FOLDER_COVERS`] distinct
/// images are found. Songs are visited in path order; at most [`MAX_COVER_SCAN`]
/// tags are read so folders with one repeated cover stay cheap.
async fn compute_folder_covers(db: &PgPool, music_dir: &str, folder_path: &str) -> Result<Vec<Uuid>, AppError> {
    let songs = repository::find_cover_songs_under_path(db, folder_path).await?;
    read_distinct_covers(music_dir, songs).await
}

async fn read_distinct_covers(music_dir: &str, songs: Vec<(Uuid, String)>) -> Result<Vec<Uuid>, AppError> {
    let mut seen: Vec<[u8; 32]> = Vec::new();
    let mut covers = Vec::new();

    for (id, path) in songs.into_iter().take(MAX_COVER_SCAN) {
        let absolute = resolve_library_path(music_dir, &path)?;
        let Some(cover) = cover::read_embedded_cover(absolute.to_string_lossy().into_owned()).await else {
            continue;
        };
        let hash: [u8; 32] = Sha256::digest(&cover.data).into();
        if seen.contains(&hash) {
            continue;
        }
        seen.push(hash);
        covers.push(id);
        if covers.len() >= MAX_FOLDER_COVERS {
            break;
        }
    }

    Ok(covers)
}

fn compare_files(a: &FileEntry, b: &FileEntry, sort: FileSort, order: SortOrder) -> std::cmp::Ordering {
    let ordering = match sort {
        FileSort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        FileSort::Size => a.size.cmp(&b.size),
        FileSort::Modified => a.modified_at.unwrap_or(0).cmp(&b.modified_at.unwrap_or(0)),
        FileSort::Type => {
            let a_ext = a.name.rsplit_once('.').map(|(_, ext)| ext.to_lowercase()).unwrap_or_default();
            let b_ext = b.name.rsplit_once('.').map(|(_, ext)| ext.to_lowercase()).unwrap_or_default();
            a_ext.cmp(&b_ext).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        }
    };
    match order {
        SortOrder::Asc => ordering,
        SortOrder::Desc => ordering.reverse(),
    }
}

/// Every folder under the library (including empty ones), relative paths.
pub async fn list_all_folders(music_dir: &str) -> Result<Vec<String>, AppError> {
    let base = normalize_lexically(Path::new(music_dir));
    if tokio::fs::create_dir_all(&base).await.is_err() {
        return Ok(Vec::new());
    }

    let mut folders = Vec::new();
    let mut stack = vec![(base.clone(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        let mut entries = tokio::fs::read_dir(&dir)
            .await
            .map_err(|e| AppError::internal(format!("Failed to list folder: {e}")))?;
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|e| AppError::internal(format!("Failed to list folder: {e}")))?
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let entry_meta = tokio::fs::symlink_metadata(entry.path())
                .await
                .map_err(|e| AppError::internal(format!("Failed to stat entry: {e}")))?;
            if entry_meta.file_type().is_symlink() || !entry_meta.is_dir() {
                continue;
            }
            let child = join_relative(&rel, &name);
            folders.push(child.clone());
            stack.push((entry.path(), child));
        }
    }

    folders.sort_by_cached_key(|folder| folder.to_lowercase());
    Ok(folders)
}

pub async fn create_folder(music_dir: &str, rel: &str) -> Result<String, AppError> {
    let rel = validate_relative_path(rel)?;
    if rel.is_empty() {
        return Err(AppError::bad_request("Folder name is required".into()));
    }
    let path = resolve_library_path(music_dir, &rel)?;
    if tokio::fs::symlink_metadata(&path).await.is_ok() {
        return Err(AppError::conflict("A file or folder with that name already exists".into()));
    }
    tokio::fs::create_dir_all(&path)
        .await
        .map_err(|e| AppError::internal(format!("Failed to create folder: {e}")))?;
    Ok(rel)
}

/// Moves or renames a file or folder, updating every song row and scanner
/// tracking entry under the moved path.
pub async fn move_entry(db: &PgPool, music_dir: &str, from: &str, to: &str) -> Result<(), AppError> {
    let from = validate_relative_path(from)?;
    let to = validate_relative_path(to)?;
    if from.is_empty() || to.is_empty() {
        return Err(AppError::bad_request("Cannot move the library root".into()));
    }
    if from == to {
        return Ok(());
    }
    if to.starts_with(&format!("{from}/")) {
        return Err(AppError::bad_request("Cannot move a folder into itself".into()));
    }

    let source = resolve_library_path(music_dir, &from)?;
    let destination = resolve_library_path(music_dir, &to)?;
    tokio::fs::symlink_metadata(&source)
        .await
        .map_err(|_| AppError::not_found("Source not found".into()))?;
    if tokio::fs::symlink_metadata(&destination).await.is_ok() {
        return Err(AppError::conflict("A file or folder with that name already exists".into()));
    }

    if let Some(parent) = destination.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| AppError::internal(format!("Failed to prepare destination: {e}")))?;
    }
    let mut tx = db.begin().await.db_error("begin file move")?;
    repository::move_song_paths(&mut tx, &from, &to).await?;
    repository::move_library_file_paths(&mut tx, &from, &to).await?;
    tokio::fs::rename(&source, &destination)
        .await
        .map_err(|e| AppError::internal(format!("Failed to move entry: {e}")))?;

    if let Err(error) = tx.commit().await {
        if let Err(rollback) = tokio::fs::rename(&destination, &source).await {
            tracing::error!(%rollback, ?source, ?destination, "failed to restore file after database commit failure");
        }
        return Err(AppError::internal(format!("Failed to commit file move: {error}")));
    }
    Ok(())
}

/// What is left to do after a file or folder was deleted together with its
/// songs.
pub struct Deleted {
    pub songs: usize,
    /// Stations that had one of the songs queued.
    pub stations: Vec<Uuid>,
    /// Files that cannot be removed are back in their place, without songs.
    pub files: Result<(), AppError>,
}

/// Deletes a file, or a folder with everything below it, and its songs. While
/// the database can still refuse, the files are only hidden.
pub async fn delete_entry(db: &PgPool, music_dir: &str, rel: &str, is_folder: bool) -> Result<Deleted, AppError> {
    let (db, music_dir, rel) = (db.clone(), music_dir.to_owned(), rel.to_owned());
    // In a task, so that a lost connection cannot leave the files hidden.
    tokio::spawn(async move { delete_with_songs(&db, &music_dir, &rel, is_folder).await })
        .await
        .map_err(|error| AppError::internal(format!("Deleting files failed: {error}")))?
}

async fn delete_with_songs(db: &PgPool, music_dir: &str, rel: &str, is_folder: bool) -> Result<Deleted, AppError> {
    let failed = |error: io::Error| AppError::internal(format!("Failed to delete files: {error}"));
    // The scanner and uploads would add songs for these files meanwhile, or
    // take them for missing.
    let turns = (LIBRARY_FILES.lock().await, FILES_OF_SONGS.lock().await);
    let path = find_entry(music_dir, rel, is_folder).await?;
    let songs = if is_folder {
        repository::find_songs_under_path(db, rel).await?
    } else {
        repository::find_songs_by_paths(db, &[rel.to_owned()]).await?
    };
    let ids: Vec<Uuid> = songs.iter().map(|song| song.id).collect();
    let aside = Aside::take(path).await.map_err(failed)?;
    let stations = match repository::delete_songs_with_path(db, &ids, rel).await {
        Ok(stations) => stations,
        Err(error) => {
            aside.put_back().await;
            return Err(error);
        }
    };
    // A large folder can take long.
    drop(turns);
    let files = match aside.remove().await {
        Ok(()) => Ok(()),
        Err(error) => {
            // Hidden, nobody could do anything about them.
            let _turns = (LIBRARY_FILES.lock().await, FILES_OF_SONGS.lock().await);
            aside.put_back().await;
            Err(failed(error))
        }
    };
    Ok(Deleted {
        songs: ids.len(),
        stations,
        files,
    })
}

async fn find_entry(music_dir: &str, rel: &str, is_folder: bool) -> Result<PathBuf, AppError> {
    let (kind, wrong) = if is_folder {
        ("Folder", "Path is not a folder")
    } else {
        ("File", "Path is not a file")
    };
    let path = resolve_library_path(music_dir, rel)?;
    let metadata = tokio::fs::symlink_metadata(&path)
        .await
        .map_err(|_| AppError::not_found(format!("{kind} not found")))?;
    let is_expected = if is_folder { metadata.is_dir() } else { metadata.is_file() };
    if !is_expected {
        return Err(AppError::bad_request(wrong.into()));
    }
    Ok(path)
}

/// A file or folder that is being deleted. It keeps its name in a hidden
/// folder beside its place, where neither the scanner nor the file browser
/// sees it.
struct Aside {
    folder: PathBuf,
    place: PathBuf,
}

const ASIDE_PREFIX: &str = ".surcast-deleted-";

/// Whether [`Aside`] could have made a folder with this name.
pub(super) fn is_aside(name: &str) -> bool {
    let id = name.strip_prefix(ASIDE_PREFIX);
    id.is_some_and(|id| Uuid::try_parse(id).is_ok_and(|parsed| parsed.to_string() == id))
}

impl Aside {
    async fn take(place: PathBuf) -> io::Result<Self> {
        let folder = place.with_file_name(format!("{ASIDE_PREFIX}{}", Uuid::new_v4()));
        tokio::fs::create_dir(&folder).await?;
        let aside = Self { folder, place };
        if let Err(error) = tokio::fs::rename(&aside.place, aside.content()).await {
            let _ = tokio::fs::remove_dir(&aside.folder).await;
            return Err(error);
        }
        Ok(aside)
    }

    fn content(&self) -> PathBuf {
        self.folder.join(self.place.file_name().unwrap_or_default())
    }

    /// Expects both locks of [`delete_with_songs`]. When it fails, the next
    /// start tries again.
    async fn put_back(&self) {
        let moved = async {
            if tokio::fs::symlink_metadata(&self.place).await.is_ok() {
                return Err(io::Error::from(ErrorKind::AlreadyExists));
            }
            tokio::fs::rename(self.content(), &self.place).await?;
            tokio::fs::remove_dir(&self.folder).await
        };
        if let Err(error) = moved.await {
            tracing::error!(place = %self.place.display(), aside = %self.folder.display(), %error, "files that were not deleted stay hidden");
        }
    }

    async fn remove(&self) -> io::Result<()> {
        match tokio::fs::remove_dir_all(&self.folder).await {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

/// Ends a deletion during which the server was killed, by its hidden folder:
/// what the database still knows is put back, and the rest is deleted.
pub(super) async fn finish_deletion(db: &PgPool, music_dir: &Path, folder: PathBuf) -> Result<(), AppError> {
    let failed = |error: io::Error| AppError::internal(format!("Failed to finish a deletion: {error}"));
    // One that is under way has its rows deleted once it is our turn.
    let _turns = (LIBRARY_FILES.lock().await, FILES_OF_SONGS.lock().await);
    let mut entries = match tokio::fs::read_dir(&folder).await {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        entries => entries.map_err(failed)?,
    };
    let Some(entry) = entries.next_entry().await.map_err(failed)? else {
        return tokio::fs::remove_dir(&folder).await.map_err(failed);
    };
    let aside = Aside {
        place: folder.with_file_name(entry.file_name()),
        folder,
    };
    let rel = aside
        .place
        .strip_prefix(music_dir)
        .unwrap_or(&aside.place)
        .to_string_lossy()
        .into_owned();
    if repository::is_path_known(db, &rel).await? {
        aside.put_back().await;
        return Ok(());
    }
    aside.remove().await.map_err(failed)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::songs::scan::scan_library;
    use crate::songs::tagging::remove_leftovers;
    use crate::test_db::run_with_test_db;

    #[test]
    fn relative_path_rejects_escape() {
        assert!(validate_relative_path("../etc").is_err());
        assert!(validate_relative_path("/etc").is_err());
        assert!(validate_relative_path("a/../../b").is_err());
        assert!(validate_relative_path("a\\b").is_err());
    }

    #[test]
    fn relative_path_normalizes() {
        assert_eq!(validate_relative_path("").unwrap(), "");
        assert_eq!(validate_relative_path("rock//2020/").unwrap(), "rock/2020");
        assert_eq!(validate_relative_path("./a/./b").unwrap(), "a/b");
    }

    #[test]
    fn parent_of_root_and_nested() {
        assert_eq!(parent_of(""), None);
        assert_eq!(parent_of("rock"), Some(String::new()));
        assert_eq!(parent_of("rock/2020"), Some("rock".to_string()));
    }

    /// A file with a song that the scanner knows.
    async fn add(db: &PgPool, folder: &Path, rel: &str) -> Uuid {
        let path = folder.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "audio").unwrap();
        sqlx::query_scalar(
            "WITH song AS (INSERT INTO songs (title, file_path) VALUES ('Song', $1::text) RETURNING id)
             INSERT INTO library_files (path, song_id) SELECT $1::text, id FROM song RETURNING song_id",
        )
        .bind(rel)
        .fetch_one(db)
        .await
        .unwrap()
    }

    fn names(folder: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(folder).unwrap();
        let mut names: Vec<String> = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn files_that_cannot_be_deleted_are_not_lost() {
        use std::os::unix::fs::PermissionsExt;
        run_with_test_db(async |db| {
            let db = &db.pool;
            let root = tempfile::tempdir().unwrap();
            let music_dir = root.path().to_str().unwrap();
            let locked = root.path().join("rock/locked");
            let song = add(db, root.path(), "rock/locked/a.mp3").await;
            let allow = |mode| std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode)).unwrap();
            allow(0o555);
            // Root may write everywhere.
            if std::fs::File::create(locked.join("probe")).is_ok() {
                return;
            }

            let refused = delete_entry(db, music_dir, "rock/locked/a.mp3", false).await;
            assert!(refused.is_err());
            assert!(
                repository::find_song_by_id(db, song).await.unwrap().is_some(),
                "only the song is gone"
            );

            // The folder itself can be moved, but not emptied.
            let deleted = delete_entry(db, music_dir, "rock", true).await;
            allow(0o755);
            let deleted = deleted.unwrap();
            assert!(deleted.files.is_err());
            assert_eq!(names(root.path()), ["rock"]);
            assert_eq!(names(&locked), ["a.mp3"]);
            assert!(repository::find_song_by_id(db, song).await.unwrap().is_none());
            let is_known = repository::is_path_known(db, "rock").await.unwrap();
            assert!(!is_known, "the scanner would not import it again");
        })
        .await;
    }

    #[tokio::test]
    async fn deletions_take_turns_with_the_scanner_and_uploads() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let root = tempfile::tempdir().unwrap();
            let music_dir = root.path().to_str().unwrap();
            for (name, lock) in [("a.mp3", &LIBRARY_FILES), ("b.mp3", &FILES_OF_SONGS)] {
                let song = add(db, root.path(), name).await;
                let turn = lock.lock().await;
                let deletion = delete_entry(db, music_dir, name, false);
                tokio::pin!(deletion);
                let early = tokio::time::timeout(Duration::from_millis(200), &mut deletion).await;
                assert!(early.is_err(), "{name} did not wait");
                assert_eq!(names(root.path()), [name]);
                assert!(repository::find_song_by_id(db, song).await.unwrap().is_some());
                drop(turn);
                deletion.await.unwrap().files.unwrap();
                assert_eq!(names(root.path()), Vec::<String>::new());
            }
        })
        .await;
    }

    #[tokio::test]
    async fn the_scanner_does_not_miss_a_file_that_is_put_back() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let root = tempfile::tempdir().unwrap();
            let music_dir = root.path().to_str().unwrap();
            let song = add(db, root.path(), "a.mp3").await;
            let turn = LIBRARY_FILES.lock().await;
            let aside = Aside::take(root.path().join("a.mp3")).await.unwrap();
            let scan = scan_library(db, music_dir, None);
            tokio::pin!(scan);
            let early = tokio::time::timeout(Duration::from_millis(200), &mut scan).await;
            assert!(early.is_err(), "the scan did not wait");
            aside.put_back().await;
            drop(turn);
            assert_eq!(scan.await.unwrap().marked_missing, 0);
            let song = repository::find_song_by_id(db, song).await.unwrap().unwrap();
            assert!(song.missing_since.is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn deletions_interrupted_by_a_kill_are_finished_or_undone() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let root = tempfile::tempdir().unwrap();
            add(db, root.path(), "kept/a.mp3").await;
            add(db, root.path(), "gone/b.mp3").await;
            for place in ["kept", "gone/b.mp3"] {
                Aside::take(root.path().join(place)).await.unwrap();
            }
            sqlx::raw_sql("DELETE FROM library_files WHERE path = 'gone/b.mp3'; DELETE FROM songs WHERE file_path = 'gone/b.mp3'")
                .execute(db)
                .await
                .unwrap();
            // Before the file was moved.
            std::fs::create_dir(root.path().join(format!("{ASIDE_PREFIX}{}", Uuid::new_v4()))).unwrap();
            let foreign = format!("{ASIDE_PREFIX}notes");
            std::fs::create_dir(root.path().join(&foreign)).unwrap();

            remove_leftovers(db.clone(), root.path().to_str().unwrap().to_owned()).await;
            assert_eq!(names(root.path()), [foreign, "gone".to_owned(), "kept".to_owned()]);
            assert_eq!(names(&root.path().join("kept")), ["a.mp3"]);
            assert_eq!(names(&root.path().join("gone")), Vec::<String>::new());
        })
        .await;
    }
}
