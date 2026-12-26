use std::collections::HashMap;

use chrono::{DateTime, Utc};
use futures::stream::BoxStream;
use sqlx::PgPool;
use uuid::Uuid;

use super::models::*;
use super::players::player_name;
use crate::errors::{AppError, DbResult};

const FILTER: &str = "station_id = $1 \
     AND ($2::text IS NULL OR kind = $2) \
     AND ($3::text IS NULL OR title ILIKE $3 OR artist ILIKE $3 OR album ILIKE $3 OR playlist_name ILIKE $3) \
     AND ($4::timestamptz IS NULL OR started_at >= $4) \
     AND ($5::timestamptz IS NULL OR started_at < $5)";

/// An ILIKE pattern that finds `text` literally, `None` when it is blank.
fn contains(text: Option<&str>) -> Option<String> {
    let text = text?.trim();
    if text.is_empty() {
        return None;
    }
    let escaped = text.replace('\\', r"\\").replace('%', r"\%").replace('_', r"\_");
    Some(format!("%{escaped}%"))
}

/// One page of the history, newest first, and the number of all matches.
pub async fn find_history(
    db: &PgPool,
    station_id: Uuid,
    filter: &HistoryFilter,
    limit: i64,
    offset: i64,
) -> Result<(Vec<HistoryEntry>, i64), AppError> {
    let pattern = contains(filter.q.as_deref());
    let entries = sqlx::query_as(&format!(
        "SELECT * FROM play_history WHERE {FILTER} ORDER BY started_at DESC, id DESC LIMIT $6 OFFSET $7"
    ))
    .bind(station_id)
    .bind(filter.kind)
    .bind(&pattern)
    .bind(filter.from)
    .bind(filter.to)
    .bind(limit)
    .bind(offset)
    .fetch_all(db)
    .await
    .db_error("failed to list the play history")?;
    let total = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM play_history WHERE {FILTER}"))
        .bind(station_id)
        .bind(filter.kind)
        .bind(&pattern)
        .bind(filter.from)
        .bind(filter.to)
        .fetch_one(db)
        .await
        .db_error("failed to count the play history")?;
    Ok((entries, total))
}

/// The whole history between two moments, newest first, row by row.
pub fn stream_history(
    db: &PgPool,
    station_id: Uuid,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
) -> BoxStream<'_, Result<HistoryEntry, sqlx::Error>> {
    sqlx::query_as(
        "SELECT * FROM play_history \
         WHERE station_id = $1 AND ($2::timestamptz IS NULL OR started_at >= $2) AND ($3::timestamptz IS NULL OR started_at < $3) \
         ORDER BY started_at DESC, id DESC",
    )
    .bind(station_id)
    .bind(from)
    .bind(to)
    .fetch(db)
}

pub async fn top_report(db: &PgPool, station_id: Uuid, days: i64, limit: i64) -> Result<TopReport, AppError> {
    // A deleted song is still one song, known by its name. The names are the
    // ones used last.
    let songs = sqlx::query_as(
        "SELECT (array_agg(song_id ORDER BY started_at DESC))[1] AS song_id, \
                (array_agg(title ORDER BY started_at DESC))[1] AS title, \
                (array_agg(artist ORDER BY started_at DESC))[1] AS artist, \
                COUNT(*) AS plays, \
                AVG((listeners_start + COALESCE(listeners_end, listeners_start)) / 2.0)::float8 AS avg_listeners, \
                COALESCE(AVG(listeners_end - listeners_start) FILTER (WHERE ended_at IS NOT NULL), 0)::float8 AS avg_change \
         FROM play_history \
         WHERE station_id = $1 AND kind = 'song' AND started_at >= NOW() - $2 * INTERVAL '1 day' \
         GROUP BY song_id, CASE WHEN song_id IS NULL THEN title END, CASE WHEN song_id IS NULL THEN artist END \
         ORDER BY plays DESC, avg_listeners DESC, title LIMIT $3",
    )
    .bind(station_id)
    .bind(days)
    .bind(limit)
    .fetch_all(db)
    .await
    .db_error("failed to rank songs")?;
    let artists = sqlx::query_as(
        "SELECT artist, COUNT(*) AS plays FROM play_history \
         WHERE station_id = $1 AND kind = 'song' AND artist <> '' AND started_at >= NOW() - $2 * INTERVAL '1 day' \
         GROUP BY artist ORDER BY plays DESC, artist LIMIT $3",
    )
    .bind(station_id)
    .bind(days)
    .bind(limit)
    .fetch_all(db)
    .await
    .db_error("failed to rank artists")?;
    Ok(TopReport { songs, artists })
}

/// Everybody who was connected at some moment of the last `days` days.
pub async fn listeners_report(db: &PgPool, station_id: Uuid, days: i64) -> Result<ListenersReport, AppError> {
    const RECENT: &str = "s.station_id = $1 AND (s.disconnected_at IS NULL OR s.disconnected_at >= NOW() - $2 * INTERVAL '1 day')";

    let (unique, sessions, avg_seconds): (i64, i64, f64) = sqlx::query_as(&format!(
        "SELECT COUNT(DISTINCT s.listener_hash), COUNT(*), \
                COALESCE(AVG(EXTRACT(epoch FROM GREATEST(COALESCE(s.disconnected_at, NOW()) - s.connected_at, INTERVAL '0'))), 0)::float8 \
         FROM listener_sessions s WHERE {RECENT}"
    ))
    .bind(station_id)
    .bind(days)
    .fetch_one(db)
    .await
    .db_error("failed to summarize listener sessions")?;

    let peak = sqlx::query_scalar(
        "SELECT COALESCE(MAX(listeners), 0) FROM listener_stats WHERE station_id = $1 AND recorded_at >= NOW() - $2 * INTERVAL '1 day'",
    )
    .bind(station_id)
    .bind(days)
    .fetch_one(db)
    .await
    .db_error("failed to find the listener peak")?;

    let agents: Vec<(String, i64)> = sqlx::query_as(&format!(
        "SELECT s.user_agent, COUNT(*) FROM listener_sessions s WHERE {RECENT} GROUP BY s.user_agent"
    ))
    .bind(station_id)
    .bind(days)
    .fetch_all(db)
    .await
    .db_error("failed to count players")?;
    let mut by_player: HashMap<&str, i64> = HashMap::new();
    for (agent, sessions) in &agents {
        *by_player.entry(player_name(agent)).or_default() += sessions;
    }
    let mut players: Vec<PlayerSessions> = by_player
        .into_iter()
        .map(|(name, sessions)| PlayerSessions {
            name: name.to_owned(),
            sessions,
        })
        .collect();
    players.sort_by(|a, b| b.sessions.cmp(&a.sessions).then_with(|| a.name.cmp(&b.name)));

    let mounts = sqlx::query_as(&format!(
        "SELECT s.mount_id, COALESCE(m.path, '') AS path, COUNT(*) AS sessions \
         FROM listener_sessions s LEFT JOIN station_mounts m ON m.id = s.mount_id \
         WHERE {RECENT} GROUP BY s.mount_id, m.path ORDER BY sessions DESC, path"
    ))
    .bind(station_id)
    .bind(days)
    .fetch_all(db)
    .await
    .db_error("failed to count sessions per mount")?;

    Ok(ListenersReport {
        unique,
        sessions,
        avg_seconds,
        peak,
        players,
        mounts,
    })
}
