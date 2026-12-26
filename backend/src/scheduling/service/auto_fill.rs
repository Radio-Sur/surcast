use std::collections::HashSet;

use rand::prelude::IndexedRandom;
use rand::RngExt;
use sqlx::PgConnection;
use uuid::Uuid;

use super::chart::{self, ChartRun, ChartSong};
use crate::errors::{AppError, DbResult};
use crate::playlists::models::PlaylistMode;
use crate::scheduling::models::{AutoDjMode, SourceType};

pub struct AutoFillConfig {
    pub source_type: SourceType,
    pub source_playlist_id: Option<Uuid>,
    /// `source_playlist_id` is a chart: its order overrides `mode`.
    pub source_is_chart: bool,
    /// The scheduled playlist the songs are queued as a run of; `None` for the
    /// station's own AutoDJ.
    pub origin_playlist_id: Option<Uuid>,
    pub mode: AutoDjMode,
    pub avoid_repeat: bool,
    pub min_gap: i32,
    pub songs_ahead: i32,
}

pub(crate) async fn lock_station_queue(connection: &mut PgConnection, station_id: Uuid) -> Result<(), AppError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(station_id.to_string())
        .execute(connection)
        .await
        .db_error("failed to lock AutoDJ queue")?;
    Ok(())
}

pub(crate) async fn count_upcoming(connection: &mut PgConnection, station_id: Uuid) -> Result<i64, AppError> {
    sqlx::query_scalar(
        "SELECT COUNT(*)
         FROM station_queue sq
         JOIN stations st ON st.id = sq.station_id
         WHERE sq.station_id = $1
           AND sq.song_id IS NOT NULL
           AND sq.id <> ALL(st.consumed_queue_item_ids)
           AND (
               (st.current_queue_item_id IS NULL AND sq.position > st.current_song_index)
               OR (st.current_queue_item_id IS NOT NULL AND sq.id IS DISTINCT FROM st.current_queue_item_id)
           )",
    )
    .bind(station_id)
    .fetch_one(connection)
    .await
    .db_error("failed to count upcoming songs")
}
async fn fill_demand(connection: &mut PgConnection, station_id: Uuid, target: i64) -> Result<i64, AppError> {
    let upcoming = count_upcoming(&mut *connection, station_id).await?;
    if upcoming >= target {
        return Ok(0);
    }

    // Without an unconsumed current row, the first inserted song becomes
    // current and does not count toward the requested upcoming window.
    // Blocks only matter here while one of them is current.
    let queue_empty: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS (
             SELECT 1 FROM station_queue sq
             JOIN stations st ON st.id = sq.station_id
             WHERE sq.station_id = $1
               AND (sq.song_id IS NOT NULL OR sq.id = st.current_queue_item_id)
               AND sq.id <> ALL(st.consumed_queue_item_ids)
         )",
    )
    .bind(station_id)
    .fetch_one(&mut *connection)
    .await
    .db_error("failed to check whether the queue is empty")?;

    let needed = target - upcoming + i64::from(queue_empty);
    tracing::debug!(station_id = %station_id, target, upcoming, queue_empty, needed, "AutoDJ fill demand");
    Ok(needed)
}

async fn active_song_ids(connection: &mut PgConnection, station_id: Uuid) -> Result<HashSet<Uuid>, AppError> {
    sqlx::query_scalar(
        "SELECT sq.song_id
         FROM station_queue sq
         JOIN stations st ON st.id = sq.station_id
         WHERE sq.station_id = $1
           AND sq.song_id IS NOT NULL
           AND (sq.id IS NOT DISTINCT FROM st.current_queue_item_id
                OR sq.id <> ALL(st.consumed_queue_item_ids))",
    )
    .bind(station_id)
    .fetch_all(connection)
    .await
    .db_error("failed to load active queue songs")
    .map(|song_ids: Vec<Uuid>| song_ids.into_iter().collect())
}

/// Must run before a song of `playlist_id` (`None`: a song outside any playlist
/// run) is appended. Marks the end of the run the queue ends with when the new
/// song does not continue it; charts mark their own last song. Returns whether
/// the newest queued song comes from `playlist_id`.
pub(super) async fn close_previous_run(
    connection: &mut PgConnection,
    station_id: Uuid,
    playlist_id: Option<Uuid>,
) -> Result<bool, AppError> {
    let newest = sqlx::query_as::<_, (Uuid, Option<Uuid>, bool)>(
        "SELECT sq.id, sq.origin_playlist_id, COALESCE(p.mode = 'standard' AND NOT sq.playlist_last, false)
         FROM station_queue sq
         LEFT JOIN playlists p ON p.id = sq.origin_playlist_id
         WHERE sq.station_id = $1 AND sq.song_id IS NOT NULL
         ORDER BY sq.position DESC
         LIMIT 1",
    )
    .bind(station_id)
    .fetch_optional(&mut *connection)
    .await
    .db_error("failed to find newest queued song")?;

    let Some((item_id, origin_playlist_id, open)) = newest else {
        return Ok(false);
    };
    if origin_playlist_id == playlist_id {
        return Ok(true);
    }
    if open {
        sqlx::query("UPDATE station_queue SET playlist_last = true WHERE id = $1")
            .bind(item_id)
            .execute(connection)
            .await
            .db_error("failed to mark the end of a playlist run")?;
    }
    Ok(false)
}

pub(super) async fn insert_song(
    connection: &mut PgConnection,
    station_id: Uuid,
    song_id: Uuid,
    origin_playlist_id: Option<Uuid>,
    is_auto_dj: bool,
    playlist_first: bool,
    playlist_last: bool,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO station_queue (station_id, song_id, position, origin_playlist_id, is_auto_dj, playlist_first, playlist_last)
         SELECT $1, $2, COALESCE(MAX(position), -1) + 1, $3, $4, $5, $6 FROM station_queue WHERE station_id = $1",
    )
    .bind(station_id)
    .bind(song_id)
    .bind(origin_playlist_id)
    .bind(is_auto_dj)
    .bind(playlist_first)
    .bind(playlist_last)
    .execute(connection)
    .await
    .db_error("failed to queue song")?;
    Ok(())
}

/// The station's AutoDJ window, with the legacy default of five.
pub(super) async fn station_songs_ahead(connection: &mut PgConnection, station_id: Uuid) -> Result<i32, AppError> {
    sqlx::query_scalar("SELECT songs_ahead FROM station_auto_fill WHERE station_id = $1")
        .bind(station_id)
        .fetch_optional(connection)
        .await
        .db_error("failed to load auto-fill songs_ahead")
        .map(|songs_ahead| songs_ahead.unwrap_or(5))
}

pub(crate) async fn fill_from_playlist_locked(
    connection: &mut PgConnection,
    station_id: Uuid,
    playlist_id: Uuid,
    songs_ahead: Option<i32>,
    analyze: &mut Vec<Uuid>,
) -> Result<(), AppError> {
    let song_ids: Vec<Uuid> = sqlx::query_scalar("SELECT ps.song_id FROM playlist_songs ps WHERE ps.playlist_id = $1 ORDER BY ps.position")
        .bind(playlist_id)
        .fetch_all(&mut *connection)
        .await
        .db_error("failed to fetch playlist songs")?;

    if song_ids.is_empty() {
        return Ok(());
    }

    // The playlist fill tops the queue up to the same songs_ahead window as
    // every other fill — it must never dump the whole playlist in one go.
    // The schedule's own setting wins over the station's AutoDJ minimum.
    let target = match songs_ahead {
        Some(songs_ahead) => songs_ahead,
        None => station_songs_ahead(&mut *connection, station_id).await?,
    };

    let need = fill_demand(&mut *connection, station_id, i64::from(target)).await?;
    if need == 0 {
        return Ok(());
    }

    let active_song_ids = active_song_ids(&mut *connection, station_id).await?;
    let added = analyze.len();
    analyze.extend(
        song_ids
            .into_iter()
            .filter(|song_id| !active_song_ids.contains(song_id))
            .take(need as usize),
    );
    if analyze.len() == added {
        return Ok(());
    }

    let mut first = !close_previous_run(&mut *connection, station_id, Some(playlist_id)).await?;
    for &song_id in &analyze[added..] {
        insert_song(&mut *connection, station_id, song_id, Some(playlist_id), false, first, false).await?;
        first = false;
    }

    Ok(())
}

async fn pick_from_playlist(connection: &mut PgConnection, playlist_id: Uuid) -> Result<Vec<Uuid>, AppError> {
    sqlx::query_scalar(
        "SELECT ps.song_id FROM playlist_songs ps JOIN songs s ON s.id = ps.song_id
         WHERE ps.playlist_id = $1 AND s.missing_since IS NULL ORDER BY ps.position",
    )
    .bind(playlist_id)
    .fetch_all(&mut *connection)
    .await
    .db_error("failed to pick songs from playlist")
}

async fn pick_from_station_library(connection: &mut PgConnection, station_id: Uuid) -> Result<Vec<Uuid>, AppError> {
    sqlx::query_scalar(
        "SELECT ss.song_id FROM station_songs ss JOIN songs s ON s.id = ss.song_id
         WHERE ss.station_id = $1 AND s.missing_since IS NULL",
    )
    .bind(station_id)
    .fetch_all(&mut *connection)
    .await
    .db_error("failed to pick from station library")
}

async fn pick_from_global_library(connection: &mut PgConnection) -> Result<Vec<Uuid>, AppError> {
    sqlx::query_scalar("SELECT id FROM songs WHERE missing_since IS NULL")
        .fetch_all(&mut *connection)
        .await
        .db_error("failed to pick from global library")
}

/// What the next song is chosen from.
enum Candidates {
    Songs(Vec<Uuid>),
    /// A chart dictates its next song.
    Chart(ChartSong),
    /// Nothing but charts that already ended.
    ChartOver,
}

async fn pick_weighted(
    connection: &mut PgConnection,
    station_id: Uuid,
    run: ChartRun<'_>,
    excluded: &HashSet<Uuid>,
) -> Result<Candidates, AppError> {
    let weighted = sqlx::query_as::<_, (Uuid, i32, PlaylistMode)>(
        "SELECT safp.playlist_id, safp.weight, p.mode
         FROM station_auto_fill_playlists safp
         JOIN playlists p ON p.id = safp.playlist_id
         WHERE safp.station_id = $1 AND safp.weight > 0",
    )
    .bind(station_id)
    .fetch_all(&mut *connection)
    .await
    .db_error("failed to load weighted playlists")?;

    let mut eligible = Vec::new();
    let mut repeat = Vec::new();
    let mut chart_over = false;
    for (playlist_id, weight, mode) in weighted {
        if mode == PlaylistMode::Chart {
            match chart::next_song(&mut *connection, station_id, playlist_id, run).await? {
                Some(song) if excluded.contains(&song.song_id) => repeat.push((weight, Candidates::Chart(song))),
                Some(song) => eligible.push((weight, Candidates::Chart(song))),
                None => chart_over = true,
            }
            continue;
        }
        let songs = pick_from_playlist(&mut *connection, playlist_id).await?;
        if songs.is_empty() {
            continue;
        }
        let unique: Vec<_> = songs.iter().copied().filter(|song_id| !excluded.contains(song_id)).collect();
        repeat.push((weight, Candidates::Songs(songs)));
        if !unique.is_empty() {
            eligible.push((weight, Candidates::Songs(unique)));
        }
    }
    let candidates = if eligible.is_empty() { repeat } else { eligible };
    if candidates.is_empty() {
        return Ok(if chart_over {
            Candidates::ChartOver
        } else {
            Candidates::Songs(Vec::new())
        });
    }
    let total_weight: i32 = candidates.iter().map(|(weight, _)| *weight).sum();
    let mut rng = rand::make_rng::<rand::rngs::StdRng>();
    let pick = rng.random_range(0..total_weight);
    let mut cumulative = 0;
    for (weight, songs) in candidates {
        cumulative += weight;
        if pick < cumulative {
            return Ok(songs);
        }
    }
    unreachable!("positive weights cover the sampled range")
}

async fn apply_mode_to_candidates(
    connection: &mut PgConnection,
    candidates: &[Uuid],
    mode: &AutoDjMode,
    station_id: Uuid,
) -> Result<Uuid, AppError> {
    if candidates.is_empty() {
        return Err(AppError::bad_request("No songs available for selection".into()).with_code("NO_SONGS_AVAILABLE"));
    }
    let mut rng = rand::make_rng::<rand::rngs::StdRng>();
    let selected = match mode {
        AutoDjMode::Sequential => {
            sqlx::query_scalar::<_, Option<i32>>(
                "SELECT MAX(sq.position) FROM station_queue sq JOIN station_songs ss ON ss.song_id = sq.song_id WHERE sq.station_id = $1 AND sq.origin_playlist_id IS NOT NULL AND NOT sq.is_auto_dj AND ss.song_id = ANY($2)",
            )
            .bind(station_id)
            .bind(candidates)
            .fetch_optional(&mut *connection)
            .await
            .db_error("failed to find last sequential position")?
            .flatten()
            .map(|last_pos| {
                let idx = last_pos as usize % candidates.len();
                candidates[idx]
            })
            .unwrap_or_else(|| candidates[0])
        }
        AutoDjMode::Reverse => {
            let last_song = sqlx::query_scalar::<_, Uuid>(
                "SELECT song_id FROM station_queue WHERE station_id = $1 AND song_id IS NOT NULL ORDER BY position DESC LIMIT 1",
            )
            .bind(station_id)
            .fetch_optional(&mut *connection)
            .await
            .db_error("failed to find last played song")?;

            match last_song {
                Some(last_id) => {
                    let idx = candidates.iter().position(|&id| id == last_id).unwrap_or(0);
                    let prev_idx = if idx == 0 { candidates.len() - 1 } else { idx - 1 };
                    candidates[prev_idx]
                }
                None => candidates[candidates.len() - 1],
            }
        }
        AutoDjMode::Random => candidates[rng.random_range(0..candidates.len())],
    };
    Ok(selected)
}

async fn load_candidates(
    connection: &mut PgConnection,
    station_id: Uuid,
    config: &AutoFillConfig,
    run: ChartRun<'_>,
    excluded: &HashSet<Uuid>,
) -> Result<Candidates, AppError> {
    let song_ids = match config.source_type {
        SourceType::Playlist => match config.source_playlist_id {
            Some(playlist_id) if config.source_is_chart => {
                let next = chart::next_song(&mut *connection, station_id, playlist_id, run).await?;
                return Ok(next.map_or(Candidates::ChartOver, Candidates::Chart));
            }
            Some(playlist_id) => pick_from_playlist(&mut *connection, playlist_id).await?,
            None => Vec::new(),
        },
        SourceType::StationLibrary => pick_from_station_library(&mut *connection, station_id).await?,
        SourceType::GlobalLibrary => pick_from_global_library(&mut *connection).await?,
        SourceType::WeightedPlaylists => return pick_weighted(&mut *connection, station_id, run, excluded).await,
    };
    Ok(Candidates::Songs(song_ids))
}

/// Picks one of `song_ids`, which must not be empty.
async fn pick_song(
    connection: &mut PgConnection,
    station_id: Uuid,
    song_ids: &[Uuid],
    config: &AutoFillConfig,
    excluded: &HashSet<Uuid>,
) -> Result<Uuid, AppError> {
    let min_gap = config.min_gap;
    let unique: Vec<_> = song_ids.iter().copied().filter(|song_id| !excluded.contains(song_id)).collect();
    let candidates = if unique.is_empty() { song_ids } else { &unique };
    let selected = apply_mode_to_candidates(&mut *connection, candidates, &config.mode, station_id).await?;

    let unique_artist_count: i64 = if config.avoid_repeat {
        sqlx::query_scalar("SELECT COUNT(DISTINCT artist) FROM songs WHERE id = ANY($1) AND artist != ''")
            .bind(song_ids)
            .fetch_one(&mut *connection)
            .await
            .db_error("failed to count unique artists")?
    } else {
        0
    };

    if config.avoid_repeat && min_gap > 0 && unique_artist_count > 1 {
        let recent_artists: Vec<String> = sqlx::query_scalar(
            "SELECT s.artist FROM station_queue sq JOIN songs s ON s.id = sq.song_id WHERE sq.station_id = $1 GROUP BY s.artist ORDER BY MAX(sq.position) DESC LIMIT $2",
        )
        .bind(station_id)
        .bind(min_gap)
        .fetch_all(&mut *connection)
        .await
        .db_error("failed to query recent artists")?;

        let selected_artist: Option<String> = sqlx::query_scalar("SELECT artist FROM songs WHERE id = $1")
            .bind(selected)
            .fetch_optional(&mut *connection)
            .await
            .db_error("failed to find selected artist")?;

        if let Some(artist) = &selected_artist {
            if !artist.is_empty() && recent_artists.contains(artist) {
                let recent_ids: Vec<Uuid> = sqlx::query_scalar(
                    "SELECT sq.song_id FROM station_queue sq WHERE sq.station_id = $1 AND sq.song_id IS NOT NULL ORDER BY sq.position DESC LIMIT $2",
                )
                .bind(station_id)
                .bind(min_gap)
                .fetch_all(&mut *connection)
                .await
                .db_error("failed to find recent queue entries")?;

                let mut safe = Vec::new();
                let mut rng = rand::make_rng::<rand::rngs::StdRng>();
                for id in candidates {
                    if recent_ids.contains(id) {
                        continue;
                    }
                    let artist_name: Option<String> = sqlx::query_scalar("SELECT artist FROM songs WHERE id = $1")
                        .bind(id)
                        .fetch_optional(&mut *connection)
                        .await
                        .db_error("failed to check candidate artist")?;
                    if artist_name.as_ref().is_some_and(|artist| recent_artists.contains(artist)) {
                        continue;
                    }
                    safe.push(*id);
                }

                if !safe.is_empty() {
                    return Ok(*safe.choose(&mut rng).unwrap_or(&selected));
                }

                return Ok(selected);
            }
        }
    }

    Ok(selected)
}

enum Step {
    Added,
    ChartOver,
    NoSongs,
}

async fn pick_and_insert_song(
    connection: &mut PgConnection,
    station_id: Uuid,
    config: &AutoFillConfig,
    run: ChartRun<'_>,
    excluded: &mut HashSet<Uuid>,
    analyze: &mut Vec<Uuid>,
) -> Result<Step, AppError> {
    let song_id = match load_candidates(&mut *connection, station_id, config, run, excluded).await? {
        Candidates::Chart(song) => {
            chart::append(&mut *connection, station_id, &song, run).await?;
            song.song_id
        }
        Candidates::ChartOver => return Ok(Step::ChartOver),
        Candidates::Songs(song_ids) if song_ids.is_empty() => {
            tracing::warn!(station_id = %station_id, source_type = %config.source_type, "AutoDJ: no songs in source");
            return Ok(Step::NoSongs);
        }
        Candidates::Songs(song_ids) => {
            let song_id = pick_song(&mut *connection, station_id, &song_ids, config, excluded).await?;
            let origin = config.origin_playlist_id;
            let continues = close_previous_run(&mut *connection, station_id, origin).await?;
            insert_song(
                &mut *connection,
                station_id,
                song_id,
                origin,
                true,
                origin.is_some() && !continues,
                false,
            )
            .await?;
            song_id
        }
    };
    analyze.push(song_id);
    excluded.insert(song_id);
    Ok(Step::Added)
}

/// Tops the queue up to `config.songs_ahead`. Returns whether it stopped short
/// because the charts of the source ended.
pub(super) async fn fill_from_auto_dj_source_locked(
    connection: &mut PgConnection,
    station_id: Uuid,
    config: &AutoFillConfig,
    run: ChartRun<'_>,
    analyze: &mut Vec<Uuid>,
) -> Result<bool, AppError> {
    let need = fill_demand(&mut *connection, station_id, i64::from(config.songs_ahead)).await?;
    if need == 0 {
        return Ok(false);
    }
    let mut excluded = active_song_ids(&mut *connection, station_id).await?;
    for _ in 0..need {
        match pick_and_insert_song(&mut *connection, station_id, config, run, &mut excluded, analyze).await? {
            Step::Added => {}
            Step::ChartOver => return Ok(true),
            Step::NoSongs => return Ok(false),
        }
    }
    Ok(false)
}

/// Fills from the station's AutoDJ configuration. `slot` is set when AutoDJ
/// takes over the rest of a schedule slot: the slot's `run_key` and window.
pub(super) async fn fill_from_auto_config_locked(
    connection: &mut PgConnection,
    station_id: Uuid,
    slot: Option<(&str, i32)>,
    analyze: &mut Vec<Uuid>,
) -> Result<(), AppError> {
    let config = sqlx::query_as::<_, (bool, AutoDjMode, SourceType, Option<Uuid>, Option<PlaylistMode>, bool, i32, i32)>(
        "SELECT enabled, af.mode, source_type, source_playlist_id, p.mode, avoid_artist_repeat, min_song_gap, songs_ahead
         FROM station_auto_fill af
         LEFT JOIN playlists p ON p.id = af.source_playlist_id
         WHERE station_id = $1",
    )
    .bind(station_id)
    .fetch_optional(&mut *connection)
    .await
    .db_error("failed to load auto-fill config")?;

    let Some((enabled, mode, source_type, source_playlist_id, playlist_mode, avoid_repeat, min_gap, songs_ahead)) = config else {
        tracing::warn!(station_id = %station_id, "AutoDJ: no config row found");
        return Ok(());
    };

    if !enabled {
        tracing::warn!(station_id = %station_id, "AutoDJ: disabled");
        return Ok(());
    }

    let config = AutoFillConfig {
        source_type,
        source_playlist_id,
        source_is_chart: playlist_mode == Some(PlaylistMode::Chart),
        origin_playlist_id: None,
        mode,
        avoid_repeat,
        min_gap,
        songs_ahead: slot.map_or(songs_ahead, |(_, songs_ahead)| songs_ahead),
    };
    let run = ChartRun {
        key: chart::AUTO_FILL_RUN,
        slot_key: slot.map(|(run_key, _)| run_key),
        looping: true,
    };

    if fill_from_auto_dj_source_locked(&mut *connection, station_id, &config, run, analyze).await? {
        tracing::warn!(station_id = %station_id, "AutoDJ: no playable songs in the chart");
    }
    Ok(())
}
