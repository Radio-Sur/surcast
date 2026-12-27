//! Puts a backup back in place. A request only leaves a marker: the work is
//! done at the next start, before anything else uses the database.

use std::collections::HashMap;
use std::fs::File;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sqlx::migrate::Migrator;
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, Executor, PgConnection};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::archive::{free_bytes, modified_seconds, walk, Archive, Area, Directories, FileEntry, Manifest, Table};
use super::create::RESERVED_BYTES;
use super::database;
use super::error::{blocking, BackupError};
use super::models::FinishedRun;
use super::repository;
use super::service::Lock;
use crate::config::Config;
use crate::db;

const MARKER: &str = ".restore.json";
const FAILURE: &str = ".restore-failed.json";
/// Unpacked files wait here, in the directory they belong to, until the
/// database was replaced. Hidden from the library scanner and from backups.
const STAGING: &str = ".surcast-restore";
/// A restore that takes the process down with it is not tried forever.
const MAX_ATTEMPTS: u32 = 3;
const LOCK_WAIT: Duration = Duration::from_secs(60);
/// The previous process has only just closed its connections.
const DISCONNECT_WAIT: Duration = Duration::from_secs(5);

#[derive(Serialize, Deserialize)]
struct Marker {
    id: Uuid,
    file_name: String,
    attempts: u32,
}

#[derive(Serialize, Deserialize)]
struct Failure {
    id: Uuid,
    file_name: String,
    error: String,
    error_code: String,
    finished_at: chrono::DateTime<Utc>,
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), BackupError> {
    let failed = |error| BackupError::io(path, error);
    let temporary = path.with_extension("tmp");
    let file = File::create(&temporary).map_err(failed)?;
    serde_json::to_writer(&file, value).map_err(|error| failed(error.into()))?;
    file.sync_all().map_err(failed)?;
    std::fs::rename(&temporary, path).map_err(failed)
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

fn remove(path: &Path) {
    if let Err(error) = std::fs::remove_file(path) {
        if error.kind() != ErrorKind::NotFound {
            tracing::error!("Failed to delete {}: {error}", path.display());
        }
    }
}

/// Checks an archive as far as that is possible without a long read: names,
/// versions, the checksums of the database and the disk space. Checksums of
/// other files follow when they are unpacked, before anything is replaced.
pub(super) fn check(path: &Path, config: &Config) -> Result<Archive, BackupError> {
    let mut archive = Archive::open(path)?;
    archive.manifest.check_schema()?;
    archive.verify_tables()?;
    check_space(&mut archive, config)?;
    Ok(archive)
}

/// Asks the next start of the server for a restore and returns its id.
pub(super) fn request(dir: &Path, file_name: &str) -> Result<Uuid, BackupError> {
    let id = Uuid::new_v4();
    let marker = Marker {
        id,
        file_name: file_name.into(),
        attempts: 0,
    };
    write_json(&dir.join(MARKER), &marker)?;
    Ok(id)
}

/// Applies a restore requested before the last shutdown. Must run before
/// anything else opens the database. Never keeps the server from starting.
pub async fn restore_pending(config: &Config) {
    let dir = Path::new(&config.backup_dir);
    let path = dir.join(MARKER);
    let Some(mut marker) = read_json::<Marker>(&path) else {
        remove(&path);
        return;
    };
    tracing::info!("Restoring the backup {}", marker.file_name);
    marker.attempts += 1;
    let result = async {
        // Written first: it proves that the marker can be removed as well.
        write_json(&path, &marker)?;
        if marker.attempts > MAX_ATTEMPTS {
            return Err(BackupError::Interrupted);
        }
        let _turn = Lock::wait(dir, LOCK_WAIT).await?;
        let options = connect_options(config)?;
        let mut conn = PgConnection::connect_with(&options).await?;
        // One that is left over makes the restore wait, not fail.
        wait_for_others(&mut conn, DISCONNECT_WAIT).await?;
        restore(conn, config, &dir.join(&marker.file_name), &marker.file_name, marker.id).await
    }
    .await;
    match result {
        Ok(()) => tracing::info!("Restored the backup {}", marker.file_name),
        Err(error) => {
            tracing::error!("Restoring the backup {} failed: {error}", marker.file_name);
            let failure = Failure {
                id: marker.id,
                file_name: marker.file_name,
                error: error.to_string(),
                error_code: error.code().into(),
                finished_at: Utc::now(),
            };
            if let Err(error) = write_json(&dir.join(FAILURE), &failure) {
                tracing::error!("The failure cannot be shown in the panel: {error}");
            }
        }
    }
    remove(&path);
}

/// Moves a failure noted by [`restore_pending`] into the database.
pub(super) async fn save_failure(db: &sqlx::PgPool, dir: &Path) -> Result<(), BackupError> {
    let path = dir.join(FAILURE);
    if let Some(failure) = read_json::<Failure>(&path) {
        let run = FinishedRun {
            id: failure.id,
            state: "failed".into(),
            file_name: Some(failure.file_name),
            error: Some(failure.error),
            error_code: Some(failure.error_code),
            finished_at: failure.finished_at,
        };
        repository::save_restore(&mut *db.acquire().await?, &run).await?;
    }
    remove(&path);
    Ok(())
}

pub(super) fn connect_options(config: &Config) -> Result<PgConnectOptions, BackupError> {
    Ok(config.database_url.parse()?)
}

/// Waits until nobody else is connected and returns how many still are.
pub(super) async fn wait_for_others(conn: &mut PgConnection, patience: Duration) -> Result<i64, BackupError> {
    let deadline = tokio::time::Instant::now() + patience;
    loop {
        let others: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND pid <> pg_backend_pid() AND backend_type = 'client backend'",
        )
        .fetch_one(&mut *conn)
        .await?;
        if others == 0 || tokio::time::Instant::now() >= deadline {
            return Ok(others);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Replaces the database and puts the files in place. Can be repeated after
/// a crash at any point. An error before the database was replaced leaves
/// everything as it was.
pub(super) async fn restore(mut conn: PgConnection, config: &Config, path: &Path, file_name: &str, id: Uuid) -> Result<(), BackupError> {
    let result = async {
        let (path, owned) = (path.to_owned(), config.clone());
        let archive = blocking(move || {
            remove_staging(&owned)?;
            let mut archive = check(&path, &owned)?;
            unpack(&mut archive, &owned)?;
            Ok(archive)
        })
        .await?;
        if !already_replaced(&mut conn, id).await? {
            replace_database(&mut conn, archive, config, file_name, id).await?;
            tidy_up(&mut conn).await;
        }
        let owned = config.clone();
        blocking(move || publish(&owned))
            .await
            .map_err(|error| BackupError::FilesIncomplete(error.to_string()))
    }
    .await;
    let owned = config.clone();
    if let Err(error) = blocking(move || remove_staging(&owned)).await {
        tracing::warn!("Unpacked files of a restore are left: {error}");
    }
    result
}

/// Unpacking is not needed for what is there already. Size and time are
/// compared, as rsync does, because reading a whole library takes hours.
fn is_in_place(target: &Path, file: &FileEntry) -> bool {
    let Some(modified) = file.modified else {
        return false;
    };
    std::fs::symlink_metadata(target).is_ok_and(|metadata| {
        metadata.is_file()
            && metadata.len() == file.bytes
            && modified
                .duration_since(std::time::UNIX_EPOCH)
                .is_ok_and(|age| age.as_secs() == modified_seconds(&metadata))
    })
}

fn check_space(archive: &mut Archive, config: &Config) -> Result<(), BackupError> {
    let mut needed = HashMap::new();
    archive.for_each_file(|file, _| {
        let root = file.area.directory(config);
        if !is_in_place(&root.join(file.path), &file) {
            let sum: &mut u64 = needed.entry(root).or_default();
            // The archive may claim anything.
            *sum = sum.saturating_add(file.bytes);
        }
        Ok(())
    })?;
    // Directories on one file system share its space.
    let mut file_systems: HashMap<u64, (u64, u64)> = HashMap::new();
    for (root, bytes) in needed {
        std::fs::create_dir_all(&root).map_err(|error| BackupError::io(&root, error))?;
        let device = std::fs::metadata(&root).map_err(|error| BackupError::io(&root, error))?.dev();
        let free = free_bytes(&root)?;
        let (sum, _) = file_systems.entry(device).or_insert((RESERVED_BYTES, free));
        *sum = sum.saturating_add(bytes);
    }
    match file_systems.into_values().find(|(needed, free)| needed > free) {
        Some((needed, free)) => Err(BackupError::NoSpace { needed, free }),
        None => Ok(()),
    }
}

/// Writes the files next to their place and checks them on the way.
fn unpack(archive: &mut Archive, config: &Config) -> Result<(), BackupError> {
    archive.for_each_file(|file, extract| {
        let root = file.area.directory(config);
        if is_in_place(&root.join(file.path), &file) {
            return Ok(());
        }
        let staged = root.join(STAGING).join(file.path);
        let failed = |error| BackupError::io(&staged, error);
        if let Some(parent) = staged.parent() {
            std::fs::create_dir_all(parent).map_err(failed)?;
        }
        let mut target = File::create(&staged).map_err(failed)?;
        extract(&mut target)?;
        if let Some(modified) = file.modified {
            target.set_modified(modified).map_err(failed)?;
        }
        Ok(())
    })
}

/// Moves the unpacked files over the existing ones. Files that are not in
/// the backup stay.
fn publish(config: &Config) -> Result<(), BackupError> {
    for area in Area::ALL {
        let root = area.directory(config);
        let staging = root.join(STAGING);
        walk(&staging, &[], &mut |relative, _| {
            let target = root.join(relative);
            let failed = |error| BackupError::io(&target, error);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(failed)?;
            }
            std::fs::rename(staging.join(relative), &target).map_err(failed)
        })?;
    }
    // The marker is removed next. A power cut after that must not find
    // half-written files.
    // SAFETY: takes no arguments and cannot fail.
    unsafe { libc::sync() };
    Ok(())
}

fn remove_staging(config: &Config) -> Result<(), BackupError> {
    for area in Area::ALL {
        let staging = area.directory(config).join(STAGING);
        match std::fs::remove_dir_all(&staging) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(BackupError::io(&staging, error)),
            _ => {}
        }
    }
    Ok(())
}

async fn exists(conn: &mut PgConnection, table: &str) -> Result<bool, BackupError> {
    Ok(sqlx::query_scalar("SELECT to_regclass('public.' || $1) IS NOT NULL")
        .bind(table)
        .fetch_one(conn)
        .await?)
}

/// Whether the transaction of this restore was committed before a crash.
async fn already_replaced(conn: &mut PgConnection, id: Uuid) -> Result<bool, BackupError> {
    if !exists(conn, "backup_runs").await? {
        return Ok(false);
    }
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM backup_runs WHERE id = $1 AND state = 'completed')")
            .bind(id)
            .fetch_one(conn)
            .await?,
    )
}

async fn replace_database(
    conn: &mut PgConnection,
    archive: Archive,
    config: &Config,
    file_name: &str,
    id: Uuid,
) -> Result<(), BackupError> {
    let manifest = archive.manifest.clone();
    let mut tx = conn.begin().await?;
    tx.execute("SET LOCAL search_path TO public; SET LOCAL lock_timeout = '60s'; SET LOCAL datestyle = 'ISO, MDY'")
        .await?;
    // Accounts decide which sessions stay valid. The list of backups belongs
    // to this server, not to the archive.
    for (table, copy) in KEPT {
        if exists(&mut tx, table).await? {
            tx.execute(format!("CREATE TEMP TABLE {copy} ON COMMIT DROP AS SELECT to_jsonb(t) AS entry FROM public.{table} t").as_str())
                .await?;
        } else {
            tx.execute(format!("CREATE TEMP TABLE {copy} (entry JSONB) ON COMMIT DROP").as_str())
                .await?;
        }
    }

    let has_log = exists(&mut tx, "audit_log").await?;
    if has_log {
        // May have a million entries, so it is moved instead of copied.
        tx.execute("CREATE SCHEMA surcast_previous; ALTER TABLE public.audit_log SET SCHEMA surcast_previous")
            .await?;
    }

    drop_everything(&mut tx).await?;
    migrate(&mut tx, manifest.schema_version).await?;
    let foreign_keys = drop_foreign_keys(&mut tx).await?;
    load(&mut tx, archive, &manifest).await?;
    for foreign_key in foreign_keys {
        tx.execute(foreign_key.as_str())
            .await
            .map_err(|error| BackupError::Invalid(format!("the tables do not fit together: {error}")))?;
    }
    migrate(&mut tx, db::schema_version()).await?;

    relocate(&mut tx, &manifest.directories, &Directories::of(config)).await?;
    // The schemas of the sandboxes are not saved. This makes `demo.rs` build
    // them again before their next use.
    sqlx::query("UPDATE demo_sandboxes SET seed = seed - 'schema_version'")
        .execute(&mut *tx)
        .await?;
    sign_out_changed_accounts(&mut tx).await?;
    keep_sessions(&mut tx).await?;
    keep_limits_of_tokens(&mut tx).await?;
    keep_list_of_backups(&mut tx).await?;
    if has_log {
        keep_activity_log(&mut tx).await?;
    }
    let run = FinishedRun {
        id,
        state: "completed".into(),
        file_name: Some(file_name.into()),
        error: None,
        error_code: None,
        finished_at: Utc::now(),
    };
    repository::save_restore(&mut tx, &run).await?;
    tx.commit().await?;
    Ok(())
}

/// Tables whose previous content is needed at the end, and its copies.
const KEPT: [(&str, &str); 4] = [
    ("users", "previous_users"),
    ("user_sessions", "previous_sessions"),
    ("api_keys", "previous_tokens"),
    ("backup_runs", "previous_runs"),
];

/// Empties the schema. Extensions stay: only a superuser may be able to
/// create them again.
async fn drop_everything(conn: &mut PgConnection) -> Result<(), BackupError> {
    let statements: Vec<String> = sqlx::query_scalar(
        "WITH extension AS (SELECT classid, objid FROM pg_depend WHERE deptype = 'e'), \
         found AS ( \
             SELECT 1 AS turn, format('DROP TABLE IF EXISTS public.%I CASCADE', relname) AS statement, 'pg_class'::regclass AS class, oid \
             FROM pg_class WHERE relnamespace = 'public'::regnamespace AND relkind IN ('r', 'p') \
             UNION ALL \
             SELECT 2, format('DROP %s IF EXISTS public.%I CASCADE', \
                              CASE relkind WHEN 'v' THEN 'VIEW' WHEN 'm' THEN 'MATERIALIZED VIEW' ELSE 'SEQUENCE' END, relname), \
                    'pg_class'::regclass, oid \
             FROM pg_class WHERE relnamespace = 'public'::regnamespace AND relkind IN ('v', 'm', 'S') \
             UNION ALL \
             SELECT 3, format('DROP ROUTINE IF EXISTS %s CASCADE', oid::regprocedure), 'pg_proc'::regclass, oid \
             FROM pg_proc WHERE pronamespace = 'public'::regnamespace \
             UNION ALL \
             SELECT 4, format('DROP TYPE IF EXISTS public.%I CASCADE', typname), 'pg_type'::regclass, oid \
             FROM pg_type WHERE typnamespace = 'public'::regnamespace AND typtype IN ('e', 'd') \
         ) \
         SELECT statement FROM found \
         WHERE NOT EXISTS (SELECT 1 FROM extension WHERE classid = found.class AND objid = found.oid) ORDER BY turn",
    )
    .fetch_all(&mut *conn)
    .await?;
    for statement in statements {
        conn.execute(statement.as_str()).await?;
    }
    Ok(())
}

/// Runs the migrations up to `version`, with the bookkeeping of sqlx.
async fn migrate(conn: &mut PgConnection, version: i64) -> Result<(), BackupError> {
    let migrations = db::MIGRATIONS.iter().filter(|migration| migration.version <= version).cloned();
    let migrator = Migrator {
        migrations: migrations.collect(),
        // Nobody else can see this transaction.
        locking: false,
        ..Migrator::DEFAULT
    };
    migrator
        .run_direct(conn)
        .await
        .map_err(|error| BackupError::Failed(format!("Database migration failed: {error}")))
}

/// Tables are loaded in any order. Returns the statements that bring the
/// foreign keys back, under the names later migrations know.
async fn drop_foreign_keys(conn: &mut PgConnection) -> Result<Vec<String>, BackupError> {
    let keys: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT conrelid::regclass::text, quote_ident(conname), pg_get_constraintdef(oid) FROM pg_constraint \
         WHERE contype = 'f' AND connamespace = 'public'::regnamespace AND conparentid = 0",
    )
    .fetch_all(&mut *conn)
    .await?;
    for (table, name, _) in &keys {
        conn.execute(format!("ALTER TABLE {table} DROP CONSTRAINT {name}").as_str()).await?;
    }
    Ok(keys
        .into_iter()
        .map(|(table, name, definition)| format!("ALTER TABLE {table} ADD CONSTRAINT {name} {definition}"))
        .collect())
}

/// Fills the empty tables of the archive's schema version.
async fn load(conn: &mut PgConnection, mut archive: Archive, manifest: &Manifest) -> Result<(), BackupError> {
    let known: HashMap<String, Vec<String>> = database::tables(&mut *conn)
        .await?
        .into_iter()
        .map(|table| (table.name, table.columns))
        .collect();
    // Migrations insert default rows.
    let names: Vec<_> = known.keys().map(|table| database::quote(table)).collect();
    conn.execute(format!("TRUNCATE {}", names.join(", ")).as_str()).await?;

    for table in &manifest.tables {
        let fits = known
            .get(&table.name)
            .is_some_and(|columns| !table.columns.is_empty() && table.columns.iter().all(|column| columns.contains(column)));
        if !fits {
            return Err(BackupError::Invalid(format!("unknown table or column in {:?}", table.name)));
        }
        archive = load_table(&mut *conn, archive, table).await?;
    }
    for sequence in &manifest.sequences {
        sqlx::query("SELECT setval(format('public.%I', sequencename)::regclass, $2) FROM pg_sequences WHERE schemaname = 'public' AND sequencename = $1")
            .bind(&sequence.name)
            .bind(sequence.last_value)
            .execute(&mut *conn)
            .await?;
    }
    // Synthesized speech is not in the archive, so it has to be made again.
    if exists(&mut *conn, "tts_blocks").await? {
        sqlx::query(
            "UPDATE tts_blocks SET context_key = '', planned_at = NULL, status = 'pending', text = NULL, clip_id = NULL, \
             error = NULL, attempts = 0, next_attempt_at = NULL",
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn load_table(conn: &mut PgConnection, mut archive: Archive, table: &Table) -> Result<Archive, BackupError> {
    let refused = |error: sqlx::Error| match error {
        sqlx::Error::Database(error) => BackupError::Invalid(format!("table {:?}: {error}", table.name)),
        error => error.into(),
    };
    let statement = format!("COPY {} FROM STDIN", database::copy_target(&table.name, &table.columns));
    let mut copy = conn.copy_in_raw(&statement).await.map_err(refused)?;

    let (sender, mut receiver) = mpsc::channel(4);
    let name = table.name.clone();
    let reading = tokio::spawn(blocking(move || {
        archive.read_table(&name, |chunk| sender.blocking_send(chunk).is_ok())?;
        Ok(archive)
    }));
    while let Some(chunk) = receiver.recv().await {
        copy.send(chunk).await?;
    }
    let archive = match reading
        .await
        .map_err(|error| BackupError::Failed(format!("Internal error: {error}")))?
    {
        Ok(archive) => archive,
        Err(error) => {
            let _ = copy.abort("the archive is damaged").await;
            return Err(error);
        }
    };
    let rows = copy.finish().await.map_err(refused)?;
    if rows != table.rows {
        return Err(BackupError::Invalid(format!(
            "table {:?} has {rows} rows instead of {}",
            table.name, table.rows
        )));
    }
    Ok(archive)
}

/// Absolute paths in the database follow the directories of this server.
async fn relocate(conn: &mut PgConnection, from: &Directories, to: &Directories) -> Result<(), BackupError> {
    // The library stores relative paths, but accepts absolute ones.
    for (table, column, from, to) in [
        ("station_jingles", "file_path", &from.jingles, &to.jingles),
        ("songs", "file_path", &from.music, &to.music),
    ] {
        if from == to {
            continue;
        }
        sqlx::query(&format!(
            "UPDATE {table} SET {column} = $2 || substr({column}, length($1) + 1) WHERE starts_with({column}, $1 || '/')"
        ))
        .bind(from)
        .bind(to)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Sessions stay valid for accounts that are the same as before. For others
/// no token of either database may work: the old password may be the reason
/// for the restore, or a token may have been revoked since the backup.
async fn sign_out_changed_accounts(conn: &mut PgConnection) -> Result<(), BackupError> {
    sqlx::query(
        "UPDATE users u SET token_version = GREATEST(u.token_version, (p.entry->>'token_version')::int) + 1 \
         FROM users current LEFT JOIN previous_users p ON (p.entry->>'id')::uuid = current.id \
         WHERE current.id = u.id \
           AND (p.entry->>'password_hash', (p.entry->>'token_version')::int, (p.entry->>'is_active')::bool) \
               IS DISTINCT FROM (u.password_hash, u.token_version, u.is_active)",
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// The archive has no sessions. Those of this server go on, except for the
/// accounts [`sign_out_changed_accounts`] has signed out.
async fn keep_sessions(conn: &mut PgConnection) -> Result<(), BackupError> {
    sqlx::query(
        "INSERT INTO user_sessions SELECT s.* \
         FROM previous_sessions p \
         CROSS JOIN LATERAL jsonb_populate_record(NULL::user_sessions, p.entry) s \
         JOIN users u ON u.id = s.user_id \
         JOIN previous_users b ON (b.entry->>'id')::uuid = u.id AND (b.entry->>'token_version')::int = u.token_version",
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// An API token that was deleted, switched off or limited since the backup
/// must not get its rights back. The tokens of accounts this server did not
/// know come as they are.
async fn keep_limits_of_tokens(conn: &mut PgConnection) -> Result<(), BackupError> {
    sqlx::query(
        "UPDATE api_keys t \
         SET is_active = t.is_active AND COALESCE(p.is_active, false), \
             scopes = CASE WHEN p.id IS NULL THEN t.scopes ELSE p.scopes END, \
             station_ids = CASE WHEN p.id IS NULL THEN t.station_ids ELSE p.station_ids END, \
             expires_at = CASE WHEN p.id IS NULL THEN t.expires_at ELSE p.expires_at END \
         FROM api_keys current \
         JOIN previous_users u ON (u.entry->>'id')::uuid = current.user_id \
         LEFT JOIN (SELECT r.* FROM previous_tokens, jsonb_populate_record(NULL::api_keys, entry) r) p ON p.id = current.id \
         WHERE current.id = t.id",
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Backups made since the restored one are still there.
async fn keep_list_of_backups(conn: &mut PgConnection) -> Result<(), BackupError> {
    // The archive contains the start of its own backup.
    sqlx::query("DELETE FROM backup_runs WHERE state = 'running' OR id IN (SELECT (entry->>'id')::uuid FROM previous_runs)")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO backup_runs (id, trigger, state, file_name, bytes, error, error_code, started_at, finished_at) \
         SELECT r.id, r.trigger, r.state, r.file_name, r.bytes, r.error, r.error_code, r.started_at, r.finished_at \
         FROM previous_runs p, jsonb_populate_record(NULL::backup_runs, p.entry) r",
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Adds the entries of this server that the archive lacks, among them the one
/// of the restore itself. Otherwise a restore would be a way to erase them.
/// They get new ids, because the archive may have used theirs.
async fn keep_activity_log(conn: &mut PgConnection) -> Result<(), BackupError> {
    conn.execute(
        "INSERT INTO audit_log (created_at, user_id, username, token_name, token_prefix, address, method, route, path, \
                                station_id, station_name, object, status, error_code) \
         SELECT p.created_at, u.id, p.username, p.token_name, p.token_prefix, p.address, p.method, p.route, p.path, \
                s.id, p.station_name, p.object, p.status, p.error_code \
         FROM surcast_previous.audit_log p \
         LEFT JOIN users u ON u.id = p.user_id \
         LEFT JOIN stations s ON s.id = p.station_id \
         WHERE NOT EXISTS ( \
             SELECT 1 FROM audit_log a \
             WHERE a.created_at = p.created_at AND a.username = p.username AND a.method = p.method AND a.path = p.path \
               AND a.status = p.status) \
         ORDER BY p.id; \
         DROP SCHEMA surcast_previous CASCADE",
    )
    .await?;
    Ok(())
}

/// What can wait until the new database is in place, and may fail.
async fn tidy_up(conn: &mut PgConnection) {
    let result = async {
        // One at a time: together they could need more locks than one
        // transaction may hold.
        let sandboxes: Vec<String> = sqlx::query_scalar("SELECT nspname::text FROM pg_namespace WHERE nspname ~ '^demo_[0-9a-f]{32}$'")
            .fetch_all(&mut *conn)
            .await?;
        for schema in sandboxes {
            conn.execute(format!("DROP SCHEMA {} CASCADE", database::quote(&schema)).as_str())
                .await?;
        }
        // Without statistics the first queries are planned badly.
        conn.execute("ANALYZE").await
    }
    .await;
    if let Err(error) = result {
        tracing::warn!("Cleaning up after a restore failed: {error}");
    }
}
