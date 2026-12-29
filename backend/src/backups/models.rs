use chrono::{DateTime, NaiveTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::errors::AppError;

/// Why a backup was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum Trigger {
    Manual,
    Schedule,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct BackupSettings {
    pub enabled: bool,
    /// 0 = Monday ... 6 = Sunday; empty = every day.
    pub days: Vec<i16>,
    /// Local time of the server.
    pub time: NaiveTime,
    /// How many scheduled backups to keep. 0 keeps all.
    pub keep_count: i32,
    pub include_music: bool,
    pub include_recordings: bool,
}

impl BackupSettings {
    pub const MAX_KEPT: i32 = 1000;

    pub fn validate(&mut self) -> Result<(), AppError> {
        self.days.sort_unstable();
        self.days.dedup();
        if self.days.iter().all(|day| (0..=6).contains(day)) && (0..=Self::MAX_KEPT).contains(&self.keep_count) {
            Ok(())
        } else {
            Err(
                AppError::bad_request(format!("Days must be 0-6 and the number of backups 0-{}", Self::MAX_KEPT))
                    .with_code("BACKUP_SCHEDULE_INVALID"),
            )
        }
    }
}

/// A file in the backup directory.
#[derive(Clone, Debug, Serialize)]
pub struct Backup {
    pub file_name: String,
    pub created_at: DateTime<Utc>,
    pub bytes: u64,
    /// `None` for a file that is not readable as a backup.
    pub trigger: Option<Trigger>,
    pub app_version: String,
    pub schema_version: i64,
    pub includes_music: bool,
    pub includes_recordings: bool,
    /// False for damaged files and those of a newer version.
    pub restorable: bool,
}

#[derive(Debug, Serialize)]
pub struct RunningBackup {
    pub started_at: DateTime<Utc>,
    /// Written so far.
    pub bytes: u64,
}

/// The outcome of a backup or a restore.
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct FinishedRun {
    pub id: Uuid,
    pub state: String,
    pub file_name: Option<String>,
    pub error: Option<String>,
    pub error_code: Option<String>,
    pub finished_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct BackupStatus {
    pub settings: BackupSettings,
    pub next_run_at: Option<DateTime<Utc>>,
    pub running: Option<RunningBackup>,
    pub last_run: Option<FinishedRun>,
    pub last_restore: Option<FinishedRun>,
    pub free_bytes: u64,
    /// Newest first.
    pub backups: Vec<Backup>,
}

#[derive(Debug, Deserialize)]
pub struct UploadQuery {
    pub file_name: String,
}

#[derive(Debug, Serialize)]
pub struct RestoreRequested {
    /// `last_restore.id` once it was carried out.
    pub id: Uuid,
}
