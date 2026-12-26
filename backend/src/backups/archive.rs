//! The file format: a ZIP file with `manifest.json`, one entry per table in
//! PostgreSQL's text format (`database/<table>`) and the files
//! (`files/<area>/<path>`).

use std::fs::{File, Metadata};
use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use zip::write::{FullFileOptions, SimpleFileOptions};
use zip::{CompressionMethod, ExtraField, ZipArchive, ZipWriter};

use super::error::BackupError;
use super::models::Trigger;
use crate::config::Config;
use crate::db;

const FORMAT_VERSION: u32 = 1;
const MANIFEST: &str = "manifest.json";
const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
/// "Extended timestamp" of the ZIP format: seconds since 1970, UTC.
const MODIFIED_FIELD: u16 = 0x5455;
/// Size of the pieces in which table data is handed between threads.
pub(super) const CHUNK: usize = 256 * 1024;

/// Directories whose files are part of a backup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Area {
    Jingles,
    StereoToolPresets,
    Music,
    Recordings,
}

impl Area {
    pub const ALL: [Self; 4] = [Self::Jingles, Self::StereoToolPresets, Self::Music, Self::Recordings];

    fn name(self) -> &'static str {
        match self {
            Self::Jingles => "jingles",
            Self::StereoToolPresets => "stereo-tool-presets",
            Self::Music => "music",
            Self::Recordings => "recordings",
        }
    }

    pub fn directory(self, config: &Config) -> PathBuf {
        match self {
            Self::Jingles => PathBuf::from(&config.jingles_dir),
            Self::StereoToolPresets => Path::new(&config.stereo_tool_dir).join("presets"),
            Self::Music => PathBuf::from(&config.music_dir),
            Self::Recordings => PathBuf::from(&config.recordings_dir),
        }
    }

    /// Audio does not get smaller by compressing it again.
    fn compression(self) -> CompressionMethod {
        match self {
            Self::StereoToolPresets => CompressionMethod::Deflated,
            Self::Jingles | Self::Music | Self::Recordings => CompressionMethod::Stored,
        }
    }
}

/// What a backup contains beyond the database, jingles and presets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Includes {
    #[serde(rename = "include_music", default)]
    pub music: bool,
    #[serde(rename = "include_recordings", default)]
    pub recordings: bool,
}

impl Includes {
    pub(super) fn areas(self) -> impl Iterator<Item = Area> {
        Area::ALL.into_iter().filter(move |area| match area {
            Area::Jingles | Area::StereoToolPresets => true,
            Area::Music => self.music,
            Area::Recordings => self.recordings,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Table {
    pub name: String,
    pub columns: Vec<String>,
    pub rows: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct Sequence {
    pub name: String,
    pub last_value: i64,
}

/// Where the files were. Some paths in the database are absolute.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Directories {
    pub music: String,
    pub jingles: String,
}

impl Directories {
    pub fn of(config: &Config) -> Self {
        Self {
            music: config.music_dir.clone(),
            jingles: config.jingles_dir.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub format_version: u32,
    pub app_version: String,
    /// The last migration the database had.
    pub schema_version: i64,
    pub created_at: DateTime<Utc>,
    pub trigger: Trigger,
    pub includes_music: bool,
    pub includes_recordings: bool,
    pub tables: Vec<Table>,
    pub sequences: Vec<Sequence>,
    pub directories: Directories,
    /// Files that could not be included, mostly because they were deleted
    /// while the backup was made. Only the first ones are named.
    pub skipped: Vec<String>,
    pub skipped_count: u64,
}

impl Manifest {
    pub fn new(schema_version: i64, trigger: Trigger, includes: Includes, config: &Config) -> Self {
        Self {
            format_version: FORMAT_VERSION,
            app_version: env!("CARGO_PKG_VERSION").into(),
            schema_version,
            created_at: Utc::now(),
            trigger,
            includes_music: includes.music,
            includes_recordings: includes.recordings,
            tables: Vec::new(),
            sequences: Vec::new(),
            directories: Directories::of(config),
            skipped: Vec::new(),
            skipped_count: 0,
        }
    }

    pub fn skip(&mut self, file: String) {
        const NAMED: usize = 100;
        self.skipped_count += 1;
        if self.skipped.len() < NAMED {
            self.skipped.push(file);
        }
    }

    /// Whether this version of the program knows the database schema.
    pub fn check_schema(&self) -> Result<(), BackupError> {
        let newest = db::schema_version();
        if self.schema_version > newest {
            return Err(BackupError::TooNew(format!(
                "database schema {}, this version knows {newest}",
                self.schema_version
            )));
        }
        if !db::MIGRATIONS.version_exists(self.schema_version) {
            return Err(BackupError::Invalid(format!("unknown database schema {}", self.schema_version)));
        }
        Ok(())
    }
}

/// Deletes the file unless it was finished.
pub(super) struct PartialFile {
    path: PathBuf,
    published: bool,
}

/// Unfinished files are recognized by this when the server starts.
const PARTIAL_EXTENSION: &str = "part";

impl PartialFile {
    /// A hidden file in `dir` that only the owner can read.
    pub fn create(dir: &Path) -> Result<(Self, File), BackupError> {
        let path = dir.join(format!(".{}.{PARTIAL_EXTENSION}", uuid::Uuid::new_v4().simple()));
        let file = File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|error| BackupError::io(&path, error))?;
        Ok((Self { path, published: false }, file))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Gives the complete file its name.
    pub fn publish(mut self, target: &Path) -> Result<(), BackupError> {
        let failed = |error| BackupError::io(target, error);
        if target.try_exists().map_err(failed)? {
            return Err(BackupError::NameTaken);
        }
        std::fs::rename(&self.path, target).map_err(failed)?;
        self.published = true;
        // Makes the new name itself survive a power cut.
        if let Some(dir) = target.parent() {
            File::open(dir).and_then(|dir| dir.sync_all()).map_err(failed)?;
        }
        Ok(())
    }

    /// Removes what a crash before `since` left behind.
    pub fn remove_abandoned(dir: &Path, since: SystemTime) -> io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            let hidden = path.file_name().is_some_and(|name| name.as_encoded_bytes().starts_with(b"."));
            if hidden && path.extension().is_some_and(|extension| extension == PARTIAL_EXTENSION) && path.metadata()?.modified()? < since {
                std::fs::remove_file(&path)?;
            }
        }
        Ok(())
    }
}

impl Drop for PartialFile {
    fn drop(&mut self) {
        if !self.published {
            if let Err(error) = std::fs::remove_file(&self.path) {
                tracing::warn!(path = %self.path.display(), %error, "failed to delete an unfinished backup");
            }
        }
    }
}

/// Reports how much reached the file.
struct Counted {
    file: File,
    bytes: Arc<AtomicU64>,
}

impl Write for Counted {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let written = self.file.write(data)?;
        self.bytes.fetch_add(written as u64, Ordering::Relaxed);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Seek for Counted {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.file.seek(position)
    }
}

/// Everything here blocks.
pub(super) struct ArchiveWriter {
    zip: ZipWriter<BufWriter<Counted>>,
    // After `zip`, which still writes when it is dropped.
    partial: PartialFile,
}

fn write_failed(error: impl Into<io::Error>) -> BackupError {
    BackupError::Failed(format!("Writing the backup failed: {}", error.into()))
}

impl ArchiveWriter {
    pub fn create(dir: &Path, bytes: Arc<AtomicU64>) -> Result<Self, BackupError> {
        let (partial, file) = PartialFile::create(dir)?;
        Ok(Self {
            zip: ZipWriter::new(BufWriter::with_capacity(CHUNK, Counted { file, bytes })),
            partial,
        })
    }

    /// The rows follow through [`Self::write`].
    pub fn start_table(&mut self, name: &str) -> Result<(), BackupError> {
        // The size is not known yet, so there has to be room for a large one.
        let options = SimpleFileOptions::default().large_file(true);
        self.zip.start_file(format!("database/{name}"), options).map_err(write_failed)
    }

    pub fn write(&mut self, data: &[u8]) -> Result<(), BackupError> {
        self.zip.write_all(data).map_err(write_failed)
    }

    /// Returns false when the file no longer exists.
    pub fn add_file(&mut self, area: Area, root: &Path, relative: &str) -> Result<bool, BackupError> {
        let path = root.join(relative);
        let file = match File::open(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            result => result.map_err(|error| BackupError::io(&path, error))?,
        };
        let metadata = file.metadata().map_err(|error| BackupError::io(&path, error))?;
        let mut options = FullFileOptions::default()
            .compression_method(area.compression())
            .large_file(metadata.len() >= zip::ZIP64_BYTES_THR);
        if let Ok(modified) = u32::try_from(modified_seconds(&metadata)) {
            let mut field = [1; 5];
            field[1..].copy_from_slice(&modified.to_le_bytes());
            options.add_extra_data(MODIFIED_FIELD, field, false).map_err(write_failed)?;
        }
        self.zip
            .start_file(format!("files/{}/{relative}", area.name()), options)
            .map_err(write_failed)?;
        // A file that is growing right now is cut at the announced size.
        io::copy(&mut file.take(metadata.len()), &mut self.zip).map_err(|error| BackupError::io(&path, error))?;
        Ok(true)
    }

    /// Completes the file under its name and returns the size.
    pub fn finish(mut self, manifest: &Manifest, target: &Path) -> Result<u64, BackupError> {
        self.zip.start_file(MANIFEST, SimpleFileOptions::default()).map_err(write_failed)?;
        serde_json::to_writer_pretty(&mut self.zip, manifest).map_err(write_failed)?;
        let file = self
            .zip
            .finish()
            .map_err(write_failed)?
            .into_inner()
            .map_err(|error| write_failed(error.into_error()))?
            .file;
        file.sync_all().map_err(write_failed)?;
        let bytes = file.metadata().map_err(write_failed)?.len();
        self.partial.publish(target)?;
        Ok(bytes)
    }
}

/// Whole seconds, as the library scanner compares them.
pub(super) fn modified_seconds(metadata: &Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |age| age.as_secs())
}

enum Entry<'a> {
    Manifest,
    Table,
    File(Area, &'a str),
}

impl<'a> Entry<'a> {
    /// `None` for names no backup contains, above all those that would lead
    /// out of the target directory.
    fn parse(name: &'a str) -> Option<Self> {
        if name == MANIFEST {
            return Some(Self::Manifest);
        }
        if name.contains('\0') {
            return None;
        }
        if let Some(table) = name.strip_prefix("database/") {
            return (!table.is_empty() && !table.contains('/')).then_some(Self::Table);
        }
        let (area, path) = name.strip_prefix("files/")?.split_once('/')?;
        let area = Area::ALL.into_iter().find(|candidate| candidate.name() == area)?;
        // Hidden files are never part of a backup, which covers ".." too.
        let safe = path.split('/').all(|part| !part.is_empty() && !part.starts_with('.'));
        safe.then_some(Self::File(area, path))
    }
}

/// A file of an archive, without its content.
pub(super) struct FileEntry<'a> {
    pub area: Area,
    /// Below the directory of the area.
    pub path: &'a str,
    pub bytes: u64,
    pub modified: Option<SystemTime>,
}

/// An existing backup. Opening it reads only the table of contents.
/// Everything here blocks.
pub(super) struct Archive {
    zip: ZipArchive<BufReader<File>>,
    pub manifest: Manifest,
}

/// Errors of the disk have a number, those of the content do not.
fn read_failed(error: impl Into<io::Error>) -> BackupError {
    let error = error.into();
    let from_system = std::error::Error::source(&error)
        .and_then(|source| source.downcast_ref::<io::Error>())
        .unwrap_or(&error)
        .raw_os_error();
    if from_system.is_some() {
        BackupError::Failed(format!("Reading the backup failed: {error}"))
    } else {
        BackupError::Invalid(error.to_string())
    }
}

impl Archive {
    pub fn open(path: &Path) -> Result<Self, BackupError> {
        let file = match File::open(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Err(BackupError::NotFound),
            result => result.map_err(|error| BackupError::io(path, error))?,
        };
        let mut zip = ZipArchive::new(BufReader::new(file)).map_err(read_failed)?;
        let manifest = read_manifest(&mut zip)?;
        for name in zip.file_names() {
            if Entry::parse(name).is_none() {
                return Err(BackupError::Invalid(format!("unexpected entry {name:?}")));
            }
        }
        for table in &manifest.tables {
            if zip.index_for_name(&format!("database/{}", table.name)).is_none() {
                return Err(BackupError::Invalid(format!("table {:?} is missing", table.name)));
            }
        }
        Ok(Self { zip, manifest })
    }

    /// Reads the whole database and compares its checksums.
    pub fn verify_tables(&mut self) -> Result<(), BackupError> {
        for index in 0..self.zip.len() {
            let is_table = self
                .zip
                .name_for_index(index)
                .is_some_and(|name| matches!(Entry::parse(name), Some(Entry::Table)));
            if is_table {
                let mut entry = self.zip.by_index(index).map_err(read_failed)?;
                io::copy(&mut entry, &mut io::sink()).map_err(read_failed)?;
            }
        }
        Ok(())
    }

    /// Hands the rows of a table to `sink` until it returns false.
    pub fn read_table(&mut self, name: &str, mut sink: impl FnMut(Vec<u8>) -> bool) -> Result<(), BackupError> {
        let mut entry = self.zip.by_name(&format!("database/{name}")).map_err(read_failed)?;
        loop {
            let mut chunk = Vec::with_capacity(CHUNK);
            entry.by_ref().take(CHUNK as u64).read_to_end(&mut chunk).map_err(read_failed)?;
            if chunk.is_empty() || !sink(chunk) {
                return Ok(());
            }
        }
    }

    /// Visits every file. `visit` may read the content, which checks it.
    pub fn for_each_file(
        &mut self,
        mut visit: impl FnMut(FileEntry<'_>, &mut dyn FnMut(&mut File) -> Result<(), BackupError>) -> Result<(), BackupError>,
    ) -> Result<(), BackupError> {
        for index in 0..self.zip.len() {
            let mut entry = self.zip.by_index(index).map_err(read_failed)?;
            let name = entry.name().to_owned();
            let Some(Entry::File(area, path)) = Entry::parse(&name) else {
                continue;
            };
            let bytes = entry.size();
            let modified = entry.extra_data_fields().find_map(|field| match field {
                ExtraField::ExtendedTimestamp(times) => times.mod_time(),
                _ => None,
            });
            let file = FileEntry {
                area,
                path,
                bytes,
                modified: modified.map(|seconds| UNIX_EPOCH + Duration::from_secs(seconds.into())),
            };
            let mut extract = |target: &mut File| {
                // One byte more than announced makes the reader reach the
                // end, where it compares the checksum.
                let mut content = entry.by_ref().take(bytes.saturating_add(1));
                let mut buffer = vec![0; CHUNK];
                let mut copied = 0;
                loop {
                    let read = content.read(&mut buffer).map_err(read_failed)?;
                    if read == 0 {
                        break;
                    }
                    target
                        .write_all(&buffer[..read])
                        .map_err(|error| BackupError::Failed(format!("Unpacking {name:?} failed: {error}")))?;
                    copied += read as u64;
                }
                if copied == bytes {
                    Ok(())
                } else {
                    Err(BackupError::Invalid(format!("wrong size of {name:?}")))
                }
            };
            visit(file, &mut extract)?;
        }
        Ok(())
    }
}

fn read_manifest(zip: &mut ZipArchive<BufReader<File>>) -> Result<Manifest, BackupError> {
    #[derive(Deserialize)]
    struct Format {
        format_version: u32,
    }
    let unreadable = |error: serde_json::Error| BackupError::Invalid(format!("{MANIFEST}: {error}"));

    let mut entry = zip.by_name(MANIFEST).map_err(read_failed)?;
    if entry.size() > MAX_MANIFEST_BYTES {
        return Err(BackupError::Invalid(format!("{MANIFEST} is too large")));
    }
    let mut text = Vec::new();
    entry
        .by_ref()
        .take(MAX_MANIFEST_BYTES)
        .read_to_end(&mut text)
        .map_err(read_failed)?;
    let Format { format_version } = serde_json::from_slice(&text).map_err(unreadable)?;
    if format_version > FORMAT_VERSION {
        return Err(BackupError::TooNew(format!(
            "file format {format_version}, this version knows {FORMAT_VERSION}"
        )));
    }
    serde_json::from_slice(&text).map_err(unreadable)
}

/// Visits every file below `root` with its path relative to it. Hidden,
/// unfinished and linked files do not count, as in the library scanner, and
/// neither do the directories in `without`. A missing directory is empty.
pub(super) fn walk(
    root: &Path,
    without: &[PathBuf],
    visit: &mut dyn FnMut(&Path, &Metadata) -> Result<(), BackupError>,
) -> Result<(), BackupError> {
    const UNFINISHED: [&str; 3] = ["part", "tmp", "crdownload"];
    // Files come and go while this runs.
    fn existing<T>(path: &Path, result: io::Result<T>) -> Result<Option<T>, BackupError> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(BackupError::io(path, error)),
        }
    }

    let mut directories = vec![root.to_owned()];
    while let Some(directory) = directories.pop() {
        let Some(entries) = existing(&directory, std::fs::read_dir(&directory))? else {
            continue;
        };
        for entry in entries {
            let entry = entry.map_err(|error| BackupError::io(&directory, error))?;
            if entry.file_name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let path = entry.path();
            // Does not follow links.
            let Some(metadata) = existing(&path, entry.metadata())? else {
                continue;
            };
            if metadata.is_dir() {
                if !without.contains(&path) {
                    directories.push(path);
                }
            } else if metadata.is_file() {
                let unfinished = path
                    .extension()
                    .is_some_and(|extension| UNFINISHED.iter().any(|name| extension.eq_ignore_ascii_case(name)));
                if !unfinished {
                    let relative = path.strip_prefix(root).expect("the walk stays below its root");
                    visit(relative, &metadata)?;
                }
            }
        }
    }
    Ok(())
}

/// Space left for this process on the file system of `path`.
pub(super) fn free_bytes(path: &Path) -> Result<u64, BackupError> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|error| BackupError::io(path, error.into()))?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `name` ends in NUL and `stats` is large enough for the result,
    // which is only read after the call succeeded.
    let stats = unsafe {
        if libc::statvfs(name.as_ptr(), stats.as_mut_ptr()) != 0 {
            return Err(BackupError::io(path, io::Error::last_os_error()));
        }
        stats.assume_init()
    };
    #[allow(clippy::unnecessary_cast)] // The types differ between platforms.
    Ok(stats.f_bavail as u64 * stats.f_frsize as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_inside_the_known_directories_are_accepted() {
        for name in [
            "manifest.json",
            "database/songs",
            "files/music/Artist/Song.mp3",
            "files/jingles/a b/ż\\ó.ogg",
            "files/stereo-tool-presets/x.sts",
        ] {
            assert!(Entry::parse(name).is_some(), "{name}");
        }
        for name in [
            "files/music/../../etc/passwd",
            "files/music/a/../../../b",
            "files/music//etc/passwd",
            "files/music/",
            "files/music/./a",
            "files/music/.hidden/a",
            "files/music/a\0b",
            "files/etc/passwd",
            "files/../music/a",
            "/etc/passwd",
            "../manifest.json",
            "database/../songs",
            "database/a/b",
            "database/",
            "other",
        ] {
            assert!(Entry::parse(name).is_none(), "{name}");
        }
    }

    #[test]
    fn the_walk_leaves_out_what_must_not_be_backed_up() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        for path in ["a.mp3", "sub/b.mp3", "sub/c.mp3.part", ".hidden/d.mp3", ".e", "backups/f.zip"] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), "x").unwrap();
        }
        std::os::unix::fs::symlink("/etc", root.join("link")).unwrap();
        std::os::unix::fs::symlink("a.mp3", root.join("link.mp3")).unwrap();
        let mut found = Vec::new();
        walk(root, &[root.join("backups")], &mut |path, _| {
            found.push(path.to_str().unwrap().to_owned());
            Ok(())
        })
        .unwrap();
        found.sort();
        assert_eq!(found, ["a.mp3", "sub/b.mp3"]);
        walk(&root.join("missing"), &[], &mut |_, _| panic!("nothing is there")).unwrap();
    }
}
