//! What a backup knows about the database schema.

use sqlx::PgConnection;

use super::error::BackupError;

/// Tables whose rows are not saved:
/// the bookkeeping of sqlx, which a restore writes itself;
/// progress of uploads, which end with the process;
/// deliveries of webhooks, because a restore would send old ones again;
/// synthesized speech, whose files are not saved and are made again;
/// sessions, because a restore would bring back those that ended since;
/// recordings of the program, whose files are not saved: the next start lists
/// those that are there.
const WITHOUT_ROWS: [&str; 7] = [
    "_sqlx_migrations",
    "upload_jobs",
    "webhook_deliveries",
    "tts_clips",
    "user_sessions",
    "station_streamer_sessions",
    "station_program_recordings",
];

#[derive(sqlx::FromRow)]
pub(super) struct TableInfo {
    pub name: String,
    /// Without generated ones, which cannot be written.
    pub columns: Vec<String>,
    /// Without indexes.
    pub bytes: i64,
}

/// The tables that are part of a backup.
pub(super) async fn tables(conn: &mut PgConnection) -> Result<Vec<TableInfo>, BackupError> {
    Ok(sqlx::query_as(
        "SELECT c.relname::text AS name, pg_table_size(c.oid) AS bytes, \
                ARRAY(SELECT a.attname::text FROM pg_attribute a \
                      WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped AND a.attgenerated = '' \
                      ORDER BY a.attnum) AS columns \
         FROM pg_class c \
         WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r' AND c.relname::text <> ALL($1) \
           AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid AND d.deptype = 'e') \
         ORDER BY c.relname",
    )
    .bind(&WITHOUT_ROWS[..])
    .fetch_all(conn)
    .await?)
}

pub(super) fn quote(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

/// `"table" ("a", "b")`, for both directions of COPY.
pub(super) fn copy_target(table: &str, columns: &[String]) -> String {
    let columns: Vec<_> = columns.iter().map(|column| quote(column)).collect();
    format!("public.{} ({})", quote(table), columns.join(", "))
}
