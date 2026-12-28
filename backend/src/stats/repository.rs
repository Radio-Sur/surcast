use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use futures::stream::BoxStream;
use sqlx::PgPool;
use uuid::Uuid;

use super::models::*;
use super::players::player_name;
use crate::errors::{AppError, DbResult};
use crate::songs::artists::artists_sql;
use crate::util::contains_pattern;

const FILTER: &str = "station_id = $1 \
     AND ($2::text IS NULL OR kind = $2) \
     AND ($3::text IS NULL OR title ILIKE $3 OR artist ILIKE $3 OR album ILIKE $3 OR playlist_name ILIKE $3 \
          OR EXISTS (SELECT 1 FROM unnest(artists) AS performer(name) WHERE performer.name ILIKE $3)) \
     AND ($4::timestamptz IS NULL OR started_at >= $4) \
     AND ($5::timestamptz IS NULL OR started_at < $5)";

/// The columns of [`HistoryEntry`]. The credit of a DJ or an advertiser names
/// no artist.
fn entry_columns() -> String {
    format!(
        "id, kind, song_id, broadcast_id, title, artist, CASE WHEN kind = 'song' THEN {} ELSE '{{}}' END AS artists, \
         album, playlist_name, started_at, ended_at, listeners_start, listeners_end",
        artists_sql("play_history")
    )
}

/// One page of the history, newest first, and the number of all matches.
pub async fn find_history(
    db: &PgPool,
    station_id: Uuid,
    filter: &HistoryFilter,
    limit: i64,
    offset: i64,
) -> Result<(Vec<HistoryEntry>, i64), AppError> {
    let pattern = contains_pattern(filter.q.as_deref());
    let entries = sqlx::query_as(&format!(
        "SELECT {} FROM play_history WHERE {FILTER} ORDER BY started_at DESC, id DESC LIMIT $6 OFFSET $7",
        entry_columns()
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

const EXPORTED: &str = "station_id = $1 AND ($2::timestamptz IS NULL OR started_at >= $2) AND ($3::timestamptz IS NULL OR started_at < $3)";

/// Whether [`stream_history`] has a song with an artist.
pub async fn has_artists(db: &PgPool, station_id: Uuid, from: Option<DateTime<Utc>>, to: Option<DateTime<Utc>>) -> Result<bool, AppError> {
    sqlx::query_scalar(&format!(
        "SELECT EXISTS (SELECT 1 FROM play_history WHERE {EXPORTED} AND kind = 'song' AND cardinality({}) > 0)",
        artists_sql("play_history")
    ))
    .bind(station_id)
    .bind(from)
    .bind(to)
    .fetch_one(db)
    .await
    .db_error("failed to look for artists in the play history")
}

/// The whole history between two moments, newest first, row by row.
pub fn stream_history(
    db: &PgPool,
    station_id: Uuid,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
) -> BoxStream<'_, Result<HistoryEntry, sqlx::Error>> {
    static QUERY: LazyLock<String> = LazyLock::new(|| {
        format!(
            "SELECT {} FROM play_history WHERE {EXPORTED} ORDER BY started_at DESC, id DESC",
            entry_columns()
        )
    });
    sqlx::query_as(&QUERY).bind(station_id).bind(from).bind(to).fetch(db)
}

pub async fn top_report(db: &PgPool, station_id: Uuid, days: i64, limit: i64) -> Result<TopReport, AppError> {
    // A deleted song is still one song, known by its name. The names are the
    // ones used last.
    let artists = artists_sql("play_history");
    let songs = sqlx::query_as(&format!(
        "SELECT (array_agg(song_id ORDER BY started_at DESC))[1] AS song_id, \
                (array_agg(title ORDER BY started_at DESC))[1] AS title, \
                (array_agg(artist ORDER BY started_at DESC))[1] AS artist, \
                (array_agg(to_jsonb({artists}) ORDER BY started_at DESC))[1] AS artists, \
                COUNT(*) AS plays, \
                AVG((listeners_start + COALESCE(listeners_end, listeners_start)) / 2.0)::float8 AS avg_listeners, \
                COALESCE(AVG(listeners_end - listeners_start) FILTER (WHERE ended_at IS NOT NULL), 0)::float8 AS avg_change \
         FROM play_history \
         WHERE station_id = $1 AND kind = 'song' AND started_at >= NOW() - $2 * INTERVAL '1 day' \
         GROUP BY song_id, CASE WHEN song_id IS NULL THEN title END, CASE WHEN song_id IS NULL THEN artist END \
         ORDER BY plays DESC, avg_listeners DESC, title LIMIT $3"
    ))
    .bind(station_id)
    .bind(days)
    .bind(limit)
    .fetch_all(db)
    .await
    .db_error("failed to rank songs")?;
    // Spellings that differ only in case are one artist, as in the library.
    let artists = sqlx::query_as(&format!(
        "SELECT mode() WITHIN GROUP (ORDER BY performer.name) AS artist, COUNT(DISTINCT id) AS plays \
         FROM play_history CROSS JOIN LATERAL unnest({artists}) AS performer(name) \
         WHERE station_id = $1 AND kind = 'song' AND started_at >= NOW() - $2 * INTERVAL '1 day' \
         GROUP BY lower(performer.name) ORDER BY plays DESC, lower(performer.name) LIMIT $3"
    ))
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
