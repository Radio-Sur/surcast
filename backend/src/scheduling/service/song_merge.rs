//! Keeps the progress of AutoDJ when one song takes the place of others.
//!
//! A playlist that had several of them keeps the first place only. Progress
//! that stood at another one must not jump there, or everything in between
//! would play again.

use std::collections::hash_map::Entry;
use std::collections::HashMap;

use chrono::Utc;
use sqlx::types::Json;
use sqlx::PgConnection;
use uuid::Uuid;

use super::auto_fill::sequence_from;
use super::picks::{AutoPick, Undo};
use super::selection::{key_columns, Candidate};
use crate::errors::{AppError, DbResult};
use crate::scheduling::models::AutoDjMode;
use crate::scheduling::validity::{air_date, valid_on};

/// Progress that names one of the songs, as of before the merge. Create it
/// before the playlists and libraries change, and [`save`](Self::save) it
/// after that, but before the songs are deleted. Expects the queue lock of every
/// station.
pub(crate) struct ProgressMerge {
    keep: Uuid,
    remove: Vec<Uuid>,
    /// Station, playlist, song, position.
    charts: Vec<(Uuid, Uuid, Uuid, i32)>,
    /// Station, source, mode, song, index.
    sequences: Vec<(Uuid, String, AutoDjMode, Uuid, i32)>,
    /// Queue item, station, how to take its choice back.
    picks: Vec<(Uuid, Uuid, Json<AutoPick>)>,
    /// Places by playlist and song.
    positions: HashMap<(Uuid, Uuid), i32>,
    /// The songs of a source in its order, by station and source.
    sources: HashMap<(Uuid, String), Vec<Candidate>>,
}

impl ProgressMerge {
    pub async fn load(connection: &mut PgConnection, keep: Uuid, remove: &[Uuid]) -> Result<Self, AppError> {
        let mut group = remove.to_vec();
        group.push(keep);
        let charts = sqlx::query_as(
            "SELECT station_id, playlist_id, last_song_id, last_position FROM station_chart_progress WHERE last_song_id = ANY($1)",
        )
        .bind(&group)
        .fetch_all(&mut *connection)
        .await
        .db_error("failed to load chart progress")?;
        let sequences = sqlx::query_as(
            "SELECT station_id, source_key, mode, last_song_id, last_index FROM station_sequence_progress WHERE last_song_id = ANY($1)",
        )
        .bind(&group)
        .fetch_all(&mut *connection)
        .await
        .db_error("failed to load the places in sources")?;
        let picks = sqlx::query_as(
            "SELECT id, station_id, auto_pick FROM station_queue
             WHERE auto_pick IS NOT NULL
               AND EXISTS (SELECT 1 FROM unnest($1::uuid[]) AS song(id) WHERE strpos(auto_pick::text, song.id::text) > 0)",
        )
        .bind(&group)
        .fetch_all(&mut *connection)
        .await
        .db_error("failed to load automatic choices")?;
        let mut merge = Self {
            keep,
            remove: remove.to_vec(),
            charts,
            sequences,
            picks,
            positions: positions(&mut *connection, &group).await?,
            sources: HashMap::new(),
        };
        merge.sources = merge.load_sources(connection).await?;
        Ok(merge)
    }

    pub async fn save(self, connection: &mut PgConnection) -> Result<(), AppError> {
        let kept = positions(&mut *connection, &[self.keep]).await?;
        let sources = self.load_sources(&mut *connection).await?;

        for (station_id, playlist_id, song_id, position) in &self.charts {
            let (song_id, position) = self.in_chart(&kept, *playlist_id, *song_id, *position);
            sqlx::query(
                "UPDATE station_chart_progress SET last_song_id = $3, last_position = $4 WHERE station_id = $1 AND playlist_id = $2",
            )
            .bind(station_id)
            .bind(playlist_id)
            .bind(song_id)
            .bind(position)
            .execute(&mut *connection)
            .await
            .db_error("failed to move chart progress")?;
        }
        for (station_id, source, mode, song_id, index) in &self.sequences {
            let (song_id, index) = self.in_sequence(&sources, *station_id, source, *mode, (*song_id, *index));
            sqlx::query(
                "UPDATE station_sequence_progress SET last_song_id = $4, last_index = $5
                 WHERE station_id = $1 AND source_key = $2 AND mode = $3",
            )
            .bind(station_id)
            .bind(source)
            .bind(*mode)
            .bind(song_id)
            .bind(index)
            .execute(&mut *connection)
            .await
            .db_error("failed to move the place in a source")?;
        }
        for (item_id, station_id, pick) in &self.picks {
            let mut pick = pick.0.clone();
            for undo in &mut pick.undo {
                match undo {
                    Undo::Shuffle { song_id, .. } if self.remove.contains(song_id) => *song_id = self.keep,
                    Undo::Sequence {
                        source,
                        mode,
                        last: Some(last),
                    } if self.concerns(last.0) => *last = self.in_sequence(&sources, *station_id, source, *mode, *last),
                    Undo::Chart {
                        playlist_id,
                        last: Some((_, last @ Some(_), position)),
                    } => {
                        if let Some(song_id) = last.filter(|song_id| self.concerns(*song_id)) {
                            (*last, *position) = self.in_chart(&kept, *playlist_id, song_id, *position);
                        }
                    }
                    _ => {}
                }
            }
            sqlx::query("UPDATE station_queue SET auto_pick = $2 WHERE id = $1")
                .bind(item_id)
                .bind(Json(pick))
                .execute(&mut *connection)
                .await
                .db_error("failed to move an automatic choice")?;
        }

        // Played in this round is played, whichever of the files it was.
        sqlx::query(
            "INSERT INTO station_shuffle_played (station_id, source_key, song_id, cycle)
             SELECT station_id, source_key, $1, MAX(cycle) FROM station_shuffle_played WHERE song_id = ANY($2) GROUP BY station_id, source_key
             ON CONFLICT (station_id, source_key, song_id) DO UPDATE SET cycle = GREATEST(station_shuffle_played.cycle, EXCLUDED.cycle)",
        )
        .bind(self.keep)
        .bind(&self.remove)
        .execute(&mut *connection)
        .await
        .db_error("failed to merge shuffle progress")?;
        sqlx::query("DELETE FROM station_shuffle_played WHERE song_id = ANY($1)")
            .bind(&self.remove)
            .execute(connection)
            .await
            .db_error("failed to remove merged shuffle progress")?;
        Ok(())
    }

    fn concerns(&self, song_id: Uuid) -> bool {
        song_id == self.keep || self.remove.contains(&song_id)
    }

    /// Without a song the position alone counts, see `chart::songs_after`.
    fn in_chart(&self, kept: &HashMap<(Uuid, Uuid), i32>, playlist_id: Uuid, song_id: Uuid, position: i32) -> (Option<Uuid>, i32) {
        match self.positions.get(&(playlist_id, song_id)) {
            Some(place) if kept.get(&(playlist_id, self.keep)) == Some(place) => (Some(self.keep), position),
            place => (None, place.copied().unwrap_or(position)),
        }
    }

    /// A place with the same song coming next as before.
    fn in_sequence(
        &self,
        after: &HashMap<(Uuid, String), Vec<Candidate>>,
        station_id: Uuid,
        source: &str,
        mode: AutoDjMode,
        last: (Uuid, i32),
    ) -> (Uuid, i32) {
        let key = (station_id, source.to_owned());
        let (Some(before), Some(after)) = (self.sources.get(&key), after.get(&key)) else {
            return (self.keep, last.1);
        };
        let reverse = mode == AutoDjMode::Reverse;
        let due = sequence_from(before, Some(last), reverse)
            .into_iter()
            .map(|index| before[index].id)
            .find(|song_id| !self.concerns(*song_id));
        let Some(due) = due.and_then(|due| after.iter().position(|song| song.id == due)) else {
            return (self.keep, 0);
        };
        let count = after.len();
        let index = if reverse { due + 1 } else { due + count - 1 } % count;
        (after[index].id, index as i32)
    }

    async fn load_sources(&self, connection: &mut PgConnection) -> Result<HashMap<(Uuid, String), Vec<Candidate>>, AppError> {
        let stored = self.sequences.iter().map(|(station_id, source, ..)| (*station_id, source));
        let undone = self.picks.iter().flat_map(|(_, station_id, pick)| {
            pick.undo.iter().filter_map(move |undo| match undo {
                Undo::Sequence {
                    source,
                    last: Some((song_id, _)),
                    ..
                } if self.concerns(*song_id) => Some((*station_id, source)),
                _ => None,
            })
        });
        let keys: Vec<(Uuid, String)> = stored
            .chain(undone)
            .map(|(station_id, source)| (station_id, source.clone()))
            .collect();
        // Before the merge the songs that go are still there.
        let gone: &[Uuid] = if self.sources.is_empty() { &[] } else { &self.remove };
        let mut sources = HashMap::new();
        for key in keys {
            if let Entry::Vacant(entry) = sources.entry(key) {
                let (station_id, source) = entry.key();
                let songs = songs_in_order(&mut *connection, *station_id, source, gone).await?;
                entry.insert(songs);
            }
        }
        Ok(sources)
    }
}

async fn positions(connection: &mut PgConnection, song_ids: &[Uuid]) -> Result<HashMap<(Uuid, Uuid), i32>, AppError> {
    let rows: Vec<(Uuid, Uuid, i32)> = sqlx::query_as("SELECT playlist_id, song_id, position FROM playlist_songs WHERE song_id = ANY($1)")
        .bind(song_ids)
        .fetch_all(connection)
        .await
        .db_error("failed to load places in playlists")?;
    Ok(rows
        .into_iter()
        .map(|(playlist_id, song_id, position)| ((playlist_id, song_id), position))
        .collect())
}

/// The playable songs of a source in the order AutoDJ follows.
async fn songs_in_order(
    connection: &mut PgConnection,
    station_id: Uuid,
    source: &str,
    without: &[Uuid],
) -> Result<Vec<Candidate>, AppError> {
    let (from, owner, order) = match source {
        "station_library" => (
            "station_songs place JOIN songs s ON s.id = place.song_id AND place.station_id = $1",
            station_id,
            "place.position, s.title, s.id",
        ),
        "global_library" => ("songs s", station_id, "s.artist, s.album, s.title, s.id"),
        playlist => {
            let Some(playlist_id) = playlist.strip_prefix("playlist:").and_then(|id| id.parse().ok()) else {
                return Ok(Vec::new());
            };
            (
                "playlist_songs place JOIN songs s ON s.id = place.song_id AND place.playlist_id = $1",
                playlist_id,
                "place.position, s.id",
            )
        }
    };
    sqlx::query_as(&format!(
        "SELECT s.id, {}, s.duration AS seconds FROM {from}
         WHERE $1::uuid IS NOT NULL AND s.id <> ALL($2) AND s.missing_since IS NULL AND {} ORDER BY {order}",
        key_columns("s"),
        valid_on("s", "$3")
    ))
    .bind(owner)
    .bind(without)
    .bind(air_date(Utc::now()))
    .fetch_all(connection)
    .await
    .db_error("failed to load the songs of a source")
}
