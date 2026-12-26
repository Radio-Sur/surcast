//! Backups without the panel: `surcast-backend backup` and `restore`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use super::archive::Includes;
use super::create::create;
use super::error::BackupError;
use super::models::Trigger;
use super::restore;
use super::service::Lock;
use crate::config::Config;

const USAGE: &str = "Usage:
  surcast-backend                                   run the server
  surcast-backend backup [--music] [--recordings]   write a backup to BACKUP_DIR
  surcast-backend restore <file>                    replace the database with a backup;
                                                    the server must be stopped";

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Backup(Includes),
    Restore(PathBuf),
}

/// `Ok(None)`: no command, run the server.
fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Option<Command>, ()> {
    let mut arguments = arguments.into_iter();
    let command = match arguments.next().as_deref() {
        None => return Ok(None),
        Some("backup") => {
            let mut includes = Includes::default();
            for argument in arguments.by_ref() {
                match argument.as_str() {
                    "--music" => includes.music = true,
                    "--recordings" => includes.recordings = true,
                    _ => return Err(()),
                }
            }
            Command::Backup(includes)
        }
        Some("restore") => Command::Restore(arguments.next().filter(|file| !file.starts_with('-')).ok_or(())?.into()),
        Some(_) => return Err(()),
    };
    match arguments.next() {
        None => Ok(Some(command)),
        Some(_) => Err(()),
    }
}

/// Carries out the command of the command line. Returns the exit code, or
/// `None` when the server shall run.
pub async fn run_command(config: &Config) -> Option<i32> {
    let command = parse(std::env::args().skip(1));
    if command != Ok(None) {
        // Warnings, for example about files that are missing from a backup.
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_writer(std::io::stderr)
            .init();
    }
    let result = match command {
        Ok(None) => return None,
        Ok(Some(Command::Backup(includes))) => backup(config, includes).await,
        Ok(Some(Command::Restore(file))) => restore_file(config, &file).await,
        Err(()) => {
            eprintln!("{USAGE}");
            return Some(2);
        }
    };
    Some(match result {
        Ok(message) => {
            println!("{message}");
            0
        }
        Err(error) => {
            eprintln!("Failed: {error}");
            1
        }
    })
}

async fn backup(config: &Config, includes: Includes) -> Result<String, BackupError> {
    let dir = Path::new(&config.backup_dir);
    let _turn = Lock::take(dir)?;
    let database = restore::connect_options(config)?;
    let created = create(&database, config, Trigger::Manual, includes, Arc::default()).await?;
    Ok(format!("{} ({} bytes)", dir.join(created.file_name).display(), created.bytes))
}

async fn restore_file(config: &Config, file: &Path) -> Result<String, BackupError> {
    let _turn = Lock::take(Path::new(&config.backup_dir))?;
    let mut conn = PgConnection::connect_with(&restore::connect_options(config)?).await?;
    let others = restore::wait_for_others(&mut conn, Duration::ZERO).await?;
    if others > 0 {
        return Err(BackupError::Failed(format!(
            "The database is in use ({others} connections). Stop the server first."
        )));
    }
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    restore::restore(conn, config, file, &name, Uuid::new_v4()).await?;
    Ok(format!("Restored {}. The server can be started again.", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unclear_commands_are_refused() {
        let parse = |line: &str| parse(line.split_whitespace().map(str::to_owned));
        assert_eq!(parse(""), Ok(None));
        let includes = Includes {
            music: true,
            recordings: false,
        };
        assert_eq!(parse("backup --music"), Ok(Some(Command::Backup(includes))));
        assert_eq!(parse("restore /a.zip"), Ok(Some(Command::Restore("/a.zip".into()))));
        for line in [
            "backup --musik",
            "backup file.zip",
            "restore",
            "restore --help",
            "restore a b",
            "restor a",
            "--help",
        ] {
            assert_eq!(parse(line), Err(()), "{line}");
        }
    }
}
