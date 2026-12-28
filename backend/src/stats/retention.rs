//! Deletes statistics and logs that are older than the settings allow, and
//! sessions that have expired. Recordings are files and belong to `live`.

use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;

use crate::auth::sessions;
use crate::errors::{AppError, DbResult};
use crate::logs::LogStore;
use crate::settings::{self, SystemSettings};

const INTERVAL: Duration = Duration::from_secs(60 * 60);
/// Small enough not to block writers or fill the WAL in one go.
const BATCH: i64 = 5_000;

struct Rule {
    table: &'static str,
    /// Which rows are older than `$1` days.
    expired: &'static str,
    /// The indexed column that finds them.
    age: &'static str,
    days: fn(&SystemSettings) -> i32,
}

/// What is still going on is never deleted.
const RULES: [Rule; 5] = [
    Rule {
        table: "play_history",
        expired: "started_at < NOW() - $1 * INTERVAL '1 day' AND ended_at IS NOT NULL",
        age: "started_at",
        days: |settings| settings.play_history_days,
    },
    // A recording is worth less without its track list. The tracks of a show go
    // together, by its end.
    Rule {
        table: "broadcast_tracks",
        expired: "broadcast_id IN (SELECT id FROM live_broadcasts \
                                   WHERE recording_path IS NULL AND ended_at < NOW() - $1 * INTERVAL '1 day')",
        age: "started_at",
        days: |settings| settings.play_history_days,
    },
    Rule {
        table: "listener_stats",
        expired: "recorded_at < NOW() - $1 * INTERVAL '1 day'",
        age: "recorded_at",
        days: |settings| settings.listener_stats_days,
    },
    Rule {
        table: "listener_sessions",
        expired: "disconnected_at < NOW() - $1 * INTERVAL '1 day'",
        age: "disconnected_at",
        days: |settings| settings.listener_stats_days,
    },
    Rule {
        table: "audit_log",
        expired: "created_at < NOW() - $1 * INTERVAL '1 day'",
        age: "created_at",
        days: |settings| settings.audit_log_days,
    },
];

/// Prunes now and every hour.
pub fn spawn(db: PgPool, logs: Arc<LogStore>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            prune(&db, &logs).await;
        }
    });
}

/// Applies the current settings to every table and the log files, and removes
/// expired sessions.
pub(crate) async fn prune(db: &PgPool, logs: &Arc<LogStore>) {
    for rule in &RULES {
        match prune_table(db, rule, BATCH).await {
            Ok(0) => {}
            Ok(rows) => tracing::info!("Deleted {rows} expired rows from {}", rule.table),
            Err(error) => tracing::error!("Pruning {} failed: {error}", rule.table),
        }
    }
    match sessions::delete_expired(db).await {
        Ok(0) => {}
        Ok(rows) => tracing::info!("Deleted {rows} expired sessions"),
        Err(error) => tracing::error!("Deleting expired sessions failed: {error}"),
    }
    if let Ok(settings) = settings::load(db).await {
        let logs = logs.clone();
        let _ = tokio::task::spawn_blocking(move || logs.prune(settings.log_days)).await;
    }
}

async fn prune_table(db: &PgPool, rule: &Rule, batch: i64) -> Result<u64, AppError> {
    let Rule { table, expired, age, .. } = rule;
    let query = format!("DELETE FROM {table} WHERE id IN (SELECT id FROM {table} WHERE {expired} ORDER BY {age} LIMIT $2)");
    let mut total = 0;
    loop {
        // Read again for every batch: raising the period stops the deletion.
        let days = (rule.days)(&settings::load(db).await?);
        if days == 0 {
            return Ok(total);
        }
        let deleted = sqlx::query(&query)
            .bind(days)
            .bind(batch)
            .execute(db)
            .await
            .db_error("failed to prune statistics")?
            .rows_affected();
        total += deleted;
        if deleted < batch as u64 {
            return Ok(total);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_db::run_with_test_db;
    use uuid::Uuid;

    async fn counts(db: &PgPool) -> (i64, i64, i64) {
        sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM play_history), (SELECT COUNT(*) FROM listener_stats), (SELECT COUNT(*) FROM listener_sessions)",
        )
        .fetch_one(db)
        .await
        .unwrap()
    }

    async fn keep(db: &PgPool, history: i32, listeners: i32) {
        sqlx::query("UPDATE system_settings SET play_history_days = $1, listener_stats_days = $2")
            .bind(history)
            .bind(listeners)
            .execute(db)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn deletes_what_is_older_than_the_settings_and_nothing_with_zero() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            let station: Uuid = sqlx::query_scalar(
                "WITH u AS (INSERT INTO users (username, password_hash) VALUES ('keep', 'x') RETURNING id) \
                 INSERT INTO stations (name, created_by) SELECT 'Keep', id FROM u RETURNING id",
            )
            .fetch_one(db)
            .await
            .unwrap();
            // One row per day, 0.5 to 9.5 days old, plus one still open each.
            for query in [
                "INSERT INTO play_history (station_id, kind, title, started_at, ended_at) \
                 SELECT $1, 'song', 't', NOW() - (n + 0.5) * INTERVAL '1 day', NOW() - (n + 0.5) * INTERVAL '1 day' \
                 FROM generate_series(0, 9) n",
                "INSERT INTO play_history (station_id, kind, title, started_at) VALUES ($1, 'live', 't', NOW() - INTERVAL '20 days')",
                "INSERT INTO listener_stats (station_id, recorded_at) \
                 SELECT $1, NOW() - (n + 0.5) * INTERVAL '1 day' FROM generate_series(0, 9) n",
                // Connected for ten days; what counts is the end.
                "INSERT INTO listener_sessions (station_id, listener_hash, connected_at, disconnected_at) \
                 SELECT $1, 'h', NOW() - INTERVAL '10 days', NOW() - (n + 0.5) * INTERVAL '1 day' FROM generate_series(0, 9) n",
                "INSERT INTO listener_sessions (station_id, listener_hash, connected_at) VALUES ($1, 'h', NOW() - INTERVAL '20 days')",
            ] {
                sqlx::query(query).bind(station).execute(db).await.unwrap();
            }

            // Every show has a track 20 days ago and one later.
            sqlx::query(
                "WITH show AS ( \
                     INSERT INTO live_broadcasts (station_id, streamer_name, started_at, ended_at, recording_path) \
                     SELECT $1, name, NOW() - INTERVAL '20 days', NOW() - days * INTERVAL '1 day', path \
                     FROM (VALUES ('recorded', 8, 'show.mp3'), ('old', 8, NULL), ('recent', 6, NULL), ('running', NULL, NULL)) shows (name, days, path) \
                     RETURNING id, streamer_name) \
                 INSERT INTO broadcast_tracks (broadcast_id, title, started_at, ended_at) \
                 SELECT show.id, show.streamer_name, NOW() - n * INTERVAL '1 day', NOW() - n * INTERVAL '1 day' \
                 FROM show, unnest(ARRAY[20, 9]) n",
            )
            .bind(station)
            .execute(db)
            .await
            .unwrap();
            let tracks = async || -> Vec<String> {
                sqlx::query_scalar("SELECT title FROM broadcast_tracks ORDER BY title")
                    .fetch_all(db)
                    .await
                    .unwrap()
            };

            sqlx::query(
                "INSERT INTO audit_log (created_at, username, method, route, path, status) \
                 SELECT NOW() - n * INTERVAL '1 day', 'keep', 'PUT', '/', '/', 200 FROM unnest(ARRAY[364, 366]) n",
            )
            .execute(db)
            .await
            .unwrap();

            keep(db, 0, 0).await;
            prune(db, &LogStore::detached()).await;
            assert_eq!((counts(db).await, tracks().await.len()), ((11, 10, 11), 8));
            keep(db, 7, 0).await;
            prune(db, &LogStore::detached()).await;
            assert_eq!(counts(db).await, (8, 10, 11));
            assert_eq!(tracks().await, ["recent", "recent", "recorded", "recorded", "running", "running"]);
            sqlx::query("UPDATE live_broadcasts SET recording_path = NULL").execute(db).await.unwrap();
            prune(db, &LogStore::detached()).await;
            assert_eq!(tracks().await, ["recent", "recent", "running", "running"], "the recording is gone, too");
            keep(db, 0, 4).await;
            for rule in &RULES {
                prune_table(db, rule, 2).await.unwrap();
            }
            assert_eq!(counts(db).await, (8, 4, 5));
            let changes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log").fetch_one(db).await.unwrap();
            assert_eq!(changes, 1, "kept for a year unless told otherwise");
        })
        .await;
    }

    #[tokio::test]
    async fn expired_sessions_are_removed() {
        run_with_test_db(async |db| {
            let db = &db.pool;
            sqlx::query(
                "WITH u AS (INSERT INTO users (username, password_hash) VALUES ('keep', 'x') RETURNING id) \
                 INSERT INTO user_sessions (id, user_id, expires_at, refresh_hash) \
                 SELECT uuid_generate_v4(), u.id, NOW() + n * INTERVAL '1 minute', n::text FROM u, unnest(ARRAY[-1, 1]) n",
            )
            .execute(db)
            .await
            .unwrap();
            prune(db, &LogStore::detached()).await;
            let left: Vec<String> = sqlx::query_scalar("SELECT refresh_hash FROM user_sessions")
                .fetch_all(db)
                .await
                .unwrap();
            assert_eq!(left, ["1"]);
        })
        .await;
    }
}
