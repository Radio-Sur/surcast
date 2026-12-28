//! Playlists that play in playlist order: charts, and the playlist of a slot
//! without a mode. Where a run stands is kept
//! in `station_chart_progress`, never derived from the queue: rows there are
//! trimmed, moved and removed freely.

use chrono::NaiveDate;
use sqlx::PgConnection;
use uuid::Uuid;

use super::picks::Undo;
use super::selection::{key_columns, Airings, Candidate, SongRow};
use crate::errors::{AppError, DbResult};
use crate::scheduling::validity::valid_on;

/// `last_position` of a chart that already played in full during its run.
const FINISHED: i32 = i32::MAX;

/// The automatic run charts are picked for.
#[derive(Clone, Copy)]
pub(super) struct ChartRun<'a> {
    /// A chart last played under another key starts from the top.
    pub key: &'a str,
    /// Set while AutoDJ fills the rest of a schedule slot: a chart that already
    /// belongs to the slot stays under the slot's key, or the slot and AutoDJ
    /// would keep restarting it.
    pub slot_key: Option<&'a str>,
    /// Start over after the last song instead of ending the run.
    pub looping: bool,
}

type Progress = (String, Option<Uuid>, i32);

#[derive(Clone, Debug)]
pub(super) struct ChartSong {
    pub song: Candidate,
    pub playlist_id: Uuid,
    pub first: bool,
    pub last: bool,
    position: i32,
    run_key: String,
    /// The stored progress, whatever run it belongs to.
    previous: Option<Progress>,
}

#[derive(sqlx::FromRow)]
struct PlacedSong {
    #[sqlx(flatten)]
    song: SongRow,
    position: i32,
}

/// The next song of the chart that can be played on this date, or `None` when
/// the run is over or there is none. `airings` are those it will be compared
/// with.
pub(super) async fn next_song(
    connection: &mut PgConnection,
    station_id: Uuid,
    playlist_id: Uuid,
    run: ChartRun<'_>,
    airs_on: NaiveDate,
    airings: &mut Airings,
) -> Result<Option<ChartSong>, AppError> {
    let previous = sqlx::query_as::<_, Progress>(
        "SELECT run_key, last_song_id, last_position FROM station_chart_progress WHERE station_id = $1 AND playlist_id = $2",
    )
    .bind(station_id)
    .bind(playlist_id)
    .fetch_optional(&mut *connection)
    .await
    .db_error("failed to load chart progress")?;
    let progress = previous
        .clone()
        .filter(|(key, _, _)| key == run.key || Some(key.as_str()) == run.slot_key);

    let mut first = progress.is_none();
    let (run_key, last_song_id, last_position) = progress.unwrap_or_else(|| (run.key.to_owned(), None, -1));

    let mut songs = songs_after(&mut *connection, playlist_id, last_song_id, last_position, airs_on).await?;
    if songs.is_empty() && run.looping && !first {
        first = true;
        songs = songs_after(&mut *connection, playlist_id, None, -1, airs_on).await?;
    }

    Ok(songs.first().map(|placed| ChartSong {
        song: airings.candidate(placed.song.id, &placed.song.keys, placed.song.seconds),
        playlist_id,
        first,
        last: songs.len() == 1,
        position: placed.position,
        run_key,
        previous,
    }))
}

/// Up to two playable songs behind the given one. `last_position` only counts
/// once that song left the playlist.
async fn songs_after(
    connection: &mut PgConnection,
    playlist_id: Uuid,
    last_song_id: Option<Uuid>,
    last_position: i32,
    airs_on: NaiveDate,
) -> Result<Vec<PlacedSong>, AppError> {
    sqlx::query_as(&format!(
        "SELECT s.id, s.duration AS seconds, {}, ps.position
         FROM playlist_songs ps
         JOIN songs s ON s.id = ps.song_id
         WHERE ps.playlist_id = $1
           AND s.missing_since IS NULL AND {}
           AND ps.position > COALESCE((SELECT position FROM playlist_songs WHERE playlist_id = $1 AND song_id = $2), $3)
         ORDER BY ps.position
         LIMIT 2",
        key_columns("s"),
        valid_on("s", "$4")
    ))
    .bind(playlist_id)
    .bind(last_song_id)
    .bind(last_position)
    .bind(airs_on)
    .fetch_all(connection)
    .await
    .db_error("failed to find next chart songs")
}

/// Moves the chart on to the song, which the caller queues in the same
/// transaction.
pub(super) async fn advance(connection: &mut PgConnection, station_id: Uuid, song: ChartSong, run: ChartRun<'_>) -> Result<Undo, AppError> {
    let (last_song_id, last_position) = if song.last && !run.looping {
        // Not the song itself: re-sorting the chart later in the slot would
        // put songs behind it again.
        (None, FINISHED)
    } else {
        (Some(song.song.id), song.position)
    };
    sqlx::query(
        "INSERT INTO station_chart_progress (station_id, playlist_id, run_key, last_song_id, last_position)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (station_id, playlist_id)
         DO UPDATE SET run_key = $3, last_song_id = $4, last_position = $5, updated_at = NOW()",
    )
    .bind(station_id)
    .bind(song.playlist_id)
    .bind(&song.run_key)
    .bind(last_song_id)
    .bind(last_position)
    .execute(connection)
    .await
    .db_error("failed to save chart progress")?;
    Ok(Undo::Chart {
        playlist_id: song.playlist_id,
        last: song.previous,
    })
}
