use std::path::Path;

use crate::errors::AppError;

/// Why a backup or a restore could not be made.
#[derive(Debug)]
pub enum BackupError {
    /// Another backup, restore or import has the turn, maybe of another
    /// process.
    Running,
    NotFound,
    NameInvalid,
    NameTaken,
    NoSpace {
        needed: u64,
        free: u64,
    },
    /// Not a backup, or a damaged one.
    Invalid(String),
    /// Made by a newer version of Surcast.
    TooNew(String),
    /// The database was replaced, but some files were not.
    FilesIncomplete(String),
    /// The process died in the middle.
    Interrupted,
    Failed(String),
}

impl BackupError {
    /// Stable name, also stored with failed runs.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Running => "BACKUP_RUNNING",
            Self::NotFound => "BACKUP_NOT_FOUND",
            Self::NameInvalid => "BACKUP_NAME_INVALID",
            Self::NameTaken => "BACKUP_NAME_TAKEN",
            Self::NoSpace { .. } => "BACKUP_NO_SPACE",
            Self::Invalid(_) => "BACKUP_INVALID",
            Self::TooNew(_) => "BACKUP_TOO_NEW",
            Self::FilesIncomplete(_) => "BACKUP_FILES_INCOMPLETE",
            Self::Interrupted => "BACKUP_INTERRUPTED",
            Self::Failed(_) => "BACKUP_FAILED",
        }
    }

    pub fn io(path: &Path, error: std::io::Error) -> Self {
        Self::Failed(format!("{}: {error}", path.display()))
    }
}

impl std::fmt::Display for BackupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const MIB: u64 = 1024 * 1024;
        match self {
            Self::Running => f.write_str("Another backup, restore or import is running"),
            Self::NotFound => f.write_str("Backup not found"),
            Self::NameInvalid => {
                f.write_str("The name of a backup ends in .zip and contains only letters, digits, '.', '-' and '_', at most 100 characters")
            }
            Self::NameTaken => f.write_str("There is already a backup with this name"),
            Self::NoSpace { needed, free } => write!(
                f,
                "Not enough free disk space: {} MiB needed, {} MiB available",
                needed.div_ceil(MIB),
                free / MIB
            ),
            Self::Invalid(reason) => write!(f, "Not a usable backup: {reason}"),
            Self::TooNew(reason) => write!(f, "The backup was made by a newer version of Surcast: {reason}"),
            Self::FilesIncomplete(reason) => write!(f, "The database was restored, but not all files: {reason}"),
            Self::Interrupted => f.write_str("The server stopped before this was finished"),
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}

impl From<sqlx::Error> for BackupError {
    fn from(error: sqlx::Error) -> Self {
        Self::Failed(format!("Database: {error}"))
    }
}

impl From<BackupError> for AppError {
    fn from(error: BackupError) -> Self {
        let message = error.to_string();
        match error {
            BackupError::Running | BackupError::NameTaken | BackupError::NoSpace { .. } => Self::conflict(message),
            BackupError::NotFound => Self::not_found(message),
            BackupError::NameInvalid | BackupError::Invalid(_) | BackupError::TooNew(_) => Self::bad_request(message),
            BackupError::FilesIncomplete(_) | BackupError::Interrupted | BackupError::Failed(_) => {
                tracing::error!("Backup: {message}");
                Self::internal(message)
            }
        }
        .with_code(error.code())
    }
}

/// Runs file work outside the async runtime.
pub(super) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, BackupError> + Send + 'static) -> Result<T, BackupError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(BackupError::Failed(format!("Internal error: {error}"))))
}
