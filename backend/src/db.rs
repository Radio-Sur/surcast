use sqlx::migrate::Migrator;
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgConnection, PgPool};
use std::time::Duration;

use crate::errors::{AppError, DbResult};

pub static MIGRATIONS: Migrator = sqlx::migrate!("./migrations");

/// The schema this version of the program works with.
pub fn schema_version() -> i64 {
    MIGRATIONS.iter().map(|migration| migration.version).max().unwrap_or_default()
}

pub async fn create_pool(database_url: &str) -> PgPool {
    PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(5))
        .acquire_slow_threshold(Duration::from_secs(2))
        .connect(database_url)
        .await
        .expect("Failed to create database pool")
}

pub async fn run_migrations(pool: &PgPool) {
    MIGRATIONS.run(pool).await.expect("Failed to run database migrations");
}

/// For transactions that others wait for, such as those with the lock of a
/// queue: from here on they wait for each lock two seconds at most, unless the
/// connection has a limit already. Never for the pool as a whole, because
/// playback relies on waiting for its own short locks.
pub async fn limit_lock_waits(conn: &mut PgConnection) -> Result<(), AppError> {
    sqlx::query("SELECT set_config('lock_timeout', '2s', true) WHERE current_setting('lock_timeout') = '0'")
        .execute(conn)
        .await
        .db_error("failed to limit the wait for locks")?;
    Ok(())
}

/// Whether PostgreSQL gave up because of others who hold a lock: after the
/// limit, or because they wait for each other.
pub fn is_lock_conflict(error: &sqlx::Error) -> bool {
    let code = error.as_database_error().and_then(|error| error.code());
    matches!(code.as_deref(), Some("55P03" | "40P01"))
}

/// Connections to the database of a test with a shorter limit.
#[cfg(test)]
pub(crate) async fn impatient(pool: &PgPool) -> PgPool {
    let options = pool.connect_options().as_ref().clone().options([("lock_timeout", "100ms")]);
    PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await
        .expect("Failed to connect to the test database")
}
