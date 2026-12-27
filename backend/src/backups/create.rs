//! Makes a backup.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

use chrono::Local;
use futures::TryStreamExt;
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, Executor, PgConnection};
use tokio::sync::mpsc;

use super::archive::{free_bytes, walk, ArchiveWriter, Area, Includes, Manifest, Table, CHUNK};
use super::database::{self, TableInfo};
use super::error::{blocking, BackupError};
use super::models::Trigger;
use crate::config::Config;
use crate::program_recording::is_program_file;

/// Never fill the disk to the last byte: PostgreSQL may share it.
pub(super) const RESERVED_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug)]
pub struct Created {
    pub file_name: String,
    pub bytes: u64,
}

/// Writes a backup to the backup directory. Uses a connection of its own,
/// because one that breaks off in the middle of a table cannot be reused.
pub(super) async fn create(
    database: &PgConnectOptions,
    config: &Config,
    trigger: Trigger,
    includes: Includes,
    written: Arc<AtomicU64>,
) -> Result<Created, BackupError> {
    let mut conn = PgConnection::connect_with(database).await?;
    // One snapshot for all tables.
    let mut tx = conn.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY").await?;
    let schema_version = sqlx::query_scalar::<_, Option<i64>>("SELECT MAX(version) FROM _sqlx_migrations WHERE success")
        .fetch_one(&mut *tx)
        .await?
        .ok_or_else(|| BackupError::Failed("The database has not been set up yet".into()))?;
    let tables = database::tables(&mut tx).await?;
    let database_bytes: i64 = tables.iter().map(|table| table.bytes).sum();

    let mut manifest = Manifest::new(schema_version, trigger, includes, config);
    let dir = PathBuf::from(&config.backup_dir);
    let sources = Sources::new(config, includes);
    let (mut archive, sources) = {
        let dir = dir.clone();
        blocking(move || {
            // Compressed rows take less than the tables they come from.
            let needed = sources.bytes()? + database_bytes.unsigned_abs() + RESERVED_BYTES;
            let free = free_bytes(&dir)?;
            if needed > free {
                return Err(BackupError::NoSpace { needed, free });
            }
            Ok((ArchiveWriter::create(&dir, written)?, sources))
        })
        .await?
    };

    // The text form of these types depends on settings of the session.
    tx.execute("SET LOCAL datestyle = 'ISO, MDY'; SET LOCAL intervalstyle = 'postgres'; SET LOCAL bytea_output = 'hex'")
        .await?;
    for table in tables {
        let (next, saved) = dump_table(&mut tx, archive, table).await?;
        archive = next;
        manifest.tables.push(saved);
    }
    // Sequences are not part of the snapshot: they may be ahead, never behind.
    manifest.sequences = sqlx::query_as(
        "SELECT sequencename::text AS name, last_value FROM pg_sequences WHERE schemaname = 'public' AND last_value IS NOT NULL",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.rollback().await?;
    conn.close().await?;

    blocking(move || {
        sources.each(&mut |area, root, relative, _| {
            let included = match relative.to_str() {
                Some(name) => archive.add_file(area, root, name)?,
                None => false,
            };
            if !included {
                let path = root.join(relative).display().to_string();
                tracing::warn!(path, "a file is missing from the backup");
                manifest.skip(path);
            }
            Ok(())
        })?;
        let file_name = free_name(&dir)?;
        let bytes = archive.finish(&manifest, &dir.join(&file_name))?;
        Ok(Created { file_name, bytes })
    })
    .await
}

/// The directories a backup reads.
struct Sources {
    areas: Vec<(Area, PathBuf)>,
    /// Directories of other data, in case one lies within another.
    all: Vec<PathBuf>,
}

impl Sources {
    fn new(config: &Config, includes: Includes) -> Self {
        let mut all: Vec<PathBuf> = [&config.tts_dir, &config.stereo_tool_dir, &config.backup_dir, &config.log_dir]
            .into_iter()
            .map(PathBuf::from)
            .collect();
        all.extend(Area::ALL.map(|area| area.directory(config)));
        Self {
            areas: includes.areas().map(|area| (area, area.directory(config))).collect(),
            all,
        }
    }

    fn each(&self, visit: &mut dyn FnMut(Area, &Path, &Path, &std::fs::Metadata) -> Result<(), BackupError>) -> Result<(), BackupError> {
        for (area, root) in &self.areas {
            walk(root, &self.all, &mut |relative, metadata| {
                // The recordings of whole programs are too large for a backup.
                if *area == Area::Recordings && is_program_file(relative) {
                    return Ok(());
                }
                visit(*area, root, relative, metadata)
            })?;
        }
        Ok(())
    }

    fn bytes(&self) -> Result<u64, BackupError> {
        let mut bytes = 0;
        self.each(&mut |_, _, _, metadata| {
            bytes += metadata.len();
            Ok(())
        })?;
        Ok(bytes)
    }
}

async fn dump_table(conn: &mut PgConnection, mut archive: ArchiveWriter, table: TableInfo) -> Result<(ArchiveWriter, Table), BackupError> {
    let (sender, mut receiver) = mpsc::channel::<Vec<u8>>(4);
    let name = table.name.clone();
    let writing = blocking(move || {
        archive.start_table(&name)?;
        while let Some(chunk) = receiver.blocking_recv() {
            archive.write(&chunk)?;
        }
        Ok(archive)
    });

    let reading = async {
        let statement = format!("COPY {} TO STDOUT", database::copy_target(&table.name, &table.columns));
        let mut stream = conn.copy_out_raw(&statement).await?;
        let mut rows = 0;
        let mut chunk = Vec::with_capacity(CHUNK);
        while let Some(data) = stream.try_next().await? {
            // Line breaks within values are escaped.
            rows += data.iter().filter(|byte| **byte == b'\n').count() as u64;
            chunk.extend_from_slice(&data);
            if chunk.len() >= CHUNK && sender.send(std::mem::replace(&mut chunk, Vec::with_capacity(CHUNK))).await.is_err() {
                // The writer failed, and says why.
                break;
            }
        }
        if !chunk.is_empty() {
            let _ = sender.send(chunk).await;
        }
        drop(sender);
        Ok::<_, BackupError>(rows)
    };
    let (archive, rows) = tokio::join!(writing, reading);
    let saved = Table {
        rows: rows?,
        name: table.name,
        columns: table.columns,
    };
    Ok((archive?, saved))
}

/// `surcast-<local time>.zip`, with a number if that is taken.
fn free_name(dir: &Path) -> Result<String, BackupError> {
    let time = Local::now().format("%Y-%m-%d_%H-%M-%S");
    let mut name = format!("surcast-{time}.zip");
    for number in 2.. {
        let path = dir.join(&name);
        if !path.try_exists().map_err(|error| BackupError::io(&path, error))? {
            break;
        }
        name = format!("surcast-{time}-{number}.zip");
    }
    Ok(name)
}
