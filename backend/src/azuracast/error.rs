use std::path::Path;

use crate::errors::AppError;

/// Why an archive cannot be used, or an import did not finish.
#[derive(Debug, Clone)]
pub(super) enum ImportError {
    /// Another import has the turn.
    Running,
    NotFound,
    NameInvalid,
    NameTaken,
    NoSpace {
        needed: u64,
        free: u64,
    },
    /// Not a backup of AzuraCast, or a damaged one.
    Invalid(String),
    /// Made by a version of AzuraCast whose database cannot be read.
    TooOld,
    /// The archive was not read yet.
    NotReady,
    SelectionInvalid(String),
    Cancelled,
    /// The server stopped in the middle.
    Interrupted,
    Failed(String),
}

impl ImportError {
    /// Stable name, also stored with the last import.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Running => "AZURACAST_RUNNING",
            Self::NotFound => "AZURACAST_NOT_FOUND",
            Self::NameInvalid => "AZURACAST_NAME_INVALID",
            Self::NameTaken => "AZURACAST_NAME_TAKEN",
            Self::NoSpace { .. } => "AZURACAST_NO_SPACE",
            Self::Invalid(_) => "AZURACAST_INVALID",
            Self::TooOld => "AZURACAST_TOO_OLD",
            Self::NotReady => "AZURACAST_NOT_READY",
            Self::SelectionInvalid(_) => "AZURACAST_SELECTION_INVALID",
            Self::Cancelled => "AZURACAST_CANCELLED",
            Self::Interrupted => "AZURACAST_INTERRUPTED",
            Self::Failed(_) => "AZURACAST_FAILED",
        }
    }

    pub fn io(path: &Path, error: std::io::Error) -> Self {
        Self::Failed(format!("{}: {error}", path.display()))
    }
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const MIB: u64 = 1024 * 1024;
        match self {
            Self::Running => f.write_str("Another import is running"),
            Self::NotFound => f.write_str("Archive not found"),
            Self::NameInvalid => f.write_str(
                "The name of an archive ends in .zip, .tar.gz, .tgz, .tar.zst or .tzst and contains only letters, digits, '.', '-' and '_', at most 100 characters",
            ),
            Self::NameTaken => f.write_str("There is already an archive with this name"),
            Self::NoSpace { needed, free } => write!(
                f,
                "Not enough free disk space: {} MiB needed, {} MiB available",
                needed.div_ceil(MIB),
                free / MIB
            ),
            Self::Invalid(reason) => write!(f, "Not a usable backup of AzuraCast: {reason}"),
            Self::TooOld => f.write_str("The backup was made by an AzuraCast from before November 2020; update it and make a new backup"),
            Self::NotReady => f.write_str("The archive was not read yet"),
            Self::SelectionInvalid(reason) => write!(f, "Not a valid choice: {reason}"),
            Self::Cancelled => f.write_str("The import was cancelled"),
            Self::Interrupted => f.write_str("The server stopped before the import was finished"),
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}

impl From<sqlx::Error> for ImportError {
    fn from(error: sqlx::Error) -> Self {
        Self::Failed(format!("Database: {error}"))
    }
}

impl From<AppError> for ImportError {
    fn from(error: AppError) -> Self {
        Self::Failed(error.to_string())
    }
}

impl From<ImportError> for AppError {
    fn from(error: ImportError) -> Self {
        let message = error.to_string();
        match error {
            ImportError::Running | ImportError::NameTaken | ImportError::NoSpace { .. } | ImportError::NotReady => Self::conflict(message),
            ImportError::NotFound => Self::not_found(message),
            ImportError::NameInvalid | ImportError::Invalid(_) | ImportError::TooOld | ImportError::SelectionInvalid(_) => {
                Self::bad_request(message)
            }
            ImportError::Cancelled | ImportError::Interrupted | ImportError::Failed(_) => {
                tracing::error!("AzuraCast import: {message}");
                Self::internal(message)
            }
        }
        .with_code(error.code())
    }
}

/// Runs file work outside the async runtime.
pub(super) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, ImportError> + Send + 'static) -> Result<T, ImportError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(ImportError::Failed(format!("Internal error: {error}"))))
}
