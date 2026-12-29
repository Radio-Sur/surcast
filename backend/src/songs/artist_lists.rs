//! Keeps the list of artists of every song in line with its credit, the tags
//! of its file and the names that are never split.
//!
//! Whatever changes a credit leaves the song as `pending`. [`settle`] turns
//! that into a list, and the background job does the same for what is left.

use std::path::Path;
use std::time::Duration;

use lofty::config::ParseOptions;
use lofty::file::TaggedFileExt;
use lofty::probe::Probe;
use lofty::tag::{ItemKey, Tag};
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::errors::{AppError, DbResult};
use crate::songs::artists::{clean_names, name_key, split_artists, ArtistNames};
use crate::songs::handlers::resolve_audio_path;
use crate::songs::models::ArtistsSource;

/// Songs whose files are read before their lists are saved.
const BATCH: i64 = 200;
/// Rows that are split again at once.
const TEXT_BATCH: i64 = 1000;
/// How soon songs are split that were written without this module.
const INTERVAL: Duration = Duration::from_secs(60);

pub(super) const MAX_NAME_LENGTH: usize = 255;
const MAX_ARTISTS: usize = 100;
const MAX_NAMES: usize = 1000;

/// A song without a list.
#[derive(Debug, sqlx::FromRow)]
struct Pending {
    id: Uuid,
    artist: String,
    file_path: String,
}

/// A list to save, as long as the song is still the one it was made for.
#[derive(Debug, Serialize)]
struct Entry {
    id: Uuid,
    credit: String,
    was: &'static str,
    artists: Vec<String>,
    source: &'static str,
}

/// Splits what is pending, from now on and without anybody waiting for it.
pub fn spawn(db: PgPool, music_dir: String) {
    tokio::spawn(async move {
        let mut history_is_filled = false;
        loop {
            let done = async {
                settle_all(&db, &music_dir).await?;
                if !history_is_filled {
                    fill_history(&db).await?;
                }
                Ok::<_, AppError>(())
            };
            match done.await {
                Ok(()) => history_is_filled = true,
                Err(error) => tracing::warn!(%error, "some songs have no list of artists yet"),
            }
            tokio::time::sleep(INTERVAL).await;
        }
    });
}

async fn settle_all(db: &PgPool, music_dir: &str) -> Result<(), AppError> {
    let mut last = Uuid::nil();
    loop {
        let mut conn = db.acquire().await.db_error("failed to look for unsplit songs")?;
        let songs = pending_after(&mut conn, last).await?;
        drop(conn);
        let Some(song) = songs.last() else {
            return Ok(());
        };
        last = song.id;
        settle_songs(db, Some(music_dir), songs).await?;
    }
}

async fn pending_after(conn: &mut PgConnection, last: Uuid) -> Result<Vec<Pending>, AppError> {
    sqlx::query_as("SELECT id, artist, file_path FROM songs WHERE artists_source = 'pending' AND id > $1 ORDER BY id LIMIT $2")
        .bind(last)
        .bind(BATCH)
        .fetch_all(conn)
        .await
        .db_error("failed to find unsplit songs")
}

/// Splits the song if it is pending. Without `music_dir` only its credit
/// counts, and not the tags of its file.
pub(crate) async fn settle(db: &PgPool, music_dir: Option<&str>, song: Uuid) -> Result<(), AppError> {
    let songs: Vec<Pending> = sqlx::query_as("SELECT id, artist, file_path FROM songs WHERE id = $1 AND artists_source = 'pending'")
        .bind(song)
        .fetch_all(db)
        .await
        .db_error("failed to load an unsplit song")?;
    if songs.is_empty() {
        return Ok(());
    }
    settle_songs(db, music_dir, songs).await
}

async fn settle_songs(db: &PgPool, music_dir: Option<&str>, songs: Vec<Pending>) -> Result<(), AppError> {
    // Before the transaction, because a disk can be slow.
    let songs = with_tags(music_dir, songs).await?;
    let mut tx = db.begin().await.db_error("failed to begin splitting artists")?;
    lock_names(&mut tx).await?;
    let names = ArtistNames::load(&mut *tx).await?;
    save(&mut tx, &split(songs, &names)).await?;
    tx.commit().await.db_error("failed to commit split artists")
}

/// Notes in rows of `songs` that have no list yet which artists their files
/// name one by one; the others stay pending. For copies of songs, before the
/// transaction with [`split_copies`], because a disk can be slow.
pub(crate) async fn read_copies(music_dir: &str, songs: &mut Value) -> Result<(), AppError> {
    fn is_pending(row: &Value) -> bool {
        let source = row["artists_source"].as_str();
        source.is_none_or(|source| source == ArtistsSource::Pending.as_str())
    }
    fn text(row: &Value, key: &str) -> String {
        row[key].as_str().unwrap_or_default().to_owned()
    }
    let Some(rows) = songs.as_array_mut() else {
        return Ok(());
    };
    let rows: Vec<&mut Value> = rows.iter_mut().filter(|row| is_pending(row)).collect();
    let pending = rows.iter().map(|row| Pending {
        id: Uuid::nil(),
        artist: text(row, "artist"),
        file_path: text(row, "file_path"),
    });
    let tagged = with_tags(Some(music_dir), pending.collect()).await?;
    for (row, (_, artists)) in rows.into_iter().zip(tagged) {
        let source = match artists {
            Some(_) => ArtistsSource::Tags,
            None => ArtistsSource::Pending,
        };
        row["artists"] = json!(artists.unwrap_or_default());
        row["artists_source"] = json!(source.as_str());
    }
    Ok(())
}

/// Splits everything in the schema of the connection by its credit: for copies
/// of songs, after [`read_copies`].
pub(crate) async fn split_copies(conn: &mut PgConnection) -> Result<(), AppError> {
    lock_names(conn).await?;
    let names = ArtistNames::load(&mut *conn).await?;
    let mut last = Uuid::nil();
    loop {
        let songs = pending_after(conn, last).await?;
        let Some(song) = songs.last() else {
            break;
        };
        last = song.id;
        let songs = with_tags(None, songs).await?;
        save(conn, &split(songs, &names)).await?;
    }
    split_again(conn, &names).await?;
    Ok(())
}

/// Whoever splits by the names waits for whoever changes them, and the other
/// way round, so that no list is made from names of before.
async fn lock_names(conn: &mut PgConnection) -> Result<(), AppError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('artist_names', 0))")
        .execute(conn)
        .await
        .db_error("failed to lock artist names")?;
    Ok(())
}

async fn with_tags(music_dir: Option<&str>, songs: Vec<Pending>) -> Result<Vec<(Pending, Option<Vec<String>>)>, AppError> {
    let Some(music_dir) = music_dir.map(str::to_owned) else {
        return Ok(songs.into_iter().map(|song| (song, None)).collect());
    };
    tokio::task::spawn_blocking(move || {
        songs
            .into_iter()
            .map(|song| {
                let path = resolve_audio_path(&music_dir, &song.file_path);
                let artists = read_artists(Path::new(&path), &song.artist);
                (song, artists)
            })
            .collect()
    })
    .await
    .map_err(|error| AppError::internal(format!("Reading artists failed: {error}")))
}

fn split(songs: Vec<(Pending, Option<Vec<String>>)>, names: &ArtistNames) -> Vec<Entry> {
    songs
        .into_iter()
        .map(|(song, tagged)| {
            let (artists, source) = match tagged {
                Some(artists) => (artists, ArtistsSource::Tags),
                None => (split_artists(&song.artist, names), ArtistsSource::Text),
            };
            Entry {
                id: song.id,
                credit: song.artist,
                was: ArtistsSource::Pending.as_str(),
                artists,
                source: source.as_str(),
            }
        })
        .collect()
}

/// The artists of a file that names several of them one by one. `None` when it
/// does not, or when the library does not have its credit.
pub(super) fn read_artists(path: &Path, credit: &str) -> Option<Vec<String>> {
    let options = ParseOptions::new().read_properties(false).read_cover_art(false);
    let file = Probe::open(path).ok()?.options(options).guess_file_type().ok()?.read().ok()?;
    let tag = file.primary_tag().or_else(|| file.first_tag())?;
    several_artists(tag, credit)
}

fn several_artists(tag: &Tag, credit: &str) -> Option<Vec<String>> {
    // Written lists are joined in different ways, and of repeated fields only
    // the first one may have become the credit.
    let plain = |text: &str| text.trim().replace(" / ", "/");
    let written = clean_names(tag.get_strings(ItemKey::TrackArtist));
    let credit = plain(credit);
    let joined = [written.first().cloned().unwrap_or_default(), written.join("/"), written.join(", ")];
    if written.is_empty() || joined.iter().all(|joined| plain(joined) != credit) {
        return None;
    }
    let is_list = |list: &Vec<String>| (2..=MAX_ARTISTS).contains(&list.len()) && list.iter().all(|name| fits(name));
    [clean_names(tag.get_strings(ItemKey::TrackArtists)), written]
        .into_iter()
        .find(is_list)
}

fn fits(name: &str) -> bool {
    name.chars().count() <= MAX_NAME_LENGTH
}

/// Saves lists, also for past plays under the same credit. Returns the songs
/// that got theirs.
async fn save(conn: &mut PgConnection, entries: &[Entry]) -> Result<Vec<Uuid>, AppError> {
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = entries.iter().map(|entry| entry.id).collect();
    // In the order in which everybody locks songs.
    sqlx::query("SELECT id FROM songs WHERE id = ANY($1) ORDER BY id FOR NO KEY UPDATE")
        .bind(&ids)
        .execute(&mut *conn)
        .await
        .db_error("failed to lock songs to split")?;
    let entries = serde_json::to_value(entries).map_err(|error| AppError::internal(format!("Lists of artists: {error}")))?;
    let saved: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE songs s SET artists = e.artists, artists_source = e.source
         FROM jsonb_to_recordset($1) AS e(id uuid, credit text, was text, artists text[], source text)
         WHERE s.id = e.id AND s.artist = e.credit AND s.artists_source = e.was
         RETURNING s.id",
    )
    .bind(entries)
    .fetch_all(&mut *conn)
    .await
    .db_error("failed to save split artists")?;
    follow_in_history(conn, &saved).await?;
    Ok(saved)
}

/// What was played keeps its credit, but not a list that was wrong.
async fn follow_in_history(conn: &mut PgConnection, songs: &[Uuid]) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE play_history h SET artists = s.artists FROM songs s
         WHERE h.song_id = ANY($1) AND s.id = h.song_id AND h.artist = s.artist AND h.artists <> s.artists",
    )
    .bind(songs)
    .execute(conn)
    .await
    .db_error("failed to save split artists in the history")?;
    Ok(())
}

/// Plays whose song is gone or has another credit now.
async fn fill_history(db: &PgPool) -> Result<(), AppError> {
    let mut last = 0i64;
    loop {
        let mut tx = db.begin().await.db_error("failed to begin splitting the history")?;
        lock_names(&mut tx).await?;
        let names = ArtistNames::load(&mut *tx).await?;
        let plays: Vec<(i64, String)> = sqlx::query_as(
            "SELECT id, artist FROM play_history
             WHERE id > $1 AND kind = 'song' AND artists = '{}' AND btrim(artist) <> '' ORDER BY id LIMIT $2",
        )
        .bind(last)
        .bind(TEXT_BATCH)
        .fetch_all(&mut *tx)
        .await
        .db_error("failed to find unsplit plays")?;
        let Some((id, _)) = plays.last() else {
            return Ok(());
        };
        last = *id;
        let entries: Vec<serde_json::Value> = plays
            .iter()
            .map(|(id, credit)| serde_json::json!({ "id": id, "artists": split_artists(credit, &names) }))
            .collect();
        sqlx::query(
            "UPDATE play_history h SET artists = e.artists
             FROM jsonb_to_recordset($1) AS e(id bigint, artists text[])
             WHERE h.id = e.id AND h.artists = '{}'",
        )
        .bind(serde_json::Value::Array(entries))
        .execute(&mut *tx)
        .await
        .db_error("failed to split the history")?;
        tx.commit().await.db_error("failed to commit the split history")?;
    }
}

/// Splits the credits again that were split before, and returns the songs with
/// another list.
pub(crate) async fn split_again(conn: &mut PgConnection, names: &ArtistNames) -> Result<Vec<Uuid>, AppError> {
    let mut changed = Vec::new();
    let mut last = Uuid::nil();
    loop {
        let songs: Vec<(Uuid, String, Vec<String>)> =
            sqlx::query_as("SELECT id, artist, artists FROM songs WHERE artists_source = 'text' AND id > $1 ORDER BY id LIMIT $2")
                .bind(last)
                .bind(TEXT_BATCH)
                .fetch_all(&mut *conn)
                .await
                .db_error("failed to load split songs")?;
        let Some((id, ..)) = songs.last() else {
            return Ok(changed);
        };
        last = *id;
        let entries: Vec<Entry> = songs
            .into_iter()
            .filter_map(|(id, credit, before)| {
                let artists = split_artists(&credit, names);
                (artists != before).then(|| Entry {
                    id,
                    credit,
                    was: ArtistsSource::Text.as_str(),
                    artists,
                    source: ArtistsSource::Text.as_str(),
                })
            })
            .collect();
        changed.extend(save(conn, &entries).await?);
    }
}

/// A list as a user sends it. Empty when the server shall make it.
pub(super) fn check_list(artists: &[String]) -> Result<Vec<String>, AppError> {
    let artists = clean_names(artists);
    if artists.len() > MAX_ARTISTS || !artists.iter().all(|name| fits(name)) {
        return Err(AppError::bad_request(format!(
            "A song can have {MAX_ARTISTS} artists with {MAX_NAME_LENGTH} characters each"
        )));
    }
    Ok(artists)
}

pub(super) async fn set_by_hand(db: &PgPool, song: Uuid, artists: &[String]) -> Result<(), AppError> {
    let mut tx = db.begin().await.db_error("failed to begin saving artists")?;
    sqlx::query("UPDATE songs SET artists = $2, artists_source = 'manual' WHERE id = $1")
        .bind(song)
        .bind(artists)
        .execute(&mut *tx)
        .await
        .db_error("failed to save artists")?;
    follow_in_history(&mut tx, &[song]).await?;
    tx.commit().await.db_error("failed to commit artists")
}

/// Gives the list up for what the credit says. The song is never pending in
/// between: the background job would find the same list in the file again.
pub(super) async fn split_credit(db: &PgPool, song: Uuid) -> Result<(), AppError> {
    let mut tx = db.begin().await.db_error("failed to begin splitting a credit")?;
    lock_names(&mut tx).await?;
    let names = ArtistNames::load(&mut *tx).await?;
    let credit: Option<String> = sqlx::query_scalar("SELECT artist FROM songs WHERE id = $1 FOR NO KEY UPDATE")
        .bind(song)
        .fetch_optional(&mut *tx)
        .await
        .db_error("failed to load a credit")?;
    let Some(credit) = credit else {
        return Ok(());
    };
    sqlx::query("UPDATE songs SET artists = $2, artists_source = 'text' WHERE id = $1")
        .bind(song)
        .bind(split_artists(&credit, &names))
        .execute(&mut *tx)
        .await
        .db_error("failed to save a split credit")?;
    follow_in_history(&mut tx, &[song]).await?;
    tx.commit().await.db_error("failed to commit a split credit")
}

pub(super) async fn load_names(db: &PgPool) -> Result<Vec<String>, AppError> {
    let mut names: Vec<String> = sqlx::query_scalar("SELECT name FROM artist_names")
        .fetch_all(db)
        .await
        .db_error("failed to list artist names")?;
    names.sort_by_cached_key(|name| name_key(name));
    Ok(names)
}

/// Replaces the names that are never split, and corrects all lists that were
/// made with others. Returns the names as saved and the number of such songs.
pub(super) async fn save_names(db: &PgPool, names: &[String]) -> Result<(Vec<String>, usize), AppError> {
    let mut names = clean_names(names);
    if names.len() > MAX_NAMES || !names.iter().all(|name| fits(name)) {
        return Err(
            AppError::bad_request(format!("There can be {MAX_NAMES} names with {MAX_NAME_LENGTH} characters each"))
                .with_code("ARTIST_NAMES_INVALID"),
        );
    }
    names.sort_by_cached_key(|name| name_key(name));
    let mut tx = db.begin().await.db_error("failed to begin saving artist names")?;
    lock_names(&mut tx).await?;
    sqlx::query("DELETE FROM artist_names")
        .execute(&mut *tx)
        .await
        .db_error("failed to replace artist names")?;
    sqlx::query("INSERT INTO artist_names (name) SELECT unnest($1::text[])")
        .bind(&names)
        .execute(&mut *tx)
        .await
        .db_error("failed to save artist names")?;
    let known = ArtistNames::new(&names);
    let changed = split_again(&mut tx, &known).await?.len();
    crate::demo::split_artists_again(&mut tx, &known).await?;
    tx.commit().await.db_error("failed to commit artist names")?;
    Ok((names, changed))
}

#[cfg(test)]
mod tests;
