use sqlx::PgPool;
use uuid::Uuid;

use crate::errors::{AppError, DbResult};
use crate::scheduling::validity::Validity;
use crate::songs::artists::{artists_sql, by_artist_sql};
use crate::songs::models::*;
use crate::stations::queue_repo;
use crate::stations::repository::lock_all_queues;
use crate::util::{contains_pattern, escape_like};

pub async fn find_all_songs(db: &PgPool) -> Result<Vec<Song>, AppError> {
    sqlx::query_as::<_, Song>("SELECT * FROM songs ORDER BY created_at DESC")
        .fetch_all(db)
        .await
        .db_error("failed to list songs")
}

/// Part of any text in `$1`, an artist in `$2` and an album in `$3`.
fn search_condition(artist: Option<&str>) -> String {
    // On its own instead of `$2 IS NULL OR`, so that every plan has an index.
    let by_artist = match artist {
        Some(_) => by_artist_sql("songs", "$2"),
        None => "$2::text IS NULL".into(),
    };
    format!(
        "($1::text IS NULL OR title ILIKE $1 OR artist ILIKE $1 OR album ILIKE $1 OR array_to_string(artists, ' / ') ILIKE $1)
         AND {by_artist} AND ($3::text IS NULL OR album ILIKE $3)"
    )
}

pub async fn find_songs_search(
    db: &PgPool,
    q: Option<&str>,
    artist: Option<&str>,
    album: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<Vec<Song>, AppError> {
    sqlx::query_as::<_, Song>(&format!(
        "SELECT * FROM songs WHERE {} ORDER BY artist, album, title LIMIT $4 OFFSET $5",
        search_condition(artist)
    ))
    .bind(contains_pattern(q))
    .bind(artist)
    .bind(album.map(escape_like))
    .bind(limit)
    .bind(offset)
    .fetch_all(db)
    .await
    .db_error("failed to search songs")
}

pub async fn count_songs_search(db: &PgPool, q: Option<&str>, artist: Option<&str>, album: Option<&str>) -> Result<i64, AppError> {
    let count: (i64,) = sqlx::query_as(&format!("SELECT COUNT(*) FROM songs WHERE {}", search_condition(artist)))
        .bind(contains_pattern(q))
        .bind(artist)
        .bind(album.map(escape_like))
        .fetch_one(db)
        .await
        .db_error("failed to count songs")?;
    Ok(count.0)
}

/// Every song `s` once for each of its artists, whose name is `entry.name`.
/// Songs without any have an empty one.
fn artist_entries() -> String {
    format!(
        "songs s CROSS JOIN LATERAL unnest(COALESCE(NULLIF({}, '{{}}'), ARRAY[''])) AS entry(name)",
        artists_sql("s")
    )
}

/// One entry for each artist, in the most common spelling, with every song
/// they take part in.
pub async fn find_artists(db: &PgPool, q: Option<&str>, limit: i64, offset: i64) -> Result<Vec<ArtistEntry>, AppError> {
    sqlx::query_as::<_, (String, i64, i64)>(&format!(
        "SELECT mode() WITHIN GROUP (ORDER BY entry.name), COUNT(DISTINCT s.album), COUNT(*)
         FROM {entries}
         WHERE ($1::text IS NULL OR entry.name ILIKE $1)
         GROUP BY lower(entry.name)
         ORDER BY lower(entry.name)
         LIMIT $2 OFFSET $3",
        entries = artist_entries(),
    ))
    .bind(contains_pattern(q))
    .bind(limit)
    .bind(offset)
    .fetch_all(db)
    .await
    .map(|rows| {
        rows.into_iter()
            .map(|(name, album_count, song_count)| ArtistEntry {
                name,
                album_count,
                song_count,
            })
            .collect()
    })
    .db_error("failed to list artists")
}

pub async fn count_artists(db: &PgPool, q: Option<&str>) -> Result<i64, AppError> {
    let count: (i64,) = sqlx::query_as(&format!(
        "SELECT COUNT(DISTINCT lower(entry.name)) FROM {} WHERE ($1::text IS NULL OR entry.name ILIKE $1)",
        artist_entries()
    ))
    .bind(contains_pattern(q))
    .fetch_one(db)
    .await
    .db_error("failed to count artists")?;
    Ok(count.0)
}

pub async fn find_song_ids_by_artist_album(
    db: &PgPool,
    playlist_id: Uuid,
    artist: Option<&str>,
    album: Option<&str>,
) -> Result<Vec<Uuid>, AppError> {
    let rows: Vec<(Uuid,)> = sqlx::query_as(&format!(
        r#"SELECT s.id FROM songs s
           WHERE s.id NOT IN (
               SELECT song_id FROM playlist_songs WHERE playlist_id = $1
           )
           AND ($2::text IS NULL OR {})
           AND ($3::text IS NULL OR s.album ILIKE $3)
           ORDER BY s.artist, s.album, s.title"#,
        by_artist_sql("s", "$2")
    ))
    .bind(playlist_id)
    .bind(artist)
    .bind(album.map(escape_like))
    .fetch_all(db)
    .await
    .db_error("failed to find song IDs by artist/album")?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

pub async fn find_song_by_id(db: &PgPool, id: Uuid) -> Result<Option<Song>, AppError> {
    sqlx::query_as::<_, Song>("SELECT * FROM songs WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
        .db_error("failed to find song")
}

/// Whether `$2` is the credit a song has already. Spaces around it do not make
/// it another one.
const SAME_CREDIT: &str = r"btrim(artist, E' \t\r\n\u00a0\u3000') = btrim($2::text, E' \t\r\n\u00a0\u3000')";

/// With another credit the list of artists becomes pending, see
/// [`crate::songs::artist_lists`].
pub async fn update_song_fields(
    db: &PgPool,
    id: Uuid,
    title: &str,
    artist: &str,
    album: &str,
    duration: i32,
    validity: Validity,
) -> Result<(), AppError> {
    sqlx::query(&format!(
        "UPDATE songs SET title = $1, artist = $2, album = $3, duration = $4, valid_from = $6, valid_until = $7, updated_at = NOW(),
             artists = CASE WHEN {SAME_CREDIT} THEN artists ELSE '{{}}' END,
             artists_source = CASE WHEN {SAME_CREDIT} THEN artists_source ELSE 'pending' END
         WHERE id = $5",
    ))
    .bind(title)
    .bind(artist)
    .bind(album)
    .bind(duration)
    .bind(id)
    .bind(validity.valid_from)
    .bind(validity.valid_until)
    .execute(db)
    .await
    .db_error("failed to update song")?;
    Ok(())
}

pub async fn delete_song(db: &PgPool, id: Uuid) -> Result<(), AppError> {
    sqlx::query("DELETE FROM songs WHERE id = $1")
        .bind(id)
        .execute(db)
        .await
        .db_error("failed to delete song record")?;
    Ok(())
}

/// Single-song form of [`delete_songs_globally`].
pub async fn delete_song_globally(db: &PgPool, song_id: Uuid) -> Result<Vec<Uuid>, AppError> {
    delete_songs_globally(db, &[song_id]).await
}

/// Takes everything that a transaction removing songs needs, in this order:
/// - the queue lock of every station, see [`lock_all_queues`]. It is taken
///   BEFORE the song rows: an enqueue holds its station's lock while its
///   foreign-key check waits for the song, so the opposite order would
///   deadlock;
/// - the parent `songs` rows (`FOR UPDATE`): a concurrent enqueue's
///   foreign-key check blocks on them, so no queue row can appear before the
///   final delete and vanish through `ON DELETE CASCADE` unnoticed. An import
///   can have them for minutes, and then this gives up with a conflict.
pub(super) async fn lock_for_removal(conn: &mut sqlx::PgConnection, ids: &[Uuid]) -> Result<(), AppError> {
    lock_all_queues(&mut *conn).await?;
    sqlx::query("SELECT id FROM songs WHERE id = ANY($1) ORDER BY id FOR UPDATE")
        .bind(ids)
        .execute(conn)
        .await
        .db_error("failed to lock song rows")?;
    Ok(())
}

/// Atomically deletes songs everywhere: queue rows, station-library rows and
/// the `songs` rows themselves, and returns the DISTINCT station IDs that had
/// one of them queued.
///
/// The affected stations are read inside the deleting transaction, after
/// [`lock_for_removal`].
pub async fn delete_songs_globally(db: &PgPool, ids: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
    let mut tx = db.begin().await.db_error("failed to begin batch song delete transaction")?;
    let stations = delete_songs_in(&mut tx, ids).await?;
    tx.commit().await.db_error("failed to commit batch song delete")?;
    Ok(stations)
}

/// [`delete_songs_globally`] together with what the scanner knows about the
/// file or folder at `path`: a row that stays there without its song would
/// keep the file from being imported ever again.
pub(super) async fn delete_songs_with_path(db: &PgPool, ids: &[Uuid], path: &str) -> Result<Vec<Uuid>, AppError> {
    let mut tx = db.begin().await.db_error("failed to begin deleting a path")?;
    let stations = delete_songs_in(&mut tx, ids).await?;
    sqlx::query("DELETE FROM library_files WHERE path = $1 OR left(path, char_length($1) + 1) = $1 || '/'")
        .bind(path)
        .execute(&mut *tx)
        .await
        .db_error("failed to delete library files under path")?;
    tx.commit().await.db_error("failed to commit deleting a path")?;
    Ok(stations)
}

async fn delete_songs_in(conn: &mut sqlx::PgConnection, ids: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
    lock_for_removal(&mut *conn, ids).await?;
    let queued: Vec<(Uuid, Vec<Uuid>)> =
        sqlx::query_as("SELECT station_id, array_agg(id) FROM station_queue WHERE song_id = ANY($1) GROUP BY station_id")
            .bind(ids)
            .fetch_all(&mut *conn)
            .await
            .db_error("failed to find queued songs")?;
    for (station_id, item_ids) in &queued {
        queue_repo::remove_queue_items(&mut *conn, *station_id, item_ids).await?;
    }
    sqlx::query("DELETE FROM station_songs WHERE song_id = ANY($1)")
        .bind(ids)
        .execute(&mut *conn)
        .await
        .db_error("failed to batch unassign songs from stations")?;
    sqlx::query("DELETE FROM songs WHERE id = ANY($1)")
        .bind(ids)
        .execute(conn)
        .await
        .db_error("failed to batch delete songs")?;
    Ok(queued.into_iter().map(|(station_id, _)| station_id).collect())
}

pub async fn find_station_ids_for_song(db: &PgPool, song_id: Uuid) -> Result<Vec<(Uuid,)>, AppError> {
    sqlx::query_as("SELECT station_id FROM station_songs WHERE song_id = $1 ORDER BY position")
        .bind(song_id)
        .fetch_all(db)
        .await
        .db_error("failed to query station IDs for songs")
}

pub async fn find_station_ids_for_songs(db: &PgPool, song_ids: &[Uuid]) -> Result<std::collections::HashMap<Uuid, Vec<Uuid>>, AppError> {
    let rows: Vec<(Uuid, Vec<Uuid>)> = sqlx::query_as(
        "SELECT song_id, array_agg(station_id ORDER BY station_id) FROM station_songs WHERE song_id=ANY($1) GROUP BY song_id",
    )
    .bind(song_ids)
    .fetch_all(db)
    .await
    .db_error("failed to load song stations")?;
    Ok(rows.into_iter().collect())
}

pub struct InsertSongParams {
    pub id: Uuid,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub has_cover: bool,
    pub file_path: String,
    pub file_size: i64,
    pub mime_type: String,
    pub duration: i32,
    pub uploaded_by: Option<Uuid>,
    pub origin: String,
    pub audio_hash: Option<String>,
    pub cue_in: f64,
    pub cue_out: f64,
    pub cross_start_next: f64,
    pub loudness: Option<f32>,
    pub loudness_range: Option<f32>,
    pub true_peak: Option<f32>,
    pub true_peak_db: Option<f32>,
    pub amplify: Option<f32>,
    pub sustained_ending: bool,
    pub longtail: bool,
    pub analyzed_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl Default for InsertSongParams {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4(),
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            has_cover: false,
            file_path: String::new(),
            file_size: 0,
            mime_type: String::new(),
            duration: 0,
            uploaded_by: None,
            origin: "api".to_string(),
            audio_hash: None,
            cue_in: 0.0,
            cue_out: 0.0,
            cross_start_next: 0.0,
            loudness: None,
            loudness_range: None,
            true_peak: None,
            true_peak_db: None,
            amplify: None,
            sustained_ending: false,
            longtail: false,
            analyzed_at: None,
        }
    }
}

pub async fn insert_song_record(db: &PgPool, params: &InsertSongParams) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO songs (id, title, artist, album, has_cover, file_path, file_size, mime_type, duration, uploaded_by, origin, audio_hash, cue_in, cue_out, cross_start_next, loudness, loudness_range, true_peak, true_peak_db, amplify, sustained_ending, longtail, analyzed_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23)",
    )
    .bind(params.id)
    .bind(&params.title)
    .bind(&params.artist)
    .bind(&params.album)
    .bind(params.has_cover)
    .bind(&params.file_path)
    .bind(params.file_size)
    .bind(&params.mime_type)
    .bind(params.duration)
    .bind(params.uploaded_by)
    .bind(&params.origin)
    .bind(&params.audio_hash)
    .bind(params.cue_in)
    .bind(params.cue_out)
    .bind(params.cross_start_next)
    .bind(params.loudness)
    .bind(params.loudness_range)
    .bind(params.true_peak)
    .bind(params.true_peak_db)
    .bind(params.amplify)
    .bind(params.sustained_ending)
    .bind(params.longtail)
    .bind(params.analyzed_at)
    .execute(db)
    .await
    .db_error("failed to insert song record")?;
    Ok(())
}

pub async fn update_song_analysis(db: &PgPool, song_id: Uuid, analysis: &crate::songs::analysis::SongAnalysis) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE songs SET duration = COALESCE($1, duration), cue_in = $2, cue_out = $3, cross_start_next = $4, loudness = $5, loudness_range = $6, true_peak = $7, true_peak_db = $8, amplify = $9, sustained_ending = $10, longtail = $11, analyzed_at = NOW() WHERE id = $12",
    )
    .bind(analysis.duration)
    .bind(analysis.cue_in)
    .bind(analysis.cue_out)
    .bind(analysis.cross_start_next)
    .bind(analysis.loudness)
    .bind(analysis.loudness_range)
    .bind(analysis.true_peak)
    .bind(analysis.true_peak_db)
    .bind(analysis.amplify)
    .bind(analysis.sustained_ending)
    .bind(analysis.longtail)
    .bind(song_id)
    .execute(db)
    .await
    .db_error("failed to update song analysis")?;
    Ok(())
}

/// Stores what [`crate::songs::analysis`] found in the version of the file it
/// read; when the song changed meanwhile it is examined again.
pub async fn save_content_hash(
    db: &PgPool,
    song_id: Uuid,
    version: chrono::DateTime<chrono::Utc>,
    content_hash: &str,
) -> Result<(), AppError> {
    sqlx::query("UPDATE songs SET content_hash = $3 WHERE id = $1 AND updated_at = $2")
        .bind(song_id)
        .bind(version)
        .bind(content_hash)
        .execute(db)
        .await
        .db_error("failed to save the content hash of a song")?;
    Ok(())
}

pub async fn assign_song_to_station(db: &PgPool, station_id: Uuid, song_id: Uuid) -> Result<(), AppError> {
    sqlx::query("INSERT INTO station_songs (station_id, song_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(station_id)
        .bind(song_id)
        .execute(db)
        .await
        .db_error("failed to assign song to station")?;
    Ok(())
}

pub async fn count_songs_by_selectors(
    db: &PgPool,
    artist_names: &[String],
    album_artists: &[String],
    album_names: &[String],
    exclude_ids: &[Uuid],
) -> Result<i64, AppError> {
    let result: (i64,) = sqlx::query_as(&format!(
        r#"SELECT COUNT(*) FROM (
            SELECT s.id FROM unnest($1::text[]) AS a(artist) JOIN songs s ON {by_artist}
            UNION
            SELECT s.id FROM unnest($2::text[], $3::text[]) AS a(artist, album) JOIN songs s ON s.album = a.album AND {by_artist}
        ) sub
        WHERE id <> ALL($4::uuid[])"#,
        by_artist = by_artist_sql("s", "a.artist"),
    ))
    .bind(artist_names)
    .bind(album_artists)
    .bind(album_names)
    .bind(exclude_ids)
    .fetch_one(db)
    .await
    .db_error("failed to count songs by selectors")?;
    Ok(result.0)
}

// ---------------------------------------------------------------------------
// Library management: content hashes, renames, missing files, scanner state.
// ---------------------------------------------------------------------------

/// Finds a song by its audio content hash (duplicate detection, rename
/// matching). Only songs with a computed hash participate.
/// IDs (subset of `ids`) whose files are gone from disk. Such songs must
/// not enter a play queue until the file is back (the scanner clears the
/// flag automatically).
pub async fn find_missing_song_ids(db: &PgPool, ids: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
    let missing: Vec<(Uuid,)> = sqlx::query_as("SELECT id FROM songs WHERE id = ANY($1) AND missing_since IS NOT NULL")
        .bind(ids)
        .fetch_all(db)
        .await
        .db_error("failed to find missing songs")?;
    Ok(missing.into_iter().map(|(id,)| id).collect())
}

pub async fn find_song_by_audio_hash(db: &PgPool, hash: &str) -> Result<Option<Song>, AppError> {
    sqlx::query_as::<_, Song>("SELECT * FROM songs WHERE audio_hash = $1 ORDER BY created_at ASC LIMIT 1")
        .bind(hash)
        .fetch_optional(db)
        .await
        .db_error("failed to find song by audio hash")
}

/// Points a song row at a new relative path (rename/move done outside the
/// panel). The row — and everything referencing it — stays intact.
pub async fn update_song_path(db: &PgPool, id: Uuid, file_path: &str, file_size: i64) -> Result<(), AppError> {
    sqlx::query("UPDATE songs SET file_path = $1, file_size = $2, missing_since = NULL, updated_at = NOW() WHERE id = $3")
        .bind(file_path)
        .bind(file_size)
        .bind(id)
        .execute(db)
        .await
        .db_error("failed to update song path")?;
    Ok(())
}

/// Re-imports a file that changed in place: fresh metadata, new hash and a
/// cleared analysis (recomputed when the song reaches a queue). Also clears
/// the missing flag — the file is back. The list of artists becomes pending,
/// unless it was made by hand for the same credit.
#[allow(clippy::too_many_arguments)]
pub async fn refresh_song_file(
    db: &PgPool,
    id: Uuid,
    title: &str,
    artist: &str,
    album: &str,
    duration: i32,
    file_size: i64,
    mime_type: &str,
    audio_hash: Option<String>,
    has_cover: bool,
) -> Result<(), AppError> {
    sqlx::query(&format!(
        "UPDATE songs SET title = $1, artist = $2, album = $3, duration = $4, file_size = $5, mime_type = $6,
         audio_hash = $7, has_cover = $8,
         cue_in = 0, cue_out = 0, cross_start_next = 0,
         loudness = NULL, loudness_range = NULL, true_peak = NULL, true_peak_db = NULL, amplify = NULL,
         sustained_ending = false, longtail = false, analyzed_at = NULL,
         artists = CASE WHEN artists_source = 'manual' AND {SAME_CREDIT} THEN artists ELSE '{{}}' END,
         artists_source = CASE WHEN artists_source = 'manual' AND {SAME_CREDIT} THEN 'manual' ELSE 'pending' END,
         missing_since = NULL, updated_at = NOW() WHERE id = $9",
    ))
    .bind(title)
    .bind(artist)
    .bind(album)
    .bind(duration)
    .bind(file_size)
    .bind(mime_type)
    .bind(audio_hash)
    .bind(has_cover)
    .bind(id)
    .execute(db)
    .await
    .db_error("failed to refresh song file")?;
    // Songs that were added twice on purpose share their file.
    sqlx::query("UPDATE songs SET content_hash = NULL WHERE file_path = (SELECT file_path FROM songs WHERE id = $1)")
        .bind(id)
        .execute(db)
        .await
        .db_error("failed to forget the content hash of a changed file")?;
    Ok(())
}

pub async fn mark_song_missing(db: &PgPool, id: Uuid) -> Result<(), AppError> {
    sqlx::query("UPDATE songs SET missing_since = COALESCE(missing_since, NOW()), updated_at = NOW() WHERE id = $1")
        .bind(id)
        .execute(db)
        .await
        .db_error("failed to mark song missing")?;
    Ok(())
}

pub async fn clear_song_missing(db: &PgPool, id: Uuid) -> Result<(), AppError> {
    sqlx::query("UPDATE songs SET missing_since = NULL, updated_at = NOW() WHERE id = $1")
        .bind(id)
        .execute(db)
        .await
        .db_error("failed to clear song missing flag")?;
    Ok(())
}

/// The paths of all songs whose file has this name, in whatever folder.
pub(super) async fn find_paths_with_file_name(db: &PgPool, file_name: &str) -> Result<Vec<String>, AppError> {
    sqlx::query_scalar("SELECT DISTINCT file_path FROM songs WHERE file_path = $1 OR right(file_path, length($1) + 1) = '/' || $1")
        .bind(file_name)
        .fetch_all(db)
        .await
        .db_error("failed to find songs by file name")
}

#[derive(Debug, sqlx::FromRow)]
pub struct LibraryFile {
    pub path: String,
    pub song_id: Option<Uuid>,
    pub file_hash: Option<String>,
    pub file_size: i64,
    pub mtime: i64,
}

pub async fn list_library_files(db: &PgPool) -> Result<Vec<LibraryFile>, AppError> {
    sqlx::query_as::<_, LibraryFile>("SELECT path, song_id, file_hash, file_size, mtime FROM library_files")
        .fetch_all(db)
        .await
        .db_error("failed to list library files")
}

pub async fn upsert_library_file(
    db: &PgPool,
    path: &str,
    song_id: Option<Uuid>,
    file_hash: Option<String>,
    file_size: i64,
    mtime: i64,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO library_files (path, song_id, file_hash, file_size, mtime, scanned_at)
         VALUES ($1, $2, $3, $4, $5, NOW())
         ON CONFLICT (path) DO UPDATE SET song_id = $2, file_hash = $3, file_size = $4, mtime = $5, scanned_at = NOW()",
    )
    .bind(path)
    .bind(song_id)
    .bind(file_hash)
    .bind(file_size)
    .bind(mtime)
    .execute(db)
    .await
    .db_error("failed to upsert library file")?;
    Ok(())
}

/// What the scanner knows the content of the file as.
pub async fn find_library_file_hash(db: &PgPool, path: &str) -> Result<Option<String>, AppError> {
    let hash: Option<Option<String>> = sqlx::query_scalar("SELECT file_hash FROM library_files WHERE path = $1")
        .bind(path)
        .fetch_optional(db)
        .await
        .db_error("failed to find the hash of a library file")?;
    Ok(hash.flatten())
}

/// Tells the scanner which content a song's file is about to get, so that it
/// finds nothing new should the server be killed before the rest is saved.
/// False when the file was moved or the song deleted meanwhile.
pub async fn announce_rewritten_file(db: &PgPool, path: &str, song_id: Uuid, hash: &str) -> Result<bool, AppError> {
    let result = sqlx::query(
        "INSERT INTO library_files (path, song_id, file_hash)
         SELECT file_path, id, $3::text FROM songs WHERE id = $2 AND file_path = $1 FOR SHARE
         ON CONFLICT (path) DO UPDATE SET file_hash = EXCLUDED.file_hash",
    )
    .bind(path)
    .bind(song_id)
    .bind(hash)
    .execute(db)
    .await
    .db_error("failed to announce written tags")?;
    Ok(result.rows_affected() > 0)
}

/// A file after its tags were written.
pub struct RewrittenFile {
    pub hash: String,
    pub size: i64,
    pub mtime: i64,
    pub has_cover: bool,
}

/// Follows a file whose tags were written: all songs that use it and the row
/// of the scanner. What was measured in the audio stays. Returns the songs,
/// which can be none when the file was moved or deleted meanwhile.
pub async fn update_rewritten_file(conn: &mut sqlx::PgConnection, path: &str, file: &RewrittenFile) -> Result<Vec<Uuid>, AppError> {
    let songs: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE songs SET audio_hash = $2, file_size = $3, has_cover = $4, missing_since = NULL, updated_at = NOW()
         WHERE file_path = $1 RETURNING id",
    )
    .bind(path)
    .bind(&file.hash)
    .bind(file.size)
    .bind(file.has_cover)
    .fetch_all(&mut *conn)
    .await
    .db_error("failed to update songs after writing tags")?;
    let Some(song) = songs.first() else {
        return Ok(songs);
    };
    sqlx::query(
        "INSERT INTO library_files (path, song_id, file_hash, file_size, mtime, scanned_at)
         VALUES ($1, $2, $3, $4, $5, NOW())
         ON CONFLICT (path) DO UPDATE SET song_id = COALESCE(library_files.song_id, EXCLUDED.song_id),
             file_hash = EXCLUDED.file_hash, file_size = EXCLUDED.file_size, mtime = EXCLUDED.mtime, scanned_at = NOW()",
    )
    .bind(path)
    .bind(song)
    .bind(&file.hash)
    .bind(file.size)
    .bind(file.mtime)
    .execute(conn)
    .await
    .db_error("failed to update a library file after writing tags")?;
    Ok(songs)
}

pub async fn delete_library_file(db: &PgPool, path: &str) -> Result<(), AppError> {
    sqlx::query("DELETE FROM library_files WHERE path = $1")
        .bind(path)
        .execute(db)
        .await
        .db_error("failed to delete library file")?;
    Ok(())
}

/// Songs whose file path is exactly one of `paths` (file browser overlay).
pub async fn find_songs_by_paths(db: &PgPool, paths: &[String]) -> Result<Vec<Song>, AppError> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, Song>("SELECT * FROM songs WHERE file_path = ANY($1)")
        .bind(paths)
        .fetch_all(db)
        .await
        .db_error("failed to find songs by paths")
}

/// Songs whose file lives at `prefix` or inside it (a folder subtree).
pub async fn find_songs_under_path(db: &PgPool, prefix: &str) -> Result<Vec<Song>, AppError> {
    sqlx::query_as::<_, Song>(
        "SELECT * FROM songs
         WHERE file_path = $1 OR left(file_path, char_length($1) + 1) = $1 || '/'
         ORDER BY file_path",
    )
    .bind(prefix)
    .fetch_all(db)
    .await
    .db_error("failed to find songs under path")
}

/// Covered, present songs grouped by their immediate child folder of `prefix`.
/// Used to decide whether the cached folder cover art is still current.
#[derive(Debug, sqlx::FromRow)]
pub struct FolderCoverSignature {
    pub folder: String,
    pub song_count: i64,
    pub max_updated_at: chrono::DateTime<chrono::Utc>,
}

pub async fn folder_cover_signatures(db: &PgPool, prefix: &str) -> Result<Vec<FolderCoverSignature>, AppError> {
    sqlx::query_as::<_, FolderCoverSignature>(
        r#"SELECT
               split_part(
                   CASE WHEN $1 = '' THEN file_path ELSE substr(file_path, char_length($1) + 2) END,
                   '/', 1
               ) AS folder,
               COUNT(*) AS song_count,
               MAX(updated_at) AS max_updated_at
           FROM songs
           WHERE has_cover = TRUE
             AND missing_since IS NULL
             AND ($1 = '' OR left(file_path, char_length($1) + 1) = $1 || '/')
             AND position('/' in CASE WHEN $1 = '' THEN file_path ELSE substr(file_path, char_length($1) + 2) END) > 0
           GROUP BY folder"#,
    )
    .bind(prefix)
    .fetch_all(db)
    .await
    .db_error("failed to compute folder cover signatures")
}

#[derive(Debug, sqlx::FromRow)]
pub struct FolderCoverCacheRow {
    pub folder_path: String,
    pub signature: String,
    pub covers: Vec<Uuid>,
}

pub async fn find_folder_cover_cache(db: &PgPool, folder_paths: &[String]) -> Result<Vec<FolderCoverCacheRow>, AppError> {
    if folder_paths.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, FolderCoverCacheRow>("SELECT folder_path, signature, covers FROM folder_cover_cache WHERE folder_path = ANY($1)")
        .bind(folder_paths)
        .fetch_all(db)
        .await
        .db_error("failed to read folder cover cache")
}

pub async fn upsert_folder_cover_cache(db: &PgPool, folder_path: &str, signature: &str, covers: &[Uuid]) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO folder_cover_cache (folder_path, signature, covers, updated_at)
         VALUES ($1, $2, $3, NOW())
         ON CONFLICT (folder_path) DO UPDATE
         SET signature = EXCLUDED.signature, covers = EXCLUDED.covers, updated_at = NOW()",
    )
    .bind(folder_path)
    .bind(signature)
    .bind(covers.to_vec())
    .execute(db)
    .await
    .db_error("failed to cache folder covers")?;
    Ok(())
}

/// Covered, present songs at `prefix` or below, ordered by path. Only the id
/// and path are needed to read and deduplicate their embedded art.
pub async fn find_cover_songs_under_path(db: &PgPool, prefix: &str) -> Result<Vec<(Uuid, String)>, AppError> {
    sqlx::query_as::<_, (Uuid, String)>(
        "SELECT id, file_path FROM songs
         WHERE has_cover = TRUE
           AND missing_since IS NULL
           AND (file_path = $1 OR left(file_path, char_length($1) + 1) = $1 || '/')
         ORDER BY file_path",
    )
    .bind(prefix)
    .fetch_all(db)
    .await
    .db_error("failed to find covered songs under path")
}

/// Every song currently flagged missing, oldest first.
pub async fn find_all_missing_songs(db: &PgPool) -> Result<Vec<Song>, AppError> {
    sqlx::query_as::<_, Song>("SELECT * FROM songs WHERE missing_since IS NOT NULL ORDER BY missing_since, id")
        .fetch_all(db)
        .await
        .db_error("failed to find missing songs")
}

/// Rewrites song paths after a move/rename: `$1` and everything under it are
/// re-rooted at `$2`.
pub async fn move_song_paths(db: &mut sqlx::PgConnection, from: &str, to: &str) -> Result<u64, AppError> {
    let result = sqlx::query(
        "UPDATE songs
         SET file_path = $2 || substring(file_path from char_length($1) + 1), updated_at = NOW()
         WHERE file_path = $1 OR left(file_path, char_length($1) + 1) = $1 || '/'",
    )
    .bind(from)
    .bind(to)
    .execute(db)
    .await
    .db_error("failed to move song paths")?;
    Ok(result.rows_affected())
}

/// Same as [`move_song_paths`] for the scanner's tracking table. Stale rows at
/// the destination (a path that no longer exists on disk) are dropped first so
/// the primary-key update cannot collide.
pub async fn move_library_file_paths(db: &mut sqlx::PgConnection, from: &str, to: &str) -> Result<u64, AppError> {
    sqlx::query(
        "DELETE FROM library_files
         WHERE path = $2 OR left(path, char_length($2) + 1) = $2 || '/'",
    )
    .bind(from)
    .bind(to)
    .execute(&mut *db)
    .await
    .db_error("failed to clear stale library paths")?;

    let result = sqlx::query(
        "UPDATE library_files
         SET path = $2 || substring(path from char_length($1) + 1)
         WHERE path = $1 OR left(path, char_length($1) + 1) = $1 || '/'",
    )
    .bind(from)
    .bind(to)
    .execute(db)
    .await
    .db_error("failed to move library file paths")?;
    Ok(result.rows_affected())
}

/// Whether a song or the scanner knows the file, or one below the folder.
pub(super) async fn is_path_known(db: &PgPool, path: &str) -> Result<bool, AppError> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM songs WHERE file_path = $1 OR left(file_path, char_length($1) + 1) = $1 || '/')
             OR EXISTS (SELECT 1 FROM library_files WHERE path = $1 OR left(path, char_length($1) + 1) = $1 || '/')",
    )
    .bind(path)
    .fetch_one(db)
    .await
    .db_error("failed to look for a path in the library")
}

/// Last successful library scan (throttle). `None` means "never scanned".
pub async fn get_last_scan_at(db: &PgPool) -> Result<Option<chrono::DateTime<chrono::Utc>>, AppError> {
    let row: Option<(chrono::DateTime<chrono::Utc>,)> =
        sqlx::query_as("SELECT last_scan_at FROM library_scan WHERE key = 'music' AND last_scan_at IS NOT NULL")
            .fetch_optional(db)
            .await
            .db_error("failed to read library scan state")?;
    Ok(row.map(|(at,)| at))
}

pub async fn set_last_scan_at(db: &PgPool) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO library_scan (key, last_scan_at) VALUES ('music', NOW())
         ON CONFLICT (key) DO UPDATE SET last_scan_at = NOW()",
    )
    .execute(db)
    .await
    .db_error("failed to write library scan state")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The destructive batch delete must return exactly the stations whose
    /// queue rows were really removed — DISTINCT, no unrelated stations —
    /// and the matching rows must be gone while unrelated ones survive.
    #[tokio::test]
    async fn batch_delete_returns_distinct_affected_stations() {
        crate::test_db::run_with_test_db(async |db| {
            let user_id = Uuid::new_v4();
            let username = format!("affected-query-test-{user_id}");
            sqlx::query("INSERT INTO users (id, username, password_hash) VALUES ($1, $2, 'x')")
                .bind(user_id)
                .bind(&username)
                .execute(&db.pool)
                .await
                .expect("user insert");

            async fn station_with_song(pool: &PgPool, user_id: Uuid, name: &str, song_ids: &[Uuid]) -> Uuid {
                let station_id = Uuid::new_v4();
                sqlx::query("INSERT INTO stations (id, name, created_by) VALUES ($1, $2, $3)")
                    .bind(station_id)
                    .bind(name)
                    .bind(user_id)
                    .execute(pool)
                    .await
                    .expect("station insert");
                for (i, song_id) in song_ids.iter().enumerate() {
                    sqlx::query("INSERT INTO station_queue (station_id, song_id, position) VALUES ($1, $2, $3)")
                        .bind(station_id)
                        .bind(song_id)
                        .bind(i as i32)
                        .execute(pool)
                        .await
                        .expect("queue insert");
                }
                station_id
            }

            async fn song(pool: &PgPool, user_id: Uuid, title: &str) -> Uuid {
                let song_id = Uuid::new_v4();
                sqlx::query("INSERT INTO songs (id, title, file_path, uploaded_by) VALUES ($1, $2, $3, $4)")
                    .bind(song_id)
                    .bind(title)
                    .bind(format!("{title}.wav"))
                    .bind(user_id)
                    .execute(pool)
                    .await
                    .expect("song insert");
                song_id
            }

            let song_a = song(&db.pool, user_id, "del-a").await;
            let song_b = song(&db.pool, user_id, "del-b").await;
            let song_unrelated = song(&db.pool, user_id, "keep").await;
            // Station A queues both deleted songs; station B one; station C an
            // unrelated song that must survive.
            let station_a = station_with_song(&db.pool, user_id, "affected A", &[song_a, song_b]).await;
            let station_b = station_with_song(&db.pool, user_id, "affected B", &[song_b]).await;
            let station_c = station_with_song(&db.pool, user_id, "unaffected C", &[song_unrelated]).await;

            let mut affected = delete_songs_globally(&db.pool, &[song_a, song_b]).await.expect("batch delete");
            affected.sort();
            let mut expected = vec![station_a, station_b];
            expected.sort();
            assert_eq!(affected, expected, "affected stations must be exactly A and B, each once");

            // Only the unrelated row may survive; the deleted songs must have
            // no queue rows left anywhere.
            let deleted_remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM station_queue WHERE song_id = ANY($1)")
                .bind([song_a, song_b])
                .fetch_one(&db.pool)
                .await
                .expect("deleted-songs readback");
            assert_eq!(deleted_remaining, 0, "deleted songs must have no queue rows left");
            let unrelated: Vec<(Uuid, Uuid)> = sqlx::query_as("SELECT station_id, song_id FROM station_queue WHERE station_id = $1")
                .bind(station_c)
                .fetch_all(&db.pool)
                .await
                .expect("unrelated readback");
            assert_eq!(unrelated, vec![(station_c, song_unrelated)], "the unrelated row must survive");
        })
        .await;
    }

    #[tokio::test]
    async fn a_song_in_use_does_not_hold_up_the_stations() {
        crate::test_db::run_with_test_db(async |db| {
            let (station, song): (Uuid, Uuid) = sqlx::query_as(
                "WITH u AS (INSERT INTO users (username, password_hash) VALUES ('owner', 'x') RETURNING id),
                      s AS (INSERT INTO stations (name, created_by) SELECT 'Radio', id FROM u RETURNING id),
                      m AS (INSERT INTO songs (title, file_path) VALUES ('Song', 'song.mp3') RETURNING id)
                 SELECT s.id, m.id FROM s, m",
            )
            .fetch_one(&db.pool)
            .await
            .unwrap();
            let pool = crate::db::impatient(&db.pool).await;

            let mut import = db.pool.begin().await.unwrap();
            sqlx::query("SELECT id FROM songs WHERE id = $1 FOR KEY SHARE")
                .bind(song)
                .execute(&mut *import)
                .await
                .unwrap();
            let refused = tokio::time::timeout(std::time::Duration::from_secs(5), delete_song_globally(&pool, song));
            let error = refused.await.expect("it waits for the import").unwrap_err();
            assert_eq!((error.code(), error.status().as_u16()), ("CONFLICT", 409));
            let mut refill = db.pool.begin().await.unwrap();
            let locked = crate::scheduling::service::auto_fill::lock_station_queue(&mut refill, station);
            tokio::time::timeout(std::time::Duration::from_secs(5), locked)
                .await
                .expect("the queue of the station is still locked")
                .unwrap();
            refill.rollback().await.unwrap();

            import.commit().await.unwrap();
            delete_song_globally(&pool, song).await.unwrap();
            assert!(find_song_by_id(&db.pool, song).await.unwrap().is_none());
            pool.close().await;
        })
        .await;
    }
}
