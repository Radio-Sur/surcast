//! The archives on the disk, what was read from them, and the one import that
//! may run at a time.
//!
//! ```text
//! <BACKUP_DIR>/azuracast/<archive>           uploaded, or put there by hand
//! <BACKUP_DIR>/azuracast/.work/<archive>/    what was read from it
//! <BACKUP_DIR>/azuracast/.work/import.json   the import that runs
//! <BACKUP_DIR>/azuracast/.work/covers/       covers that wait for their songs
//! <BACKUP_DIR>/azuracast/.work/songs-without-cover
//!                                            added songs whose cover is due
//! ```

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{DirBuilder, File, Metadata};
use std::future::Future;
use std::io::{BufWriter, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;
use uuid::Uuid;

use super::archive::{self, Contents, ENDINGS};
use super::error::{blocking, ImportError};
use super::job::{Files, Job, Monitor, Saved};
use super::models::{
    ArchiveInfo, ArchiveState, Counts, ImportStatus, ImportedStation, Inventory, MediaChoice, Notice, NoticeCode, Phase, Progress, Report,
    ReportState, Selection,
};
use super::{accounts, inventory, media, programming, reader, server, stations, statistics};
use crate::backups::{free_bytes, BackupError, Lock, PartialFile, RESERVED_BYTES};
use crate::config::Config;
use crate::errors::{AppError, DbResult};
use crate::web::TlsService;

const WORK: &str = ".work";
/// Where an archive is being read. No archive can have this name.
const STAGING: &str = ".reading";
const DUMP: &str = "dump.sql";
const CONTENTS: &str = "contents.json";
const INVENTORY: &str = "inventory.json";
const READING: &str = "reading.json";
const ATTEMPT: &str = "attempt.json";
/// Belongs to [`super::media`].
const COVERS: &str = "covers";
const MARKER: &str = "import.json";
const LAST_REPORT: &str = "last-import.json";

/// An archive that changed since then may still be on its way.
const SETTLED_AFTER: Duration = Duration::from_secs(10);
/// How long a failure of the server, like a full disk, stands before the
/// archive is read again.
const RETRY_AFTER: Duration = Duration::from_secs(60);

/// How long to wait for PostgreSQL to finish a commit nobody waits for any
/// more.
const COMMIT_PATIENCE: Duration = Duration::from_secs(10);
/// An archive is not read again after the server stopped that often.
const MAX_ATTEMPTS: u32 = 2;
/// Bytes of an upload after which the free space is looked at again. Far less
/// than what is kept free.
const CHECK_SPACE_AFTER: u64 = 16 * 1024 * 1024;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Looks up how much space is left for a path.
pub(super) type FreeSpace = Arc<dyn Fn(&Path) -> Result<u64, ImportError> + Send + Sync>;

/// Whether `bytes` more fit. PostgreSQL may share the disk, so something is
/// left for it.
fn require_space(free_space: &FreeSpace, path: &Path, bytes: u64) -> Result<(), ImportError> {
    let (needed, free) = (bytes.saturating_add(RESERVED_BYTES), free_space(path)?);
    if needed > free {
        Err(ImportError::NoSpace { needed, free })
    } else {
        Ok(())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// A panic is an error like any other.
async fn guarded<T>(work: impl Future<Output = Result<T, ImportError>>) -> Result<T, ImportError> {
    AssertUnwindSafe(work)
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err(ImportError::Failed("Internal error".into())))
}

/// Names that are safe in paths, addresses and shells.
pub(super) fn check_name(name: &str) -> Result<(), ImportError> {
    let valid = name.len() <= 100
        && ENDINGS.iter().any(|ending| name.ends_with(ending))
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if valid {
        Ok(())
    } else {
        Err(ImportError::NameInvalid)
    }
}

/// Errors of the file work shared with backups.
fn from_backup(error: BackupError) -> ImportError {
    match error {
        BackupError::NameTaken => ImportError::NameTaken,
        BackupError::NoSpace { needed, free } => ImportError::NoSpace { needed, free },
        error => ImportError::Failed(error.to_string()),
    }
}

/// Tells one version of a file from another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    bytes: u64,
    modified: SystemTime,
}

impl Stamp {
    fn of(metadata: &Metadata) -> std::io::Result<Self> {
        Ok(Self {
            bytes: metadata.len(),
            modified: metadata.modified()?,
        })
    }

    fn may_still_grow(&self) -> bool {
        self.modified.elapsed().is_ok_and(|age| age < SETTLED_AFTER)
    }
}

/// Says that an archive was read. Written last.
#[derive(Serialize, Deserialize)]
struct Reading {
    /// Another version may understand more.
    app_version: String,
    stamp: Stamp,
    problem: Option<Problem>,
}

/// Lies on the disk while an archive is read. When it is found there, the
/// server did not survive that, maybe for want of memory.
#[derive(Serialize, Deserialize)]
struct Attempt {
    app_version: String,
    stamp: Stamp,
    number: u32,
}

/// Why an archive will never be usable, unlike failures of the server.
#[derive(Clone, Serialize, Deserialize)]
enum Problem {
    TooOld,
    Invalid(String),
}

impl From<Problem> for ImportError {
    fn from(problem: Problem) -> Self {
        match problem {
            Problem::TooOld => Self::TooOld,
            Problem::Invalid(reason) => Self::Invalid(reason),
        }
    }
}

enum Condition {
    Growing,
    /// Waits for its turn, or is being read.
    Unread,
    Ready,
    Unusable(ImportError),
    /// Not the fault of the archive.
    Failed(ImportError, Instant),
}

struct Archive {
    stamp: Stamp,
    condition: Condition,
}

impl Archive {
    fn describe(&self, file_name: &str) -> ArchiveInfo {
        let (state, error) = match &self.condition {
            Condition::Growing | Condition::Unread => (ArchiveState::Reading, None),
            Condition::Ready => (ArchiveState::Ready, None),
            Condition::Unusable(error) | Condition::Failed(error, _) => (ArchiveState::Unusable, Some(error)),
        };
        ArchiveInfo {
            file_name: file_name.to_owned(),
            bytes: self.stamp.bytes,
            modified_at: self.stamp.modified.into(),
            state,
            error: error.map(ToString::to_string),
            error_code: error.map(|error| error.code().to_owned()),
        }
    }
}

#[derive(Clone)]
struct Running {
    id: Uuid,
    file_name: String,
    started_at: DateTime<Utc>,
    monitor: Arc<Monitor>,
}

impl Running {
    fn progress(&self) -> Progress {
        let (phase, done, total, current) = self.monitor.progress();
        Progress {
            id: self.id,
            file_name: self.file_name.clone(),
            started_at: self.started_at,
            phase,
            done,
            total,
            current,
            cancelling: self.monitor.is_cancelled(),
        }
    }
}

/// Lies on the disk while an import runs. The next start finds it after a
/// crash.
#[derive(Clone, Serialize, Deserialize)]
struct Marker {
    id: Uuid,
    file_name: String,
    started_at: DateTime<Utc>,
    station_ids: Vec<Uuid>,
    /// The number PostgreSQL gave the transaction, known right before the
    /// commit.
    transaction: Option<String>,
}

impl Marker {
    fn failed(&self, error: &ImportError, counts: Counts, notices: Vec<Notice>) -> Report {
        Report {
            id: self.id,
            file_name: self.file_name.clone(),
            state: match error {
                ImportError::Cancelled => ReportState::Cancelled,
                _ => ReportState::Failed,
            },
            error: Some(error.to_string()),
            error_code: Some(error.code().to_owned()),
            started_at: self.started_at,
            finished_at: Utc::now(),
            counts,
            stations: Vec::new(),
            notices,
        }
    }
}

#[derive(Default)]
struct State {
    archives: HashMap<String, Archive>,
    /// Whether a task is reading archives.
    is_reading: bool,
    /// Set for good when the server shuts down.
    is_stopping: bool,
    /// The note about the archive that is being read, see [`Attempt`].
    attempt: Option<PathBuf>,
    import: Option<Running>,
    last_import: Option<Report>,
}

impl State {
    /// The version of the archive that can be imported.
    fn ready(&self, file_name: &str) -> Result<Stamp, ImportError> {
        let archive = self.archives.get(file_name).ok_or(ImportError::NotFound)?;
        match &archive.condition {
            Condition::Growing | Condition::Unread => Err(ImportError::NotReady),
            Condition::Ready => Ok(archive.stamp),
            Condition::Unusable(error) | Condition::Failed(error, _) => Err(error.clone()),
        }
    }

    fn is_importing(&self, file_name: &str) -> bool {
        self.import.as_ref().is_some_and(|import| import.file_name == file_name)
    }
}

/// An upload on its way to the disk. Without [`AzuracastService::accept`] it
/// is deleted.
pub(super) struct Upload {
    file: tokio::fs::File,
    partial: PartialFile,
    announced: u64,
    /// Bytes since the free space was looked at.
    unchecked: u64,
    free_space: FreeSpace,
}

impl Upload {
    /// The announced size may be missing or wrong, and others upload as well.
    pub async fn write(&mut self, chunk: &[u8]) -> Result<(), ImportError> {
        self.unchecked += chunk.len() as u64;
        if self.unchecked >= CHECK_SPACE_AFTER {
            self.unchecked = 0;
            let (free_space, path) = (self.free_space.clone(), self.partial.path().to_owned());
            blocking(move || require_space(&free_space, &path, 0)).await?;
        }
        self.file.write_all(chunk).await.map_err(|error| self.failed(error))
    }

    async fn finish(mut self) -> Result<PartialFile, ImportError> {
        self.file.flush().await.map_err(|error| self.failed(error))?;
        self.file.sync_all().await.map_err(|error| self.failed(error))?;
        Ok(self.partial)
    }

    fn failed(&self, error: std::io::Error) -> ImportError {
        match error.kind() {
            ErrorKind::StorageFull => ImportError::NoSpace {
                needed: self.announced,
                free: 0,
            },
            _ => ImportError::io(self.partial.path(), error),
        }
    }
}

/// What the statistics refer to once the rest is in the database.
struct Imported {
    job: Arc<Job>,
    files: Files,
    saved: Saved,
    report: Report,
}

pub struct AzuracastService {
    config: Config,
    created_at: SystemTime,
    state: Mutex<State>,
    free_space: FreeSpace,
}

impl AzuracastService {
    pub fn new(config: &Config) -> Arc<Self> {
        Self::with_free_space(config, Arc::new(|path: &Path| free_bytes(path).map_err(from_backup)))
    }

    pub(super) fn with_free_space(config: &Config, free_space: FreeSpace) -> Arc<Self> {
        Arc::new(Self {
            config: config.clone(),
            created_at: SystemTime::now(),
            state: Mutex::default(),
            free_space,
        })
    }

    fn dir(&self) -> PathBuf {
        Path::new(&self.config.backup_dir).join("azuracast")
    }

    fn work_dir(&self) -> PathBuf {
        self.dir().join(WORK)
    }

    pub(super) async fn status(self: &Arc<Self>) -> Result<ImportStatus, ImportError> {
        let service = self.clone();
        let status = blocking(move || {
            let mut state = lock(&service.state);
            service.refresh(&mut state)?;
            let dir = service.dir();
            let mut archives: Vec<_> = state.archives.iter().map(|(name, archive)| archive.describe(name)).collect();
            archives.sort_by(|a, b| b.modified_at.cmp(&a.modified_at).then_with(|| a.file_name.cmp(&b.file_name)));
            Ok(ImportStatus {
                free_bytes: free_bytes(&dir).map_err(from_backup)?,
                directory: dir.to_string_lossy().into_owned(),
                archives,
                running: state.import.as_ref().map(Running::progress),
                last_import: state.last_import.clone(),
            })
        })
        .await?;
        self.read_archives();
        Ok(status)
    }

    pub(super) async fn contents(self: &Arc<Self>, file_name: String) -> Result<Inventory, ImportError> {
        check_name(&file_name)?;
        let service = self.clone();
        let inventory = blocking(move || {
            let mut state = lock(&service.state);
            service.refresh(&mut state)?;
            state.ready(&file_name)?;
            read_cached(&service.work_dir().join(file_name), INVENTORY)
        })
        .await;
        self.read_archives();
        inventory
    }

    /// Compares what is known with the files on the disk.
    fn refresh(&self, state: &mut State) -> Result<(), ImportError> {
        let (dir, work) = (self.dir(), self.work_dir());
        create_private_dir(&work)?;
        let failed = |error| ImportError::io(&dir, error);
        let mut found = HashMap::new();
        for entry in std::fs::read_dir(&dir).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let Ok(file_name) = entry.file_name().into_string() else {
                continue;
            };
            // Deleted in the meantime.
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if check_name(&file_name).is_err() || !metadata.is_file() {
                continue;
            }
            let stamp = Stamp::of(&metadata).map_err(failed)?;
            // An import goes on with what was read before.
            let is_importing = state.is_importing(&file_name);
            let mut archive = state
                .archives
                .remove(&file_name)
                .filter(|known| known.stamp == stamp || is_importing)
                .unwrap_or_else(|| Archive {
                    stamp,
                    condition: read_before(&work.join(&file_name), stamp),
                });
            archive.condition = match archive.condition {
                Condition::Growing if !stamp.may_still_grow() => Condition::Unread,
                Condition::Failed(_, since) if since.elapsed() >= RETRY_AFTER => Condition::Unread,
                condition => condition,
            };
            found.insert(file_name, archive);
        }
        state.archives = found;

        // Archives deleted by hand leave passwords behind here.
        for entry in std::fs::read_dir(&work).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let Ok(file_name) = entry.file_name().into_string() else {
                continue;
            };
            if check_name(&file_name).is_ok() && !state.archives.contains_key(&file_name) && !state.is_importing(&file_name) {
                remove_dir(&entry.path())?;
            }
        }
        Ok(())
    }

    /// Reads whatever was not read yet in the background, one after the other.
    fn read_archives(self: &Arc<Self>) {
        {
            let mut state = lock(&self.state);
            let is_waiting = |archive: &Archive| matches!(archive.condition, Condition::Unread);
            if state.is_reading || !state.archives.values().any(is_waiting) {
                return;
            }
            state.is_reading = true;
        }
        let service = self.clone();
        tokio::spawn(async move {
            while let Some((file_name, stamp)) = service.next_unread().await {
                let (reader, name) = (service.clone(), file_name.clone());
                let error = match blocking(move || reader.read(&name, stamp)).await {
                    // It was deleted or replaced, or the server shuts down.
                    Ok(()) | Err(ImportError::Cancelled) => continue,
                    Err(error) => error,
                };
                let mut state = lock(&service.state);
                if let Some(archive) = state.archives.get_mut(&file_name).filter(|archive| archive.stamp == stamp) {
                    tracing::error!("Reading the AzuraCast backup {file_name} failed: {error}");
                    archive.condition = Condition::Failed(error, Instant::now());
                }
            }
        });
    }

    async fn next_unread(self: &Arc<Self>) -> Option<(String, Stamp)> {
        let service = self.clone();
        let next = blocking(move || {
            let mut state = lock(&service.state);
            if state.is_stopping {
                state.is_reading = false;
                return Ok(None);
            }
            service.refresh(&mut state)?;
            let next = state
                .archives
                .iter()
                .find(|(_, archive)| matches!(archive.condition, Condition::Unread))
                .map(|(name, archive)| (name.clone(), archive.stamp));
            state.is_reading = next.is_some();
            Ok(next)
        })
        .await;
        next.unwrap_or_else(|error| {
            tracing::error!("AzuraCast backups cannot be listed: {error}");
            lock(&self.state).is_reading = false;
            None
        })
    }

    /// Reads one archive and keeps the result next to it. An error is a
    /// failure of the server; an unusable archive is a result.
    fn read(&self, file_name: &str, stamp: Stamp) -> Result<(), ImportError> {
        let path = self.dir().join(file_name);
        let staging = self.work_dir().join(STAGING);
        remove_dir(&staging)?;
        create_private_dir(&staging)?;
        let unpacked = if self.note_attempt(file_name, stamp)? < MAX_ATTEMPTS {
            self.unpack(file_name, stamp, &path, &staging)
        } else {
            Err(ImportError::Invalid("the server stopped each time it read this file".into()))
        };
        Self::forget_attempt(&mut lock(&self.state))?;
        let problem = match unpacked {
            Ok(()) => None,
            Err(ImportError::TooOld) => Some(Problem::TooOld),
            Err(ImportError::Invalid(reason)) => Some(Problem::Invalid(reason)),
            Err(error) => {
                remove_dir(&staging)?;
                return Err(error);
            }
        };
        if problem.is_some() {
            remove_dir(&staging)?;
            create_private_dir(&staging)?;
        }
        let reading = Reading {
            app_version: VERSION.into(),
            stamp,
            problem: problem.clone(),
        };
        write_json(&staging.join(READING), &reading)?;

        let on_disk = path.symlink_metadata().and_then(|metadata| Stamp::of(&metadata)).ok();
        let mut state = lock(&self.state);
        if state.archives.get(file_name).map(|archive| archive.stamp) != Some(stamp) {
            // Deleted or replaced.
            return remove_dir(&staging);
        }
        if on_disk != Some(stamp) {
            // It changed while it was read, and is looked at anew.
            state.archives.remove(file_name);
            return remove_dir(&staging);
        }
        let target = self.work_dir().join(file_name);
        remove_dir(&target)?;
        std::fs::rename(&staging, &target).map_err(|error| ImportError::io(&target, error))?;
        let condition = match problem {
            None => Condition::Ready,
            Some(problem) => {
                let error = ImportError::from(problem);
                tracing::warn!("{file_name} cannot be imported: {error}");
                Condition::Unusable(error)
            }
        };
        state.archives.insert(file_name.to_owned(), Archive { stamp, condition });
        Ok(())
    }

    /// Notes that the reading of an archive begins, and returns how often that
    /// was the last that was heard of it.
    fn note_attempt(&self, file_name: &str, stamp: Stamp) -> Result<u32, ImportError> {
        let cache = self.work_dir().join(file_name);
        let note = cache.join(ATTEMPT);
        let before = read_json::<Attempt>(&note)
            .filter(|attempt| attempt.stamp == stamp && attempt.app_version == VERSION)
            .map_or(0, |attempt| attempt.number);
        let mut state = lock(&self.state);
        if state.is_stopping {
            return Err(ImportError::Cancelled);
        }
        create_private_dir(&cache)?;
        let attempt = Attempt {
            app_version: VERSION.into(),
            stamp,
            number: before + 1,
        };
        write_json(&note, &attempt)?;
        state.attempt = Some(note);
        Ok(before)
    }

    /// The reading ended, however it did, and the server is still there.
    fn forget_attempt(state: &mut State) -> Result<(), ImportError> {
        match state.attempt.take() {
            Some(note) => remove_file(&note),
            None => Ok(()),
        }
    }

    /// Stops reading archives, because the server shuts down. One that takes
    /// hours would otherwise look like one that brings the server down.
    pub fn stop_reading(&self) {
        let mut state = lock(&self.state);
        state.is_stopping = true;
        if let Err(error) = Self::forget_attempt(&mut state) {
            tracing::warn!("An AzuraCast backup was not put back: {error}");
        }
    }

    fn unpack(&self, file_name: &str, stamp: Stamp, path: &Path, target: &Path) -> Result<(), ImportError> {
        let dump = target.join(DUMP);
        let dir = self.dir();
        let contents = archive::open(path, &dump, &mut |_| {
            {
                let state = lock(&self.state);
                if state.is_stopping || state.archives.get(file_name).map(|archive| archive.stamp) != Some(stamp) {
                    return Err(ImportError::Cancelled);
                }
            }
            // The dump can be much larger than the archive says.
            require_space(&self.free_space, &dir, 0)
        })?;
        let source = reader::read(&dump)?;
        write_json(&target.join(INVENTORY), &inventory::take(&source, &contents))?;
        write_json(&target.join(CONTENTS), &contents)
    }

    /// Begins an upload of `announced` bytes, if there is room for it and
    /// nothing else has its name.
    pub(super) async fn receive(&self, file_name: &str, announced: u64) -> Result<Upload, ImportError> {
        check_name(file_name)?;
        let (dir, free_space) = (self.dir(), self.free_space.clone());
        let target = dir.join(file_name);
        blocking(move || {
            create_private_dir(&dir)?;
            if target.symlink_metadata().is_ok() {
                return Err(ImportError::NameTaken);
            }
            require_space(&free_space, &dir, announced)?;
            let (partial, file) = PartialFile::create(&dir).map_err(from_backup)?;
            Ok(Upload {
                file: file.into(),
                partial,
                announced,
                unchecked: 0,
                free_space,
            })
        })
        .await
    }

    /// Takes a complete upload and begins to read it.
    pub(super) async fn accept(self: &Arc<Self>, upload: Upload, file_name: String) -> Result<ArchiveInfo, ImportError> {
        let partial = upload.finish().await?;
        let service = self.clone();
        let info = blocking(move || {
            let target = service.dir().join(&file_name);
            // Two uploads with one name must not both find it free.
            let mut state = lock(&service.state);
            partial.publish(&target).map_err(from_backup)?;
            let stamp = target
                .symlink_metadata()
                .and_then(|metadata| Stamp::of(&metadata))
                .map_err(|error| ImportError::io(&target, error))?;
            let archive = Archive {
                stamp,
                condition: Condition::Unread,
            };
            let info = archive.describe(&file_name);
            state.archives.insert(file_name, archive);
            Ok(info)
        })
        .await?;
        self.read_archives();
        Ok(info)
    }

    /// Deletes an archive with everything that was read from it. If it is
    /// being read, that stops.
    pub(super) async fn delete(self: &Arc<Self>, file_name: String) -> Result<(), ImportError> {
        check_name(&file_name)?;
        let service = self.clone();
        blocking(move || {
            let mut state = lock(&service.state);
            if state.is_importing(&file_name) {
                return Err(ImportError::Running);
            }
            let path = service.dir().join(&file_name);
            if !path.symlink_metadata().is_ok_and(|metadata| metadata.is_file()) {
                return Err(ImportError::NotFound);
            }
            std::fs::remove_file(&path).map_err(|error| ImportError::io(&path, error))?;
            state.archives.remove(&file_name);
            remove_dir(&service.work_dir().join(&file_name))
        })
        .await
    }

    /// Asks the import to stop, if there is one.
    pub(super) fn cancel(&self) {
        if let Some(import) = &lock(&self.state).import {
            import.monitor.cancel();
        }
    }

    /// Starts an import and returns its id.
    pub(super) async fn start(
        self: &Arc<Self>,
        db: PgPool,
        tls: Arc<TlsService>,
        file_name: String,
        selection: Selection,
        user_id: Uuid,
    ) -> Result<Uuid, AppError> {
        check_name(&file_name)?;
        let (service, name) = (self.clone(), file_name.clone());
        let (selection, stamp) = blocking(move || {
            let mut state = lock(&service.state);
            if state.import.is_some() {
                return Err(ImportError::Running);
            }
            service.refresh(&mut state)?;
            let stamp = state.ready(&name)?;
            let inventory: Inventory = read_cached(&service.work_dir().join(&name), INVENTORY)?;
            validate(&selection, &inventory)?;
            Ok((selection, stamp))
        })
        .await?;
        let (import, turn) = self.begin(file_name, stamp).await?;
        let id = import.id;
        let (settled, answer) = oneshot::channel();
        // The task has the turn, so a request that breaks off cannot take it
        // along. Nothing is awaited after the import was noted.
        tokio::spawn(self.clone().run(db, tls, import, turn, selection, user_id, settled));
        answer.await.unwrap_or_else(|_| Err(ImportError::Failed("Internal error".into())))?;
        Ok(id)
    }

    async fn begin(&self, file_name: String, stamp: Stamp) -> Result<(Running, Lock), AppError> {
        // A restore would replace what is being imported.
        let dir = PathBuf::from(&self.config.backup_dir);
        let turn = blocking(move || Ok(Lock::take(&dir))).await?;
        let mut state = lock(&self.state);
        if state.import.is_some() {
            return Err(ImportError::Running.into());
        }
        if state.ready(&file_name)? != stamp {
            return Err(ImportError::NotReady.into());
        }
        // Only now: it is also taken by an import that runs.
        let turn = turn?;
        let import = Running {
            id: Uuid::new_v4(),
            file_name,
            started_at: Utc::now(),
            monitor: Arc::new(Monitor::new()),
        };
        state.import = Some(import.clone());
        Ok((import, turn))
    }

    /// `settled` learns whether nothing of an earlier import is in the way.
    async fn run(
        self: Arc<Self>,
        db: PgPool,
        tls: Arc<TlsService>,
        import: Running,
        turn: Lock,
        selection: Selection,
        user_id: Uuid,
        settled: oneshot::Sender<Result<(), ImportError>>,
    ) {
        // This import would overwrite the only note of it.
        match guarded(self.settle_marker(&db)).await {
            Ok(None) => {}
            Ok(Some(report)) => lock(&self.state).last_import = Some(report),
            Err(error) => {
                self.release(turn, None);
                let _ = settled.send(Err(error));
                return;
            }
        }
        let _ = settled.send(Ok(()));
        let station_ids: HashMap<_, _> = selection.stations.iter().map(|station| (station.id, Uuid::new_v4())).collect();
        let mut marker = Marker {
            id: import.id,
            file_name: import.file_name,
            started_at: import.started_at,
            station_ids: station_ids.values().copied().collect(),
            transaction: None,
        };
        let monitor = import.monitor;
        let replaces_settings = selection.settings;
        tracing::info!("Importing the AzuraCast backup {}", marker.file_name);
        let saved = guarded(self.save(&db, &mut marker, &monitor, station_ids, selection, user_id)).await;
        let report = match saved {
            Ok(imported) => {
                tracing::info!("Imported the AzuraCast backup {}", marker.file_name);
                if replaces_settings {
                    reload(&tls, &db).await;
                }
                self.add_statistics(&db, imported).await
            }
            Err(error) => {
                let report = self.give_up(&db, &marker, &monitor, error).await;
                if replaces_settings && report.state == ReportState::Completed {
                    reload(&tls, &db).await;
                }
                report
            }
        };
        self.release(turn, Some(report));
    }

    /// Lets the next import begin.
    fn release(&self, turn: Lock, report: Option<Report>) {
        let mut state = lock(&self.state);
        if report.is_some() {
            state.last_import = report;
        }
        drop(turn);
        state.import = None;
    }

    /// Everything up to the commit. The statistics follow, because the
    /// transaction locks what it refers to: nobody could delete a song until
    /// millions of rows are saved.
    async fn save(
        &self,
        db: &PgPool,
        marker: &mut Marker,
        monitor: &Arc<Monitor>,
        station_ids: HashMap<i64, Uuid>,
        selection: Selection,
        user_id: Uuid,
    ) -> Result<Imported, ImportError> {
        self.save_marker(marker).await?;
        let cache = self.work_dir().join(&marker.file_name);
        let (dump, contents, source) = blocking(move || {
            let dump = cache.join(DUMP);
            let source = reader::read(&dump)?;
            Ok((dump, read_cached::<Contents>(&cache, CONTENTS)?, source))
        })
        .await?;
        let job = Arc::new(Job {
            archive: self.dir().join(&marker.file_name),
            dump,
            contents,
            source,
            selection,
            config: self.config.clone(),
            user_id,
            station_ids,
            monitor: monitor.clone(),
        });
        monitor.check()?;
        let needed = media::needed_bytes(db, &job).await?;
        blocking(move || check_space(&needed)).await?;
        let mut files = media::import(db, &job).await?;

        monitor.begin(Phase::Saving, 0);
        let mut saved = Saved::default();
        let mut tx = db.begin().await.db_error("failed to begin an import")?;
        let begun = match stations::keep_songs(&mut tx, &mut files).await {
            Ok(()) => stations::save(&mut tx, &job, &files, &mut saved).await,
            Err(error) => Err(error),
        };
        if let Err(error) = begun {
            // It passes them on at its end, with the names of the stations.
            for notice in &files.notices {
                monitor.notice_count(None, notice.code, None, notice.count.unwrap_or_default());
            }
            return Err(error);
        }
        programming::save(&mut tx, &job, &files, &mut saved).await?;
        accounts::save(&mut tx, &job, &saved).await?;
        server::save(&mut tx, &job).await?;
        monitor.check()?;
        let mut report = Report {
            id: marker.id,
            file_name: marker.file_name.clone(),
            state: ReportState::Completed,
            error: None,
            error_code: None,
            started_at: marker.started_at,
            finished_at: Utc::now(),
            counts: monitor.counts(),
            stations: job
                .stations()
                .map(|(station, _, id)| ImportedStation {
                    id,
                    name: saved.station_names.get(&station.id).unwrap_or(&station.name).clone(),
                })
                .collect(),
            notices: monitor.notices(),
        };
        if has_statistics(&job) {
            // Replaced when they are there.
            note_incomplete(&mut report.notices);
        }
        // Before the commit: a crash right after it must not lose the report.
        // Until then the marker says that it is not true yet.
        self.save_report(&report).await?;
        marker.transaction = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
            .fetch_one(&mut *tx)
            .await
            .db_error("failed to name the transaction of an import")?;
        self.save_marker(marker).await?;
        tx.commit().await.db_error("failed to save an import")?;
        if let Err(error) = self.remove_marker().await {
            tracing::error!("The next start will look at a finished import again: {error}");
        }
        Ok(Imported { job, files, saved, report })
    }

    /// Saves the play history and the listeners, which can take long, batch by
    /// batch. Whatever happens here, the stations stay.
    async fn add_statistics(&self, db: &PgPool, imported: Imported) -> Report {
        let Imported {
            job,
            files,
            saved,
            mut report,
        } = imported;
        if !has_statistics(&job) {
            return report;
        }
        job.monitor.begin(Phase::Statistics, 0);
        let result = guarded(async {
            job.monitor.check()?;
            statistics::save(db, &job, &files, &saved).await
        })
        .await;
        report.finished_at = Utc::now();
        report.counts = job.monitor.counts();
        report.notices = job.monitor.notices();
        if let Err(error) = result {
            match error {
                ImportError::Cancelled => tracing::info!("The statistics of {} were cancelled", report.file_name),
                error => tracing::error!("The statistics of {} were not imported completely: {error}", report.file_name),
            }
            note_incomplete(&mut report.notices);
        }
        if let Err(error) = self.save_report(&report).await {
            tracing::error!("After a restart the last import will seem incomplete: {error}");
        }
        report
    }

    /// Tidies up after an import that failed or was cancelled.
    async fn give_up(&self, db: &PgPool, marker: &Marker, monitor: &Monitor, error: ImportError) -> Report {
        // Songs are saved one by one and stay.
        let counts = Counts {
            songs: monitor.counts().songs,
            ..Counts::default()
        };
        let report = marker.failed(&error, counts, about_songs(monitor.notices()));
        match error {
            ImportError::Cancelled => tracing::info!("The import of {} was cancelled", marker.file_name),
            error => tracing::error!("The import of {} failed: {error}", marker.file_name),
        }
        let settled = async {
            let was_saved = self.discard_unsaved(db, marker).await?;
            if was_saved {
                // Only the answer to the commit was lost.
                let work = self.work_dir();
                let completed = blocking(move || read_cached::<Report>(&work, LAST_REPORT)).await?;
                self.remove_marker().await?;
                return Ok(completed);
            }
            self.save_report(&report).await?;
            self.remove_marker().await?;
            Ok::<Report, ImportError>(report.clone())
        }
        .await;
        settled.unwrap_or_else(|error| {
            tracing::error!("The next start will tidy up after the import: {error}");
            report
        })
    }

    /// Deletes the files of stations that did not get into the database.
    /// Returns whether the import did, which is all or nothing.
    async fn discard_unsaved(&self, db: &PgPool, marker: &Marker) -> Result<bool, ImportError> {
        // First, because the stations cannot be seen while the commit is still
        // under way.
        let was_committed = self.was_committed(db, marker).await?;
        let saved: HashSet<Uuid> = sqlx::query_scalar("SELECT id FROM stations WHERE id = ANY($1)")
            .bind(&marker.station_ids)
            .fetch_all(db)
            .await
            .db_error("failed to look for imported stations")?
            .into_iter()
            .collect();
        let lost: Vec<Uuid> = marker.station_ids.iter().copied().filter(|id| !saved.contains(id)).collect();
        media::discard(&self.config, &lost).await;
        Ok(was_committed || !saved.is_empty())
    }

    /// Whether PostgreSQL knows that the import was committed.
    async fn was_committed(&self, db: &PgPool, marker: &Marker) -> Result<bool, ImportError> {
        /// What it answers about a transaction that is still to come.
        const INVALID_PARAMETER: &str = "22023";
        let Some(transaction) = &marker.transaction else {
            // It did not get as far as the commit.
            return Ok(false);
        };
        let deadline = Instant::now() + COMMIT_PATIENCE;
        loop {
            let status: Result<Option<String>, _> = sqlx::query_scalar("SELECT pg_xact_status($1::xid8)")
                .bind(transaction)
                .fetch_one(db)
                .await;
            let status = match status {
                // The database was moved to another server since.
                Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some(INVALID_PARAMETER) => None,
                status => status.db_error("failed to look for the transaction of an import")?,
            };
            match status.as_deref() {
                Some("committed") => return Ok(true),
                Some("in progress") if Instant::now() < deadline => tokio::time::sleep(Duration::from_millis(100)).await,
                Some("in progress") => return Err(ImportError::Failed("The database is still saving an import".into())),
                // It was rolled back, or is so old that this is forgotten.
                _ => return Ok(false),
            }
        }
    }

    async fn save_report(&self, report: &Report) -> Result<(), ImportError> {
        let (path, report) = (self.work_dir().join(LAST_REPORT), report.clone());
        blocking(move || write_json(&path, &report)).await
    }

    async fn save_marker(&self, marker: &Marker) -> Result<(), ImportError> {
        let (path, marker) = (self.work_dir().join(MARKER), marker.clone());
        blocking(move || write_json(&path, &marker)).await
    }

    async fn remove_marker(&self) -> Result<(), ImportError> {
        let path = self.work_dir().join(MARKER);
        blocking(move || remove_file(&path)).await
    }

    /// Settles what the previous run left behind. Runs before the first
    /// request.
    pub async fn recover(&self, db: &PgPool) {
        if let Err(error) = self.settle_previous(db).await {
            tracing::error!("Cleaning up after an earlier import from AzuraCast failed: {error}");
        }
    }

    async fn settle_previous(&self, db: &PgPool) -> Result<(), ImportError> {
        let (dir, work, since) = (self.dir(), self.work_dir(), self.created_at);
        let last = blocking(move || {
            if !dir.exists() {
                return Ok(None);
            }
            PartialFile::remove_abandoned(&dir, since).map_err(|error| ImportError::io(&dir, error))?;
            remove_dir(&work.join(STAGING))?;
            remove_dir(&work.join(COVERS))?;
            Ok(read_json::<Report>(&work.join(LAST_REPORT)))
        })
        .await?;
        let settled = self.settle_marker(db).await?;
        lock(&self.state).last_import = settled.or(last);
        Ok(())
    }

    /// Finds out how an import ended that could not note it, and returns its
    /// report. `None` when there is none.
    async fn settle_marker(&self, db: &PgPool) -> Result<Option<Report>, ImportError> {
        let work = self.work_dir();
        let (marker, last) = blocking(move || {
            Ok((
                read_json::<Marker>(&work.join(MARKER)),
                read_json::<Report>(&work.join(LAST_REPORT)),
            ))
        })
        .await?;
        let Some(marker) = marker else {
            return Ok(None);
        };
        let was_saved = self.discard_unsaved(db, &marker).await?;
        // A report of success is written before it is true.
        let is_true = |report: &Report| report.id == marker.id && (was_saved || report.state != ReportState::Completed);
        let report = match last.filter(is_true) {
            Some(report) => report,
            None => {
                tracing::warn!("The server stopped while it imported {}", marker.file_name);
                let report = marker.failed(&ImportError::Interrupted, Counts::default(), Vec::new());
                self.save_report(&report).await?;
                report
            }
        };
        self.remove_marker().await?;
        Ok(Some(report))
    }
}

/// Whether something follows after the commit.
fn has_statistics(job: &Job) -> bool {
    job.stations().any(|(_, choice, _)| choice.history)
}

/// Adds the notice that a part of the statistics is missing.
fn note_incomplete(notices: &mut Vec<Notice>) {
    // Behind the others about the server.
    let place = notices.iter().take_while(|notice| notice.station.is_none()).count();
    notices.insert(
        place,
        Notice {
            code: NoticeCode::StatisticsIncomplete,
            station: None,
            name: None,
            count: None,
        },
    );
}

/// What is still true when only songs are left of an import. The stations of
/// these notices do not exist, so they are about the server.
fn about_songs(notices: Vec<Notice>) -> Vec<Notice> {
    let mut counts = BTreeMap::new();
    for notice in notices {
        if matches!(
            notice.code,
            NoticeCode::MediaUnusable | NoticeCode::ManualCuePoints | NoticeCode::CoversFailed
        ) {
            *counts.entry(notice.code).or_insert(0) += notice.count.unwrap_or_default();
        }
    }
    let about_server = |(code, count)| Notice {
        code,
        station: None,
        name: None,
        count: Some(count),
    };
    counts.into_iter().map(about_server).collect()
}

/// The public address is among the imported settings.
async fn reload(tls: &Arc<TlsService>, db: &PgPool) {
    if let Err(error) = tls.reload(db).await {
        tracing::error!("The imported settings for HTTPS apply after a restart only: {error}");
    }
}

fn remove_file(path: &Path) -> Result<(), ImportError> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(ImportError::io(path, error)),
        _ => Ok(()),
    }
}

/// Whether everything chosen is in the archive.
fn validate(selection: &Selection, inventory: &Inventory) -> Result<(), ImportError> {
    let invalid = |reason: String| Err(ImportError::SelectionInvalid(reason));
    if !selection.accounts && !selection.settings && selection.stations.is_empty() {
        return invalid("nothing is chosen".into());
    }
    let mut chosen = HashSet::new();
    for choice in &selection.stations {
        let Some(station) = inventory.stations.iter().find(|station| station.id == choice.id) else {
            return invalid(format!("there is no station {}", choice.id));
        };
        if !chosen.insert(choice.id) {
            return invalid(format!("the station {} is chosen twice", choice.id));
        }
        let mut playlists = HashSet::new();
        for id in &choice.playlists {
            if !station.playlists.iter().any(|playlist| playlist.id == *id) {
                return invalid(format!("the station {} has no playlist {id}", choice.id));
            }
            if !playlists.insert(id) {
                return invalid(format!("the playlist {id} is chosen twice"));
            }
        }
        if let MediaChoice::Folders { folders } = &choice.media {
            let is_known = |path: &str| station.media.folders.iter().any(|folder| folder.path == path);
            if let Some(unknown) = folders.iter().find(|path| !is_known(path.as_str())) {
                return invalid(format!("the station {} has no folder {unknown:?}", choice.id));
            }
        }
    }
    Ok(())
}

fn check_space(needed: &[(PathBuf, u64)]) -> Result<(), ImportError> {
    // Directories on one file system share its space.
    let mut file_systems: HashMap<u64, (u64, u64)> = HashMap::new();
    for (dir, bytes) in needed {
        if *bytes == 0 {
            continue;
        }
        let failed = |error| ImportError::io(dir, error);
        std::fs::create_dir_all(dir).map_err(failed)?;
        let device = std::fs::metadata(dir).map_err(failed)?.dev();
        let free = free_bytes(dir).map_err(from_backup)?;
        let (needed, _) = file_systems.entry(device).or_insert((RESERVED_BYTES, free));
        *needed = needed.saturating_add(*bytes);
    }
    match file_systems.into_values().find(|(needed, free)| needed > free) {
        Some((needed, free)) => Err(ImportError::NoSpace { needed, free }),
        None => Ok(()),
    }
}

/// What this version found in this file before, if it did.
fn read_before(cache: &Path, stamp: Stamp) -> Condition {
    match read_json::<Reading>(&cache.join(READING)) {
        Some(reading) if reading.stamp == stamp && reading.app_version == VERSION => match reading.problem {
            None => Condition::Ready,
            Some(problem) => Condition::Unusable(problem.into()),
        },
        _ => Condition::Growing,
    }
}

fn read_cached<T: for<'de> Deserialize<'de>>(dir: &Path, name: &str) -> Result<T, ImportError> {
    let path = dir.join(name);
    read_json(&path).ok_or_else(|| ImportError::Failed(format!("{} is missing or damaged", path.display())))
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    let content = match std::fs::read(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return None,
        result => result.map_err(|error| error.to_string()),
    };
    content
        .and_then(|content| serde_json::from_slice(&content).map_err(|error| error.to_string()))
        .inspect_err(|error| tracing::error!("{} is unreadable: {error}", path.display()))
        .ok()
}

/// Replaces the file as a whole. Only the owner can read it.
fn write_json(path: &Path, value: &impl Serialize) -> Result<(), ImportError> {
    let failed = |error| ImportError::io(path, error);
    let temporary = path.with_extension("tmp");
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)
        .map_err(failed)?;
    let mut writer = BufWriter::new(file);
    serde_json::to_writer(&mut writer, value).map_err(|error| failed(error.into()))?;
    let file = writer.into_inner().map_err(|error| failed(error.into_error()))?;
    file.sync_all().map_err(failed)?;
    std::fs::rename(&temporary, path).map_err(failed)
}

/// Backups contain passwords and keys.
fn create_private_dir(dir: &Path) -> Result<(), ImportError> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|error| ImportError::io(dir, error))
}

fn remove_dir(dir: &Path) -> Result<(), ImportError> {
    match std::fs::remove_dir_all(dir) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(ImportError::io(dir, error)),
        _ => Ok(()),
    }
}
