use std::collections::HashMap;
use std::fs::{DirBuilder, File, TryLockError};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Local, Utc};
use sqlx::PgPool;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::archive::{free_bytes, Archive, Includes, PartialFile};
use super::create::create;
use super::error::{blocking, BackupError};
use super::models::{Backup, BackupStatus, RunningBackup, Trigger};
use super::{repository, restore, schedule};
use crate::config::Config;
use crate::errors::AppError;
use crate::events::{EventBus, EventData};

/// The right to make or restore a backup, or to import one of AzuraCast. Also
/// excludes other processes: the command line works next to a running server.
pub(crate) struct Lock {
    /// Closing it gives the lock back.
    _file: File,
}

impl Lock {
    pub fn take(dir: &Path) -> Result<Self, BackupError> {
        // Backups contain passwords and keys.
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|error| BackupError::io(dir, error))?;
        let path = dir.join(".lock");
        let file = File::create(&path).map_err(|error| BackupError::io(&path, error))?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => Err(BackupError::Running),
            Err(TryLockError::Error(error)) => Err(BackupError::io(&path, error)),
        }
    }

    pub async fn wait(dir: &Path, patience: Duration) -> Result<Self, BackupError> {
        let deadline = tokio::time::Instant::now() + patience;
        loop {
            match Self::take(dir) {
                Err(BackupError::Running) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                result => return result,
            }
        }
    }
}

/// Names that are safe in paths, headers and shells.
pub(super) fn check_name(name: &str) -> Result<(), BackupError> {
    let valid = name.len() <= 100
        && name.ends_with(".zip")
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if valid {
        Ok(())
    } else {
        Err(BackupError::NameInvalid)
    }
}

struct Running {
    started_at: DateTime<Utc>,
    written: Arc<AtomicU64>,
}

/// What was read from a file, valid for as long as it does not change.
struct Known {
    modified: SystemTime,
    backup: Backup,
}

/// The one backup or restore that may run at a time.
pub struct BackupService {
    config: Config,
    started_at: SystemTime,
    running: Mutex<Option<Running>>,
    known: Mutex<HashMap<String, Known>>,
    /// Held from the request of a restore until the process is replaced.
    restoring: Mutex<Option<Lock>>,
    restart: watch::Sender<bool>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

impl BackupService {
    pub fn new(config: &Config) -> Arc<Self> {
        Arc::new(Self {
            config: config.clone(),
            started_at: SystemTime::now(),
            running: Mutex::default(),
            known: Mutex::default(),
            restoring: Mutex::default(),
            restart: watch::Sender::new(false),
        })
    }

    pub(super) fn dir(&self) -> PathBuf {
        PathBuf::from(&self.config.backup_dir)
    }

    /// Starts a backup. The task ends when it is complete and recorded.
    pub(super) async fn start(
        self: &Arc<Self>,
        db: PgPool,
        events: Arc<EventBus>,
        trigger: Trigger,
        includes: Includes,
    ) -> Result<JoinHandle<()>, AppError> {
        let dir = self.dir();
        let turn = blocking(move || Lock::take(&dir)).await?;
        let (id, started_at) = (Uuid::new_v4(), Utc::now());
        repository::insert_run(&db, id, trigger, started_at).await?;
        let written = Arc::new(AtomicU64::new(0));
        *lock(&self.running) = Some(Running {
            started_at,
            written: written.clone(),
        });
        let service = self.clone();
        Ok(tokio::spawn(async move {
            let result = create(&db.connect_options(), &service.config, trigger, includes, written).await;
            let recorded = match &result {
                Ok(created) => {
                    tracing::info!("Made the backup {} ({} bytes)", created.file_name, created.bytes);
                    repository::finish_run(&db, id, Ok((&created.file_name, created.bytes))).await
                }
                Err(error) => {
                    tracing::error!("The backup failed: {error}");
                    repository::finish_run(&db, id, Err(error)).await
                }
            };
            if let Err(error) = recorded {
                tracing::error!("The result of a backup was not recorded: {error}");
            }
            if result.is_ok() && trigger == Trigger::Schedule {
                if let Err(error) = service.delete_surplus(&db).await {
                    tracing::error!("Old backups were not deleted: {error}");
                }
            }
            *lock(&service.running) = None;
            drop(turn);
            events.publish(
                None,
                match result {
                    Ok(created) => EventData::BackupCompleted {
                        file_name: created.file_name,
                        bytes: created.bytes as i64,
                    },
                    Err(error) => EventData::BackupFailed { error: error.to_string() },
                },
            );
        }))
    }

    /// Deletes scheduled backups beyond the number to keep.
    async fn delete_surplus(&self, db: &PgPool) -> Result<(), AppError> {
        let keep_count = repository::load_settings(db).await?.keep_count;
        let mut existing = Vec::new();
        for file_name in repository::scheduled_files(db).await? {
            if tokio::fs::try_exists(self.dir().join(&file_name)).await.unwrap_or(true) {
                existing.push(file_name);
            }
        }
        for file_name in schedule::surplus(&existing, keep_count) {
            self.delete(db, file_name).await?;
            tracing::info!("Deleted the old backup {file_name}");
        }
        repository::prune_runs(db).await
    }

    pub(super) async fn delete(&self, db: &PgPool, file_name: &str) -> Result<(), AppError> {
        if lock(&self.restoring).is_some() {
            return Err(BackupError::Running.into());
        }
        let path = self.existing(file_name).await?;
        tokio::fs::remove_file(&path).await.map_err(|error| BackupError::io(&path, error))?;
        repository::forget_file(db, file_name).await
    }

    /// The path of a backup that exists.
    pub(super) async fn existing(&self, file_name: &str) -> Result<PathBuf, BackupError> {
        check_name(file_name)?;
        let path = self.dir().join(file_name);
        match tokio::fs::symlink_metadata(&path).await {
            Ok(metadata) if metadata.is_file() => Ok(path),
            _ => Err(BackupError::NotFound),
        }
    }

    pub(super) async fn status(self: &Arc<Self>, db: &PgPool) -> Result<BackupStatus, AppError> {
        let settings = repository::load_settings(db).await?;
        let service = self.clone();
        let (free_bytes, backups) = blocking(move || {
            let dir = service.dir();
            std::fs::create_dir_all(&dir).map_err(|error| BackupError::io(&dir, error))?;
            Ok((free_bytes(&dir)?, service.list(&dir)?))
        })
        .await?;
        let running = lock(&self.running).as_ref().map(|running| RunningBackup {
            started_at: running.started_at,
            bytes: running.written.load(Ordering::Relaxed),
        });
        Ok(BackupStatus {
            next_run_at: schedule::next(&settings, &Local::now()).map(|moment| moment.to_utc()),
            settings,
            running,
            last_run: repository::last_run(db, false).await?,
            last_restore: repository::last_run(db, true).await?,
            free_bytes,
            backups,
        })
    }

    fn list(&self, dir: &Path) -> Result<Vec<Backup>, BackupError> {
        let failed = |error| BackupError::io(dir, error);
        let mut known = lock(&self.known);
        let mut found = HashMap::new();
        for entry in std::fs::read_dir(dir).map_err(failed)? {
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
            let modified = metadata.modified().map_err(failed)?;
            let unchanged = known
                .remove(&file_name)
                .filter(|known| known.modified == modified && known.backup.bytes == metadata.len());
            let known = unchanged.unwrap_or_else(|| Known {
                modified,
                backup: describe(&entry.path(), file_name.clone(), metadata.len(), modified),
            });
            found.insert(file_name, known);
        }
        let mut backups: Vec<_> = found.values().map(|known| known.backup.clone()).collect();
        backups.sort_by_key(|backup| std::cmp::Reverse(backup.created_at));
        *known = found;
        Ok(backups)
    }

    /// Accepts an unfinished upload as a backup if it is one.
    pub(super) async fn accept(&self, partial: PartialFile, file_name: String) -> Result<Backup, BackupError> {
        let target = self.dir().join(&file_name);
        blocking(move || {
            Archive::open(partial.path())?.manifest.check_schema()?;
            partial.publish(&target)?;
            let metadata = target.metadata().map_err(|error| BackupError::io(&target, error))?;
            let modified = metadata.modified().map_err(|error| BackupError::io(&target, error))?;
            Ok(describe(&target, file_name, metadata.len(), modified))
        })
        .await
    }

    /// Checks the backup and lets the server restart to restore it.
    pub(super) async fn request_restore(&self, file_name: &str) -> Result<Uuid, BackupError> {
        let path = self.existing(file_name).await?;
        let (config, dir, name) = (self.config.clone(), self.dir(), file_name.to_owned());
        let (turn, id) = blocking(move || {
            let turn = Lock::take(&dir)?;
            restore::check(&path, &config)?;
            Ok((turn, restore::request(&dir, &name)?))
        })
        .await?;
        *lock(&self.restoring) = Some(turn);
        self.restart.send_replace(true);
        Ok(id)
    }

    /// Whether the server shall come back after it shut down.
    pub fn is_restarting(&self) -> bool {
        *self.restart.borrow()
    }

    pub async fn restart_requested(&self) {
        // The sender lives as long as `self`.
        let _ = self.restart.subscribe().wait_for(|requested| *requested).await;
    }

    /// The activity log is written in the background. Waits until it names who
    /// asked for the restore, because the restart ends that task. Meanwhile
    /// the server must still use the old database.
    pub async fn wait_for_log_entry(&self, db: &PgPool) {
        const PATIENCE: Duration = Duration::from_secs(5);
        let since = DateTime::<Utc>::from(self.started_at);
        let written = async {
            while !repository::restore_is_logged(db, since).await? {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Ok::<_, AppError>(())
        };
        if !matches!(tokio::time::timeout(PATIENCE, written).await, Ok(Ok(()))) {
            tracing::warn!("The activity log does not say who asked for the restore");
        }
    }

    /// Settles what the previous run left behind.
    async fn recover(&self, db: &PgPool, events: &EventBus) -> Result<(), AppError> {
        restore::save_failure(db, &self.dir()).await?;
        if repository::close_interrupted(db, self.started_at.into()).await? > 0 {
            let error = BackupError::Interrupted.to_string();
            events.publish(None, EventData::BackupFailed { error });
        }
        let (dir, started_at) = (self.dir(), self.started_at);
        blocking(move || {
            // Otherwise the files may belong to a backup made on the command line.
            if let Ok(_turn) = Lock::take(&dir) {
                PartialFile::remove_abandoned(&dir, started_at).map_err(|error| BackupError::io(&dir, error))?;
            }
            Ok(())
        })
        .await?;
        Ok(())
    }

    async fn make_scheduled(self: &Arc<Self>, db: &PgPool, events: &Arc<EventBus>) -> Result<(), AppError> {
        let settings = repository::load_settings(db).await?;
        if !schedule::is_due(&settings, repository::schedule_done_until(db).await?, &Local::now()) {
            return Ok(());
        }
        let includes = Includes {
            music: settings.include_music,
            recordings: settings.include_recordings,
        };
        match self.start(db.clone(), events.clone(), Trigger::Schedule, includes).await {
            Ok(task) => {
                let _ = task.await;
                Ok(())
            }
            // It is still due the next time.
            Err(error) if error.code() == BackupError::Running.code() => Ok(()),
            Err(error) => Err(error),
        }
    }
}

fn describe(path: &Path, file_name: String, bytes: u64, modified: SystemTime) -> Backup {
    match Archive::open(path) {
        Ok(Archive { manifest, .. }) => Backup {
            restorable: manifest.check_schema().is_ok(),
            file_name,
            created_at: manifest.created_at,
            bytes,
            trigger: Some(manifest.trigger),
            app_version: manifest.app_version,
            schema_version: manifest.schema_version,
            includes_music: manifest.includes_music,
            includes_recordings: manifest.includes_recordings,
        },
        Err(error) => {
            tracing::warn!("{file_name} is not a usable backup: {error}");
            Backup {
                file_name,
                created_at: modified.into(),
                bytes,
                trigger: None,
                app_version: String::new(),
                schema_version: 0,
                includes_music: false,
                includes_recordings: false,
                restorable: false,
            }
        }
    }
}

/// How late a scheduled backup may start.
const INTERVAL: Duration = Duration::from_secs(20);

/// Makes the scheduled backups for the lifetime of the process.
pub fn spawn_schedule(db: PgPool, backups: Arc<BackupService>, events: Arc<EventBus>) {
    tokio::spawn(async move {
        if let Err(error) = backups.recover(&db, &events).await {
            tracing::error!("Cleaning up after earlier backups failed: {error}");
        }
        let mut interval = tokio::time::interval(INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            if let Err(error) = backups.make_scheduled(&db, &events).await {
                tracing::error!("The scheduled backup was not started: {error}");
            }
        }
    });
}
